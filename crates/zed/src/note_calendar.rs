mod card_view;
mod config;
mod dates;
mod lunar;
pub(crate) mod note_ops;
#[cfg(test)]
mod view_tests;

use anyhow::Result;
use chrono::{Datelike, Local, Months, NaiveDate};
use db::kvp::KeyValueStore;
use futures::{FutureExt as _, future::Shared};
use gpui::{
    Anchor, AnyElement, AnyView, App, AsyncWindowContext, Context, DismissEvent, Entity, EntityId,
    FontWeight, IntoElement, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Render, Role,
    Subscription, Task, WeakEntity, Window, actions, div, prelude::*, px, relative,
};
use project::{
    Project, Worktree, WorktreeId,
    markdown_index::{MarkdownIndexEvent, MarkdownVaultIndex, VaultNoteKey},
    worktree_store::WorktreeStoreEvent,
};
use theme::ActiveTheme as _;
use ui::{
    Button, ButtonCommon as _, ButtonLike, ButtonSize, ButtonStyle, Clickable as _, Color,
    ContextMenu, IconButton, IconName, IconPosition, IconSize, Label, LabelCommon as _, LabelSize,
    PopoverMenu, TintColor, Tooltip, h_flex, right_click_menu, v_flex,
};
use util::ResultExt as _;
use workspace::{
    DockAccessoryHandle, DockAccessoryPlacement, DraggedDockAccessory, ResizingDockAccessory,
    Workspace,
};

use crate::markdown_notes_panel::sidebar_layout::SidebarLayout;
use config::{
    CalendarConfig, CalendarViewMode, ConfigEdit, MAX_PANEL_FRACTION, PendingConfigEdits,
    compute_resized_height,
};
use dates::{
    CalendarDay, WEEKDAY_NAMES, daily_date_from_path, daily_note_rel_path, day_accessibility_label,
    days_in_month, first_of_month, month_weeks, next_midnight_delay,
};
use note_ops::{create_note_exclusive, local_note_worktree, open_note_at_line};

pub(crate) use config::{CalendarPlacement, DEFAULT_HEIGHT, clamp_height};

actions!(
    note_calendar,
    [
        /// 显示或隐藏侧栏日历。
        ToggleCalendar,
        /// 将日历停靠到左侧栏顶部。
        PlaceCalendarLeftTop,
        /// 将日历停靠到左侧栏底部。
        PlaceCalendarLeftBottom,
        /// 将日历停靠到右侧栏顶部。
        PlaceCalendarRightTop,
        /// 将日历停靠到右侧栏底部。
        PlaceCalendarRightBottom,
        /// 将日历停靠到顶部。
        PlaceCalendarTop,
        /// 将日历停靠到底部。
        PlaceCalendarBottom,
        /// 将日历放入新开的独立左侧栏顶部。
        PlaceCalendarStandaloneLeft,
        /// 将日历放入新开的独立左侧栏底部。
        PlaceCalendarStandaloneLeftBottom,
        /// 将日历放入新开的独立右侧栏顶部。
        PlaceCalendarStandaloneRight,
        /// 将日历放入新开的独立右侧栏底部。
        PlaceCalendarStandaloneRightBottom,
        /// 隐藏侧栏日历。
        HideCalendar,
    ]
);

const HANDLE_HEIGHT: Pixels = px(10.);
const DAY_HEIGHT: Pixels = px(24.);
const MIN_DAY_ROW_HEIGHT: Pixels = px(24.);
const MAX_DAY_ROW_HEIGHT: Pixels = px(34.);
const WEEK_NUMBER_WIDTH: Pixels = px(20.);
const NOTE_DOT_SIZE: Pixels = px(3.);

struct CalendarResize {
    start_y: Pixels,
    height: Option<Pixels>,
}

/// Per-render derived state for the day grid's daily-note indicators.
#[derive(Default)]
pub(super) struct DailyNotes {
    pub worktree_id: Option<WorktreeId>,
    pub index: Option<Entity<MarkdownVaultIndex>>,
    pub active_date: Option<NaiveDate>,
}

pub(crate) struct NoteCalendarView {
    workspace: WeakEntity<Workspace>,
    scope: Option<String>,
    month: Option<NaiveDate>,
    config: CalendarConfig,
    resize: Option<CalendarResize>,
    pending_io: Option<Shared<Task<()>>>,
    pending_read_edits: Option<PendingConfigEdits>,
    midnight_timer: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl NoteCalendarView {
    pub(crate) fn load(
        workspace: WeakEntity<Workspace>,
        cx: AsyncWindowContext,
    ) -> Task<Result<Entity<Self>>> {
        cx.spawn(async move |cx| {
            let scope = workspace.read_with(cx, SidebarLayout::scope)?;
            let config = if let Some(scope_value) = scope.clone() {
                let db = cx.update(|_, cx| KeyValueStore::global(cx))?;
                cx.background_spawn(async move { CalendarConfig::read(&db, &scope_value) })
                    .await
                    .log_err()
                    .unwrap_or_default()
            } else {
                CalendarConfig::default()
            };
            let workspace_for_new = workspace.clone();
            workspace.update_in(cx, |workspace, _, cx| {
                let ws_entity = cx.entity();
                let project = workspace.project().clone();
                cx.new(|cx| Self::new(workspace_for_new, &ws_entity, project, scope, config, cx))
            })
        })
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        ws_entity: &Entity<Workspace>,
        project: Entity<Project>,
        scope: Option<String>,
        config: CalendarConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let worktrees = project.read(cx).worktree_store();
        let worktree_sub =
            cx.subscribe(
                &worktrees,
                |this, _, event: &WorktreeStoreEvent, cx| match event {
                    WorktreeStoreEvent::WorktreeAdded(_)
                    | WorktreeStoreEvent::WorktreeRemoved(_, _)
                    | WorktreeStoreEvent::WorktreeOrderChanged => {
                        if let Some(workspace) = this.workspace.upgrade() {
                            this.reload_for_vault(&workspace, cx);
                        }
                        cx.notify();
                    }
                    WorktreeStoreEvent::WorktreeUpdatedEntries(_, _) => cx.notify(),
                    _ => {}
                },
            );
        let index = project.read(cx).markdown_index();
        let index_sub = cx.subscribe(&index, |_, _, _: &MarkdownIndexEvent, cx| cx.notify());
        let ws_sub = cx.subscribe(ws_entity, |this, ws, event: &workspace::Event, cx| {
            if matches!(
                event,
                workspace::Event::ActiveItemChanged | workspace::Event::ItemRemoved { .. }
            ) {
                this.reload_for_vault(&ws, cx);
                cx.notify();
            }
        });
        let mut this = Self {
            workspace,
            scope,
            month: None,
            config,
            resize: None,
            pending_io: None,
            pending_read_edits: None,
            midnight_timer: None,
            _subscriptions: vec![worktree_sub, index_sub, ws_sub],
        };
        this.arm_midnight_timer(cx);
        this
    }

    fn arm_midnight_timer(&mut self, cx: &mut Context<Self>) {
        let delay = next_midnight_delay(Local::now());
        self.midnight_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                this.arm_midnight_timer(cx);
                cx.notify();
            })
            .log_err();
        }));
    }

    fn reload_for_vault(&mut self, workspace: &Entity<Workspace>, cx: &mut Context<Self>) {
        let scope = SidebarLayout::scope(workspace.read(cx), cx);
        if self.scope == scope {
            return;
        }
        self.scope = scope.clone();
        self.resize = None;
        self.pending_read_edits = Some(PendingConfigEdits::default());
        let db = KeyValueStore::global(cx);
        let previous = self.pending_io.take();
        let workspace = workspace.downgrade();
        let read = cx
            .spawn(async move |this, cx| {
                if let Some(previous) = previous {
                    previous.await;
                }
                let config = if let Some(scope_value) = scope.clone() {
                    cx.background_spawn(async move { CalendarConfig::read(&db, &scope_value) })
                        .await
                        .log_err()
                        .unwrap_or_default()
                } else {
                    CalendarConfig::default()
                };
                let applied = this
                    .update(cx, |this, cx| {
                        if this.scope != scope {
                            return false;
                        }
                        let mut config = config;
                        if let Some(edits) = this.pending_read_edits.take() {
                            edits.apply(&mut config);
                        }
                        this.config = config;
                        cx.notify();
                        true
                    })
                    .log_err()
                    .unwrap_or(false);
                if applied {
                    workspace
                        .update(cx, |workspace, cx| {
                            workspace.notify_accessories_changed(cx);
                        })
                        .log_err();
                }
            })
            .shared();
        cx.spawn({
            let read = read.clone();
            async move |_, _| {
                read.await;
            }
        })
        .detach();
        self.pending_io = Some(read);
    }

    fn save_config(&mut self, edit: ConfigEdit, cx: &mut Context<Self>) {
        if let Some(edits) = &mut self.pending_read_edits {
            edits.record(edit);
        }
        let Some(scope) = self.scope.clone() else {
            return;
        };
        let db = KeyValueStore::global(cx);
        let previous = self.pending_io.take();
        let this = cx.weak_entity();
        let write = cx
            .spawn(async move |_, cx| {
                if let Some(previous) = previous {
                    previous.await;
                }
                // Capture the config only after queued reads have applied, and
                // reject the write if the vault moved on while it waited.
                let config = this
                    .read_with(cx, |this, _| {
                        (this.scope.as_deref() == Some(scope.as_str()))
                            .then_some(this.config.clone())
                    })
                    .log_err()
                    .flatten();
                let Some(config) = config else {
                    return;
                };
                cx.background_spawn(async move {
                    config.write(&db, &scope).await.log_err();
                })
                .await;
            })
            .shared();
        cx.spawn({
            let write = write.clone();
            async move |_, _| {
                write.await;
            }
        })
        .detach();
        self.pending_io = Some(write);
    }

    pub(crate) fn set_placement(
        &mut self,
        placement: CalendarPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.config.placement != placement {
            self.resize = None;
            if placement == CalendarPlacement::Hidden {
                self.config.last_visible_placement = self.config.placement;
            }
            self.config.placement = placement;
            self.save_config(ConfigEdit::Placement(placement), cx);
        }
        let dock_pos = placement.dock_position();
        let standalone_side = placement.standalone_side();
        let ws = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            ws.update(cx, |workspace, cx| {
                if let Some(pos) = dock_pos {
                    workspace.open_dock(pos, window, cx);
                }
                if let Some(side) = standalone_side {
                    workspace.open_standalone_sidebar(side, cx);
                }
                workspace.notify_accessories_changed(cx);
            })
            .log_err();
        });
        cx.notify();
    }

    pub(crate) fn is_visible_in_workspace(&self, workspace: &Workspace, cx: &App) -> bool {
        self.config
            .placement
            .dock_placement()
            .is_some_and(|slot| workspace.is_accessory_visible(slot, cx))
    }

    #[cfg(test)]
    pub(crate) fn current_placement(&self) -> CalendarPlacement {
        self.config.placement
    }

    pub(crate) fn resolve_interactive_placement(
        &self,
        target: CalendarPlacement,
        cx: &App,
    ) -> CalendarPlacement {
        let Some(pos) = target.dock_position() else {
            return target;
        };
        let is_agent_exclusive = self
            .workspace
            .read_with(cx, |workspace, cx| {
                workspace.should_route_accessory_to_standalone(pos, cx)
            })
            .unwrap_or(false);
        if is_agent_exclusive {
            target.agent_fallback_standalone()
        } else {
            target
        }
    }

    pub(crate) fn set_placement_interactive(
        &mut self,
        target: CalendarPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolved = self.resolve_interactive_placement(target, cx);
        self.set_placement(resolved, window, cx);
    }

    pub(crate) fn toggle_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let currently_shown = self
            .workspace
            .read_with(cx, |workspace, cx| self.is_visible_in_workspace(workspace, cx))
            .unwrap_or(false);
        if currently_shown {
            self.set_placement(CalendarPlacement::Hidden, window, cx);
            return;
        }
        let desired = if self.config.placement != CalendarPlacement::Hidden {
            self.config.placement
        } else {
            self.config.last_visible_placement
        };
        self.set_placement_interactive(desired, window, cx);
    }

    fn toggle_week_numbers(&mut self, cx: &mut Context<Self>) {
        self.config.show_week_numbers = !self.config.show_week_numbers;
        self.save_config(
            ConfigEdit::ShowWeekNumbers(self.config.show_week_numbers),
            cx,
        );
        cx.notify();
    }

    pub(super) fn set_view_mode(&mut self, view_mode: CalendarViewMode, cx: &mut Context<Self>) {
        if self.config.view_mode != view_mode {
            self.config.view_mode = view_mode;
            self.save_config(ConfigEdit::ViewMode(view_mode), cx);
            cx.notify();
        }
    }

    fn update_resize(&mut self, pointer_y: Pixels, dock_height: Pixels, cx: &mut Context<Self>) {
        let Some(resize) = &mut self.resize else {
            return;
        };
        let next = compute_resized_height(
            self.config.placement,
            resize.start_y,
            self.config.height,
            pointer_y,
            dock_height,
        );
        if resize.height != next {
            resize.height = next;
            cx.notify();
        }
    }

    fn finish_resize(&mut self, should_save: bool, cx: &mut Context<Self>) {
        if let Some(height) = self.resize.take().and_then(|resize| resize.height) {
            if should_save {
                self.config.height = height;
                self.save_config(ConfigEdit::Height(height), cx);
            }
            cx.notify();
        }
    }
}

pub(crate) struct CalendarDockAccessory {
    entity: Entity<NoteCalendarView>,
}

impl CalendarDockAccessory {
    pub(crate) fn new(entity: Entity<NoteCalendarView>) -> Self {
        Self { entity }
    }
}

impl DockAccessoryHandle for CalendarDockAccessory {
    fn entity_id(&self) -> EntityId {
        self.entity.entity_id()
    }

    fn view(&self) -> AnyView {
        self.entity.clone().into()
    }

    fn placement(&self, cx: &App) -> Option<DockAccessoryPlacement> {
        self.entity.read(cx).config.placement.dock_placement()
    }

    fn set_placement(&self, placement: DockAccessoryPlacement, window: &mut Window, cx: &mut App) {
        let target = CalendarPlacement::from_dock_placement(placement);
        self.entity.update(cx, |cal, cx| {
            cal.set_placement(target, window, cx);
        });
    }

    fn on_resize_move(&self, pointer_y: Pixels, dock_height: Pixels, cx: &mut App) {
        self.entity.update(cx, |cal, cx| {
            cal.update_resize(pointer_y, dock_height, cx);
        });
    }
}

impl Render for NoteCalendarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let today = Local::now().date_naive();
        let month = self.month.unwrap_or_else(|| first_of_month(today));
        let is_top = self.config.placement.is_top();
        let is_resizing = cx.is_dragging::<ResizingDockAccessory>();
        let effective_height = self
            .resize
            .as_ref()
            .filter(|_| is_resizing)
            .and_then(|resize| resize.height)
            .unwrap_or(self.config.height);

        let content = match self.config.view_mode {
            CalendarViewMode::Card => self
                .card_view(today, effective_height, cx)
                .into_any_element(),
            CalendarViewMode::Month => v_flex()
                .flex_1()
                .min_h_0()
                .child(self.month_header(month, today, cx))
                .child(self.date_grid(month, today, cx))
                .into_any_element(),
        };

        let handle = resize_handle(is_top, cx);

        use gpui::AnimationExt as _;

        let root = v_flex()
            .id("note-calendar")
            .role(Role::Group)
            .aria_label("日历")
            .flex_none()
            .min_w_0()
            .when(self.config.placement.is_horizontal(), |this| {
                this.w(px(264.))
            })
            .h(effective_height)
            .max_h(relative(MAX_PANEL_FRACTION))
            .min_h_0()
            .overflow_hidden()
            .bg(cx.theme().colors().panel_background);
        let root = if is_top {
            root.child(content).child(handle)
        } else {
            root.child(handle).child(content)
        };
        root.with_animation(
            ("note-calendar-slot", self.config.placement as usize),
            gpui::Animation::new(std::time::Duration::from_millis(140))
                .with_easing(gpui::ease_out_quint()),
            |el, delta| el.opacity(0.6 + 0.4 * delta),
        )
    }
}

impl NoteCalendarView {
    fn daily_note_worktree(&self, cx: &App) -> Option<Entity<Worktree>> {
        self.workspace
            .read_with(cx, |workspace, cx| local_note_worktree(workspace, cx))
            .ok()
            .flatten()
    }

    pub(super) fn daily_notes(&self, cx: &App) -> DailyNotes {
        self.workspace
            .read_with(cx, |workspace, cx| {
                let project = workspace.project().read(cx);
                DailyNotes {
                    worktree_id: local_note_worktree(workspace, cx)
                        .map(|worktree| worktree.read(cx).id()),
                    index: Some(project.markdown_index()),
                    active_date: workspace
                        .active_item(cx)
                        .and_then(|item| item.project_path(cx))
                        .and_then(|path| daily_date_from_path(&path.path)),
                }
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    fn daily_note_exists(&self, date: NaiveDate, cx: &App) -> bool {
        let notes = self.daily_notes(cx);
        day_has_note(&notes, &self.config.daily_note_folder, date, cx)
    }

    pub(super) fn open_daily_note(
        &mut self,
        date: NaiveDate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let project = workspace.read(cx).project().clone();
        let Some(worktree) = self.daily_note_worktree(cx) else {
            let message = if project.read(cx).visible_worktrees(cx).next().is_some() {
                "远程笔记库暂不支持打开或新建日记"
            } else {
                "没有打开的笔记库"
            };
            project.update(cx, |project, cx| {
                project.notify_toast("note-calendar-no-vault", message.into(), cx);
            });
            return;
        };
        let Some(rel_path) = daily_note_rel_path(&self.config.daily_note_folder, date) else {
            let folder = self.config.daily_note_folder.clone();
            project.update(cx, |project, cx| {
                project.notify_toast(
                    "note-calendar-invalid-folder",
                    format!("日记目录无效：{folder}"),
                    cx,
                );
            });
            return;
        };
        let worktree_id = worktree.read(cx).id();
        if let Some(entry) = worktree.read(cx).entry_for_path(&rel_path) {
            if entry.is_dir() {
                let path = rel_path.as_unix_str().to_owned();
                project.update(cx, |project, cx| {
                    project.notify_toast(
                        "note-calendar-directory",
                        format!("同名目录已存在：{path}"),
                        cx,
                    );
                });
                return;
            }
            let key = VaultNoteKey {
                worktree_id,
                path: rel_path,
            };
            open_note_at_line(&self.workspace, key, None, false, window, cx);
            return;
        }
        create_note_exclusive(
            &self.workspace,
            &project,
            worktree_id,
            rel_path,
            "note-calendar-create-failed",
            window,
            cx,
        );
    }

    fn reveal_daily_note(&mut self, date: NaiveDate, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let project = workspace.read(cx).project().clone();
        let Some(worktree) = self.daily_note_worktree(cx) else {
            return;
        };
        let Some(rel_path) = daily_note_rel_path(&self.config.daily_note_folder, date) else {
            return;
        };
        let entry_id = worktree
            .read(cx)
            .entry_for_path(&rel_path)
            .map(|entry| entry.id);
        match entry_id {
            Some(entry_id) => {
                project.update(cx, |_, cx| {
                    cx.emit(::project::Event::RevealInProjectPanel(entry_id));
                });
            }
            None => {
                let path = rel_path.as_unix_str().to_owned();
                project.update(cx, |project, cx| {
                    project.notify_toast(
                        "note-calendar-reveal-missing",
                        format!("日记尚未创建：{path}"),
                        cx,
                    );
                });
            }
        }
    }

    pub(super) fn day_context_menu(
        &self,
        date: NaiveDate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ContextMenu> {
        let view = cx.weak_entity();
        ContextMenu::build(window, cx, move |menu, _, _| {
            let open_view = view.clone();
            let reveal_view = view.clone();
            menu.entry("打开/新建日记", None, move |window, cx| {
                open_view
                    .update(cx, |cal, cx| cal.open_daily_note(date, window, cx))
                    .log_err();
            })
            .entry("在文件树中显示", None, move |_, cx| {
                reveal_view
                    .update(cx, |cal, cx| cal.reveal_daily_note(date, cx))
                    .log_err();
            })
        })
    }

    pub(crate) fn placement_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ContextMenu> {
        let current = self.config.placement;
        let current_mode = self.config.view_mode;
        let show_week_numbers = self.config.show_week_numbers;
        let view = cx.weak_entity();
        let today = Local::now().date_naive();
        ContextMenu::build(window, cx, move |menu, _, _| {
            let open_today = view.clone();
            let menu = menu
                .entry("打开今天的日记", None, move |window, cx| {
                    open_today
                        .update(cx, |cal, cx| cal.open_daily_note(today, window, cx))
                        .log_err();
                })
                .separator();
            let add_mode = |menu: ContextMenu, label: &'static str, mode: CalendarViewMode| {
                let view = view.clone();
                menu.toggleable_entry(
                    label,
                    current_mode == mode,
                    IconPosition::Start,
                    None,
                    move |_, cx| {
                        view.update(cx, |cal, cx| cal.set_view_mode(mode, cx))
                            .log_err();
                    },
                )
            };
            let menu = add_mode(menu, "今日卡片视图", CalendarViewMode::Card);
            let menu = add_mode(menu, "月历网格视图", CalendarViewMode::Month).separator();
            let week_view = view.clone();
            let menu = menu.toggleable_entry(
                "显示周数",
                show_week_numbers,
                IconPosition::Start,
                None,
                move |_, cx| {
                    week_view
                        .update(cx, |cal, cx| cal.toggle_week_numbers(cx))
                        .log_err();
                },
            );
            let add_target = |menu: ContextMenu, target: CalendarPlacement| {
                let view = view.clone();
                menu.toggleable_entry(
                    target.menu_label(),
                    current == target,
                    IconPosition::Start,
                    None,
                    move |window, cx| {
                        view.update(cx, |cal, cx| cal.set_placement_interactive(target, window, cx))
                            .log_err();
                    },
                )
            };
            let menu = menu.separator();
            let menu = add_target(menu, CalendarPlacement::LeftTop);
            let menu = add_target(menu, CalendarPlacement::LeftBottom);
            let menu = add_target(menu, CalendarPlacement::RightTop);
            let menu = add_target(menu, CalendarPlacement::RightBottom);
            let menu = add_target(menu, CalendarPlacement::Top);
            let menu = add_target(menu, CalendarPlacement::Bottom);
            let menu = menu.separator();
            let menu = add_target(menu, CalendarPlacement::StandaloneLeft);
            let menu = add_target(menu, CalendarPlacement::StandaloneLeftBottom);
            let menu = add_target(menu, CalendarPlacement::StandaloneRight);
            let menu = add_target(menu, CalendarPlacement::StandaloneRightBottom);
            let menu = menu.separator();
            add_target(menu, CalendarPlacement::Hidden)
        })
    }

    pub(super) fn placement_popover(&self, cx: &Context<Self>) -> PopoverMenu<ContextMenu> {
        let view = cx.weak_entity();
        PopoverMenu::new("calendar-placement-popover")
            .anchor(Anchor::TopRight)
            .trigger_with_tooltip(
                IconButton::new("calendar-placement-btn", IconName::Ellipsis)
                    .size(ButtonSize::Compact)
                    .icon_size(IconSize::XSmall)
                    .aria_label("调整日历位置"),
                Tooltip::text("调整或隐藏日历，也可拖动标题到左右侧边"),
            )
            .menu(move |window, cx| {
                view.update(cx, |cal, cx| cal.placement_menu(window, cx))
                    .ok()
            })
    }

    fn month_picker(&self, month: NaiveDate, cx: &Context<Self>) -> PopoverMenu<ContextMenu> {
        let view = cx.weak_entity();
        let year = month.year();
        let current_month = month.month();
        PopoverMenu::new("calendar-month-picker")
            .anchor(Anchor::BottomLeft)
            .trigger_with_tooltip(
                ButtonLike::new("calendar-month-label")
                    .style(ButtonStyle::Transparent)
                    .size(ButtonSize::Compact)
                    .child(Label::new(format!("{}月", current_month)).weight(FontWeight::SEMIBOLD)),
                Tooltip::text("选择月份"),
            )
            .menu(move |window, cx| {
                let view = view.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, cx| {
                    let menu_entity = cx.weak_entity();
                    menu.custom_row(move |_, _| {
                        month_grid(year, current_month, view.clone(), menu_entity.clone())
                    })
                }))
            })
    }

    fn year_picker(&self, month: NaiveDate, cx: &Context<Self>) -> PopoverMenu<ContextMenu> {
        let view = cx.weak_entity();
        let year = month.year();
        let month_number = month.month();
        PopoverMenu::new("calendar-year-picker")
            .anchor(Anchor::BottomLeft)
            .trigger_with_tooltip(
                ButtonLike::new("calendar-year-label")
                    .style(ButtonStyle::Transparent)
                    .size(ButtonSize::Compact)
                    .child(
                        Label::new(year.to_string())
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                Tooltip::text("选择年份"),
            )
            .menu(move |window, cx| {
                let view = view.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    (year - 5..=year + 5).fold(menu.header("年份"), |menu, candidate| {
                        let view = view.clone();
                        menu.toggleable_entry(
                            format!("{candidate}年"),
                            candidate == year,
                            IconPosition::Start,
                            None,
                            move |_, cx| {
                                view.update(cx, |cal, cx| {
                                    cal.month = NaiveDate::from_ymd_opt(candidate, month_number, 1);
                                    cx.notify();
                                })
                                .log_err();
                            },
                        )
                    })
                }))
            })
    }

    fn month_header(
        &self,
        month: NaiveDate,
        today: NaiveDate,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let navigate = |id, icon, description, target| {
            IconButton::new(id, icon)
                .size(ButtonSize::Compact)
                .aria_label(description)
                .tooltip(Tooltip::text(description))
                .on_click(cx.listener(move |cal, _, _, cx| {
                    if let Some(month) = target {
                        cal.month = Some(month);
                        cx.notify();
                    }
                }))
        };
        let view = cx.weak_entity();
        let entity_id = cx.entity_id();

        let header = h_flex()
            .id("calendar-month-header")
            .flex_shrink_0()
            .min_h_9()
            .px_2()
            .gap_1()
            .justify_between()
            .child(
                h_flex()
                    .id("calendar-month-drag")
                    .debug_selector(|| "calendar-month-drag".into())
                    .min_h_9()
                    .min_w_0()
                    .flex_1()
                    .gap_1()
                    .flex_wrap()
                    .cursor_grab()
                    .on_drag(
                        DraggedDockAccessory {
                            entity_id,
                            label: "日历".into(),
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .child(self.month_picker(month, cx))
                    .child(self.year_picker(month, cx)),
            )
            .child(
                h_flex()
                    .gap_0p5()
                    .flex_shrink_0()
                    .items_center()
                    .child(navigate(
                        "calendar-previous",
                        IconName::ChevronLeft,
                        "上个月",
                        month.checked_sub_months(Months::new(1)),
                    ))
                    .child(
                        Button::new("calendar-today", "今天")
                            .style(if month == first_of_month(today) {
                                ButtonStyle::Subtle
                            } else {
                                ButtonStyle::Tinted(TintColor::Accent)
                            })
                            .size(ButtonSize::Compact)
                            .on_click(cx.listener(|cal, _, _, cx| {
                                cal.month = None;
                                cx.notify();
                            })),
                    )
                    .child(navigate(
                        "calendar-next",
                        IconName::ChevronRight,
                        "下个月",
                        month.checked_add_months(Months::new(1)),
                    ))
                    .child(self.placement_popover(cx)),
            );

        right_click_menu("calendar-header-context")
            .maybe_menu(move |window, cx| {
                view.update(cx, |cal, cx| cal.placement_menu(window, cx))
                    .ok()
            })
            .trigger(move |_, _, _| header)
    }

    fn date_grid(
        &self,
        month: NaiveDate,
        today: NaiveDate,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let notes = self.daily_notes(cx);
        let show_week_numbers = self.config.show_week_numbers;
        v_flex()
            .flex_1()
            .min_h_0()
            .px_2()
            .pb_1()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(DAY_HEIGHT)
                    .border_b_1()
                    .border_color(colors.border_variant)
                    .when(show_week_numbers, |row| {
                        row.child(h_flex().flex_none().w(WEEK_NUMBER_WIDTH).h_full())
                    })
                    .children(WEEKDAY_NAMES.into_iter().enumerate().map(|(column, name)| {
                        let color = if column >= 5 {
                            Color::Custom(colors.text_accent.alpha(0.7))
                        } else {
                            Color::Muted
                        };
                        day_slot().child(Label::new(name).size(LabelSize::Small).color(color))
                    })),
            )
            .child(
                v_flex()
                    .id("note-calendar-days")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt_1()
                    .children(
                        month_weeks(month).map(|week| self.week_row(week, today, &notes, cx)),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .pt_1()
                    .justify_between()
                    .items_center()
                    .child(
                        Label::new(format!("{}月共 {} 天", month.month(), days_in_month(month)))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(
                        Button::new("calendar-view-toggle", "今日卡片")
                            .style(ButtonStyle::Transparent)
                            .color(Color::Muted)
                            .size(ButtonSize::Compact)
                            .label_size(LabelSize::Small)
                            .tooltip(Tooltip::text("返回今日卡片视图"))
                            .on_click(cx.listener(|cal, _, _, cx| {
                                cal.set_view_mode(CalendarViewMode::Card, cx);
                            })),
                    ),
            )
    }

    fn week_row(
        &self,
        week: [CalendarDay; 7],
        today: NaiveDate,
        notes: &DailyNotes,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        h_flex()
            .flex_1()
            .min_h(MIN_DAY_ROW_HEIGHT)
            .max_h(MAX_DAY_ROW_HEIGHT)
            .when(self.config.show_week_numbers, |row| {
                row.child(week_number_cell(week[0].date))
            })
            .children(week.into_iter().enumerate().map(|(column, day)| {
                day_slot().child(self.day_cell(day, column, today, notes, cx))
            }))
    }

    fn day_cell(
        &self,
        day: CalendarDay,
        column: usize,
        today: NaiveDate,
        notes: &DailyNotes,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let element_hover = colors.element_hover;
        let date = day.date;
        let is_today = date == today;
        let is_active = notes.active_date == Some(date);
        let label_color = if !day.in_month {
            Color::Custom(colors.text_muted.alpha(0.6))
        } else if is_today {
            Color::Accent
        } else if column >= 5 {
            Color::Custom(colors.text_accent.alpha(0.7))
        } else {
            Color::Default
        };
        let has_note = day_has_note(notes, &self.config.daily_note_folder, date, cx);
        let accessibility_label = day_accessibility_label(date);
        let cell = v_flex()
            .id(("note-calendar-day", date.num_days_from_ce() as usize))
            .debug_selector(move || format!("note-calendar-day-{date}"))
            .role(Role::Button)
            .aria_label(accessibility_label.clone())
            .tooltip(Tooltip::text(accessibility_label))
            .relative()
            .justify_center()
            .items_center()
            .w(DAY_HEIGHT)
            .h_full()
            .max_h(DAY_HEIGHT)
            .rounded_full()
            .cursor_pointer()
            .when(is_today, |cell| cell.bg(colors.text_accent.alpha(0.17)))
            .when(is_active && !is_today, |cell| {
                cell.border_1().border_color(colors.text_accent)
            })
            .when(!is_today, |cell| {
                cell.hover(move |style| style.bg(element_hover))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_daily_note(date, window, cx);
            }))
            .child(
                Label::new(date.day().to_string())
                    .color(label_color)
                    .when(is_today, |label| label.weight(FontWeight::SEMIBOLD)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(2.))
                    .size(NOTE_DOT_SIZE)
                    .rounded_full()
                    .when(has_note, |dot| dot.bg(colors.text_accent)),
            );
        let view = cx.weak_entity();
        right_click_menu(("note-calendar-day-menu", date.num_days_from_ce() as usize))
            .maybe_menu(move |window, cx| {
                view.update(cx, |cal, cx| cal.day_context_menu(date, window, cx))
                    .ok()
            })
            .trigger(move |_, _, _| cell)
            .into_any_element()
    }
}

fn month_grid(
    year: i32,
    current_month: u32,
    view: WeakEntity<NoteCalendarView>,
    menu: WeakEntity<ContextMenu>,
) -> AnyElement {
    v_flex()
        .gap_0p5()
        .px_1()
        .py_0p5()
        .children((0..4u32).map(|row| {
            h_flex()
                .gap_0p5()
                .children((0..3u32).map(|column| {
                    let month_number = row * 3 + column + 1;
                    let view = view.clone();
                    let menu = menu.clone();
                    Button::new(
                        ("calendar-month-option", month_number as usize),
                        format!("{month_number}月"),
                    )
                    .size(ButtonSize::Compact)
                    .style(if month_number == current_month {
                        ButtonStyle::Tinted(TintColor::Accent)
                    } else {
                        ButtonStyle::Subtle
                    })
                    .on_click(move |_, _, cx| {
                        view.update(cx, |cal, cx| {
                            cal.month = NaiveDate::from_ymd_opt(year, month_number, 1);
                            cx.notify();
                        })
                        .log_err();
                        menu.update(cx, |_, cx| cx.emit(DismissEvent)).log_err();
                    })
                    .into_any_element()
                }))
                .into_any_element()
        }))
        .into_any_element()
}

fn day_slot() -> gpui::Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .justify_center()
        .items_center()
}

pub(super) fn day_has_note(notes: &DailyNotes, folder: &str, date: NaiveDate, cx: &App) -> bool {
    notes
        .worktree_id
        .zip(notes.index.as_ref())
        .is_some_and(|(worktree_id, index)| {
            daily_note_rel_path(folder, date).is_some_and(|path| {
                index
                    .read(cx)
                    .get_note(&VaultNoteKey { worktree_id, path })
                    .is_some()
            })
        })
}

fn week_number_cell(date: NaiveDate) -> gpui::Div {
    h_flex()
        .flex_none()
        .w(WEEK_NUMBER_WIDTH)
        .h_full()
        .justify_center()
        .child(
            Label::new(date.iso_week().week().to_string())
                .size(LabelSize::Small)
                .color(Color::Muted),
        )
}

fn resize_handle(is_top: bool, cx: &Context<NoteCalendarView>) -> impl IntoElement + use<> {
    let colors = cx.theme().colors();
    let handle = colors.border;
    let hover = colors.element_hover;
    let entity_id = cx.entity_id();
    let finish = |cal: &mut NoteCalendarView,
                  _: &MouseUpEvent,
                  _: &mut Window,
                  cx: &mut Context<NoteCalendarView>| {
        cal.finish_resize(cx.is_dragging::<ResizingDockAccessory>(), cx);
    };
    let row = if is_top {
        h_flex().border_b_1()
    } else {
        h_flex().border_t_1()
    };
    row.id("note-calendar-resize")
        .debug_selector(|| "note-calendar-resize".into())
        .flex_none()
        .w_full()
        .h(HANDLE_HEIGHT)
        .border_color(colors.border_variant)
        .justify_center()
        .cursor_row_resize()
        .hover(move |style| style.bg(hover))
        .child(div().w(px(28.)).h(px(3.)).rounded_full().bg(handle))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|cal, event: &MouseDownEvent, _, _| {
                cal.resize = Some(CalendarResize {
                    start_y: event.position.y,
                    height: None,
                });
            }),
        )
        .on_drag(ResizingDockAccessory { entity_id }, |drag, _, _, cx| {
            cx.new(|_| *drag)
        })
        .on_mouse_up(MouseButton::Left, cx.listener(finish))
        .on_mouse_up_out(MouseButton::Left, cx.listener(finish))
}
