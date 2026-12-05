use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context as _;
use gpui::{AsyncWindowContext, Context, Entity, EntityId, WeakEntity, Window};
use language::AutoindentMode;
use multi_buffer::{Anchor, MultiBufferOffset, ToOffset as _};
use project::{Fs, Project, Worktree};
use snippet::Snippet;
use util::{ResultExt as _, rel_path::RelPath};

use crate::{Editor, InsertImageFromFile, SelectionEffects};

pub(crate) const DEFAULT_ATTACHMENT_FOLDER: &str = "attachments";
const MAX_ATTACHMENT_ATTEMPTS: usize = 10_000;

pub(crate) fn is_protected_vault_directory(name: &str) -> bool {
    name.eq_ignore_ascii_case(".obsidian") || name.eq_ignore_ascii_case(".git")
}

pub(crate) async fn canonical_vault_attachment_path(
    fs: &dyn Fs,
    root: &Path,
    path: &RelPath,
) -> anyhow::Result<PathBuf> {
    let root = fs.canonicalize(root).await.context("无法解析笔记库目录")?;
    let path = fs
        .canonicalize(&root.join(path.as_std_path()))
        .await
        .context("无法解析库内附件路径")?;
    let relative = path.strip_prefix(&root).context("附件路径超出笔记库")?;
    anyhow::ensure!(
        relative.components().all(|component| component
            .as_os_str()
            .to_str()
            .is_some_and(|name| !is_protected_vault_directory(name))),
        "附件路径指向笔记库的保留目录"
    );
    Ok(path)
}

pub(crate) fn sanitize_attachment_folder(folder: Option<&str>) -> Option<Arc<RelPath>> {
    let raw = folder.unwrap_or(DEFAULT_ATTACHMENT_FOLDER).trim();
    if raw.is_empty() || raw == "." || raw == "./" {
        return Some(RelPath::empty().into_arc());
    }
    if raw.starts_with('/') || raw.contains('\\') {
        return None;
    }
    let trimmed = raw.trim_start_matches("./").trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed
            .split('/')
            .any(|seg| matches!(seg, "" | "." | "..") || is_protected_vault_directory(seg))
    {
        return None;
    }
    RelPath::from_unix_str(trimmed).ok().map(|p| p.into_arc())
}

pub(crate) fn sanitize_attachment_stem(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed.contains("..") {
        "attachment".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn classify_attachment_extension(ext: &str) -> (bool, bool) {
    match ext.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "tif" | "tiff" => {
            (true, true)
        }
        "pdf" => (true, false),
        _ => (false, false),
    }
}

pub(crate) fn relative_link_path(note_dir: &RelPath, target_file: &RelPath) -> String {
    let note_parts: Vec<&str> = note_dir.components().collect();
    let target_parts: Vec<&str> = target_file.components().collect();
    let common = note_parts
        .iter()
        .zip(target_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let mut segments = Vec::new();
    for _ in common..note_parts.len() {
        segments.push("..".to_string());
    }
    for part in &target_parts[common..] {
        segments.push((*part).replace(' ', "%20"));
    }
    segments.join("/")
}

pub(crate) fn unused_attachment_path(
    attachment_dir: &RelPath,
    stem: &str,
    extension: &str,
    exists: impl Fn(&RelPath) -> bool,
) -> Option<(String, Arc<RelPath>)> {
    let safe_stem = sanitize_attachment_stem(stem);
    let safe_ext = extension.trim().trim_start_matches('.');
    if safe_ext.is_empty() || safe_ext.contains(['/', '\\']) {
        return None;
    }

    for counter in 0..MAX_ATTACHMENT_ATTEMPTS {
        let filename = if counter == 0 {
            format!("{safe_stem}.{safe_ext}")
        } else {
            format!("{safe_stem}_{counter}.{safe_ext}")
        };
        let candidate = attachment_dir.join(RelPath::from_unix_str(&filename).ok()?);
        if !exists(&candidate) {
            return Some((filename, candidate.into()));
        }
    }
    None
}

fn is_already_exists_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::AlreadyExists)
    })
}

async fn attachment_dir_exists(
    fs: &dyn Fs,
    root: &Path,
    attachment_dir: &RelPath,
) -> anyhow::Result<bool> {
    let mut path = root.to_owned();
    for component in attachment_dir.components() {
        path.push(component);
        let Some(metadata) = fs.metadata(&path).await.context("无法检查附件目录")? else {
            return Ok(false);
        };
        anyhow::ensure!(
            metadata.is_dir && !metadata.is_symlink,
            "附件目录必须是库内的普通目录"
        );
    }
    Ok(true)
}

async fn save_unique_attachment(
    worktree: gpui::Entity<project::Worktree>,
    attachment_dir: Arc<RelPath>,
    stem: &str,
    ext: &str,
    bytes: Vec<u8>,
    cx: &mut gpui::AsyncWindowContext,
) -> anyhow::Result<(String, Arc<RelPath>)> {
    let (fs, root) = worktree.read_with(cx, |wt, _| {
        let local = wt.as_local().context("附件导入需要本地笔记库")?;
        Ok::<_, anyhow::Error>((local.fs().clone(), wt.abs_path().to_path_buf()))
    })?;
    if !attachment_dir_exists(fs.as_ref(), &root, &attachment_dir).await? {
        let dir_task = worktree.update(cx, |wt, cx| {
            wt.create_entry(attachment_dir.clone(), true, None, cx)
        });
        dir_task.await?;
        anyhow::ensure!(
            attachment_dir_exists(fs.as_ref(), &root, &attachment_dir).await?,
            "附件目录未创建"
        );
    }

    let mut rejected = collections::HashSet::default();
    for _ in 0..MAX_ATTACHMENT_ATTEMPTS {
        let Some((filename, candidate)) = worktree.read_with(cx, |wt, _| {
            let snapshot = wt.snapshot();
            unused_attachment_path(&attachment_dir, stem, ext, |path| {
                rejected.contains(path) || snapshot.entry_for_path(path).is_some()
            })
        }) else {
            break;
        };
        let file_task = worktree.update(cx, |wt, cx| {
            wt.create_entry_exclusive(candidate.clone(), bytes.clone(), cx)
        });
        match file_task.await {
            Ok(_) => return Ok((filename, candidate)),
            Err(err) if is_already_exists_error(&err) => {
                rejected.insert(candidate);
            }
            Err(err) => return Err(err),
        }
    }
    anyhow::bail!("无法为附件生成可用的唯一文件名")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttachmentInsertError {
    BufferChanged,
    ReadOnly,
    AnchorsInvalid,
    SnippetFailed,
}

impl AttachmentInsertError {
    fn description(self) -> &'static str {
        match self {
            Self::BufferChanged => "笔记缓冲区已更换",
            Self::ReadOnly => "笔记处于只读或阅读模式",
            Self::AnchorsInvalid => "插入位置已失效",
            Self::SnippetFailed => "图片引用片段写入失败",
        }
    }
}

fn attachment_insert_failure(
    result: anyhow::Result<Result<(), AttachmentInsertError>>,
) -> Option<&'static str> {
    match result {
        Ok(Ok(())) => None,
        Ok(Err(reason)) => Some(reason.description()),
        Err(_) => Some("笔记编辑器已关闭"),
    }
}

fn notify_attachment_toast(
    project: &gpui::Entity<project::Project>,
    message: String,
    cx: &mut gpui::AsyncWindowContext,
) {
    project.update(cx, |project, cx| {
        project.notify_toast("markdown-attachment-error", message, cx);
    });
}

struct MarkdownAttachmentTarget {
    project: Entity<Project>,
    worktree: Entity<Worktree>,
    note_dir: Arc<RelPath>,
    attachment_dir: Arc<RelPath>,
    buffer_id: EntityId,
    captured_anchors: Vec<Range<Anchor>>,
}

impl MarkdownAttachmentTarget {
    async fn save_and_insert_image(
        self,
        editor: WeakEntity<Editor>,
        bytes: Vec<u8>,
        extension: &str,
        cx: &mut AsyncWindowContext,
    ) {
        let precheck = editor.update_in(cx, |editor, _, cx| {
            editor
                .resolve_captured_attachment_ranges(self.buffer_id, &self.captured_anchors, cx)
                .map(|_| ())
        });
        if let Some(reason) = attachment_insert_failure(precheck) {
            notify_attachment_toast(&self.project, format!("图片未保存：{reason}"), cx);
            return;
        }
        match save_unique_attachment(
            self.worktree,
            self.attachment_dir,
            "image",
            extension,
            bytes,
            cx,
        )
        .await
        {
            Ok((_filename, target_rel_path)) => {
                let link = relative_link_path(&self.note_dir, &target_rel_path);
                let inserted = editor.update_in(cx, |editor, window, cx| {
                    editor.insert_image_snippet_at_captured_anchors(
                        self.buffer_id,
                        &self.captured_anchors,
                        &link,
                        window,
                        cx,
                    )
                });
                if let Some(reason) = attachment_insert_failure(inserted) {
                    notify_attachment_toast(
                        &self.project,
                        format!("附件已保存，但引用插入失败：{reason}（{link}）"),
                        cx,
                    );
                }
            }
            Err(err) => {
                notify_attachment_toast(&self.project, format!("保存图片失败：{err}"), cx);
            }
        }
    }
}

impl Editor {
    pub fn insert_markdown_image_from_file(
        &mut self,
        _: &InsertImageFromFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.markdown_attachment_target(cx) else {
            if !self.read_only(cx)
                && self.markdown_edit_mode(cx).is_some()
                && let Some(project) = &self.project
            {
                project.update(cx, |project, cx| {
                    project.notify_toast(
                        "markdown-attachment-error",
                        "无法插入图片：请在本地笔记库中打开已保存的笔记".into(),
                        cx,
                    );
                });
            }
            return;
        };
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择要插入的图片".into()),
        });
        cx.spawn_in(window, async move |editor, cx| {
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(err)) => {
                    notify_attachment_toast(&target.project, format!("选择图片失败：{err}"), cx);
                    return;
                }
                Ok(Ok(None)) | Err(_) => return,
            };
            let Some(path) = paths.first() else {
                return;
            };
            let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
            let (_, is_image) = classify_attachment_extension(extension);
            if !is_image {
                notify_attachment_toast(
                    &target.project,
                    format!("不支持的图片格式：{extension}"),
                    cx,
                );
                return;
            }
            let fs = target
                .project
                .read_with(cx, |project, _| project.fs().clone());
            match fs.load_bytes(path).await {
                Ok(bytes) => {
                    target
                        .save_and_insert_image(editor, bytes, extension, cx)
                        .await
                }
                Err(err) => {
                    notify_attachment_toast(&target.project, format!("读取图片失败：{err}"), cx);
                }
            }
        })
        .detach();
    }

    pub(crate) fn save_and_insert_markdown_image(
        &mut self,
        bytes: Vec<u8>,
        extension: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.markdown_attachment_target(cx) else {
            return false;
        };
        cx.spawn_in(window, async move |editor, cx| {
            target
                .save_and_insert_image(editor, bytes, &extension, cx)
                .await;
        })
        .detach();

        true
    }

    pub(crate) fn handle_markdown_attachment_drop(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.read_only(cx) || paths.is_empty() {
            return false;
        }
        let attachments: Vec<(PathBuf, bool)> = paths
            .iter()
            .filter_map(|path| {
                let ext = path.extension()?.to_str()?;
                let (supported, is_image) = classify_attachment_extension(ext);
                supported.then(|| (path.clone(), is_image))
            })
            .collect();
        if attachments.len() != paths.len() || attachments.is_empty() {
            return false;
        }
        let Some(MarkdownAttachmentTarget {
            project,
            worktree,
            note_dir,
            attachment_dir,
            buffer_id,
            captured_anchors,
        }) = self.markdown_attachment_target(cx)
        else {
            return false;
        };
        let fs = project.read(cx).fs().clone();

        cx.spawn_in(window, async move |editor, cx| {
            let precheck = editor.update_in(cx, |editor, _, cx| {
                editor
                    .resolve_captured_attachment_ranges(buffer_id, &captured_anchors, cx)
                    .map(|_| ())
            });
            if let Some(reason) = attachment_insert_failure(precheck) {
                notify_attachment_toast(&project, format!("附件未保存：{reason}"), cx);
                return;
            }
            let mut inserted_links = Vec::new();
            for (src_path, is_image) in attachments {
                let bytes = match fs.load_bytes(&src_path).await {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        notify_attachment_toast(
                            &project,
                            format!("读取拖入附件失败（{}）：{err}", src_path.display()),
                            cx,
                        );
                        continue;
                    }
                };
                let stem = src_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("attachment");
                let ext = src_path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("bin");

                match save_unique_attachment(
                    worktree.clone(),
                    attachment_dir.clone(),
                    stem,
                    ext,
                    bytes,
                    cx,
                )
                .await
                {
                    Ok((filename, target_rel_path)) => {
                        let rel = relative_link_path(&note_dir, &target_rel_path);
                        let md = if is_image {
                            format!("![{filename}]({rel})")
                        } else {
                            format!("[{filename}]({rel})")
                        };
                        inserted_links.push(md);
                    }
                    Err(err) => {
                        notify_attachment_toast(&project, format!("写入附件失败：{err}"), cx);
                    }
                }
            }

            if !inserted_links.is_empty() {
                let text = inserted_links.join("\n");
                let inserted = editor.update_in(cx, |editor, window, cx| {
                    editor.insert_attachment_text_at_captured_anchors(
                        buffer_id,
                        &captured_anchors,
                        &text,
                        window,
                        cx,
                    )
                });
                if let Some(reason) = attachment_insert_failure(inserted) {
                    notify_attachment_toast(
                        &project,
                        format!("附件已保存，但引用插入失败：{reason}"),
                        cx,
                    );
                }
            }
        })
        .detach();

        true
    }

    fn capture_attachment_anchors(
        &self,
        cx: &mut gpui::App,
    ) -> Option<(EntityId, Vec<Range<Anchor>>)> {
        let buffer = self.buffer().read(cx).as_singleton()?;
        let buffer_id = buffer.entity_id();
        let display_map = self.display_snapshot(cx);
        let buffer_snapshot = display_map.buffer_snapshot();
        let anchors: Vec<Range<Anchor>> = self
            .selections
            .all::<MultiBufferOffset>(&display_map)
            .into_iter()
            .map(|selection| {
                buffer_snapshot.anchor_before(selection.start)
                    ..buffer_snapshot.anchor_before(selection.end)
            })
            .collect();
        (!anchors.is_empty()).then_some((buffer_id, anchors))
    }

    fn resolve_captured_attachment_ranges(
        &self,
        buffer_id: EntityId,
        captured_anchors: &[Range<Anchor>],
        cx: &gpui::App,
    ) -> Result<Vec<Range<MultiBufferOffset>>, AttachmentInsertError> {
        let current_buffer = self
            .buffer()
            .read(cx)
            .as_singleton()
            .ok_or(AttachmentInsertError::BufferChanged)?;
        if current_buffer.entity_id() != buffer_id {
            return Err(AttachmentInsertError::BufferChanged);
        }
        if self.read_only(cx) {
            return Err(AttachmentInsertError::ReadOnly);
        }
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let ranges: Vec<Range<MultiBufferOffset>> = captured_anchors
            .iter()
            .filter(|range| range.start.is_valid(&snapshot) && range.end.is_valid(&snapshot))
            .map(|range| range.start.to_offset(&snapshot)..range.end.to_offset(&snapshot))
            .collect();
        if ranges.is_empty() {
            return Err(AttachmentInsertError::AnchorsInvalid);
        }
        Ok(ranges)
    }

    fn insert_image_snippet_at_captured_anchors(
        &mut self,
        buffer_id: EntityId,
        captured_anchors: &[Range<Anchor>],
        link: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), AttachmentInsertError> {
        let ranges = self.resolve_captured_attachment_ranges(buffer_id, captured_anchors, cx)?;
        let mut snippet = Snippet::parse(&format!("![$1]({link})$0"))
            .log_err()
            .ok_or(AttachmentInsertError::SnippetFailed)?;
        let snapshot = self.display_snapshot(cx);
        if !self
            .selections
            .all::<MultiBufferOffset>(&snapshot)
            .into_iter()
            .map(|selection| selection.range())
            .eq(ranges.iter().cloned())
        {
            snippet.tabstops.clear();
        }

        self.finalize_last_transaction(cx);
        let mut is_inserted = false;
        self.transact(window, cx, |editor, window, cx| {
            is_inserted = editor
                .insert_snippet_with_selection_effects(
                    &ranges,
                    snippet,
                    Some(AutoindentMode::Block {
                        original_indent_columns: Vec::new(),
                    }),
                    SelectionEffects::no_scroll(),
                    window,
                    cx,
                )
                .log_err()
                .is_some();
        });
        self.finalize_last_transaction(cx);
        if is_inserted {
            Ok(())
        } else {
            Err(AttachmentInsertError::SnippetFailed)
        }
    }

    fn insert_attachment_text_at_captured_anchors(
        &mut self,
        buffer_id: EntityId,
        captured_anchors: &[Range<Anchor>],
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), AttachmentInsertError> {
        let edits: Vec<_> = self
            .resolve_captured_attachment_ranges(buffer_id, captured_anchors, cx)?
            .into_iter()
            .map(|range| (range, text))
            .collect();
        self.finalize_last_transaction(cx);
        self.transact(window, cx, |editor, _, cx| {
            editor.buffer.update(cx, |buffer, cx| {
                buffer.edit(edits, None, cx);
            });
        });
        self.finalize_last_transaction(cx);
        Ok(())
    }

    fn markdown_attachment_target(&self, cx: &mut gpui::App) -> Option<MarkdownAttachmentTarget> {
        if self.read_only(cx) {
            return None;
        }
        let display_map = self.display_snapshot(cx);
        let selections = self.selections.all::<MultiBufferOffset>(&display_map);
        let is_markdown = selections
            .first()
            .and_then(|s| display_map.buffer_snapshot().language_at(s.head()))
            .is_some_and(|lang| lang.name() == "Markdown");
        if !is_markdown {
            return None;
        }
        let buffer = self.buffer().read(cx).as_singleton()?;
        let file = buffer.read(cx).file()?;
        let worktree_id = file.worktree_id(cx);
        let note_dir = file.path().parent()?.into_arc();
        let project = self.project.clone()?;
        let worktree = project.read(cx).worktree_for_id(worktree_id, cx)?;
        if worktree.read(cx).is_single_file() {
            return None;
        }
        let attachment_dir = sanitize_attachment_folder(None)?;
        let (buffer_id, captured_anchors) = self.capture_attachment_anchors(cx)?;
        Some(MarkdownAttachmentTarget {
            project,
            worktree,
            note_dir,
            attachment_dir,
            buffer_id,
            captured_anchors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;

    #[gpui::test]
    async fn attachment_paths_reject_symlink_escapes(cx: &mut gpui::TestAppContext) {
        let fs = project::FakeFs::new(cx.executor());
        fs.insert_tree(
            "/",
            serde_json::json!({
                "vault": {
                    "local.png": "",
                    ".obsidian": { "hidden.png": "" }
                },
                "outside": { "image.png": "" }
            }),
        )
        .await;
        for (name, target) in [
            ("attachments", "/outside"),
            ("external.png", "/outside/image.png"),
            ("hidden.png", "/vault/.obsidian/hidden.png"),
            ("local-link.png", "/vault/local.png"),
        ] {
            fs.create_symlink(&Path::new("/vault").join(name), target.into())
                .await
                .unwrap();
        }

        let root = Path::new("/vault");
        for name in ["external.png", "hidden.png"] {
            let path = RelPath::from_unix_str(name).unwrap();
            assert!(
                canonical_vault_attachment_path(fs.as_ref(), root, path)
                    .await
                    .is_err()
            );
        }
        let local = RelPath::from_unix_str("local-link.png").unwrap();
        assert_eq!(
            canonical_vault_attachment_path(fs.as_ref(), root, local)
                .await
                .unwrap(),
            root.join("local.png")
        );
        let attachments = RelPath::from_unix_str(DEFAULT_ATTACHMENT_FOLDER).unwrap();
        assert!(
            attachment_dir_exists(fs.as_ref(), root, attachments)
                .await
                .is_err()
        );
    }

    #[test]
    fn sanitize_attachment_folder_blocks_traversal() {
        assert_eq!(
            sanitize_attachment_folder(None).unwrap().as_unix_str(),
            "attachments"
        );
        assert!(sanitize_attachment_folder(Some("../outside")).is_none());
        assert!(sanitize_attachment_folder(Some("/etc/passwd")).is_none());
        assert!(sanitize_attachment_folder(Some(".obsidian/plugins")).is_none());
        assert_eq!(
            sanitize_attachment_folder(Some("./assets/img/"))
                .unwrap()
                .as_unix_str(),
            "assets/img"
        );
    }

    #[test]
    fn relative_link_path_computes_portable_relative_paths() {
        let root = RelPath::empty();
        let note_sub = RelPath::from_unix_str("notes/daily").unwrap();
        let target = RelPath::from_unix_str("attachments/my photo.png").unwrap();
        assert_eq!(
            relative_link_path(&root, target),
            "attachments/my%20photo.png"
        );
        assert_eq!(
            relative_link_path(&note_sub, target),
            "../../attachments/my%20photo.png"
        );
    }

    #[gpui::test]
    async fn paste_image_in_subfolder_note_and_drop_attachments(cx: &mut gpui::TestAppContext) {
        use gpui::{ClipboardItem, ExternalPaths, Image, ImageFormat, VisualContext as _};
        use language::{Language, LanguageConfig};
        use multi_buffer::MultiBuffer;
        use project::{FakeFs, Fs as _, Project};
        use workspace::MultiWorkspace;

        crate::editor_tests::init_test(cx, |_| {});
        let markdown_language = Arc::new(Language::new(
            LanguageConfig {
                name: "Markdown".into(),
                ..LanguageConfig::default()
            },
            None,
        ));
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            "/vault",
            serde_json::json!({
                "notes": { "sub.md": "" },
                "external": {}
            }),
        )
        .await;
        fs.write("/vault/external/spec.pdf".as_ref(), b"%PDF-1.4")
            .await
            .unwrap();
        let project = Project::test(fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer("/vault/notes/sub.md", cx)
            })
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(markdown_language), cx);
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
        let editor = cx.new_window_entity(|window, cx| {
            crate::test::build_editor_with_project(
                project,
                MultiBuffer::build_from_buffer(buffer, cx),
                window,
                cx,
            )
        });
        pane.update_in(cx, |pane, window, cx| {
            pane.add_item(Box::new(editor.clone()), true, true, None, window, cx);
        });
        cx.run_until_parked();
        let mut cx =
            crate::test::editor_test_context::EditorTestContext::for_editor_in(editor, cx).await;

        let png = vec![1, 2, 3, 4];
        let image = Image::from_bytes(ImageFormat::Png, png.clone());
        cx.set_state("ˇ");
        cx.update_editor(|editor, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_image(&image));
            editor.paste(&crate::Paste, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.buffer_text(), "![](../attachments/image.png)");
        assert_eq!(
            fs.read_file_sync("/vault/attachments/image.png").unwrap(),
            png
        );

        // Drop a PDF attachment -> copied to attachments/ and linked cleanly
        pane.update_in(&mut cx.cx, |pane, window, cx| {
            let dropped =
                ExternalPaths(std::iter::once(PathBuf::from("/vault/external/spec.pdf")).collect());
            let item = pane.active_item().unwrap();
            assert!(item.handle_drop(pane, &dropped, window, cx));
        });
        cx.run_until_parked();
        assert!(
            cx.buffer_text()
                .contains("[spec.pdf](../attachments/spec.pdf)")
        );
        assert_eq!(
            fs.read_file_sync("/vault/attachments/spec.pdf").unwrap(),
            b"%PDF-1.4"
        );

        // Dropping missing file fails cleanly and inserts no broken link
        let before_failed_drop = cx.buffer_text();
        pane.update_in(&mut cx.cx, |pane, window, cx| {
            let dropped = ExternalPaths(
                std::iter::once(PathBuf::from("/vault/external/missing.png")).collect(),
            );
            let item = pane.active_item().unwrap();
            assert!(item.handle_drop(pane, &dropped, window, cx));
        });
        cx.run_until_parked();
        assert_eq!(cx.buffer_text(), before_failed_drop);
    }

    #[gpui::test]
    async fn concurrent_attachment_writes_never_overwrite_existing_file(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{ClipboardItem, Image, ImageFormat};
        use language::{Language, LanguageConfig};
        use multi_buffer::MultiBuffer;
        use project::{FakeFs, Project};

        crate::editor_tests::init_test(cx, |_| {});
        let markdown_language = Arc::new(Language::new(
            LanguageConfig {
                name: "Markdown".into(),
                ..LanguageConfig::default()
            },
            None,
        ));
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/vault", serde_json::json!({ "note.md": "" }))
            .await;

        let project = Project::test(fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer("/vault/note.md", cx)
            })
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(markdown_language), cx);
        });

        let editor_window = cx.add_window(|window, cx| {
            let editor = crate::test::build_editor_with_project(
                project.clone(),
                MultiBuffer::build_from_buffer(buffer, cx),
                window,
                cx,
            );
            window.focus(&editor.focus_handle, cx);
            editor
        });
        cx.run_until_parked();
        let mut cx =
            crate::test::editor_test_context::EditorTestContext::for_editor(editor_window, cx)
                .await;

        let first = vec![10, 20, 30, 40];
        let second = vec![50, 60, 70, 80];
        let img1 = Image::from_bytes(ImageFormat::Png, first.clone());
        let img2 = Image::from_bytes(ImageFormat::Png, second.clone());
        cx.set_state("ˇ");

        // Trigger two pastes back-to-back before the worktree snapshot refreshes.
        cx.update_editor(|editor, window, cx| {
            assert!(
                editor.markdown_attachment_target(cx).is_some(),
                "expected folder-backed markdown attachment context"
            );
            cx.write_to_clipboard(ClipboardItem::new_image(&img1));
            editor.paste(&crate::Paste, window, cx);
            cx.write_to_clipboard(ClipboardItem::new_image(&img2));
            editor.paste(&crate::Paste, window, cx);
        });
        cx.run_until_parked();

        let text = cx.buffer_text();
        assert!(
            text.contains("attachments/image.png"),
            "buffer text: {text:?}"
        );
        assert!(
            text.contains("attachments/image_1.png"),
            "buffer text: {text:?}"
        );
        let a = fs.read_file_sync("/vault/attachments/image.png").unwrap();
        let b = fs.read_file_sync("/vault/attachments/image_1.png").unwrap();
        assert_ne!(a, b);
        assert!((a == first && b == second) || (a == second && b == first));
    }

    #[gpui::test]
    async fn async_attachment_inserts_at_captured_anchor_after_cursor_drifts_or_ignores_replaced_buffer(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{ClipboardItem, Image, ImageFormat};
        use language::{Language, LanguageConfig};
        use multi_buffer::MultiBuffer;
        use project::{FakeFs, Fs as _, Project};

        crate::editor_tests::init_test(cx, |_| {});
        let markdown_language = Arc::new(Language::new(
            LanguageConfig {
                name: "Markdown".into(),
                ..LanguageConfig::default()
            },
            None,
        ));
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            "/vault",
            serde_json::json!({
                "note.md": "第一行\n第二行\n第三行\n",
                "other.md": "其他文档\n",
                "external": {}
            }),
        )
        .await;
        fs.write("/vault/external/doc.pdf".as_ref(), b"%PDF-1.4")
            .await
            .unwrap();
        let project = Project::test(fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer("/vault/note.md", cx)
            })
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(markdown_language.clone()), cx);
        });
        let other_buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer("/vault/other.md", cx)
            })
            .await
            .unwrap();
        other_buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(markdown_language), cx);
        });

        let editor_window = cx.add_window(|window, cx| {
            let editor = crate::test::build_editor_with_project(
                project.clone(),
                MultiBuffer::build_from_buffer(buffer.clone(), cx),
                window,
                cx,
            );
            window.focus(&editor.focus_handle, cx);
            editor
        });
        cx.run_until_parked();
        let mut cx =
            crate::test::editor_test_context::EditorTestContext::for_editor(editor_window, cx)
                .await;

        // Place caret on line 1 ("第一行ˇ\n...") to paste an image, then immediately move caret to end.
        cx.set_state("第一行ˇ\n第二行\n第三行\n");
        let img = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3, 4]);
        cx.update_editor(|editor, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_image(&img));
            editor.paste(&crate::Paste, window, cx);
            let end = MultiBufferOffset(editor.text(cx).len());
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([end..end]);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.buffer_text(),
            "第一行![](attachments/image.png)\n第二行\n第三行\n"
        );

        // Same for attachment drop when cursor drifts during async read/write.
        cx.set_state("第一行\n第二行ˇ\n第三行\n");
        cx.update_editor(|editor, window, cx| {
            assert!(editor.handle_markdown_attachment_drop(
                &[PathBuf::from("/vault/external/doc.pdf")],
                window,
                cx,
            ));
            let top = MultiBufferOffset(0);
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([top..top]);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.buffer_text(),
            "第一行\n第二行[doc.pdf](attachments/doc.pdf)\n第三行\n"
        );

        // Switching editor buffer mid-flight must NOT insert into the new buffer.
        let captured_drop_start = cx.update_editor(|editor, window, cx| {
            assert!(editor.save_and_insert_markdown_image(vec![9, 9, 9], "png".into(), window, cx));
            let replacement = MultiBuffer::build_from_buffer(other_buffer.clone(), cx);
            editor.buffer = replacement;
            other_buffer.read(cx).text()
        });
        cx.run_until_parked();
        assert_eq!(
            other_buffer.read_with(&cx.cx, |b, _| b.text()),
            captured_drop_start
        );
    }

    async fn vault_with_markdown_note(
        cx: &mut gpui::TestAppContext,
        note_text: &str,
    ) -> (
        gpui::Entity<project::Project>,
        Arc<project::FakeFs>,
        gpui::Entity<language::Buffer>,
    ) {
        crate::editor_tests::init_test(cx, |_| {});
        let markdown_language = Arc::new(language::Language::new(
            language::LanguageConfig {
                name: "Markdown".into(),
                ..language::LanguageConfig::default()
            },
            None,
        ));
        let fs = project::FakeFs::new(cx.executor());
        fs.insert_tree("/vault", serde_json::json!({ "note.md": note_text }))
            .await;
        let project =
            project::Project::test(fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer("/vault/note.md", cx)
            })
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(markdown_language), cx);
        });
        (project, fs, buffer)
    }

    fn collect_attachment_toasts(
        project: &gpui::Entity<project::Project>,
        cx: &mut gpui::TestAppContext,
    ) -> (Arc<std::sync::Mutex<Vec<String>>>, gpui::Subscription) {
        let messages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let subscription = project.update(cx, |_, cx| {
            cx.subscribe(project, {
                let messages = messages.clone();
                move |_, _, event: &project::Event, _| {
                    if let project::Event::Toast { message, .. } = event {
                        messages.lock().unwrap().push(message.clone());
                    }
                }
            })
        });
        (messages, subscription)
    }

    #[gpui::test]
    async fn preview_enabled_save_and_insert_lands_reference_and_undo_round_trips(
        cx: &mut gpui::TestAppContext,
    ) {
        let (project, fs, buffer) = vault_with_markdown_note(cx, "").await;
        let (editor, cx) = cx.add_window_view(|window, cx| {
            Editor::for_buffer(buffer, Some(project.clone()), window, cx)
        });
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.markdown_edit_mode(cx)),
            Some(crate::MarkdownEditMode::LivePreview)
        );

        let png = vec![1, 2, 3, 4];
        editor.update_in(cx, |editor, window, cx| {
            assert!(editor.save_and_insert_markdown_image(png.clone(), "png".into(), window, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "![](attachments/image.png)"
        );
        assert_eq!(
            fs.read_file_sync("/vault/attachments/image.png").unwrap(),
            png
        );

        editor.update_in(cx, |editor, window, cx| {
            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), "");
            editor.redo(&crate::Redo, window, cx);
            assert_eq!(editor.text(cx), "![](attachments/image.png)");
        });
    }

    fn markdown_viewport_top(editor: &Editor, cx: &mut Context<Editor>) -> (language::Point, f64) {
        let snapshot = editor.display_snapshot(cx);
        let scroll = editor.scroll_manager.scroll_position(&snapshot, cx);
        let top =
            crate::DisplayPoint::new(crate::DisplayRow(scroll.y as u32), 0).to_point(&snapshot);
        (top, scroll.y.fract())
    }

    #[gpui::test]
    async fn markdown_image_paste_preserves_viewport_when_insertion_is_offscreen(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{ClipboardItem, Image, ImageFormat, IntoElement as _, point, px, size};

        let source = "正文\n".repeat(100);
        let (project, fs, buffer) = vault_with_markdown_note(cx, &source).await;
        let (editor, cx) =
            cx.add_window_view(|window, cx| Editor::for_buffer(buffer, Some(project), window, cx));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.draw(Default::default(), size(px(800.), px(360.)), |_, _| {
                editor.clone().into_any_element()
            });
        };
        draw(cx);
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="400"><rect width="80" height="400"/></svg>"#;
        let before = editor.update_in(cx, |editor, window, cx| {
            editor.set_scroll_position(point(0.0, 32.25), window, cx);
            let before = markdown_viewport_top(editor, cx);
            let image = Image::from_bytes(ImageFormat::Svg, svg.to_vec());
            cx.write_to_clipboard(ClipboardItem::new_image(&image));
            editor.paste(&crate::Paste, window, cx);
            before
        });
        cx.run_until_parked();
        draw(cx);

        editor.update_in(cx, |editor, _, cx| {
            assert_eq!(markdown_viewport_top(editor, cx), before);
            assert_eq!(
                editor.text(cx),
                format!("![](attachments/image.svg){source}")
            );
            let snapshot = editor.display_snapshot(cx);
            let caret = editor
                .selections
                .newest::<MultiBufferOffset>(&snapshot)
                .head();
            assert_eq!(caret, MultiBufferOffset(2));
        });
        assert_eq!(
            fs.read_file_sync("/vault/attachments/image.svg").unwrap(),
            svg
        );
    }

    #[gpui::test]
    async fn markdown_image_file_picker_keeps_original_target_and_current_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{IntoElement as _, point, px, size};
        use project::Fs as _;

        let source = "正文\n".repeat(100);
        let (project, fs, buffer) = vault_with_markdown_note(cx, &source).await;
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="400"/>"#;
        fs.write("/vault/source.svg".as_ref(), svg).await.unwrap();
        let (editor, cx) =
            cx.add_window_view(|window, cx| Editor::for_buffer(buffer, Some(project), window, cx));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.draw(Default::default(), size(px(800.), px(360.)), |_, _| {
                editor.clone().into_any_element()
            });
        };
        draw(cx);
        let view_position = |editor: &Editor, cx: &mut Context<Editor>| {
            let snapshot = editor.display_snapshot(cx);
            let caret = editor
                .selections
                .newest::<language::Point>(&snapshot)
                .head();
            (markdown_viewport_top(editor, cx), caret)
        };
        let before = editor.update_in(cx, |editor, window, cx| {
            editor.insert_markdown_image_from_file(&InsertImageFromFile, window, cx);
            let caret = language::Point::new(34, 0);
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
                selections.select_ranges([caret..caret]);
            });
            editor.set_scroll_position(point(0.0, 32.25), window, cx);
            view_position(editor, cx)
        });
        cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/vault/source.svg")]));
        cx.run_until_parked();
        draw(cx);
        editor.update_in(cx, |editor, _, cx| {
            assert_eq!(
                editor.text(cx),
                format!("![](attachments/image.svg){source}")
            );
            assert_eq!(view_position(editor, cx), before);
        });
    }

    #[gpui::test]
    async fn markdown_image_insert_keeps_a_tall_preview_at_the_viewport_top(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::{DisplayRow, RowExt as _};
        use gpui::{IntoElement as _, point, px, size};
        use project::Fs as _;

        let source = format!(
            "before\n\n![](attachments/existing.svg)\n\n{}",
            "body\n".repeat(90)
        );
        let (project, fs, buffer) = vault_with_markdown_note(cx, &source).await;
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="400"><rect width="80" height="400"/></svg>"#;
        fs.create_dir("/vault/attachments".as_ref()).await.unwrap();
        fs.write("/vault/attachments/existing.svg".as_ref(), svg)
            .await
            .unwrap();
        let (editor, cx) =
            cx.add_window_view(|window, cx| Editor::for_buffer(buffer, Some(project), window, cx));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.draw(Default::default(), size(px(800.), px(360.)), |_, _| {
                editor.clone().into_any_element()
            });
        };
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        let first_preview = |editor: &Editor, cx: &mut Context<Editor>| {
            let snapshot = editor.display_snapshot(cx);
            let (row, block) = snapshot
                .blocks_in_range(DisplayRow(0)..snapshot.max_point().row())
                .next()
                .expect("existing preview");
            (row.as_f64(), block.height())
        };
        let before = editor.update_in(cx, |editor, window, cx| {
            let (row, height) = first_preview(editor, cx);
            assert!(height > 6, "the existing preview must be measured");
            let tail = MultiBufferOffset(source.len());
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
                selections.select_ranges([tail..tail]);
            });
            editor.set_scroll_position(point(0.0, row + 5.25), window, cx);
            assert!(editor.save_and_insert_markdown_image(svg.to_vec(), "svg".into(), window, cx));
            (row, height, editor.scroll_position(cx))
        });
        cx.run_until_parked();
        draw(cx);
        editor.update_in(cx, |editor, _, cx| {
            let (row, height) = first_preview(editor, cx);
            assert_eq!((row, height, editor.scroll_position(cx)), before);
            assert!(editor.text(cx).ends_with("![](attachments/image.svg)"));
        });
    }

    #[gpui::test]
    async fn save_image_toggling_reading_before_write_reports_and_leaves_no_orphan(
        cx: &mut gpui::TestAppContext,
    ) {
        let (project, fs, buffer) = vault_with_markdown_note(cx, "正文\n").await;
        let (toasts, _subscription) = collect_attachment_toasts(&project, cx);
        let (editor, cx) = cx.add_window_view(|window, cx| {
            Editor::for_buffer(buffer, Some(project.clone()), window, cx)
        });

        editor.update_in(cx, |editor, window, cx| {
            assert!(editor.save_and_insert_markdown_image(vec![1, 2, 3], "png".into(), window, cx));
        });
        // 确定性调度下写盘任务尚未运行，此时切阅读模式复现写盘前 TOCTOU。
        editor.update_in(cx, |editor, window, cx| {
            editor.toggle_markdown_reading(window, cx);
            assert!(editor.read_only(cx));
        });
        cx.run_until_parked();

        assert_eq!(editor.read_with(cx, |editor, cx| editor.text(cx)), "正文\n");
        assert!(
            fs.read_file_sync("/vault/attachments/image.png").is_err(),
            "写盘前被拒时不应留下孤儿附件"
        );
        let messages = toasts.lock().unwrap();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("图片未保存") && message.contains("只读")),
            "expected read-only toast, got: {messages:?}"
        );
    }

    #[gpui::test]
    async fn save_image_swapping_buffer_before_write_reports_and_leaves_no_orphan(
        cx: &mut gpui::TestAppContext,
    ) {
        let (project, fs, buffer) = vault_with_markdown_note(cx, "正文\n").await;
        let (toasts, _subscription) = collect_attachment_toasts(&project, cx);
        let (editor, cx) = cx.add_window_view(|window, cx| {
            Editor::for_buffer(buffer.clone(), Some(project.clone()), window, cx)
        });

        editor.update_in(cx, |editor, window, cx| {
            assert!(editor.save_and_insert_markdown_image(vec![1, 2, 3], "png".into(), window, cx));
        });
        editor.update_in(cx, |editor, _, cx| {
            let replacement = cx.new(|cx| language::Buffer::local("其他文档\n", cx));
            editor.buffer = multi_buffer::MultiBuffer::build_from_buffer(replacement, cx);
        });
        cx.run_until_parked();

        assert_eq!(buffer.read_with(cx, |buffer, _| buffer.text()), "正文\n");
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "其他文档\n"
        );
        assert!(
            fs.read_file_sync("/vault/attachments/image.png").is_err(),
            "换缓冲被拒时不应留下孤儿附件"
        );
        let messages = toasts.lock().unwrap();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("图片未保存") && message.contains("缓冲区已更换")),
            "expected buffer-changed toast, got: {messages:?}"
        );
    }

    #[gpui::test]
    async fn captured_image_insert_rejects_read_only_without_editing(
        cx: &mut gpui::TestAppContext,
    ) {
        let (project, _fs, buffer) = vault_with_markdown_note(cx, "正文\n").await;
        let (editor, cx) = cx.add_window_view(|window, cx| {
            Editor::for_buffer(buffer, Some(project.clone()), window, cx)
        });
        editor.update_in(cx, |editor, window, cx| {
            let (buffer_id, anchors) = editor
                .capture_attachment_anchors(cx)
                .expect("captured anchors");
            editor.toggle_markdown_reading(window, cx);
            assert_eq!(
                editor.insert_image_snippet_at_captured_anchors(
                    buffer_id,
                    &anchors,
                    "attachments/image.png",
                    window,
                    cx,
                ),
                Err(AttachmentInsertError::ReadOnly)
            );
            assert_eq!(editor.text(cx), "正文\n");
        });
    }
}
