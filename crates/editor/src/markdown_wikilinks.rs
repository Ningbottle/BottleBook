use std::{ops::Range, sync::Arc};

use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    PromptLevel, Render, Window, prelude::*, px,
};
use language::{Buffer, CodeLabel, ToOffset as _};
use project::{
    Completion, CompletionResponse, CompletionSource, Project, ProjectPath, ResolvedPath,
    markdown_index::{VaultNoteKey, WikilinkResolution, safe_vault_note_rel_path},
};
use theme::ActiveTheme as _;
use ui::{
    Label, LabelCommon as _, LabelSize, ListItem, ListItemSpacing, Toggleable as _, h_flex, v_flex,
};
use util::{ResultExt, rel_path::RelPath};
use workspace::{ModalView, Workspace};

use crate::{
    Editor,
    hover_links::{HoverLink, ResolvedFileTarget},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownLinkTarget {
    ExternalUrl(String),
    Wikilink {
        target: String,
        heading: Option<String>,
        range: Range<usize>,
    },
    MarkdownPath {
        target: String,
        heading: Option<String>,
        range: Range<usize>,
    },
}

pub(crate) struct RenderedMarkdownNoteLink {
    pub(crate) buffer: Entity<Buffer>,
    pub(crate) version: clock::Global,
    pub(crate) target: MarkdownLinkTarget,
}

pub(crate) fn wikilink_completion_query(
    snapshot: &language::BufferSnapshot,
    position: text::Anchor,
) -> Option<(Range<usize>, String, bool)> {
    if snapshot
        .language_at(position)
        .is_none_or(|lang| lang.name() != "Markdown")
    {
        return None;
    }
    let offset = position.to_offset(snapshot);
    let point = snapshot.offset_to_point(offset);
    let line_start = snapshot.point_to_offset(language::Point::new(point.row, 0));
    let line_end = snapshot.point_to_offset(language::Point::new(
        point.row,
        snapshot.line_len(point.row),
    ));
    let before = snapshot
        .text_for_range(line_start..offset)
        .collect::<String>();
    let open_rel = before.rfind("[[")?;
    if open_rel > 0 && before.as_bytes()[open_rel - 1] == b'!' {
        return None;
    }
    let query = &before[open_rel + 2..];
    if query.contains("]]") || query.contains('|') {
        return None;
    }
    let after = snapshot
        .text_for_range(offset..line_end)
        .collect::<String>();
    let already_closed = after.starts_with("]]");
    let replace_start = line_start + open_rel + 2;
    Some((replace_start..offset, query.to_string(), already_closed))
}

pub(crate) fn markdown_wikilink_completions(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    buffer_position: text::Anchor,
    cx: &App,
) -> Option<CompletionResponse> {
    let snapshot = buffer.read(cx).snapshot();
    let (replace_range_offsets, query, already_closed) =
        wikilink_completion_query(&snapshot, buffer_position)?;
    let replace_start = snapshot.anchor_before(replace_range_offsets.start);
    let replace_end = snapshot.anchor_before(replace_range_offsets.end);

    let targets = project
        .read(cx)
        .markdown_index()
        .read(cx)
        .complete_targets(&query);
    let completions = targets
        .into_iter()
        .map(|target| {
            let insert_target = if target.is_ambiguous_title {
                target.relative_path.clone()
            } else {
                target.title.clone()
            };
            let new_text = if already_closed {
                insert_target
            } else {
                format!("{insert_target}]]")
            };
            let label_text = if target.is_ambiguous_title || target.relative_path != target.title {
                format!("{}  ({})", target.title, target.relative_path)
            } else {
                target.title.clone()
            };
            let filter_text = if query.contains('/') {
                target.relative_path
            } else {
                label_text.clone()
            };
            Completion {
                replace_range: replace_start..replace_end,
                new_text,
                label: CodeLabel::plain(label_text, Some(&filter_text)),
                documentation: None,
                source: CompletionSource::Custom,
                icon_path: None,
                icon_color: None,
                match_start: Some(replace_start),
                snippet_deduplication_key: None,
                insert_text_mode: Some(lsp::InsertTextMode::AS_IS),
                confirm: None,
                group: None,
            }
        })
        .collect();

    Some(CompletionResponse {
        completions,
        display_options: Default::default(),
        is_incomplete: false,
    })
}

pub(crate) fn extract_markdown_link_at(
    line: &str,
    line_start: usize,
    offset: usize,
) -> Option<MarkdownLinkTarget> {
    let rel = offset.saturating_sub(line_start).min(line.len());
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"[[")
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(close_rel) = line[i + 2..].find("]]")
        {
            let full_start = line_start + i;
            let full_end = line_start + i + 2 + close_rel + 2;
            if rel >= i && rel <= i + 2 + close_rel + 2 {
                let raw = line[i + 2..i + 2 + close_rel]
                    .split('|')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !raw.is_empty() {
                    let (target, heading) = split_heading_fragment(raw);
                    return Some(MarkdownLinkTarget::Wikilink {
                        target,
                        heading,
                        range: full_start..full_end,
                    });
                }
            }
            i += 2 + close_rel + 2;
            continue;
        }

        if bytes[i] == b'['
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(label_end_rel) = line[i + 1..].find("](")
            && !line[i + 1..i + 1 + label_end_rel].contains('[')
        {
            let url_start = i + 1 + label_end_rel + 2;
            if let Some(url_end_rel) = line[url_start..].find(')') {
                let full_end_rel = url_start + url_end_rel + 1;
                if rel >= i && rel <= full_end_rel {
                    let dest = line[url_start..url_start + url_end_rel].trim();
                    if is_allowed_external_url(dest) {
                        return Some(MarkdownLinkTarget::ExternalUrl(dest.to_string()));
                    }
                    let decoded = dest.replace("%20", " ");
                    let (target, heading) = split_heading_fragment(&decoded);
                    if !target.is_empty() {
                        return Some(MarkdownLinkTarget::MarkdownPath {
                            target,
                            heading,
                            range: line_start + i..line_start + full_end_rel,
                        });
                    }
                }
                i = full_end_rel;
                continue;
            }
        }
        i += 1;
    }
    None
}

fn split_heading_fragment(raw: &str) -> (String, Option<String>) {
    if let Some((path, frag)) = raw.split_once('#') {
        let heading = frag.trim();
        (
            path.trim().to_string(),
            (!heading.is_empty()).then(|| heading.to_string()),
        )
    } else {
        (raw.trim().to_string(), None)
    }
}

fn is_allowed_external_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:")
}

fn is_system_attachment_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [
        ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".bmp", ".ico", ".tiff", ".tif",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn resolve_attachment_rel_path(note_dir: &RelPath, raw_target: &str) -> Option<Arc<RelPath>> {
    let trimmed = raw_target.trim().trim_start_matches("./");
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
            other => parts.push(other.to_string()),
        }
    }
    RelPath::from_unix_str(&parts.join("/"))
        .ok()
        .map(|p| p.into_arc())
}

pub(crate) fn find_markdown_hover_link(
    buffer: &Entity<Buffer>,
    project: &Entity<Project>,
    anchor: text::Anchor,
    cx: &App,
) -> Option<(Range<text::Anchor>, HoverLink)> {
    let snapshot = buffer.read(cx).snapshot();
    if snapshot
        .language_at(anchor)
        .is_none_or(|lang| lang.name() != "Markdown")
    {
        return None;
    }
    let offset = anchor.to_offset(&snapshot);
    let point = snapshot.offset_to_point(offset);
    let line_start = snapshot.point_to_offset(language::Point::new(point.row, 0));
    let line_end = snapshot.point_to_offset(language::Point::new(
        point.row,
        snapshot.line_len(point.row),
    ));
    let line = snapshot
        .text_for_range(line_start..line_end)
        .collect::<String>();
    let target = extract_markdown_link_at(&line, line_start, offset)?;
    match target {
        MarkdownLinkTarget::ExternalUrl(url) => {
            let anchor_range = snapshot.anchor_before(line_start)..snapshot.anchor_after(line_end);
            Some((anchor_range, HoverLink::Url(url)))
        }
        MarkdownLinkTarget::Wikilink { target, range, .. }
        | MarkdownLinkTarget::MarkdownPath { target, range, .. } => {
            let file = buffer.read(cx).file()?;
            let current_key = VaultNoteKey {
                worktree_id: file.worktree_id(cx),
                path: file.path().clone(),
            };
            let anchor_range =
                snapshot.anchor_before(range.start)..snapshot.anchor_after(range.end);
            if let WikilinkResolution::Unique(dest) = project
                .read(cx)
                .markdown_index()
                .read(cx)
                .resolve_link(&current_key, &target)
            {
                return Some((
                    anchor_range,
                    HoverLink::File(ResolvedFileTarget {
                        resolved_path: ResolvedPath::ProjectPath {
                            project_path: ProjectPath {
                                worktree_id: dest.worktree_id,
                                path: dest.path,
                            },
                            is_dir: false,
                        },
                        row: None,
                        column: None,
                    }),
                ));
            }
            None
        }
    }
}

impl Editor {
    pub(crate) fn open_markdown_link_at_cursor(
        &mut self,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let head = self.selections.newest_anchor().head();
        let Some((buffer_entity, anchor)) = self.buffer.read(cx).text_anchor_for_position(head, cx)
        else {
            return false;
        };
        self.open_markdown_link_at_buffer_anchor(&buffer_entity, anchor, split, window, cx)
    }

    pub(crate) fn open_markdown_link_at_buffer_anchor(
        &mut self,
        buffer: &Entity<Buffer>,
        anchor: text::Anchor,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let snapshot = buffer.read(cx).snapshot();
        if snapshot
            .language_at(anchor)
            .is_none_or(|lang| lang.name() != "Markdown")
        {
            return false;
        }
        let offset = anchor.to_offset(&snapshot);
        let point = snapshot.offset_to_point(offset);
        let line_start = snapshot.point_to_offset(language::Point::new(point.row, 0));
        let line_end = snapshot.point_to_offset(language::Point::new(
            point.row,
            snapshot.line_len(point.row),
        ));
        let line = snapshot
            .text_for_range(line_start..line_end)
            .collect::<String>();
        let Some(link) = extract_markdown_link_at(&line, line_start, offset) else {
            return false;
        };

        self.open_markdown_link(buffer, link, split, window, cx)
    }

    pub(crate) fn open_markdown_link(
        &mut self,
        buffer: &Entity<Buffer>,
        link: MarkdownLinkTarget,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (raw_target, _heading) = match link {
            MarkdownLinkTarget::ExternalUrl(url) => {
                cx.open_url(&url);
                return true;
            }
            MarkdownLinkTarget::Wikilink {
                target, heading, ..
            }
            | MarkdownLinkTarget::MarkdownPath {
                target, heading, ..
            } => (target, heading),
        };

        let Some(project) = self.project.clone() else {
            return false;
        };
        let Some(file) = buffer.read(cx).file().cloned() else {
            return false;
        };
        let worktree_id = file.worktree_id(cx);
        let note_dir = file.path().parent().unwrap_or(RelPath::empty()).into_arc();

        if is_system_attachment_path(&raw_target) {
            if let Some(worktree) = project.read(cx).worktree_for_id(worktree_id, cx)
                && let Some(rel) = resolve_attachment_rel_path(&note_dir, &raw_target)
            {
                let abs = worktree.read(cx).absolutize(&rel);
                if abs.exists() {
                    cx.open_with_system(&abs);
                } else {
                    project.update(cx, |p, cx| {
                        p.notify_toast(
                            "markdown-attachment-missing",
                            format!("附件不存在：{}", rel.as_unix_str()),
                            cx,
                        );
                    });
                }
                return true;
            }
            return false;
        }

        let current_key = VaultNoteKey {
            worktree_id,
            path: file.path().clone(),
        };
        let resolution = project
            .read(cx)
            .markdown_index()
            .read(cx)
            .resolve_link(&current_key, &raw_target);

        let Some(workspace) = self.workspace() else {
            return false;
        };

        match resolution {
            WikilinkResolution::Unique(dest) => {
                workspace.update(cx, |ws, cx| {
                    open_vault_note_in_workspace(ws, dest, split, window, cx);
                });
            }
            WikilinkResolution::Ambiguous(candidates) => {
                workspace.update(cx, |workspace, cx| {
                    let ws_weak = cx.weak_entity();
                    let target = raw_target.clone();
                    workspace.toggle_modal::<WikilinkDisambiguationModal, _>(
                        window,
                        cx,
                        move |_, modal_cx| {
                            WikilinkDisambiguationModal::new(target, candidates, ws_weak, modal_cx)
                        },
                    );
                });
            }
            WikilinkResolution::Unresolved => {
                let candidate_rel = safe_vault_note_rel_path(&note_dir, &raw_target);
                let Some(rel_path) = candidate_rel else {
                    project.update(cx, |p, cx| {
                        p.notify_toast(
                            "markdown-link-invalid",
                            format!("无法解析目标链接：{raw_target}"),
                            cx,
                        );
                    });
                    return true;
                };
                let Some(worktree) = project.read(cx).worktree_for_id(worktree_id, cx) else {
                    return true;
                };
                let answer = window.prompt(
                    PromptLevel::Info,
                    &format!("未找到笔记 \"{}\"", rel_path.as_unix_str()),
                    Some("是否创建该笔记并打开？（取消不会创建任何文件）"),
                    &["创建笔记", "取消"],
                    cx,
                );
                cx.spawn_in(window, async move |_, cx| {
                    if let Ok(0) = answer.await {
                        let create = worktree.update(cx, |wt, cx| {
                            wt.create_entry(rel_path.clone(), false, Some(Vec::new()), cx)
                        });
                        match create.await {
                            Ok(_) => {
                                let key = VaultNoteKey {
                                    worktree_id,
                                    path: rel_path,
                                };
                                let _ = workspace.update_in(cx, |ws, window, cx| {
                                    open_vault_note_in_workspace(ws, key, split, window, cx);
                                });
                            }
                            Err(err) => {
                                let _ = project.update(cx, |p, cx| {
                                    p.notify_toast(
                                        "markdown-note-create-failed",
                                        format!("创建笔记失败：{err}"),
                                        cx,
                                    );
                                });
                            }
                        }
                    }
                })
                .detach();
            }
        }
        true
    }
}

fn open_vault_note_in_workspace(
    workspace: &mut Workspace,
    key: VaultNoteKey,
    _split: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let project_path = ProjectPath {
        worktree_id: key.worktree_id,
        path: key.path,
    };
    workspace
        .open_path(project_path, None, true, window, cx)
        .detach_and_log_err(cx);
}

pub(crate) struct WikilinkDisambiguationModal {
    target: String,
    candidates: Vec<VaultNoteKey>,
    selected_ix: usize,
    workspace: gpui::WeakEntity<Workspace>,
    focus_handle: FocusHandle,
}

impl WikilinkDisambiguationModal {
    fn new(
        target: String,
        candidates: Vec<VaultNoteKey>,
        workspace: gpui::WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            target,
            candidates,
            selected_ix: 0,
            workspace,
            focus_handle: cx.focus_handle(),
        }
    }

    fn choose(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.candidates.get(ix).cloned() {
            self.workspace
                .update(cx, |ws, cx| {
                    open_vault_note_in_workspace(ws, key, false, window, cx);
                })
                .log_err();
        }
        cx.emit(DismissEvent);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.emit(DismissEvent);
                cx.stop_propagation();
            }
            "up" | "k" => {
                self.selected_ix = self.selected_ix.saturating_sub(1);
                cx.notify();
                cx.stop_propagation();
            }
            "down" | "j" => {
                if !self.candidates.is_empty() {
                    self.selected_ix = (self.selected_ix + 1).min(self.candidates.len() - 1);
                }
                cx.notify();
                cx.stop_propagation();
            }
            "enter" => {
                self.choose(self.selected_ix, window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl EventEmitter<DismissEvent> for WikilinkDisambiguationModal {}
impl ModalView for WikilinkDisambiguationModal {}

impl Focusable for WikilinkDisambiguationModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WikilinkDisambiguationModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().colors().elevated_surface_background;
        let border = cx.theme().colors().border;
        v_flex()
            .key_context("WikilinkDisambiguationModal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .w(px(420.))
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(bg)
            .shadow_lg()
            .child(h_flex().px_2().py_1().child(
                Label::new(format!("选择 \"{}\" 对应的笔记", self.target)).size(LabelSize::Small),
            ))
            .children(self.candidates.iter().enumerate().map(|(ix, key)| {
                let path = key.path.as_unix_str().to_string();
                let selected = ix == self.selected_ix;
                ListItem::new(("wikilink-cand", ix))
                    .spacing(ListItemSpacing::Sparse)
                    .toggle_state(selected)
                    .child(Label::new(path).size(LabelSize::Small))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(ix, window, cx);
                    }))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use language::{Language, LanguageConfig};
    use project::FakeFs;

    #[test]
    fn extract_markdown_link_handles_wikilinks_and_relative_paths() {
        let line = "see [[notes/daily#Top|Today]] and [doc](attachments/spec.pdf)";
        assert_eq!(
            extract_markdown_link_at(line, 0, 8),
            Some(MarkdownLinkTarget::Wikilink {
                target: "notes/daily".to_string(),
                heading: Some("Top".to_string()),
                range: 4..29,
            })
        );
        assert_eq!(
            extract_markdown_link_at(line, 0, 42),
            Some(MarkdownLinkTarget::MarkdownPath {
                target: "attachments/spec.pdf".to_string(),
                heading: None,
                range: 34..61,
            })
        );
    }

    #[gpui::test]
    async fn markdown_note_links_follow_a_single_click_after_reveal(cx: &mut TestAppContext) {
        use gpui::{EntityInputHandler as _, Modifiers, MouseButton};
        use util::{path, rel_path::rel_path};
        use workspace::MultiWorkspace;

        crate::editor_tests::init_test(cx, |_| {});
        let source = "Start\n\n[[Long Note Name|Alias]]\n\n[Other](./Other.md)\n\n`[[Long Note Name|Code]]`\n";
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/vault"),
            serde_json::json!({
                "Index.md": source,
                "Long Note Name.md": "# Linked note\n",
                "Other.md": "# Other note\n",
            }),
        )
        .await;
        let project = Project::test(fs, [std::path::Path::new(path!("/vault"))], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace = multi_workspace.read_with(cx, |workspace, _| workspace.workspace().clone());
        let active_path = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, cx| {
                workspace
                    .active_item(cx)
                    .unwrap()
                    .project_path(cx)
                    .unwrap()
                    .path
            })
        };

        for (label, destination) in [
            ("Code", "Index.md"),
            ("Alias", "Long Note Name.md"),
            ("Other", "Other.md"),
        ] {
            let editor = workspace
                .update_in(cx, |workspace, window, cx| {
                    let worktree_id = workspace.worktrees(cx).next().unwrap().read(cx).id();
                    workspace.open_path((worktree_id, rel_path("Index.md")), None, true, window, cx)
                })
                .await
                .unwrap()
                .downcast::<Editor>()
                .unwrap();
            editor.update_in(cx, |editor, window, cx| {
                editor
                    .buffer()
                    .read(cx)
                    .as_singleton()
                    .unwrap()
                    .update(cx, |buffer, cx| {
                        buffer.set_language(Some(language::markdown_lang()), cx);
                    });
                editor.enable_markdown_preview(window, cx);
            });
            cx.run_until_parked();
            let point = editor.update_in(cx, |editor, window, cx| {
                let start = source.find(label).unwrap() + 1;
                editor
                    .bounds_for_range(start..start, editor.last_bounds.unwrap(), window, cx)
                    .unwrap()
                    .center()
            });
            cx.simulate_mouse_down(point, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            cx.simulate_mouse_up(point, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert_eq!(active_path(cx).as_ref(), rel_path(destination));
            assert_eq!(editor.read_with(cx, |editor, cx| editor.text(cx)), source);
        }
    }

    #[gpui::test]
    async fn wikilink_disambiguation_opens_selected_note(cx: &mut TestAppContext) {
        use std::path::Path;
        use util::{path, rel_path::rel_path};
        use workspace::MultiWorkspace;

        crate::editor_tests::init_test(cx, |_| {});
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/vault"),
            serde_json::json!({
                "a": { "Topic.md": "# A" },
                "b": { "Topic.md": "# B" }
            }),
        )
        .await;
        let project = Project::test(fs, [Path::new(path!("/vault"))], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        let workspace_handle = workspace.downgrade();
        workspace.update_in(cx, |workspace, window, cx| {
            let worktree_id = workspace.worktrees(cx).next().unwrap().read(cx).id();
            let candidates = ["a/Topic.md", "b/Topic.md"]
                .into_iter()
                .map(|path| VaultNoteKey {
                    worktree_id,
                    path: rel_path(path).into(),
                })
                .collect();
            workspace.toggle_modal(window, cx, |_, cx| {
                WikilinkDisambiguationModal::new("Topic".into(), candidates, workspace_handle, cx)
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();

        workspace.read_with(cx, |workspace, cx| {
            let item = workspace.active_item(cx).unwrap();
            assert_eq!(
                item.project_path(cx).unwrap().path.as_ref(),
                rel_path("b/Topic.md")
            );
        });
    }

    #[gpui::test]
    async fn wikilink_completions_include_disambiguated_paths(cx: &mut TestAppContext) {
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
                "index.md": "[[ind",
                "a": { "Topic.md": "# A" },
                "b": { "Topic.md": "# B" },
                "Unique.md": "# Unique"
            }),
        )
        .await;
        let project = Project::test(fs, [std::path::Path::new("/vault")], cx).await;
        cx.run_until_parked();

        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer("/vault/index.md", cx)
            })
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(markdown_language), cx);
        });

        let snapshot = buffer.read_with(cx, |b, _| b.snapshot());
        let anchor = snapshot.anchor_after(snapshot.len());
        let resp = cx.update(|cx| {
            let mut query_project = project.clone();
            let _ = &mut query_project;
            // Change text to `[[Top` to test ambiguous disambiguation completion
            buffer.update(cx, |b, cx| b.edit([(2..5, "Top")], None, cx));
            let snap = buffer.read(cx).snapshot();
            let end = snap.anchor_after(snap.len());
            markdown_wikilink_completions(&project, &buffer, end, cx)
        });
        let _ = anchor;
        let resp = resp.expect("completions returned");
        let texts: Vec<_> = resp
            .completions
            .iter()
            .map(|c| c.new_text.as_str())
            .collect();
        assert_eq!(texts, vec!["a/Topic]]", "b/Topic]]"]);

        // Typing `[[Uni` completes unique note by title
        let unique_resp = cx.update(|cx| {
            buffer.update(cx, |b, cx| b.edit([(2..5, "Uni")], None, cx));
            let snap = buffer.read(cx).snapshot();
            let end = snap.anchor_after(snap.len());
            markdown_wikilink_completions(&project, &buffer, end, cx)
        });
        let unique_resp = unique_resp.expect("unique completion");
        let unique_texts: Vec<_> = unique_resp
            .completions
            .iter()
            .map(|c| c.new_text.as_str())
            .collect();
        assert_eq!(unique_texts, vec!["Unique]]"]);
    }
}
