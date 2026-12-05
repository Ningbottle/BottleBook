use std::sync::Arc;

use gpui::{
    AppContext as _, Entity, IntoElement as _, TestAppContext, VisualTestContext, px, size,
};
use language::{Buffer, Language, LanguageConfig};
use settings::Settings as _;

use super::*;
use crate::{Redo, SelectAll, Undo};
#[path = "markdown_table_input_tests.rs"]
mod input;
#[path = "markdown_table_lifecycle_tests.rs"]
mod lifecycle;

const SOURCE: &str = "before\n\n| A | B |\n| --- | --- |\n| one | two |\n\nafter\n";

fn setup<'a>(
    source: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Editor>, &'a mut VisualTestContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = cx.new(|cx| {
        let mut buffer = Buffer::local(source, cx);
        buffer.set_language(
            Some(Arc::new(Language::new(
                LanguageConfig {
                    name: "Markdown".into(),
                    ..Default::default()
                },
                None,
            ))),
            cx,
        );
        buffer
    });
    cx.add_window_view(|window, cx| Editor::for_buffer(buffer, None, window, cx))
}

fn table_anchor(editor: &Editor, cx: &mut Context<Editor>) -> Anchor {
    let state = editor.markdown_tables.as_ref().expect("table state");
    let table = state.tables.first().expect("parsed table");
    editor
        .buffer
        .read(cx)
        .snapshot(cx)
        .anchor_before(MultiBufferOffset(table.range.start))
}

fn active_cell(editor: &Editor) -> Entity<Editor> {
    match &editor
        .markdown_tables
        .as_ref()
        .expect("table state")
        .interaction
    {
        TableInteraction::Cell(active) => active.editor.clone(),
        _ => panic!("expected cell editor"),
    }
}

#[gpui::test]
fn table_replaces_source_without_editing_document(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, _, cx| {
        assert_eq!(editor.text(cx), SOURCE);
        assert_eq!(
            editor.markdown_tables.as_ref().expect("state").blocks.len(),
            1
        );
        let display = editor.display_text(cx);
        assert!(!display.contains("| A |"));
        assert!(display.contains("before"));
        assert!(display.contains("after"));
    });
    cx.draw(Default::default(), size(px(900.), px(700.)), |_, _| {
        editor.clone().into_any_element()
    });
}

#[gpui::test]
fn markdown_table_fits_the_standard_column_with_a_wider_text_line(cx: &mut TestAppContext) {
    let source = format!("{}\n{SOURCE}", "宽".repeat(160));
    let (editor, cx) = setup(&source, cx);
    cx.simulate_resize(size(px(1200.), px(500.)));
    editor.update_in(cx, |editor, _, cx| {
        editor.set_soft_wrap_mode(language::language_settings::SoftWrap::None, cx);
    });
    cx.run_until_parked();
    cx.draw(Default::default(), size(px(1200.), px(500.)), |_, _| {
        editor.clone().into_any_element()
    });
    let grid = cx.debug_bounds("markdown-table-grid").expect("table grid");
    assert!(grid.left() >= px(250.));
    assert!(grid.right() < px(950.), "{grid:?}");
    cx.update(|_, cx| {
        let mut editor_settings = crate::EditorSettings::get_global(cx).clone();
        editor_settings.markdown_writing_width = settings::MarkdownWritingWidth::Wide;
        crate::EditorSettings::override_global(editor_settings, cx);
    });
    cx.draw(Default::default(), size(px(1200.), px(500.)), |_, _| {
        editor.clone().into_any_element()
    });
    let wide_grid = cx.debug_bounds("markdown-table-grid").expect("wide grid");
    assert!(wide_grid.right() < px(1176.), "{wide_grid:?}");
    assert!(wide_grid.size.width > grid.size.width);
}

#[gpui::test]
fn markdown_table_folds_and_reopens_with_its_list_item(cx: &mut TestAppContext) {
    let source = "Intro\n\n- List\n\n  | A | B |\n  | --- | --- |\n  | one | two |\n\n## Next\n";
    let (editor, cx) = setup(source, cx);
    let draw = |cx: &mut VisualTestContext| {
        cx.draw(Default::default(), size(px(900.), px(500.)), |_, _| {
            editor.clone().into_any_element()
        });
        cx.debug_bounds("markdown-table-grid")
    };
    assert!(draw(cx).is_some());
    let toggle = cx
        .debug_bounds("ICON-ChevronDown")
        .expect("visible list toggle");
    cx.simulate_click(toggle.center(), Default::default());
    assert!(draw(cx).is_none());
    let toggle = cx
        .debug_bounds("ICON-ChevronRight")
        .expect("folded list toggle");
    cx.simulate_click(toggle.center(), Default::default());
    assert!(draw(cx).is_some());
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .unwrap();
        editor.fold_at(multi_buffer::MultiBufferRow(2), window, cx);
        assert!(matches!(
            editor.markdown_tables.as_ref().unwrap().interaction,
            TableInteraction::Preview
        ));
        assert!(editor.display_text(cx).contains('⋯'));
    });
    assert!(draw(cx).is_none());
    editor.update_in(cx, |editor, window, cx| {
        editor.unfold_all(&crate::actions::UnfoldAll, window, cx);
        assert_eq!(editor.text(cx), source);
    });
    assert!(draw(cx).is_some());
}

#[gpui::test]
fn clicking_rendered_cell_focuses_shared_editor(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    cx.draw(Default::default(), size(px(900.), px(700.)), |_, _| {
        editor.clone().into_any_element()
    });
    let bounds = cx
        .debug_bounds("markdown-table-first-body-cell")
        .expect("rendered cell");
    cx.simulate_mouse_move(bounds.center(), None, Default::default());
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, cx| {
        let cell = active_cell(editor);
        assert!(cell.read(cx).focus_handle.is_focused(window));
        assert_eq!(cell.read(cx).text(cx), "one");
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn cell_edits_original_buffer_and_parent_undo_restores_it(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        active_cell(editor)
    });
    cell.update_in(cx, |cell, window, cx| {
        assert_eq!(cell.text(cx), "one");
        cell.select_all(&SelectAll, window, cx);
        cell.insert("中文", window, cx);
        cell.finalize_last_transaction(cx);
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(editor.text(cx), SOURCE.replace("one", "中文"));
        assert_eq!(active_cell(editor), cell);
        assert_eq!(
            editor.markdown_tables.as_ref().expect("state").blocks.len(),
            1
        );
        editor.finish_markdown_table_cell(window, cx);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
        let start = SOURCE.find("one").expect("cell source");
        assert_eq!(
            selection.range(),
            MultiBufferOffset(start)..MultiBufferOffset(start + 3)
        );
        editor.redo(&Redo, window, cx);
        assert_eq!(editor.text(cx), SOURCE.replace("one", "中文"));
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
        assert_eq!(
            selection.range(),
            MultiBufferOffset(start + "中文".len())..MultiBufferOffset(start + "中文".len())
        );
    });
    cx.run_until_parked();
}

#[gpui::test]
fn typing_in_cell_keeps_table_block_id_stable(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        active_cell(editor)
    });
    let block_id = editor.update_in(cx, |editor, _, _| {
        *editor
            .markdown_tables
            .as_ref()
            .expect("state")
            .blocks
            .iter()
            .next()
            .expect("table block")
    });
    for ch in ["你", "好", "世界"] {
        cell.update_in(cx, |cell, window, cx| {
            cell.insert(ch, window, cx);
            cell.finalize_last_transaction(cx);
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, _| {
            let state = editor.markdown_tables.as_ref().expect("state");
            assert_eq!(state.blocks.len(), 1);
            assert_eq!(
                *state.blocks.iter().next().unwrap(),
                block_id,
                "格内连续输入时表格块编号应保持不变"
            );
        });
    }
}

#[gpui::test]
fn empty_cell_insertion_keeps_separators(cx: &mut TestAppContext) {
    let source = SOURCE.replace("one", "");
    let (editor, cx) = setup(&source, cx);
    let cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        active_cell(editor)
    });
    cell.update_in(cx, |cell, window, cx| {
        assert_eq!(cell.text(cx), "");
        cell.insert("new", window, cx);
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, cx| {
        let text = editor.text(cx);
        assert_eq!(parse_tables(&text).len(), 1);
        assert!(text.contains("new"));
        assert!(text.contains("| two |"));
    });
}

#[gpui::test]
fn table_operations_use_document_undo_chain(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    for action in [
        TableAction::InsertRow { index: 1 },
        TableAction::DeleteRow { index: 1 },
        TableAction::InsertColumn { index: 1 },
        TableAction::DeleteColumn { index: 0 },
    ] {
        editor.update_in(cx, |editor, window, cx| {
            let anchor = table_anchor(editor, cx);
            editor
                .apply_markdown_table_action(anchor, action, window, cx)
                .expect("table edit");
            let edited = editor.text(cx);
            assert_ne!(edited, SOURCE);
            assert!(edited.starts_with("before\n\n"));
            assert!(edited.ends_with("\nafter\n"));
            editor.undo(&Undo, window, cx);
            assert_eq!(editor.text(cx), SOURCE);
            editor.redo(&Redo, window, cx);
            assert_eq!(editor.text(cx), edited);
            editor.undo(&Undo, window, cx);
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
fn source_mode_returns_to_table_after_cursor_leaves(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor.show_markdown_table_source(anchor, window, cx);
        assert!(editor.display_text(cx).contains("| A | B |"));
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(0)]);
        });
        assert!(!editor.display_text(cx).contains("| A | B |"));
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn cell_view_releases_after_finishing_edit(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let weak_cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 0, window, cx)
            .expect("open cell");
        let weak_cell = active_cell(editor).downgrade();
        editor.finish_markdown_table_cell(window, cx);
        weak_cell
    });
    cx.run_until_parked();
    assert!(weak_cell.upgrade().is_none());
}

#[gpui::test]
fn switching_language_removes_table_view_without_editing(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let buffer = editor.update_in(cx, |editor, _, cx| {
        editor.buffer.read(cx).as_singleton().expect("singleton")
    });
    buffer.update(cx, |buffer, cx| buffer.set_language(None, cx));
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, cx| {
        assert!(
            editor
                .markdown_tables
                .as_ref()
                .expect("state")
                .blocks
                .is_empty()
        );
        assert_eq!(editor.text(cx), SOURCE);
        assert!(editor.display_text(cx).contains("| A | B |"));
    });
}

#[gpui::test]
fn deleting_header_or_last_column_preserves_document(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        assert!(
            editor
                .apply_markdown_table_action(
                    anchor,
                    TableAction::DeleteRow { index: 0 },
                    window,
                    cx
                )
                .is_err()
        );
        assert_eq!(editor.text(cx), SOURCE);
        editor
            .apply_markdown_table_action(anchor, TableAction::DeleteColumn { index: 1 }, window, cx)
            .expect("delete one column");
        let one_column = editor.text(cx);
        assert!(
            editor
                .apply_markdown_table_action(
                    anchor,
                    TableAction::DeleteColumn { index: 0 },
                    window,
                    cx
                )
                .is_err()
        );
        assert_eq!(editor.text(cx), one_column);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn cell_navigation_crosses_rows_and_adds_last_row(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 0, 1, window, cx)
            .expect("open header");
        editor
            .move_markdown_table_cell(cell::CellDirection::Next, window, cx)
            .expect("next row");
        assert_eq!(active_cell(editor).read(cx).text(cx), "one");
        editor
            .move_markdown_table_cell(cell::CellDirection::Previous, window, cx)
            .expect("previous row");
        assert_eq!(active_cell(editor).read(cx).text(cx), "B");
        assert_eq!(editor.text(cx), SOURCE);
        editor
            .edit_markdown_table_cell(anchor, 1, 1, window, cx)
            .expect("last cell");
        editor
            .move_markdown_table_cell(cell::CellDirection::Next, window, cx)
            .expect("new row");
        assert_eq!(active_cell(editor).read(cx).text(cx), "");
        assert_eq!(
            editor.markdown_tables.as_ref().expect("state").tables[0]
                .rows
                .len(),
            3
        );
        editor.finish_markdown_table_cell(window, cx);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn cell_anchor_tracks_edits_before_table(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let cell = editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .edit_markdown_table_cell(anchor, 1, 1, window, cx)
            .expect("open cell");
        let cell = active_cell(editor);
        editor.transact(window, cx, |editor, _, cx| {
            editor.edit(
                [(MultiBufferOffset(0)..MultiBufferOffset(0), "prefix\n")],
                cx,
            );
        });
        cell
    });
    cx.run_until_parked();
    cell.update_in(cx, |cell, window, cx| {
        assert_eq!(cell.text(cx), "two");
        cell.select_all(&SelectAll, window, cx);
        cell.insert("第二列", window, cx);
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, cx| {
        assert_eq!(
            editor.text(cx),
            format!("prefix\n{}", SOURCE.replace("two", "第二列"))
        );
        assert_eq!(active_cell(editor), cell);
    });
}

#[gpui::test]
fn clicking_cell_keeps_text_position_and_newline_finishes_edit(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    cx.draw(Default::default(), size(px(900.), px(700.)), |_, _| {
        editor.clone().into_any_element()
    });
    let display_header_bounds = cx
        .debug_bounds("markdown-table-first-header-cell-content")
        .expect("display header content");
    let display_body_bounds = cx
        .debug_bounds("markdown-table-first-body-cell-content")
        .expect("display body content");

    let cell_bounds = cx
        .debug_bounds("markdown-table-first-body-cell")
        .expect("rendered cell");
    cx.simulate_mouse_move(cell_bounds.center(), None, Default::default());
    cx.simulate_click(cell_bounds.center(), Default::default());
    cx.run_until_parked();

    cx.draw(Default::default(), size(px(900.), px(700.)), |_, _| {
        editor.clone().into_any_element()
    });
    let edit_body_bounds = cx
        .debug_bounds("markdown-table-first-body-cell-content")
        .expect("editing body content");
    assert!((edit_body_bounds.origin.x - display_body_bounds.origin.x).abs() <= px(1.0));
    assert!((edit_body_bounds.origin.y - display_body_bounds.origin.y).abs() <= px(1.0));
    assert!((edit_body_bounds.size.height - display_body_bounds.size.height).abs() <= px(1.0));

    let header_bounds = cx
        .debug_bounds("markdown-table-first-header-cell-content")
        .expect("header content");
    cx.simulate_mouse_move(header_bounds.center(), None, Default::default());
    cx.simulate_click(header_bounds.center(), Default::default());
    cx.run_until_parked();

    cx.draw(Default::default(), size(px(900.), px(700.)), |_, _| {
        editor.clone().into_any_element()
    });
    let edit_header_bounds = cx
        .debug_bounds("markdown-table-first-header-cell-content")
        .expect("editing header content");
    assert!((edit_header_bounds.origin.x - display_header_bounds.origin.x).abs() <= px(1.0));
    assert!((edit_header_bounds.origin.y - display_header_bounds.origin.y).abs() <= px(1.0));
    assert!((edit_header_bounds.size.height - display_header_bounds.size.height).abs() <= px(1.0));

    cx.dispatch_action(crate::actions::Newline);
    cx.run_until_parked();
    editor.read_with(cx, |editor, cx| {
        assert!(matches!(
            editor.markdown_tables.as_ref().expect("state").interaction,
            TableInteraction::Preview
        ));
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn delete_table_is_one_undoable_document_edit(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let anchor = table_anchor(editor, cx);
        editor
            .apply_markdown_table_action(anchor, TableAction::DeleteTable, window, cx)
            .expect("delete table");
        assert_eq!(editor.text(cx), "before\n\n\nafter\n");
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
        editor.redo(&Redo, window, cx);
        assert_eq!(editor.text(cx), "before\n\n\nafter\n");
    });
}
