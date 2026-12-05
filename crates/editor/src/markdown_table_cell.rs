use std::{ops::Range, sync::Arc};

use crate::markdown_table_model::EditableCell;
use collections::HashMap;
use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use language::{Buffer, Capability, TransactionId};
use multi_buffer::{Anchor, ExcerptRange, MultiBuffer, MultiBufferOffset, PathKey};
use text::ToOffset as _;

use crate::{Editor, EditorEvent, EditorMode, HighlightKey, TransactionSelections};

pub(crate) struct MarkdownCell {
    document: Entity<Buffer>,
    parent_buffer: Entity<MultiBuffer>,
    pending_transactions: HashMap<TransactionId, TransactionSelections>,
    materialization: CellMaterialization,
}

enum CellMaterialization {
    Explicit,
    Implicit(String),
    Rebind(Range<text::Anchor>),
}

pub(super) enum CellDirection {
    Next,
    Previous,
}

pub(super) struct ActiveCell {
    pub table: Anchor,
    pub row: usize,
    pub column: usize,
    pub editor: Entity<Editor>,
    _subscription: Subscription,
}

impl ActiveCell {
    pub fn new(
        table: Anchor,
        row: usize,
        column: usize,
        target: EditableCell,
        buffer: Entity<Buffer>,
        parent_buffer: Entity<MultiBuffer>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Self {
        let snapshot = buffer.read(cx).snapshot();
        let path = PathKey::for_buffer(&buffer, cx);
        let range = ExcerptRange::new(
            snapshot.anchor_before(target.range.start)..snapshot.anchor_after(target.range.end),
        );
        let multibuffer = cx.new(|cx| {
            let mut multibuffer = MultiBuffer::without_headers(Capability::ReadWrite);
            multibuffer.update_path_excerpts(path, buffer.clone(), &snapshot, &vec![range], cx);
            multibuffer
        });
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(
                EditorMode::AutoHeight {
                    min_lines: 1,
                    max_lines: None,
                },
                multibuffer,
                None,
                window,
                cx,
            );
            editor.set_show_gutter(false, cx);
            editor.set_show_wrap_guides(false, cx);
            editor.set_offset_content(false, cx);
            editor.set_use_modal_editing(false);
            editor.set_show_edit_predictions(Some(false), window, cx);
            editor.disable_scrollbars_and_minimap(window, cx);
            editor.show_indent_guides = Some(false);
            editor.set_current_line_highlight(Some(crate::CurrentLineHighlight::None));
            editor.soft_wrap_mode_override =
                Some(language::language_settings::SoftWrap::EditorWidth);
            editor.markdown_cell = Some(MarkdownCell {
                document: buffer,
                parent_buffer,
                pending_transactions: HashMap::default(),
                materialization: if target.leading_delimiters.is_empty() {
                    CellMaterialization::Explicit
                } else {
                    CellMaterialization::Implicit(target.leading_delimiters)
                },
            });
            editor
        });
        let subscription = cx.subscribe_in(&editor, window, |parent, cell, event, window, cx| {
            match event {
                EditorEvent::Focused => cx.emit(EditorEvent::FocusedIn),
                EditorEvent::Edited { .. } => parent.sync_markdown_cell_transactions(cell, cx),
                // 单元格里上屏（含回车确认英文）时外层正文没有收到组词结束，在这里补刷新。
                EditorEvent::CompositionEnded => parent.flush_markdown_after_ime(window, cx),
                EditorEvent::Blurred
                    if parent.markdown_tables.as_ref().is_some_and(|state| {
                        matches!(&state.interaction, super::TableInteraction::Cell(active) if active.editor == *cell)
                    }) && !cell.read(cx).focus_handle.is_focused(window) => {
                    parent.finish_markdown_table_cell(window, cx);
                }
                _ => {}
            }
        });
        Self {
            table,
            row,
            column,
            editor,
            _subscription: subscription,
        }
    }
}

impl Editor {
    pub(crate) fn is_markdown_cell_composing(&self, cx: &gpui::App) -> bool {
        self.markdown_cell.is_some()
            && (self
                .text_highlights(HighlightKey::InputComposition, cx)
                .is_some()
                || self
                    .text_highlights(HighlightKey::PendingInput, cx)
                    .is_some())
    }

    pub(crate) fn normalize_markdown_cell(&mut self, cx: &mut Context<Self>) {
        if self.markdown_cell.is_none() || self.is_markdown_cell_composing(cx) {
            return;
        }
        if self
            .markdown_cell
            .as_ref()
            .is_some_and(|cell| matches!(cell.materialization, CellMaterialization::Rebind(_)))
        {
            return;
        }
        let source = self.buffer.read(cx).snapshot(cx).text();
        let mut edits = Vec::new();
        let mut escaped = false;
        let mut characters = source.char_indices().peekable();
        while let Some((offset, character)) = characters.next() {
            match character {
                '|' if !escaped => {
                    edits.push((MultiBufferOffset(offset)..MultiBufferOffset(offset), "\\"))
                }
                '\r' | '\n' => {
                    let mut end = offset + 1;
                    if character == '\r' && characters.peek().is_some_and(|(_, c)| *c == '\n') {
                        characters.next();
                        end += 1;
                    }
                    edits.push((MultiBufferOffset(offset)..MultiBufferOffset(end), "<br>"));
                }
                _ => {}
            }
            escaped = character == '\\' && !escaped;
        }
        if !edits.is_empty() {
            self.edit(edits, cx);
        }
        self.materialize_markdown_cell(cx);
    }

    fn materialize_markdown_cell(&mut self, cx: &mut Context<Self>) {
        let cell = self.markdown_cell.as_mut().expect("active cell");
        let CellMaterialization::Implicit(prefix) = &cell.materialization else {
            return;
        };
        let snapshot = self.buffer.read(cx).snapshot(cx);
        if snapshot.is_empty() {
            return;
        }
        let (start, _) = snapshot
            .anchor_to_buffer_anchor(Anchor::Min)
            .expect("cell start");
        let (end, _) = snapshot
            .anchor_to_buffer_anchor(Anchor::Max)
            .expect("cell end");
        let offset = start.to_offset(&cell.document.read(cx).snapshot());
        let prefix_len = prefix.len();
        cell.document.update(cx, |buffer, cx| {
            buffer.edit([(offset..offset, prefix.clone())], None, cx)
        });
        let snapshot = cell.document.read(cx).snapshot();
        cell.materialization =
            CellMaterialization::Rebind(snapshot.anchor_before(offset + prefix_len)..end);
    }

    pub(crate) fn rebind_markdown_cell(&mut self, cx: &mut Context<Self>) {
        let Some(cell) = self.markdown_cell.as_mut() else {
            return;
        };
        let CellMaterialization::Rebind(range) = &cell.materialization else {
            return;
        };
        let range = range.clone();
        cell.materialization = CellMaterialization::Explicit;
        let snapshot = cell.document.read(cx).snapshot();
        let path = PathKey::for_buffer(&cell.document, cx);
        self.buffer.update(cx, |buffer, cx| {
            buffer.update_path_excerpts(
                path,
                cell.document.clone(),
                &snapshot,
                &vec![ExcerptRange::new(range)],
                cx,
            );
        });
    }

    pub(crate) fn record_markdown_cell_transaction(
        &mut self,
        transaction_id: TransactionId,
        cx: &mut Context<Self>,
    ) {
        let Some(cell) = self.markdown_cell.as_mut() else {
            return;
        };
        let Some(history) = self.selection_history.transaction(transaction_id) else {
            return;
        };
        let multibuffer = self.buffer.read(cx);
        let buffer_id = cell.document.read(cx).remote_id();
        let Some(document_transaction) =
            multibuffer.buffer_transaction_id(transaction_id, buffer_id, cx)
        else {
            return;
        };
        let snapshot = multibuffer.snapshot(cx);
        let parent = cell.parent_buffer.read(cx).snapshot(cx);
        let map_selections =
            |selections: &[text::Selection<Anchor>]| -> Arc<[text::Selection<Anchor>]> {
                selections
                    .iter()
                    .map(|selection| {
                        selection.map(|anchor| {
                            let (anchor, _) = snapshot
                                .anchor_to_buffer_anchor(anchor)
                                .expect("cell excerpt exists");
                            parent
                                .anchor_in_buffer(anchor)
                                .expect("cell belongs to parent document")
                        })
                    })
                    .collect()
            };
        let undo = map_selections(&history.undo);
        let redo = map_selections(&self.selections.disjoint_anchors_arc());
        cell.pending_transactions
            .entry(document_transaction)
            .and_modify(|history| history.redo = Some(redo.clone()))
            .or_insert(TransactionSelections {
                undo,
                redo: Some(redo),
                undo_add_selections_state: None,
                redo_add_selections_state: None,
            });
    }

    pub(crate) fn group_markdown_cell_composition(
        &mut self,
        transaction_id: TransactionId,
        cx: &mut Context<Self>,
    ) {
        let Some(cell) = self.markdown_cell.as_ref() else {
            return;
        };
        let buffer_id = cell.document.read(cx).remote_id();
        let Some(document_transaction) =
            self.buffer
                .read(cx)
                .buffer_transaction_id(transaction_id, buffer_id, cx)
        else {
            return;
        };
        cell.document.update(cx, |buffer, _| {
            buffer.group_until_transaction(document_transaction)
        });
        self.record_markdown_cell_transaction(transaction_id, cx);
    }

    pub(super) fn sync_markdown_cell_transactions(
        &mut self,
        cell: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        let pending = cell.update(cx, |cell, _| {
            cell.markdown_cell
                .as_mut()
                .map(|cell| std::mem::take(&mut cell.pending_transactions))
        });
        for (id, history) in pending.into_iter().flatten() {
            self.selection_history
                .selections_by_transaction
                .entry(id)
                .and_modify(|existing| existing.redo = history.redo.clone())
                .or_insert(history);
        }
    }

    pub(super) fn move_markdown_table_cell(
        &mut self,
        direction: CellDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.refresh_markdown_tables(window, cx);
        let Some(super::TableInteraction::Cell(active)) = self
            .markdown_tables
            .as_ref()
            .map(|state| &state.interaction)
        else {
            return Ok(());
        };
        let anchor = active.table;
        let table = self.markdown_table_at(anchor, cx)?;
        let columns = table.column_count;
        let rows = table.rows.len();
        let current = active.row * columns + active.column;
        let next = match direction {
            CellDirection::Next => Some(current + 1),
            CellDirection::Previous => current.checked_sub(1),
        };
        let Some(next) = next else {
            self.finish_markdown_table_cell(window, cx);
            return Ok(());
        };
        if next == rows * columns {
            self.apply_markdown_table_action(
                anchor,
                crate::markdown_table_model::TableAction::InsertRow { index: rows },
                window,
                cx,
            )?;
        }
        self.edit_markdown_table_cell(anchor, next / columns, next % columns, window, cx)
    }
}
