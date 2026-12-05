use std::{
    ops::Range,
    sync::{Arc, OnceLock},
    time::Duration,
};

use collections::{HashMap, HashSet};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Task, WeakEntity};
use language::Buffer;
use crate::markdown_frontmatter::{FrontmatterParseResult, PropertyValue, parse_frontmatter};
use util::rel_path::RelPath;
use worktree::{Worktree, WorktreeId};

/// 打开笔记连续输入时，合并重索引的时间窗；避免逐字重建链接与属性。
const OPEN_BUFFER_REINDEX_DEBOUNCE_MS: u64 = 150;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VaultNoteKey {
    pub worktree_id: WorktreeId,
    pub path: Arc<RelPath>,
}

impl VaultNoteKey {
    pub fn title(&self) -> String {
        note_title_from_path(&self.path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PropertyKind {
    Text,
    Number,
    Checkbox,
    Date,
    DateTime,
    List,
    Tags,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedProperty {
    pub key: String,
    pub raw_value: String,
    pub kind: PropertyKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedLink {
    pub raw_target: String,
    pub normalized_target: String,
    pub display: Option<String>,
    pub range: Range<usize>,
    pub line: u32,
    pub excerpt: Option<Arc<str>>,
    pub is_wikilink: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BacklinkOccurrence {
    pub link: IndexedLink,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupedBacklink {
    pub source: VaultNoteKey,
    pub source_title: String,
    pub folder_label: Option<String>,
    pub occurrences: Vec<BacklinkOccurrence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedNote {
    pub key: VaultNoteKey,
    pub title: String,
    pub links: Vec<IndexedLink>,
    pub properties: Vec<IndexedProperty>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BacklinkMatch {
    pub source: VaultNoteKey,
    pub source_title: String,
    pub link: IndexedLink,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteTarget {
    pub key: VaultNoteKey,
    pub title: String,
    pub relative_path: String,
    pub is_ambiguous_title: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WikilinkResolution {
    Unique(VaultNoteKey),
    Ambiguous(Vec<VaultNoteKey>),
    Unresolved,
}

#[derive(Clone, Debug)]
pub enum MarkdownIndexEvent {
    Updated,
}

#[derive(Default)]
struct ReverseBacklinkIndex {
    by_target: HashMap<VaultNoteKey, Vec<BacklinkMatch>>,
    targets_from_source: HashMap<VaultNoteKey, Vec<VaultNoteKey>>,
}

/// 单篇笔记从磁盘重新读取的结果，用来区分「文件确实没了」与「瞬时读取失败」。
enum DiskNoteLoad {
    Found(IndexedNote),
    NotFound,
    Retry,
}

fn index_error_is_not_found(error: &anyhow::Error) -> bool {
    error
        .root_cause()
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io_error| io_error.kind() == std::io::ErrorKind::NotFound)
}

pub struct MarkdownVaultIndex {
    generations: HashMap<WorktreeId, u64>,
    next_request_seq: u64,
    notes: HashMap<VaultNoteKey, IndexedNote>,
    note_revisions: HashMap<VaultNoteKey, u64>,
    open_buffers: HashMap<VaultNoteKey, WeakEntity<Buffer>>,
    by_title_lower: HashMap<String, Vec<VaultNoteKey>>,
    by_rel_path_lower: HashMap<(WorktreeId, String), Vec<VaultNoteKey>>,
    by_exact_rel_path_lower: HashMap<(WorktreeId, String), VaultNoteKey>,
    scan_tasks: HashMap<WorktreeId, Task<()>>,
    note_tasks: HashMap<VaultNoteKey, Task<()>>,
    open_reindex_debounce: HashMap<VaultNoteKey, Task<()>>,
    cached_property_kinds: OnceLock<Arc<HashMap<String, HashSet<PropertyKind>>>>,
    reverse_backlinks: parking_lot::Mutex<Option<ReverseBacklinkIndex>>,
}

impl EventEmitter<MarkdownIndexEvent> for MarkdownVaultIndex {}

impl Default for MarkdownVaultIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownVaultIndex {
    pub fn new() -> Self {
        Self {
            generations: HashMap::default(),
            next_request_seq: 1,
            notes: HashMap::default(),
            note_revisions: HashMap::default(),
            open_buffers: HashMap::default(),
            by_title_lower: HashMap::default(),
            by_rel_path_lower: HashMap::default(),
            by_exact_rel_path_lower: HashMap::default(),
            scan_tasks: HashMap::default(),
            note_tasks: HashMap::default(),
            open_reindex_debounce: HashMap::default(),
            cached_property_kinds: OnceLock::new(),
            reverse_backlinks: parking_lot::Mutex::new(None),
        }
    }

    fn generation_for(&self, worktree_id: WorktreeId) -> u64 {
        self.generations.get(&worktree_id).copied().unwrap_or(0)
    }

    fn bump_generation(&mut self, worktree_id: WorktreeId) {
        *self.generations.entry(worktree_id).or_insert(0) += 1;
    }

    fn alloc_request_seq(&mut self) -> u64 {
        let seq = self.next_request_seq;
        self.next_request_seq += 1;
        seq
    }

    pub fn note_count(&self) -> usize {
        self.notes.len()
    }

    pub fn get_note(&self, key: &VaultNoteKey) -> Option<&IndexedNote> {
        self.notes.get(key)
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        // 让所有在飞任务按各自库的代际失效，同时不影响其他仍存活的库。
        for generation in self.generations.values_mut() {
            *generation += 1;
        }
        self.notes.clear();
        self.note_revisions.clear();
        self.open_buffers.clear();
        self.by_title_lower.clear();
        self.by_rel_path_lower.clear();
        self.by_exact_rel_path_lower.clear();
        self.scan_tasks.clear();
        self.note_tasks.clear();
        self.open_reindex_debounce.clear();
        self.cached_property_kinds = OnceLock::new();
        *self.reverse_backlinks.get_mut() = None;
        cx.emit(MarkdownIndexEvent::Updated);
    }

    pub fn upsert_note_source(&mut self, key: VaultNoteKey, source: &str) {
        let title = key.title();
        let (links, properties) = parse_note_index_data(source);
        self.upsert_parsed_note(IndexedNote {
            key,
            title,
            links,
            properties,
        });
    }

    fn upsert_parsed_note(&mut self, note: IndexedNote) {
        let request_seq = self.alloc_request_seq();
        self.apply_parsed_note(note, request_seq);
    }

    /// 应用一份解析结果，并把该笔记的最新有效请求序号推进到 `request_seq`。
    fn apply_parsed_note(&mut self, note: IndexedNote, request_seq: u64) {
        let key = note.key.clone();
        self.note_revisions.insert(key.clone(), request_seq);
        if let Some(existing) = self.notes.get(&key) {
            let links_changed = existing.links != note.links;
            let props_changed = existing.properties != note.properties;
            self.notes.insert(key.clone(), note);
            if props_changed {
                self.cached_property_kinds = OnceLock::new();
            }
            if links_changed && self.reverse_backlinks.get_mut().is_some() {
                let mut resolved = Vec::new();
                if let Some(updated) = self.notes.get(&key) {
                    for link in &updated.links {
                        if let WikilinkResolution::Unique(target) =
                            self.resolve_link(&key, &link.raw_target)
                        {
                            resolved.push((
                                target,
                                BacklinkMatch {
                                    source: key.clone(),
                                    source_title: updated.title.clone(),
                                    link: link.clone(),
                                },
                            ));
                        }
                    }
                }
                if let Some(rev) = self.reverse_backlinks.get_mut().as_mut() {
                    if let Some(old_targets) = rev.targets_from_source.remove(&key) {
                        for old_target in old_targets {
                            if let Some(list) = rev.by_target.get_mut(&old_target) {
                                list.retain(|m| m.source != key);
                                if list.is_empty() {
                                    rev.by_target.remove(&old_target);
                                }
                            }
                        }
                    }
                    let mut new_targets = Vec::new();
                    let mut touched = HashSet::default();
                    for (target, item) in resolved {
                        if touched.insert(target.clone()) {
                            new_targets.push(target.clone());
                        }
                        rev.by_target.entry(target).or_default().push(item);
                    }
                    for target in &touched {
                        if let Some(list) = rev.by_target.get_mut(target) {
                            list.sort_by(|a, b| {
                                a.source
                                    .path
                                    .as_unix_str()
                                    .cmp(b.source.path.as_unix_str())
                                    .then_with(|| a.link.range.start.cmp(&b.link.range.start))
                            });
                        }
                    }
                    if !new_targets.is_empty() {
                        rev.targets_from_source.insert(key, new_targets);
                    }
                }
            }
            return;
        }

        let title_lower = note.title.to_lowercase();
        self.by_title_lower
            .entry(title_lower)
            .or_default()
            .push(key.clone());
        self.by_rel_path_lower
            .entry((
                key.worktree_id,
                strip_md_ext(key.path.as_unix_str()).to_lowercase(),
            ))
            .or_default()
            .push(key.clone());
        self.by_exact_rel_path_lower.insert(
            (key.worktree_id, key.path.as_unix_str().to_lowercase()),
            key.clone(),
        );
        self.notes.insert(key, note);
        self.cached_property_kinds = OnceLock::new();
        *self.reverse_backlinks.get_mut() = None;
    }

    pub fn remove_note(&mut self, key: &VaultNoteKey) {
        let request_seq = self.alloc_request_seq();
        self.remove_note_at(key, request_seq);
    }

    fn remove_note_at(&mut self, key: &VaultNoteKey, request_seq: u64) {
        self.note_tasks.remove(key);
        self.open_reindex_debounce.remove(key);
        self.remove_note_indices(key);
        self.note_revisions.insert(key.clone(), request_seq);
        self.cached_property_kinds = OnceLock::new();
        *self.reverse_backlinks.get_mut() = None;
    }

    pub fn remove_worktree(&mut self, worktree_id: WorktreeId, cx: &mut Context<Self>) {
        self.bump_generation(worktree_id);
        self.scan_tasks.remove(&worktree_id);
        self.open_buffers
            .retain(|k, _| k.worktree_id != worktree_id);
        self.open_reindex_debounce
            .retain(|key, _| key.worktree_id != worktree_id);
        self.note_tasks.retain(|key, _| key.worktree_id != worktree_id);
        let keys: Vec<VaultNoteKey> = self
            .notes
            .keys()
            .filter(|k| k.worktree_id == worktree_id)
            .cloned()
            .collect();
        for key in keys {
            self.remove_note(&key);
        }
        self.note_revisions
            .retain(|k, _| k.worktree_id != worktree_id);
        cx.emit(MarkdownIndexEvent::Updated);
    }

    fn remove_note_indices(&mut self, key: &VaultNoteKey) {
        if let Some(removed) = self.notes.remove(key) {
            let title_lower = removed.title.to_lowercase();
            if let Some(entries) = self.by_title_lower.get_mut(&title_lower) {
                entries.retain(|k| k != key);
                if entries.is_empty() {
                    self.by_title_lower.remove(&title_lower);
                }
            }
            let rel_key = (
                key.worktree_id,
                strip_md_ext(key.path.as_unix_str()).to_lowercase(),
            );
            if let Some(entries) = self.by_rel_path_lower.get_mut(&rel_key) {
                entries.retain(|k| k != key);
                if entries.is_empty() {
                    self.by_rel_path_lower.remove(&rel_key);
                }
            }
            self.by_exact_rel_path_lower
                .remove(&(key.worktree_id, key.path.as_unix_str().to_lowercase()));
        }
    }

    /// 取出仍停在 `key` 路径上的打开缓冲区；已释放或已改名走的记录顺手清掉。
    fn open_buffer_at(&mut self, key: &VaultNoteKey, cx: &App) -> Option<Entity<Buffer>> {
        let buffer = self.open_buffers.get(key)?.upgrade().filter(|buffer| {
            buffer.read(cx).file().is_some_and(|file| {
                file.worktree_id(cx) == key.worktree_id && file.path().as_ref() == key.path.as_ref()
            })
        });
        if buffer.is_none() {
            self.open_buffers.remove(key);
        }
        buffer
    }

    fn has_dirty_open_buffer(&mut self, key: &VaultNoteKey, cx: &App) -> bool {
        self.open_buffer_at(key, cx)
            .is_some_and(|buffer| buffer.read(cx).is_dirty())
    }

    /// 同一个缓冲区只留一条路径记录，改名后旧路径不再挡住磁盘上新建的同名笔记。
    fn track_open_buffer(&mut self, key: &VaultNoteKey, buffer: &Entity<Buffer>) {
        let buffer_id = buffer.entity_id();
        let stale_keys: Vec<VaultNoteKey> = self
            .open_buffers
            .iter()
            .filter(|(existing, weak)| *existing != key && weak.entity_id() == buffer_id)
            .map(|(existing, _)| existing.clone())
            .collect();
        for stale_key in stale_keys {
            self.open_buffers.remove(&stale_key);
            self.open_reindex_debounce.remove(&stale_key);
        }
        self.open_buffers.insert(key.clone(), buffer.downgrade());
    }

    fn should_apply_disk_note_update(
        &mut self,
        key: &VaultNoteKey,
        request_seq: u64,
        worktree_id: WorktreeId,
        generation: u64,
        cx: &App,
    ) -> bool {
        if self.generation_for(worktree_id) != generation {
            return false;
        }
        if self.has_dirty_open_buffer(key, cx) {
            return false;
        }
        self.accepts_request_seq(key, request_seq)
    }

    /// 只接受比当前已应用请求更新的结果，避免慢扫描覆盖新内容。
    fn accepts_request_seq(&self, key: &VaultNoteKey, request_seq: u64) -> bool {
        request_seq > self.note_revisions.get(key).copied().unwrap_or(0)
    }

    pub fn index_worktree(&mut self, worktree: Entity<Worktree>, cx: &mut Context<Self>) {
        let Some(local) = worktree.read(cx).as_local() else {
            return;
        };
        let worktree_id = worktree.read(cx).id();
        let fs = local.fs().clone();
        let snapshot = worktree.read(cx).snapshot();
        let generation = self.generation_for(worktree_id);
        // 全库扫描只占一个请求序号；较晚发起的单篇请求序号更大，可覆盖它。
        let request_seq = self.alloc_request_seq();

        let mut paths = Vec::new();
        for entry in snapshot.entries(false, 0) {
            if entry.is_file() && is_indexable_markdown_path(&entry.path) {
                paths.push((entry.path.clone(), worktree.read(cx).absolutize(&entry.path)));
            }
        }

        let task = cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_spawn(async move {
                    let mut results = Vec::with_capacity(paths.len());
                    for (rel_path, abs_path) in paths {
                        if let Ok(text) = fs.load(&abs_path).await {
                            let key = VaultNoteKey {
                                worktree_id,
                                path: rel_path,
                            };
                            let title = key.title();
                            let (links, properties) = parse_note_index_data(&text);
                            results.push(IndexedNote {
                                key,
                                title,
                                links,
                                properties,
                            });
                        }
                    }
                    results
                })
                .await;

            this.update(cx, |this, cx| {
                this.scan_tasks.remove(&worktree_id);
                if this.generation_for(worktree_id) != generation {
                    return;
                }
                let mut changed = false;
                for note in parsed {
                    if this.should_apply_disk_note_update(
                        &note.key,
                        request_seq,
                        worktree_id,
                        generation,
                        cx,
                    ) {
                        this.apply_parsed_note(note, request_seq);
                        changed = true;
                    }
                }
                if changed {
                    cx.emit(MarkdownIndexEvent::Updated);
                }
            })
            .ok();
        });
        self.scan_tasks.insert(worktree_id, task);
    }

    pub fn schedule_note_reindex_from_disk(
        &mut self,
        worktree: Entity<Worktree>,
        rel_path: Arc<RelPath>,
        cx: &mut Context<Self>,
    ) {
        if !is_indexable_markdown_path(&rel_path) {
            return;
        }
        let Some(local) = worktree.read(cx).as_local() else {
            return;
        };
        let worktree_id = worktree.read(cx).id();
        let key = VaultNoteKey {
            worktree_id,
            path: rel_path.clone(),
        };
        // 自身保存或干净缓冲：内存正文已经是最新事实来源，跳过回读磁盘，
        // 避免保存刚写完时的读盘时序覆盖正确索引。
        if self
            .open_buffer_at(&key, cx)
            .is_some_and(|buffer| !buffer.read(cx).is_dirty())
        {
            return;
        }
        let abs_path = worktree.read(cx).absolutize(&rel_path);
        let fs = local.fs().clone();
        let generation = self.generation_for(worktree_id);
        let request_seq = self.alloc_request_seq();
        let task_key = key.clone();

        let task = cx.spawn(async move |this, cx| {
            let parsed_key = key.clone();
            let loaded = cx
                .background_spawn(async move {
                    match fs.load(&abs_path).await {
                        Ok(text) => {
                            let title = parsed_key.title();
                            let (links, properties) = parse_note_index_data(&text);
                            DiskNoteLoad::Found(IndexedNote {
                                key: parsed_key,
                                title,
                                links,
                                properties,
                            })
                        }
                        Err(error) if index_error_is_not_found(&error) => DiskNoteLoad::NotFound,
                        Err(_error) => DiskNoteLoad::Retry,
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.note_tasks.remove(&key);
                // 瞬时读取失败保留上一次有效索引，不误删反链。
                if matches!(loaded, DiskNoteLoad::Retry) {
                    return;
                }
                if !this.should_apply_disk_note_update(
                    &key,
                    request_seq,
                    worktree_id,
                    generation,
                    cx,
                ) {
                    return;
                }
                match loaded {
                    DiskNoteLoad::Found(note) => this.apply_parsed_note(note, request_seq),
                    DiskNoteLoad::NotFound => this.remove_note_at(&key, request_seq),
                    DiskNoteLoad::Retry => unreachable!(),
                }
                cx.emit(MarkdownIndexEvent::Updated);
            })
            .ok();
        });
        self.note_tasks.insert(task_key, task);
    }

    /// 保存、重载或改名后立即按缓冲区正文重建这篇笔记的索引。
    pub fn reindex_open_buffer(
        &mut self,
        worktree_id: WorktreeId,
        rel_path: Arc<RelPath>,
        buffer: &Entity<Buffer>,
        cx: &mut Context<Self>,
    ) {
        if !is_indexable_markdown_path(&rel_path) {
            return;
        }
        let key = VaultNoteKey {
            worktree_id,
            path: rel_path,
        };
        self.track_open_buffer(&key, buffer);
        self.open_reindex_debounce.remove(&key);
        let source = buffer.read(cx).text();
        self.upsert_note_source(key, &source);
        cx.emit(MarkdownIndexEvent::Updated);
    }

    /// 打开缓冲区连续输入时合并重索引，避免逐字拷贝全文、重建链接与属性。
    pub fn schedule_open_buffer_reindex(
        &mut self,
        worktree_id: WorktreeId,
        rel_path: Arc<RelPath>,
        buffer: &Entity<Buffer>,
        cx: &mut Context<Self>,
    ) {
        if !is_indexable_markdown_path(&rel_path) {
            return;
        }
        let key = VaultNoteKey {
            worktree_id,
            path: rel_path,
        };
        self.track_open_buffer(&key, buffer);
        let debounce_key = key.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(OPEN_BUFFER_REINDEX_DEBOUNCE_MS))
                .await;
            this.update(cx, |this, cx| {
                this.open_reindex_debounce.remove(&debounce_key);
                let Some(buffer) = this.open_buffer_at(&debounce_key, cx) else {
                    return;
                };
                let source = buffer.read(cx).text();
                this.upsert_note_source(debounce_key, &source);
                cx.emit(MarkdownIndexEvent::Updated);
            })
            .ok();
        });
        self.open_reindex_debounce.insert(key, task);
    }

    fn lookup_rel_path(
        &self,
        worktree_id: WorktreeId,
        rel_path_lower: &str,
        has_explicit_ext: bool,
    ) -> WikilinkResolution {
        if has_explicit_ext {
            return match self
                .by_exact_rel_path_lower
                .get(&(worktree_id, rel_path_lower.to_string()))
            {
                Some(key) => WikilinkResolution::Unique(key.clone()),
                None => WikilinkResolution::Unresolved,
            };
        }
        match self
            .by_rel_path_lower
            .get(&(worktree_id, rel_path_lower.to_string()))
        {
            Some(candidates) => match candidates.as_slice() {
                [] => WikilinkResolution::Unresolved,
                [single] => WikilinkResolution::Unique(single.clone()),
                many => WikilinkResolution::Ambiguous(many.to_vec()),
            },
            None => WikilinkResolution::Unresolved,
        }
    }

    pub fn resolve_link(&self, from: &VaultNoteKey, raw_target: &str) -> WikilinkResolution {
        let normalized = normalize_link_target(raw_target);
        if normalized.is_empty() {
            return WikilinkResolution::Unresolved;
        }

        let is_explicit_relative = normalized.starts_with("./")
            || normalized.starts_with("../")
            || normalized == "."
            || normalized == "..";
        let is_vault_rooted = normalized.starts_with('/');
        let has_explicit_ext = has_markdown_ext(&normalized);
        let target_key = if has_explicit_ext {
            normalized.to_lowercase()
        } else {
            strip_md_ext(&normalized).to_lowercase()
        };

        // Explicit `./` or `../` targets resolve strictly relative to the source note directory.
        if is_explicit_relative {
            let joined = match from.path.parent() {
                Some(parent) if !parent.is_empty() => {
                    format!("{}/{}", parent.as_unix_str().to_lowercase(), target_key)
                }
                _ => target_key,
            };
            let Some(resolved_rel) = normalize_rel_segments(&joined) else {
                return WikilinkResolution::Unresolved;
            };
            return self.lookup_rel_path(from.worktree_id, &resolved_rel, has_explicit_ext);
        }

        // Non-prefixed targets try the source note directory first unless explicitly vault-rooted.
        if !is_vault_rooted
            && let Some(parent) = from.path.parent()
            && !parent.is_empty()
        {
            let joined = format!("{}/{}", parent.as_unix_str().to_lowercase(), target_key);
            if let Some(resolved_rel) = normalize_rel_segments(&joined) {
                let res = self.lookup_rel_path(from.worktree_id, &resolved_rel, has_explicit_ext);
                if !matches!(res, WikilinkResolution::Unresolved) {
                    return res;
                }
            }
        }

        // Next try vault-root relative path match.
        if let Some(resolved_rel) = normalize_rel_segments(&target_key) {
            let res = self.lookup_rel_path(from.worktree_id, &resolved_rel, has_explicit_ext);
            if !matches!(res, WikilinkResolution::Unresolved) {
                return res;
            }
        }

        // Finally fall back to unambiguous title/stem match only when neither path nor extension is fixed.
        if !is_vault_rooted
            && !has_explicit_ext
            && !normalized.contains('/')
            && let Some(candidates) = self.by_title_lower.get(&target_key)
        {
            return match candidates.as_slice() {
                [] => WikilinkResolution::Unresolved,
                [single] => WikilinkResolution::Unique(single.clone()),
                many => WikilinkResolution::Ambiguous(many.to_vec()),
            };
        }

        WikilinkResolution::Unresolved
    }

    fn build_reverse_backlinks(&self) -> ReverseBacklinkIndex {
        let mut by_target: HashMap<VaultNoteKey, Vec<BacklinkMatch>> = HashMap::default();
        let mut targets_from_source: HashMap<VaultNoteKey, Vec<VaultNoteKey>> = HashMap::default();
        for note in self.notes.values() {
            let mut seen_targets = HashSet::default();
            let mut source_targets = Vec::new();
            for link in &note.links {
                let WikilinkResolution::Unique(target) =
                    self.resolve_link(&note.key, &link.raw_target)
                else {
                    continue;
                };
                if seen_targets.insert(target.clone()) {
                    source_targets.push(target.clone());
                }
                by_target.entry(target).or_default().push(BacklinkMatch {
                    source: note.key.clone(),
                    source_title: note.title.clone(),
                    link: link.clone(),
                });
            }
            if !source_targets.is_empty() {
                targets_from_source.insert(note.key.clone(), source_targets);
            }
        }
        for matches in by_target.values_mut() {
            matches.sort_by(|a, b| {
                a.source
                    .path
                    .as_unix_str()
                    .cmp(b.source.path.as_unix_str())
                    .then_with(|| a.link.range.start.cmp(&b.link.range.start))
            });
        }
        ReverseBacklinkIndex {
            by_target,
            targets_from_source,
        }
    }

    fn ensure_reverse_backlinks(&self) -> parking_lot::MappedMutexGuard<'_, ReverseBacklinkIndex> {
        let guard = self.reverse_backlinks.lock();
        parking_lot::MutexGuard::map(guard, |slot| {
            slot.get_or_insert_with(|| self.build_reverse_backlinks())
        })
    }

    pub fn backlink_count_for(&self, target: &VaultNoteKey) -> usize {
        self.ensure_reverse_backlinks()
            .by_target
            .get(target)
            .map_or(0, Vec::len)
    }

    pub fn backlinks_for(&self, target: &VaultNoteKey) -> Vec<BacklinkMatch> {
        self.ensure_reverse_backlinks()
            .by_target
            .get(target)
            .cloned()
            .unwrap_or_default()
    }

    pub fn grouped_backlinks_for(&self, target: &VaultNoteKey) -> Vec<GroupedBacklink> {
        let matches = self.backlinks_for(target);
        let mut grouped: Vec<GroupedBacklink> = Vec::new();
        for item in matches {
            if let Some(last) = grouped.last_mut()
                && last.source == item.source
            {
                last.occurrences
                    .push(BacklinkOccurrence { link: item.link });
                continue;
            }
            let folder_label = item
                .source
                .path
                .parent()
                .filter(|parent| !parent.is_empty())
                .map(|parent| parent.as_unix_str().to_string());
            grouped.push(GroupedBacklink {
                source: item.source,
                source_title: item.source_title,
                folder_label,
                occurrences: vec![BacklinkOccurrence { link: item.link }],
            });
        }
        grouped
    }

    /// Returns all notes whose links could be affected by renaming `target` (including
    /// ambiguous basename references matching `target.title()`).
    pub fn impact_of_renaming(&self, target: &VaultNoteKey) -> Vec<BacklinkMatch> {
        let target_stem_lower = target.title().to_lowercase();
        let mut seen = HashSet::default();
        let mut matches = Vec::new();
        for note in self.notes.values() {
            for link in &note.links {
                let affected = match self.resolve_link(&note.key, &link.raw_target) {
                    WikilinkResolution::Unique(resolved) => resolved == *target,
                    WikilinkResolution::Ambiguous(candidates) => candidates.contains(target),
                    WikilinkResolution::Unresolved => {
                        strip_md_ext(&link.normalized_target).to_lowercase() == target_stem_lower
                    }
                };
                if affected && seen.insert((note.key.clone(), link.range.clone())) {
                    matches.push(BacklinkMatch {
                        source: note.key.clone(),
                        source_title: note.title.clone(),
                        link: link.clone(),
                    });
                }
            }
        }
        matches.sort_by(|a, b| {
            a.source
                .path
                .as_unix_str()
                .cmp(b.source.path.as_unix_str())
                .then_with(|| a.link.range.start.cmp(&b.link.range.start))
        });
        matches
    }

    pub fn complete_targets(&self, query: &str) -> Vec<NoteTarget> {
        let query_lower = query.trim().to_lowercase();
        let mut targets = self
            .notes
            .values()
            .filter(|note| {
                if query_lower.is_empty() {
                    true
                } else {
                    note.title.to_lowercase().contains(&query_lower)
                        || note
                            .key
                            .path
                            .as_unix_str()
                            .to_lowercase()
                            .contains(&query_lower)
                }
            })
            .map(|note| {
                let is_ambiguous_title = self
                    .by_title_lower
                    .get(&note.title.to_lowercase())
                    .is_some_and(|list| list.len() > 1);
                NoteTarget {
                    key: note.key.clone(),
                    title: note.title.clone(),
                    relative_path: strip_md_ext(note.key.path.as_unix_str()).to_string(),
                    is_ambiguous_title,
                }
            })
            .collect::<Vec<_>>();
        targets.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        targets
    }

    pub fn property_names_and_kinds(&self) -> Arc<HashMap<String, HashSet<PropertyKind>>> {
        self.cached_property_kinds
            .get_or_init(|| {
                let mut map: HashMap<String, HashSet<PropertyKind>> = HashMap::default();
                for note in self.notes.values() {
                    for prop in &note.properties {
                        map.entry(prop.key.clone()).or_default().insert(prop.kind);
                    }
                }
                Arc::new(map)
            })
            .clone()
    }
}

pub fn is_indexable_markdown_path(path: &RelPath) -> bool {
    let unix = path.as_unix_str();
    if unix.starts_with(".obsidian/")
        || unix == ".obsidian"
        || unix.contains("/.obsidian/")
        || unix.starts_with(".git/")
        || unix.contains("/.git/")
    {
        return false;
    }
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

fn note_title_from_path(path: &RelPath) -> String {
    path.file_stem()
        .unwrap_or_else(|| path.as_unix_str())
        .to_string()
}

fn strip_md_ext(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.len() >= 9 && bytes[bytes.len() - 9..].eq_ignore_ascii_case(b".markdown") {
        &path[..path.len() - 9]
    } else if bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".md") {
        &path[..path.len() - 3]
    } else {
        path
    }
}

fn has_markdown_ext(path: &str) -> bool {
    strip_md_ext(path).len() != path.len()
}

fn normalize_link_target(raw: &str) -> String {
    let before_heading = raw.split('#').next().unwrap_or(raw);
    before_heading.trim().replace('\\', "/")
}

fn normalize_rel_segments(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

pub fn safe_vault_note_rel_path(note_dir: &RelPath, raw_target: &str) -> Option<Arc<RelPath>> {
    let target_without_heading = raw_target.split('#').next().unwrap_or(raw_target);
    let trimmed = target_without_heading.trim().trim_start_matches("./");
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\\') {
        return None;
    }
    let mut parts: Vec<String> = note_dir.components().map(|c| c.to_string()).collect();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            ".obsidian" | ".git" => return None,
            other => parts.push(other.to_string()),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    let with_ext = if joined.ends_with(".md") || joined.ends_with(".markdown") {
        joined
    } else {
        format!("{joined}.md")
    };
    RelPath::from_unix_str(&with_ext).ok().map(|p| p.into_arc())
}

pub fn parse_note_index_data(source: &str) -> (Vec<IndexedLink>, Vec<IndexedProperty>) {
    let (body_start, properties) = extract_frontmatter_properties(source);
    let base_line = source[..body_start].bytes().filter(|&b| b == b'\n').count() as u32;
    let mut links = Vec::new();
    extract_links(&source[body_start..], body_start, base_line, &mut links);
    (links, properties)
}

/// 属性与编辑器属性面板共用 [`parse_frontmatter`]；返回正文起点与属性列表。
fn extract_frontmatter_properties(source: &str) -> (usize, Vec<IndexedProperty>) {
    let (block_end, entries) = match parse_frontmatter(source) {
        FrontmatterParseResult::None => return (0, Vec::new()),
        // 属性区格式有误时编辑器拒绝写回，索引同样不收属性，只跳过属性区再找正文链接。
        FrontmatterParseResult::InvalidYaml { range, .. } => (range.end, Vec::new()),
        FrontmatterParseResult::Parsed {
            block_range,
            entries,
            ..
        } => (block_range.end, entries),
    };
    let body_start = source[block_end..]
        .find('\n')
        .map_or(source.len(), |newline| block_end + newline + 1);
    let properties = entries
        .into_iter()
        .map(|entry| {
            let raw_value = match &entry.value {
                PropertyValue::Opaque => source[entry.entry_range.clone()]
                    .split_once(':')
                    .map_or("", |(_, value)| value)
                    .trim()
                    .to_string(),
                value => value.display_text(),
            };
            IndexedProperty {
                kind: entry.value.kind(),
                raw_value,
                key: entry.key,
            }
        })
        .collect();
    (body_start, properties)
}

const MAX_LINK_EXCERPT_CHARS: usize = 96;

fn clean_link_excerpt(raw_line: &str) -> Option<Arc<str>> {
    let mut s = raw_line.trim_end_matches('\r').trim();
    loop {
        let next = s.trim_start_matches(['#', '>', '-', '*', '+']).trim_start();
        let next = next
            .strip_prefix("[ ]")
            .or_else(|| next.strip_prefix("[x]"))
            .or_else(|| next.strip_prefix("[X]"))
            .map(str::trim_start)
            .unwrap_or(next);
        if next.len() == s.len() {
            break;
        }
        s = next;
    }
    if s.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(s.len().min(MAX_LINK_EXCERPT_CHARS * 3));
    let mut truncated = false;
    for (char_count, ch) in s.chars().enumerate() {
        if char_count >= MAX_LINK_EXCERPT_CHARS {
            truncated = true;
            break;
        }
        out.push(if ch == '\t' { ' ' } else { ch });
    }
    if truncated {
        out.push('…');
    }
    Some(Arc::from(out))
}

fn line_slice_at(text: &str, line_start: usize) -> &str {
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |lf| line_start + lf);
    &text[line_start..line_end]
}

fn extract_links(text: &str, base_offset: usize, base_line: u32, out: &mut Vec<IndexedLink>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut current_line = base_line;
    let mut line_start = 0usize;
    let mut in_fenced_code = false;
    let mut fence_char = b'`';
    let mut fence_len = 0usize;
    let mut at_line_start = true;
    let mut inline_code_ticks = 0usize;

    while i < bytes.len() {
        if at_line_start {
            let line_rest = &text[i..];
            let trimmed = line_rest.trim_start_matches([' ', '\t']);
            let indent = line_rest.len() - trimmed.len();
            if let Some(first) = trimmed.as_bytes().first().copied()
                && (first == b'`' || first == b'~')
            {
                let count = trimmed.bytes().take_while(|b| *b == first).count();
                if count >= 3 {
                    if !in_fenced_code {
                        in_fenced_code = true;
                        fence_char = first;
                        fence_len = count;
                        inline_code_ticks = 0;
                        i += indent + count;
                        at_line_start = false;
                        continue;
                    } else if first == fence_char
                        && count >= fence_len
                        && trimmed[count..]
                            .split('\n')
                            .next()
                            .is_some_and(|rest| rest.trim().is_empty())
                    {
                        in_fenced_code = false;
                        i += indent + count;
                        at_line_start = false;
                        continue;
                    }
                }
            }
        }

        if bytes[i] == b'\n' {
            at_line_start = true;
            current_line += 1;
            i += 1;
            line_start = i;
            continue;
        }
        at_line_start = false;

        if in_fenced_code {
            i += 1;
            continue;
        }

        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|b| **b == b'`').count();
            if inline_code_ticks == 0 {
                inline_code_ticks = ticks;
            } else if ticks == inline_code_ticks {
                inline_code_ticks = 0;
            }
            i += ticks;
            continue;
        }

        if inline_code_ticks > 0 {
            i += 1;
            continue;
        }

        // Skip escaped brackets `\[`.
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }

        if bytes[i..].starts_with(b"[[")
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(close_rel) = text[i + 2..].find("]]")
            && !text[i + 2..i + 2 + close_rel].contains('\n')
        {
            let inner = &text[i + 2..i + 2 + close_rel];
            let (raw_target, display) = match inner.split_once('|') {
                Some((t, d)) => (t.trim().to_string(), Some(d.trim().to_string())),
                None => (inner.trim().to_string(), None),
            };
            let normalized_target = normalize_link_target(&raw_target);
            if !normalized_target.is_empty() {
                let excerpt = clean_link_excerpt(line_slice_at(text, line_start));
                out.push(IndexedLink {
                    raw_target,
                    normalized_target,
                    display,
                    range: base_offset + i..base_offset + i + 2 + close_rel + 2,
                    line: current_line,
                    excerpt,
                    is_wikilink: true,
                });
            }
            i += 2 + close_rel + 2;
            continue;
        }

        if bytes[i] == b'['
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(label_end) = text[i + 1..].find("](")
            && !text[i + 1..i + 1 + label_end].contains(['\n', '['])
        {
            let url_start = i + 1 + label_end + 2;
            if let Some(url_end) = text[url_start..].find(')')
                && !text[url_start..url_start + url_end].contains('\n')
            {
                let label = text[i + 1..i + 1 + label_end].trim();
                let raw_url = text[url_start..url_start + url_end]
                    .trim()
                    .trim_matches(['<', '>']);
                if !raw_url.is_empty()
                    && !raw_url.contains("://")
                    && !raw_url.starts_with('#')
                    && !raw_url.starts_with("mailto:")
                {
                    let normalized_target = normalize_link_target(raw_url);
                    if !normalized_target.is_empty() {
                        let excerpt = clean_link_excerpt(line_slice_at(text, line_start));
                        out.push(IndexedLink {
                            raw_target: raw_url.to_string(),
                            normalized_target,
                            display: (!label.is_empty()).then(|| label.to_string()),
                            range: base_offset + i..base_offset + url_start + url_end + 1,
                            line: current_line,
                            excerpt,
                            is_wikilink: false,
                        });
                    }
                }
                i = url_start + url_end + 1;
                continue;
            }
        }

        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use util::rel_path::rel_path;

    fn key(path: &str) -> VaultNoteKey {
        VaultNoteKey {
            worktree_id: WorktreeId::from_usize(1),
            path: Arc::from(rel_path(path)),
        }
    }

    fn parsed_note(key: &VaultNoteKey, source: &str) -> IndexedNote {
        let (links, properties) = parse_note_index_data(source);
        IndexedNote {
            key: key.clone(),
            title: key.title(),
            links,
            properties,
        }
    }

    #[test]
    fn request_seq_lets_newer_single_result_override_older_scan() {
        let note = key("note.md");
        let mut index = MarkdownVaultIndex::new();
        // 单篇请求序号 2 先到；随后到达的旧扫描序号 1 必须被拒。
        index.apply_parsed_note(parsed_note(&note, "[[B]]"), 2);
        assert!(!index.accepts_request_seq(&note, 1));
        assert_eq!(index.get_note(&note).unwrap().links[0].raw_target, "B");
        // 更晚的请求仍可覆盖。
        assert!(index.accepts_request_seq(&note, 3));
    }

    #[test]
    fn generation_is_isolated_per_worktree() {
        let mut index = MarkdownVaultIndex::new();
        let worktree_a = WorktreeId::from_usize(1);
        let worktree_b = WorktreeId::from_usize(2);
        assert_eq!(index.generation_for(worktree_a), 0);
        index.bump_generation(worktree_a);
        assert_eq!(index.generation_for(worktree_a), 1);
        // 递增一个库的代际不能误伤另一个正在扫描的库。
        assert_eq!(index.generation_for(worktree_b), 0);
    }

    #[test]
    fn transient_read_error_is_not_treated_as_missing_file() {
        let not_found = anyhow::anyhow!(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "gone"
        ));
        let denied = anyhow::anyhow!(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied"
        ));
        assert!(index_error_is_not_found(&not_found));
        assert!(!index_error_is_not_found(&denied));
    }

    #[test]
    fn extracts_wikilinks_markdown_links_and_properties_while_skipping_code() {
        let doc = "\
---
title: 中文笔记
done: true
count: 42
due: 2026-11-21
tags:
  - work
  - obsidian
custom:
  nested: kept
---
正文链接 [[目标笔记]] 与 [[sub/另一篇|别名]]，以及 [相对](sub/第三篇.md)。
忽略 `[[行内代码]]` 和外部 [web](https://example.com)。
```markdown
[[代码块内忽略]]
```
";
        let (links, props) = parse_note_index_data(doc);
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].raw_target, "目标笔记");
        assert!(links[0].is_wikilink);
        assert_eq!(links[1].raw_target, "sub/另一篇");
        assert_eq!(links[1].display.as_deref(), Some("别名"));
        assert_eq!(links[2].raw_target, "sub/第三篇.md");
        assert!(!links[2].is_wikilink);

        assert_eq!(props[0].kind, PropertyKind::Text);
        assert_eq!(props[1].kind, PropertyKind::Checkbox);
        assert_eq!(props[2].kind, PropertyKind::Number);
        assert_eq!(props[3].kind, PropertyKind::Date);
        assert_eq!(props[4].kind, PropertyKind::Tags);
        assert_eq!(props[5].kind, PropertyKind::Unknown);
    }

    /// 索引与编辑器读同一套规则：`...` 结束符、空 `tags:`、行内注释与括号列表后的注释。
    #[test]
    fn index_properties_follow_shared_frontmatter_rules() {
        let doc = "---\ntags:\ntitle: 你好 # 备注\nquoted: \"带 # 号\" # 备注\naliases: [甲, 乙] # 备注\ndone: True\n...\n正文 [[目标]]\n";
        let (links, props) = parse_note_index_data(doc);
        let summary: Vec<_> = props
            .iter()
            .map(|prop| (prop.key.as_str(), prop.kind, prop.raw_value.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                ("tags", PropertyKind::Tags, ""),
                ("title", PropertyKind::Text, "你好"),
                ("quoted", PropertyKind::Text, "带 # 号"),
                ("aliases", PropertyKind::List, "甲, 乙"),
                ("done", PropertyKind::Text, "True"),
            ]
        );
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].raw_target, "目标");
        assert_eq!(links[0].line, 7);

        let (links, props) = parse_note_index_data("---\n  bad: indent\n---\n[[正文链接]]\n");
        assert!(props.is_empty(), "格式有误的属性区不收属性");
        assert_eq!(links.len(), 1);
    }

    #[test]
    fn resolves_ambiguity_and_updates_backlinks_incrementally() {
        let mut index = MarkdownVaultIndex::new();
        let a_dup = key("a/同名.md");
        let b_dup = key("b/同名.md");
        let source = key("index.md");
        let unique = key("唯一.md");

        index.upsert_note_source(a_dup.clone(), "# A");
        index.upsert_note_source(b_dup.clone(), "# B");
        index.upsert_note_source(unique.clone(), "# Unique");
        index.upsert_note_source(source.clone(), "[[同名]] [[a/同名]] [[唯一]]");

        // Ambiguous basename does not silently resolve to either duplicate.
        assert_eq!(
            index.resolve_link(&source, "同名"),
            WikilinkResolution::Ambiguous(vec![a_dup.clone(), b_dup.clone()])
        );
        // Path-qualified link resolves unambiguously.
        assert_eq!(
            index.resolve_link(&source, "a/同名"),
            WikilinkResolution::Unique(a_dup.clone())
        );

        assert_eq!(index.backlinks_for(&unique).len(), 1);
        assert_eq!(index.backlinks_for(&a_dup).len(), 1);
        assert_eq!(index.backlinks_for(&b_dup).len(), 0);
        // Rename impact still warns about ambiguous basename references.
        assert_eq!(index.impact_of_renaming(&b_dup).len(), 1);

        // Removing source removes backlinks (no ghost backlinks).
        index.remove_note(&source);
        assert!(index.backlinks_for(&unique).is_empty());
        assert!(index.backlinks_for(&a_dup).is_empty());
    }

    #[test]
    fn cjk_frontmatter_values_across_byte_10_do_not_panic() {
        let mut index = MarkdownVaultIndex::default();
        let key = VaultNoteKey {
            worktree_id: WorktreeId::from_usize(1),
            path: Arc::from(rel_path("中文笔记.md")),
        };
        index.upsert_note_source(
            key,
            "---\ntitle: P5 综合实机验收\ncreated: 2026-11-22\ndt: 2026-11-22T01:30\n---\n\n正文\n",
        );
        let kinds = index.property_names_and_kinds();
        assert!(
            kinds
                .get("title")
                .is_some_and(|s| s.contains(&PropertyKind::Text))
        );
        assert!(
            kinds
                .get("created")
                .is_some_and(|s| s.contains(&PropertyKind::Date))
        );
        assert!(
            kinds
                .get("dt")
                .is_some_and(|s| s.contains(&PropertyKind::DateTime))
        );
    }

    #[test]
    fn explicit_relative_links_respect_extension_and_stay_scoped() {
        let mut index = MarkdownVaultIndex::default();
        let root_md = key("Note.md");
        let daily_markdown = key("Daily/Note.markdown");
        let daily_today = key("Daily/Today.md");

        index.upsert_note_source(root_md.clone(), "# Root md");
        index.upsert_note_source(daily_markdown.clone(), "# Daily markdown");
        index.upsert_note_source(daily_today.clone(), "# Today");

        // `./Note.md` must neither match `Daily/Note.markdown` nor jump to root `Note.md`.
        assert_eq!(
            index.resolve_link(&daily_today, "./Note.md"),
            WikilinkResolution::Unresolved
        );
        assert_eq!(
            index.resolve_link(&daily_today, "./Note.markdown"),
            WikilinkResolution::Unique(daily_markdown)
        );
        // `../Note.md` resolves relative to `Daily/` -> root `Note.md`.
        assert_eq!(
            index.resolve_link(&daily_today, "../Note.md"),
            WikilinkResolution::Unique(root_md)
        );
        // Escaping above vault root is unresolved.
        assert_eq!(
            index.resolve_link(&daily_today, "../../Note.md"),
            WikilinkResolution::Unresolved
        );
    }

    #[gpui::test]
    async fn late_disk_reindex_never_overwrites_unsaved_buffer_or_newer_revision(
        cx: &mut gpui::TestAppContext,
    ) {
        use fs::{FakeFs, Fs as _};
        use language::{DiskState, File, LocalFile};
        use std::path::PathBuf;
        use util::paths::PathStyle;

        struct TestNoteFile {
            worktree_id: WorktreeId,
            path: Arc<RelPath>,
        }

        impl File for TestNoteFile {
            fn as_local(&self) -> Option<&dyn LocalFile> {
                None
            }

            fn path(&self) -> &Arc<RelPath> {
                &self.path
            }

            fn full_path(&self, _: &App) -> PathBuf {
                PathBuf::from("/vault").join(self.path.as_unix_str())
            }

            fn file_system_abs_path(&self, _: &App) -> Option<PathBuf> {
                Some(PathBuf::from("/vault").join(self.path.as_unix_str()))
            }

            fn disk_state(&self) -> DiskState {
                DiskState::Present {
                    mtime: fs::MTime::from_seconds_and_nanos(1, 0),
                    size: 0,
                }
            }

            fn file_name<'a>(&'a self, _: &'a App) -> &'a str {
                self.path.file_name().unwrap_or("note.md")
            }

            fn worktree_id(&self, _: &App) -> WorktreeId {
                self.worktree_id
            }

            fn to_proto(&self, _: &App) -> rpc::proto::File {
                unimplemented!()
            }

            fn is_private(&self) -> bool {
                false
            }

            fn path_style(&self, _: &App) -> PathStyle {
                PathStyle::local()
            }
        }

        cx.update(|cx| {
            let settings_store = settings::SettingsStore::test(cx);
            cx.set_global(settings_store);
        });

        let fs = FakeFs::new(cx.executor());
        fs.create_dir(std::path::Path::new("/vault"))
            .await
            .expect("create vault dir");
        fs.insert_file("/vault/note.md", b"[[old_disk_link]]".to_vec())
            .await;

        let worktree = Worktree::local(
            std::path::PathBuf::from("/vault"),
            true,
            fs.clone(),
            Default::default(),
            true,
            WorktreeId::from_usize(1),
            &mut cx.to_async(),
        )
        .await
        .expect("local worktree");
        cx.executor().run_until_parked();

        let index = cx.new(|_| MarkdownVaultIndex::new());
        let note_rel: Arc<RelPath> = Arc::from(rel_path("note.md"));
        let note_key = VaultNoteKey {
            worktree_id: worktree.read_with(cx, |w, _| w.id()),
            path: note_rel.clone(),
        };

        let buffer = cx.new(|cx| {
            let mut buf = Buffer::local("[[old_disk_link]]", cx);
            buf.file_updated(
                Arc::new(TestNoteFile {
                    worktree_id: note_key.worktree_id,
                    path: note_rel.clone(),
                }),
                cx,
            );
            buf
        });

        // User adds an unsaved link in the open buffer.
        buffer.update(cx, |buf, cx| {
            buf.edit([(0..buf.len(), "[[unsaved_link]]")], None, cx);
            assert!(buf.is_dirty());
        });
        index.update(cx, |idx, cx| {
            idx.schedule_open_buffer_reindex(note_key.worktree_id, note_rel.clone(), &buffer, cx);
        });
        // 打开缓冲区的重索引带轻量防抖，推进确定性时钟让其落地。
        cx.executor()
            .advance_clock(Duration::from_millis(OPEN_BUFFER_REINDEX_DEBOUNCE_MS + 50));
        cx.executor().run_until_parked();

        // A background disk reindex or full worktree scan starts while disk still has old_disk_link.
        index.update(cx, |idx, cx| {
            idx.schedule_note_reindex_from_disk(worktree.clone(), note_rel.clone(), cx);
            idx.index_worktree(worktree.clone(), cx);
        });
        cx.executor().run_until_parked();

        index.read_with(cx, |idx, _| {
            let note = idx.get_note(&note_key).expect("indexed note");
            assert_eq!(note.links.len(), 1);
            assert_eq!(note.links[0].raw_target, "unsaved_link");
        });

        // Even for clean revisions, an older disk task completing after a newer in-memory update is ignored.
        let clean_key = key("clean.md");
        fs.insert_file("/vault/clean.md", b"[[stale_disk]]".to_vec())
            .await;
        index.update(cx, |idx, cx| {
            idx.schedule_note_reindex_from_disk(
                worktree.clone(),
                Arc::from(rel_path("clean.md")),
                cx,
            );
            idx.upsert_note_source(
                VaultNoteKey {
                    worktree_id: note_key.worktree_id,
                    path: clean_key.path.clone(),
                },
                "[[newer_memory]]",
            );
        });
        cx.executor().run_until_parked();

        index.read_with(cx, |idx, _| {
            let note = idx
                .get_note(&VaultNoteKey {
                    worktree_id: note_key.worktree_id,
                    path: clean_key.path,
                })
                .expect("clean note");
            assert_eq!(note.links[0].raw_target, "newer_memory");
        });
    }

    #[test]
    fn extracts_link_lines_cjk_excerpts_and_grouped_backlinks() {
        let mut index = MarkdownVaultIndex::new();
        let target = key("主题/设计手记.md");
        let source_a = key("项目记录/会议纪要.md");
        let source_b = key("随笔.md");

        index.upsert_note_source(target.clone(), "# 设计手记\n");
        let long_prefix = "讨论".repeat(55);
        index.upsert_note_source(
            source_a,
            &format!(
                "---\ntitle: 会议\n---\n- [ ] 请核对 [[设计手记]] 的方案\n> {long_prefix} [[设计手记|别名]]\n"
            ),
        );
        index.upsert_note_source(source_b, "参考 [[设计手记]]\n");

        let grouped = index.grouped_backlinks_for(&target);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].source_title, "随笔");
        assert_eq!(grouped[0].folder_label, None);
        assert_eq!(grouped[0].occurrences.len(), 1);
        assert_eq!(grouped[0].occurrences[0].link.line, 0);

        assert_eq!(grouped[1].source_title, "会议纪要");
        assert_eq!(grouped[1].folder_label.as_deref(), Some("项目记录"));
        assert_eq!(grouped[1].occurrences.len(), 2);
        assert_eq!(grouped[1].occurrences[0].link.line, 3);
        assert_eq!(
            grouped[1].occurrences[0].link.excerpt.as_deref(),
            Some("请核对 [[设计手记]] 的方案")
        );
        assert_eq!(grouped[1].occurrences[1].link.line, 4);
        assert!(
            grouped[1].occurrences[1]
                .link
                .excerpt
                .as_ref()
                .is_some_and(|ex| ex.ends_with('…') && ex.chars().count() == 97)
        );
        assert!(safe_vault_note_rel_path(rel_path("项目记录"), "../逃逸/../../越界").is_none());
        assert_eq!(
            safe_vault_note_rel_path(rel_path("项目记录"), "新笔记#标题")
                .as_ref()
                .map(|p| p.as_unix_str()),
            Some("项目记录/新笔记.md")
        );
    }

    #[test]
    fn incremental_reverse_backlinks_match_full_index_and_handle_ambiguity_and_scale() {
        let mut index = MarkdownVaultIndex::new();
        let hub = key("Hub.md");
        let target_a = key("sub1/Alpha.md");
        let target_b = key("Beta.md");
        index.upsert_note_source(hub.clone(), "# Hub");
        index.upsert_note_source(target_a.clone(), "# Alpha");
        index.upsert_note_source(target_b.clone(), "# Beta");

        for i in 0..2_000 {
            let note = key(&format!("vault/note_{i:04}.md"));
            let body = if i % 10 == 0 {
                format!("# Note {i}\nRef [[Alpha]] and [[Hub]]")
            } else {
                format!("# Note {i}\nPlain paragraph {i}")
            };
            index.upsert_note_source(note, &body);
        }

        assert_eq!(index.backlink_count_for(&hub), 200);
        assert_eq!(index.backlink_count_for(&target_a), 200);
        assert_eq!(index.backlink_count_for(&target_b), 0);

        // Incremental content-only edit of an existing note updates reverse backlinks accurately.
        let edited = key("vault/note_0000.md");
        index.upsert_note_source(edited.clone(), "# Note 0\n\nMoved to [[Beta]]");
        assert_eq!(index.backlink_count_for(&hub), 199);
        assert_eq!(index.backlink_count_for(&target_a), 199);
        assert_eq!(index.backlink_count_for(&target_b), 1);
        assert_eq!(index.backlinks_for(&target_b)[0].source, edited);
        assert_eq!(index.backlinks_for(&target_b)[0].link.line, 2);

        // Repeated status-bar style count lookups stay O(1).
        let t0 = std::time::Instant::now();
        for _ in 0..1_000 {
            assert_eq!(index.backlink_count_for(&hub), 199);
        }
        assert!(t0.elapsed() < std::time::Duration::from_millis(50));

        // Adding a duplicate title in another folder makes bare `[[Alpha]]` ambiguous; removing it restores backlinks.
        let dup_alpha = key("sub2/Alpha.md");
        index.upsert_note_source(dup_alpha.clone(), "# Dup Alpha");
        assert_eq!(index.backlink_count_for(&target_a), 0);
        index.remove_note(&dup_alpha);
        assert_eq!(index.backlink_count_for(&target_a), 199);
    }
}
