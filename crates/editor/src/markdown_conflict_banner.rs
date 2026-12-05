use gpui::{
    Context, EventEmitter, IntoElement, ParentElement, Render, Styled, Subscription, WeakEntity,
    Window,
};
use ui::{Button, ButtonStyle, Icon, IconName, Label, LabelSize, h_flex, prelude::*};
use workspace::item::{Item as _, ItemHandle, SaveOptions};
use workspace::notifications::{DetachAndPromptErr as _, NotificationId};
use workspace::{Toast, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView, Workspace};

use crate::{Editor, EditorEvent};

pub struct ConflictBanner {
    workspace: WeakEntity<Workspace>,
    active_editor: Option<WeakEntity<Editor>>,
    visible: bool,
    _subscription: Option<Subscription>,
}

impl ConflictBanner {
    pub fn new(workspace: WeakEntity<Workspace>, _cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            active_editor: None,
            visible: false,
            _subscription: None,
        }
    }

    fn sync_visibility(&mut self, cx: &mut Context<Self>) {
        let should_show = self
            .active_editor
            .as_ref()
            .and_then(|editor| editor.upgrade())
            .is_some_and(|editor| editor.read(cx).has_conflict(cx));
        if should_show != self.visible {
            self.visible = should_show;
            cx.emit(ToolbarItemEvent::ChangeLocation(if should_show {
                ToolbarItemLocation::Secondary
            } else {
                ToolbarItemLocation::Hidden
            }));
            cx.notify();
        }
    }

    fn resolve_keep_both(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor.as_ref().and_then(|e| e.upgrade()) else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let project = workspace.read(cx).project().clone();
        let active_pane = workspace.read(cx).active_pane().downgrade();
        let task = editor.update(cx, |editor, cx| editor.keep_both(project, window, cx));
        let workspace_weak = self.workspace.clone();
        cx.spawn_in(window, async move |this, cx| {
            if let Some(conflict_path) = task.await? {
                let filename = conflict_path.path.as_unix_str().to_string();
                if let Ok(open_task) = workspace_weak.update_in(cx, |workspace, window, cx| {
                    workspace.open_path(conflict_path, Some(active_pane), true, window, cx)
                }) {
                    let _ = open_task.await;
                }
                let _ = workspace_weak.update(cx, |workspace, cx| {
                    workspace.show_toast(
                        Toast::new(
                            NotificationId::named("conflict-kept-both".into()),
                            format!("已保留双方，冲突副本已保存至 {filename}"),
                        )
                        .autohide(),
                        cx,
                    );
                });
            }
            let _ = this.update(cx, |banner, cx| banner.sync_visibility(cx));
            anyhow::Ok(())
        })
        .detach_and_prompt_err("保留冲突副本失败", window, cx, |_, _, _| None);
    }

    fn resolve_overwrite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor.as_ref().and_then(|e| e.upgrade()) else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let project = workspace.read(cx).project().clone();
        let task = editor.update(cx, |editor, cx| {
            editor.save_overwriting(SaveOptions::default(), project, window, cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            task.await?;
            let _ = this.update(cx, |banner, cx| banner.sync_visibility(cx));
            anyhow::Ok(())
        })
        .detach_and_prompt_err("覆盖磁盘文件失败", window, cx, |_, _, _| None);
    }

    fn resolve_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor.as_ref().and_then(|e| e.upgrade()) else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let project = workspace.read(cx).project().clone();
        let task = editor.update(cx, |editor, cx| editor.reload(project, window, cx));
        cx.spawn_in(window, async move |this, cx| {
            task.await?;
            let _ = this.update(cx, |banner, cx| banner.sync_visibility(cx));
            anyhow::Ok(())
        })
        .detach_and_prompt_err("重新加载文件失败", window, cx, |_, _, _| None);
    }
}

impl EventEmitter<ToolbarItemEvent> for ConflictBanner {}

impl ToolbarItemView for ConflictBanner {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self._subscription = None;
        self.active_editor = None;
        self.visible = false;

        let Some(editor) = active_pane_item.and_then(|item| item.act_as::<Editor>(cx)) else {
            return ToolbarItemLocation::Hidden;
        };

        self.active_editor = Some(editor.downgrade());
        self._subscription = Some(cx.subscribe(&editor, |this, _, event, cx| {
            if matches!(
                event,
                EditorEvent::Saved
                    | EditorEvent::DirtyChanged
                    | EditorEvent::FileHandleChanged
                    | EditorEvent::BufferEdited
            ) {
                this.sync_visibility(cx);
            }
        }));

        self.visible = editor.read(cx).has_conflict(cx);
        if self.visible {
            ToolbarItemLocation::Secondary
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

impl Render for ConflictBanner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.visible {
            return div().into_any_element();
        }

        h_flex()
            .w_full()
            .px_3()
            .py_1()
            .gap_2()
            .justify_between()
            .bg(cx.theme().status().warning_background)
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(IconName::Warning).color(Color::Warning))
                    .child(
                        Label::new(
                            "检测到外部修改冲突：自动保存已暂停，本地修改与磁盘文件均已保留",
                        )
                        .size(LabelSize::Small),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("conflict-keep-both", "保留双方")
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.resolve_keep_both(window, cx);
                            })),
                    )
                    .child(
                        Button::new("conflict-overwrite", "覆盖磁盘")
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.resolve_overwrite(window, cx);
                            })),
                    )
                    .child(
                        Button::new("conflict-discard", "放弃本地修改")
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.resolve_discard(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}
