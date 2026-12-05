//! 数学公式探针：mitex → typst → typst-svg，本地输出 SVG，无网络、无脚本。
//! 决策与隔离边界见 docs/adr/0002-math-typst-local-svg.md。

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use typst::World;
use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt};
use typst_layout::PagedDocument;
use typst_svg::SvgOptions;

/// mitex 发出的宏别名；其 typst 包 Prelude 不在 crate 内，这里只覆盖探针所需集合。
const MATH_PRELUDE: &str = "\
#let textmath(body) = body
#let zws = \"\"
#let pmatrix(..args) = math.mat(delim: \"(\", ..args)
#let bmatrix(..args) = math.mat(delim: \"[\", ..args)
#let matrix(..args) = math.mat(delim: none, ..args)
#let cases(..args) = math.cases(..args)";

pub const MAX_MATH_SOURCE_BYTES: usize = 4096;
pub const MATH_RENDER_DEADLINE: Duration = Duration::from_millis(1500);

#[derive(Debug, PartialEq, Eq)]
pub enum MathError {
    BudgetExceeded,
    Convert(String),
    Compile(String),
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathRange {
    pub source: Range<usize>,
    pub display: bool,
}

/// 提取行内 `$…$` 与块级 `$$…$$` 范围；块级可跨行，行内不跨行。
/// 跳过代码围栏与转义 `\$`；未闭合保留源码。
pub fn math_ranges(source: &str) -> Vec<MathRange> {
    let fenced = fence_mask(source);
    let bytes = source.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if fenced[i] {
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] != b'$' {
            i += 1;
            continue;
        }
        let display = bytes.get(i + 1) == Some(&b'$');
        let delimiter = if display { 2 } else { 1 };
        let mut j = i + delimiter;
        while j < bytes.len() {
            if fenced[j] {
                j += 1;
                continue;
            }
            if bytes[j] == b'\\' {
                j += 2;
                continue;
            }
            if !display && bytes[j] == b'\n' {
                break;
            }
            if bytes[j] == b'$' && (!display || bytes.get(j + 1) == Some(&b'$')) {
                break;
            }
            j += 1;
        }
        if j >= bytes.len() || (!display && bytes[j] == b'\n') {
            i += delimiter;
            continue;
        }
        ranges.push(MathRange {
            source: i..j + delimiter,
            display,
        });
        i = j + delimiter;
    }
    ranges
}

fn fence_mask(source: &str) -> Vec<bool> {
    let mut mask = vec![false; source.len()];
    let mut in_fence = false;
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if in_fence {
            for byte in &mut mask[offset..offset + line.len()] {
                *byte = true;
            }
        }
        offset += line.len();
    }
    mask
}

pub fn render_math_svg(latex: &str, display: bool) -> Result<String, MathError> {
    render_with_deadline(latex, display, MATH_RENDER_DEADLINE)
}

pub fn render_math_svg_with_color(
    latex: &str,
    display: bool,
    hex_color: &str,
) -> Result<String, MathError> {
    render_with_deadline_and_color(latex, display, MATH_RENDER_DEADLINE, Some(hex_color))
}

/// 超时只停止等待并丢弃迟到结果；进程内同步排版无法真正中断，
/// 计算仍会跑完（受输入预算约束）。真正终止需子进程边车，另见 ADR 0002。
pub fn render_with_deadline(
    latex: &str,
    display: bool,
    deadline: Duration,
) -> Result<String, MathError> {
    render_with_deadline_and_color(latex, display, deadline, None)
}

fn render_with_deadline_and_color(
    latex: &str,
    display: bool,
    deadline: Duration,
    hex_color: Option<&str>,
) -> Result<String, MathError> {
    if latex.len() > MAX_MATH_SOURCE_BYTES {
        return Err(MathError::BudgetExceeded);
    }
    let valid_color = hex_color
        .filter(|color| {
            color.starts_with('#')
                && color.len() == 7
                && color[1..].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(str::to_string);
    if deadline.is_zero() {
        return Err(MathError::Timeout);
    }
    let overall_deadline = Instant::now() + deadline;
    loop {
        let Some(remaining) = overall_deadline.checked_duration_since(Instant::now()) else {
            return Err(MathError::Timeout);
        };
        let Some(pool) = current_math_pool() else {
            return Err(MathError::Compile("math worker unavailable".into()));
        };
        match pool.submit_with_deadline(latex, display, valid_color.clone(), remaining) {
            Ok(result) => return result,
            Err(SubmitFailure::Timeout) => {
                if pool.last_job_started() {
                    retire_math_pool(&pool);
                }
                return Err(MathError::Timeout);
            }
            Err(SubmitFailure::TimedOutAfterStart) => {
                retire_math_pool(&pool);
                return Err(MathError::Timeout);
            }
            Err(SubmitFailure::Retired) => {
                retire_math_pool(&pool);
                continue;
            }
            Err(SubmitFailure::Disconnected) => {
                retire_math_pool(&pool);
                return Err(MathError::Compile("math worker unavailable".into()));
            }
        }
    }
}

const MAX_QUEUED_MATH_JOBS: usize = 16;

enum SubmitFailure {
    Timeout,
    TimedOutAfterStart,
    Retired,
    Disconnected,
}

struct MathJob {
    latex: String,
    display: bool,
    hex_color: Option<String>,
    deadline: Instant,
    started: Arc<AtomicBool>,
    reply: mpsc::SyncSender<Result<String, MathError>>,
}

struct MathQueueState {
    queue: VecDeque<MathJob>,
    retired: bool,
    last_started: bool,
}

struct MathWorkerPool {
    capacity: usize,
    state: Mutex<MathQueueState>,
    not_empty: Condvar,
    not_full: Condvar,
}

impl MathWorkerPool {
    fn spawn<F>(capacity: usize, render_fn: F) -> Result<Arc<Self>, ()>
    where
        F: Fn(&str, bool, Option<&str>) -> Result<String, MathError> + Send + Sync + 'static,
    {
        let pool = Arc::new(Self {
            capacity,
            state: Mutex::new(MathQueueState {
                queue: VecDeque::with_capacity(capacity),
                retired: false,
                last_started: false,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        });
        let worker_pool = Arc::clone(&pool);
        std::thread::Builder::new()
            .name("bottlebook-math".into())
            .spawn(move || worker_pool.run_loop(render_fn))
            .map_err(|_| ())?;
        Ok(pool)
    }

    fn run_loop<F>(&self, render_fn: F)
    where
        F: Fn(&str, bool, Option<&str>) -> Result<String, MathError>,
    {
        loop {
            let job = {
                let Ok(mut guard) = self.state.lock() else {
                    return;
                };
                while guard.queue.is_empty() && !guard.retired {
                    guard = match self.not_empty.wait(guard) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
                if guard.queue.is_empty() && guard.retired {
                    return;
                }
                let Some(job) = guard.queue.pop_front() else {
                    continue;
                };
                self.not_full.notify_one();
                job
            };

            if Instant::now() >= job.deadline {
                let _ = job.reply.send(Err(MathError::Timeout));
                continue;
            }

            job.started.store(true, Ordering::Release);
            let res = render_fn(&job.latex, job.display, job.hex_color.as_deref());
            let _ = job.reply.send(res);
        }
    }

    fn retire(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.retired = true;
            for job in guard.queue.drain(..) {
                let _ = job.reply.send(Err(MathError::Timeout));
            }
            self.not_empty.notify_all();
            self.not_full.notify_all();
        }
    }

    fn last_job_started(&self) -> bool {
        self.state.lock().is_ok_and(|g| g.last_started)
    }

    fn submit_with_deadline(
        &self,
        latex: &str,
        display: bool,
        hex_color: Option<String>,
        timeout: Duration,
    ) -> Result<Result<String, MathError>, SubmitFailure> {
        let overall_deadline = Instant::now() + timeout;
        let started = Arc::new(AtomicBool::new(false));
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let job = MathJob {
            latex: latex.to_string(),
            display,
            hex_color,
            deadline: overall_deadline,
            started: Arc::clone(&started),
            reply: reply_tx,
        };

        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| SubmitFailure::Disconnected)?;
            while !guard.retired && guard.queue.len() >= self.capacity {
                let Some(remaining) = overall_deadline.checked_duration_since(Instant::now())
                else {
                    guard.last_started = false;
                    return Err(SubmitFailure::Timeout);
                };
                let (next_guard, wait_res) = self
                    .not_full
                    .wait_timeout(guard, remaining)
                    .map_err(|_| SubmitFailure::Disconnected)?;
                guard = next_guard;
                if wait_res.timed_out() && !guard.retired && guard.queue.len() >= self.capacity {
                    guard.last_started = false;
                    return Err(SubmitFailure::Timeout);
                }
            }
            if guard.retired {
                return Err(SubmitFailure::Retired);
            }
            guard.queue.push_back(job);
            self.not_empty.notify_one();
        }

        let Some(remaining) = overall_deadline.checked_duration_since(Instant::now()) else {
            return Err(if started.load(Ordering::Acquire) {
                SubmitFailure::TimedOutAfterStart
            } else {
                SubmitFailure::Timeout
            });
        };
        match reply_rx.recv_timeout(remaining) {
            Ok(result) => Ok(result),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(if started.load(Ordering::Acquire) {
                SubmitFailure::TimedOutAfterStart
            } else {
                SubmitFailure::Timeout
            }),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(SubmitFailure::Disconnected),
        }
    }
}

static MATH_WORKER: OnceLock<Mutex<Option<Arc<MathWorkerPool>>>> = OnceLock::new();

fn worker_slot() -> &'static Mutex<Option<Arc<MathWorkerPool>>> {
    MATH_WORKER.get_or_init(|| Mutex::new(None))
}

fn current_math_pool() -> Option<Arc<MathWorkerPool>> {
    let mut guard = worker_slot().lock().ok()?;
    if let Some(pool) = guard.as_ref() {
        return Some(Arc::clone(pool));
    }
    let pool = MathWorkerPool::spawn(MAX_QUEUED_MATH_JOBS, render_once).ok()?;
    *guard = Some(Arc::clone(&pool));
    Some(pool)
}

fn retire_math_pool(pool: &Arc<MathWorkerPool>) {
    if let Ok(mut guard) = worker_slot().lock()
        && guard
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, pool))
    {
        *guard = None;
    }
    pool.retire();
}

fn render_once(latex: &str, display: bool, hex_color: Option<&str>) -> Result<String, MathError> {
    let needs_cjk = !latex.is_ascii();
    let converted = mitex::convert_math(latex, None).map_err(MathError::Convert)?;
    let world = MathWorld::new(&converted, display, hex_color, needs_cjk);
    let document = typst::compile::<PagedDocument>(&world)
        .output
        .map_err(|diagnostics| {
            MathError::Compile(
                diagnostics
                    .iter()
                    .map(|diagnostic| diagnostic.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;
    let page = document
        .pages()
        .first()
        .ok_or_else(|| MathError::Compile("empty document".into()))?;
    Ok(typst_svg::svg(page, &SvgOptions::default()))
}

fn shared_library() -> &'static LazyHash<Library> {
    static LIBRARY: OnceLock<LazyHash<Library>> = OnceLock::new();
    LIBRARY.get_or_init(|| LazyHash::new(Library::default()))
}

fn is_math_font_family(family: &str) -> bool {
    let lower = family.to_ascii_lowercase();
    lower.contains("new computer modern")
        || lower.contains("libertinus")
        || lower.contains("dejavu sans mono")
}

fn shared_latin_fonts() -> &'static Vec<Font> {
    static FONTS: OnceLock<Vec<Font>> = OnceLock::new();
    FONTS.get_or_init(|| {
        typst_assets::fonts()
            .filter_map(|data| Font::new(Bytes::new(data), 0))
            .filter(|font| is_math_font_family(&font.info().family))
            .collect()
    })
}

fn shared_latin_book() -> &'static LazyHash<FontBook> {
    static BOOK: OnceLock<LazyHash<FontBook>> = OnceLock::new();
    BOOK.get_or_init(|| {
        LazyHash::new(FontBook::from_infos(
            shared_latin_fonts().iter().map(|font| font.info().clone()),
        ))
    })
}

fn shared_all_fonts() -> &'static Vec<Font> {
    static FONTS: OnceLock<Vec<Font>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut fonts = shared_latin_fonts().clone();
        fonts.extend(system_cjk_fonts());
        fonts
    })
}

fn shared_all_book() -> &'static LazyHash<FontBook> {
    static BOOK: OnceLock<LazyHash<FontBook>> = OnceLock::new();
    BOOK.get_or_init(|| {
        LazyHash::new(FontBook::from_infos(
            shared_all_fonts().iter().map(|font| font.info().clone()),
        ))
    })
}

/// 仅本机运行时读取系统 CJK 字体，不复制进仓库、不分发（ADR 0002）；仅在公式含非 ASCII 时懒加载。
fn system_cjk_fonts() -> Vec<Font> {
    const CANDIDATES: [&str; 3] = [
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for path in CANDIDATES {
        let Ok(data) = std::fs::read(path) else {
            continue;
        };
        let bytes = Bytes::new(data);
        let faces: Vec<Font> = (0..2).filter_map(|index| Font::new(bytes.clone(), index)).collect();
        if !faces.is_empty() {
            return faces;
        }
    }
    Vec::new()
}

struct MathWorld {
    library: &'static LazyHash<Library>,
    book: &'static LazyHash<FontBook>,
    fonts: &'static Vec<Font>,
    main: FileId,
    source: Source,
}

impl MathWorld {
    fn new(converted: &str, display: bool, hex_color: Option<&str>, needs_cjk: bool) -> Self {
        let math = if display {
            format!("$ {converted} $")
        } else {
            format!("${converted}$")
        };
        let color_rule = hex_color
            .map(|color| format!("#set text(fill: rgb(\"{color}\"))\n"))
            .unwrap_or_default();
        // mitex 会发出 textmath 等宏，其 typst 包 Prelude 不在 crate 内；
        // 这里只定义探针所需的最小别名，字符串内容在数学模式按 upright 文本渲染。
        let text = format!(
            "{MATH_PRELUDE}\n#set page(width: auto, height: auto, margin: 0pt, fill: none)\n{color_rule}{math}\n"
        );
        let main = FileId::new(RootedPath::new(
            VirtualRoot::Project,
            VirtualPath::new("/math.typ").expect("constant virtual path"),
        ));
        let (book, fonts) = if needs_cjk {
            (shared_all_book(), shared_all_fonts())
        } else {
            (shared_latin_book(), shared_latin_fonts())
        };
        Self {
            library: shared_library(),
            book,
            fonts,
            main,
            source: Source::new(main, text),
        }
    }
}

impl World for MathWorld {
    fn library(&self) -> &LazyHash<Library> {
        self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.book
    }

    fn main(&self) -> FileId {
        self.main
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main {
            Ok(self.source.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main {
            Ok(Bytes::from_string(self.source.text().to_string()))
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.get(index).cloned()
    }

    fn today(&self, _: Option<typst::foundations::Duration>) -> Option<Datetime> {
        None
    }
}

#[cfg(test)]
#[path = "math_tests.rs"]
mod tests;
