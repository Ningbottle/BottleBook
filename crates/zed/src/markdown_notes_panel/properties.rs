mod tests {
    use super::super::{EditProperties, MarkdownNotesPanel};
    use editor::Editor;
    use gpui::TestAppContext;
    use project::Project;
    use workspace::Panel as _;

    #[gpui::test]
    async fn sidebar_backlinks_and_note_properties_with_undo(cx: &mut TestAppContext) {
        let app_state = crate::zed::tests::init_test(cx);
        app_state
            .fs
            .as_fake()
            .insert_tree(
                "/vault",
                serde_json::json!({
                    "Target.md": "---\ntags:\n- test\n状态: 草稿\n---\n\n# Target\n",
                    "Source.md": "Link to [[Target]]\n",
                    "Plain.md": "# 随记\n\n原有正文。\n"
                }),
            )
            .await;
        let project =
            Project::test(app_state.fs.clone(), [std::path::Path::new("/vault")], cx).await;
        project.read_with(cx, |project, _| {
            project.languages().add(languages::markdown_lang());
        });
        cx.run_until_parked();

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(cx, |window, _| window.workspace().clone());
        cx.run_until_parked();
        let panel = workspace.read_with(cx, |ws, cx| {
            ws.right_dock()
                .read(cx)
                .panel::<MarkdownNotesPanel>()
                .expect("MarkdownNotesPanel loaded")
        });
        workspace
            .update_in(cx, |ws, window, cx| {
                panel.update(cx, |panel, cx| panel.set_active(true, window, cx));
                ws.open_abs_path(
                    std::path::PathBuf::from("/vault/Target.md"),
                    workspace::OpenOptions::default(),
                    window,
                    cx,
                )
            })
            .await
            .unwrap();
        cx.run_until_parked();

        panel.read_with(cx, |panel, cx| {
            let key = panel.active_note_key.clone().expect("Target.md active");
            assert_eq!(key.path.as_unix_str(), "Target.md");
            let backlinks = panel
                .project
                .read(cx)
                .markdown_index()
                .read(cx)
                .backlinks_for(&key);
            assert_eq!(backlinks.len(), 1);
            assert_eq!(backlinks[0].source_title, "Source");
        });

        cx.dispatch_action(EditProperties);
        cx.run_until_parked();
        cx.simulate_input("已复核");
        cx.dispatch_action(menu::Confirm);
        cx.simulate_input("true");
        cx.dispatch_action(menu::Confirm);

        let editor = workspace.read_with(cx, |ws, cx| {
            ws.active_item(cx)
                .and_then(|item| item.downcast::<Editor>())
                .expect("Target.md editor")
        });
        editor.update_in(cx, |ed, window, cx| {
            let text = ed.text(cx);
            assert_eq!(
                text,
                "---\ntags:\n- test\n状态: 草稿\n已复核: true\n---\n\n# Target\n"
            );
            ed.undo(&editor::actions::Undo, window, cx);
            assert_eq!(
                ed.text(cx),
                "---\ntags:\n- test\n状态: 草稿\n---\n\n# Target\n"
            );
        });

        workspace
            .update_in(cx, |ws, window, cx| {
                ws.open_abs_path(
                    std::path::PathBuf::from("/vault/Plain.md"),
                    workspace::OpenOptions::default(),
                    window,
                    cx,
                )
            })
            .await
            .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(EditProperties);
        assert!(cx.debug_bounds("markdown-property-draft-block").is_some());
        cx.simulate_input("主题");
        cx.dispatch_action(menu::Confirm);
        cx.simulate_input("随手记");
        cx.dispatch_action(menu::Confirm);
        workspace.read_with(cx, |ws, cx| {
            let editor = ws
                .active_item(cx)
                .and_then(|item| item.downcast::<Editor>())
                .unwrap();
            assert_eq!(
                editor.read(cx).text(cx),
                "---\n主题: 随手记\n---\n\n# 随记\n\n原有正文。\n"
            );
        });
    }
}
