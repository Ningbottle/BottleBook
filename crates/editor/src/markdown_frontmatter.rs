use std::ops::Range;

use gpui::{Context, Window};
use multi_buffer::MultiBufferOffset;
pub use project::markdown_frontmatter::*;

use crate::Editor;

impl Editor {
    pub fn frontmatter_document(&self, cx: &gpui::App) -> FrontmatterParseResult {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return FrontmatterParseResult::None;
        };
        let text = buffer.read(cx).text();
        parse_frontmatter(&text)
    }

    pub fn toggle_frontmatter_checkbox(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return;
        };
        let source = buffer.read(cx).text();
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(&source) else {
            return;
        };
        let Some(entry) = entries.into_iter().find(|e| e.key == key) else {
            return;
        };
        let PropertyValue::Checkbox(current) = entry.value else {
            return;
        };
        if let Some((range, replacement)) =
            build_set_property_edit(&source, key, &PropertyValue::Checkbox(!current))
        {
            self.apply_frontmatter_edit(range, replacement, window, cx);
        }
    }

    pub fn set_frontmatter_property(
        &mut self,
        key: &str,
        value: PropertyValue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return false;
        };
        let source = buffer.read(cx).text();
        let Some((range, replacement)) = build_set_property_edit(&source, key, &value) else {
            return false;
        };
        self.apply_frontmatter_edit(range, replacement, window, cx)
    }

    pub fn remove_frontmatter_property(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return false;
        };
        let source = buffer.read(cx).text();
        let Some((range, replacement)) = build_remove_property_edit(&source, key) else {
            return false;
        };
        self.apply_frontmatter_edit(range, replacement, window, cx)
    }

    pub fn remove_frontmatter_list_item(
        &mut self,
        key: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(buffer) = self.buffer.read(cx).as_singleton() else {
            return false;
        };
        let source = buffer.read(cx).text();
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(&source) else {
            return false;
        };
        let Some(entry) = entries.into_iter().find(|e| e.key == key) else {
            return false;
        };
        let updated = match entry.value {
            PropertyValue::Tags(mut items) => {
                if index >= items.len() {
                    return false;
                }
                items.remove(index);
                PropertyValue::Tags(items)
            }
            PropertyValue::List(mut items) => {
                if index >= items.len() {
                    return false;
                }
                items.remove(index);
                PropertyValue::List(items)
            }
            _ => return false,
        };
        if let Some((range, replacement)) = build_set_property_edit(&source, key, &updated) {
            self.apply_frontmatter_edit(range, replacement, window, cx)
        } else {
            false
        }
    }

    fn apply_frontmatter_edit(
        &mut self,
        range: Range<usize>,
        replacement: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.read_only(cx) {
            return false;
        }
        self.finalize_last_transaction(cx);
        self.transact(window, cx, |editor, _, cx| {
            editor.buffer.update(cx, |buffer, cx| {
                buffer.edit(
                    [(
                        MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        replacement,
                    )],
                    None,
                    cx,
                );
            });
        });
        self.finalize_last_transaction(cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_closed_by_dots_and_edits_in_place() {
        // 用 `...` 结束的属性区也要被识别，避免编辑器当成没有属性区而在文件头重复插入。
        let source = "---\ntitle: 旧标题\nstatus: draft\n...\n\n正文\n";
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(source) else {
            panic!("expected frontmatter closed by ...");
        };
        assert!(entries.iter().any(|entry| entry.key == "title"));

        let (range, replacement) =
            build_set_property_edit(source, "title", &PropertyValue::Text("新标题".into())).unwrap();
        // 命中已有条目原位替换，而不是在 0..0 另插一块属性区。
        assert_ne!(range, 0..0);
        let mut updated = source.to_string();
        updated.replace_range(range, &replacement);
        assert!(updated.starts_with("---\ntitle: 新标题\nstatus: draft\n...\n"));
    }

    #[test]
    fn adds_property_to_indentless_yaml_without_rewriting_existing_fields() {
        let source = "---\r\ntags: # note tags\r\n- 工作\r\n# keep comment\r\n- \"资料, 内部\" # keep entry note\r\nmeta:\r\n- owner: Alice\r\n---\r\n\r\n正文\r\n";
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(source) else {
            panic!("expected YAML with indentless sequences");
        };
        assert_eq!(
            entries[0].value,
            PropertyValue::Tags(vec!["工作".into(), "资料, 内部".into()])
        );
        assert_eq!(entries[1].value, PropertyValue::Opaque);
        assert!(build_set_property_edit(source, "meta", &PropertyValue::List(vec![])).is_none());

        let (range, replacement) =
            build_set_property_edit(source, "状态", &PropertyValue::Text("进行中".into())).unwrap();
        let mut updated = source.to_string();
        updated.replace_range(range, &replacement);
        assert_eq!(
            updated,
            source.replace(
                "meta:\r\n- owner: Alice\r\n",
                "meta:\r\n- owner: Alice\r\n状态: 进行中\r\n"
            )
        );
    }

    #[test]
    fn property_form_prefill_preserves_scalar_and_list_values() {
        for (key, value) in [
            ("status", PropertyValue::Text("false".into())),
            (
                "aliases",
                PropertyValue::List(vec!["上海, 中国".into(), "a[b]".into(), "".into()]),
            ),
            ("tags", PropertyValue::Tags(vec!["a,b".into(), "c".into()])),
        ] {
            assert_eq!(infer_property_value(key, &value.edit_text()), value);
        }
    }

    #[test]
    fn preserves_nested_unknown_fields_and_comments_on_edit() {
        let source = "---\ntitle: Hello\n# keep comment\nnested:\n  child: 1\n  other: [a, b]\ndone: false\ndue: 2026-11-22\n---\n\nBody\n";
        let (range, repl) =
            build_set_property_edit(source, "done", &PropertyValue::Checkbox(true)).unwrap();
        let mut updated = source.to_string();
        updated.replace_range(range, &repl);
        assert!(
            updated.contains("# keep comment\nnested:\n  child: 1\n  other: [a, b]\ndone: true\n")
        );
        assert!(updated.contains("due: 2026-11-22"));
    }

    /// 行内注释不算进值；只改其中一项时，其余行（含注释）原样保留。
    #[test]
    fn inline_comments_stay_out_of_values_and_survive_single_edits() {
        let source = "---\nstatus: draft # 待审\ntags: [工作, 资料] # 分类\nowner: \"甲 # 乙\" # 负责人\n---\n正文\n";
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(source) else {
            panic!("expected parsed frontmatter");
        };
        let values: Vec<_> = entries.iter().map(|entry| entry.value.clone()).collect();
        assert_eq!(
            values,
            [
                PropertyValue::Text("draft".to_string()),
                PropertyValue::Tags(vec!["工作".to_string(), "资料".to_string()]),
                PropertyValue::Text("甲 # 乙".to_string()),
            ]
        );
        let (range, replacement) =
            build_set_property_edit(source, "status", &PropertyValue::Text("done".to_string()))
                .expect("edit status");
        let mut edited = source.to_string();
        edited.replace_range(range, &replacement);
        assert_eq!(
            edited,
            "---\nstatus: done\ntags: [工作, 资料] # 分类\nowner: \"甲 # 乙\" # 负责人\n---\n正文\n"
        );
    }

    #[test]
    fn invalid_yaml_refuses_silent_rewrite() {
        let bad = "---\n\tbad: [\n---\nBody\n";
        assert!(matches!(
            parse_frontmatter(bad),
            FrontmatterParseResult::InvalidYaml { .. }
        ));
        assert!(build_set_property_edit(bad, "title", &PropertyValue::Text("x".into())).is_none());
    }

    #[test]
    fn adds_frontmatter_when_missing_and_removes_property() {
        let plain = "# Heading\n\nText\n";
        for invalid in ["", "#comment", "bad: name", "[list]"] {
            assert!(
                build_set_property_edit(plain, invalid, &PropertyValue::Checkbox(true)).is_none()
            );
        }
        let (range, repl) =
            build_set_property_edit(plain, "status", &PropertyValue::Text("draft".into())).unwrap();
        let mut with_fm = plain.to_string();
        with_fm.replace_range(range, &repl);
        assert_eq!(with_fm, "---\nstatus: draft\n---\n\n# Heading\n\nText\n");

        let (rem_range, rem_repl) = build_remove_property_edit(&with_fm, "status").unwrap();
        with_fm.replace_range(rem_range, &rem_repl);
        assert_eq!(with_fm, "---\n---\n\n# Heading\n\nText\n");
    }

    #[test]
    fn cjk_frontmatter_values_across_byte_10_do_not_panic() {
        let src = "---\ntitle: P5 综合实机验收\ndate: 2026-11-22\ndt: 2026-11-22 09:30\n---\n";
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(src) else {
            panic!("expected parsed frontmatter");
        };
        assert_eq!(
            entries[0].value,
            PropertyValue::Text("P5 综合实机验收".into())
        );
        assert_eq!(entries[1].value, PropertyValue::Date("2026-11-22".into()));
        assert_eq!(
            entries[2].value,
            PropertyValue::DateTime("2026-11-22 09:30".into())
        );
    }

    #[test]
    fn flow_list_preserves_quoted_commas_across_delete_roundtrip() {
        let src = "---\nplaces: [\"上海, 中国\", 上海]\n---\n\n正文\n";
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(src) else {
            panic!("expected parsed frontmatter");
        };
        assert_eq!(
            entries[0].value,
            PropertyValue::List(vec!["上海, 中国".into(), "上海".into()])
        );

        let PropertyValue::List(mut items) = entries[0].value.clone() else {
            panic!("expected list property");
        };
        items.remove(1);
        let (range, repl) =
            build_set_property_edit(src, "places", &PropertyValue::List(items)).unwrap();
        let mut updated = src.to_string();
        updated.replace_range(range, &repl);

        let FrontmatterParseResult::Parsed {
            entries: after_entries,
            ..
        } = parse_frontmatter(&updated)
        else {
            panic!("expected valid updated frontmatter: {updated}");
        };
        assert_eq!(
            after_entries[0].value,
            PropertyValue::List(vec!["上海, 中国".into()])
        );
    }

    #[test]
    fn unclosed_yaml_delimiters_refuse_visual_writeback() {
        for bad in [
            "---\ntags: [a, b\n---\nBody\n",
            "---\ntags: [\"a\", \"b]\n---\nBody\n",
            "---\nmeta: {a: 1\n---\nBody\n",
            "---\ntitle: \"unclosed\n---\nBody\n",
            "---\ntitle: 'unclosed\n---\nBody\n",
        ] {
            assert!(
                matches!(
                    parse_frontmatter(bad),
                    FrontmatterParseResult::InvalidYaml { .. }
                ),
                "expected InvalidYaml for:\n{bad}"
            );
            assert!(
                build_set_property_edit(bad, "tags", &PropertyValue::Tags(vec!["x".into()]))
                    .is_none(),
                "must refuse visual edit for:\n{bad}"
            );
        }

        // Plain scalars with apostrophes remain valid.
        let valid_plain = "---\ntitle: Don't panic\n---\n";
        let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(valid_plain) else {
            panic!("plain apostrophe should stay valid");
        };
        assert_eq!(entries[0].value, PropertyValue::Text("Don't panic".into()));
    }
}
