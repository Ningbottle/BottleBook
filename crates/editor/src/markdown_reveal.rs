//! Markdown 标记显隐只改变显示映射，不改写文档文本。

use std::{any::TypeId, ops::Range, sync::Arc};

/// 标记本模块插入的折叠，用于按类型清除。
struct HiddenMarkerFold;
struct HiddenHeadingPrefixFold;

use collections::{HashMap, HashSet};
use gpui::{App, Context, Entity, SharedString, Subscription, div, prelude::*, px};
use language::{Anchor, Bias, Buffer, BufferEvent};
use markdown::parser::{MarkdownEvent, MarkdownTag, MarkdownTagEnd};
use multi_buffer::{MultiBufferOffset, RowInfo, ToOffset as _};
use settings::Settings as _;
use theme::ActiveTheme as _;
use theme_settings::ThemeSettings;
use ui::{Color, Label, LabelCommon as _, LabelSize};

use crate::{
    DisplayPoint, DisplayRow, Editor, EditorSnapshot, FoldPlaceholder,
    display_map::{Crease, DisplaySnapshot},
    markdown_preview::is_bare_heading_marker,
    markdown_rich::{
        DesiredFold, FoldKindKey, RichMarkdownSpans, RichRevealSignature, TaskCheckboxSpan,
    },
    markdown_wikilinks::{MarkdownLinkTarget, RenderedMarkdownNoteLink, extract_markdown_link_at},
};

/// 语法标记、光标展开范围与选区展开范围。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxMarker {
    pub marker: Range<usize>,
    pub caret_range: Range<usize>,
    pub structure: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListMarker {
    syntax: SyntaxMarker,
    label: SharedString,
    is_ordered: bool,
}

const BULLET_COLUMN_WIDTH: f32 = 24.0;

impl ListMarker {
    fn desired_fold(&self) -> Option<DesiredFold> {
        let range = &self.syntax.marker;
        if range.is_empty() {
            return None;
        }
        let label = self.label.clone();
        let visual_label = SharedString::from(label.trim_end().to_string());
        let is_ordered = self.is_ordered;
        Some(DesiredFold {
            range: range.clone(),
            kind: FoldKindKey::ListMarker(label.clone()),
            crease: Crease::simple(
                MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                FoldPlaceholder {
                    full_width: false,
                    is_marker_fold: true,
                    render: Arc::new(move |_, _, cx| {
                        if is_ordered {
                            return div()
                                .w_full()
                                .font(ThemeSettings::get_global(cx).ui_font.clone())
                                .text_color(cx.theme().colors().text_muted)
                                .child(visual_label.clone())
                                .into_any_element();
                        }
                        div()
                            .w(px(BULLET_COLUMN_WIDTH))
                            .flex()
                            .justify_end()
                            .child(
                                Label::new(visual_label.clone())
                                    .size(LabelSize::Default)
                                    .color(Color::Muted),
                            )
                            .into_any_element()
                    }),
                    collapsed_text: Some(label),
                    constrain_width: is_ordered,
                    merge_adjacent: false,
                    type_tag: Some(TypeId::of::<HiddenMarkerFold>()),
                },
            ),
        })
    }
}

/// 需要在光标远离时隐藏的语法标记，按字节偏移表示。
///
/// 该类型只描述“哪些标记可以隐藏”，不决定最终是否隐藏；光标位置由
/// [`should_hide`] 在应用折叠前判断，避免把选区状态写进解析结果。
/// 一个标题的完整源码范围与层级，供原位差异化字号使用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadingSpan {
    pub range: Range<usize>,
    pub level: u8,
}

/// 逐行排版分类，供 element 行高与段距消费。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MarkdownRowClass {
    pub is_blank: bool,
    pub heading_level: Option<u8>,
    pub is_list_item: bool,
}

/// 逐行分类结果（空行与标题级），供逐行高度布局消费。
pub(crate) struct MarkdownRowClasses {
    pub rows: Vec<MarkdownRowClass>,
}

/// 一帧内共用的块范围：标题、代码块和列表标记的锚点只在这里换算一次字节偏移，
/// 滚动上限、可见行与最长行都读这一份。各列表按起点升序排列。
#[derive(Default)]
pub(crate) struct MarkdownFrameRanges {
    pub headings: Vec<HeadingSpan>,
    code_blocks: Vec<Range<usize>>,
    list_markers: Vec<Range<usize>>,
}

impl MarkdownFrameRanges {
    fn is_code_line(&self, line_start: usize) -> bool {
        let index = self.code_blocks.partition_point(|range| range.start <= line_start);
        index
            .checked_sub(1)
            .is_some_and(|previous| line_start <= self.code_blocks[previous].end)
    }

    /// 列表标记可能带缩进或引用前缀，只要标记起点落在这一行就算列表项。
    fn has_list_marker(&self, line: Range<usize>) -> bool {
        let index = self.list_markers.partition_point(|range| range.start < line.start);
        self.list_markers
            .get(index)
            .is_some_and(|range| range.start <= line.end)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyntaxMarkers {
    markers: Vec<SyntaxMarker>,
    list_markers: Vec<ListMarker>,
    heading_prefixes: Vec<Range<usize>>,
    headings: Vec<HeadingSpan>,
    rich: RichMarkdownSpans,
}

impl SyntaxMarkers {
    pub fn markers(&self) -> &[SyntaxMarker] {
        &self.markers
    }

    pub fn headings(&self) -> &[HeadingSpan] {
        &self.headings
    }

    #[cfg(test)]
    pub fn ranges(&self) -> impl Iterator<Item = &Range<usize>> {
        self.heading_prefixes
            .iter()
            .chain(self.markers.iter().map(|marker| &marker.marker))
    }

    /// 从 Markdown 事件流中挑出可隐藏的标记。
    ///
    /// 只处理已确认可在原位编辑中安全隐藏的容器：标题前缀、强调/加粗/删除线的
    /// 定界符、列表项前缀。行内代码由等宽胶囊折叠整体处理，表格与代码块围栏
    /// 需要块级呈现，不在此列。
    #[cfg(test)]
    pub fn from_events(source: &str, events: &[(Range<usize>, MarkdownEvent)]) -> Self {
        let math_spans = markdown::math::math_ranges(source);
        Self::from_events_and_math(source, events, &math_spans)
    }

    pub(crate) fn from_events_and_math(
        source: &str,
        events: &[(Range<usize>, MarkdownEvent)],
        math_spans: &[markdown::math::MathRange],
    ) -> Self {
        let mut markers = Vec::new();
        let mut list_markers = Vec::new();
        let mut list_numbers = Vec::new();
        let mut headings = Vec::new();
        let mut heading_prefixes = Vec::new();
        let mut rich = RichMarkdownSpans::extract(source, events, math_spans);
        let mut metadata_depth = 0usize;
        for (range, event) in events {
            match event {
                MarkdownEvent::Start(MarkdownTag::MetadataBlock(_)) => {
                    metadata_depth += 1;
                    continue;
                }
                MarkdownEvent::End(MarkdownTagEnd::MetadataBlock(_)) => {
                    metadata_depth = metadata_depth.saturating_sub(1);
                    continue;
                }
                _ if metadata_depth > 0 => continue,
                _ => {}
            }
            match event {
                MarkdownEvent::Start(MarkdownTag::List(start)) => list_numbers.push(*start),
                MarkdownEvent::End(MarkdownTagEnd::List(_)) => {
                    list_numbers.pop();
                }
                MarkdownEvent::Start(MarkdownTag::Item) => {
                    let is_ordered = list_numbers.last().is_some_and(Option::is_some);
                    let Some(text) = source.get(range.clone()) else {
                        continue;
                    };
                    let trimmed = text.trim_start_matches([' ', '\t']);
                    // 序号与定界符忠实于源码（Obsidian live preview），不用计数器重编号，
                    // 否则 `1./3./5.` 会被渲染成 1./2./3.，`1)` 会被改成 `1.`。
                    let ordered_label = if is_ordered {
                        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
                        trimmed.get(..digits + 1).map(str::to_string)
                    } else {
                        None
                    };
                    let offset = range.start + (text.len() - trimmed.len());
                    let Some((prefix_len, checkbox)) = list_marker_parts(trimmed) else {
                        continue;
                    };
                    let line_end = text.find('\n').map_or(range.end, |lf| range.start + lf + 1);
                    let marker_range = offset..offset + prefix_len;
                    let syntax = if let Some((box_rel, checked)) = checkbox {
                        let box_end = offset + box_rel + 3;
                        let unified_structure = offset..box_end;
                        let line_end_trimmed = source[range.start..line_end]
                            .trim_end_matches(['\r', '\n'])
                            .len()
                            + range.start;
                        let line_rest_start = box_end
                            + source.get(box_end..line_end_trimmed).map_or(0, |rest| {
                                rest.len() - rest.trim_start_matches([' ', '\t']).len()
                            });
                        rich.checkboxes.push(TaskCheckboxSpan {
                            marker: offset + box_rel..box_end,
                            structure: unified_structure.clone(),
                            line_rest: line_rest_start..line_end_trimmed,
                            checked,
                        });
                        SyntaxMarker {
                            marker: marker_range,
                            caret_range: unified_structure.clone(),
                            structure: unified_structure,
                        }
                    } else {
                        SyntaxMarker {
                            marker: marker_range.clone(),
                            caret_range: marker_range.clone(),
                            structure: marker_range,
                        }
                    };
                    if let Some(prefix) = ordered_label {
                        list_markers.push(ListMarker {
                            syntax,
                            label: format!("{prefix} ").into(),
                            is_ordered: true,
                        });
                    } else if checkbox.is_some() {
                        markers.push(syntax);
                    } else {
                        list_markers.push(ListMarker {
                            syntax,
                            label: "• ".into(),
                            is_ordered: false,
                        });
                    }
                }
                MarkdownEvent::Start(tag) => {
                    if let MarkdownTag::Heading { level, .. } = tag {
                        let text = &source[range.clone()];
                        if is_bare_heading_marker(text) {
                            continue;
                        }
                        let end = text.trim_end_matches(['\r', '\n']).len() + range.start;
                        headings.push(HeadingSpan {
                            range: range.start..end,
                            level: *level as u8,
                        });
                        let hashes = text.len() - text.trim_start_matches('#').len();
                        let rest = &text[hashes..];
                        let whitespace = rest.len() - rest.trim_start_matches([' ', '\t']).len();
                        if hashes > 0 && whitespace > 0 {
                            heading_prefixes.push(range.start..range.start + hashes + whitespace);
                        }
                        continue;
                    }
                    let Some(kind) = MarkerKind::from_start(tag) else {
                        continue;
                    };
                    let mut found = Vec::new();
                    kind.collect_markers(source, range, &mut found);
                    markers.extend(found.into_iter().map(|marker| SyntaxMarker {
                        caret_range: marker.clone(),
                        marker,
                        structure: range.clone(),
                    }));
                }
                _ => {}
            }
        }

        for highlight in &rich.highlights {
            markers.push(SyntaxMarker {
                marker: highlight.full.start..highlight.full.start + 2,
                caret_range: highlight.full.clone(),
                structure: highlight.full.clone(),
            });
            markers.push(SyntaxMarker {
                marker: highlight.full.end - 2..highlight.full.end,
                caret_range: highlight.full.clone(),
                structure: highlight.full.clone(),
            });
        }
        for link in &rich.links {
            markers.extend(link.hidden.iter().cloned());
        }

        markers.sort_by_key(|marker| marker.marker.start);
        headings.sort_by_key(|heading| heading.range.start);
        Self {
            markers,
            list_markers,
            heading_prefixes,
            headings,
            rich,
        }
    }
}

/// 需要成对定界符的容器，记录它在外层范围里占据的标记位置。
#[derive(Clone, Copy, Debug)]
enum MarkerKind {
    Strong,
    Emphasis,
    Strikethrough,
}

impl MarkerKind {
    fn from_start(tag: &MarkdownTag) -> Option<Self> {
        match tag {
            MarkdownTag::Strong => Some(Self::Strong),
            MarkdownTag::Emphasis => Some(Self::Emphasis),
            MarkdownTag::Strikethrough => Some(Self::Strikethrough),
            _ => None,
        }
    }

    /// 计算该容器两端定界符的字节范围。
    ///
    /// 容器的 `range` 覆盖整个结构（含定界符），内部文本由子事件给出。
    /// 这里不依赖子事件，而是直接从源码文本里数定界符长度，避免事件嵌套顺序
    /// 影响结果。
    fn collect_markers(self, source: &str, outer: &Range<usize>, out: &mut Vec<Range<usize>>) {
        let Some(text) = source.get(outer.clone()) else {
            return;
        };
        match self {
            Self::Strong | Self::Emphasis | Self::Strikethrough => {
                let delim = match self {
                    Self::Strong if text.trim_start().starts_with('_') => "__",
                    Self::Emphasis if text.trim_start().starts_with('_') => "_",
                    Self::Strong => "**",
                    Self::Emphasis => "*",
                    Self::Strikethrough => "~~",
                    _ => return,
                };
                let inner = text.trim();
                let lead = text.len() - text.trim_start().len();
                let trail = text.len() - text.trim_end().len();
                let start = outer.start + lead;
                let end = outer.end - trail;
                if !inner.starts_with(delim) || !inner.ends_with(delim) {
                    return;
                }
                let delim_len = delim.len();
                if end - start < delim_len * 2 {
                    return;
                }
                out.push(start..start + delim_len);
                out.push(end - delim_len..end);
            }
        }
    }
}

pub(crate) fn list_marker_parts(text: &str) -> Option<(usize, Option<(usize, bool)>)> {
    let bytes = text.as_bytes();
    let mut len = 0;

    match bytes.first()? {
        b'-' | b'*' | b'+' => len = 1,
        b'0'..=b'9' => {
            while matches!(bytes.get(len), Some(b'0'..=b'9')) {
                len += 1;
            }
            match bytes.get(len) {
                Some(b'.' | b')') => len += 1,
                _ => return None,
            }
        }
        _ => return None,
    }

    match bytes.get(len) {
        Some(b' ' | b'\t') => len += 1,
        // Obsidian 语义：`-`/`1.` 后必须敲空格才成为列表项；裸标记是普通文本。
        // 与 CommonMark 的「空列表项」有意分叉。
        _ => return None,
    }

    // 任务列表勾选框：`[ ]` 或 `[x]`，后面同样要有空白。
    if matches!(bytes.get(len), Some(b'['))
        && matches!(bytes.get(len + 1), Some(b' ' | b'x' | b'X'))
        && matches!(bytes.get(len + 2), Some(b']'))
        && matches!(bytes.get(len + 3), Some(b' ' | b'\t'))
    {
        let checked = matches!(bytes.get(len + 1), Some(b'x' | b'X'));
        return Some((len, Some((len, checked))));
    }

    Some((len, None))
}

pub fn should_hide(marker: &SyntaxMarker, selections: &[Range<usize>]) -> bool {
    !selections.iter().any(|selection| {
        if selection.is_empty() {
            marker.caret_range.contains(&selection.start)
        } else {
            selection.start < marker.structure.end && selection.end > marker.structure.start
        }
    })
}

impl DisplaySnapshot {
    pub(crate) fn markdown_heading_prefix_end(
        &self,
        start: language::Point,
        end: language::Point,
    ) -> Option<language::Point> {
        use multi_buffer::ToPoint as _;

        if start >= end || start.row != end.row {
            return None;
        }
        let buffer = self.buffer_snapshot();
        self.folds_in_range(start..end).find_map(|fold| {
            if fold.placeholder.type_tag == Some(TypeId::of::<HiddenHeadingPrefixFold>())
                && fold.range.start.to_point(buffer) == start
            {
                Some(fold.range.end.to_point(buffer))
            } else {
                None
            }
        })
    }
}

fn hidden_syntax_fold(range: Range<usize>, kind: FoldKindKey, type_tag: TypeId) -> DesiredFold {
    DesiredFold {
        range: range.clone(),
        kind,
        crease: Crease::simple(
            MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
            FoldPlaceholder {
                full_width: false,
                is_marker_fold: true,
                collapsed_text: Some("".into()),
                constrain_width: false,
                merge_adjacent: false,
                type_tag: Some(type_tag),
                ..FoldPlaceholder::default()
            },
        ),
    }
}

/// 把一组标记范围转换成零宽折叠。返回 `Crease` 而非直接修改映射，
/// 便于在测试里断言范围而不依赖渲染。
///
/// 字节偏移只在单缓冲区（`as_singleton`）路径下与多缓冲区偏移一一对应，
/// 因此调用方必须先确认缓冲区是单例。
#[cfg(test)]
pub fn creases_for_hidden_markers(ranges: &[Range<usize>]) -> Vec<Crease<MultiBufferOffset>> {
    ranges
        .iter()
        .filter(|range| !range.is_empty())
        .map(|range| {
            Crease::simple(
                MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                FoldPlaceholder {
                    full_width: false,
                    is_marker_fold: true,
                    // 空串让折叠占零宽，标记完全不可见。
                    collapsed_text: Some("".into()),
                    constrain_width: false,
                    merge_adjacent: false,
                    // 用本类型标识这批折叠，便于按类型整体清除而不误伤用户折叠。
                    type_tag: Some(TypeId::of::<HiddenMarkerFold>()),
                    ..FoldPlaceholder::default()
                },
            )
        })
        .collect()
}

impl Editor {
    pub(crate) fn is_markdown_preview_active(&self) -> bool {
        self.markdown_reveal
            .as_ref()
            .is_some_and(|reveal| reveal.parsed_version.is_some())
    }

    /// 在 Markdown 缓冲区上启用原位标记隐藏。
    ///
    /// 打开文件时缓冲区可能还没附加语言，所以这里先订阅 `LanguageChanged`，
    /// 等语言就绪后再真正启用；否则会因为 `language()` 返回 `None` 而错过。
    /// 状态由编辑器自己持有，选区变化时由 `refresh_markdown_reveal` 重算。
    pub fn enable_markdown_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return;
        };
        if let Some(mut previous) = self.markdown_reveal.take() {
            previous.remove_hidden_markers(self, cx);
        }
        // 语言就绪订阅底层 Buffer；编辑由 `Editor::on_buffer_event` 直接通知，
        // 那条路径已经有现成的 MultiBuffer 订阅，不必重复建立。
        let language_subscription = cx.subscribe(&buffer, |editor, _, event, cx| {
            if matches!(event, BufferEvent::LanguageChanged(_)) {
                editor.flush_markdown_reveal(cx);
                cx.emit(crate::EditorEvent::BreadcrumbsChanged);
            }
        });
        let mut reveal = MarkdownReveal::new(buffer.clone());
        reveal.subscription = Some(language_subscription);
        self.markdown_reveal = Some(reveal);
        self.style = None;
        self.flush_markdown_reveal(cx);
    }

    /// 把当前解析结果的锚点换算成本帧的字节偏移；未启用或非 Markdown 时为空。
    pub(crate) fn markdown_frame_ranges(&self, cx: &App) -> MarkdownFrameRanges {
        let Some(reveal) = self.markdown_reveal.as_ref() else {
            return MarkdownFrameRanges::default();
        };
        let snapshot = reveal.buffer.read(cx).snapshot();
        let resolve = |range: &Range<Anchor>| {
            snapshot.offset_for_anchor(&range.start)..snapshot.offset_for_anchor(&range.end)
        };
        let mut code_blocks: Vec<_> = reveal.code_ranges.iter().map(resolve).collect();
        let mut list_markers: Vec<_> = reveal.list_marker_ranges.iter().map(resolve).collect();
        code_blocks.sort_unstable_by_key(|range| range.start);
        list_markers.sort_unstable_by_key(|range| range.start);
        MarkdownFrameRanges {
            headings: reveal
                .heading_ranges
                .iter()
                .map(|(range, level)| HeadingSpan {
                    range: resolve(range),
                    level: *level,
                })
                .collect(),
            code_blocks,
            list_markers,
        }
    }

    #[cfg(test)]
    pub(crate) fn markdown_heading_spans(&self, cx: &App) -> Vec<HeadingSpan> {
        self.markdown_frame_ranges(cx).headings
    }

    pub(crate) fn markdown_heading_scale_for_row(
        &self,
        row: DisplayRow,
        snapshot: &EditorSnapshot,
        cx: &App,
        ranges: &MarkdownFrameRanges,
    ) -> f32 {
        if !self.mode.is_full()
            || self.buffer.read(cx).as_singleton().is_none()
            || ranges.headings.is_empty()
        {
            return 1.0;
        }
        let offset = DisplayPoint::new(row, 0).to_offset(snapshot, Bias::Left).0;
        heading_scale_at_offset(&ranges.headings, offset)
    }

    #[cfg(test)]
    pub(crate) fn markdown_heading_row_scales(
        &self,
        start_row: DisplayRow,
        row_infos: &[RowInfo],
        snapshot: &EditorSnapshot,
        cx: &App,
    ) -> Vec<f32> {
        let ranges = self.markdown_frame_ranges(cx);
        self.markdown_heading_row_scales_with(start_row, row_infos, snapshot, cx, &ranges)
    }

    pub(crate) fn markdown_heading_row_scales_with(
        &self,
        start_row: DisplayRow,
        row_infos: &[RowInfo],
        snapshot: &EditorSnapshot,
        cx: &App,
        ranges: &MarkdownFrameRanges,
    ) -> Vec<f32> {
        let headings = ranges.headings.as_slice();
        if !self.mode.is_full() || self.buffer.read(cx).as_singleton().is_none() {
            return vec![1.0; row_infos.len()];
        }
        if headings.is_empty() {
            return vec![1.0; row_infos.len()];
        }
        row_infos
            .iter()
            .enumerate()
            .map(|(ix, row_info)| {
                if row_info.buffer_row.is_none() && row_info.wrapped_buffer_row.is_none() {
                    return 1.0;
                }
                let row = DisplayRow(start_row.0 + ix as u32);
                let offset = DisplayPoint::new(row, 0).to_offset(snapshot, Bias::Left).0;
                heading_scale_at_offset(headings, offset)
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn markdown_row_classes(
        &self,
        start_row: DisplayRow,
        row_infos: &[RowInfo],
        snapshot: &EditorSnapshot,
        cx: &App,
    ) -> MarkdownRowClasses {
        let ranges = self.markdown_frame_ranges(cx);
        self.markdown_row_classes_with(start_row, row_infos, snapshot, cx, &ranges)
    }

    pub(crate) fn markdown_row_classes_with(
        &self,
        start_row: DisplayRow,
        row_infos: &[RowInfo],
        snapshot: &EditorSnapshot,
        cx: &App,
        ranges: &MarkdownFrameRanges,
    ) -> MarkdownRowClasses {
        let blank_rows = || vec![MarkdownRowClass::default(); row_infos.len()];
        if !self.mode.is_full()
            || self.buffer.read(cx).as_singleton().is_none()
            || self.markdown_reveal.is_none()
        {
            return MarkdownRowClasses { rows: blank_rows() };
        }
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return MarkdownRowClasses { rows: blank_rows() };
        };
        let buffer_snapshot = buffer.read(cx).snapshot();
        let rows = row_infos
            .iter()
            .enumerate()
            .map(|(ix, row_info)| {
                let Some(buffer_row) = row_info.buffer_row.or(row_info.wrapped_buffer_row) else {
                    return MarkdownRowClass::default();
                };
                let row = DisplayRow(start_row.0 + ix as u32);
                let offset = DisplayPoint::new(row, 0).to_offset(snapshot, Bias::Left).0;
                let line_len = buffer_snapshot.line_len(buffer_row);
                let line_start = buffer_snapshot.point_to_offset(language::Point::new(buffer_row, 0));
                MarkdownRowClass {
                    is_blank: line_len == 0,
                    heading_level: heading_level_at_offset(&ranges.headings, offset),
                    is_list_item: ranges
                        .has_list_marker(line_start..line_start + line_len as usize),
                }
            })
            .collect();
        MarkdownRowClasses { rows }
    }

    pub(crate) fn markdown_code_block_at(
        &self,
        anchor: multi_buffer::Anchor,
        cx: &App,
    ) -> Option<(usize, Range<usize>)> {
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let offset = anchor.to_offset(&snapshot).0;
        let blocks = &self.markdown_reveal.as_ref()?.markers.rich.code_blocks;
        let index = blocks
            .binary_search_by_key(&offset, |block| block.open_fence.start)
            .ok()?;
        Some((index, blocks[index].body.clone()))
    }

    pub(crate) fn copy_markdown_code_block_at(
        &mut self,
        anchor: multi_buffer::Anchor,
        cx: &mut Context<Self>,
    ) {
        let Some((index, body)) = self.markdown_code_block_at(anchor, cx) else {
            return;
        };
        let copy_text = self
            .buffer
            .read(cx)
            .snapshot(cx)
            .text_for_range(MultiBufferOffset(body.start)..MultiBufferOffset(body.end))
            .collect();
        self.copy_markdown_code_block(index, copy_text, cx);
    }

    pub(crate) fn rendered_markdown_note_link_at(
        &self,
        offset: MultiBufferOffset,
        cx: &App,
    ) -> Option<RenderedMarkdownNoteLink> {
        let reveal = self.markdown_reveal.as_ref()?;
        if !reveal.active || self.project.is_none() || reveal.buffer.read(cx).file().is_none() {
            return None;
        }
        let links = &reveal.markers.rich.links;
        let index = links.partition_point(|link| link.inner.end <= offset.0);
        let link = links
            .get(index)
            .filter(|link| link.inner.contains(&offset.0))?;
        let version = reveal.buffer.read(cx).version();
        if reveal.parsed_version.as_ref() != Some(&version) {
            return None;
        }
        let source = reveal.parsed_source.as_deref()?.get(link.full.clone())?;
        let target = extract_markdown_link_at(source, link.full.start, offset.0)?;
        match &target {
            MarkdownLinkTarget::ExternalUrl(_) => return None,
            MarkdownLinkTarget::MarkdownPath { target, .. } if target.contains(':') => return None,
            _ => {}
        }
        Some(RenderedMarkdownNoteLink {
            buffer: reveal.buffer.clone(),
            version,
            target,
        })
    }

    pub(super) fn markdown_closing_fence(&self, offset: usize) -> Option<(&str, &str)> {
        let reveal = self.markdown_reveal.as_ref()?;
        let source = reveal.parsed_source.as_deref()?;
        let blocks = &reveal.markers.rich.code_blocks;
        let index = blocks
            .binary_search_by_key(&offset, |block| block.open_fence.end)
            .ok()?;
        let block = &blocks[index];
        if !block.close_fence.is_empty() {
            return None;
        }
        let indent = &source[block.full.start..block.open_fence.start];
        let opening = &source[block.open_fence.clone()];
        let marker = *opening.as_bytes().first()?;
        let len = opening.bytes().take_while(|byte| *byte == marker).count();
        Some((indent, &opening[..len]))
    }

    pub(crate) fn markdown_monospace_rows(
        &self,
        row_infos: &[RowInfo],
        cx: &App,
        ranges: &MarkdownFrameRanges,
    ) -> Vec<bool> {
        if ranges.code_blocks.is_empty() {
            return vec![false; row_infos.len()];
        }
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return vec![false; row_infos.len()];
        };
        let buffer_snapshot = buffer.read(cx).snapshot();
        row_infos
            .iter()
            .map(|row_info| {
                row_info
                    .buffer_row
                    .or(row_info.wrapped_buffer_row)
                    .is_some_and(|buffer_row| {
                        ranges.is_code_line(
                            buffer_snapshot.point_to_offset(language::Point::new(buffer_row, 0)),
                        )
                    })
            })
            .collect()
    }

    pub(crate) fn markdown_is_row_monospace(
        &self,
        row: DisplayRow,
        snapshot: &EditorSnapshot,
        cx: &App,
        ranges: &MarkdownFrameRanges,
    ) -> bool {
        let Some(row_info) = snapshot.row_infos(row).next() else {
            return false;
        };
        self.markdown_monospace_rows(&[row_info], cx, ranges)
            .into_iter()
            .next()
            .unwrap_or(false)
    }

    pub(crate) fn flush_markdown_reveal(&mut self, cx: &mut Context<Self>) {
        if self.is_markdown_composing(cx) {
            return;
        }
        let Some(mut reveal) = self.markdown_reveal.take() else {
            return;
        };
        reveal.refresh_without_window(self, cx);
        self.markdown_reveal = Some(reveal);
    }

    pub(crate) fn disable_markdown_reveal(&mut self, cx: &mut Context<Self>) {
        if let Some(mut previous) = self.markdown_reveal.take() {
            previous.remove_hidden_markers(self, cx);
        }
        self.style = None;
        self.display_map.update(cx, |map, cx| {
            let scales_changed = map.set_markdown_heading_row_scales(HashMap::default(), true, cx);
            let mono_changed = map.set_markdown_monospace_rows(HashSet::default(), true, cx);
            scales_changed || mono_changed
        });
        RichMarkdownSpans::clear_editor_styles(self, cx);
    }
}

pub(crate) fn heading_scale(level: u8) -> f32 {
    match level {
        1 => 1.80,
        2 => 1.50,
        3 => 1.25,
        4 => 1.10,
        _ => 1.0,
    }
}

fn heading_level_at_offset(headings: &[HeadingSpan], offset: usize) -> Option<u8> {
    let idx = headings.partition_point(|h| h.range.start <= offset);
    if let Some(prev) = idx.checked_sub(1)
        && offset < headings[prev].range.end
    {
        Some(headings[prev].level)
    } else {
        None
    }
}

fn heading_scale_at_offset(headings: &[HeadingSpan], offset: usize) -> f32 {
    heading_level_at_offset(headings, offset).map_or(1.0, heading_scale)
}

pub(crate) fn is_markdown_buffer(buffer: &Entity<Buffer>, cx: &App) -> bool {
    buffer
        .read(cx)
        .language()
        .is_some_and(|language| language.name() == "Markdown")
}

#[derive(Clone)]
struct AppliedFold {
    range: Range<multi_buffer::Anchor>,
    kind: FoldKindKey,
}

#[derive(PartialEq, Eq)]
struct AppliedRevealSignature {
    version: Option<clock::Global>,
    is_reading: bool,
    markers_hidden: Vec<bool>,
    list_markers_hidden: Vec<bool>,
    rich: RichRevealSignature,
}

pub struct MarkdownReveal {
    buffer: Entity<Buffer>,
    markers: SyntaxMarkers,
    parsed_source: Option<Arc<str>>,
    active: bool,
    pub(crate) is_reading: bool,
    parsed_version: Option<clock::Global>,
    applied_doc_highlights_version: Option<clock::Global>,
    applied_signature: Option<AppliedRevealSignature>,
    applied_folds: Vec<AppliedFold>,
    /// 标题/代码块的稳定锚点身份，用于区分「纯行号平移」与「结构变化」：
    /// 换行只平移行号、锚点不变，此时只更新行号键而不整篇 rewrap（防闪屏）。
    heading_scale_anchors: HashMap<Anchor, f32>,
    // 组合期不重解析，绘制位置仍须随缓冲区编辑移动。
    heading_ranges: Vec<(Range<Anchor>, u8)>,
    code_ranges: Vec<Range<Anchor>>,
    /// 列表标记的锚点范围，供逐行分类按 Anchor 定位，避免裸字节偏移在编辑后失真。
    list_marker_ranges: Vec<Range<Anchor>>,
    monospace_anchors: HashSet<Anchor>,
    subscription: Option<Subscription>,
}

impl MarkdownReveal {
    fn new(buffer: Entity<Buffer>) -> Self {
        Self {
            buffer,
            markers: SyntaxMarkers::default(),
            parsed_source: None,
            active: false,
            is_reading: false,
            parsed_version: None,
            applied_doc_highlights_version: None,
            applied_signature: None,
            applied_folds: Vec::new(),
            heading_scale_anchors: HashMap::default(),
            heading_ranges: Vec::new(),
            code_ranges: Vec::new(),
            list_marker_ranges: Vec::new(),
            monospace_anchors: HashSet::default(),
            subscription: None,
        }
    }

    /// 重复启用或接管克隆折叠时，先清掉本模块此前插入的零宽折叠。
    fn remove_hidden_markers(&mut self, editor: &mut Editor, cx: &mut Context<Editor>) {
        self.markers = SyntaxMarkers::default();
        self.heading_ranges.clear();
        self.code_ranges.clear();
        self.list_marker_ranges.clear();
        self.parsed_source = None;
        self.applied_doc_highlights_version = None;
        self.applied_signature = None;
        self.active = !self.applied_folds.is_empty() || self.active;
        self.apply(editor, cx);
    }

    fn refresh_without_window(&mut self, editor: &mut Editor, cx: &mut Context<Editor>) {
        let Some(parsed) = editor.shared_markdown_parse(cx) else {
            self.markers = SyntaxMarkers::default();
            self.parsed_source = None;
            self.parsed_version = None;
            self.applied_doc_highlights_version = None;
            self.applied_signature = None;
            self.is_reading = false;
            editor.display_map.update(cx, |map, cx| {
                let scales_changed =
                    map.set_markdown_heading_row_scales(HashMap::default(), true, cx);
                let mono_changed = map.set_markdown_monospace_rows(HashSet::default(), true, cx);
                scales_changed || mono_changed
            });
            self.heading_scale_anchors = HashMap::default();
            self.heading_ranges.clear();
            self.code_ranges.clear();
            self.list_marker_ranges.clear();
            self.monospace_anchors = HashSet::default();
            RichMarkdownSpans::clear_editor_styles(editor, cx);
            self.apply(editor, cx);
            return;
        };
        // 选区更新可能先于队列中的 Edited 事件，版本检查保证同步显示一致。
        if self.parsed_version.as_ref() != Some(&parsed.version) {
            let source = &parsed.source;
            let snapshot = self.buffer.read(cx).snapshot();
            self.markers =
                SyntaxMarkers::from_events_and_math(source, &parsed.events, &parsed.math);
            self.parsed_source = Some(Arc::clone(source));
            self.parsed_version = Some(parsed.version.clone());
            self.applied_signature = None;
            let mut row_scales = HashMap::default();
            let mut scale_anchors = HashMap::default();
            let mut heading_ranges = Vec::new();
            for heading in self.markers.headings() {
                heading_ranges.push((
                    snapshot.anchor_before(heading.range.start)
                        ..snapshot.anchor_after(heading.range.end),
                    heading.level,
                ));
                let start_row = snapshot.offset_to_point(heading.range.start).row;
                let end_row = snapshot.offset_to_point(heading.range.end).row;
                let scale = heading_scale(heading.level);
                if scale > 1.0 {
                    for row in start_row..=end_row {
                        row_scales.insert(row, scale);
                    }
                    scale_anchors.insert(snapshot.anchor_before(heading.range.start), scale);
                }
            }
            let mut monospace_rows = HashSet::default();
            let mut mono_anchors = HashSet::default();
            let mut code_ranges = Vec::new();
            for block in &self.markers.rich.code_blocks {
                code_ranges.push(
                    snapshot.anchor_before(block.full.start)..snapshot.anchor_after(block.full.end),
                );
                let start_row = snapshot.offset_to_point(block.full.start).row;
                let end_row = snapshot.offset_to_point(block.full.end).row;
                for row in start_row..=end_row {
                    monospace_rows.insert(row);
                }
                mono_anchors.insert(snapshot.anchor_before(block.full.start));
            }
            // 锚点集合不变＝纯行号平移（换行/增删行）：只更新行号键，不整篇 rewrap，
            // 编辑行的重排交给增量 sync；标题级别/数量/代码块变化才 rewrap。
            let scales_rewrap = scale_anchors != self.heading_scale_anchors;
            let mono_rewrap = mono_anchors != self.monospace_anchors;
            self.heading_scale_anchors = scale_anchors;
            let mut list_marker_ranges = Vec::new();
            for marker in &self.markers.list_markers {
                list_marker_ranges.push(
                    snapshot.anchor_before(marker.syntax.marker.start)
                        ..snapshot.anchor_after(marker.syntax.marker.end),
                );
            }
            self.heading_ranges = heading_ranges;
            self.code_ranges = code_ranges;
            self.list_marker_ranges = list_marker_ranges;
            self.monospace_anchors = mono_anchors;
            editor.display_map.update(cx, |map, cx| {
                map.set_markdown_heading_row_scales(row_scales, scales_rewrap, cx);
                map.set_markdown_monospace_rows(monospace_rows, mono_rewrap, cx);
            });
        }
        self.apply(editor, cx);
    }

    fn apply(&mut self, editor: &mut Editor, cx: &mut Context<Editor>) {
        let selections = if self.is_reading {
            Vec::new()
        } else {
            let snapshot = editor.display_snapshot(cx);
            // 显隐判断保留原文位置，避免隐藏标记先被显示坐标裁掉。
            editor
                .selections
                .all_unexpanded::<MultiBufferOffset>(&snapshot)
                .iter()
                .map(|selection| selection.start.0..selection.end.0)
                .collect::<Vec<_>>()
        };

        let markers_hidden: Vec<bool> = self
            .markers
            .markers()
            .iter()
            .map(|marker| should_hide(marker, &selections))
            .collect();
        let list_markers_hidden: Vec<bool> = self
            .markers
            .list_markers
            .iter()
            .map(|marker| should_hide(&marker.syntax, &selections))
            .collect();
        let rich_sig = if is_markdown_buffer(&self.buffer, cx) {
            self.markers.rich.reveal_signature(&selections, cx)
        } else {
            RichRevealSignature::default()
        };
        let next_signature = AppliedRevealSignature {
            version: self.parsed_version.clone(),
            is_reading: self.is_reading,
            markers_hidden,
            list_markers_hidden,
            rich: rich_sig,
        };
        if self.applied_signature.as_ref() == Some(&next_signature) {
            return;
        }

        let is_markdown = is_markdown_buffer(&self.buffer, cx);
        if is_markdown {
            if self.applied_doc_highlights_version.as_ref() != self.parsed_version.as_ref() {
                self.markers
                    .rich
                    .apply_document_highlights(editor, self.markers.headings(), cx);
                self.applied_doc_highlights_version = self.parsed_version.clone();
            }
            self.markers
                .rich
                .apply_selection_highlights(editor, &selections, cx);
        }

        let mut visible: Vec<Range<usize>> = Vec::new();
        for (marker, &hidden) in self
            .markers
            .markers()
            .iter()
            .zip(next_signature.markers_hidden.iter())
        {
            if !hidden || marker.marker.is_empty() {
                continue;
            }
            if let Some(previous) = visible.last_mut()
                && marker.marker.start <= previous.end
            {
                previous.end = previous.end.max(marker.marker.end);
            } else {
                visible.push(marker.marker.clone());
            }
        }

        let mut desired = visible
            .into_iter()
            .map(|range| {
                hidden_syntax_fold(range, FoldKindKey::HiddenSyntax, TypeId::of::<HiddenMarkerFold>())
            })
            .chain(self.markers.heading_prefixes.iter().cloned().map(|range| {
                hidden_syntax_fold(range, FoldKindKey::HeadingPrefix, TypeId::of::<HiddenHeadingPrefixFold>())
            }))
            .collect::<Vec<_>>();
        desired.extend(
            self.markers
                .list_markers
                .iter()
                .zip(next_signature.list_markers_hidden.iter())
                .filter_map(|(marker, &hidden)| hidden.then(|| marker.desired_fold()).flatten()),
        );
        if is_markdown {
            self.markers.rich.collect_creases(
                self.parsed_source.as_deref(),
                editor,
                &selections,
                TypeId::of::<HiddenMarkerFold>(),
                &mut desired,
                cx,
            );
        }

        desired.sort_by_key(|fold| (fold.range.start, fold.range.end));
        let mut non_overlapping: Vec<DesiredFold> = Vec::with_capacity(desired.len());
        let mut prev_end = 0usize;
        for fold in desired {
            if !fold.range.is_empty() && fold.range.start >= prev_end {
                prev_end = fold.range.end;
                non_overlapping.push(fold);
            }
        }
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let mut to_remove: Vec<Range<MultiBufferOffset>> = Vec::new();
        let mut heading_prefixes_to_remove = Vec::new();
        let mut to_add: Vec<Crease<MultiBufferOffset>> = Vec::new();
        let mut next_applied_folds: Vec<AppliedFold> = Vec::with_capacity(non_overlapping.len());

        if non_overlapping.is_empty() {
            if self.active {
                to_remove.push(MultiBufferOffset(0)..MultiBufferOffset(snapshot.len().0));
                heading_prefixes_to_remove.push(MultiBufferOffset(0)..MultiBufferOffset(snapshot.len().0));
            }
        } else {
            let mut mark_for_removal = |range: &Range<usize>, kind: &FoldKindKey| {
                let ranges = if *kind == FoldKindKey::HeadingPrefix {
                    &mut heading_prefixes_to_remove
                } else {
                    &mut to_remove
                };
                ranges.push(MultiBufferOffset(range.start)..MultiBufferOffset(range.end));
            };
            let mut prev_resolved: Vec<(Range<usize>, AppliedFold)> =
                Vec::with_capacity(self.applied_folds.len());
            for fold in std::mem::take(&mut self.applied_folds) {
                let start = fold.range.start.to_offset(&snapshot).0;
                let end = fold.range.end.to_offset(&snapshot).0;
                if start < end {
                    prev_resolved.push((start..end, fold));
                }
            }
            prev_resolved.sort_by_key(|(range, _)| (range.start, range.end));

            // Mark any folds whose edited offsets became overlapping as un-keepable so
            // removing one can never remove an adjacent kept fold.
            let mut prev_overlaps = vec![false; prev_resolved.len()];
            for i in 1..prev_resolved.len() {
                if prev_resolved[i - 1].0.end > prev_resolved[i].0.start {
                    prev_overlaps[i - 1] = true;
                    prev_overlaps[i] = true;
                }
            }

            let mut p = 0usize;
            let mut q = 0usize;
            while p < prev_resolved.len() && q < non_overlapping.len() {
                let (pr, pf) = &prev_resolved[p];
                let d = &non_overlapping[q];
                if !prev_overlaps[p] && *pr == d.range && pf.kind == d.kind {
                    next_applied_folds.push(pf.clone());
                    p += 1;
                    q += 1;
                } else if (pr.start, pr.end) <= (d.range.start, d.range.end) {
                    mark_for_removal(pr, &pf.kind);
                    p += 1;
                } else {
                    next_applied_folds.push(AppliedFold {
                        range: snapshot.anchor_after(MultiBufferOffset(d.range.start))
                            ..snapshot.anchor_before(MultiBufferOffset(d.range.end)),
                        kind: d.kind.clone(),
                    });
                    to_add.push(non_overlapping[q].crease.clone());
                    q += 1;
                }
            }
            while p < prev_resolved.len() {
                let (pr, pf) = &prev_resolved[p];
                mark_for_removal(pr, &pf.kind);
                p += 1;
            }
            while q < non_overlapping.len() {
                let d = &non_overlapping[q];
                next_applied_folds.push(AppliedFold {
                    range: snapshot.anchor_after(MultiBufferOffset(d.range.start))
                        ..snapshot.anchor_before(MultiBufferOffset(d.range.end)),
                    kind: d.kind.clone(),
                });
                to_add.push(d.crease.clone());
                q += 1;
            }
        }

        if !to_remove.is_empty() {
            editor.display_map.update(cx, |map, cx| {
                map.remove_folds_with_type(to_remove, TypeId::of::<HiddenMarkerFold>(), cx)
            });
        }
        if !heading_prefixes_to_remove.is_empty() {
            editor.display_map.update(cx, |map, cx| {
                map.remove_folds_with_type(heading_prefixes_to_remove, TypeId::of::<HiddenHeadingPrefixFold>(), cx)
            });
        }

        if !to_add.is_empty() {
            editor.display_map.update(cx, |map, cx| {
                map.fold(to_add, cx);
            });
        }
        self.applied_folds = next_applied_folds;
        self.active = !self.applied_folds.is_empty();
        self.applied_signature = Some(next_signature);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use language::{Language, LanguageConfig};
    use multi_buffer::MultiBuffer;
    use std::sync::Arc;

    fn markers_for(source: &str) -> Vec<Range<usize>> {
        let events = markdown::parser::parse_markdown_events(source);
        let markers = SyntaxMarkers::from_events(source, &events);
        let mut ranges = markers
            .ranges()
            .chain(
                markers
                    .list_markers
                    .iter()
                    .map(|marker| &marker.syntax.marker),
            )
            .cloned()
            .collect::<Vec<_>>();
        ranges.sort_unstable_by_key(|range| range.start);
        ranges
    }

    fn markdown_language() -> Arc<Language> {
        Arc::new(Language::new(
            LanguageConfig {
                name: "Markdown".into(),
                ..LanguageConfig::default()
            },
            None,
        ))
    }

    fn build_markdown_editor<'a>(
        source: &str,
        cx: &'a mut TestAppContext,
    ) -> (gpui::Entity<crate::Editor>, &'a mut gpui::VisualTestContext) {
        let language = markdown_language();
        let buffer = cx.update(|cx| {
            let buffer = cx.new(|cx| {
                let mut buffer = language::Buffer::local(source, cx);
                buffer.set_language(Some(language), cx);
                buffer
            });
            cx.new(|cx| MultiBuffer::singleton(buffer, cx))
        });
        cx.add_window_view(|window, cx| crate::test::build_editor(buffer, window, cx))
    }

    #[gpui::test]
    fn cursor_inside_emphasis_keeps_rendering(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Title\n\n**bold**\n";
        let (editor, cx) = build_markdown_editor(source, cx);

        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            // 初始光标在字节 0，正落在标题内，所以标题前缀此刻必须可见。
            assert_eq!(editor.display_text(cx), "# Title\n\nbold\n");

            editor.change_selections(Default::default(), window, cx, |selections| {
                let title = MultiBufferOffset(4);
                selections.select_ranges([title..title]);
            });
            assert_eq!(editor.display_text(cx), "Title\n\nbold\n");

            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(13)..MultiBufferOffset(13)])
            });
            assert_eq!(editor.display_text(cx), "Title\n\nbold\n");
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(10)..MultiBufferOffset(10)])
            });
            assert_eq!(editor.display_text(cx), "Title\n\n**bold\n");
            assert_eq!(editor.text(cx), source);
        });
    }

    /// 正文以 `--` 开头时，不能把正文一起当成列表前缀隐藏。
    #[test]
    fn list_prefix_does_not_swallow_dashes_in_body() {
        assert_eq!(markers_for("- --foo\n"), vec![0..2]);
        assert_eq!(markers_for("- **a**\n"), vec![0..2, 2..4, 5..7]);
        assert_eq!(markers_for("- [ ] task\n"), vec![0..2]);
        assert_eq!(markers_for("1. first\n"), vec![0..3]);
    }

    /// 没有合法标记的文本不应被识别为列表项。
    #[test]
    fn non_list_prefixes_are_rejected() {
        assert_eq!(list_marker_parts("-foo"), None);
        assert_eq!(list_marker_parts("--"), None);
        assert_eq!(list_marker_parts("plain"), None);
        // Obsidian 语义：裸标记（未敲空格）是普通文本，不渲染成列表。
        assert_eq!(list_marker_parts("-"), None);
        assert_eq!(list_marker_parts("*"), None);
        assert_eq!(list_marker_parts("1."), None);
        assert_eq!(list_marker_parts("-\nfoo"), None);
        assert_eq!(list_marker_parts("- "), Some((2, None)));
        assert_eq!(list_marker_parts("1. "), Some((3, None)));
    }

    /// 裸标记不生成折叠标记。
    #[test]
    fn bare_markers_are_not_folded() {
        assert!(markers_for("-").is_empty());
        assert!(markers_for("1.").is_empty());
    }

    /// 有序列表标签忠实于源码序号，不用计数器重编号。
    #[test]
    fn ordered_labels_follow_source_numbers() {
        let source = "1. a\n3. b\n";
        let events = markdown::parser::parse_markdown_events(source);
        let markers = SyntaxMarkers::from_events(source, &events);
        let labels = markers
            .list_markers
            .iter()
            .map(|marker| marker.label.to_string())
            .collect::<Vec<_>>();
        assert_eq!(labels, vec!["1. ".to_string(), "3. ".to_string()]);
    }

    /// 整段选中时，被选中结构里的定界符必须显示，否则用户看不到也复制不到。
    #[gpui::test]
    fn selecting_whole_structure_reveals_markers(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Title\n\n**bold**\n";
        let (editor, cx) = build_markdown_editor(source, cx);

        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);

            // 选中整个加粗结构（9..17 覆盖 `**bold**`）。
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(9)..MultiBufferOffset(17)])
            });

            assert_eq!(editor.display_text(cx), "Title\n\n**bold**\n");
        });
    }

    /// 编辑缓冲区后，订阅应当触发真正的重算，而不只是重绘。
    #[gpui::test]
    fn editing_buffer_reparses_markers(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Title\n\nplain\n";
        let (editor, cx) = build_markdown_editor(source, cx);

        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(0)])
            });
            assert_eq!(editor.display_text(cx), "# Title\n\nplain\n");

            // 在 `plain` 后面（字节 14，行内位置）插入新的强调结构，
            // 使 `**new**` 成为该段落的一部分。
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(14)..MultiBufferOffset(14)])
            });
            editor.insert(" **new**", window, cx);
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(0)])
            });

            // 重新解析后，新插入结构的定界符应被隐藏。
            assert_eq!(editor.display_text(cx), "# Title\n\nplain new\n");
        });
        cx.run_until_parked();
    }

    /// 核心集成断言：折叠后显示文本少了标记，但缓冲区原文一字未改。
    #[gpui::test]
    fn hidden_markers_change_display_but_not_buffer(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Title\n\ntext with **bold** here\n";
        let language = markdown_language();
        let buffer = cx.update(|cx| {
            let buffer = cx.new(|cx| {
                let mut buffer = language::Buffer::local(source, cx);
                buffer.set_language(Some(language), cx);
                buffer
            });
            cx.new(|cx| MultiBuffer::singleton(buffer, cx))
        });
        let editor =
            cx.add_window(|window, cx| crate::test::build_editor(buffer.clone(), window, cx));

        editor
            .update(cx, |editor, _, cx| {
                let events = markdown::parser::parse_markdown_events(source);
                let markers = SyntaxMarkers::from_events(source, &events);
                let ranges: Vec<_> = markers.ranges().cloned().collect();
                assert_eq!(ranges, vec![0..2, 19..21, 25..27]);

                let creases = creases_for_hidden_markers(&ranges);
                editor
                    .display_map
                    .update(cx, |map, cx| map.fold(creases, cx));

                assert_eq!(editor.display_text(cx), "Title\n\ntext with bold here\n");
            })
            .expect("test window is open");

        let buffer_text = buffer.update(cx, |buffer, cx| {
            buffer.as_singleton().expect("singleton").read(cx).text()
        });
        assert_eq!(buffer_text, source);
    }

    #[test]
    fn heading_prefix_is_hidden() {
        assert_eq!(markers_for("# Title\n"), vec![0..2]);
    }

    #[test]
    fn heading_spans_carry_levels_and_full_ranges() {
        let source = "# 一级\n\n正文\n\n### 三级\n";
        let events = markdown::parser::parse_markdown_events(source);
        let markers = SyntaxMarkers::from_events(source, &events);
        let headings = markers.headings();
        assert_eq!(headings.len(), 2);
        assert_eq!(headings[0].level, 1);
        assert_eq!(&source[headings[0].range.clone()], "# 一级");
        assert_eq!(headings[1].level, 3);
        assert_eq!(&source[headings[1].range.clone()], "### 三级");
    }

    #[test]
    fn strong_delimiters_are_hidden() {
        let source = "a **bold** b\n";
        assert_eq!(markers_for(source), vec![2..4, 8..10]);
    }

    #[test]
    fn emphasis_delimiters_are_hidden() {
        let source = "*em* and `code`\n";
        // 行内代码反引号不再作为独立隐藏标记，由等宽胶囊折叠整体处理。
        assert_eq!(markers_for(source), vec![0..1, 3..4]);
    }

    #[gpui::test]
    fn list_previews_show_ordinals_and_preserve_source(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source =
            "1. 第一\n2. 第二\n\n4) 外层\n   1. 内层\n   1. 续项\n1) 下一项\n\n- --正文\n\n结束\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let end = MultiBufferOffset(source.len());
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([end..end]);
            });
            // 序号与定界符忠实于源码（Obsidian live preview），不重编号、不改 `1)`/`4)`。
            assert_eq!(
                editor.display_text(cx),
                "1. 第一\n2. 第二\n\n4) 外层\n   1. 内层\n   1. 续项\n1) 下一项\n\n• --正文\n\n结束\n",
            );
            let item = MultiBufferOffset(source.find("下一项").expect("list item"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([item..item]);
            });
            assert!(editor.display_text(cx).contains("\n1) 下一项\n"));

            let prefix = MultiBufferOffset(source.find("1) 下一项").expect("list prefix"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([prefix..prefix]);
            });
            assert!(editor.display_text(cx).contains("\n1) 下一项\n"));
            assert_eq!(editor.text(cx), source);
        });
    }

    #[test]
    fn cursor_inside_structure_reveals_markers() {
        let marker = SyntaxMarker {
            marker: 9..11,
            caret_range: 9..17,
            structure: 9..17,
        };
        assert!(!should_hide(&marker, &[13..13]));
        assert!(should_hide(&marker, &[30..30]));
        assert!(!should_hide(&marker, &[0..20]));
        assert!(should_hide(&marker, &[0..9, 17..20]));
    }

    #[gpui::test]
    fn edited_event_refreshes_without_selection_change(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let (editor, cx) = build_markdown_editor("# Title\n\nplain\n", cx);
        let buffer = editor.update_in(cx, |editor, _, cx| {
            editor.enable_markdown_reveal(cx);
            editor.buffer.read(cx).as_singleton().expect("singleton")
        });
        buffer.update(cx, |buffer, cx| buffer.edit([(9..14, "**b**")], None, cx));
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, cx| {
            assert_eq!(editor.display_text(cx), "# Title\n\nb\n");
            assert_eq!(editor.text(cx), "# Title\n\n**b**\n");
        });
    }

    #[gpui::test]
    fn switching_language_clears_and_restores_markers(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Title\n\n**bold**\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        let buffer = editor.update_in(cx, |editor, _, cx| {
            editor.enable_markdown_reveal(cx);
            assert_eq!(editor.display_text(cx), "# Title\n\nbold\n");
            editor.buffer.read(cx).as_singleton().expect("singleton")
        });
        buffer.update(cx, |buffer, cx| buffer.set_language(None, cx));
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, cx| {
            assert_eq!(editor.display_text(cx), source)
        });
        buffer.update(cx, |buffer, cx| {
            buffer.set_language(Some(markdown_language()), cx)
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, cx| {
            assert_eq!(editor.display_text(cx), "# Title\n\nbold\n");
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn selection_enclosing_structure_reveals_all_delimiters(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "before **bold** after\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            assert_eq!(editor.display_text(cx), "before bold after\n");
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(source.len())]);
            });
            assert_eq!(editor.display_text(cx), source);
        });
    }

    #[gpui::test]
    fn nested_emphasis_preserves_body_and_source(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Title\n\n***bold*** ___bold___ **_bold_**\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, _, cx| {
            editor.enable_markdown_reveal(cx);
            assert_eq!(editor.display_text(cx), "# Title\n\nbold bold bold\n");
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn task_checkbox_click_and_action_roundtrip_with_undo(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "- [ ] first\n- [x] second\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            // Cursor starts at 0 (inside `- [ ] first`? No, checkbox marker is at 2..5)
            // Move cursor to line 2 end so line 1 checkbox marker is folded, then toggle via anchor.
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([
                    MultiBufferOffset(source.len())..MultiBufferOffset(source.len())
                ]);
            });
            let anchor = editor
                .buffer
                .read(cx)
                .snapshot(cx)
                .anchor_before(MultiBufferOffset(2));
            editor.toggle_task_checkbox_at(anchor, window, cx);
            assert_eq!(editor.text(cx), "- [x] first\n- [x] second\n");

            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(0)]);
            });
            editor.toggle_markdown_task_checkbox(&crate::ToggleTaskCheckbox, window, cx);
            assert_eq!(editor.text(cx), source);

            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), "- [x] first\n- [x] second\n");
            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn highlight_link_wikilink_and_callout_reveal_and_preserve_source(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "==marked== [label](https://a.test) [[target|alias]]\n\n> [!WARNING] Heads up\n> body\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let tail = source.len();
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
            });
            let displayed = editor.display_text(cx);
            assert!(displayed.contains("marked"));
            assert!(!displayed.contains("=="));
            assert!(displayed.contains("label"));
            assert!(!displayed.contains("https://a.test"));
            assert!(displayed.contains("alias"));
            assert!(!displayed.contains("target|"));
            assert!(displayed.contains("⋯ Heads up\nbody\n"));
            assert_eq!(editor.text(cx), source);

            let body = MultiBufferOffset(source.find("body").expect("callout body"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([body..body]);
            });
            assert!(editor.display_text(cx).contains("⋯ Heads up\nbody\n"));

            let head = MultiBufferOffset(source.find("Heads up").expect("callout heading"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([head..head]);
            });
            assert!(editor.display_text(cx).contains("⋯ Heads up\nbody\n"));

            let badge = MultiBufferOffset(source.find("WARNING").expect("callout marker"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([badge..badge]);
            });
            assert!(
                editor
                    .display_text(cx)
                    .contains("> [!WARNING] Heads up\nbody\n")
            );

            // Cursor inside `[label](https://a.test)` reveals raw URL syntax
            let link_pos = source.find("label").expect("link");
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections
                    .select_ranges([MultiBufferOffset(link_pos)..MultiBufferOffset(link_pos)]);
            });
            assert!(editor.display_text(cx).contains("[label](https://a.test)"));
        });
    }

    #[gpui::test]
    fn inline_math_renders_svg_and_invalid_latex_stays_recoverable(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "Value $x^2 + 1$ and $\\frac$ end\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let tail = source.len();
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
            });
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, cx| {
            assert!(matches!(
                editor.math_state_for("x^2 + 1", false, cx),
                crate::markdown_math::MathCacheState::Ready { .. }
            ));
            assert!(matches!(
                editor.math_state_for("\\frac", false, cx),
                crate::markdown_math::MathCacheState::Failed(_)
            ));
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn heading_row_height_hit_testing_and_ime_bounds(cx: &mut TestAppContext) {
        use gpui::{EntityInputHandler as _, Pixels, div, point, prelude::*, px, size};
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Heading 1\n## Heading 2\nbody text\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, _, cx| {
            editor.enable_markdown_reveal(cx);
        });
        cx.draw(Default::default(), size(px(640.), px(400.)), |_, _| {
            div().size_full().child(editor.clone())
        });
        editor.update_in(cx, |editor, window, cx| {
            let pos_map = editor
                .last_position_map
                .as_ref()
                .expect("position map populated after draw")
                .clone();
            let h1_height = pos_map.row_geometry.height_for_row(DisplayRow(0));
            let h2_height = pos_map.row_geometry.height_for_row(DisplayRow(1));
            let body_height = pos_map.row_geometry.height_for_row(DisplayRow(2));
            assert!(
                h1_height > h2_height,
                "H1 height ({h1_height:?}) must exceed H2 ({h2_height:?})"
            );
            assert!(
                h2_height > body_height,
                "H2 height ({h2_height:?}) must exceed body ({body_height:?})"
            );

            let body_top = pos_map.row_geometry.y_for_row(DisplayRow(2));
            assert_eq!(body_top, h1_height + h2_height);

            // Clicking inside row 2 below the tall headings maps back to DisplayRow(2).
            let click_point =
                pos_map.text_hitbox.origin + point(px(12.), body_top + body_height / 2.);
            let hit = pos_map.point_for_position(click_point);
            assert_eq!(hit.exact_unclipped.row(), DisplayRow(2));

            // IME candidate rect on the body row sits below H1+H2, while on H1 has H1 height.
            let elem_bounds = editor.last_bounds.expect("bounds");
            let h1_utf16 = source.find("Heading 1").unwrap();
            let body_utf16 = source.find("body text").unwrap();
            let h1_rect = editor
                .bounds_for_range(h1_utf16..h1_utf16, elem_bounds, window, cx)
                .expect("h1 ime rect");
            let body_rect = editor
                .bounds_for_range(body_utf16..body_utf16, elem_bounds, window, cx)
                .expect("body ime rect");
            assert_eq!(h1_rect.size.height, h1_height);
            assert_eq!(body_rect.size.height, body_height);
            assert!(
                body_rect.origin.y
                    >= elem_bounds.origin.y + h1_height + h2_height - Pixels::from(0.5)
            );
        });
    }

    #[gpui::test]
    fn heading_soft_wraps_earlier_when_scaled(cx: &mut TestAppContext) {
        use gpui::{div, prelude::*, px, size};
        crate::editor_tests::init_test(cx, |settings| {
            settings.defaults.soft_wrap = Some(language::language_settings::SoftWrap::EditorWidth);
        });
        let repeated = "word ".repeat(40);
        let source = format!("# {repeated}\n{repeated}\n");
        let (editor, cx) = build_markdown_editor(&source, cx);
        editor.update_in(cx, |editor, _, cx| {
            editor.set_soft_wrap_mode(language::language_settings::SoftWrap::EditorWidth, cx);
            editor.enable_markdown_reveal(cx);
        });
        cx.draw(Default::default(), size(px(220.), px(300.)), |_, _| {
            div().w(px(220.)).h(px(300.)).child(editor.clone())
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, window, cx| {
            let snapshot = editor.snapshot(window, cx);
            let h1_end_row = snapshot
                .point_to_display_point(language::Point::new(0, repeated.len() as u32), Bias::Left)
                .row();
            let body_start_row = snapshot
                .point_to_display_point(language::Point::new(1, 0), Bias::Left)
                .row();
            let body_end_row = snapshot
                .point_to_display_point(language::Point::new(1, repeated.len() as u32), Bias::Left)
                .row();
            let h1_display_rows = h1_end_row.0 + 1;
            let body_display_rows = body_end_row.0 - body_start_row.0 + 1;
            assert!(
                h1_display_rows > body_display_rows,
                "scaled H1 should wrap into more display rows ({h1_display_rows}) than same-length body ({body_display_rows})"
            );
        });
    }

    #[gpui::test]
    fn inline_code_blockquote_and_done_task_preserve_source(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "Use `let x = 1` here\n\n> quoted line\n\n- [x] finished task\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let tail = source.len();
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
            });
            let display = editor.display_text(cx);
            // 胶囊折叠的 collapsed_text 等于含反引号原文，保证复制/往返一致。
            assert!(display.contains("`let x = 1`"));
            assert!(display.contains("quoted line"));
            assert!(!display.contains("> quoted"));
            assert!(display.contains("finished task"));
            assert_eq!(editor.text(cx), source);

            let reveal = editor.markdown_reveal.as_ref().expect("reveal");
            assert_eq!(reveal.markers.rich.inline_codes.len(), 1);
            assert_eq!(
                &source[reveal.markers.rich.inline_codes[0].clone()],
                "`let x = 1`"
            );
            assert_eq!(reveal.markers.rich.blockquotes.len(), 1);
            assert_eq!(reveal.markers.rich.checkboxes.len(), 1);
            assert!(reveal.markers.rich.checkboxes[0].checked);
            assert_eq!(
                &source[reveal.markers.rich.checkboxes[0].line_rest.clone()],
                "finished task"
            );
        });
    }

    #[gpui::test]
    fn nested_list_indentation_task_and_non_touched_link_stay_stable(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source =
            "  - [ ] 任务 [链接一](https://one.test) 和 [链接二](https://two.test)\n正文\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let tail = source.len();
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
            });
            assert_eq!(editor.display_text(cx), "  ⋯ 任务 链接一 和 链接二\n正文\n");

            // Editing task body keeps leading indentation, checkbox, and both links folded.
            let body = MultiBufferOffset(source.find("任务").expect("task body"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([body..body]);
            });
            assert_eq!(editor.display_text(cx), "  ⋯ 任务 链接一 和 链接二\n正文\n");

            // Entering the `[ ]` marker reveals `- [ ]` together while preserving indentation and links.
            let checkbox = MultiBufferOffset(source.find('[').expect("checkbox"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([checkbox..checkbox]);
            });
            assert_eq!(
                editor.display_text(cx),
                "  - [ ] 任务 链接一 和 链接二\n正文\n"
            );

            // Entering only the first link reveals it while leaving task checkbox and second link folded.
            let link_one = MultiBufferOffset(source.find("链接一").expect("first link"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([link_one..link_one]);
            });
            assert_eq!(
                editor.display_text(cx),
                "  ⋯ 任务 [链接一](https://one.test) 和 链接二\n正文\n"
            );
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn blockquote_reveals_only_cursor_line_and_keeps_left_bar(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "> 第一行\n> 第二行\n\n普通正文\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let tail = source.len();
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
            });
            assert_eq!(editor.display_text(cx), "第一行\n第二行\n\n普通正文\n");

            let line2 = MultiBufferOffset(source.find("第二行").expect("line 2"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([line2..line2]);
            });
            assert_eq!(editor.display_text(cx), "第一行\n第二行\n\n普通正文\n");
            let prefix = MultiBufferOffset(line2.0 - 2);
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([prefix..prefix]);
            });
            assert_eq!(editor.display_text(cx), "第一行\n> 第二行\n\n普通正文\n");

            let snapshot = editor.snapshot(window, cx);
            let highlights = editor.highlighted_display_rows_in_range(
                crate::Anchor::Min..crate::Anchor::Max,
                DisplayRow(0)..DisplayRow(3),
                &snapshot.display_snapshot,
                cx,
            );
            assert!(
                highlights
                    .get(&DisplayRow(0))
                    .and_then(|h| h.left_bar)
                    .is_some()
            );
            assert!(
                highlights
                    .get(&DisplayRow(1))
                    .and_then(|h| h.left_bar)
                    .is_some()
            );
            assert!(!highlights.contains_key(&DisplayRow(3)));
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn fenced_code_block_stays_in_place_with_monospace_and_fence_reveal(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "普通正文\n\n```rust\nlet x = 1;\n```\n\n结尾\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let tail = source.len();
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
            });
            assert_eq!(
                editor.display_text(cx),
                "普通正文\n\nrust\nlet x = 1;\n\n\n结尾\n"
            );

            // Cursor on code body keeps fences folded, monospace font active, and card background painted.
            let body = MultiBufferOffset(source.find("let x = 1;").expect("code body"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([body..body]);
            });
            assert_eq!(
                editor.display_text(cx),
                "普通正文\n\nrust\nlet x = 1;\n\n\n结尾\n"
            );
            let snapshot = editor.snapshot(window, cx);
            let ranges = editor.markdown_frame_ranges(cx);
            assert!(!editor.markdown_is_row_monospace(DisplayRow(0), &snapshot, cx, &ranges));
            assert!(editor.markdown_is_row_monospace(DisplayRow(2), &snapshot, cx, &ranges));
            assert!(editor.markdown_is_row_monospace(DisplayRow(3), &snapshot, cx, &ranges));
            assert!(editor.markdown_is_row_monospace(DisplayRow(4), &snapshot, cx, &ranges));
            let style = editor.style(cx).clone();
            assert!(style.code_text.is_some());

            // Cursor on opening fence reveals only opening fence; cursor on closing fence reveals closing fence.
            let open = MultiBufferOffset(source.find("```rust").expect("open fence"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([open..open]);
            });
            assert_eq!(
                editor.display_text(cx),
                "普通正文\n\n```rust\nlet x = 1;\n\n\n结尾\n"
            );

            let close = MultiBufferOffset(source.rfind("```").expect("close fence"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([close..close]);
            });
            assert_eq!(
                editor.display_text(cx),
                "普通正文\n\nrust\nlet x = 1;\n```\n\n结尾\n"
            );
            editor.copy_markdown_code_block(0, "let x = 1;".to_string(), cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("let x = 1;".to_string())
            );
            assert_eq!(editor.text(cx), source);
        });
    }

    #[test]
    fn bare_hashes_do_not_create_heading_styles() {
        let source = "#\n##\n#tag\n\n# Heading\n";
        let events = markdown::parser::parse_markdown_events_with_metadata(source);
        let syntax = SyntaxMarkers::from_events(source, &events);
        assert_eq!(syntax.headings().len(), 1);
        assert_eq!(&source[syntax.headings()[0].range.clone()], "# Heading");
    }

    #[gpui::test]
    fn typing_code_fence_preserves_language_and_places_caret_in_code(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let (editor, cx) = build_markdown_editor("", cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.set_markdown_edit_mode(crate::MarkdownEditMode::LivePreview, window, cx);
            for text in ["`", "`", "`", "c", "p", "p"] {
                editor.handle_input(text, window, cx);
                let display = editor.display_snapshot(cx);
                assert!(
                    editor
                        .selections
                        .newest::<MultiBufferOffset>(&display)
                        .is_empty()
                );
            }
            editor.newline(&crate::Newline, window, cx);
            assert_eq!(editor.text(cx), "```cpp\n\n```");
            editor.handle_input("int n = 1;", window, cx);
            assert_eq!(editor.text(cx), "```cpp\nint n = 1;\n```");
            assert_eq!(editor.display_text(cx), "cpp\nint n = 1;\n");

            let display = editor.display_snapshot(cx);
            let anchor = display
                .buffer_snapshot()
                .anchor_before(MultiBufferOffset(0));
            editor.copy_markdown_code_block_at(anchor, cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("int n = 1;"),
            );
        });
    }

    #[test]
    fn heading_scale_gradient() {
        assert_eq!(heading_scale(1), 1.80);
        assert_eq!(heading_scale(2), 1.50);
        assert_eq!(heading_scale(3), 1.25);
        assert_eq!(heading_scale(4), 1.10);
        assert_eq!(heading_scale(5), 1.0);
        assert_eq!(heading_scale(6), 1.0);
    }

    #[test]
    fn callout_categories_classify_kinds() {
        use crate::markdown_rich::{CalloutCategory, RichMarkdownSpans};
        let source =
            "> [!tip] T\n\n> [!warning] W\n\n> [!danger] D\n\n> [!quote] Q\n\n> [!note] N\n";
        let events = markdown::parser::parse_markdown_events_with_metadata(source);
        let spans = RichMarkdownSpans::extract(source, &events, &[]);
        let categories: Vec<_> = spans
            .callouts
            .iter()
            .map(|callout| callout.category)
            .collect();
        assert_eq!(
            categories,
            vec![
                CalloutCategory::Tip,
                CalloutCategory::Warning,
                CalloutCategory::Danger,
                CalloutCategory::Quote,
                CalloutCategory::Info,
            ]
        );
    }

    #[test]
    fn ordered_list_marker_uses_its_shaped_width() {
        let marker = ListMarker {
            syntax: SyntaxMarker {
                marker: 0..3,
                caret_range: 0..3,
                structure: 0..3,
            },
            label: "10. ".into(),
            is_ordered: true,
        };
        let fold = marker.desired_fold().expect("fold");
        let Crease::Inline { placeholder, .. } = &fold.crease else {
            panic!("expected an inline list marker");
        };
        assert_eq!(placeholder.collapsed_text.as_deref(), Some("10. "));
        assert!(placeholder.constrain_width);
        assert!(matches!(fold.kind, FoldKindKey::ListMarker(_)));
    }

    #[gpui::test]
    fn inline_code_fold_roundtrip_preserves_source(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "Use `let x = 1` here\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let tail = source.len();
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
            });
            let collapsed = editor
                .markdown_reveal
                .as_ref()
                .expect("reveal")
                .applied_folds
                .iter()
                .find_map(|fold| match &fold.kind {
                    FoldKindKey::InlineCode { text } => Some(text.clone()),
                    _ => None,
                })
                .expect("inline code fold applied");
            assert_eq!(collapsed, "`let x = 1`");
            assert_eq!(editor.text(cx), source);

            // 选区进入代码 span 即展开源码，折叠消失而原文不变。
            let inside = MultiBufferOffset(source.find("let x").expect("code body"));
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([inside..inside]);
            });
            let reveal = editor.markdown_reveal.as_ref().expect("reveal");
            assert!(
                !reveal
                    .applied_folds
                    .iter()
                    .any(|fold| matches!(fold.kind, FoldKindKey::InlineCode { .. }))
            );
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn markdown_heading_layout_stays_anchored_during_ime(cx: &mut TestAppContext) {
        use crate::ToDisplayPoint as _;
        use gpui::EntityInputHandler as _;

        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Top\n\nbody\n\n## Lower\n\n```rust\nfn main() {}\n```\n\n###### Last\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let caret = MultiBufferOffset(source.find("body").expect("body") + 4);
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([caret..caret]);
            });
            for composed in ["zhongwen", "lianxushuruzhongwenshurufa"] {
                editor.replace_and_mark_text_in_range(None, composed, None, window, cx);
                assert!(editor.marked_text_ranges(cx).is_some());
                let text = editor.text(cx);
                let snapshot = editor.snapshot(window, cx);
                let ranges = editor.markdown_frame_ranges(cx);
                for (heading, level) in [("## Lower", 2), ("###### Last", 6)] {
                    let offset = MultiBufferOffset(text.find(heading).expect("heading"));
                    let row = offset.to_display_point(&snapshot.display_snapshot).row();
                    let infos: Vec<_> = snapshot.row_infos(row).take(1).collect();
                    assert_eq!(
                        editor.markdown_heading_scale_for_row(row, &snapshot, cx, &ranges),
                        heading_scale(level),
                    );
                    assert_eq!(
                        editor.markdown_heading_row_scales(row, &infos, &snapshot, cx),
                        [heading_scale(level)],
                    );
                    assert_eq!(
                        editor.markdown_row_classes(row, &infos, &snapshot, cx).rows[0]
                            .heading_level,
                        Some(level),
                    );
                }
                for offset in [
                    text.find("fn main").expect("code body"),
                    text.rfind("```").expect("closing fence"),
                ] {
                    let row = MultiBufferOffset(offset)
                        .to_display_point(&snapshot.display_snapshot)
                        .row();
                    let infos: Vec<_> = snapshot.row_infos(row).take(1).collect();
                    assert_eq!(
                        editor.markdown_monospace_rows(&infos, cx, &ranges),
                        [true],
                    );
                }
            }
            editor.replace_text_in_range(None, "中文", window, cx);
            editor.finalize_last_transaction(cx);
            let committed = source.replace("body", "body中文");
            assert_eq!(editor.text(cx), committed);
            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), source);
            editor.redo(&crate::Redo, window, cx);
            assert_eq!(editor.text(cx), committed);
        });
    }

    #[gpui::test]
    fn markdown_heading_range_includes_ime_at_document_end(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;

        crate::editor_tests::init_test(cx, |_| {});
        let source = "# 标题";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let caret = MultiBufferOffset(source.len());
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([caret..caret]);
            });
            editor.replace_and_mark_text_in_range(None, "zhongwenshurufa", None, window, cx);
            let headings = editor.markdown_heading_spans(cx);
            assert_eq!(headings.len(), 1);
            assert_eq!(headings[0].range, 0..editor.text(cx).len());
            assert_eq!(headings[0].level, 1);
            editor.replace_text_in_range(None, "中文输入法", window, cx);
            let headings = editor.markdown_heading_spans(cx);
            assert_eq!(headings[0].range, 0..editor.text(cx).len());
            assert_eq!(editor.text(cx), "# 标题中文输入法");
        });
    }

    #[gpui::test]
    fn heading_weight_highlight_applied_per_level(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# H1\n\n###### H6\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, _, cx| {
            editor.enable_markdown_reveal(cx);
            let map = editor.display_map.read(cx);
            let (h1_style, _) = map
                .text_highlights(crate::display_map::HighlightKey::MarkdownHeadingWeight(1))
                .expect("H1 weight highlight");
            assert_eq!(h1_style.font_weight, Some(gpui::FontWeight::BOLD));
            let (h6_style, _) = map
                .text_highlights(crate::display_map::HighlightKey::MarkdownHeadingWeight(6))
                .expect("H6 weight highlight");
            assert_eq!(h6_style.font_weight, Some(gpui::FontWeight::SEMIBOLD));
            assert!(h6_style.color.is_some());
        });
    }

    #[gpui::test]
    fn markdown_row_classes_reports_blank_and_heading(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "# Title\n\nbody\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let snapshot = editor.snapshot(window, cx);
            let row_infos: Vec<_> = snapshot.row_infos(DisplayRow(0)).take(3).collect();
            let classes = editor.markdown_row_classes(DisplayRow(0), &row_infos, &snapshot, cx);
            assert_eq!(classes.rows.len(), 3);
            assert_eq!(classes.rows[0].heading_level, Some(1));
            assert!(!classes.rows[0].is_blank);
            assert!(classes.rows[1].is_blank);
            assert_eq!(classes.rows[1].heading_level, None);
            assert!(!classes.rows[2].is_blank);
            assert_eq!(classes.rows[2].heading_level, None);
            assert!(!classes.rows[2].is_list_item);
        });
    }

    /// 列表项行被标记为 list item，供行高模型加呼吸感；裸 `-` 不算。
    #[gpui::test]
    fn markdown_row_classes_reports_list_items(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "- one\n- two\n-\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let snapshot = editor.snapshot(window, cx);
            let row_infos: Vec<_> = snapshot.row_infos(DisplayRow(0)).take(3).collect();
            let classes = editor.markdown_row_classes(DisplayRow(0), &row_infos, &snapshot, cx);
            assert!(classes.rows[0].is_list_item);
            assert!(classes.rows[1].is_list_item);
            assert!(
                !classes.rows[2].is_list_item,
                "bare `-` must not be treated as a list item"
            );
        });
    }

    /// 缩进子列表和引用里的列表，标记不在行首，也要拿到列表项间距。
    #[gpui::test]
    fn markdown_row_classes_reports_nested_and_quoted_list_items(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "- 父项\n  - 子项\n> - 引用项\n正文\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.enable_markdown_reveal(cx);
            let snapshot = editor.snapshot(window, cx);
            let row_infos: Vec<_> = snapshot.row_infos(DisplayRow(0)).take(4).collect();
            let classes = editor.markdown_row_classes(DisplayRow(0), &row_infos, &snapshot, cx);
            let list_rows: Vec<bool> = classes.rows.iter().map(|row| row.is_list_item).collect();
            assert_eq!(list_rows, [true, true, true, false]);
        });
    }
}
