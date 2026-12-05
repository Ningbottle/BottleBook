use std::ops::Range;

use anyhow::{Context as _, Result, ensure};
use collections::{HashMap, HashSet};
use gpui::{Context, Entity, EntityInputHandler as _, Subscription, Window};
use language::{Buffer, BufferEvent};
use multi_buffer::{Anchor, MultiBufferOffset, ToOffset};

#[cfg(test)]
use crate::markdown_table_model::parse_tables;
use crate::{
    Editor,
    display_map::{Block, BlockId, BlockPlacement, Crease, CustomBlockId},
    markdown_table_model::{MarkdownTable, TableAction, parse_tables_from_events},
};

#[path = "markdown_table_cell.rs"]
mod cell;
pub(crate) use cell::MarkdownCell;
#[path = "markdown_table_render.rs"]
mod render;
#[cfg(test)]
#[path = "markdown_table_tests.rs"]
mod tests;

pub(crate) struct MarkdownTables {
    buffer: Entity<Buffer>,
    tables: Vec<MarkdownTable>,
    blocks: HashSet<CustomBlockId>,
    version: Option<clock::Global>,
    interaction: TableInteraction,
    table_fingerprint: Vec<(Anchor, Vec<Vec<String>>)>,
    /// 交互态被外部直接改写（结束单元格编辑、切源码）时置位，保证下次刷新重建块，
    /// 让旧渲染闭包持有的单元格实体及时释放。
    force_rebuild: bool,
    _subscription: Subscription,
}

enum TableInteraction {
    Preview,
    Cell(cell::ActiveCell),
    Source(Anchor),
}

fn selection_intersects_table(
    table: &Range<usize>,
    selection: &text::Selection<Anchor>,
    snapshot: &multi_buffer::MultiBufferSnapshot,
) -> bool {
    let start = selection.start.to_offset(snapshot).0;
    let end = selection.end.to_offset(snapshot).0;
    if start == end {
        table.contains(&start)
    } else {
        start < table.end && end > table.start
    }
}

impl Editor {
    pub(crate) fn enable_markdown_tables(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return;
        };
        if let Some(previous) = self.markdown_tables.take() {
            self.remove_blocks(previous.blocks, None, cx);
        }
        let subscription = cx.subscribe_in(&buffer, window, |editor, _, event, window, cx| {
            if matches!(
                event,
                BufferEvent::Edited { .. } | BufferEvent::LanguageChanged(_)
            ) {
                if matches!(event, BufferEvent::LanguageChanged(_))
                    && let Some(tables) = editor.markdown_tables.as_mut()
                {
                    tables.version = None;
                }
                editor.refresh_markdown_tables(window, cx);
            }
        });
        self.markdown_tables = Some(MarkdownTables {
            buffer,
            tables: Vec::new(),
            blocks: HashSet::default(),
            version: None,
            interaction: TableInteraction::Preview,
            table_fingerprint: Vec::new(),
            force_rebuild: false,
            _subscription: subscription,
        });
        self.refresh_markdown_tables(window, cx);
    }

    pub(crate) fn disable_markdown_tables(&mut self, cx: &mut Context<Self>) {
        if let Some(previous) = self.markdown_tables.take() {
            self.remove_blocks(previous.blocks, None, cx);
        }
    }

    /// 统一的 Markdown 组词判定：正文组合输入或表格单元格组合输入都算组词。
    pub fn is_markdown_composing(&self, cx: &gpui::App) -> bool {
        if self.marked_text_ranges(cx).is_some() {
            return true;
        }
        match self
            .markdown_tables
            .as_ref()
            .map(|state| &state.interaction)
        {
            Some(TableInteraction::Cell(active)) => {
                active.editor.read(cx).is_markdown_cell_composing(cx)
            }
            _ => false,
        }
    }

    pub(crate) fn refresh_markdown_tables(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_reading = self.is_markdown_reading();
        let left_cell = self.markdown_tables.as_ref().is_some_and(|state| {
            matches!(&state.interaction, TableInteraction::Cell(active) if !active.editor.read(cx).focus_handle.is_focused(window))
        });
        if left_cell {
            self.finish_markdown_table_cell(window, cx);
            return;
        }
        // 组词判定要读单元格状态，必须在取走 `markdown_tables` 之前判断。
        let is_composing = self.is_markdown_composing(cx);
        let Some(mut state) = self.markdown_tables.take() else {
            return;
        };
        if let TableInteraction::Cell(active) = &state.interaction {
            self.sync_markdown_cell_transactions(&active.editor, cx);
        }
        if is_composing {
            self.markdown_tables = Some(state);
            return;
        }
        let parsed = self.shared_markdown_parse(cx);
        let version = state.buffer.read(cx).version();
        let changed = state.version.as_ref() != Some(&version);
        if changed {
            state.tables = parsed
                .as_ref()
                .map(|parsed| parse_tables_from_events(&parsed.source, &parsed.events))
                .unwrap_or_default();
            state.version = Some(version);
        }
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let mut interaction_changed = std::mem::take(&mut state.force_rebuild);
        if let TableInteraction::Source(anchor) = &state.interaction {
            let offset = anchor.to_offset(&snapshot).0;
            let stays_in_source = !is_reading
                && state.tables.iter().any(|table| {
                    table.range.start == offset
                        && self.selections.disjoint_anchors().iter().any(|selection| {
                            selection_intersects_table(&table.range, selection, &snapshot)
                        })
                });
            if !stays_in_source {
                state.interaction = TableInteraction::Preview;
                interaction_changed = true;
            }
        }
        if let TableInteraction::Cell(active) = &state.interaction {
            let offset = active.table.to_offset(&snapshot).0;
            if !state.tables.iter().any(|table| {
                table.range.start == offset
                    && table
                        .rows
                        .get(active.row)
                        .is_some_and(|row| row.cells.get(active.column).is_some())
            }) {
                if active.editor.read(cx).focus_handle.is_focused(window) {
                    window.focus(&self.focus_handle, cx);
                }
                state.interaction = TableInteraction::Preview;
                interaction_changed = true;
            }
        }
        let content_changed = if changed {
            let buffer_snapshot = state.buffer.read(cx).snapshot();
            let new_fingerprint = state
                .tables
                .iter()
                .map(|table| {
                    let start = snapshot.anchor_after(MultiBufferOffset(table.range.start));
                    let rows = table
                        .rows
                        .iter()
                        .map(|row| {
                            row.cells
                                .iter()
                                .map(|range| {
                                    buffer_snapshot.text_for_range(range.clone()).collect()
                                })
                                .collect()
                        })
                        .collect();
                    (start, rows)
                })
                .collect();
            let changed = state.table_fingerprint != new_fingerprint;
            state.table_fingerprint = new_fingerprint;
            changed
        } else {
            false
        };
        if content_changed || interaction_changed {
            self.rebuild_markdown_tables(&mut state, cx);
        }
        self.markdown_tables = Some(state);
    }

    fn rebuild_markdown_tables(&mut self, state: &mut MarkdownTables, cx: &mut Context<Self>) {
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let buffer = state.buffer.read(cx).snapshot();
        // 现有表格块按起始锚点索引；格内打字只改内容、不改起始锚点，可原地复用块编号。
        let display = self.display_snapshot(cx);
        let mut existing: HashMap<Anchor, CustomBlockId> = state
            .blocks
            .iter()
            .filter_map(|id| {
                let Block::Custom(block) = display.block_for_id(BlockId::Custom(*id))? else {
                    return None;
                };
                let BlockPlacement::Replace(range) = &block.placement else {
                    return None;
                };
                Some((*range.start(), *id))
            })
            .collect();

        let mut insert = Vec::new();
        let mut renderers = HashMap::default();
        let mut kept = HashSet::default();
        for table in &state.tables {
            let anchor = snapshot.anchor_after(MultiBufferOffset(table.range.start));
            if matches!(&state.interaction, TableInteraction::Source(source) if source.to_offset(&snapshot) == MultiBufferOffset(table.range.start)) {
                continue;
            }
            let active = match &state.interaction {
                TableInteraction::Cell(active) if active.table.to_offset(&snapshot) == MultiBufferOffset(table.range.start) => Some(active),
                _ => None,
            };
            let rows = table.rows.iter().map(|row| {
                row.cells.iter().map(|range| buffer.text_for_range(range.clone()).collect::<String>()).collect()
            }).collect();
            let end = buffer.text_for_range(table.range.clone()).collect::<String>();
            let Some(last_character) = end.char_indices().next_back().map(|(index, _)| index + table.range.start) else {
                continue;
            };
            let block = render::table_block(
                anchor..snapshot.anchor_before(MultiBufferOffset(last_character)),
                rows,
                active,
                cx.weak_entity(),
            );
            if let Some(id) = existing.remove(&anchor) {
                kept.insert(id);
                renderers.insert(id, block.render);
            } else {
                insert.push(block);
            }
        }

        let remove: HashSet<CustomBlockId> = existing.into_values().collect();
        if !remove.is_empty() {
            self.remove_blocks(remove, None, cx);
        }
        if !renderers.is_empty() {
            self.replace_blocks(renderers, None, cx);
        }
        if !insert.is_empty() {
            kept.extend(self.insert_blocks(insert, None, cx));
        }
        state.blocks = kept;
    }

    fn markdown_table_at(&self, anchor: Anchor, cx: &mut Context<Self>) -> Result<&MarkdownTable> {
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let offset = anchor.to_offset(&snapshot).0;
        self.markdown_tables
            .as_ref()
            .and_then(|state| {
                state
                    .tables
                    .iter()
                    .find(|table| table.range.start == offset)
            })
            .context("表格已变更，请重新选择单元格")
    }

    fn edit_markdown_table_cell(
        &mut self,
        table: Anchor,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(!self.read_only(cx), "笔记为只读");
        self.refresh_markdown_tables(window, cx);
        let target = self
            .markdown_table_at(table, cx)?
            .rows
            .get(row)
            .and_then(|row| row.editable_cell(column))
            .context("单元格不存在")?;
        let buffer = self
            .markdown_tables
            .as_ref()
            .context("表格未启用")?
            .buffer
            .clone();
        self.finish_markdown_table_cell(window, cx);
        self.finalize_last_transaction(cx);
        let active = cell::ActiveCell::new(
            table,
            row,
            column,
            target,
            buffer,
            self.buffer.clone(),
            window,
            cx,
        );
        let focus_handle = active.editor.read(cx).focus_handle.clone();
        window.focus(&focus_handle, cx);
        let Some(mut state) = self.markdown_tables.take() else {
            return Ok(());
        };
        state.interaction = TableInteraction::Cell(active);
        self.rebuild_markdown_tables(&mut state, cx);
        self.markdown_tables = Some(state);
        Ok(())
    }

    fn apply_markdown_table_action(
        &mut self,
        anchor: Anchor,
        action: TableAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(!self.read_only(cx), "笔记为只读");
        self.refresh_markdown_tables(window, cx);
        let source = self.buffer.read(cx).snapshot(cx).text();
        let edits = self.markdown_table_at(anchor, cx)?.edit(&source, action)?;
        self.finish_markdown_table_cell(window, cx);
        self.finalize_last_transaction(cx);
        self.transact(window, cx, |editor, _, cx| {
            editor.edit(
                edits.into_iter().map(|(range, text)| {
                    (
                        MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        text,
                    )
                }),
                cx,
            );
        });
        self.finalize_last_transaction(cx);
        self.refresh_markdown_tables(window, cx);
        Ok(())
    }

    pub(crate) fn finish_markdown_table_cell_in_fold<T: ToOffset>(
        &mut self,
        folds: &[Crease<T>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(TableInteraction::Cell(active)) = self
            .markdown_tables
            .as_ref()
            .map(|state| &state.interaction)
        else {
            return;
        };
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let table_start = active.table.to_offset(&snapshot);
        if folds.iter().any(|fold| {
            let range = fold.range();
            range.start.to_offset(&snapshot) <= table_start
                && table_start < range.end.to_offset(&snapshot)
        }) {
            self.finish_markdown_table_cell(window, cx);
        }
    }

    pub(crate) fn finish_markdown_table_cell(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut state) = self.markdown_tables.take() else {
            return;
        };
        let TableInteraction::Cell(active) = &state.interaction else {
            self.markdown_tables = Some(state);
            return;
        };
        let was_focused = active.editor.read(cx).focus_handle.is_focused(window);
        active.editor.update(cx, |editor, cx| {
            editor.unmark_text(window, cx);
            editor.finalize_last_transaction(cx);
        });
        self.sync_markdown_cell_transactions(&active.editor, cx);
        if was_focused {
            window.focus(&self.focus_handle, cx);
        }
        state.interaction = TableInteraction::Preview;
        state.version = None;
        state.force_rebuild = true;
        self.markdown_tables = Some(state);
        self.refresh_markdown_tables(window, cx);
    }

    pub(crate) fn reveal_markdown_table_selection(
        &mut self,
        selections: &[text::Selection<Anchor>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_markdown_reading() {
            return;
        }
        if self
            .markdown_tables
            .as_ref()
            .is_some_and(|state| matches!(state.interaction, TableInteraction::Cell(_)))
        {
            self.finish_markdown_table_cell(window, cx);
        }
        self.refresh_markdown_tables(window, cx);
        let Some(mut state) = self.markdown_tables.take() else {
            return;
        };
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let table = state.tables.iter().find(|table| {
            selections
                .iter()
                .any(|selection| selection_intersects_table(&table.range, selection, &snapshot))
        });
        if let Some(table) = table {
            state.interaction = TableInteraction::Source(
                snapshot.anchor_before(MultiBufferOffset(table.range.start)),
            );
            self.rebuild_markdown_tables(&mut state, cx);
        }
        self.markdown_tables = Some(state);
    }

    fn show_markdown_table_source(
        &mut self,
        anchor: Anchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_markdown_reading() {
            return;
        }
        self.finish_markdown_table_cell(window, cx);
        let Some(mut state) = self.markdown_tables.take() else {
            return;
        };
        state.interaction = TableInteraction::Source(anchor);
        state.force_rebuild = false;
        self.rebuild_markdown_tables(&mut state, cx);
        self.markdown_tables = Some(state);
        window.focus(&self.focus_handle, cx);
        self.change_selections(Default::default(), window, cx, |selections| {
            selections.select_anchor_ranges([Range {
                start: anchor,
                end: anchor,
            }]);
        });
    }
}
