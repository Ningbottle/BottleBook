use super::*;

#[gpui::test]
fn cross_block_copy_keeps_table_source(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.select_all(&SelectAll, window, cx);
        editor.copy(&crate::Copy, window, cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(SOURCE.to_string())
        );
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn implicit_cell_input_materializes_only_after_edit(cx: &mut TestAppContext) {
    let source = "before\n\n| a | b | c |\n| --- | --- | --- |\n| one |\n\nafter\n";
    let (editor, cx) = setup(source, cx);
    let cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 2, window, cx)
            .expect("open implicit cell");
        assert_eq!(editor.text(cx), source);
        active_cell(editor)
    });
    cell.update_in(cx, |cell, window, cx| {
        assert_eq!(cell.text(cx), "");
        cell.insert("第三列", window, cx);
        assert_eq!(cell.text(cx), "第三列");
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, cx| {
        let text = editor.text(cx);
        let tables = parse_tables(&text);
        assert_eq!(tables.len(), 1);
        let values = tables[0].rows[1]
            .cells
            .iter()
            .map(|range| &text[range.clone()])
            .collect::<Vec<_>>();
        assert_eq!(values, vec!["one", "", "第三列"]);
        assert!(text.starts_with("before\n\n"));
        assert!(text.ends_with("\nafter\n"));
        editor.finish_markdown_table_cell(window, cx);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn cell_input_escapes_pipes_and_newlines_in_one_transaction(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    for input in ["a|b\nc", "a\\|b", "a\\\\|b\r\nc"] {
        for method in 0..3 {
            let cell = editor.update_in(cx, |editor, window, cx| {
                let anchor = table_anchor(editor, cx);
                editor
                    .edit_markdown_table_cell(anchor, 1, 0, window, cx)
                    .expect("open cell");
                active_cell(editor)
            });
            cell.update_in(cx, |cell, window, cx| {
                cell.select_all(&SelectAll, window, cx);
                match method {
                    0 => cell.handle_input(input, window, cx),
                    1 => cell.insert(input, window, cx),
                    _ => cell.do_paste(&input.to_string(), None, false, window, cx),
                }
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                let expected = match input {
                    "a|b\nc" => "a\\|b<br>c",
                    "a\\|b" => "a\\|b",
                    _ => "a\\\\\\|b<br>c",
                };
                assert_eq!(editor.text(cx), SOURCE.replace("one", expected));
                assert_eq!(parse_tables(&editor.text(cx))[0].column_count, 2);
                editor.finish_markdown_table_cell(window, cx);
                editor.undo(&Undo, window, cx);
                assert_eq!(editor.text(cx), SOURCE);
                editor.redo(&Redo, window, cx);
                assert_eq!(editor.text(cx), SOURCE.replace("one", expected));
                editor.undo(&Undo, window, cx);
            });
        }
    }
}

#[gpui::test]
fn cell_composition_preserves_marked_range_and_commits_once(cx: &mut TestAppContext) {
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
        cell.replace_and_mark_text_in_range(None, "zhong", Some(5..5), window, cx);
        assert_eq!(cell.text(cx), "zhong");
        assert_eq!(cell.marked_text_range(window, cx), Some(0..5));
    });
    cx.run_until_parked();
    cell.update_in(cx, |cell, window, cx| {
        cell.replace_and_mark_text_in_range(None, "中|", Some(2..2), window, cx);
        assert_eq!(cell.text(cx), "中|");
        assert_eq!(cell.marked_text_range(window, cx), Some(0..2));
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| assert_eq!(active_cell(editor), cell));
    cell.update_in(cx, |cell, window, cx| {
        cell.replace_text_in_range(None, "中文|", window, cx);
        assert_eq!(cell.text(cx), "中文\\|");
        assert_eq!(cell.marked_text_range(window, cx), None);
        assert_eq!(
            cell.selected_text_range(false, window, cx)
                .expect("selection")
                .range,
            4..4
        );
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(editor.text(cx), SOURCE.replace("one", "中文\\|"));
        editor.finish_markdown_table_cell(window, cx);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
        editor.redo(&Redo, window, cx);
        assert_eq!(editor.text(cx), SOURCE.replace("one", "中文\\|"));
    });
}

#[gpui::test]
fn cell_transactions_sync_before_events_are_delivered(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        let cell = active_cell(editor);
        cell.update(cx, |cell, cx| {
            cell.select_all(&SelectAll, window, cx);
            cell.insert("first", window, cx);
            cell.finalize_last_transaction(cx);
            cell.select_all(&SelectAll, window, cx);
            cell.insert("second", window, cx);
        });
        editor.finish_markdown_table_cell(window, cx);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE.replace("one", "first"));
        let start = SOURCE.find("one").expect("source cell");
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
        assert_eq!(
            selection.range(),
            MultiBufferOffset(start)..MultiBufferOffset(start + 5)
        );
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
        assert_eq!(
            selection.range(),
            MultiBufferOffset(start)..MultiBufferOffset(start + 3)
        );
    });
}
