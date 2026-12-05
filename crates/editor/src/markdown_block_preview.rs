use std::{ops::Range, sync::Arc};

use collections::{HashMap, HashSet};
use gpui::{
    App, AppContext as _, Context, Entity, Pixels, RenderImage, SharedString, Size, Subscription,
};
use language::{Buffer, BufferEvent, Point, ToOffset as _};
use markdown::{
    Markdown, MarkdownOptions,
    parser::{CodeBlockKind, MarkdownEvent, MarkdownTag, MarkdownTagEnd},
};
use multi_buffer::{Anchor, MultiBufferOffset, MultiBufferSnapshot, ToOffset};
use parking_lot::Mutex;

use crate::{
    Editor, RowExt, SelectionEffects,
    display_map::{Block, BlockId, BlockPlacement, CustomBlockId, ToDisplayPoint},
    markdown_preview::is_standalone_on_lines,
};

#[path = "markdown_block_preview_render.rs"]
mod render;
#[cfg(test)]
#[path = "markdown_block_preview_tests.rs"]
mod tests;

pub(crate) struct MarkdownBlockPreviews {
    buffer: Entity<Buffer>,
    version: Option<clock::Global>,
    previews: Vec<BlockPreview>,
    blocks: HashSet<CustomBlockId>,
    active: Vec<ActivePreviewBlock>,
    /// Same source and placement can keep the existing renderer across offset shifts.
    active_fingerprint: Vec<(PreviewKind, SharedString, BlockPreviewPlacement)>,
    deferred_ime_refresh: bool,
    _subscription: Subscription,
}

const MAX_MERMAID_SOURCE_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockPreviewPlacement {
    Replace,
    LiveBelow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActivePreviewBlock {
    source: Range<usize>,
    placement: BlockPreviewPlacement,
}

impl ActivePreviewBlock {
    fn changed_placement(&self, previous: &[Self]) -> bool {
        previous.iter().any(|block| {
            block.placement != self.placement
                && block.source.start < self.source.end
                && self.source.start < block.source.end
        })
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum PreviewKind {
    Mermaid,
    Frontmatter,
    MathBlock,
    Rule,
    ImageBlock { standalone: bool },
}

fn preview_placement_key(
    placement: &BlockPlacement<Anchor>,
    snapshot: &MultiBufferSnapshot,
) -> Option<(MultiBufferOffset, Option<MultiBufferOffset>)> {
    match placement {
        BlockPlacement::Replace(range) => Some((
            range.start().to_offset(snapshot),
            Some(range.end().to_offset(snapshot)),
        )),
        BlockPlacement::Below(anchor) => Some((anchor.to_offset(snapshot), None)),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PreviewRange {
    source: Range<usize>,
    kind: PreviewKind,
    image_dest: Option<SharedString>,
    image_alt: Option<SharedString>,
}

#[derive(Clone)]
pub(super) enum PreviewContent {
    Mermaid(Entity<Markdown>),
    Image {
        source: SharedString,
        dest: SharedString,
        alt: SharedString,
    },
    Plain(SharedString),
}

impl PreviewContent {
    pub(super) fn source<'a>(&'a self, cx: &'a App) -> &'a str {
        match self {
            Self::Mermaid(view) => view.read(cx).source().as_ref(),
            Self::Image { source, .. } => source.as_ref(),
            Self::Plain(text) => text.as_ref(),
        }
    }

    #[cfg(test)]
    pub(super) fn mermaid_view(&self) -> Option<&Entity<Markdown>> {
        match self {
            Self::Mermaid(view) => Some(view),
            _ => None,
        }
    }
}

pub(super) type SharedLastGoodPreview = Arc<Mutex<Option<(Arc<RenderImage>, Size<Pixels>)>>>;

struct BlockPreview {
    start: language::Anchor,
    range: PreviewRange,
    content: PreviewContent,
    math_latex: Option<String>,
    last_good: SharedLastGoodPreview,
    _subscription: Option<Subscription>,
}

fn extract_image_alt(slice: &str) -> SharedString {
    let raw = slice
        .strip_prefix("![")
        .and_then(|rest| rest.find("](").map(|ix| &rest[..ix]))
        .unwrap_or("")
        .trim();
    SharedString::from(raw.to_string())
}

#[cfg(test)]
fn preview_ranges(source: &str) -> Vec<PreviewRange> {
    let events = markdown::parser::parse_markdown_events_with_metadata(source);
    let math = markdown::math::math_ranges(source);
    preview_ranges_from_parsed(source, &events, &math)
}

fn preview_ranges_from_parsed(
    source: &str,
    events: &[(Range<usize>, MarkdownEvent)],
    math_spans: &[markdown::math::MathRange],
) -> Vec<PreviewRange> {
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut table_depth = 0usize;
    let mut code_depth = 0usize;
    for (range, event) in events {
        match event {
            MarkdownEvent::Start(tag) => {
                match tag {
                    MarkdownTag::Table(_) => table_depth += 1,
                    MarkdownTag::CodeBlock { .. } => code_depth += 1,
                    _ => {}
                }
                match tag {
                    MarkdownTag::CodeBlock {
                        kind: CodeBlockKind::FencedLang(language),
                        metadata,
                    } if depth == 0
                        && language.as_ref().eq_ignore_ascii_case("mermaid")
                        && metadata.is_fenced_closed
                        && range.len() <= MAX_MERMAID_SOURCE_BYTES =>
                    {
                        let end = source[range.clone()].trim_end_matches(['\r', '\n']).len()
                            + range.start;
                        ranges.push(PreviewRange {
                            source: range.start..end,
                            kind: PreviewKind::Mermaid,
                            image_dest: None,
                            image_alt: None,
                        });
                    }
                    MarkdownTag::MetadataBlock(_)
                        if depth == 0 && range.start == 0 && source.starts_with("---") =>
                    {
                        let end = source[range.clone()].trim_end_matches(['\r', '\n']).len()
                            + range.start;
                        ranges.push(PreviewRange {
                            source: range.start..end,
                            kind: PreviewKind::Frontmatter,
                            image_dest: None,
                            image_alt: None,
                        });
                    }
                    MarkdownTag::Image { dest_url, .. } if table_depth == 0 && code_depth == 0 => {
                        let end = source[range.clone()].trim_end_matches(['\r', '\n']).len()
                            + range.start;
                        let image_range = range.start..end;
                        if end > range.start
                            && !ranges.iter().any(|existing| {
                                existing.source.start < image_range.end
                                    && image_range.start < existing.source.end
                            })
                        {
                            let standalone = is_standalone_on_lines(source, &image_range);
                            let alt = source
                                .get(image_range.clone())
                                .map(extract_image_alt)
                                .unwrap_or_default();
                            ranges.push(PreviewRange {
                                source: image_range,
                                kind: PreviewKind::ImageBlock { standalone },
                                image_dest: Some(dest_url.clone()),
                                image_alt: Some(alt),
                            });
                        }
                    }
                    _ => {}
                }
                depth += 1;
            }
            MarkdownEvent::End(end_tag) => {
                depth = depth.saturating_sub(1);
                match end_tag {
                    MarkdownTagEnd::Table => table_depth = table_depth.saturating_sub(1),
                    MarkdownTagEnd::CodeBlock => code_depth = code_depth.saturating_sub(1),
                    _ => {}
                }
            }
            MarkdownEvent::Rule
                if depth == 0 && (range.start > 0 || !source.starts_with("---")) =>
            {
                let end = source[range.clone()].trim_end_matches(['\r', '\n']).len() + range.start;
                if end > range.start {
                    ranges.push(PreviewRange {
                        source: range.start..end,
                        kind: PreviewKind::Rule,
                        image_dest: None,
                        image_alt: None,
                    });
                }
            }
            _ => {}
        }
    }
    for math in math_spans {
        if !math.display {
            continue;
        }
        let overlaps_existing = ranges.iter().any(|existing| {
            existing.source.start < math.source.end && math.source.start < existing.source.end
        });
        if !overlaps_existing {
            ranges.push(PreviewRange {
                source: math.source.clone(),
                kind: PreviewKind::MathBlock,
                image_dest: None,
                image_alt: None,
            });
        }
    }
    ranges.sort_by_key(|r| r.source.start);
    ranges
}

impl BlockPreview {
    fn source_caret_offset(&self, source: &str) -> usize {
        let relative_offset = match self.range.kind {
            PreviewKind::Frontmatter => source.find('\n').map_or(0, |newline| newline + 1),
            PreviewKind::Mermaid => source
                .split_once('\n')
                .filter(|(_, rest)| rest.contains('\n'))
                .map_or(0, |(fence, _)| fence.len() + 1),
            PreviewKind::MathBlock => source
                .strip_prefix("$$")
                .and_then(|source| source.strip_suffix("$$"))
                .map_or(0, |latex| {
                    let trimmed = latex.trim_start();
                    if trimmed.is_empty() {
                        2
                    } else {
                        2 + latex.len() - trimmed.len()
                    }
                }),
            _ => 0,
        };
        self.range.source.start + relative_offset
    }

    fn new(
        start: language::Anchor,
        mut range: PreviewRange,
        source: &str,
        last_good: SharedLastGoodPreview,
        cx: &mut Context<Editor>,
    ) -> Self {
        let slice = &source[range.source.clone()];
        let math_latex = (range.kind == PreviewKind::MathBlock).then(|| {
            slice
                .strip_prefix("$$")
                .and_then(|s| s.strip_suffix("$$"))
                .unwrap_or(slice)
                .trim()
                .to_string()
        });
        let (content, subscription) = match range.kind {
            PreviewKind::Mermaid => {
                let view = cx.new(|cx| {
                    Markdown::new_with_options(
                        slice.to_string().into(),
                        None,
                        None,
                        MarkdownOptions {
                            render_mermaid_diagrams: true,
                            render_metadata_blocks: false,
                            defer_parsing: false,
                            ..Default::default()
                        },
                        cx,
                    )
                });
                let subscription = cx.observe(&view, |_, _, cx| cx.notify());
                (PreviewContent::Mermaid(view), Some(subscription))
            }
            PreviewKind::ImageBlock { .. } => {
                let dest = range.image_dest.take().unwrap_or_default();
                let alt = range.image_alt.take().unwrap_or_default();
                (
                    PreviewContent::Image {
                        source: slice.to_string().into(),
                        dest,
                        alt,
                    },
                    None,
                )
            }
            PreviewKind::Frontmatter | PreviewKind::MathBlock | PreviewKind::Rule => {
                (PreviewContent::Plain(slice.to_string().into()), None)
            }
        };
        Self {
            start,
            range,
            content,
            math_latex,
            last_good,
            _subscription: subscription,
        }
    }
}

impl MarkdownBlockPreviews {
    fn update_document(
        &mut self,
        parsed: Option<Arc<crate::markdown_preview::SharedMarkdownParse>>,
        cx: &mut Context<Editor>,
    ) -> bool {
        let version = self.buffer.read(cx).version();
        if self.version.as_ref() == Some(&version) {
            return false;
        }
        let previous = std::mem::take(&mut self.previews);
        if let Some(parsed) = parsed {
            let snapshot = self.buffer.read(cx).snapshot();
            let mut previous: HashMap<_, _> = previous
                .into_iter()
                .map(|preview| {
                    (
                        (preview.start.to_offset(&snapshot), preview.range.kind),
                        preview,
                    )
                })
                .collect();
            let source = &parsed.source;
            let ranges = preview_ranges_from_parsed(source, &parsed.events, &parsed.math);
            self.previews = ranges
                .into_iter()
                .map(|range| {
                    let start = snapshot.anchor_after(range.source.start);
                    let previous = previous.remove(&(range.source.start, range.kind));
                    let last_good = if let Some(mut preview) = previous {
                        if preview.content.source(cx) == &source[range.source.clone()] {
                            preview.range = range;
                            return preview;
                        }
                        preview.last_good
                    } else {
                        SharedLastGoodPreview::default()
                    };
                    BlockPreview::new(start, range, source, last_good, cx)
                })
                .collect();
        }
        self.version = Some(version);
        true
    }
}

fn selection_intersects_block(
    kind: PreviewKind,
    range: &Range<usize>,
    selections: &[Range<usize>],
) -> bool {
    let inclusive_end = matches!(kind, PreviewKind::Mermaid | PreviewKind::MathBlock);
    selections.iter().any(|selection| {
        if selection.is_empty() {
            if inclusive_end {
                selection.start >= range.start && selection.start <= range.end
            } else {
                range.contains(&selection.start)
            }
        } else {
            selection.start < range.end && selection.end > range.start
        }
    })
}

impl Editor {
    pub(crate) fn enable_markdown_block_previews(&mut self, cx: &mut Context<Self>) {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return;
        };
        if let Some(previous) = self.markdown_block_previews.take() {
            self.remove_blocks(previous.blocks, None, cx);
        }
        let subscription = cx.subscribe(&buffer, |editor, _, event, cx| {
            if matches!(
                event,
                BufferEvent::Edited { .. } | BufferEvent::LanguageChanged(_)
            ) {
                if matches!(event, BufferEvent::LanguageChanged(_))
                    && let Some(state) = editor.markdown_block_previews.as_mut()
                {
                    state.version = None;
                }
                editor.refresh_markdown_block_previews(cx);
            }
        });
        self.markdown_block_previews = Some(MarkdownBlockPreviews {
            buffer,
            version: None,
            previews: Vec::new(),
            blocks: HashSet::default(),
            active: Vec::new(),
            active_fingerprint: Vec::new(),
            deferred_ime_refresh: false,
            _subscription: subscription,
        });
        self.refresh_markdown_block_previews(cx);
    }

    pub(crate) fn disable_markdown_block_previews(&mut self, cx: &mut Context<Self>) {
        if let Some(previous) = self.markdown_block_previews.take() {
            self.remove_blocks(previous.blocks, None, cx);
        }
    }

    pub(crate) fn flush_markdown_after_ime(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_markdown_reveal(cx);
        if self
            .markdown_block_previews
            .as_ref()
            .is_some_and(|state| state.deferred_ime_refresh)
        {
            self.refresh_markdown_block_previews(cx);
        }
        // 组词期间表格会跳过重建，上屏后再补一次，避免表格停留在组词前的结构。
        self.refresh_markdown_tables(window, cx);
    }

    pub(crate) fn refresh_markdown_block_previews(&mut self, cx: &mut Context<Self>) {
        if self.is_markdown_composing(cx) {
            if let Some(state) = self.markdown_block_previews.as_mut() {
                state.deferred_ime_refresh = true;
            }
            return;
        }
        let Some(mut state) = self.markdown_block_previews.take() else {
            return;
        };
        let parsed = self.shared_markdown_parse(cx);
        state.deferred_ime_refresh = false;
        let changed = state.update_document(parsed, cx);
        let is_reading = self.is_markdown_reading();
        if !changed && !is_reading && self.selections.pending_anchor().is_some() {
            // Keep the layout stable while the editor resolves the mouse selection.
            self.markdown_block_previews = Some(state);
            return;
        }
        let selections = if is_reading {
            Vec::new()
        } else {
            let snapshot = self.buffer.read(cx).snapshot(cx);
            self.move_caret_past_frontmatter(&state, &snapshot, cx);
            self.selections
                .disjoint_anchors()
                .iter()
                .map(|selection| {
                    selection.start.to_offset(&snapshot).0..selection.end.to_offset(&snapshot).0
                })
                .collect::<Vec<_>>()
        };

        let mut new_active = Vec::new();
        for preview in &state.previews {
            let cursor_inside = !is_reading
                && selection_intersects_block(
                    preview.range.kind,
                    &preview.range.source,
                    &selections,
                );
            let placement = match preview.range.kind {
                PreviewKind::Frontmatter => (!cursor_inside
                    || self
                        .frontmatter_edit
                        .as_ref()
                        .is_some_and(|edit| edit.is_in_preview))
                .then_some(BlockPreviewPlacement::Replace),
                PreviewKind::Rule => (!cursor_inside).then_some(BlockPreviewPlacement::Replace),
                PreviewKind::MathBlock | PreviewKind::Mermaid => Some(if cursor_inside {
                    BlockPreviewPlacement::LiveBelow
                } else {
                    BlockPreviewPlacement::Replace
                }),
                PreviewKind::ImageBlock { standalone } => {
                    if !cursor_inside && standalone {
                        Some(BlockPreviewPlacement::Replace)
                    } else {
                        Some(BlockPreviewPlacement::LiveBelow)
                    }
                }
            };
            if let Some(placement) = placement {
                new_active.push(ActivePreviewBlock {
                    source: preview.range.source.clone(),
                    placement,
                });
            }
        }

        let new_fingerprint = new_active
            .iter()
            .filter_map(|entry| {
                let preview = state
                    .previews
                    .iter()
                    .find(|preview| preview.range.source == entry.source)?;
                Some((
                    preview.range.kind,
                    SharedString::from(preview.content.source(cx)),
                    entry.placement,
                ))
            })
            .collect::<Vec<_>>();
        let needs_rebuild = new_fingerprint != state.active_fingerprint;
        if needs_rebuild || new_active != state.active {
            let viewport_lock = needs_rebuild
                .then(|| {
                    self.markdown_preview_viewport_lock(&state.active, &new_active, &selections, cx)
                })
                .flatten();

            state.active = new_active;
            state.active_fingerprint = new_fingerprint;
            self.reconcile_markdown_block_previews(&mut state, needs_rebuild, cx);

            if let Some((anchor, scroll_x, delta_from_top)) = viewport_lock {
                let new_snapshot = self.display_snapshot(cx);
                self.scroll_manager.lock_anchor_viewport_offset(
                    anchor,
                    scroll_x,
                    delta_from_top,
                    &new_snapshot,
                    cx,
                );
            }
        }
        self.markdown_block_previews = Some(state);
    }

    fn move_caret_past_frontmatter(
        &mut self,
        state: &MarkdownBlockPreviews,
        snapshot: &MultiBufferSnapshot,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = state
            .previews
            .first()
            .filter(|preview| preview.range.kind == PreviewKind::Frontmatter)
        else {
            return;
        };
        let [selection] = self.selections.disjoint_anchors() else {
            return;
        };
        let start = MultiBufferOffset(preview.range.source.start);
        if self.selections.pending_anchor().is_some()
            || selection.start.to_offset(snapshot) != start
            || selection.end.to_offset(snapshot) != start
        {
            return;
        }
        let end = MultiBufferOffset(preview.range.source.end);
        let closing_row = snapshot.offset_to_point(end).row;
        if closing_row >= snapshot.max_point().row {
            return;
        }

        // 属性卡片占据的显示位置对应整段 YAML，空光标放到下一行才能安全输入。
        let body = snapshot.point_to_offset(Point::new(closing_row + 1, 0));
        let display = self.display_snapshot(cx);
        self.selections.change_with(&display, |selections| {
            selections.select_ranges([body..body]);
        });
    }

    fn markdown_preview_viewport_lock(
        &mut self,
        previous: &[ActivePreviewBlock],
        next: &[ActivePreviewBlock],
        selections: &[Range<usize>],
        cx: &mut Context<Self>,
    ) -> Option<(Anchor, f64, f64)> {
        let snapshot = self.display_snapshot(cx);
        let scroll = self.scroll_manager.scroll_position(&snapshot, cx);
        let visible_rows = self.visible_line_count()?;
        let lock_if_visible = |offset| {
            let anchor = snapshot
                .buffer_snapshot()
                .anchor_before(MultiBufferOffset(offset));
            let delta = anchor.to_display_point(&snapshot).row().as_f64() - scroll.y;
            (0.0..visible_rows)
                .contains(&delta)
                .then_some((anchor, scroll.x, delta))
        };
        if let Some(lock) = next
            .iter()
            .filter(|block| {
                block.placement == BlockPreviewPlacement::LiveBelow
                    && block.changed_placement(previous)
            })
            .find_map(|block| lock_if_visible(block.source.start))
        {
            return Some(lock);
        }
        if let [cursor] = selections
            && cursor.is_empty()
            && next.iter().any(|block| {
                block.placement == BlockPreviewPlacement::Replace
                    && block.source.end <= cursor.start
                    && block.changed_placement(previous)
            })
        {
            lock_if_visible(cursor.start)
        } else {
            None
        }
    }

    fn reconcile_markdown_block_previews(
        &mut self,
        state: &mut MarkdownBlockPreviews,
        refresh_renderers: bool,
        cx: &mut Context<Self>,
    ) {
        let mut remove = std::mem::take(&mut state.blocks);
        let display = self.display_snapshot(cx);
        let mut existing: HashMap<_, _> = remove
            .iter()
            .filter_map(|id| {
                let Block::Custom(block) = display.block_for_id(BlockId::Custom(*id))? else {
                    return None;
                };
                let key = preview_placement_key(&block.placement, display.buffer_snapshot())?;
                Some((key, *id))
            })
            .collect();
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let mut insert = Vec::new();
        let mut renderers = HashMap::default();
        let mut previews = state.previews.iter().enumerate().peekable();
        for entry in &state.active {
            while previews
                .peek()
                .is_some_and(|(_, preview)| preview.range.source.start < entry.source.start)
            {
                previews.next();
            }
            if let Some(&(ix, preview)) = previews
                .peek()
                .filter(|(_, preview)| preview.range.source == entry.source)
            {
                let source = preview.content.source(cx);
                let Some((last, _)) = source.char_indices().next_back() else {
                    continue;
                };
                let start = snapshot.anchor_before(MultiBufferOffset(preview.range.source.start));
                let end =
                    snapshot.anchor_before(MultiBufferOffset(preview.range.source.start + last));
                let edit_at =
                    snapshot.anchor_before(MultiBufferOffset(preview.source_caret_offset(source)));
                let block = render::preview_block(
                    ix,
                    start..end,
                    edit_at,
                    preview.range.kind,
                    entry.placement,
                    preview.content.clone(),
                    preview.math_latex.clone(),
                    preview.last_good.clone(),
                    cx.weak_entity(),
                );
                if let Some(id) = preview_placement_key(&block.placement, &snapshot)
                    .and_then(|key| existing.remove(&key))
                {
                    remove.remove(&id);
                    state.blocks.insert(id);
                    if refresh_renderers {
                        renderers.insert(id, block.render);
                    }
                } else {
                    insert.push(block);
                }
            }
        }
        if !remove.is_empty() {
            self.remove_blocks(remove, None, cx);
        }
        if !insert.is_empty() {
            state.blocks.extend(self.insert_blocks(insert, None, cx));
        }
        if !renderers.is_empty() {
            self.replace_blocks(renderers, None, cx);
        }
    }

    pub(crate) fn edit_markdown_preview(
        &mut self,
        anchor: Anchor,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        window.focus(&self.focus_handle, cx);
        self.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
            selections.preserve_buffer_positions();
            selections.select_anchor_ranges([anchor..anchor]);
        });
    }

    pub fn is_frontmatter_collapsed(&self) -> bool {
        self.frontmatter_collapsed
    }

    pub fn toggle_frontmatter_collapsed(&mut self, cx: &mut Context<Self>) {
        self.frontmatter_collapsed = !self.frontmatter_collapsed;
        self.refresh_frontmatter_view(cx);
    }

    pub(crate) fn has_frontmatter_preview(&self) -> bool {
        self.markdown_block_previews.as_ref().is_some_and(|state| {
            state
                .previews
                .iter()
                .any(|preview| preview.range.kind == PreviewKind::Frontmatter)
        })
    }

    pub(crate) fn refresh_frontmatter_view(&mut self, cx: &mut Context<Self>) {
        self.refresh_markdown_block_previews(cx);
        if let Some(mut state) = self.markdown_block_previews.take() {
            self.reconcile_markdown_block_previews(&mut state, true, cx);
            self.markdown_block_previews = Some(state);
        }
        cx.notify();
    }
}
