use std::{cell::Cell, rc::Rc};

use chrono::NaiveDate;
#[cfg(debug_assertions)]
use gpui::{Modifiers, MouseButton, Pixels, point, size};
use gpui::{TestAppContext, px};
use project::{Project, WorktreeId, worktree_store::WorktreeStoreEvent};
use settings::{SettingsStore, SplicingVec};
#[cfg(debug_assertions)]
use workspace::dock::DockPosition;
use workspace::{DockAccessoryPlacement, Workspace};

use super::*;
use crate::note_calendar::config::{CalendarConfig, CalendarViewMode};

fn calendar_from(workspace: &Entity<Workspace>, cx: &App) -> Entity<NoteCalendarView> {
    workspace
        .read(cx)
        .dock_accessories()
        .iter()
        .find_map(|accessory| accessory.view().downcast::<NoteCalendarView>().ok())
        .expect("calendar accessory")
}

async fn calendar_workspace(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<NoteCalendarView>,
    &mut gpui::VisualTestContext,
) {
    let app = crate::zed::tests::init_test(cx);
    cx.update(|cx| cx.set_global(db::AppDatabase::test_new()));
    app.fs
        .as_fake()
        .insert_tree("/vault", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    let project =
        project::Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();

    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));
    (workspace, cal, cx)
}

#[cfg(debug_assertions)]
fn drag_calendar(cx: &mut gpui::VisualTestContext, target: gpui::Point<Pixels>) {
    let start = cx
        .debug_bounds("calendar-month-drag")
        .expect("calendar header")
        .center();
    let modifiers = gpui::Modifiers::default();
    cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(
        gpui::point(start.x, start.y - px(12.)),
        MouseButton::Left,
        modifiers,
    );
    cx.simulate_mouse_move(target, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(target, MouseButton::Left, modifiers);
    cx.run_until_parked();
}

#[gpui::test]
async fn dock_placement_and_resize_do_not_reenter_workspace(cx: &mut gpui::TestAppContext) {
    let (workspace, cal, cx) = calendar_workspace(cx).await;

    workspace.update_in(cx, |workspace, window, cx| {
        let acc = CalendarDockAccessory::new(cal.clone());
        workspace
            .left_dock()
            .update(cx, |dock, cx| dock.set_open(false, window, cx));
        acc.set_placement(DockAccessoryPlacement::LeftTop, window, cx);
    });
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, cx| workspace.left_dock().read(cx).is_open()));

    #[cfg(debug_assertions)]
    {
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        let modifiers = Modifiers::default();
        for (placement, delta) in [
            (CalendarPlacement::LeftTop, px(48.)),
            (CalendarPlacement::RightBottom, px(-36.)),
        ] {
            cal.update_in(cx, |cal, window, cx| {
                cal.set_placement(placement, window, cx)
            });
            cx.run_until_parked();
            let start = cx
                .debug_bounds("note-calendar-resize")
                .expect("calendar divider")
                .center();
            let end = point(start.x, start.y + delta);
            let original_height = cal.read_with(cx, |cal, _| cal.config.height);
            cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
            cx.simulate_mouse_move(
                point(start.x, start.y + delta / 2.),
                MouseButton::Left,
                modifiers,
            );
            cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
            cx.simulate_mouse_up(point(px(500.), end.y), MouseButton::Left, modifiers);
            cx.run_until_parked();
            assert_eq!(
                cal.read_with(cx, |cal, _| cal.config.height),
                original_height + delta.abs()
            );
            assert_eq!(
                cx.debug_bounds("note-calendar-resize")
                    .expect("moved divider")
                    .center()
                    .y,
                end.y
            );
        }

        drag_calendar(cx, point(px(8.), px(500.)));
        assert_eq!(
            cal.read_with(cx, |cal, _| cal.config.placement),
            CalendarPlacement::LeftBottom
        );

        let edge = cx.debug_bounds("Left dock resize").expect("sidebar edge");
        let divider = cx
            .debug_bounds("note-calendar-resize")
            .expect("calendar divider");
        let start = point(edge.center().x, divider.bottom() + px(40.));
        assert!(edge.contains(&start));
        cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            point(start.x + px(20.), start.y),
            MouseButton::Left,
            modifiers,
        );
        let end = point(start.x + px(40.), start.y);
        cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
        let resized_edge = cx
            .debug_bounds("Left dock resize")
            .expect("resized sidebar edge");
        assert!(
            (resized_edge.center().x - end.x).abs() <= px(1.),
            "{edge:?} -> {resized_edge:?}, target {end:?}"
        );
    }

    let last_visible = cal.read_with(cx, |cal, _| cal.config.placement);
    cal.update_in(cx, |cal, window, cx| cal.toggle_visible(window, cx));
    cx.run_until_parked();
    let (db, scope) = cal.read_with(cx, |cal, cx| {
        (
            KeyValueStore::global(cx),
            cal.scope.clone().expect("vault scope"),
        )
    });
    let stored = CalendarConfig::read(&db, &scope).expect("read hidden calendar layout");
    assert_eq!(stored.placement, CalendarPlacement::Hidden);
    assert_eq!(stored.last_visible_placement, last_visible);
    cal.update_in(cx, |cal, window, cx| {
        cal.config = stored;
        cal.toggle_visible(window, cx);
        assert_eq!(cal.config.placement, last_visible);
    });
    cx.run_until_parked();

    // When calendar's dock is collapsed while placement != Hidden, toggle_visible must
    // expand the last dock instead of flipping placement to Hidden.
    let target_pos = last_visible.dock_position().expect("visible dock position");
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .dock_at_position(target_pos)
            .update(cx, |dock, cx| dock.set_open(false, window, cx));
    });
    cal.update_in(cx, |cal, window, cx| {
        cal.toggle_visible(window, cx);
        assert_eq!(cal.config.placement, last_visible);
    });
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, cx| workspace.is_dock_open(target_pos, cx)));

    // Dragging calendar while the opposite sidebar is collapsed exposes drop targets and
    // expands that collapsed sidebar on drop.
    #[cfg(debug_assertions)]
    {
        workspace.update_in(cx, |workspace, window, cx| {
            workspace
                .right_dock()
                .update(cx, |dock, cx| dock.set_open(false, window, cx));
        });
        cx.run_until_parked();
        drag_calendar(cx, gpui::point(px(992.), px(200.)));
        assert_eq!(
            cal.read_with(cx, |cal, _| cal.config.placement),
            CalendarPlacement::RightTop
        );
        assert!(workspace.read_with(cx, |workspace, cx| {
            workspace.is_dock_open(DockPosition::Right, cx)
        }));
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn calendar_yields_to_the_agent_in_the_same_dock(cx: &mut TestAppContext) {
    use workspace::dock::test::TestPanel;

    let (workspace, cal, cx) = calendar_workspace(cx).await;
    cx.simulate_resize(size(px(1000.), px(720.)));

    for (position, placement, opposite_placement) in [
        (
            DockPosition::Right,
            CalendarPlacement::RightBottom,
            CalendarPlacement::LeftTop,
        ),
        (
            DockPosition::Left,
            CalendarPlacement::LeftTop,
            CalendarPlacement::RightBottom,
        ),
    ] {
        cal.update_in(cx, |cal, window, cx| {
            cal.set_placement(placement, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("calendar-month-drag").is_some());

        let agent = workspace.update_in(cx, |workspace, window, cx| {
            let agent = cx.new(|cx| {
                let mut panel = TestPanel::new(position, 100, cx);
                panel.is_agent_panel = true;
                panel
            });
            workspace.add_panel(agent.clone(), window, cx);
            workspace.focus_panel::<TestPanel>(window, cx);
            agent
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("calendar-month-drag").is_none());
        assert_eq!(cal.read_with(cx, |cal, _| cal.config.placement), placement);

        cal.update_in(cx, |cal, window, cx| {
            cal.set_placement(opposite_placement, window, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("calendar-month-drag").is_some());

        cal.update_in(cx, |cal, window, cx| {
            cal.set_placement(placement, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("calendar-month-drag").is_none());

        workspace.update_in(cx, |workspace, window, cx| match position {
            DockPosition::Left => {
                assert!(
                    workspace
                        .focus_panel::<project_panel::ProjectPanel>(window, cx)
                        .is_some()
                );
            }
            DockPosition::Right => assert!(
                workspace
                    .focus_panel::<crate::markdown_notes_panel::MarkdownNotesPanel>(window, cx)
                    .is_some()
            ),
            DockPosition::Bottom => unreachable!(),
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("calendar-month-drag").is_some());
        assert_eq!(cal.read_with(cx, |cal, _| cal.config.placement), placement);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.remove_panel(&agent, window, cx);
        });
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn calendar_can_move_between_edges_while_sidebar_is_zoomed(cx: &mut gpui::TestAppContext) {
    use workspace::dock::{PanelEvent, test::TestPanel};

    let (workspace, cal, cx) = calendar_workspace(cx).await;
    cx.simulate_resize(size(px(1000.), px(720.)));

    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace.focus_panel::<TestPanel>(window, cx);
        panel
    });
    cx.run_until_parked();

    // Drop inside the right dock's body, well away from its top and bottom.
    drag_calendar(cx, point(px(800.), px(160.)));
    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.placement),
        CalendarPlacement::RightTop
    );

    panel.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
    cx.run_until_parked();
    drag_calendar(cx, point(px(8.), px(530.)));
    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.placement),
        CalendarPlacement::LeftBottom
    );
    assert!(workspace.read_with(cx, |workspace, _| workspace.zoomed_item().is_some()));

    // Releasing over the editor or agent content in the middle cancels the move.
    drag_calendar(cx, point(px(500.), px(190.)));
    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.placement),
        CalendarPlacement::LeftBottom
    );
    drag_calendar(cx, point(px(992.), px(190.)));
    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.placement),
        CalendarPlacement::RightTop
    );
    assert!(workspace.read_with(cx, |workspace, _| workspace.zoomed_item().is_some()));
}

async fn switch_to_vault(
    project: &Entity<Project>,
    remove: Option<WorktreeId>,
    add: &std::path::Path,
    cx: &mut gpui::VisualTestContext,
) {
    if let Some(id) = remove {
        project.update(cx, |project, cx| project.remove_worktree(id, cx));
    }
    let task = project.update(cx, |project, cx| {
        project.find_or_create_worktree(add, true, cx)
    });
    task.await.expect("add vault worktree");
    cx.run_until_parked();
}

fn visible_root<C: gpui::AppContext>(project: &Entity<Project>, cx: &C) -> WorktreeId {
    project.read_with(cx, |project, cx| {
        project
            .visible_worktrees(cx)
            .next()
            .expect("visible worktree")
            .read(cx)
            .id()
    })
}

#[gpui::test]
async fn immediate_edit_after_vault_switch_preserves_new_vault_config(
    cx: &mut gpui::TestAppContext,
) {
    let app = crate::zed::tests::init_test(cx);
    // Without a per-App database, KeyValueStore::global falls back to one shared
    // in-memory DB; the identical /vault-a, /vault-b scopes would then collide
    // with the other vault-switch test running in parallel.
    cx.update(|cx| cx.set_global(db::AppDatabase::test_new()));
    app.fs
        .as_fake()
        .insert_tree("/vault-a", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    app.fs
        .as_fake()
        .insert_tree("/vault-b", serde_json::json!({ "b.md": "# B\n" }))
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault-a")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));

    // Vault A saves a distinctive placement and height.
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::LeftTop, window, cx);
    });
    cal.update(cx, |cal, cx| {
        cal.config.height = px(300.);
        cal.save_config(config::ConfigEdit::Height(px(300.)), cx);
    });
    cx.run_until_parked();
    let root_a = visible_root(&project, cx);

    // Vault B saves a different placement and height.
    switch_to_vault(&project, Some(root_a), std::path::Path::new("/vault-b"), cx).await;
    cal.update(cx, |cal, cx| {
        cal.config.placement = CalendarPlacement::RightTop;
        cal.config.height = px(260.);
        cal.save_config(config::ConfigEdit::Height(px(260.)), cx);
    });
    cx.run_until_parked();
    let root_b = visible_root(&project, cx);
    let scope_b = cal.read_with(cx, |cal, _| cal.scope.clone().expect("scope B"));

    // Back to A, whose stored values must reload.
    switch_to_vault(&project, Some(root_b), std::path::Path::new("/vault-a"), cx).await;
    assert_eq!(
        cal.read_with(cx, |cal, _| (cal.config.placement, cal.config.height)),
        (CalendarPlacement::LeftTop, px(300.))
    );

    // Resize the instant B is added, before its config read has applied. The
    // subscription is registered after the calendar's, so reload runs first.
    let store = project.read_with(cx, |project, _| project.worktree_store());
    let cal_for_event = cal.clone();
    let _resize_on_add = cx.update(|_, cx| {
        cx.subscribe(&store, move |_, event: &WorktreeStoreEvent, cx| {
            if matches!(event, WorktreeStoreEvent::WorktreeAdded(_)) {
                cal_for_event.update(cx, |cal, cx| {
                    cal.resize = Some(CalendarResize {
                        start_y: px(0.),
                        height: Some(px(380.)),
                    });
                    cal.finish_resize(true, cx);
                });
            }
        })
    });
    // Re-adding /vault-a above assigned it a new WorktreeId, so the original
    // root_a is stale; re-capture it or the removal no-ops and the project stays
    // multi-root, changing the vault scope identity.
    let root_a = visible_root(&project, cx);
    switch_to_vault(&project, Some(root_a), std::path::Path::new("/vault-b"), cx).await;

    // B's saved placement survives the immediate edit; A's values never leak in.
    assert_eq!(
        cal.read_with(cx, |cal, _| (cal.config.placement, cal.config.height)),
        (CalendarPlacement::RightTop, px(380.))
    );
    let db = cal.read_with(cx, |_, cx| KeyValueStore::global(cx));
    let stored = CalendarConfig::read(&db, &scope_b).expect("read B config");
    assert_eq!(stored.placement, CalendarPlacement::RightTop);
    assert_eq!(stored.height, px(380.));
    assert_ne!(stored.height, px(300.));
}

#[gpui::test]
async fn rapid_vault_switches_reject_stale_reads(cx: &mut gpui::TestAppContext) {
    let app = crate::zed::tests::init_test(cx);
    cx.update(|cx| cx.set_global(db::AppDatabase::test_new()));
    app.fs
        .as_fake()
        .insert_tree("/vault-a", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    app.fs
        .as_fake()
        .insert_tree("/vault-b", serde_json::json!({ "b.md": "# B\n" }))
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault-a")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));

    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::LeftTop, window, cx);
    });
    cx.run_until_parked();
    let scope_a = cal.read_with(cx, |cal, _| cal.scope.clone().expect("scope A"));
    let root_a = visible_root(&project, cx);

    switch_to_vault(&project, Some(root_a), std::path::Path::new("/vault-b"), cx).await;
    cal.update(cx, |cal, cx| {
        cal.config.placement = CalendarPlacement::RightBottom;
        cal.save_config(
            config::ConfigEdit::Placement(CalendarPlacement::RightBottom),
            cx,
        );
    });
    cx.run_until_parked();
    let root_b = visible_root(&project, cx);
    let scope_b = cal.read_with(cx, |cal, _| cal.scope.clone().expect("scope B"));

    // A -> B -> A without letting reads settle in between; the stale B read must
    // be rejected by the scope recheck and A's stored config must win.
    project.update(cx, |project, cx| project.remove_worktree(root_b, cx));
    let task = project.update(cx, |project, cx| {
        project.find_or_create_worktree(std::path::Path::new("/vault-a"), true, cx)
    });
    task.await.expect("re-add A");
    cx.run_until_parked();

    assert_eq!(cal.read_with(cx, |cal, _| cal.scope.clone()), Some(scope_a));
    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.placement),
        CalendarPlacement::LeftTop
    );
    let db = cal.read_with(cx, |_, cx| KeyValueStore::global(cx));
    let stored_b = CalendarConfig::read(&db, &scope_b).expect("read B config");
    assert_eq!(stored_b.placement, CalendarPlacement::RightBottom);
}

#[gpui::test]
async fn midnight_timer_redraws_and_rearms(cx: &mut gpui::TestAppContext) {
    let (_workspace, cal, cx) = calendar_workspace(cx).await;
    let redraws = Rc::new(Cell::new(0u32));
    let _subscription = cx.update({
        let redraws = redraws.clone();
        move |_, cx| {
            cx.observe(&cal, move |_, _| {
                redraws.set(redraws.get() + 1);
            })
        }
    });
    cx.run_until_parked();
    redraws.set(0);

    // Without advancing the clock the one-shot timer stays pending: no redraw.
    cx.run_until_parked();
    assert_eq!(redraws.get(), 0);

    let delay = dates::next_midnight_delay(chrono::Local::now());
    cx.executor()
        .advance_clock(delay + std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(
        redraws.get() >= 1,
        "midnight timer must redraw the calendar"
    );

    // The timer re-arms for the following midnight.
    redraws.set(0);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(86_400));
    cx.run_until_parked();
    assert!(redraws.get() >= 1, "timer must re-arm after firing");
}

#[gpui::test]
async fn clicking_existing_daily_note_opens_it_without_changes(cx: &mut gpui::TestAppContext) {
    let app = crate::zed::tests::init_test(cx);
    app.fs
        .as_fake()
        .insert_tree(
            "/vault",
            serde_json::json!({ "2026-11-27.md": "# 既有日记\n" }),
        )
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));

    let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();

    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_eq!(active_path.as_deref(), Some("2026-11-27.md"));
    let content = app
        .fs
        .load(std::path::Path::new("/vault/2026-11-27.md"))
        .await
        .expect("load note");
    assert_eq!(content, "# 既有日记\n");
}

#[gpui::test]
async fn clicking_missing_date_creates_exactly_one_note_and_does_not_overwrite(
    cx: &mut gpui::TestAppContext,
) {
    let app = crate::zed::tests::init_test(cx);
    app.fs
        .as_fake()
        .insert_tree("/vault", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));

    let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();

    let note_path = std::path::Path::new("/vault/2026-11-27.md");
    assert!(
        app.fs.is_file(note_path).await,
        "missing daily note created"
    );
    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_eq!(active_path.as_deref(), Some("2026-11-27.md"));

    // Write content, then click the same day again: it opens, never overwrites.
    app.fs
        .save(note_path, &"# 用户内容\n".into(), Default::default())
        .await
        .expect("save content");
    cx.run_until_parked();
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();
    let content = app.fs.load(note_path).await.expect("load note");
    assert_eq!(content, "# 用户内容\n");
}

#[gpui::test]
async fn concurrent_create_failure_rechecks_and_opens(cx: &mut gpui::TestAppContext) {
    let app = crate::zed::tests::init_test(cx);
    app.fs
        .as_fake()
        .insert_tree("/vault", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));

    // Create the note behind the worktree's back so the click sees no entry and
    // the exclusive create fails; the recheck must open it, not overwrite.
    let note_path = std::path::Path::new("/vault/2026-11-27.md");
    app.fs
        .create_file(
            note_path,
            fs::CreateOptions {
                overwrite: false,
                ignore_if_exists: false,
            },
        )
        .await
        .expect("external create");
    app.fs
        .save(note_path, &"# 并发创建\n".into(), Default::default())
        .await
        .expect("external content");

    let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();

    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_eq!(active_path.as_deref(), Some("2026-11-27.md"));
    let content = app.fs.load(note_path).await.expect("load note");
    assert_eq!(content, "# 并发创建\n");
}

#[gpui::test]
async fn multi_root_daily_note_follows_active_editor_then_first_local_root(
    cx: &mut gpui::TestAppContext,
) {
    let app = crate::zed::tests::init_test(cx);
    app.fs
        .as_fake()
        .insert_tree("/vault-a", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    app.fs
        .as_fake()
        .insert_tree("/vault-b", serde_json::json!({ "b.md": "# B\n" }))
        .await;
    let project = Project::test(
        app.fs.clone(),
        [
            std::path::Path::new("/vault-a"),
            std::path::Path::new("/vault-b"),
        ],
        cx,
    )
    .await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));
    let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");

    // No active editor: the first visible local root (A) receives the note.
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();
    assert!(
        app.fs
            .is_file(std::path::Path::new("/vault-a/2026-11-27.md"))
            .await
    );
    assert!(
        !app.fs
            .is_file(std::path::Path::new("/vault-b/2026-11-27.md"))
            .await
    );

    // Open an editor in B: the active editor's worktree now wins.
    let root_b = project.read_with(cx, |project, cx| {
        project
            .visible_worktrees(cx)
            .nth(1)
            .expect("second root")
            .read(cx)
            .id()
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .open_path(
                project::ProjectPath {
                    worktree_id: root_b,
                    path: util::rel_path::rel_path("b.md").into_arc(),
                },
                None,
                true,
                window,
                cx,
            )
            .detach_and_log_err(cx);
    });
    cx.run_until_parked();
    let other_date = NaiveDate::from_ymd_opt(2026, 11, 28).expect("date");
    cal.update_in(cx, |cal, window, cx| {
        cal.open_daily_note(other_date, window, cx)
    });
    cx.run_until_parked();
    assert!(
        app.fs
            .is_file(std::path::Path::new("/vault-b/2026-11-28.md"))
            .await
    );
    assert!(
        !app.fs
            .is_file(std::path::Path::new("/vault-a/2026-11-28.md"))
            .await
    );
}

#[gpui::test]
async fn same_name_directory_is_not_overwritten(cx: &mut gpui::TestAppContext) {
    let app = crate::zed::tests::init_test(cx);
    app.fs
        .as_fake()
        .insert_tree(
            "/vault",
            serde_json::json!({ "2026-11-27.md": { "nested.md": "# N\n" } }),
        )
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));

    let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();

    assert!(
        app.fs
            .is_dir(std::path::Path::new("/vault/2026-11-27.md"))
            .await,
        "directory must remain untouched"
    );
    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_ne!(active_path.as_deref(), Some("2026-11-27.md"));
}

#[gpui::test]
async fn excluded_daily_folder_creates_but_does_not_open(cx: &mut gpui::TestAppContext) {
    let app = crate::zed::tests::init_test(cx);
    cx.update(|cx| {
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store.update_user_settings(cx, |settings| {
                settings.project.worktree.file_scan_exclusions =
                    Some(SplicingVec::from(vec!["排除日记".to_string()]));
            });
        });
    });
    app.fs
        .as_fake()
        .insert_tree("/vault", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));
    cal.update(cx, |cal, _| {
        cal.config.daily_note_folder = "排除日记".to_owned();
    });

    let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();

    // Excluded paths are created on disk but never indexed or opened.
    assert!(
        app.fs
            .is_file(std::path::Path::new("/vault/排除日记/2026-11-27.md"))
            .await
    );
    let entry_exists = project.read_with(cx, |project, cx| {
        let worktree = project.visible_worktrees(cx).next().expect("worktree");
        worktree
            .read(cx)
            .entry_for_path(util::rel_path::rel_path("排除日记/2026-11-27.md"))
            .is_some()
    });
    assert!(!entry_exists, "excluded note must not be indexed");
    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_ne!(active_path.as_deref(), Some("排除日记/2026-11-27.md"));
}

#[gpui::test]
async fn existence_indicator_follows_index_and_active_day_highlights(
    cx: &mut gpui::TestAppContext,
) {
    let app = crate::zed::tests::init_test(cx);
    app.fs
        .as_fake()
        .insert_tree("/vault", serde_json::json!({ "a.md": "# A\n" }))
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));
    let date = NaiveDate::from_ymd_opt(2026, 11, 27).expect("date");

    assert!(!cal.read_with(cx, |cal, cx| cal.daily_note_exists(date, cx)));
    cal.update_in(cx, |cal, window, cx| cal.open_daily_note(date, window, cx));
    cx.run_until_parked();
    assert!(
        cal.read_with(cx, |cal, cx| cal.daily_note_exists(date, cx)),
        "existence dot appears once the note is indexed"
    );
    assert_eq!(
        cal.read_with(cx, |cal, cx| cal.daily_notes(cx).active_date),
        Some(date),
        "active editor named YYYY-MM-DD highlights that day"
    );

    // Opening a non-date note clears the active-day highlight.
    workspace.update_in(cx, |workspace, window, cx| {
        let worktree_id = visible_root(&project, cx);
        workspace
            .open_path(
                project::ProjectPath {
                    worktree_id,
                    path: util::rel_path::rel_path("a.md").into_arc(),
                },
                None,
                true,
                window,
                cx,
            )
            .detach_and_log_err(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        cal.read_with(cx, |cal, cx| cal.daily_notes(cx).active_date),
        None
    );
}

#[gpui::test]
async fn week_numbers_toggle_persists_per_vault(cx: &mut gpui::TestAppContext) {
    let (_workspace, cal, cx) = calendar_workspace(cx).await;
    assert!(!cal.read_with(cx, |cal, _| cal.config.show_week_numbers));
    cal.update(cx, |cal, cx| cal.toggle_week_numbers(cx));
    cx.run_until_parked();
    assert!(cal.read_with(cx, |cal, _| cal.config.show_week_numbers));
    let (db, scope) = cal.read_with(cx, |cal, cx| {
        (
            KeyValueStore::global(cx),
            cal.scope.clone().expect("vault scope"),
        )
    });
    let stored = CalendarConfig::read(&db, &scope).expect("read config");
    assert!(stored.show_week_numbers);
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn clicking_a_day_cell_opens_its_daily_note(cx: &mut gpui::TestAppContext) {
    let app = crate::zed::tests::init_test(cx);
    app.fs
        .as_fake()
        .insert_tree("/vault", serde_json::json!({ "2028-02-29.md": "# 闰日\n" }))
        .await;
    let project = Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();
    let cal = cx.update(|_, cx| calendar_from(&workspace, cx));
    // The right dock starts collapsed in test_new; accessories only render in an
    // open dock, so expand it before querying day-cell bounds.
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::RightBottom, window, cx);
    });
    cal.update(cx, |cal, cx| {
        cal.set_view_mode(CalendarViewMode::Month, cx);
        cal.month = NaiveDate::from_ymd_opt(2028, 2, 1);
        cx.notify();
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    let bounds = cx
        .debug_bounds("note-calendar-day-2028-02-29")
        .expect("leap day cell");
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();

    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_eq!(active_path.as_deref(), Some("2028-02-29.md"));
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn day_columns_are_equal_width(cx: &mut gpui::TestAppContext) {
    let (_workspace, cal, cx) = calendar_workspace(cx).await;
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::RightBottom, window, cx);
        cal.set_view_mode(CalendarViewMode::Month, cx);
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    let today = chrono::Local::now().date_naive();
    let month = super::dates::first_of_month(today);
    let week = super::dates::month_weeks(month)
        .nth(1)
        .expect("second week of month");
    let bounds = week
        .iter()
        .map(|day| {
            cx.debug_bounds(format!("note-calendar-day-{}", day.date).leak())
                .expect("day cell bounds")
        })
        .collect::<Vec<_>>();
    assert!(bounds[0].size.width >= px(24.), "day cell collapsed");
    let step = bounds[1].center().x - bounds[0].center().x;
    for pair in bounds.windows(2) {
        assert!((pair[0].size.width - pair[1].size.width).abs() <= px(0.5));
        assert!((pair[0].center().y - pair[1].center().y).abs() <= px(0.5));
        assert!((pair[1].center().x - pair[0].center().x - step).abs() <= px(0.5));
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn initial_month_is_current_month(cx: &mut gpui::TestAppContext) {
    use chrono::{Datelike as _, Months};

    let (_workspace, cal, cx) = calendar_workspace(cx).await;
    assert!(cal.read_with(cx, |cal, _| cal.month).is_none());
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::RightBottom, window, cx);
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    let today = chrono::Local::now().date_naive();
    assert!(
        cx.debug_bounds(format!("note-calendar-day-{today}").leak())
            .is_some(),
        "today cell must be visible in default card view"
    );

    cal.update(cx, |cal, cx| cal.set_view_mode(CalendarViewMode::Month, cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds(format!("note-calendar-day-{today}").leak())
            .is_some(),
        "today cell must be visible without navigation in month view"
    );
    let next = today
        .checked_add_months(Months::new(1))
        .expect("next month");
    let next_month_15 = NaiveDate::from_ymd_opt(next.year(), next.month(), 15).expect("valid date");
    assert!(
        cx.debug_bounds(format!("note-calendar-day-{next_month_15}").leak())
            .is_none(),
        "initial month must not be the next month"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn card_view_is_default_and_shows_today_tomorrow_day_after_and_month_days(
    cx: &mut gpui::TestAppContext,
) {
    let (_workspace, cal, cx) = calendar_workspace(cx).await;
    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.view_mode),
        CalendarViewMode::Card
    );
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::RightBottom, window, cx);
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    let today = chrono::Local::now().date_naive();
    for selector in [
        "note-calendar-card".to_owned(),
        format!("note-calendar-day-{today}"),
        "note-calendar-tomorrow".to_owned(),
        "note-calendar-day-after-tomorrow".to_owned(),
        "note-calendar-month-days".to_owned(),
        "calendar-month-drag".to_owned(),
    ] {
        let bounds = cx
            .debug_bounds(selector.clone().leak())
            .unwrap_or_else(|| panic!("missing card view element {selector}"));
        assert!(
            bounds.size.width > px(0.) && bounds.size.height > px(0.),
            "non-empty bounds for {selector}: {bounds:?}"
        );
    }

    let card = cx.debug_bounds("note-calendar-card").expect("card bounds");
    let tomorrow = cx
        .debug_bounds("note-calendar-tomorrow")
        .expect("tomorrow bounds");
    let day_after = cx
        .debug_bounds("note-calendar-day-after-tomorrow")
        .expect("day after bounds");
    assert!(
        (tomorrow.size.width - day_after.size.width).abs() <= px(1.),
        "upcoming columns must be equal width: {tomorrow:?} vs {day_after:?}"
    );
    assert!(
        ((tomorrow.center().x + day_after.center().x) / 2. - card.center().x).abs() <= px(2.),
        "upcoming strip must center across card width: {tomorrow:?} {day_after:?} in {card:?}"
    );
    assert!(
        card.bottom() - tomorrow.bottom() <= px(20.),
        "upcoming strip must anchor near card bottom: {tomorrow:?} in {card:?}"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn clicking_tomorrow_and_day_after_cards_opens_their_daily_notes(
    cx: &mut gpui::TestAppContext,
) {
    let (workspace, cal, cx) = calendar_workspace(cx).await;
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::RightBottom, window, cx);
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    let today = chrono::Local::now().date_naive();
    let tomorrow = today.succ_opt().expect("tomorrow");
    let day_after = tomorrow.succ_opt().expect("day after tomorrow");

    for (selector, expected_date) in [
        ("note-calendar-tomorrow", tomorrow),
        ("note-calendar-day-after-tomorrow", day_after),
    ] {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
        let active_path = workspace.read_with(cx, |workspace, cx| {
            workspace
                .active_item(cx)
                .and_then(|item| item.project_path(cx))
                .map(|path| path.path.as_unix_str().to_owned())
        });
        assert_eq!(
            active_path.as_deref(),
            Some(format!("{expected_date}.md").as_str())
        );
    }
}

#[gpui::test]
async fn view_mode_toggle_persists_per_vault(cx: &mut gpui::TestAppContext) {
    let (_workspace, cal, cx) = calendar_workspace(cx).await;
    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.view_mode),
        CalendarViewMode::Card
    );

    cal.update(cx, |cal, cx| cal.set_view_mode(CalendarViewMode::Month, cx));
    cx.run_until_parked();
    let (db, scope) = cal.read_with(cx, |cal, cx| {
        (
            KeyValueStore::global(cx),
            cal.scope.clone().expect("vault scope"),
        )
    });
    let stored = CalendarConfig::read(&db, &scope).expect("read month mode");
    assert_eq!(stored.view_mode, CalendarViewMode::Month);

    cal.update(cx, |cal, cx| cal.set_view_mode(CalendarViewMode::Card, cx));
    cx.run_until_parked();
    let stored = CalendarConfig::read(&db, &scope).expect("read card mode");
    assert_eq!(stored.view_mode, CalendarViewMode::Card);
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn clicking_today_cell_without_navigation_opens_today_note(cx: &mut gpui::TestAppContext) {
    let (workspace, cal, cx) = calendar_workspace(cx).await;
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::RightBottom, window, cx);
    });
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    let today = chrono::Local::now().date_naive();
    let bounds = cx
        .debug_bounds(format!("note-calendar-day-{today}").leak())
        .expect("today cell");
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();

    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_eq!(active_path.as_deref(), Some(format!("{today}.md").as_str()));
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn dragging_card_body_moves_calendar_without_opening_daily_note(
    cx: &mut gpui::TestAppContext,
) {
    let (workspace, cal, cx) = calendar_workspace(cx).await;
    cal.update_in(cx, |cal, window, cx| {
        cal.set_placement(CalendarPlacement::RightBottom, window, cx);
    });
    cx.simulate_resize(size(px(1000.), px(880.)));
    cx.run_until_parked();

    let today = chrono::Local::now().date_naive();
    let today_selector = format!("note-calendar-day-{today}");
    let start = cx
        .debug_bounds(today_selector.clone().leak())
        .expect("today hero zone")
        .center();
    let modifiers = Modifiers::default();

    // Dragging from the today hero zone moves the calendar and does not open today's note.
    cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(
        point(start.x, start.y - px(20.)),
        MouseButton::Left,
        modifiers,
    );
    let drop_target = point(px(8.), px(620.));
    cx.simulate_mouse_move(drop_target, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(drop_target, MouseButton::Left, modifiers);
    cx.run_until_parked();

    assert_eq!(
        cal.read_with(cx, |cal, _| cal.config.placement),
        CalendarPlacement::LeftBottom
    );
    assert!(workspace.read_with(cx, |workspace, cx| workspace.active_item(cx).is_none()));

    // Cancelling a drag back over the hero zone still must not trigger a note click.
    let new_center = cx
        .debug_bounds(today_selector.leak())
        .expect("moved today hero zone")
        .center();
    cx.simulate_mouse_down(new_center, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(
        point(new_center.x, new_center.y - px(20.)),
        MouseButton::Left,
        modifiers,
    );
    cx.simulate_mouse_move(new_center, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(new_center, MouseButton::Left, modifiers);
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, cx| workspace.active_item(cx).is_none()));

    // A normal click without dragging still opens/creates today's daily note.
    cx.simulate_click(new_center, modifiers);
    cx.run_until_parked();
    let active_path = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .map(|path| path.path.as_unix_str().to_owned())
    });
    assert_eq!(active_path.as_deref(), Some(format!("{today}.md").as_str()));
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn calendar_supports_top_bottom_and_standalone_sidebars(cx: &mut TestAppContext) {
    use workspace::{StandaloneAccessorySide, dock::test::TestPanel};

    let (workspace, cal, cx) = calendar_workspace(cx).await;
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    for (placement, expected_selector) in [
        (CalendarPlacement::Top, "top-accessory-bar"),
        (CalendarPlacement::Bottom, "bottom-accessory-bar"),
        (
            CalendarPlacement::StandaloneLeft,
            "standalone-left-sidebar",
        ),
        (
            CalendarPlacement::StandaloneRight,
            "standalone-right-sidebar",
        ),
    ] {
        cal.update_in(cx, |cal, window, cx| {
            cal.set_placement(placement, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(cal.read_with(cx, |cal, _| cal.config.placement), placement);
        assert!(
            cx.debug_bounds(expected_selector).is_some(),
            "missing {expected_selector} for {placement:?}"
        );
        assert!(cx.debug_bounds("note-calendar-card").is_some());
    }

    // Switching right dock to an agent panel must keep a standalone right calendar visible.
    workspace.update_in(cx, |workspace, window, cx| {
        let agent = cx.new(|cx| {
            let mut panel = TestPanel::new(DockPosition::Right, 100, cx);
            panel.is_agent_panel = true;
            panel
        });
        workspace.add_panel(agent, window, cx);
        workspace.focus_panel::<TestPanel>(window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("standalone-right-sidebar").is_some());
    assert!(cx.debug_bounds("note-calendar-card").is_some());

    // Collapsing and reopening the standalone sidebar preserves placement.
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.toggle_standalone_sidebar(StandaloneAccessorySide::Right, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("standalone-right-sidebar").is_none());
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.toggle_standalone_sidebar(StandaloneAccessorySide::Right, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("standalone-right-sidebar").is_some());
}
