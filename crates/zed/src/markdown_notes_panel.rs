mod graph_layout;
mod links_view;
mod local_graph;
mod outline;
#[cfg(test)]
mod properties;
mod relations;
pub(crate) mod sidebar_layout;

use anyhow::Result;
use db::kvp::KeyValueStore;
use editor::{Editor, EditorEvent};
use futures::{FutureExt as _, future::Shared};
use gpui::{
    Action, AnyElement, App, AsyncWindowContext, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Pixels, Render, Subscription, Task, WeakEntity, Window, actions, prelude::*, px,
};
use project::{
    Project,
    markdown_index::{MarkdownIndexEvent, VaultNoteKey, is_indexable_markdown_path},
};
use theme::ActiveTheme as _;
use ui::{IconName, v_flex};

pub(crate) use relations::open_relations;
use sidebar_layout::{InspectorPage, SidebarLayout};
use util::ResultExt as _;
use workspace::{
    Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

actions!(
    markdown_notes_panel,
    [
        ToggleFocus,
        /// 添加当前笔记的属性。
        EditProperties,
        /// 查看当前笔记的链入和链出关系。
        OpenRelations,
        /// Switch the active note between reading and editing.
        ToggleReadingView,
        /// Switch the active note between Markdown Live Preview and source editing.
        ToggleEditingMode,
    ]
);

const MARKDOWN_NOTES_PANEL_KEY: &str = "MarkdownNotesPanel";

pub(crate) fn open_properties(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some(editor) = workspace
        .active_item(cx)
        .and_then(|item| item.downcast::<editor::Editor>())
    {
        editor.update(cx, |editor, cx| editor.add_markdown_property(window, cx));
    }
}

#[allow(dead_code)]
pub fn init(cx: &mut App) {
    let _ = cx;
}

pub struct MarkdownNotesPanel {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    focus_handle: FocusHandle,
    active_editor: Option<WeakEntity<Editor>>,
    active_editor_subscriptions: Vec<Subscription>,
    active_note_key: Option<VaultNoteKey>,
    page: InspectorPage,
    layout: SidebarLayout,
    outline: outline::OutlineState,
    links_view: links_view::LinksViewState,
    pending_layout_write: Option<Shared<Task<()>>>,
    active: bool,
    position: DockPosition,
    width: Pixels,
    _subscriptions: Vec<Subscription>,
}

impl MarkdownNotesPanel {
    pub fn load(
        workspace: WeakEntity<Workspace>,
        cx: AsyncWindowContext,
    ) -> Task<Result<Entity<Self>>> {
        cx.spawn(async move |cx| {
            let layout_scope = workspace.read_with(cx, SidebarLayout::scope)?;
            let layout = if let Some(scope) = layout_scope {
                let db = cx.update(|_, cx| KeyValueStore::global(cx))?;
                cx.background_spawn(async move { SidebarLayout::read(&db, &scope) })
                    .await
                    .log_err()
                    .unwrap_or_default()
            } else {
                SidebarLayout::default()
            };
            workspace.update_in(cx, |workspace, _, cx| {
                let workspace_weak = cx.weak_entity();
                let project = workspace.project().clone();
                let workspace_entity = cx.entity();
                let initial_editor = workspace
                    .active_item(cx)
                    .and_then(|item| item.downcast::<Editor>());
                cx.new(|cx| {
                    Self::new(
                        workspace_weak,
                        &workspace_entity,
                        initial_editor,
                        project,
                        layout,
                        cx,
                    )
                })
            })
        })
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        workspace_entity: &Entity<Workspace>,
        initial_editor: Option<Entity<Editor>>,
        project: Entity<Project>,
        layout: SidebarLayout,
        cx: &mut Context<Self>,
    ) -> Self {
        let index = project.read(cx).markdown_index();
        let index_sub = cx.subscribe(&index, |this, _, _: &MarkdownIndexEvent, cx| {
            this.links_view.invalidate();
            if this.page == InspectorPage::Links {
                cx.notify();
            }
        });
        let ws_sub = cx.subscribe(
            workspace_entity,
            |this, ws, event: &workspace::Event, cx| {
                if matches!(
                    event,
                    workspace::Event::ActiveItemChanged | workspace::Event::ItemRemoved { .. }
                ) {
                    this.sync_active_editor(&ws, cx);
                }
            },
        );

        let mut this = Self {
            workspace,
            project,
            focus_handle: cx.focus_handle(),
            active_editor: None,
            active_editor_subscriptions: Vec::new(),
            active_note_key: None,
            page: layout.default_page,
            layout,
            outline: outline::OutlineState::default(),
            links_view: links_view::LinksViewState::default(),
            pending_layout_write: None,
            active: !cfg!(test),
            position: DockPosition::Right,
            width: px(248.),
            _subscriptions: vec![index_sub, ws_sub],
        };
        this.set_active_editor(initial_editor, cx);
        this
    }

    fn save_layout(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self
            .workspace
            .read_with(cx, SidebarLayout::scope)
            .log_err()
            .flatten()
        else {
            return;
        };
        let db = KeyValueStore::global(cx);
        let layout = self.layout;
        let previous_write = self.pending_layout_write.take();
        let write = cx
            .background_spawn(async move {
                if let Some(previous_write) = previous_write {
                    previous_write.await;
                }
                layout.write(&db, &scope).await.log_err();
            })
            .shared();
        cx.background_spawn(write.clone()).detach();
        self.pending_layout_write = Some(write);
    }

    fn sync_active_editor(&mut self, workspace: &Entity<Workspace>, cx: &mut Context<Self>) {
        let active_editor = workspace
            .read(cx)
            .active_item(cx)
            .and_then(|item| item.downcast::<Editor>());
        self.set_active_editor(active_editor, cx);
    }

    fn set_active_editor(&mut self, active_editor: Option<Entity<Editor>>, cx: &mut Context<Self>) {
        let active_note_key = active_editor
            .as_ref()
            .and_then(|editor| note_key_for_editor(editor.read(cx), self.project.read(cx), cx));
        let active_editor = active_editor.filter(|_| active_note_key.is_some());
        self.active_editor_subscriptions.clear();
        if let Some(editor) = active_editor.as_ref() {
            let mut is_read_only = editor.read(cx).read_only(cx);
            let obs = cx.observe(editor, move |_, editor, cx| {
                let current = editor.read(cx).read_only(cx);
                if is_read_only != current {
                    is_read_only = current;
                    cx.notify();
                }
            });
            let sub = cx.subscribe(editor, |this, editor, event: &EditorEvent, cx| {
                // 非大纲页签直接跳过大纲同步；正文组词期间也冻结，避免结构重算抖动。
                if matches!(
                    event,
                    EditorEvent::BufferEdited
                        | EditorEvent::Edited { .. }
                        | EditorEvent::Reparsed(_)
                        | EditorEvent::TransactionUndone { .. }
                        | EditorEvent::SelectionsChanged { .. }
                ) && this.page == InspectorPage::Outline
                    && !editor.read(cx).is_markdown_composing(cx)
                    && this.outline.sync_from_editor(Some(&editor), cx)
                {
                    cx.notify();
                }
            });
            self.active_editor_subscriptions.push(obs);
            self.active_editor_subscriptions.push(sub);
        }
        if self.page == InspectorPage::Outline {
            self.outline.sync_from_editor(active_editor.as_ref(), cx);
        }
        self.active_editor = active_editor.map(|editor| editor.downgrade());
        if self.active_note_key != active_note_key {
            self.links_view.invalidate();
        }
        self.active_note_key = active_note_key;
        cx.notify();
    }
}

fn note_key_for_editor(editor: &Editor, project: &Project, cx: &App) -> Option<VaultNoteKey> {
    let buffer = editor.buffer().read(cx).as_singleton()?;
    let file = buffer.read(cx).file()?;
    let worktree_id = file.worktree_id(cx);
    let path = file.path();
    let is_markdown = if path.is_empty() {
        project
            .worktree_for_id(worktree_id, cx)
            .is_some_and(|worktree| is_indexable_markdown_path(worktree.read(cx).root_name()))
    } else {
        is_indexable_markdown_path(path)
    };
    is_markdown.then(|| VaultNoteKey {
        worktree_id,
        path: path.clone(),
    })
}

impl Panel for MarkdownNotesPanel {
    fn persistent_name() -> &'static str {
        "笔记属性与反链"
    }

    fn panel_key() -> &'static str {
        MARKDOWN_NOTES_PANEL_KEY
    }

    fn activation_focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }

    fn position(&self, _: &Window, _: &App) -> DockPosition {
        self.position
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        matches!(position, DockPosition::Left | DockPosition::Right)
    }

    fn set_position(&mut self, position: DockPosition, _: &mut Window, cx: &mut Context<Self>) {
        self.position = position;
        cx.notify();
    }

    fn default_size(&self, _: &Window, _: &App) -> Pixels {
        self.width
    }

    fn icon(&self, _: &Window, _: &App) -> Option<IconName> {
        Some(IconName::Notepad)
    }

    fn icon_tooltip(&self, _window: &Window, _: &App) -> Option<&'static str> {
        Some("大纲与链接")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn starts_open(&self, _window: &Window, _: &App) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool, _window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if active {
            let ws_weak = self.workspace.clone();
            cx.spawn(async move |this, cx| {
                let Some(ws) = ws_weak.upgrade() else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.sync_active_editor(&ws, cx);
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn activation_priority(&self) -> u32 {
        8
    }
}

impl Focusable for MarkdownNotesPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for MarkdownNotesPanel {}

impl Render for MarkdownNotesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.render_page(window, cx);
        v_flex()
            .id("note-inspector")
            .key_context("MarkdownNotesPanel")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .child(self.inspector_tabs(cx))
            .child(
                v_flex()
                    .id("note-inspector-scroll")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_1()
                    .child(page),
            )
    }
}

impl MarkdownNotesPanel {
    fn render_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            InspectorPage::Links => links_view::render_links_page(self, window, cx),
            InspectorPage::Outline => self.outline.render(self.active_editor.clone(), cx),
        }
    }
}

impl MarkdownNotesPanel {
    pub(crate) fn show_outline(&mut self, cx: &mut Context<Self>) {
        self.show_page(InspectorPage::Outline, cx);
    }

    /// 切到大纲时按当前正文补一次同步：停在其他页签期间大纲不跟随编辑。
    pub(crate) fn show_page(&mut self, page: InspectorPage, cx: &mut Context<Self>) {
        self.page = page;
        if page == InspectorPage::Outline {
            let editor = self.active_editor.as_ref().and_then(|weak| weak.upgrade());
            self.outline.sync_from_editor(editor.as_ref(), cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn note_outline_refreshes_when_markdown_language_is_loaded(cx: &mut gpui::TestAppContext) {
        let app = crate::zed::tests::init_test(cx);
        let buffer = cx.new(|cx| {
            let buffer = language::Buffer::local(
                "---\n状态: 草稿\n---\n\n# 计划\n\n## 进度\n\n```markdown\n# 不在大纲中\n```\n\n记录\n---\n",
                cx,
            );
            buffer.set_language_registry(app.languages.clone());
            buffer
        });
        let window =
            cx.add_window(|window, cx| Editor::for_buffer(buffer.clone(), None, window, cx));
        let editor = window.root(cx).unwrap();
        let mut outline = outline::OutlineState::default();
        let initial_version = buffer.read_with(cx, |buffer, _| buffer.version());
        cx.update(|cx| outline.sync_from_editor(Some(&editor), cx));
        assert!(outline.visible_items().is_empty());

        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(language::markdown_lang()), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            buffer.read_with(cx, |buffer, _| buffer.version()),
            initial_version
        );
        cx.update(|cx| outline.sync_from_editor(Some(&editor), cx));
        let items = outline.visible_items();
        let titles = items
            .iter()
            .map(|item| item.item.title.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(titles, ["计划", "进度", "记录"]);
        assert_eq!(items[1].item.depth, 1);
    }

    /// 停在链接页签时大纲不跟随编辑；切回大纲页签要立即按当前正文同步。
    #[gpui::test]
    async fn switching_to_outline_tab_syncs_from_current_note(cx: &mut gpui::TestAppContext) {
        let app = crate::zed::tests::init_test(cx);
        cx.update(|cx| cx.set_global(db::AppDatabase::test_new()));
        app.fs
            .as_fake()
            .insert_tree("/vault", serde_json::json!({ "a.md": "# 一\n" }))
            .await;
        let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
        let item = workspace
            .update_in(cx, |workspace, window, cx| {
                let worktree_id = project.read(cx).worktrees(cx).next().unwrap().read(cx).id();
                workspace.open_path(
                    (worktree_id, util::rel_path::rel_path("a.md")),
                    None,
                    true,
                    window,
                    cx,
                )
            })
            .await
            .unwrap();
        let editor = item.downcast::<Editor>().unwrap();
        let buffer = editor.read_with(cx, |editor, cx| {
            editor.buffer().read(cx).as_singleton().unwrap()
        });
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(language::markdown_lang()), cx)
        });
        let panel = workspace.update_in(cx, |workspace, _, cx| {
            let workspace_weak = cx.weak_entity();
            let workspace_entity = cx.entity();
            let project = workspace.project().clone();
            let mut layout = SidebarLayout::default();
            layout.default_page = InspectorPage::Links;
            cx.new(|cx| {
                MarkdownNotesPanel::new(
                    workspace_weak,
                    &workspace_entity,
                    Some(editor.clone()),
                    project,
                    layout,
                    cx,
                )
            })
        });
        cx.run_until_parked();

        buffer.update(cx, |buffer, cx| {
            let end = buffer.len();
            buffer.edit([(end..end, "\n## 二\n")], None, cx);
        });
        cx.run_until_parked();
        let titles = |panel: &Entity<MarkdownNotesPanel>, cx: &mut gpui::VisualTestContext| {
            panel.read_with(cx, |panel, _| {
                panel
                    .outline
                    .visible_items()
                    .iter()
                    .map(|item| item.item.title.to_string())
                    .collect::<Vec<_>>()
            })
        };
        assert!(titles(&panel, cx).is_empty(), "链接页签期间大纲不同步");

        panel.update(cx, |panel, cx| panel.show_page(InspectorPage::Outline, cx));
        assert_eq!(titles(&panel, cx), ["一", "二"]);
    }
}
