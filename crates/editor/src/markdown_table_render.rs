use std::{ops::Range, sync::Arc};

use gpui::{
    AnyElement, App, IntoElement, ParentElement, StatefulInteractiveElement, Styled, WeakEntity,
    Window, div, prelude::*, px,
};
use multi_buffer::Anchor;
use theme::ActiveTheme;
use ui::{ContextMenu, h_flex, right_click_menu, v_flex};
use util::ResultExt;

use super::cell::ActiveCell;
use crate::{
    Editor, EditorElement, EditorStyle, Redo, Undo,
    display_map::{BlockPlacement, BlockProperties, BlockStyle},
    markdown_table_model::TableAction,
};

const TABLE_CELL_PADDING_X: gpui::Pixels = px(10.0);
const TABLE_CELL_PADDING_Y: gpui::Pixels = px(6.0);

fn cell_content_selector(row_index: usize, column: usize) -> Option<&'static str> {
    match (row_index, column) {
        (0, 0) => Some("markdown-table-first-header-cell-content"),
        (1, 0) => Some("markdown-table-first-body-cell-content"),
        _ => None,
    }
}

pub(super) fn table_block(
    range: Range<Anchor>,
    rows: Vec<Vec<String>>,
    active: Option<&ActiveCell>,
    owner: WeakEntity<Editor>,
) -> BlockProperties<Anchor> {
    let anchor = range.start;
    let selected = active.map(|cell| (cell.row, cell.column, cell.editor.clone()));
    let height = (rows.len() as u32 + 1) * 2;
    BlockProperties {
        placement: BlockPlacement::Replace(range.start..=range.end),
        height: Some(height),
        style: BlockStyle::Sticky,
        priority: 0,
        render: Arc::new(move |cx| {
            let can_edit = owner
                .read_with(cx.app, |editor, cx| !editor.read_only(cx))
                .unwrap_or(false);
            let colors = cx.theme().colors();
            let border = colors.border_variant;
            let min_row_height = cx.line_height + TABLE_CELL_PADDING_Y * 2.0;
            let mut cell_text_style = cx.editor_style.text.clone();
            cell_text_style.line_height = cx.line_height.into();
            let mut grid = v_flex()
                .debug_selector(|| "markdown-table-grid".into())
                .w_full()
                .rounded_md()
                .overflow_hidden()
                .border_1()
                .border_color(border)
                .bg(colors.editor_background)
                .font(cx.editor_style.text.font())
                .text_color(cx.editor_style.text.color)
                .text_size(cx.editor_style.text.font_size)
                .line_height(cx.line_height);
            let row_count = rows.len();
            for (row_index, row) in rows.iter().enumerate() {
                let col_count = row.len();
                let mut line = h_flex().w_full().min_h(min_row_height).items_stretch();
                for (column, text) in row.iter().enumerate() {
                    let owner = owner.clone();
                    let mut cell = v_flex()
                        .id(("markdown-cell", row_index * col_count + column))
                        .when(row_index == 1 && column == 0, |cell| {
                            cell.debug_selector(|| "markdown-table-first-body-cell".into())
                        })
                        .flex_1()
                        .min_w_0()
                        .justify_center()
                        .px(TABLE_CELL_PADDING_X)
                        .py(TABLE_CELL_PADDING_Y)
                        .when(should_draw_cell_right_border(column, col_count), |cell| {
                            cell.border_r_1()
                        })
                        .when(
                            should_draw_cell_bottom_border(row_index, row_count),
                            |cell| cell.border_b_1(),
                        )
                        .border_color(border)
                        .overflow_hidden();
                    if let Some((_, _, editor)) = selected
                        .as_ref()
                        .filter(|(r, c, _)| *r == row_index && *c == column)
                    {
                        let undo_owner = owner.clone();
                        let redo_owner = owner.clone();
                        let finish_owner = owner.clone();
                        let newline_owner = owner.clone();
                        let cancel_owner = owner.clone();
                        let next_owner = owner.clone();
                        let previous_owner = owner.clone();
                        cell = cell
                            .bg(colors.element_selected.opacity(0.35))
                            .capture_action(move |_: &crate::Tab, window, cx| {
                                cx.stop_propagation();
                                let result = next_owner
                                    .update(cx, |editor, cx| {
                                        editor.move_markdown_table_cell(
                                            super::cell::CellDirection::Next,
                                            window,
                                            cx,
                                        )
                                    })
                                    .and_then(|result| result);
                                report_result(result, window, cx);
                            })
                            .capture_action(move |_: &crate::Backtab, window, cx| {
                                cx.stop_propagation();
                                let result = previous_owner
                                    .update(cx, |editor, cx| {
                                        editor.move_markdown_table_cell(
                                            super::cell::CellDirection::Previous,
                                            window,
                                            cx,
                                        )
                                    })
                                    .and_then(|result| result);
                                report_result(result, window, cx);
                            })
                            .capture_action(move |_: &Undo, window, cx| {
                                cx.stop_propagation();
                                undo_owner
                                    .update(cx, |editor, cx| {
                                        editor.finish_markdown_table_cell(window, cx);
                                        editor.undo(&Undo, window, cx);
                                    })
                                    .log_err();
                            })
                            .capture_action(move |_: &Redo, window, cx| {
                                cx.stop_propagation();
                                redo_owner
                                    .update(cx, |editor, cx| {
                                        editor.finish_markdown_table_cell(window, cx);
                                        editor.redo(&Redo, window, cx);
                                    })
                                    .log_err();
                            })
                            .capture_action(move |_: &menu::Confirm, window, cx| {
                                cx.stop_propagation();
                                finish_owner
                                    .update(cx, |editor, cx| {
                                        editor.finish_markdown_table_cell(window, cx)
                                    })
                                    .log_err();
                            })
                            .capture_action(move |_: &crate::actions::Newline, window, cx| {
                                cx.stop_propagation();
                                newline_owner
                                    .update(cx, |editor, cx| {
                                        editor.finish_markdown_table_cell(window, cx)
                                    })
                                    .log_err();
                            })
                            .capture_action(move |_: &crate::Cancel, window, cx| {
                                cx.stop_propagation();
                                cancel_owner
                                    .update(cx, |editor, cx| {
                                        editor.finish_markdown_table_cell(window, cx)
                                    })
                                    .log_err();
                            })
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .when_some(
                                        cell_content_selector(row_index, column),
                                        |el, selector| el.debug_selector(move || selector.into()),
                                    )
                                    .child(EditorElement::new(
                                        editor,
                                        EditorStyle {
                                            background: cx.theme().system().transparent,
                                            local_player: cx.editor_style.local_player,
                                            text: cell_text_style.clone(),
                                            syntax: cx.editor_style.syntax.clone(),
                                            scrollbar_width: gpui::Pixels::ZERO,
                                            status: cx.editor_style.status.clone(),
                                            ..EditorStyle::default()
                                        },
                                    )),
                            );
                    } else {
                        cell = cell
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .min_h(cx.line_height)
                                    .whitespace_normal()
                                    .when_some(
                                        cell_content_selector(row_index, column),
                                        |el, selector| el.debug_selector(move || selector.into()),
                                    )
                                    .child(text.clone()),
                            )
                            .when(can_edit, |cell| {
                                cell.cursor_text().on_click(move |_, window, cx| {
                                    let result = owner
                                        .update(cx, |editor, cx| {
                                            editor.edit_markdown_table_cell(
                                                anchor, row_index, column, window, cx,
                                            )
                                        })
                                        .and_then(|result| result);
                                    report_result(result, window, cx);
                                })
                            });
                    }
                    line = line.child(cell);
                }
                grid = grid.child(line);
            }
            let table = div()
                .block_mouse_except_scroll()
                .pl(cx.margins.gutter.margin)
                .pr(cx.margins.right + px(12.0))
                .py_1()
                .w_full();
            if !can_edit {
                return table.child(grid).into_any_element();
            }
            let row = selected
                .as_ref()
                .map_or(rows.len().saturating_sub(1), |selected| selected.0);
            let column = selected.as_ref().map_or(
                rows.first().map_or(0, |row| row.len().saturating_sub(1)),
                |selected| selected.1,
            );
            let is_editing_table = selected.is_some();
            let mut tools = h_flex()
                .h(px(24.0))
                .gap_1()
                .px_2()
                .items_center()
                .justify_end()
                .text_xs()
                .text_color(colors.text_muted)
                .when(!is_editing_table, |tools| {
                    tools
                        .invisible()
                        .group_hover("md-table", |style| style.visible())
                });
            for (id, title, action) in [
                (
                    "table-add-row",
                    "+ 行",
                    TableAction::InsertRow {
                        index: (row + 1).max(1),
                    },
                ),
                (
                    "table-delete-row",
                    "− 行",
                    TableAction::DeleteRow { index: row },
                ),
                (
                    "table-add-column",
                    "+ 列",
                    TableAction::InsertColumn { index: column + 1 },
                ),
                (
                    "table-delete-column",
                    "− 列",
                    TableAction::DeleteColumn { index: column },
                ),
                ("table-delete", "删除表格", TableAction::DeleteTable),
            ] {
                let owner = owner.clone();
                tools = tools.child(tool_button(id, title, cx.app, move |window, cx| {
                    let result = owner
                        .update(cx, |editor, cx| {
                            editor.apply_markdown_table_action(anchor, action, window, cx)
                        })
                        .and_then(|result| result);
                    report_result(result, window, cx);
                }));
            }
            let menu_owner = owner.clone();
            let table_menu = right_click_menu("markdown-table-menu")
                .menu(move |window, cx| {
                    let owner = menu_owner.clone();
                    ContextMenu::build(window, cx, move |menu, _, _| {
                        menu.entry("删除表格", None, move |window, cx| {
                            let result = owner
                                .update(cx, |editor, cx| {
                                    editor.apply_markdown_table_action(
                                        anchor,
                                        TableAction::DeleteTable,
                                        window,
                                        cx,
                                    )
                                })
                                .and_then(|result| result);
                            report_result(result, window, cx);
                        })
                    })
                })
                .trigger(move |_, _, _| grid);
            let owner = owner.clone();
            tools = tools.child(tool_button(
                "table-source",
                "源码",
                cx.app,
                move |window, cx| {
                    owner
                        .update(cx, |editor, cx| {
                            editor.show_markdown_table_source(anchor, window, cx)
                        })
                        .log_err();
                },
            ));
            table
                .child(
                    v_flex()
                        .group("md-table")
                        .w_full()
                        .child(table_menu)
                        .child(tools),
                )
                .into_any_element()
        }),
    }
}

fn report_result(result: anyhow::Result<()>, window: &mut Window, cx: &mut App) {
    if let Err(error) = result {
        let response = window.prompt(
            gpui::PromptLevel::Warning,
            "无法修改表格",
            Some(&error.to_string()),
            &["确定"],
            cx,
        );
        cx.spawn(async move |_| {
            response.await.log_err();
        })
        .detach();
    }
}

fn tool_button(
    id: &'static str,
    label: &'static str,
    cx: &App,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let colors = cx.theme().colors();
    let hover = colors.ghost_element_hover;
    let pressed = colors.ghost_element_active;
    let foreground = colors.text;
    div()
        .id(id)
        .px_2()
        .rounded_sm()
        .cursor_pointer()
        .hover(move |style| style.bg(hover).text_color(foreground))
        .active(move |style| style.bg(pressed))
        .child(label)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            action(window, cx);
        })
        .into_any_element()
}

fn should_draw_cell_right_border(column: usize, column_count: usize) -> bool {
    column + 1 < column_count
}

fn should_draw_cell_bottom_border(row: usize, row_count: usize) -> bool {
    row + 1 < row_count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_cell_borders_skip_outer_edges() {
        assert!(should_draw_cell_right_border(0, 3));
        assert!(should_draw_cell_right_border(1, 3));
        assert!(!should_draw_cell_right_border(2, 3));
        assert!(!should_draw_cell_right_border(0, 1));

        assert!(should_draw_cell_bottom_border(0, 2));
        assert!(!should_draw_cell_bottom_border(1, 2));
        assert!(!should_draw_cell_bottom_border(0, 1));
    }
}
