use std::sync::Arc;

use editor::{Editor, SelectionEffects, scroll::Autoscroll};
use gpui::{App, AsyncWindowContext, Entity, WeakEntity, Window};
use language::Point;
use project::Stream as _;
use project::{Project, ProjectPath, Worktree, WorktreeId, markdown_index::VaultNoteKey};
use util::{ResultExt as _, rel_path::RelPath};
use workspace::{Workspace, notifications::DetachAndPromptErr as _};

pub(crate) fn open_note_at_line(
    workspace: &WeakEntity<Workspace>,
    key: VaultNoteKey,
    line: Option<u32>,
    allow_preview: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let path = ProjectPath {
        worktree_id: key.worktree_id,
        path: key.path,
    };
    workspace
        .update(cx, |workspace, cx| {
            let open =
                workspace.open_path_preview(path, None, true, allow_preview, true, window, cx);
            let open = if let Some(row) = line {
                window.spawn(cx, async move |cx| {
                    let item = open.await?;
                    if let Some(editor) = item.downcast::<Editor>() {
                        editor.update_in(cx, |editor, window, cx| {
                            let snapshot = editor.buffer().read(cx).snapshot(cx);
                            let target = Point::new(row.min(snapshot.max_point().row), 0);
                            editor.change_selections(
                                SelectionEffects::scroll(Autoscroll::center()),
                                window,
                                cx,
                                |selections| selections.select_ranges([target..target]),
                            );
                        })?;
                    }
                    anyhow::Ok(item)
                })
            } else {
                open
            };
            open.detach_and_prompt_err("无法打开笔记", window, cx, |_, _, _| None);
        })
        .log_err();
}

/// Creates `rel_path` exclusively (never overwriting), then opens it. On a
/// create failure the path is refreshed and rechecked: if something else
/// created the note concurrently it is opened instead of overwritten.
/// `failure_toast_id` identifies the caller's failure notification.
pub(crate) fn create_note_exclusive(
    workspace: &WeakEntity<Workspace>,
    project: &Entity<Project>,
    worktree_id: WorktreeId,
    rel_path: Arc<RelPath>,
    failure_toast_id: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(worktree) = project.read(cx).worktree_for_id(worktree_id, cx) else {
        notify_failure(
            project,
            failure_toast_id,
            "笔记库已关闭，无法创建笔记".into(),
            cx,
        );
        return;
    };
    let create = worktree.update(cx, |worktree, cx| {
        worktree.create_entry_exclusive(rel_path.clone(), Vec::new(), cx)
    });
    let workspace = workspace.clone();
    let project = project.clone();
    window
        .spawn(cx, async move |cx| {
            let created = create.await;
            if created.is_err() {
                refresh_path(&project, worktree_id, &rel_path, cx).await;
            }
            // Recheck worktree identity before applying: a vault switch removes
            // the old worktree, and its late result must not open or toast.
            let entry = cx
                .update(|_, cx| {
                    project
                        .read(cx)
                        .worktree_for_id(worktree_id, cx)
                        .map(|worktree| worktree.read(cx).entry_for_path(&rel_path).cloned())
                })
                .log_err()
                .flatten();
            let Some(entry) = entry else {
                return;
            };
            match entry {
                Some(entry) if entry.is_file() => {
                    let key = VaultNoteKey {
                        worktree_id,
                        path: rel_path,
                    };
                    // `open_note_at_line` updates the workspace itself, so it must not
                    // run inside a workspace update.
                    cx.update(|window, cx| {
                        open_note_at_line(&workspace, key, None, false, window, cx)
                    })
                    .log_err();
                }
                Some(_) => notify_failure(
                    &project,
                    failure_toast_id,
                    format!("路径已被目录占用：{}", rel_path.as_unix_str()),
                    cx,
                ),
                None => match created {
                    Ok(_) => notify_failure(
                        &project,
                        failure_toast_id,
                        format!("文件已创建，但被排除规则隐藏：{}", rel_path.as_unix_str()),
                        cx,
                    ),
                    Err(error) => notify_failure(
                        &project,
                        failure_toast_id,
                        format!("创建笔记失败：{error}"),
                        cx,
                    ),
                },
            }
        })
        .detach();
}

/// The local worktree a new note should land in: the active editor's worktree
/// when it is local, otherwise the first visible local root.
pub(crate) fn local_note_worktree(workspace: &Workspace, cx: &App) -> Option<Entity<Worktree>> {
    let project = workspace.project();
    let active_local = workspace
        .active_item(cx)
        .and_then(|item| item.project_path(cx))
        .and_then(|path| project.read(cx).worktree_for_id(path.worktree_id, cx))
        .filter(|worktree| worktree.read(cx).is_local());
    active_local.or_else(|| {
        project
            .read(cx)
            .visible_worktrees(cx)
            .find(|worktree| worktree.read(cx).is_local())
    })
}

async fn refresh_path(
    project: &Entity<Project>,
    worktree_id: WorktreeId,
    rel_path: &Arc<RelPath>,
    cx: &mut AsyncWindowContext,
) {
    let refresh = cx
        .update(|_, cx| {
            project
                .read(cx)
                .worktree_for_id(worktree_id, cx)
                .and_then(|worktree| {
                    worktree
                        .read(cx)
                        .as_local()
                        .map(|local| local.refresh_entries_for_paths(vec![rel_path.clone()]))
                })
        })
        .log_err()
        .flatten();
    if let Some(mut refresh) = refresh {
        refresh.recv().await;
    }
}

fn notify_failure<C: gpui::AppContext>(
    project: &Entity<Project>,
    toast_id: &str,
    message: String,
    cx: &mut C,
) {
    project.update(cx, |project, cx| {
        project.notify_toast(toast_id, message, cx);
    });
}
