use super::*;

#[gpui::test]
fn unmarking_cell_composition_preserves_table_syntax(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        active_cell(editor)
    });
    cell.update_in(cx, |cell, window, cx| {
        cell.select_all(&SelectAll, window, cx);
        cell.replace_and_mark_text_in_range(None, "中|", Some(2..2), window, cx);
        cell.unmark_text(window, cx);
        assert_eq!(cell.text(cx), "中\\|");
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(editor.text(cx), SOURCE.replace("one", "中\\|"));
        editor.finish_markdown_table_cell(window, cx);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn moving_focus_to_parent_releases_cell(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, _| assert!(window.is_window_active()));
    let weak_cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        active_cell(editor).downgrade()
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, window, cx| {
        window.focus(&editor.focus_handle, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, cx| {
        assert!(matches!(
            editor.markdown_tables.as_ref().expect("state").interaction,
            TableInteraction::Preview
        ));
        assert!(editor.focus_handle.is_focused(window));
        assert_eq!(editor.text(cx), SOURCE);
    });
    assert!(weak_cell.upgrade().is_none());
}

#[gpui::test]
fn selection_crossing_table_end_keeps_source_visible(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor.show_markdown_table_source(anchor, window, cx);
        let start = SOURCE.find("one").expect("cell");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(start)..MultiBufferOffset(SOURCE.len())]);
        });
        assert!(editor.display_text(cx).contains("| one | two |"));
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn finishing_cell_does_not_steal_another_focus(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        let elsewhere = cx.focus_handle();
        window.focus(&elsewhere, cx);
        editor.finish_markdown_table_cell(window, cx);
        assert!(elsewhere.is_focused(window));
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn switching_cells_by_click_keeps_both_edits_undoable(cx: &mut TestAppContext) {
    let source = "before\n\n| A | B |\n| --- | --- |\n| one | two |\n| three | four |\n\nafter\n";
    let (editor, cx) = setup(source, cx);
    let first = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open first cell");
        active_cell(editor)
    });
    first.update_in(cx, |cell, window, cx| {
        cell.replace_text_in_range(None, "X", window, cx);
    });
    cx.run_until_parked();
    let second = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 2, 0, window, cx)
            .expect("open second cell");
        active_cell(editor)
    });
    second.update_in(cx, |cell, window, cx| {
        cell.replace_text_in_range(None, "Y", window, cx);
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, cx| {
        editor.finish_markdown_table_cell(window, cx);
        assert_eq!(
            editor.text(cx),
            source
                .replace("| one |", "| Xone |")
                .replace("| three |", "| Ythree |")
        );
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), source.replace("| one |", "| Xone |"));
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), source);
        editor.redo(&Redo, window, cx);
        assert_eq!(editor.text(cx), source.replace("| one |", "| Xone |"));
        editor.redo(&Redo, window, cx);
        assert_eq!(
            editor.text(cx),
            source
                .replace("| one |", "| Xone |")
                .replace("| three |", "| Ythree |")
        );
    });
}

/// 单元格里回车确认英文时上屏发生在单元格编辑器上，外层表格要立即按新文本刷新。
#[gpui::test]
fn committing_cell_composition_refreshes_parent_tables(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        active_cell(editor)
    });
    cell.update_in(cx, |cell, window, cx| {
        cell.select_all(&SelectAll, window, cx);
        cell.replace_and_mark_text_in_range(None, "eng", None, window, cx);
        // 第二次编辑时组词标记已在，外层表格跳过重建。
        cell.replace_and_mark_text_in_range(None, "english", None, window, cx);
    });
    editor.update(cx, |editor, cx| {
        assert!(editor.is_markdown_composing(cx));
        let state = editor.markdown_tables.as_ref().expect("state");
        let version = editor.buffer().read(cx).as_singleton().expect("buffer").read(cx).version();
        assert_ne!(state.version.as_ref(), Some(&version), "组词期间表格不重建");
    });
    cell.update_in(cx, |cell, window, cx| cell.unmark_text(window, cx));
    editor.update(cx, |editor, cx| {
        assert!(!editor.is_markdown_composing(cx));
        let state = editor.markdown_tables.as_ref().expect("state");
        let version = editor.buffer().read(cx).as_singleton().expect("buffer").read(cx).version();
        assert_eq!(state.version.as_ref(), Some(&version), "上屏后表格立即按新版本刷新");
        assert_eq!(editor.text(cx), SOURCE.replace("one", "english"));
    });
}
