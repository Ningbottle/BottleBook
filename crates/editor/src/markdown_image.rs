use std::{
    io::Read as _,
    sync::Arc,
    time::{Duration, Instant},
};

use collections::{HashMap, HashSet};
use gpui::{
    App, BorrowAppContext, Context, EntityId, Global, Image, ImageFormat, ImageSource, Pixels,
    RenderImage, Size, Styled as _, Task, WeakEntity, img, px, size,
};
use project::WorktreeId;
use util::rel_path::RelPath;

use crate::{
    Editor,
    markdown_attachments::{canonical_vault_attachment_path, is_protected_vault_directory},
};

pub(crate) const MAX_NOTE_IMAGE_CACHE_ENTRIES: usize = 48;
pub(crate) const MAX_NOTE_IMAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_NOTE_IMAGE_FILE_BYTES: usize = 16 * 1024 * 1024;
/// 这段时间内画过的图片视为同屏在用：同屏大图合计超预算时仍保留，避免互相淘汰后反复重解码。
const NOTE_IMAGE_WORKING_SET_GRACE: Duration = Duration::from_secs(1);
/// 同屏在用图片的硬上限：超过时拒绝新图片，不淘汰刚画过的图片，否则它下一帧会立刻重解码。
const MAX_NOTE_IMAGE_WORKING_SET_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct NoteImageCacheKey {
    pub(crate) worktree_id: WorktreeId,
    pub(crate) rel_path: Arc<RelPath>,
    pub(crate) mtime: Option<(u64, u32)>,
}

#[derive(Clone, Debug)]
pub(crate) enum NoteImageState {
    Pending,
    /// 解码成功但同屏总占用暂时放不下：腾出空间后再重试，不当作错误。
    Deferred,
    Ready {
        image: Arc<RenderImage>,
        logical_size: Size<Pixels>,
        byte_len: usize,
    },
    Failed(String),
}

pub(crate) struct NoteImageCache {
    generation: u64,
    active_editors: HashSet<EntityId>,
    entries: HashMap<NoteImageCacheKey, NoteImageState>,
    last_used: HashMap<NoteImageCacheKey, Instant>,
    total_bytes: usize,
    tasks: HashMap<NoteImageCacheKey, Task<()>>,
    waiters: HashMap<NoteImageCacheKey, HashSet<WeakEntity<Editor>>>,
}

impl Global for NoteImageCache {}

impl Default for NoteImageCache {
    fn default() -> Self {
        Self {
            generation: 1,
            active_editors: HashSet::default(),
            entries: HashMap::default(),
            last_used: HashMap::default(),
            total_bytes: 0,
            tasks: HashMap::default(),
            waiters: HashMap::default(),
        }
    }
}

fn decode_percent_utf8(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("图片路径百分比编码无效".into());
            }
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            match (hi, lo) {
                (Some(hi), Some(lo)) => {
                    let byte = ((hi << 4) | lo) as u8;
                    if byte == 0 {
                        return Err("图片路径包含非法空字节".into());
                    }
                    out.push(byte);
                    i += 3;
                }
                _ => return Err("图片路径百分比编码无效".into()),
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "图片路径不是有效的 UTF-8 编码".into())
}

pub(crate) fn image_format_for_extension(ext: &str) -> Option<ImageFormat> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        "ico" => Some(ImageFormat::Ico),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        _ => None,
    }
}

pub(crate) fn resolve_vault_image_path(
    note_rel_path: &RelPath,
    raw_dest: &str,
) -> Result<(Arc<RelPath>, ImageFormat), String> {
    let mut trimmed = raw_dest.trim();
    if trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() >= 2 {
        trimmed = trimmed[1..trimmed.len() - 1].trim();
    }
    if trimmed.is_empty() {
        return Err("图片链接为空".into());
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("://")
        || lower.starts_with("data:")
        || lower.starts_with("file:")
        || lower.starts_with("javascript:")
        || lower.starts_with("obsidian:")
        || lower.starts_with("mailto:")
    {
        return Err("安全策略：正文预览不加载远程或非库内图片".into());
    }

    let decoded = decode_percent_utf8(trimmed)?;
    if decoded.contains('\0')
        || decoded.contains('\\')
        || decoded.starts_with('/')
        || decoded.starts_with("~/")
        || (decoded.len() >= 2 && decoded.as_bytes()[1] == b':')
    {
        return Err("仅支持当前笔记库内的相对图片路径".into());
    }

    let mut segments: Vec<String> = note_rel_path
        .parent()
        .map(|parent| parent.components().map(str::to_string).collect())
        .unwrap_or_default();

    for segment in decoded.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            if segments.pop().is_none() {
                return Err("图片路径超出当前库根目录".into());
            }
            continue;
        }
        if is_protected_vault_directory(segment) {
            return Err("安全策略：禁止读取隐藏配置目录中的图片".into());
        }
        segments.push(segment.to_string());
    }

    let Some(filename) = segments.last() else {
        return Err("无效的图片路径".into());
    };
    let Some((_, ext)) = filename.rsplit_once('.') else {
        return Err("缺少可识别的图片扩展名".into());
    };
    let Some(format) = image_format_for_extension(ext) else {
        return Err(format!("不支持的图片格式：.{ext}"));
    };
    let rel_path = RelPath::from_unix_str(&segments.join("/"))
        .map_err(|_| "图片路径格式无效".to_string())?
        .into_arc();

    Ok((rel_path, format))
}

impl NoteImageCache {
    fn remove_entry(&mut self, key: &NoteImageCacheKey) -> Option<Arc<RenderImage>> {
        self.tasks.remove(key);
        self.waiters.remove(key);
        self.last_used.remove(key);
        match self.entries.remove(key) {
            Some(NoteImageState::Ready {
                image, byte_len, ..
            }) => {
                self.total_bytes = self.total_bytes.saturating_sub(byte_len);
                Some(image)
            }
            _ => None,
        }
    }

    /// 按最久未用淘汰到预算内；`reference` 前后一个宽限期内画过的图片不动。
    fn evict_over_budget(&mut self, reference: Instant) -> Vec<Arc<RenderImage>> {
        let mut dropped = Vec::new();
        while self.total_bytes > MAX_NOTE_IMAGE_CACHE_BYTES
            || self.entries.len() > MAX_NOTE_IMAGE_CACHE_ENTRIES
        {
            let oldest = self
                .last_used
                .iter()
                .filter(|(_, used)| {
                    reference.saturating_duration_since(**used) >= NOTE_IMAGE_WORKING_SET_GRACE
                })
                .min_by_key(|(_, used)| **used)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else {
                break;
            };
            dropped.extend(self.remove_entry(&oldest));
        }
        dropped
    }

    pub(crate) fn release_editor(editor_id: EntityId, cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        let should_clear = cx.update_global::<Self, bool>(|cache, _| {
            cache.active_editors.remove(&editor_id);
            cache.active_editors.is_empty()
        });
        if should_clear {
            let drained = cx.update_global::<Self, Vec<Arc<RenderImage>>>(|cache, _| {
                cache.generation += 1;
                cache.tasks.clear();
                cache.waiters.clear();
                cache.last_used.clear();
                cache.total_bytes = 0;
                cache
                    .entries
                    .drain()
                    .filter_map(|(_, state)| match state {
                        NoteImageState::Ready { image, .. } => Some(image),
                        _ => None,
                    })
                    .collect()
            });
            for image in drained {
                cx.drop_image(image, None);
            }
        }
    }

    pub(crate) fn get_or_request_for_editor(
        editor: &mut Editor,
        raw_dest: &str,
        cx: &mut Context<Editor>,
    ) -> NoteImageState {
        let Some(project) = editor.project.clone() else {
            return NoteImageState::Failed("未关联笔记库，无法解析本地图片".into());
        };
        let Some(buffer) = editor.buffer.read(cx).as_singleton() else {
            return NoteImageState::Failed("当前缓冲不支持相对图片解析".into());
        };
        let Some(file) = buffer.read(cx).file().cloned() else {
            return NoteImageState::Failed("未保存笔记缺少相对路径上下文".into());
        };
        let worktree_id = file.worktree_id(cx);
        let note_rel_path = file.path().clone();
        let Some(worktree) = project.read(cx).worktree_for_id(worktree_id, cx) else {
            return NoteImageState::Failed("找不到图片所属的笔记库".into());
        };
        if worktree.read(cx).as_local().is_none() || worktree.read(cx).is_single_file() {
            return NoteImageState::Failed("需要本地文件夹来解析库内相对图片".into());
        }

        let (rel_path, format) = match resolve_vault_image_path(&note_rel_path, raw_dest) {
            Ok(resolved) => resolved,
            Err(err) => return NoteImageState::Failed(err),
        };

        let (root, mtime, known_size) = {
            let wt = worktree.read(cx);
            let entry = wt.entry_for_path(&rel_path);
            (
                wt.abs_path().to_path_buf(),
                entry
                    .and_then(|e| e.mtime)
                    .and_then(|t| t.to_seconds_and_nanos_for_persistence()),
                entry.map(|e| e.size),
            )
        };
        if let Some(size) = known_size
            && size as usize > MAX_NOTE_IMAGE_FILE_BYTES
        {
            return NoteImageState::Failed("图片文件超出大小限制".into());
        }

        let key = NoteImageCacheKey {
            worktree_id,
            rel_path,
            mtime,
        };
        let editor_id = cx.entity_id();
        let editor_weak = cx.weak_entity();

        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }

        enum Lookup {
            Hit(NoteImageState),
            Spawn { generation: u64 },
        }

        let now = cx.background_executor().now();
        let lookup = cx.update_global::<Self, Lookup>(|cache, _| {
            cache.active_editors.insert(editor_id);
            if let Some(state) = cache.entries.get(&key).cloned() {
                match state {
                    NoteImageState::Pending => {
                        cache.last_used.insert(key.clone(), now);
                        cache
                            .waiters
                            .entry(key.clone())
                            .or_default()
                            .insert(editor_weak.clone());
                        Lookup::Hit(NoteImageState::Pending)
                    }
                    NoteImageState::Deferred => {
                        // 之前因同屏总占用暂时放不下；过了一个宽限期就再试，
                        // 期间按加载中占位，避免把可恢复的情况当成错误。
                        let aged = cache.last_used.get(&key).map_or(true, |used| {
                            now.saturating_duration_since(*used) >= NOTE_IMAGE_WORKING_SET_GRACE
                        });
                        if aged {
                            cache.entries.remove(&key);
                            cache.last_used.remove(&key);
                            Lookup::Spawn {
                                generation: cache.generation,
                            }
                        } else {
                            cache.last_used.insert(key.clone(), now);
                            cache
                                .waiters
                                .entry(key.clone())
                                .or_default()
                                .insert(editor_weak.clone());
                            Lookup::Hit(NoteImageState::Pending)
                        }
                    }
                    other => {
                        cache.last_used.insert(key.clone(), now);
                        Lookup::Hit(other)
                    }
                }
            } else {
                Lookup::Spawn {
                    generation: cache.generation,
                }
            }
        });

        let generation = match lookup {
            Lookup::Hit(state) => return state,
            Lookup::Spawn { generation } => generation,
        };

        let dropped_images = cx.update_global::<Self, _>(|cache, _| {
            // Remove older mtime entries for the same file path so updates stay fresh.
            let stale_keys: Vec<NoteImageCacheKey> = cache
                .entries
                .keys()
                .filter(|existing| {
                    existing.worktree_id == key.worktree_id
                        && existing.rel_path == key.rel_path
                        && **existing != key
                })
                .cloned()
                .collect();
            let mut dropped: Vec<_> = stale_keys
                .iter()
                .filter_map(|stale| cache.remove_entry(stale))
                .collect();
            cache.entries.insert(key.clone(), NoteImageState::Pending);
            cache.last_used.insert(key.clone(), now);
            cache
                .waiters
                .entry(key.clone())
                .or_default()
                .insert(editor_weak);
            dropped.extend(cache.evict_over_budget(now));
            dropped
        });
        for image in dropped_images {
            cx.drop_image(image, None);
        }

        let fs = project.read(cx).fs().clone();
        let svg_renderer = cx.svg_renderer();
        let task_key = key.clone();
        let rel_path = key.rel_path.clone();
        let task = cx.spawn(async move |_, cx| {
            let load_result = cx
                .background_executor()
                .spawn(async move {
                    let path = canonical_vault_attachment_path(fs.as_ref(), &root, &rel_path)
                        .await
                        .map_err(|err| err.to_string())?;
                    let meta = fs
                        .metadata(&path)
                        .await
                        .map_err(|err| format!("检查图片文件失败：{err}"))?
                        .filter(|meta| !meta.is_dir && !meta.is_fifo)
                        .ok_or_else(|| "图片需要指向库内文件".to_string())?;
                    if meta.len > MAX_NOTE_IMAGE_FILE_BYTES as u64 {
                        return Err("图片文件超出大小限制".into());
                    }
                    let mut bytes = Vec::new();
                    fs.open_sync(&path)
                        .await
                        .map_err(|err| format!("打开图片文件失败：{err}"))?
                        .take((MAX_NOTE_IMAGE_FILE_BYTES + 1) as u64)
                        .read_to_end(&mut bytes)
                        .map_err(|err| format!("读取图片失败：{err}"))?;
                    if bytes.len() > MAX_NOTE_IMAGE_FILE_BYTES {
                        return Err("图片文件超出大小限制".into());
                    }
                    let image = if format == ImageFormat::Svg {
                        let parsed = svg_renderer
                            .parse_svg_without_external_images(&bytes)
                            .map_err(|err| format!("解析 SVG 失败：{err}"))?;
                        svg_renderer
                            .render_parsed(&parsed, 1.0)
                            .map_err(|err| format!("渲染 SVG 失败：{err}"))?
                    } else {
                        Image::from_bytes(format, bytes)
                            .to_image_data(svg_renderer)
                            .map_err(|err| format!("解码图片失败：{err}"))?
                    };
                    let device = image.size(0);
                    if device.width.0 <= 0 || device.height.0 <= 0 {
                        return Err("图片尺寸无效".into());
                    }
                    let logical_size = size(px(device.width.0 as f32), px(device.height.0 as f32));
                    // 记账口径按解码后的像素字节，贴合实际显存/内存占用。
                    let accounted_bytes = (device.width.0.max(0) as usize)
                        .saturating_mul(device.height.0.max(0) as usize)
                        .saturating_mul(4);
                    Ok::<_, String>((image, logical_size, accounted_bytes))
                })
                .await;

            let _ = cx.update(|cx| {
                let (waiters, dropped) = cx.update_global::<Self, _>(|cache, app| {
                    if cache.generation != generation
                        || !matches!(cache.entries.get(&key), Some(NoteImageState::Pending))
                    {
                        let unused = load_result.ok().map(|(image, ..)| image);
                        return (HashSet::default(), unused.into_iter().collect());
                    }
                    let completed_at = app.background_executor().now();
                    cache.tasks.remove(&key);
                    let waiters = cache.waiters.remove(&key).unwrap_or_default();
                    // 这张图刚解码完，用完成时刻记账，淘汰时不会把自己挤掉。
                    cache.last_used.insert(key.clone(), completed_at);
                    // 先把过了宽限期、能回收的旧图腾出来，再判断同屏总占用。
                    let mut dropped = cache.evict_over_budget(completed_at);
                    let state = match load_result {
                        Ok((image, logical_size, accounted)) => {
                            if cache.total_bytes.saturating_add(accounted)
                                > MAX_NOTE_IMAGE_WORKING_SET_BYTES
                            {
                                // 同屏其它图仍在宽限期内，腾不出空间：这次先不显示，
                                // 记为可重试的推迟状态，等空间回收后再加载，而不是永久报错。
                                dropped.push(image);
                                NoteImageState::Deferred
                            } else {
                                cache.total_bytes = cache.total_bytes.saturating_add(accounted);
                                NoteImageState::Ready {
                                    image,
                                    logical_size,
                                    byte_len: accounted,
                                }
                            }
                        }
                        Err(err) => NoteImageState::Failed(err),
                    };
                    cache.entries.insert(key, state);
                    dropped.extend(cache.evict_over_budget(completed_at));
                    (waiters, dropped)
                });
                for image in dropped {
                    cx.drop_image(image, None);
                }
                for waiter in waiters {
                    let _ = waiter.update(cx, |editor, cx| {
                        editor.refresh_markdown_block_previews(cx);
                        cx.notify();
                    });
                }
            });
        });

        cx.update_global::<Self, ()>(|cache, _| {
            cache.tasks.insert(task_key, task);
        });
        NoteImageState::Pending
    }
}

pub(crate) fn render_note_image(
    image: Arc<RenderImage>,
    logical_size: Size<Pixels>,
    max_width: Pixels,
    max_height: Pixels,
) -> gpui::Img {
    let available_width = if max_width > px(0.0) {
        max_width
    } else {
        logical_size.width
    };
    let w_scale = if logical_size.width > available_width && logical_size.width > px(0.0) {
        available_width / logical_size.width
    } else {
        1.0
    };
    let h_scale = if logical_size.height > max_height && logical_size.height > px(0.0) {
        max_height / logical_size.height
    } else {
        1.0
    };
    let scale = w_scale.min(h_scale).min(1.0);
    img(ImageSource::Render(image))
        .w(logical_size.width * scale)
        .h(logical_size.height * scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use language::{Language, LanguageConfig};
    use project::{FakeFs, Fs as _, Project};

    const LARGE_IMAGES: [&str; 3] = ["a.svg", "b.svg", "c.svg"];

    async fn editor_with_large_images(
        cx: &mut TestAppContext,
    ) -> (Entity<Editor>, &mut VisualTestContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            "/vault",
            serde_json::json!({ "doc.md": "正文\n", "attachments": {} }),
        )
        .await;
        // SVG 按 2 倍渲染成 2400×2400，解码后约 23 MB，三张合计超过 64 MiB 预算。
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="1200"><rect width="1200" height="1200" fill="red"/></svg>"#;
        for name in LARGE_IMAGES.iter().chain(["d.svg"].iter()) {
            fs.write(std::path::Path::new(&format!("/vault/attachments/{name}")), svg)
                .await
                .unwrap();
        }
        let project = Project::test(fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer("/vault/doc.md", cx)
            })
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(
                Some(Arc::new(Language::new(
                    LanguageConfig {
                        name: "Markdown".into(),
                        ..Default::default()
                    },
                    None,
                ))),
                cx,
            );
        });
        let (editor, cx) = cx.add_window_view(|window, cx| {
            Editor::for_buffer(buffer, Some(project.clone()), window, cx)
        });
        cx.run_until_parked();
        (editor, cx)
    }

    fn request_all(
        editor: &Entity<Editor>,
        names: &[&str],
        cx: &mut VisualTestContext,
    ) -> Vec<NoteImageState> {
        editor.update_in(cx, |editor, _, cx| {
            names
                .iter()
                .map(|name| {
                    NoteImageCache::get_or_request_for_editor(
                        editor,
                        &format!("attachments/{name}"),
                        cx,
                    )
                })
                .collect()
        })
    }

    #[gpui::test]
    async fn on_screen_images_over_budget_are_not_evicted_and_redecoded(
        cx: &mut TestAppContext,
    ) {
        let (editor, cx) = editor_with_large_images(cx).await;
        request_all(&editor, &LARGE_IMAGES, cx);
        cx.run_until_parked();

        let states = request_all(&editor, &LARGE_IMAGES, cx);
        assert!(
            states
                .iter()
                .all(|state| matches!(state, NoteImageState::Ready { .. })),
            "同屏图片合计超预算时不应互相淘汰：{states:?}"
        );
        let pending_tasks = cx.update(|_, cx| cx.global::<NoteImageCache>().tasks.len());
        assert_eq!(pending_tasks, 0);

        cx.executor()
            .advance_clock(NOTE_IMAGE_WORKING_SET_GRACE + Duration::from_millis(10));
        request_all(&editor, &["d.svg"], cx);
        cx.run_until_parked();
        let total_bytes = cx.update(|_, cx| cx.global::<NoteImageCache>().total_bytes);
        assert!(
            total_bytes <= MAX_NOTE_IMAGE_CACHE_BYTES,
            "宽限期过后的旧图片应被淘汰到预算内：{total_bytes}"
        );
        let newest = request_all(&editor, &["d.svg"], cx);
        assert!(matches!(newest[0], NoteImageState::Ready { .. }));
    }

    // 同屏大图合计超过硬上限时，放不下的那张应推迟并在宽限期后重试显示，而不是永久报错。
    #[gpui::test]
    async fn over_budget_image_defers_then_retries_after_grace(cx: &mut TestAppContext) {
        const NAMES: [&str; 3] = ["big-a.svg", "big-b.svg", "big-c.svg"];
        crate::editor_tests::init_test(cx, |_| {});
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            "/vault",
            serde_json::json!({ "doc.md": "正文\n", "attachments": {} }),
        )
        .await;
        // 2400×2400 的 SVG 按 2 倍渲染成 4800×4800，每张解码约 92 MB；
        // 两张放得下 256 MiB 硬上限，三张放不下。
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2400" height="2400"><rect width="2400" height="2400" fill="red"/></svg>"#;
        for name in NAMES {
            fs.write(
                std::path::Path::new(&format!("/vault/attachments/{name}")),
                svg,
            )
            .await
            .unwrap();
        }
        let project = Project::test(fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let buffer = project
            .update(cx, |project, cx| project.open_local_buffer("/vault/doc.md", cx))
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(
                Some(Arc::new(Language::new(
                    LanguageConfig {
                        name: "Markdown".into(),
                        ..Default::default()
                    },
                    None,
                ))),
                cx,
            );
        });
        let (editor, cx) = cx.add_window_view(|window, cx| {
            Editor::for_buffer(buffer, Some(project.clone()), window, cx)
        });
        cx.run_until_parked();

        request_all(&editor, &NAMES, cx);
        cx.run_until_parked();
        let settled = request_all(&editor, &NAMES, cx);
        cx.run_until_parked();

        let ready = settled
            .iter()
            .filter(|state| matches!(state, NoteImageState::Ready { .. }))
            .count();
        assert_eq!(ready, 2, "两张放得下: {settled:?}");
        assert!(
            settled
                .iter()
                .all(|state| !matches!(state, NoteImageState::Failed(_))),
            "超过同屏上限应推迟而不是报错: {settled:?}"
        );
        let deferred_ix = settled
            .iter()
            .position(|state| !matches!(state, NoteImageState::Ready { .. }))
            .expect("应有一张未就绪");

        // 过了宽限期再请求：淘汰已可回收的旧图腾出空间，被推迟的这张重新解码显示。
        cx.executor()
            .advance_clock(NOTE_IMAGE_WORKING_SET_GRACE + Duration::from_millis(10));
        request_all(&editor, &[NAMES[deferred_ix]], cx);
        cx.run_until_parked();
        let after = request_all(&editor, &[NAMES[deferred_ix]], cx);
        assert!(
            matches!(after[0], NoteImageState::Ready { .. }),
            "宽限期后应重试并显示: {after:?}"
        );
    }

    #[test]
    fn resolve_vault_image_path_allows_safe_relative_and_blocks_traversal_and_remote() {
        let note = RelPath::from_unix_str("notes/daily/today.md").unwrap();
        let (rel, fmt) = resolve_vault_image_path(&note, "../attachments/pic%201.png").unwrap();
        assert_eq!(rel.as_unix_str(), "notes/attachments/pic 1.png");
        assert_eq!(fmt, ImageFormat::Png);

        let (rel2, fmt2) = resolve_vault_image_path(&note, "<./diagram.svg>").unwrap();
        assert_eq!(rel2.as_unix_str(), "notes/daily/diagram.svg");
        assert_eq!(fmt2, ImageFormat::Svg);

        assert!(resolve_vault_image_path(&note, "https://evil.test/x.png").is_err());
        assert!(resolve_vault_image_path(&note, "http://evil.test/x.png").is_err());
        assert!(resolve_vault_image_path(&note, "data:image/png;base64,AAAA").is_err());
        assert!(resolve_vault_image_path(&note, "file:///etc/passwd.png").is_err());
        assert!(resolve_vault_image_path(&note, "../../../etc/passwd.png").is_err());
        assert!(resolve_vault_image_path(&note, "/abs/path.png").is_err());
        assert!(resolve_vault_image_path(&note, "../../.obsidian/icon.png").is_err());
        assert!(resolve_vault_image_path(&note, "../../.git/logo.png").is_err());
        assert!(resolve_vault_image_path(&note, "doc.md").is_err());
    }
}
