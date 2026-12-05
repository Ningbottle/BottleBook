//! 笔记 Markdown 的垂直节奏（标题段距、空行收敛、列表项间距）自研排版逻辑。
//!
//! 抽离成单一子模块，作为「变高坐标单一来源」：绘制、命中测试与文末滚动上限都调用
//! 这里的行高与段距函数，避免多处手工对齐公式。

use gpui::{Pixels, px};
use language::BufferSnapshot;
use multi_buffer::RowInfo;

use crate::markdown_reveal::MarkdownRowClass;

/// 相邻列表项之间的呼吸感（Obsidian 式），软换行续行不加。
const MARKDOWN_LIST_ITEM_SPACING: Pixels = px(3.);

fn markdown_heading_top_spacing(level: u8) -> Pixels {
    match level {
        1 => px(24.),
        2 => px(20.),
        3 => px(16.),
        4 => px(12.),
        _ => px(10.),
    }
}

fn markdown_heading_bottom_spacing(level: u8) -> Pixels {
    match level {
        1 => px(8.),
        2 | 3 => px(6.),
        _ => px(4.),
    }
}

fn markdown_blank_run_above(buffer: &BufferSnapshot, row: u32) -> u32 {
    let mut count = 0;
    let mut current = row;
    while current > 0 {
        current -= 1;
        if buffer.line_len(current) != 0 {
            break;
        }
        count += 1;
    }
    count
}

fn markdown_blank_run_below(buffer: &BufferSnapshot, row: u32) -> u32 {
    let max_row = buffer.max_point().row;
    let mut count = 0;
    let mut current = row + 1;
    while current <= max_row {
        if buffer.line_len(current) != 0 {
            break;
        }
        count += 1;
        current += 1;
    }
    count
}

fn markdown_heading_top_pad(
    level: u8,
    buffer_row: u32,
    buffer: &BufferSnapshot,
    blank_line_height: Pixels,
) -> Pixels {
    if buffer_row == 0 {
        return Pixels::ZERO;
    }
    let blank_above = markdown_blank_run_above(buffer, buffer_row) as f32;
    (markdown_heading_top_spacing(level) - blank_line_height * blank_above).max(Pixels::ZERO)
}

fn markdown_heading_bottom_pad(
    level: u8,
    buffer_row: u32,
    buffer: &BufferSnapshot,
    blank_line_height: Pixels,
) -> Pixels {
    let blank_below = markdown_blank_run_below(buffer, buffer_row) as f32;
    (markdown_heading_bottom_spacing(level) - blank_line_height * blank_below).max(Pixels::ZERO)
}

// 段距落在行尾而非行首：标题段前距计入上一行行高、段后距计入标题末显示行行高，
// 文本仍按 base×scale 行高绘制，保留既有 heading-scale 几何与命中测试契约。
// 相邻空行已经提供的高度计入段距。
pub(super) fn note_row_height(
    info: &RowInfo,
    next: Option<(&RowInfo, MarkdownRowClass)>,
    class: MarkdownRowClass,
    buffer: Option<&BufferSnapshot>,
    text_height: Pixels,
    is_monospace: bool,
    blank_line_height: Pixels,
) -> Pixels {
    let base_height = if class.is_blank && !is_monospace {
        blank_line_height
    } else {
        text_height
    };
    let Some(buffer) = buffer else {
        return base_height;
    };
    let mut spacing_below = Pixels::ZERO;
    if let Some(level) = class.heading_level
        && let Some(buffer_row) = info.buffer_row.or(info.wrapped_buffer_row)
        && next
            .as_ref()
            .is_none_or(|(next_info, _)| next_info.buffer_row.is_some())
    {
        spacing_below += markdown_heading_bottom_pad(level, buffer_row, buffer, blank_line_height);
    }
    if let Some((next_info, next_class)) = next
        && let Some(buffer_row) = next_info.buffer_row
        && let Some(level) = next_class.heading_level
    {
        spacing_below += markdown_heading_top_pad(level, buffer_row, buffer, blank_line_height);
    }
    if class.is_list_item
        && let Some((next_info, next_class)) = next
        && next_info.buffer_row.is_some()
        && next_class.is_list_item
    {
        spacing_below += MARKDOWN_LIST_ITEM_SPACING;
    }
    base_height + spacing_below
}
