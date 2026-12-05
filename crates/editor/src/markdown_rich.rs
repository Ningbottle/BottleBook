use std::{any::TypeId, ops::Range, sync::Arc};

use gpui::{
    App, Context, FontWeight, HighlightStyle, MouseButton, SharedString, div, prelude::*, px,
};
use markdown::{
    math::MathRange,
    parser::{CodeBlockKind, MarkdownEvent, MarkdownTag},
};
use multi_buffer::MultiBufferOffset;
use settings::Settings as _;
use theme::ActiveTheme as _;
use theme_settings::ThemeSettings;
use ui::{Color, Icon, IconName, IconSize, Label, LabelCommon as _, LabelSize, h_flex};
use util::ResultExt as _;

use crate::{
    Editor, FoldPlaceholder, RowHighlightOptions,
    display_map::{Crease, HighlightKey},
    markdown_math::{MathCacheState, editor_text_hex_color, render_math_image},
    markdown_reveal::{HeadingSpan, SyntaxMarker},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskCheckboxSpan {
    pub(crate) marker: Range<usize>,
    pub(crate) structure: Range<usize>,
    pub(crate) line_rest: Range<usize>,
    pub(crate) checked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeBlockSpan {
    pub(crate) full: Range<usize>,
    pub(crate) open_fence: Range<usize>,
    pub(crate) close_fence: Range<usize>,
    pub(crate) body: Range<usize>,
    pub(crate) language: String,
    pub(crate) is_mermaid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuoteLine {
    pub(crate) prefix: Range<usize>,
    pub(crate) line: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BlockquoteSpan {
    pub(crate) block_range: Range<usize>,
    pub(crate) lines: Vec<QuoteLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineHighlightSpan {
    pub(crate) full: Range<usize>,
    pub(crate) inner: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineLinkSpan {
    pub(crate) full: Range<usize>,
    pub(crate) inner: Range<usize>,
    pub(crate) hidden: Vec<SyntaxMarker>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalloutCategory {
    Info,
    Tip,
    Warning,
    Danger,
    Quote,
}

impl CalloutCategory {
    fn from_kind(kind: &str) -> Self {
        match kind.to_ascii_lowercase().as_str() {
            "tip" | "hint" | "success" | "check" | "done" => Self::Tip,
            "warning" | "caution" | "attention" | "important" => Self::Warning,
            "danger" | "error" | "fail" | "failure" | "missing" | "bug" => Self::Danger,
            "quote" | "cite" | "example" => Self::Quote,
            _ => Self::Info,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CalloutSpan {
    pub(crate) block_range: Range<usize>,
    pub(crate) badge_range: Range<usize>,
    pub(crate) body_lines: Vec<QuoteLine>,
    pub(crate) kind: String,
    pub(crate) category: CalloutCategory,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineMathSpan {
    pub(crate) full: Range<usize>,
    pub(crate) latex: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RichMarkdownSpans {
    pub(crate) checkboxes: Vec<TaskCheckboxSpan>,
    pub(crate) strong: Vec<Range<usize>>,
    pub(crate) emphasis: Vec<Range<usize>>,
    pub(crate) strikethrough: Vec<Range<usize>>,
    pub(crate) highlights: Vec<InlineHighlightSpan>,
    pub(crate) links: Vec<InlineLinkSpan>,
    pub(crate) callouts: Vec<CalloutSpan>,
    pub(crate) blockquotes: Vec<BlockquoteSpan>,
    pub(crate) inline_maths: Vec<InlineMathSpan>,
    pub(crate) inline_codes: Vec<Range<usize>>,
    pub(crate) code_blocks: Vec<CodeBlockSpan>,
}

struct CalloutInfoRow;
struct CalloutTipRow;
struct CalloutWarningRow;
struct CalloutDangerRow;
struct CalloutQuoteRow;
struct QuoteRow;
struct CodeBlockEditRow;
struct MermaidEditRow;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FoldKindKey {
    HiddenSyntax,
    HeadingPrefix,
    ListMarker(SharedString),
    QuoteIndent,
    CalloutBadge {
        kind: String,
        category: CalloutCategory,
    },
    CodeOpen {
        language: String,
    },
    CodeClose,
    TaskCheckbox {
        checked: bool,
    },
    InlineMath {
        latex: String,
        hex_color: String,
    },
    InlineCode {
        text: String,
    },
}

pub(crate) struct DesiredFold {
    pub(crate) range: Range<usize>,
    pub(crate) kind: FoldKindKey,
    pub(crate) crease: Crease<MultiBufferOffset>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RichRevealSignature {
    mermaid_active: Vec<bool>,
    open_fence_active: Vec<bool>,
    close_fence_active: Vec<bool>,
    quote_line_active: Vec<bool>,
    callout_badge_active: Vec<bool>,
    callout_line_active: Vec<bool>,
    checkbox_active: Vec<bool>,
    inline_math_state: Vec<(bool, bool)>,
    inline_code_active: Vec<bool>,
}

impl RichMarkdownSpans {
    pub(crate) fn extract(
        source: &str,
        events: &[(Range<usize>, MarkdownEvent)],
        math_spans: &[MathRange],
    ) -> Self {
        let (mut skip_mask, code_blocks, inline_codes) = extract_code(source, events);
        let inline_maths = math_spans
            .iter()
            .filter(|m| !m.display && m.source.len() >= 2)
            .map(|m| {
                let inner = source[m.source.start + 1..m.source.end - 1]
                    .trim()
                    .to_string();
                InlineMathSpan {
                    full: m.source.clone(),
                    latex: inner,
                }
            })
            .collect::<Vec<_>>();

        for math in math_spans {
            skip_mask[math.source.clone()].fill(true);
        }

        let highlights = extract_highlights(source, &skip_mask);
        let links = extract_links(source, &skip_mask);
        let callouts = extract_callouts(source, &skip_mask);
        let blockquotes = extract_blockquotes(source, &skip_mask, &callouts);
        let mut strong = Vec::new();
        let mut emphasis = Vec::new();
        let mut strikethrough = Vec::new();
        for (range, event) in events {
            if range.is_empty() || skip_mask[range.start] {
                continue;
            }
            match event {
                MarkdownEvent::Start(MarkdownTag::Strong) => strong.push(range.clone()),
                MarkdownEvent::Start(MarkdownTag::Emphasis) => emphasis.push(range.clone()),
                MarkdownEvent::Start(MarkdownTag::Strikethrough) => {
                    strikethrough.push(range.clone())
                }
                _ => {}
            }
        }
        Self {
            checkboxes: Vec::new(),
            strong,
            emphasis,
            strikethrough,
            highlights,
            links,
            callouts,
            blockquotes,
            inline_maths,
            inline_codes,
            code_blocks,
        }
    }

    pub(crate) fn reveal_signature(
        &self,
        selections: &[Range<usize>],
        cx: &App,
    ) -> RichRevealSignature {
        let hex_color = editor_text_hex_color(cx);
        let mut mermaid_active = Vec::with_capacity(self.code_blocks.len());
        let mut open_fence_active = Vec::with_capacity(self.code_blocks.len());
        let mut close_fence_active = Vec::with_capacity(self.code_blocks.len());
        for block in &self.code_blocks {
            if block.is_mermaid {
                mermaid_active.push(selection_intersects(&block.full, selections));
                open_fence_active.push(false);
                close_fence_active.push(false);
            } else {
                mermaid_active.push(false);
                open_fence_active.push(selection_on_line(&block.open_fence, selections));
                close_fence_active.push(selection_on_line(&block.close_fence, selections));
            }
        }
        let mut quote_line_active = Vec::new();
        for quote in &self.blockquotes {
            for line in &quote.lines {
                quote_line_active.push(selection_intersects(&line.prefix, selections));
            }
        }
        let mut callout_badge_active = Vec::with_capacity(self.callouts.len());
        let mut callout_line_active = Vec::new();
        for callout in &self.callouts {
            callout_badge_active.push(selection_intersects(&callout.badge_range, selections));
            for body_line in &callout.body_lines {
                callout_line_active.push(selection_intersects(&body_line.prefix, selections));
            }
        }
        let checkbox_active = self
            .checkboxes
            .iter()
            .map(|cb| selection_intersects(&cb.structure, selections))
            .collect();
        let inline_math_state = self
            .inline_maths
            .iter()
            .map(|math| {
                let active = math.latex.is_empty() || selection_intersects(&math.full, selections);
                let ready = !active
                    && crate::markdown_math::MathSvgCache::is_ready_global(
                        &math.latex,
                        false,
                        &hex_color,
                        cx,
                    );
                (active, ready)
            })
            .collect();
        let inline_code_active = self
            .inline_codes
            .iter()
            .map(|range| selection_intersects(range, selections))
            .collect();
        RichRevealSignature {
            mermaid_active,
            open_fence_active,
            close_fence_active,
            quote_line_active,
            callout_badge_active,
            callout_line_active,
            checkbox_active,
            inline_math_state,
            inline_code_active,
        }
    }

    pub(crate) fn clear_editor_styles(editor: &mut Editor, cx: &mut Context<Editor>) {
        editor.clear_highlights(HighlightKey::MarkdownCodeFence, cx);
        for level in 1..=6u8 {
            editor.clear_highlights(HighlightKey::MarkdownHeadingWeight(level), cx);
        }
        editor.clear_highlights(HighlightKey::MarkdownQuoteText, cx);
        editor.clear_highlights(HighlightKey::MarkdownStrong, cx);
        editor.clear_highlights(HighlightKey::MarkdownEmphasis, cx);
        editor.clear_highlights(HighlightKey::MarkdownStrikethrough, cx);
        editor.clear_highlights(HighlightKey::MarkdownHighlight, cx);
        editor.clear_highlights(HighlightKey::MarkdownInlineCode, cx);
        editor.clear_highlights(HighlightKey::MarkdownLink, cx);
        editor.clear_highlights(HighlightKey::MarkdownTaskDone, cx);
        editor.clear_row_highlights::<CalloutInfoRow>();
        editor.clear_row_highlights::<CalloutTipRow>();
        editor.clear_row_highlights::<CalloutWarningRow>();
        editor.clear_row_highlights::<CalloutDangerRow>();
        editor.clear_row_highlights::<CalloutQuoteRow>();
        editor.clear_row_highlights::<QuoteRow>();
        editor.clear_row_highlights::<CodeBlockEditRow>();
        editor.clear_row_highlights::<MermaidEditRow>();
    }

    pub(crate) fn apply_document_highlights(
        &self,
        editor: &mut Editor,
        headings: &[HeadingSpan],
        cx: &mut Context<Editor>,
    ) {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        for (key, spans, style) in [
            (
                HighlightKey::MarkdownStrong,
                &self.strong,
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                },
            ),
            (
                HighlightKey::MarkdownEmphasis,
                &self.emphasis,
                HighlightStyle {
                    font_style: Some(gpui::FontStyle::Italic),
                    ..Default::default()
                },
            ),
            (
                HighlightKey::MarkdownStrikethrough,
                &self.strikethrough,
                HighlightStyle {
                    strikethrough: Some(gpui::StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..Default::default()
                },
            ),
        ] {
            let ranges = spans
                .iter()
                .map(|range| {
                    snapshot.anchor_before(MultiBufferOffset(range.start))
                        ..snapshot.anchor_after(MultiBufferOffset(range.end))
                })
                .collect();
            editor.highlight_text(key, ranges, style, cx);
        }

        // 0. Heading weight/color per level (H1/H2 bold, H6 muted).
        for level in 1..=6u8 {
            let ranges = headings
                .iter()
                .filter(|heading| heading.level == level)
                .map(|heading| {
                    snapshot.anchor_before(MultiBufferOffset(heading.range.start))
                        ..snapshot.anchor_after(MultiBufferOffset(heading.range.end))
                })
                .collect::<Vec<_>>();
            if ranges.is_empty() {
                editor.clear_highlights(HighlightKey::MarkdownHeadingWeight(level), cx);
            } else {
                editor.highlight_text(
                    HighlightKey::MarkdownHeadingWeight(level),
                    ranges,
                    heading_highlight_style(level, cx),
                    cx,
                );
            }
        }

        // 1. `==highlight==`
        let highlight_anchors = self
            .highlights
            .iter()
            .map(|span| {
                snapshot.anchor_before(MultiBufferOffset(span.inner.start))
                    ..snapshot.anchor_after(MultiBufferOffset(span.inner.end))
            })
            .collect::<Vec<_>>();
        if highlight_anchors.is_empty() {
            editor.clear_highlights(HighlightKey::MarkdownHighlight, cx);
        } else {
            let bg = cx.theme().status().warning.opacity(0.28);
            editor.highlight_text(
                HighlightKey::MarkdownHighlight,
                highlight_anchors,
                HighlightStyle {
                    background_color: Some(bg),
                    ..Default::default()
                },
                cx,
            );
        }

        // 2. Links `[label](url)` and `[[note]]`
        let link_anchors = self
            .links
            .iter()
            .map(|span| {
                snapshot.anchor_before(MultiBufferOffset(span.inner.start))
                    ..snapshot.anchor_after(MultiBufferOffset(span.inner.end))
            })
            .collect::<Vec<_>>();
        if link_anchors.is_empty() {
            editor.clear_highlights(HighlightKey::MarkdownLink, cx);
        } else {
            let link_color = cx.theme().colors().text_accent;
            editor.highlight_text(
                HighlightKey::MarkdownLink,
                link_anchors,
                HighlightStyle {
                    color: Some(link_color),
                    underline: Some(gpui::UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(link_color),
                        wavy: false,
                    }),
                    ..Default::default()
                },
                cx,
            );
        }

        // 2b. Inline code `` `code` ``
        let inline_code_anchors = self
            .inline_codes
            .iter()
            .filter(|range| !range.is_empty())
            .map(|range| {
                snapshot.anchor_before(MultiBufferOffset(range.start))
                    ..snapshot.anchor_after(MultiBufferOffset(range.end))
            })
            .collect::<Vec<_>>();
        if inline_code_anchors.is_empty() {
            editor.clear_highlights(HighlightKey::MarkdownInlineCode, cx);
        } else {
            let colors = cx.theme().colors();
            editor.highlight_text(
                HighlightKey::MarkdownInlineCode,
                inline_code_anchors,
                HighlightStyle {
                    color: Some(colors.text_accent),
                    background_color: Some(colors.editor_foreground.opacity(0.08)),
                    ..Default::default()
                },
                cx,
            );
        }

        // 2c. Completed task item strikethrough
        let task_done_anchors = self
            .checkboxes
            .iter()
            .filter(|checkbox| checkbox.checked && !checkbox.line_rest.is_empty())
            .map(|checkbox| {
                snapshot.anchor_before(MultiBufferOffset(checkbox.line_rest.start))
                    ..snapshot.anchor_after(MultiBufferOffset(checkbox.line_rest.end))
            })
            .collect::<Vec<_>>();
        if task_done_anchors.is_empty() {
            editor.clear_highlights(HighlightKey::MarkdownTaskDone, cx);
        } else {
            let muted = cx.theme().colors().text_muted;
            editor.highlight_text(
                HighlightKey::MarkdownTaskDone,
                task_done_anchors,
                HighlightStyle {
                    color: Some(muted),
                    strikethrough: Some(gpui::StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(muted),
                    }),
                    ..Default::default()
                },
                cx,
            );
        }

        // 2d. Non-mermaid fenced code block backgrounds (constant per buffer version)
        editor.clear_row_highlights::<CodeBlockEditRow>();
        let block_opts = RowHighlightOptions {
            autoscroll: false,
            include_gutter: false,
        };
        for block in &self.code_blocks {
            if block.is_mermaid {
                continue;
            }
            let range = snapshot.anchor_before(MultiBufferOffset(block.full.start))
                ..snapshot.anchor_after(MultiBufferOffset(block.full.end));
            editor.highlight_rows::<CodeBlockEditRow>(
                range,
                |cx| cx.theme().colors().surface_background,
                block_opts,
                cx,
            );
        }

        // 3. Callouts and ordinary blockquotes row backgrounds + left bar
        editor.clear_row_highlights::<QuoteRow>();
        for quote in &self.blockquotes {
            let range = snapshot.anchor_before(MultiBufferOffset(quote.block_range.start))
                ..snapshot.anchor_after(MultiBufferOffset(quote.block_range.end));
            editor.highlight_rows_with_left_bar::<QuoteRow>(
                range,
                |_| gpui::transparent_black(),
                Some((px(3.0), |cx| cx.theme().colors().border)),
                block_opts,
                cx,
            );
        }
        let quote_text_ranges = self
            .blockquotes
            .iter()
            .flat_map(|quote| quote.lines.iter())
            .filter(|line| line.prefix.end < line.line.end)
            .map(|line| {
                snapshot.anchor_before(MultiBufferOffset(line.prefix.end))
                    ..snapshot.anchor_after(MultiBufferOffset(line.line.end))
            })
            .collect::<Vec<_>>();
        if quote_text_ranges.is_empty() {
            editor.clear_highlights(HighlightKey::MarkdownQuoteText, cx);
        } else {
            editor.highlight_text(
                HighlightKey::MarkdownQuoteText,
                quote_text_ranges,
                HighlightStyle {
                    color: Some(cx.theme().colors().text_muted),
                    ..Default::default()
                },
                cx,
            );
        }

        editor.clear_row_highlights::<CalloutInfoRow>();
        editor.clear_row_highlights::<CalloutTipRow>();
        editor.clear_row_highlights::<CalloutWarningRow>();
        editor.clear_row_highlights::<CalloutDangerRow>();
        editor.clear_row_highlights::<CalloutQuoteRow>();
        for callout in &self.callouts {
            let range = snapshot.anchor_before(MultiBufferOffset(callout.block_range.start))
                ..snapshot.anchor_after(MultiBufferOffset(callout.block_range.end));
            match callout.category {
                CalloutCategory::Info => editor.highlight_rows_with_left_bar::<CalloutInfoRow>(
                    range,
                    |cx| cx.theme().status().info.opacity(0.08),
                    Some((px(3.0), |cx| cx.theme().status().info)),
                    block_opts,
                    cx,
                ),
                CalloutCategory::Tip => editor.highlight_rows_with_left_bar::<CalloutTipRow>(
                    range,
                    |cx| cx.theme().status().success.opacity(0.08),
                    Some((px(3.0), |cx| cx.theme().status().success)),
                    block_opts,
                    cx,
                ),
                CalloutCategory::Warning => editor
                    .highlight_rows_with_left_bar::<CalloutWarningRow>(
                        range,
                        |cx| cx.theme().status().warning.opacity(0.10),
                        Some((px(3.0), |cx| cx.theme().status().warning)),
                        block_opts,
                        cx,
                    ),
                CalloutCategory::Danger => editor.highlight_rows_with_left_bar::<CalloutDangerRow>(
                    range,
                    |cx| cx.theme().status().error.opacity(0.10),
                    Some((px(3.0), |cx| cx.theme().status().error)),
                    block_opts,
                    cx,
                ),
                CalloutCategory::Quote => editor.highlight_rows_with_left_bar::<CalloutQuoteRow>(
                    range,
                    |cx| cx.theme().colors().element_background.opacity(0.65),
                    Some((px(3.0), |cx| cx.theme().colors().border)),
                    block_opts,
                    cx,
                ),
            }
        }
    }

    pub(crate) fn apply_selection_highlights(
        &self,
        editor: &mut Editor,
        selections: &[Range<usize>],
        cx: &mut Context<Editor>,
    ) {
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        editor.clear_row_highlights::<MermaidEditRow>();
        let mut fence_anchors = Vec::new();
        let block_opts = RowHighlightOptions {
            autoscroll: false,
            include_gutter: false,
        };
        for block in &self.code_blocks {
            if block.is_mermaid {
                if selection_intersects(&block.full, selections) {
                    let range = snapshot.anchor_before(MultiBufferOffset(block.full.start))
                        ..snapshot.anchor_after(MultiBufferOffset(block.full.end));
                    editor.highlight_rows::<MermaidEditRow>(
                        range,
                        |cx| cx.theme().colors().surface_background,
                        block_opts,
                        cx,
                    );
                    if !block.open_fence.is_empty() {
                        fence_anchors.push(
                            snapshot.anchor_before(MultiBufferOffset(block.open_fence.start))
                                ..snapshot.anchor_after(MultiBufferOffset(block.open_fence.end)),
                        );
                    }
                    if !block.close_fence.is_empty() {
                        fence_anchors.push(
                            snapshot.anchor_before(MultiBufferOffset(block.close_fence.start))
                                ..snapshot.anchor_after(MultiBufferOffset(block.close_fence.end)),
                        );
                    }
                }
                continue;
            }
            if selection_on_line(&block.open_fence, selections) && !block.open_fence.is_empty() {
                fence_anchors.push(
                    snapshot.anchor_before(MultiBufferOffset(block.open_fence.start))
                        ..snapshot.anchor_after(MultiBufferOffset(block.open_fence.end)),
                );
            }
            if selection_on_line(&block.close_fence, selections) && !block.close_fence.is_empty() {
                fence_anchors.push(
                    snapshot.anchor_before(MultiBufferOffset(block.close_fence.start))
                        ..snapshot.anchor_after(MultiBufferOffset(block.close_fence.end)),
                );
            }
        }
        if fence_anchors.is_empty() {
            editor.clear_highlights(HighlightKey::MarkdownCodeFence, cx);
        } else {
            editor.highlight_text(
                HighlightKey::MarkdownCodeFence,
                fence_anchors,
                HighlightStyle {
                    color: Some(cx.theme().colors().text_muted),
                    ..Default::default()
                },
                cx,
            );
        }
    }

    pub(crate) fn collect_creases(
        &self,
        source: Option<&str>,
        editor: &mut Editor,
        selections: &[Range<usize>],
        fold_type_tag: TypeId,
        out: &mut Vec<DesiredFold>,
        cx: &mut Context<Editor>,
    ) {
        let editor_weak = cx.weak_entity();
        let snapshot = editor.buffer().read(cx).snapshot(cx);

        for block in &self.code_blocks {
            if block.is_mermaid {
                continue;
            }
            if !selection_on_line(&block.open_fence, selections) && !block.open_fence.is_empty() {
                let header_label = if block.language.is_empty() {
                    gpui::SharedString::from("code")
                } else {
                    gpui::SharedString::from(block.language.clone())
                };
                let owner = editor_weak.clone();
                let range = block.open_fence.clone();
                out.push(DesiredFold {
                    range: range.clone(),
                    kind: FoldKindKey::CodeOpen {
                        language: block.language.clone(),
                    },
                    crease: Crease::simple(
                        MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        FoldPlaceholder {
                            full_width: true,
                            is_marker_fold: true,
                            render: Arc::new(move |fold_id, fence, cx| {
                                let can_edit = owner
                                    .read_with(cx, |editor, cx| !editor.read_only(cx))
                                    .unwrap_or(false);
                                let is_copied = owner
                                    .read_with(cx, |editor, cx| {
                                        editor.markdown_code_block_at(fence.start, cx).is_some_and(
                                            |(index, _)| {
                                                editor.is_markdown_code_block_copied(index)
                                            },
                                        )
                                    })
                                    .unwrap_or(false);
                                let copy_owner = owner.clone();
                                let edit_owner = owner.clone();
                                let copy_button = div()
                                    .id("markdown-code-copy")
                                    .debug_selector(|| "markdown-code-copy".into())
                                    .px_1()
                                    .py_0p5()
                                    .rounded_xs()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(cx.theme().colors().element_hover))
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        copy_owner
                                            .update(cx, |editor, cx| {
                                                editor.copy_markdown_code_block_at(fence.start, cx);
                                            })
                                            .log_err();
                                    })
                                    .child(
                                        Icon::new(if is_copied {
                                            IconName::Check
                                        } else {
                                            IconName::Copy
                                        })
                                        .size(IconSize::XSmall)
                                        .color(
                                            if is_copied {
                                                Color::Accent
                                            } else {
                                                Color::Muted
                                            },
                                        ),
                                    );
                                h_flex()
                                    .id(fold_id)
                                    .debug_selector(|| "markdown-code-header".into())
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .when(can_edit, |header| {
                                        header.cursor_text().on_mouse_down(
                                            MouseButton::Left,
                                            move |_, window, cx| {
                                                cx.stop_propagation();
                                                edit_owner
                                                    .update(cx, |editor, cx| {
                                                        editor.edit_markdown_preview(
                                                            fence.end, window, cx,
                                                        );
                                                    })
                                                    .log_err();
                                            },
                                        )
                                    })
                                    .child(
                                        Label::new(header_label.clone())
                                            .size(LabelSize::XSmall)
                                            .color(Color::Muted),
                                    )
                                    .child(copy_button)
                                    .into_any_element()
                            }),
                            constrain_width: false,
                            merge_adjacent: false,
                            type_tag: Some(fold_type_tag),
                            collapsed_text: Some(if block.language.is_empty() {
                                "code".into()
                            } else {
                                block.language.clone().into()
                            }),
                        },
                    ),
                });
            }

            if !selection_on_line(&block.close_fence, selections) && !block.close_fence.is_empty() {
                let range = block.close_fence.clone();
                out.push(DesiredFold {
                    range: range.clone(),
                    kind: FoldKindKey::CodeClose,
                    crease: Crease::simple(
                        MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        FoldPlaceholder {
                            full_width: false,
                            is_marker_fold: true,
                            render: Arc::new(|_, _, _| div().w_0().h_0().into_any_element()),
                            constrain_width: false,
                            merge_adjacent: false,
                            type_tag: Some(fold_type_tag),
                            collapsed_text: Some("".into()),
                        },
                    ),
                });
            }
        }

        for quote in &self.blockquotes {
            for quote_line in &quote.lines {
                if !selection_intersects(&quote_line.prefix, selections) {
                    let range = quote_line.prefix.clone();
                    out.push(DesiredFold {
                        range: range.clone(),
                        kind: FoldKindKey::QuoteIndent,
                        crease: Crease::simple(
                            MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                            FoldPlaceholder {
                                full_width: false,
                                is_marker_fold: true,
                                render: Arc::new(move |_, _, _| {
                                    div().w(px(12.0)).h_full().into_any_element()
                                }),
                                constrain_width: false,
                                merge_adjacent: false,
                                type_tag: Some(fold_type_tag),
                                collapsed_text: Some("".into()),
                            },
                        ),
                    });
                }
            }
        }

        for callout in &self.callouts {
            if !selection_intersects(&callout.badge_range, selections) {
                let kind_label = callout.kind.clone();
                let category = callout.category;
                let range = callout.badge_range.clone();
                out.push(DesiredFold {
                    range: range.clone(),
                    kind: FoldKindKey::CalloutBadge {
                        kind: callout.kind.clone(),
                        category,
                    },
                    crease: Crease::simple(
                        MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        FoldPlaceholder {
                            full_width: false,
                            is_marker_fold: true,
                            render: Arc::new(move |_, _, _| {
                                let (color, icon) = match category {
                                    CalloutCategory::Info => (ui::Color::Accent, IconName::Info),
                                    CalloutCategory::Tip => (ui::Color::Success, IconName::Flame),
                                    CalloutCategory::Warning => {
                                        (ui::Color::Warning, IconName::Warning)
                                    }
                                    CalloutCategory::Danger => {
                                        (ui::Color::Error, IconName::XCircle)
                                    }
                                    CalloutCategory::Quote => (ui::Color::Muted, IconName::Quote),
                                };
                                h_flex()
                                    .gap_1()
                                    .px_1()
                                    .rounded_xs()
                                    .child(Icon::new(icon).size(IconSize::XSmall).color(color))
                                    .child(
                                        Label::new(kind_label.clone())
                                            .size(LabelSize::Default)
                                            .weight(FontWeight::SEMIBOLD)
                                            .color(color),
                                    )
                                    .into_any_element()
                            }),
                            constrain_width: false,
                            merge_adjacent: false,
                            type_tag: Some(fold_type_tag),
                            collapsed_text: None,
                        },
                    ),
                });
            }
            for body_line in &callout.body_lines {
                if !selection_intersects(&body_line.prefix, selections) {
                    let range = body_line.prefix.clone();
                    out.push(DesiredFold {
                        range: range.clone(),
                        kind: FoldKindKey::QuoteIndent,
                        crease: Crease::simple(
                            MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                            FoldPlaceholder {
                                full_width: false,
                                is_marker_fold: true,
                                render: Arc::new(move |_, _, _| {
                                    div().w(px(12.0)).h_full().into_any_element()
                                }),
                                constrain_width: false,
                                merge_adjacent: false,
                                type_tag: Some(fold_type_tag),
                                collapsed_text: Some("".into()),
                            },
                        ),
                    });
                }
            }
        }

        for (ix, checkbox) in self.checkboxes.iter().enumerate() {
            if selection_intersects(&checkbox.structure, selections) {
                continue;
            }
            let checked = checkbox.checked;
            let owner = editor_weak.clone();
            let range = checkbox.marker.clone();
            out.push(DesiredFold {
                range: range.clone(),
                kind: FoldKindKey::TaskCheckbox { checked },
                crease: Crease::simple(
                    MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                    FoldPlaceholder {
                        full_width: false,
                        is_marker_fold: true,
                        render: Arc::new(move |_, range, cx| {
                            let owner = owner.clone();
                            let anchor = range.start;
                            let border_color = if checked {
                                cx.theme().colors().text_accent
                            } else {
                                cx.theme().colors().text_muted
                            };
                            let bg_color = if checked {
                                cx.theme().colors().text_accent
                            } else {
                                gpui::transparent_black()
                            };
                            let check_color = cx.theme().colors().editor_background;
                            div()
                                .id(("task-checkbox", ix))
                                .h_full()
                                .mr(px(6.0))
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(border_color)
                                        .bg(bg_color)
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                            cx.stop_propagation();
                                            let _ = owner.update(cx, |editor, cx| {
                                                editor.toggle_task_checkbox_at(anchor, window, cx);
                                            });
                                        })
                                        .when(checked, |this| {
                                            this.child(
                                                Icon::new(IconName::Check)
                                                    .size(IconSize::XSmall)
                                                    .color(ui::Color::Custom(check_color)),
                                            )
                                        }),
                                )
                                .into_any_element()
                        }),
                        constrain_width: false,
                        merge_adjacent: false,
                        type_tag: Some(fold_type_tag),
                        collapsed_text: None,
                    },
                ),
            });
        }

        let hex_color = editor_text_hex_color(cx);
        for (ix, math) in self.inline_maths.iter().enumerate() {
            if math.latex.is_empty() || selection_intersects(&math.full, selections) {
                continue;
            }
            let state = crate::markdown_math::MathSvgCache::get_or_request_global(
                &math.latex,
                false,
                &hex_color,
                cx,
            );
            if let MathCacheState::Ready {
                image,
                logical_size,
            } = state
            {
                let owner = editor_weak.clone();
                let range = math.full.clone();
                out.push(DesiredFold {
                    range: range.clone(),
                    kind: FoldKindKey::InlineMath {
                        latex: math.latex.clone(),
                        hex_color: hex_color.clone(),
                    },
                    crease: Crease::simple(
                        MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        FoldPlaceholder {
                            full_width: false,
                            is_marker_fold: true,
                            render: Arc::new(move |_, range, _cx| {
                                let owner = owner.clone();
                                let anchor = range.start;
                                div()
                                    .id(("inline-math", ix))
                                    .flex()
                                    .items_center()
                                    .cursor_text()
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        cx.stop_propagation();
                                        let _ = owner.update(cx, |editor, cx| {
                                            editor.edit_markdown_preview(anchor, window, cx);
                                        });
                                    })
                                    .child(render_math_image(
                                        image.clone(),
                                        logical_size,
                                        Some(px(18.0)),
                                    ))
                                    .into_any_element()
                            }),
                            constrain_width: false,
                            merge_adjacent: false,
                            type_tag: Some(fold_type_tag),
                            collapsed_text: None,
                        },
                    ),
                });
            }
        }

        for range in &self.inline_codes {
            if range.is_empty() || selection_intersects(range, selections) {
                continue;
            }
            let full_text = source
                .and_then(|text| text.get(range.clone()).map(str::to_owned))
                .unwrap_or_else(|| {
                    snapshot
                        .text_for_range(
                            MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        )
                        .collect::<String>()
                });
            let inner = full_text.trim_matches('`');
            if inner.is_empty() {
                continue;
            }
            let inner = SharedString::from(inner.to_string());
            out.push(DesiredFold {
                range: range.clone(),
                kind: FoldKindKey::InlineCode {
                    text: full_text.clone(),
                },
                crease: Crease::simple(
                    MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                    FoldPlaceholder {
                        full_width: false,
                        is_marker_fold: true,
                        render: Arc::new(move |_, _, cx| {
                            let buffer_font = ThemeSettings::get_global(cx).buffer_font.clone();
                            div()
                                .font(buffer_font)
                                .text_size(px(14.0))
                                .text_color(cx.theme().colors().text_accent)
                                .bg(cx.theme().colors().editor_foreground.opacity(0.08))
                                .rounded(px(4.0))
                                .px(px(4.0))
                                .child(inner.clone())
                                .into_any_element()
                        }),
                        constrain_width: false,
                        merge_adjacent: false,
                        type_tag: Some(fold_type_tag),
                        collapsed_text: Some(full_text.into()),
                    },
                ),
            });
        }
    }
}

fn heading_highlight_style(level: u8, cx: &App) -> HighlightStyle {
    let font_weight = if level <= 2 {
        FontWeight::BOLD
    } else {
        FontWeight::SEMIBOLD
    };
    HighlightStyle {
        font_weight: Some(font_weight),
        color: (level == 6).then(|| cx.theme().colors().text_muted),
        ..Default::default()
    }
}

fn selection_intersects(range: &Range<usize>, selections: &[Range<usize>]) -> bool {
    selections.iter().any(|selection| {
        if selection.is_empty() {
            range.contains(&selection.start)
        } else {
            selection.start < range.end && selection.end > range.start
        }
    })
}

fn selection_on_line(line: &Range<usize>, selections: &[Range<usize>]) -> bool {
    selections.iter().any(|selection| {
        if selection.is_empty() {
            selection.start >= line.start && selection.start <= line.end
        } else {
            selection.start <= line.end && selection.end >= line.start
        }
    })
}

fn extract_code(
    source: &str,
    events: &[(Range<usize>, MarkdownEvent)],
) -> (Vec<bool>, Vec<CodeBlockSpan>, Vec<Range<usize>>) {
    let mut mask = vec![false; source.len()];
    let mut blocks = Vec::new();
    let mut inline_codes = Vec::new();
    for (range, event) in events {
        match event {
            MarkdownEvent::Start(MarkdownTag::CodeBlock { kind, metadata }) => {
                mask[range.clone()].fill(true);
                if !matches!(kind, CodeBlockKind::Indented)
                    && let Some(block) = fenced_code_block(source, range, metadata)
                {
                    blocks.push(block);
                }
            }
            MarkdownEvent::Code | MarkdownEvent::SubstitutedCode(_) => {
                let opening = source.as_bytes()[..range.start]
                    .iter()
                    .rev()
                    .take_while(|byte| **byte == b'`')
                    .count();
                let closing = source.as_bytes()[range.end..]
                    .iter()
                    .take_while(|byte| **byte == b'`')
                    .count();
                let full = range.start - opening..range.end + closing;
                mask[full.clone()].fill(true);
                inline_codes.push(full);
            }
            MarkdownEvent::Start(MarkdownTag::MetadataBlock(_)) => {
                mask[range.clone()].fill(true);
            }
            _ => {}
        }
    }
    (mask, blocks, inline_codes)
}

fn fenced_code_block(
    source: &str,
    range: &Range<usize>,
    metadata: &markdown::parser::CodeBlockMetadata,
) -> Option<CodeBlockSpan> {
    let line_start = source[..range.start].rfind('\n').map_or(0, |lf| lf + 1);
    if !source[line_start..range.start]
        .bytes()
        .all(|byte| byte == b' ')
    {
        return None;
    }
    let text = &source[range.clone()];
    let (first_line, _) = text.split_once('\n').unwrap_or((text, ""));
    let opening = first_line.trim_end_matches('\r');
    let fence = *opening.as_bytes().first()?;
    let fence_len = opening.bytes().take_while(|byte| *byte == fence).count();
    let language = opening[fence_len..].split_whitespace().next().unwrap_or("");
    let open_end = range.start + opening.len();
    let body_start = (range.start + first_line.len() + 1).min(range.end);
    let body_raw_end = metadata.content_range.end.max(body_start);
    let body_end = body_start
        + source[body_start..body_raw_end]
            .trim_end_matches(['\r', '\n'])
            .len();
    let full_end = if metadata.is_fenced_closed {
        range.start + text.trim_end_matches(['\r', '\n']).len()
    } else {
        range.end
    };
    let close_fence = if metadata.is_fenced_closed {
        let close = &source[body_raw_end..full_end];
        full_end - close.trim_start_matches(' ').len()..full_end
    } else {
        full_end..full_end
    };
    Some(CodeBlockSpan {
        full: line_start..full_end,
        open_fence: range.start..open_end,
        close_fence,
        body: body_start..body_end,
        language: language.to_string(),
        is_mermaid: metadata.is_fenced_closed && language.eq_ignore_ascii_case("mermaid"),
    })
}

fn extract_highlights(source: &str, skip: &[bool]) -> Vec<InlineHighlightSpan> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if skip[i] {
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(b"==") {
            let mut j = i + 2;
            let mut found = None;
            while j + 1 < bytes.len() {
                if bytes[j] == b'\n' || skip[j] {
                    break;
                }
                if bytes[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if bytes[j..].starts_with(b"==") {
                    if j > i + 2 {
                        found = Some(j);
                    }
                    break;
                }
                j += 1;
            }
            if let Some(close) = found {
                out.push(InlineHighlightSpan {
                    full: i..close + 2,
                    inner: i + 2..close,
                });
                i = close + 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn extract_links(source: &str, skip: &[bool]) -> Vec<InlineLinkSpan> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if skip[i] {
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(b"[[") && (i == 0 || bytes[i - 1] != b'!') {
            let line_end = source[i + 2..]
                .find('\n')
                .map_or(source.len(), |rel| i + 2 + rel);
            if let Some(close_rel) = source[i + 2..line_end].find("]]") {
                let full = i..i + 2 + close_rel + 2;
                let inner_raw = &source[i + 2..i + 2 + close_rel];
                let (inner, hidden) = if let Some(pipe_rel) = inner_raw.find('|') {
                    let alias_start = i + 2 + pipe_rel + 1;
                    (
                        alias_start..i + 2 + close_rel,
                        vec![
                            SyntaxMarker {
                                marker: i..alias_start,
                                caret_range: full.clone(),
                                structure: full.clone(),
                            },
                            SyntaxMarker {
                                marker: i + 2 + close_rel..full.end,
                                caret_range: full.clone(),
                                structure: full.clone(),
                            },
                        ],
                    )
                } else {
                    (
                        i + 2..i + 2 + close_rel,
                        vec![
                            SyntaxMarker {
                                marker: i..i + 2,
                                caret_range: full.clone(),
                                structure: full.clone(),
                            },
                            SyntaxMarker {
                                marker: i + 2 + close_rel..full.end,
                                caret_range: full.clone(),
                                structure: full.clone(),
                            },
                        ],
                    )
                };
                if !inner.is_empty() {
                    out.push(InlineLinkSpan {
                        full: full.clone(),
                        inner,
                        hidden,
                    });
                }
                i = full.end;
                continue;
            }
        }

        if bytes[i] == b'[' && (i == 0 || bytes[i - 1] != b'!') {
            let line_end = source[i + 1..]
                .find('\n')
                .map_or(source.len(), |rel| i + 1 + rel);
            if let Some(label_end_rel) = source[i + 1..line_end].find("](")
                && !source[i + 1..i + 1 + label_end_rel].contains('[')
            {
                let url_start = i + 1 + label_end_rel + 2;
                if let Some(url_end_rel) = source[url_start..line_end].find(')') {
                    let full = i..url_start + url_end_rel + 1;
                    let inner = i + 1..i + 1 + label_end_rel;
                    if !inner.is_empty() {
                        out.push(InlineLinkSpan {
                            full: full.clone(),
                            inner: inner.clone(),
                            hidden: vec![
                                SyntaxMarker {
                                    marker: i..i + 1,
                                    caret_range: full.clone(),
                                    structure: full.clone(),
                                },
                                SyntaxMarker {
                                    marker: inner.end..full.end,
                                    caret_range: full.clone(),
                                    structure: full.clone(),
                                },
                            ],
                        });
                    }
                    i = full.end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn extract_callouts(source: &str, skip: &[bool]) -> Vec<CalloutSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let lines: Vec<(usize, &str)> = source
        .split_inclusive('\n')
        .map(|line| {
            let start = offset;
            offset += line.len();
            (start, line)
        })
        .collect();

    let mut i = 0;
    while i < lines.len() {
        let (line_start, line) = lines[i];
        if skip.get(line_start).copied().unwrap_or(false) {
            i += 1;
            continue;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let Some(after_gt) = trimmed.strip_prefix('>') else {
            i += 1;
            continue;
        };
        let after_ws = after_gt.trim_start_matches([' ', '\t']);
        if let Some(rest) = after_ws.strip_prefix("[!")
            && let Some(close) = rest.find(']')
            && !rest[..close].is_empty()
            && rest[..close]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            let kind = rest[..close].to_string();
            let category = CalloutCategory::from_kind(&kind);
            let badge_start = line_start + trimmed.len() - after_ws.len();
            let badge_end = badge_start + 2 + close + 1;

            let mut end_idx = i;
            let mut body_lines = Vec::new();
            while end_idx + 1 < lines.len() {
                let (next_start, next_line) = lines[end_idx + 1];
                if skip.get(next_start).copied().unwrap_or(false) {
                    break;
                }
                let indented = next_line.trim_start_matches([' ', '\t']);
                let Some(body) = indented.strip_prefix('>') else {
                    break;
                };
                let prefix_start = next_start + next_line.len() - indented.len();
                let prefix_end = prefix_start + 1 + usize::from(body.starts_with([' ', '\t']));
                let next_trimmed_end = next_start + next_line.trim_end_matches(['\r', '\n']).len();
                body_lines.push(QuoteLine {
                    prefix: prefix_start..prefix_end,
                    line: next_start..next_trimmed_end,
                });
                end_idx += 1;
            }
            let (last_start, last_line) = lines[end_idx];
            let block_end = last_start + last_line.trim_end_matches(['\r', '\n']).len();
            out.push(CalloutSpan {
                block_range: line_start..block_end,
                badge_range: line_start..badge_end,
                body_lines,
                kind,
                category,
            });
            i = end_idx + 1;
            continue;
        }
        i += 1;
    }
    out
}

fn extract_blockquotes(
    source: &str,
    skip: &[bool],
    callouts: &[CalloutSpan],
) -> Vec<BlockquoteSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let lines: Vec<(usize, &str)> = source
        .split_inclusive('\n')
        .map(|line| {
            let start = offset;
            offset += line.len();
            (start, line)
        })
        .collect();

    let mut i = 0;
    let mut callout_idx = 0usize;
    let in_callout = |offset: usize, callout_idx: &mut usize| -> bool {
        while *callout_idx < callouts.len() && callouts[*callout_idx].block_range.end < offset {
            *callout_idx += 1;
        }
        callouts
            .get(*callout_idx)
            .is_some_and(|c| offset >= c.block_range.start && offset <= c.block_range.end)
    };
    while i < lines.len() {
        let (line_start, line) = lines[i];
        if skip.get(line_start).copied().unwrap_or(false)
            || in_callout(line_start, &mut callout_idx)
        {
            i += 1;
            continue;
        }
        let indented = line.trim_start_matches([' ', '\t']);
        let Some(after_gt) = indented.strip_prefix('>') else {
            i += 1;
            continue;
        };
        let mut quote_lines = Vec::new();
        let prefix_start = line_start + line.len() - indented.len();
        let prefix_end = prefix_start + 1 + usize::from(after_gt.starts_with([' ', '\t']));
        let line_trimmed_end = line_start + line.trim_end_matches(['\r', '\n']).len();
        quote_lines.push(QuoteLine {
            prefix: prefix_start..prefix_end,
            line: line_start..line_trimmed_end,
        });

        let mut end_idx = i;
        while end_idx + 1 < lines.len() {
            let (next_start, next_line) = lines[end_idx + 1];
            if skip.get(next_start).copied().unwrap_or(false)
                || in_callout(next_start, &mut callout_idx)
            {
                break;
            }
            let next_indented = next_line.trim_start_matches([' ', '\t']);
            let Some(next_after_gt) = next_indented.strip_prefix('>') else {
                break;
            };
            let p_start = next_start + next_line.len() - next_indented.len();
            let p_end = p_start + 1 + usize::from(next_after_gt.starts_with([' ', '\t']));
            let next_trimmed_end = next_start + next_line.trim_end_matches(['\r', '\n']).len();
            quote_lines.push(QuoteLine {
                prefix: p_start..p_end,
                line: next_start..next_trimmed_end,
            });
            end_idx += 1;
        }
        let (last_start, last_line) = lines[end_idx];
        let block_end = last_start + last_line.trim_end_matches(['\r', '\n']).len();
        out.push(BlockquoteSpan {
            block_range: line_start..block_end,
            lines: quote_lines,
        });
        i = end_idx + 1;
    }
    out
}
