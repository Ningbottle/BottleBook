use language::ToOffset as _;
use multi_buffer::ToOffset as _;

use super::*;
use crate::{
    markdown_reveal::{is_markdown_buffer, list_marker_parts},
    markdown_wikilinks::{MarkdownLinkTarget, extract_markdown_link_at},
};

impl Editor {
    pub fn toggle_markdown_task_checkbox(
        &mut self,
        _: &ToggleTaskCheckbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.manipulate_mutable_lines_in_markdown(window, cx, |lines| {
            for line in lines.iter_mut() {
                if let Some(updated) = toggle_task_line(line) {
                    *line = Cow::Owned(updated);
                }
            }
        });
    }

    pub(crate) fn toggle_task_checkbox_at(
        &mut self,
        anchor: Anchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let offset = anchor.to_offset(&snapshot).0;
        let text = snapshot
            .text_for_range(
                MultiBufferOffset(offset)..MultiBufferOffset((offset + 3).min(snapshot.len().0)),
            )
            .collect::<String>();
        let replacement = match text.as_str() {
            "[ ]" => "x",
            "[x]" | "[X]" => " ",
            _ => return,
        };
        self.finalize_last_transaction(cx);
        self.transact(window, cx, |editor, _, cx| {
            editor.buffer.update(cx, |buffer, cx| {
                buffer.edit(
                    [(
                        MultiBufferOffset(offset + 1)..MultiBufferOffset(offset + 2),
                        replacement,
                    )],
                    None,
                    cx,
                );
            });
        });
        self.finalize_last_transaction(cx);
    }

    pub fn toggle_markdown_block_quote(
        &mut self,
        _: &ToggleBlockQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.manipulate_mutable_lines_in_markdown(window, cx, |lines| {
            let all_lines_quoted = lines.iter().all(|line| line.starts_with('>'));

            for line in lines.iter_mut() {
                let stripped_line = match line.strip_prefix("> ").or_else(|| line.strip_prefix('>'))
                {
                    Some(rest) => rest.to_string(),
                    None => line.to_string(),
                };

                *line = if all_lines_quoted {
                    Cow::Owned(stripped_line)
                } else if stripped_line.trim().is_empty() {
                    Cow::Borrowed(">")
                } else {
                    Cow::Owned(format!("> {stripped_line}"))
                };
            }
        });
    }

    fn manipulate_mutable_lines_in_markdown<Fn>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        callback: Fn,
    ) where
        Fn: FnMut(&mut Vec<Cow<'_, str>>),
    {
        if !self.is_in_markdown_language(cx) {
            return;
        }

        self.manipulate_mutable_lines(window, cx, callback);
    }

    fn is_in_markdown_language(&self, cx: &mut App) -> bool {
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let head = self
            .selections
            .newest::<MultiBufferOffset>(&self.display_snapshot(cx))
            .head();
        snapshot
            .language_at(head)
            .is_some_and(|language| language.name() == "Markdown")
    }

    pub fn toggle_markdown_bold(
        &mut self,
        _: &ToggleBold,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_inline_wrap("**", window, cx);
    }

    pub fn toggle_markdown_italic(
        &mut self,
        _: &ToggleItalic,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_inline_wrap("*", window, cx);
    }

    pub fn toggle_markdown_strikethrough(
        &mut self,
        _: &ToggleStrikethrough,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_inline_wrap("~~", window, cx);
    }

    pub fn toggle_markdown_highlight(
        &mut self,
        _: &ToggleHighlight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_inline_wrap("==", window, cx);
    }

    pub fn toggle_markdown_inline_code(
        &mut self,
        _: &ToggleInlineCode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_inline_wrap("`", window, cx);
    }

    pub fn set_markdown_heading(
        &mut self,
        action: &SetMarkdownHeading,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let level = action.level;
        self.finalize_last_transaction(cx);
        self.manipulate_mutable_lines_in_markdown(window, cx, |lines| {
            for line in lines.iter_mut() {
                *line = Cow::Owned(set_heading_line(line, level));
            }
        });
        self.finalize_last_transaction(cx);
    }

    pub fn toggle_markdown_bullet_list(
        &mut self,
        _: &ToggleBulletList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finalize_last_transaction(cx);
        self.manipulate_mutable_lines_in_markdown(window, cx, |lines| {
            toggle_list_kind(lines, ListKind::Bullet);
        });
        self.finalize_last_transaction(cx);
    }

    pub fn toggle_markdown_ordered_list(
        &mut self,
        _: &ToggleOrderedList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finalize_last_transaction(cx);
        self.manipulate_mutable_lines_in_markdown(window, cx, |lines| {
            toggle_list_kind(lines, ListKind::Ordered);
        });
        self.finalize_last_transaction(cx);
    }

    pub fn toggle_markdown_task_list(
        &mut self,
        _: &ToggleTaskList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finalize_last_transaction(cx);
        self.manipulate_mutable_lines_in_markdown(window, cx, |lines| {
            toggle_list_kind(lines, ListKind::Task);
        });
        self.finalize_last_transaction(cx);
    }

    pub fn insert_markdown_table(
        &mut self,
        _: &InsertMarkdownTable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_markdown_block(
            "|  |  |  |\n| --- | --- | --- |\n|  |  |  |\n",
            2,
            window,
            cx,
        );
    }

    pub fn insert_markdown_code_block(
        &mut self,
        _: &InsertCodeBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_markdown_block("```\n\n```\n", 4, window, cx);
    }

    pub fn insert_markdown_math_block(
        &mut self,
        _: &InsertMathBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_markdown_block("$$\n\n$$\n", 3, window, cx);
    }

    pub fn insert_markdown_horizontal_rule(
        &mut self,
        _: &InsertHorizontalRule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_markdown_block("---\n", 4, window, cx);
    }

    pub fn insert_markdown_callout(
        &mut self,
        action: &InsertCallout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title_prefix = format!("> [!{}] ", callout_kind(action.category));
        let text = format!("{title_prefix}\n> \n");
        self.insert_markdown_block(&text, title_prefix.len(), window, cx);
    }

    pub fn insert_markdown_wikilink(
        &mut self,
        _: &InsertWikiLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_markdown_text("[[", 2, window, cx);
        self.trigger_completion_on_input("[[", true, window, cx);
    }

    pub fn copy_markdown_wikilink(
        &mut self,
        _: &CopyWikiLink,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((stem, _)) = self.current_note_link_parts(cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(format!("[[{stem}]]")));
        }
    }

    pub fn copy_markdown_link(
        &mut self,
        _: &CopyMarkdownLink,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((stem, rel_path)) = self.current_note_link_parts(cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(format!("[{stem}]({rel_path})")));
        }
    }

    pub fn copy_wikilink_at_cursor(
        &mut self,
        _: &CopyWikiLinkAtCursor,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = match self.markdown_link_target_at_cursor(cx) {
            Some(MarkdownLinkTarget::Wikilink {
                target, heading, ..
            }) => wikilink_text(&target, heading.as_deref()),
            Some(MarkdownLinkTarget::MarkdownPath {
                target, heading, ..
            }) => {
                let note = target.strip_suffix(".md").unwrap_or(&target);
                wikilink_text(note, heading.as_deref())
            }
            _ => return,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub fn copy_markdown_link_at_cursor(
        &mut self,
        _: &CopyMarkdownLinkAtCursor,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = match self.markdown_link_target_at_cursor(cx) {
            Some(MarkdownLinkTarget::ExternalUrl(url)) => format!("[{url}]({url})"),
            Some(MarkdownLinkTarget::Wikilink {
                target, heading, ..
            }) => {
                let path = if target.ends_with(".md") {
                    target.clone()
                } else {
                    format!("{target}.md")
                };
                format!("[{target}]({path}{})", heading_fragment(heading.as_deref()))
            }
            Some(MarkdownLinkTarget::MarkdownPath {
                target, heading, ..
            }) => {
                format!(
                    "[{target}]({target}{})",
                    heading_fragment(heading.as_deref())
                )
            }
            None => return,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn toggle_inline_wrap(&mut self, marker: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) || !self.is_in_markdown_language(cx) {
            return;
        }
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let selection = self
            .selections
            .newest::<MultiBufferOffset>(&self.display_snapshot(cx));
        let start = selection.start.0;
        let end = selection.end.0;
        let marker_len = marker.len();
        let text = snapshot
            .text_for_range(MultiBufferOffset(start)..MultiBufferOffset(end))
            .collect::<String>();
        let before = snapshot
            .text_for_range(
                MultiBufferOffset(start.saturating_sub(marker_len))..MultiBufferOffset(start),
            )
            .collect::<String>();
        let after = snapshot
            .text_for_range(
                MultiBufferOffset(end)..MultiBufferOffset((end + marker_len).min(snapshot.len().0)),
            )
            .collect::<String>();
        let (edits, new_range) = inline_wrap_edits(&text, &before, &after, start, end, marker);
        self.finalize_last_transaction(cx);
        self.transact(window, cx, |editor, window, cx| {
            editor.buffer.update(cx, |buffer, cx| {
                buffer.edit(
                    edits.into_iter().map(|(range, text)| {
                        (
                            MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                            text,
                        )
                    }),
                    None,
                    cx,
                );
            });
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([
                    MultiBufferOffset(new_range.start)..MultiBufferOffset(new_range.end)
                ]);
            });
        });
        self.finalize_last_transaction(cx);
    }

    fn insert_markdown_text(
        &mut self,
        text: &str,
        cursor_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) || !self.is_in_markdown_language(cx) {
            return;
        }
        self.finalize_last_transaction(cx);
        self.transact(window, cx, |editor, window, cx| {
            let selection = editor
                .selections
                .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
            let start = selection.start.0;
            editor.buffer.update(cx, |buffer, cx| {
                buffer.edit(
                    [(
                        MultiBufferOffset(selection.start.0)..MultiBufferOffset(selection.end.0),
                        text,
                    )],
                    None,
                    cx,
                );
            });
            let cursor = start + cursor_offset;
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(cursor)..MultiBufferOffset(cursor)]);
            });
        });
        self.finalize_last_transaction(cx);
    }

    fn insert_markdown_block(
        &mut self,
        text: &str,
        cursor_offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) || !self.is_in_markdown_language(cx) {
            return;
        }
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let start = self
            .selections
            .newest::<MultiBufferOffset>(&self.display_snapshot(cx))
            .start
            .0;
        let needs_newline = start > 0 && {
            let before = snapshot
                .text_for_range(MultiBufferOffset(start - 1)..MultiBufferOffset(start))
                .collect::<String>();
            before != "\n"
        };
        let (full, offset) = if needs_newline {
            (format!("\n{text}"), cursor_offset + 1)
        } else {
            (text.to_string(), cursor_offset)
        };
        self.insert_markdown_text(&full, offset, window, cx);
    }

    fn current_note_link_parts(&self, cx: &App) -> Option<(String, String)> {
        let buffer = self.buffer.read(cx).as_singleton()?;
        if !is_markdown_buffer(&buffer, cx) {
            return None;
        }
        let file = buffer.read(cx).file()?;
        let stem = Path::new(file.file_name(cx))
            .file_stem()?
            .to_str()?
            .to_string();
        let rel_path = file.path().as_unix_str().replace(' ', "%20");
        Some((stem, rel_path))
    }

    fn markdown_link_target_at_cursor(&self, cx: &App) -> Option<MarkdownLinkTarget> {
        let head = self.selections.newest_anchor().head();
        let (buffer, anchor) = self.buffer.read(cx).text_anchor_for_position(head, cx)?;
        let snapshot = buffer.read(cx).snapshot();
        if snapshot
            .language_at(anchor)
            .is_none_or(|lang| lang.name() != "Markdown")
        {
            return None;
        }
        let offset = anchor.to_offset(&snapshot);
        let point = snapshot.offset_to_point(offset);
        let line_start = snapshot.point_to_offset(language::Point::new(point.row, 0));
        let line_end = snapshot.point_to_offset(language::Point::new(
            point.row,
            snapshot.line_len(point.row),
        ));
        let line = snapshot
            .text_for_range(line_start..line_end)
            .collect::<String>();
        extract_markdown_link_at(&line, line_start, offset)
    }
}

fn toggle_task_line(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let indent_len = line.len() - trimmed.len();
    let bytes = trimmed.as_bytes();
    let mut marker_len = match bytes.first()? {
        b'-' | b'*' | b'+' => 1,
        b'0'..=b'9' => {
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if matches!(bytes.get(digits), Some(b'.' | b')')) {
                digits + 1
            } else {
                return None;
            }
        }
        _ => return None,
    };
    if !matches!(bytes.get(marker_len), Some(b' ' | b'\t')) {
        return None;
    }
    marker_len += 1;
    let abs_box = indent_len + marker_len;
    match line.as_bytes().get(abs_box..abs_box + 3) {
        Some([b'[', b' ', b']']) => {
            let mut out = line.to_string();
            out.replace_range(abs_box + 1..abs_box + 2, "x");
            Some(out)
        }
        Some([b'[', b'x' | b'X', b']']) => {
            let mut out = line.to_string();
            out.replace_range(abs_box + 1..abs_box + 2, " ");
            Some(out)
        }
        _ => None,
    }
}

fn inline_wrap_edits(
    text: &str,
    before: &str,
    after: &str,
    start: usize,
    end: usize,
    marker: &str,
) -> (Vec<(Range<usize>, String)>, Range<usize>) {
    let marker_len = marker.len();
    if start == end {
        return (
            vec![(start..end, format!("{marker}{marker}"))],
            start + marker_len..start + marker_len,
        );
    }
    if text.starts_with(marker) && text.ends_with(marker) && text.len() >= 2 * marker_len {
        let inner = &text[marker_len..text.len() - marker_len];
        return (
            vec![(start..end, inner.to_string())],
            start..start + inner.len(),
        );
    }
    if before == marker && after == marker {
        return (
            vec![
                (start - marker_len..start, String::new()),
                (end..end + marker_len, String::new()),
            ],
            start - marker_len..end - marker_len,
        );
    }
    (
        vec![(start..end, format!("{marker}{text}{marker}"))],
        start + marker_len..end + marker_len,
    )
}

fn set_heading_line(line: &str, level: u8) -> String {
    let content = line
        .trim_start()
        .trim_start_matches('#')
        .trim_start_matches([' ', '\t']);
    if level == 0 {
        content.to_string()
    } else {
        format!("{} {content}", "#".repeat(level.min(6) as usize))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKind {
    Bullet,
    Ordered,
    Task,
}

fn split_indent(line: &str) -> (&str, &str) {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let indent_len = line.len() - trimmed.len();
    (&line[..indent_len], trimmed)
}

fn line_list_kind(trimmed: &str) -> Option<ListKind> {
    let (_, checkbox) = list_marker_parts(trimmed)?;
    if checkbox.is_some() {
        Some(ListKind::Task)
    } else if trimmed
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_digit())
    {
        Some(ListKind::Ordered)
    } else {
        Some(ListKind::Bullet)
    }
}

fn strip_list_marker(line: &str) -> Option<(&str, &str)> {
    let (indent, trimmed) = split_indent(line);
    let (prefix_len, checkbox) = list_marker_parts(trimmed)?;
    let content_start = prefix_len + if checkbox.is_some() { 4 } else { 0 };
    Some((indent, trimmed.get(content_start..)?))
}

fn toggle_list_kind(lines: &mut [Cow<'_, str>], target: ListKind) {
    let all_target = lines
        .iter()
        .all(|line| line_list_kind(split_indent(line).1) == Some(target));
    let mut number = 1u32;
    for line in lines.iter_mut() {
        let (indent, trimmed) = split_indent(line);
        let content = strip_list_marker(line)
            .map(|(_, content)| content)
            .unwrap_or(trimmed);
        let new_line = if all_target {
            format!("{indent}{content}")
        } else {
            match target {
                ListKind::Bullet => format!("{indent}- {content}"),
                ListKind::Task => format!("{indent}- [ ] {content}"),
                ListKind::Ordered => {
                    let current = number;
                    number += 1;
                    format!("{indent}{current}. {content}")
                }
            }
        };
        *line = Cow::Owned(new_line);
    }
}

fn callout_kind(category: MarkdownCalloutCategory) -> &'static str {
    match category {
        MarkdownCalloutCategory::Info => "info",
        MarkdownCalloutCategory::Tip => "tip",
        MarkdownCalloutCategory::Warning => "warning",
        MarkdownCalloutCategory::Danger => "danger",
        MarkdownCalloutCategory::Quote => "quote",
    }
}

fn heading_fragment(heading: Option<&str>) -> String {
    heading.map(|h| format!("#{h}")).unwrap_or_default()
}

fn wikilink_text(target: &str, heading: Option<&str>) -> String {
    format!("[[{target}{}]]", heading_fragment(heading))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use language::{Language, LanguageConfig};
    use multi_buffer::MultiBuffer;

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
    ) -> (gpui::Entity<Editor>, &'a mut gpui::VisualTestContext) {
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

    fn select(
        editor: &mut Editor,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        editor.change_selections(Default::default(), window, cx, |s| {
            s.select_ranges([MultiBufferOffset(range.start)..MultiBufferOffset(range.end)]);
        });
    }

    #[gpui::test]
    fn bold_wrap_unwrap_and_undo_roundtrip(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "hello world\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            select(editor, 6..11, window, cx);
            editor.toggle_markdown_bold(&ToggleBold, window, cx);
            assert_eq!(editor.text(cx), "hello **world**\n");

            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), source);

            select(editor, 6..11, window, cx);
            editor.toggle_markdown_bold(&ToggleBold, window, cx);
            select(editor, 6..15, window, cx);
            editor.toggle_markdown_bold(&ToggleBold, window, cx);
            assert_eq!(editor.text(cx), source);
        });
    }

    #[gpui::test]
    fn inline_wrap_without_selection_inserts_pair_centered(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let (editor, cx) = build_markdown_editor("ab\n", cx);
        editor.update_in(cx, |editor, window, cx| {
            select(editor, 1..1, window, cx);
            editor.toggle_markdown_bold(&ToggleBold, window, cx);
            assert_eq!(editor.text(cx), "a****b\n");
            let head = editor
                .selections
                .newest::<MultiBufferOffset>(&editor.display_snapshot(cx))
                .head();
            assert_eq!(head.0, 3);
        });
    }

    #[gpui::test]
    fn inline_code_and_highlight_wrap_roundtrip(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let (editor, cx) = build_markdown_editor("word\n", cx);
        editor.update_in(cx, |editor, window, cx| {
            select(editor, 0..4, window, cx);
            editor.toggle_markdown_inline_code(&ToggleInlineCode, window, cx);
            assert_eq!(editor.text(cx), "`word`\n");
            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), "word\n");

            select(editor, 0..4, window, cx);
            editor.toggle_markdown_highlight(&ToggleHighlight, window, cx);
            assert_eq!(editor.text(cx), "==word==\n");
        });
    }

    #[gpui::test]
    fn set_heading_levels_and_clear_with_undo(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "title\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            select(editor, 0..0, window, cx);
            editor.set_markdown_heading(&SetMarkdownHeading { level: 2 }, window, cx);
            assert_eq!(editor.text(cx), "## title\n");
            editor.set_markdown_heading(&SetMarkdownHeading { level: 1 }, window, cx);
            assert_eq!(editor.text(cx), "# title\n");
            editor.set_markdown_heading(&SetMarkdownHeading { level: 0 }, window, cx);
            assert_eq!(editor.text(cx), source);
            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), "# title\n");
        });
    }

    #[gpui::test]
    fn list_toggles_roundtrip_and_renumber(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "a\nb\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            let len = editor.text(cx).len();
            select(editor, 0..len - 1, window, cx);
            editor.toggle_markdown_bullet_list(&ToggleBulletList, window, cx);
            assert_eq!(editor.text(cx), "- a\n- b\n");
            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), source);

            let len = editor.text(cx).len();
            select(editor, 0..len - 1, window, cx);
            editor.toggle_markdown_ordered_list(&ToggleOrderedList, window, cx);
            assert_eq!(editor.text(cx), "1. a\n2. b\n");

            let len = editor.text(cx).len();
            select(editor, 0..len - 1, window, cx);
            editor.toggle_markdown_task_list(&ToggleTaskList, window, cx);
            assert_eq!(editor.text(cx), "- [ ] a\n- [ ] b\n");
        });
    }

    #[gpui::test]
    fn insert_code_block_places_cursor_inside_fence(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let (editor, cx) = build_markdown_editor("", cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.insert_markdown_code_block(&InsertCodeBlock, window, cx);
            assert_eq!(editor.text(cx), "```\n\n```\n");
            let head = editor
                .selections
                .newest::<MultiBufferOffset>(&editor.display_snapshot(cx))
                .head();
            assert_eq!(head.0, 4);
            editor.undo(&crate::Undo, window, cx);
            assert_eq!(editor.text(cx), "");
        });
    }

    #[gpui::test]
    fn insert_callout_uses_category_kind(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let (editor, cx) = build_markdown_editor("", cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.insert_markdown_callout(
                &InsertCallout {
                    category: MarkdownCalloutCategory::Warning,
                },
                window,
                cx,
            );
            assert_eq!(editor.text(cx), "> [!warning] \n> \n");
        });
    }

    #[gpui::test]
    fn copy_wikilink_at_cursor_writes_clipboard_without_editing(cx: &mut TestAppContext) {
        crate::editor_tests::init_test(cx, |_| {});
        let source = "see [[note]] here\n";
        let (editor, cx) = build_markdown_editor(source, cx);
        editor.update_in(cx, |editor, window, cx| {
            select(editor, 6..6, window, cx);
            editor.copy_wikilink_at_cursor(&CopyWikiLinkAtCursor, window, cx);
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("[[note]]".to_string())
            );
            assert_eq!(editor.text(cx), source);
        });
    }

    #[test]
    fn inline_wrap_edits_unwrap_surrounding_markers() {
        let (edits, new_range) = inline_wrap_edits("world", "**", "**", 6, 11, "**");
        assert_eq!(edits.len(), 2);
        assert_eq!(new_range, 4..9);
    }

    #[test]
    fn heading_and_list_helpers() {
        assert_eq!(set_heading_line("## title", 1), "# title");
        assert_eq!(set_heading_line("title", 0), "title");
        assert_eq!(set_heading_line("## title", 0), "title");
        assert_eq!(strip_list_marker("- [ ] task"), Some(("", "task")));
        assert_eq!(strip_list_marker("1. item"), Some(("", "item")));
        assert_eq!(line_list_kind("- [x] done"), Some(ListKind::Task));
        assert_eq!(line_list_kind("2. item"), Some(ListKind::Ordered));
        assert_eq!(line_list_kind("- item"), Some(ListKind::Bullet));
        assert_eq!(line_list_kind("plain"), None);
    }
}
