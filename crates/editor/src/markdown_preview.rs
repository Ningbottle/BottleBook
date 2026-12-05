use std::{
    ops::Range,
    sync::{Arc, OnceLock},
};

use gpui::{App, Context, EntityId, EntityInputHandler as _, Window};
use markdown::parser::{
    MarkdownEvent, MarkdownTag, MarkdownTagEnd, parse_markdown_events_with_metadata,
};

use crate::{Editor, markdown_reveal::is_markdown_buffer};

#[derive(Clone)]
pub(crate) struct SharedMarkdownParse {
    pub(crate) buffer_id: EntityId,
    pub(crate) version: clock::Global,
    pub(crate) source: Arc<str>,
    pub(crate) events: Arc<[(Range<usize>, MarkdownEvent)]>,
    pub(crate) math: Arc<[markdown::math::MathRange]>,
    numbered_rows: OnceLock<Vec<u32>>,
}

impl SharedMarkdownParse {
    pub(crate) fn numbered_rows(&self) -> &[u32] {
        self.numbered_rows.get_or_init(|| {
            let mut blocks = self
                .events
                .iter()
                .filter_map(|(range, event)| match event {
                    MarkdownEvent::Start(
                        MarkdownTag::MetadataBlock(_)
                        | MarkdownTag::Table(_)
                        | MarkdownTag::CodeBlock { .. },
                    ) => Some(range.clone()),
                    MarkdownEvent::Start(MarkdownTag::Image { .. })
                        if is_standalone_on_lines(&self.source, range) =>
                    {
                        Some(range.clone())
                    }
                    _ => None,
                })
                .chain(
                    self.math
                        .iter()
                        .filter(|span| span.display)
                        .map(|span| span.source.clone()),
                )
                .collect::<Vec<_>>();
            blocks.sort_unstable_by_key(|range| range.start);
            let mut blocks = blocks.into_iter().peekable();
            let mut line_end = 0;
            let mut block_end = 0;
            let mut rows = Vec::new();
            for (row, line) in self.source.split_inclusive('\n').enumerate() {
                if line_end >= block_end && !line.trim().is_empty() {
                    rows.push(row as u32);
                }
                line_end += line.len();
                while let Some(block) = blocks.next_if(|range| range.start < line_end) {
                    block_end = block_end.max(block.end);
                }
            }
            rows
        })
    }
}

pub(crate) fn is_standalone_on_lines(source: &str, range: &Range<usize>) -> bool {
    let line_start = source[..range.start].rfind('\n').map_or(0, |ix| ix + 1);
    let line_end = source[range.end..]
        .find('\n')
        .map_or(source.len(), |ix| range.end + ix);
    source[line_start..range.start].trim().is_empty()
        && source[range.end..line_end].trim().is_empty()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorMarkdownHeading {
    pub level: u8,
    pub title: String,
    pub row: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownEditMode {
    LivePreview,
    Reading,
    Source,
}

#[cfg(test)]
#[path = "markdown_preview_tests.rs"]
mod tests;

pub fn extract_markdown_headings_with_parser(
    source: &str,
    offset_to_row: impl FnMut(usize) -> u32,
) -> Vec<EditorMarkdownHeading> {
    let events = parse_markdown_events_with_metadata(source);
    extract_headings_from_events(source, &events, offset_to_row)
}

pub(crate) fn is_bare_heading_marker(source: &str) -> bool {
    let source = source.trim_start_matches([' ', '\t']);
    let marker = source.trim_end_matches(['\r', '\n']);
    !marker.is_empty() && marker.bytes().all(|byte| byte == b'#')
}

pub(crate) fn extract_headings_from_events(
    source: &str,
    events: &[(Range<usize>, MarkdownEvent)],
    mut offset_to_row: impl FnMut(usize) -> u32,
) -> Vec<EditorMarkdownHeading> {
    let mut headings = Vec::new();
    let mut metadata_depth = 0usize;
    let mut active_heading: Option<(u8, usize, String)> = None;

    for (range, event) in events {
        match event {
            MarkdownEvent::Start(MarkdownTag::MetadataBlock(_)) => {
                metadata_depth += 1;
            }
            MarkdownEvent::End(MarkdownTagEnd::MetadataBlock(_)) => {
                metadata_depth = metadata_depth.saturating_sub(1);
            }
            _ if metadata_depth > 0 => {}
            MarkdownEvent::Start(MarkdownTag::Heading { level, .. }) => {
                if active_heading.is_none() && !is_bare_heading_marker(&source[range.clone()]) {
                    active_heading = Some((*level as u8, range.start, String::new()));
                }
            }
            MarkdownEvent::End(MarkdownTagEnd::Heading(_)) => {
                if let Some((level, start_offset, raw_title)) = active_heading.take() {
                    let title = raw_title.trim();
                    if !title.is_empty() {
                        headings.push(EditorMarkdownHeading {
                            level,
                            title: title.to_string(),
                            row: offset_to_row(start_offset),
                        });
                    }
                }
            }
            MarkdownEvent::Text | MarkdownEvent::Code | MarkdownEvent::InlineHtml => {
                if let Some((_, _, title)) = &mut active_heading
                    && let Some(slice) = source.get(range.clone())
                {
                    title.push_str(slice);
                }
            }
            MarkdownEvent::SubstitutedText(text) | MarkdownEvent::SubstitutedCode(text) => {
                if let Some((_, _, title)) = &mut active_heading {
                    title.push_str(text);
                }
            }
            MarkdownEvent::SoftBreak | MarkdownEvent::HardBreak => {
                if let Some((_, _, title)) = &mut active_heading {
                    title.push(' ');
                }
            }
            _ => {}
        }
    }

    headings
}

impl Editor {
    pub(crate) fn shared_markdown_parse(&mut self, cx: &App) -> Option<Arc<SharedMarkdownParse>> {
        let buffer = self.buffer.read(cx).as_singleton()?;
        if !is_markdown_buffer(&buffer, cx) {
            self.markdown_parse_cache = None;
            return None;
        }
        let buffer_id = buffer.entity_id();
        let (version, source) = {
            let buf = buffer.read(cx);
            let version = buf.version();
            if let Some(cached) = &self.markdown_parse_cache
                && cached.buffer_id == buffer_id
                && cached.version == version
            {
                return Some(Arc::clone(cached));
            }
            (version, Arc::<str>::from(buf.text()))
        };
        let events: Arc<[(Range<usize>, MarkdownEvent)]> =
            Arc::from(parse_markdown_events_with_metadata(&source));
        let math: Arc<[markdown::math::MathRange]> =
            Arc::from(markdown::math::math_ranges(&source));
        let parsed = Arc::new(SharedMarkdownParse {
            buffer_id,
            version,
            source,
            events,
            math,
            numbered_rows: OnceLock::new(),
        });
        self.markdown_parse_cache = Some(Arc::clone(&parsed));
        Some(parsed)
    }

    /// 组词期间每个按键都会推进缓冲区版本；行号只需编号行，沿用上一份解析，
    /// 免得逐键全文重解析，上屏后按新版本重算。
    pub(crate) fn markdown_parse_for_line_numbers(
        &mut self,
        cx: &App,
    ) -> Option<Arc<SharedMarkdownParse>> {
        let buffer_id = self.buffer.read(cx).as_singleton()?.entity_id();
        if self.is_markdown_composing(cx)
            && let Some(cached) = self.markdown_parse_cache.as_ref()
            && cached.buffer_id == buffer_id
        {
            return Some(Arc::clone(cached));
        }
        self.shared_markdown_parse(cx)
    }

    pub fn markdown_headings(
        &mut self,
        cx: &App,
    ) -> Option<(EntityId, clock::Global, Vec<EditorMarkdownHeading>)> {
        let parsed = self.shared_markdown_parse(cx)?;
        let buffer = self.buffer.read(cx).as_singleton()?;
        let snapshot = buffer.read(cx).snapshot();
        let headings = extract_headings_from_events(&parsed.source, &parsed.events, |offset| {
            let clamped = offset.min(snapshot.len());
            snapshot.offset_to_point(clamped).row
        });
        Some((parsed.buffer_id, parsed.version.clone(), headings))
    }

    /// 原位 Markdown 呈现的唯一启用入口。只有完整模式的 singleton 缓冲区参与：
    /// 单行／自动高度输入框和多 excerpt 视图保持上游行为。
    pub(crate) fn enable_markdown_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.is_full() || self.buffer.read(cx).as_singleton().is_none() {
            return;
        }
        self.enable_markdown_reveal(cx);
        self.enable_markdown_tables(window, cx);
        self.enable_markdown_block_previews(cx);
    }
}

impl Editor {
    pub fn markdown_edit_mode(&self, cx: &App) -> Option<MarkdownEditMode> {
        if !self.mode.is_full() {
            return None;
        }
        let buffer = self.buffer.read(cx).as_singleton()?;
        if !is_markdown_buffer(&buffer, cx) {
            return None;
        }
        Some(match &self.markdown_reveal {
            Some(reveal) if reveal.is_reading => MarkdownEditMode::Reading,
            Some(_) => MarkdownEditMode::LivePreview,
            None => MarkdownEditMode::Source,
        })
    }

    pub(crate) fn is_markdown_reading(&self) -> bool {
        self.markdown_reveal
            .as_ref()
            .is_some_and(|reveal| reveal.is_reading)
    }

    pub fn toggle_markdown_reading(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = match self.markdown_edit_mode(cx) {
            Some(MarkdownEditMode::Reading) => MarkdownEditMode::LivePreview,
            Some(_) => MarkdownEditMode::Reading,
            None => return,
        };
        self.set_markdown_edit_mode(mode, window, cx);
        window.focus(&self.focus_handle, cx);
    }

    pub fn set_markdown_edit_mode(
        &mut self,
        mode: MarkdownEditMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current_mode) = self.markdown_edit_mode(cx) else {
            return;
        };
        if current_mode == mode {
            return;
        }
        self.unmark_text(window, cx);
        self.clear_frontmatter_edit(cx);
        if mode != MarkdownEditMode::LivePreview {
            self.finish_markdown_table_cell(window, cx);
        }
        if mode == MarkdownEditMode::Source {
            self.disable_markdown_preview(cx);
        } else {
            if current_mode == MarkdownEditMode::Source {
                self.enable_markdown_preview(window, cx);
            }
            let is_reading = mode == MarkdownEditMode::Reading;
            if let Some(reveal) = self.markdown_reveal.as_mut()
                && reveal.is_reading != is_reading
            {
                reveal.is_reading = is_reading;
                self.flush_markdown_reveal(cx);
                self.refresh_markdown_block_previews(cx);
                self.refresh_markdown_tables(window, cx);
            }
        }
        cx.notify();
    }

    pub fn disable_markdown_preview(&mut self, cx: &mut Context<Self>) {
        self.disable_markdown_reveal(cx);
        self.disable_markdown_tables(cx);
        self.disable_markdown_block_previews(cx);
        crate::markdown_math::MathSvgCache::release_editor(cx.entity_id(), cx);
        crate::markdown_image::NoteImageCache::release_editor(cx.entity_id(), cx);
    }
}
