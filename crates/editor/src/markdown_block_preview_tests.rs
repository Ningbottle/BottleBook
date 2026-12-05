use std::sync::Arc;

use gpui::{Entity, IntoElement as _, MouseButton, TestAppContext, VisualTestContext, px, size};
use language::{Buffer, Language, LanguageConfig};

use super::*;

const SOURCE: &str = "before\n\n```mermaid\ngraph TD\n  A --> B\n```\n\nafter\n";

fn setup<'a>(
    source: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Editor>, &'a mut VisualTestContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = cx.new(|cx| {
        let mut buffer = Buffer::local(source, cx);
        buffer.set_language(
            Some(Arc::new(Language::new(
                LanguageConfig {
                    name: "Markdown".into(),
                    ..Default::default()
                },
                None,
            ))),
            cx,
        );
        buffer
    });
    cx.add_window_view(|window, cx| Editor::for_buffer(buffer, None, window, cx))
}

#[test]
fn only_closed_top_level_mermaid_fences_within_budget_are_block_replaced() {
    let source = "```mermaid\ngraph TD\nA --> B\n```\r\n\n> ```mermaid\n> graph TD\n> A --> B\n> ```\n\n```rust\nfn main() {}\n```\n\n```\nplain\n```\n\n```mermaid\ngraph TD\n";
    let ranges = preview_ranges(source);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].kind, PreviewKind::Mermaid);
    assert_eq!(
        &source[ranges[0].source.clone()],
        "```mermaid\ngraph TD\nA --> B\n```"
    );
}

#[gpui::test]
fn diagram_selection_restores_source_without_editing(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        assert!(!editor.display_text(cx).contains("graph TD"));
        let start = SOURCE.find("graph TD").expect("source");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(start)..MultiBufferOffset(start)]);
        });
        assert!(editor.display_text(cx).contains("```mermaid"));
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::LiveBelow);
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(SOURCE.len())]);
        });
        assert!(editor.display_text(cx).contains("graph TD"));
        editor.copy(&crate::Copy, window, cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(SOURCE)
        );
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn editing_surrounding_text_reuses_diagram(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let original = editor
            .markdown_block_previews
            .as_ref()
            .expect("state")
            .previews[0]
            .content
            .mermaid_view()
            .expect("mermaid view")
            .clone();
        editor.insert("prefix ", window, cx);
        editor.refresh_markdown_block_previews(cx);
        assert_eq!(
            original,
            *editor
                .markdown_block_previews
                .as_ref()
                .expect("state")
                .previews[0]
                .content
                .mermaid_view()
                .expect("mermaid view")
        );
        assert_eq!(editor.text(cx), format!("prefix {SOURCE}"));
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn removing_diagram_releases_view_and_blocks(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    let weak = editor.update_in(cx, |editor, window, cx| {
        let weak = editor
            .markdown_block_previews
            .as_ref()
            .expect("state")
            .previews[0]
            .content
            .mermaid_view()
            .expect("mermaid view")
            .downgrade();
        editor.select_all(&crate::SelectAll, window, cx);
        editor.insert("plain text", window, cx);
        editor.refresh_markdown_block_previews(cx);
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert!(state.previews.is_empty());
        assert!(state.blocks.is_empty());
        weak
    });
    cx.run_until_parked();
    assert!(weak.upgrade().is_none());
}

#[gpui::test]
fn clicking_diagram_restores_editable_source(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    cx.draw(Default::default(), size(px(900.), px(700.)), |_, _| {
        editor.clone().into_any_element()
    });
    let bounds = cx
        .debug_bounds("markdown-diagram")
        .expect("rendered diagram");
    cx.simulate_mouse_move(bounds.center(), None, Default::default());
    cx.simulate_mouse_down(bounds.center(), MouseButton::Left, Default::default());
    editor.read_with(cx, |editor, _| {
        assert!(!editor.has_pending_selection());
    });
    cx.simulate_mouse_up(bounds.center(), MouseButton::Left, Default::default());
    editor.update_in(cx, |editor, window, cx| {
        assert!(editor.focus_handle.is_focused(window));
        assert!(editor.display_text(cx).contains("```mermaid"));
        let code_start = SOURCE.find("graph TD").expect("diagram source");
        let cursor = MultiBufferOffset(code_start);
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
        assert_eq!(selection.range(), cursor..cursor);
        editor.insert("%% 注释\n", window, cx);
        assert_eq!(
            editor.text(cx),
            format!(
                "{}%% 注释\n{}",
                &SOURCE[..code_start],
                &SOURCE[code_start..]
            )
        );
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn undo_restores_selection_inside_previewed_diagram(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let start = SOURCE.find("B\n").expect("node");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(start)..MultiBufferOffset(start + 1)]);
        });
        editor.insert("C", window, cx);
        editor.finalize_last_transaction(cx);
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections
                .select_ranges([MultiBufferOffset(SOURCE.len())..MultiBufferOffset(SOURCE.len())]);
        });
        assert!(!editor.display_text(cx).contains("graph TD"));
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
        assert_eq!(
            selection.range(),
            MultiBufferOffset(start)..MultiBufferOffset(start + 1)
        );
        assert!(editor.display_text(cx).contains("graph TD"));
    });
}

#[gpui::test]
fn language_change_restores_source(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, _, cx| {
        editor
            .markdown_block_previews
            .as_ref()
            .expect("state")
            .buffer
            .clone()
            .update(cx, |buffer, cx| buffer.set_language(None, cx));
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, cx| {
        assert!(editor.display_text(cx).contains("graph TD"));
        assert_eq!(editor.text(cx), SOURCE);
    });
}

const FRONTMATTER: &str =
    "---\ntitle: 笔记\ntags:\n  - 项目\n  - 阅读\ndraft: false\n---\n\n正文 **强调**\n";

#[test]
fn frontmatter_requires_metadata_aware_parsing() {
    let ranges = preview_ranges(FRONTMATTER);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].kind, PreviewKind::Frontmatter);
    assert_eq!(
        &FRONTMATTER[ranges[0].source.clone()],
        "---\ntitle: 笔记\ntags:\n  - 项目\n  - 阅读\ndraft: false\n---"
    );
    assert!(
        markdown::parser::parse_markdown_events(FRONTMATTER)
            .iter()
            .all(|(_, event)| !matches!(
                event,
                MarkdownEvent::Start(MarkdownTag::MetadataBlock(_))
            ))
    );
}

#[gpui::test]
fn frontmatter_is_previewed_without_rewriting_source(cx: &mut TestAppContext) {
    let (editor, cx) = setup(FRONTMATTER, cx);
    editor.update_in(cx, |editor, window, cx| {
        // 打开笔记时，属性卡片和正文都可见。
        assert!(!editor.display_text(cx).contains("title: 笔记"));
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.previews.len(), 1);
        assert_eq!(state.previews[0].range.kind, PreviewKind::Frontmatter);
        assert_eq!(state.blocks.len(), 1);
        assert!(editor.display_text(cx).contains("正文"));
        assert_eq!(editor.text(cx), FRONTMATTER);
        // 光标落入 YAML body 才显示源码。
        let offset = FRONTMATTER.find("tags").expect("field");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(offset)..MultiBufferOffset(offset)]);
        });
        assert!(editor.display_text(cx).contains("title: 笔记"));
        assert_eq!(editor.text(cx), FRONTMATTER);
    });
}

#[gpui::test]
fn frontmatter_first_property_is_only_written_on_confirmation(cx: &mut TestAppContext) {
    let body = "# 正文\n\n原有内容。\n";
    let (editor, cx) = setup(body, cx);
    editor.update_in(cx, |editor, window, cx| {
        let at = MultiBufferOffset(body.len());
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([at..at]);
        });
        assert!(
            editor
                .display_snapshot(cx)
                .intersects_fold(MultiBufferOffset(0))
        );
    });

    editor.update_in(cx, Editor::add_markdown_property);
    cx.run_until_parked();
    assert!(cx.debug_bounds("markdown-property-draft-block").is_some());
    cx.simulate_input("状态");
    cx.dispatch_action(menu::Cancel);
    editor.read_with(cx, |editor, cx| {
        assert!(editor.frontmatter_edit.is_none());
        assert_eq!(editor.text(cx), body);
    });

    editor.update_in(cx, Editor::add_markdown_property);
    cx.simulate_input("状态");
    cx.dispatch_action(menu::Confirm);
    cx.simulate_input("草稿");
    editor.read_with(cx, |editor, cx| assert_eq!(editor.text(cx), body));
    cx.dispatch_action(menu::Confirm);
    editor.update_in(cx, |editor, window, cx| {
        assert!(editor.frontmatter_edit.is_none());
        assert_eq!(editor.text(cx), format!("---\n状态: 草稿\n---\n\n{body}"));
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), body);
    });
}

#[gpui::test]
fn frontmatter_first_property_shows_above_a_replaced_block(cx: &mut TestAppContext) {
    let body = "```mermaid\ngraph TD\n  A --> B\n```\n\n正文";
    let (editor, cx) = setup(body, cx);
    editor.update_in(cx, |editor, window, cx| {
        let at = MultiBufferOffset(body.len());
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([at..at]);
        });
        assert!(!editor.display_text(cx).contains("graph TD"));
        editor.add_markdown_property(window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("markdown-property-draft-block").is_some());
    cx.dispatch_action(menu::Cancel);
    editor.read_with(cx, |editor, cx| assert_eq!(editor.text(cx), body));
}

#[gpui::test]
fn frontmatter_title_stays_in_source_and_localized_keys_use_canonical_yaml(
    cx: &mut TestAppContext,
) {
    let source = "---\nTitle: 旧标题\n---\n\n# 正文标题\n";
    let (editor, cx) = setup(source, cx);
    assert!(cx.debug_bounds("markdown-property-header").is_none());

    editor.update_in(cx, Editor::add_markdown_property);
    cx.simulate_input("title");
    cx.dispatch_action(menu::Confirm);
    assert!(cx.debug_bounds("markdown-property-error").is_some());
    editor.read_with(cx, |editor, cx| assert_eq!(editor.text(cx), source));
    cx.dispatch_action(menu::Cancel);

    editor.update_in(cx, Editor::add_markdown_property);
    cx.simulate_input("标签");
    cx.dispatch_action(menu::Confirm);
    cx.simulate_input("阅读");
    cx.dispatch_action(menu::Confirm);

    let expected = "---\nTitle: 旧标题\ntags:\n  - 阅读\n---\n\n# 正文标题\n";
    assert!(cx.debug_bounds("markdown-property-name-标签").is_some());
    assert!(cx.debug_bounds("markdown-property-name-Title").is_none());
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(editor.text(cx), expected);
        editor.set_markdown_edit_mode(crate::MarkdownEditMode::Source, window, cx);
        assert!(editor.display_text(cx).contains("Title: 旧标题"));
        assert_eq!(editor.text(cx), expected);
    });
}

#[gpui::test]
fn frontmatter_click_keeps_the_property_editor_visible(cx: &mut TestAppContext) {
    let source = "---\n状态: 草稿\ntags: [写作]\n---\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    let bounds = cx
        .debug_bounds("markdown-property-value-0")
        .expect("property value");
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("markdown-property-input").is_some());
    editor.update_in(cx, |editor, _, cx| {
        assert!(editor.frontmatter_edit.is_some());
        assert!(!editor.display_text(cx).contains("状态:"));
        assert_eq!(editor.text(cx), source);
    });
    cx.simulate_input("完成");
    cx.dispatch_action(menu::Confirm);
    assert!(cx.debug_bounds("markdown-property-name-状态").is_some());
    editor.update_in(cx, |editor, window, cx| {
        assert!(editor.frontmatter_edit.is_none());
        assert!(editor.text(cx).contains("状态: 完成"));
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), source);
    });
    let bounds = cx
        .debug_bounds("markdown-property-name-状态")
        .expect("property name");
    cx.simulate_click(bounds.center(), Default::default());
    assert!(cx.debug_bounds("markdown-property-input").is_some());
    cx.simulate_input("取消内容");
    cx.dispatch_action(menu::Cancel);
    editor.read_with(cx, |editor, cx| {
        assert!(editor.frontmatter_edit.is_none());
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn frontmatter_form_returns_to_preview_after_editing_source(cx: &mut TestAppContext) {
    let source = "---\n状态: 草稿\n---\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, window, cx| {
        let at = MultiBufferOffset(source.find("状态").expect("property"));
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([at..at]);
        });
        assert!(editor.display_text(cx).contains("状态:"));
        editor.begin_markdown_property(Some("状态"), window, cx);
        assert!(!editor.display_text(cx).contains("状态:"));
    });
    cx.simulate_input("完成");
    cx.dispatch_action(menu::Confirm);
    editor.update_in(cx, |editor, window, cx| {
        assert!(!editor.display_text(cx).contains("状态:"));
        assert!(editor.text(cx).contains("状态: 完成"));
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn frontmatter_collapse_cancels_draft_and_respects_reduced_motion(cx: &mut TestAppContext) {
    let source = "---\n状态: 草稿\n---\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    editor.update_in(cx, |editor, window, cx| {
        editor.begin_markdown_property(Some("状态"), window, cx);
    });
    cx.simulate_input("未提交");
    let before = cx
        .debug_bounds("markdown-frontmatter")
        .expect("property card");
    let header = cx.debug_bounds("markdown-property-header").expect("header");
    cx.simulate_click(header.center(), Default::default());
    let collapsed = cx
        .debug_bounds("markdown-frontmatter")
        .expect("collapsed card");
    assert!(collapsed.size.height < before.size.height);
    editor.update_in(cx, |editor, window, cx| {
        assert!(editor.is_frontmatter_collapsed());
        assert!(editor.frontmatter_edit.is_none());
        assert!(editor.focus_handle.is_focused(window));
        assert_eq!(editor.text(cx), source);
    });
    let header = cx.debug_bounds("markdown-property-header").expect("header");
    cx.simulate_click(header.center(), Default::default());
    let expanded = cx
        .debug_bounds("markdown-frontmatter")
        .expect("expanded card");
    assert!(expanded.size.height > collapsed.size.height);
    editor.read_with(cx, |editor, cx| assert_eq!(editor.text(cx), source));
}

#[gpui::test]
fn property_values_align_with_different_key_lengths(cx: &mut TestAppContext) {
    let source = "---\na: true\n维护进度和完成状态说明: 草稿\n---\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    cx.draw(Default::default(), size(px(420.), px(460.)), |_, _| {
        editor.clone().into_any_element()
    });
    let first = cx.debug_bounds("markdown-property-value-0").unwrap();
    let second = cx.debug_bounds("markdown-property-value-1").unwrap();
    assert_eq!(first.left(), second.left());
    assert_eq!(first.size.width, second.size.width);
    assert!(first.bottom() <= second.top());
    editor.read_with(cx, |editor, cx| assert_eq!(editor.text(cx), source));
}

#[gpui::test]
fn typing_at_note_start_preserves_frontmatter(cx: &mut TestAppContext) {
    let source = "---\n状态: 草稿\n---\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.move_to_beginning(&crate::MoveToBeginning, window, cx);
        editor.handle_input("x", window, cx);
        assert_eq!(editor.text(cx), "---\n状态: 草稿\n---\nx\n正文\n");
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn frontmatter_selection_restores_source(cx: &mut TestAppContext) {
    let (editor, cx) = setup(FRONTMATTER, cx);
    editor.update_in(cx, |editor, window, cx| {
        let offset = FRONTMATTER.find("tags").expect("field");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(offset)..MultiBufferOffset(offset)]);
        });
        assert!(editor.display_text(cx).contains("title: 笔记"));
        assert_eq!(
            editor
                .markdown_block_previews
                .as_ref()
                .expect("state")
                .blocks
                .len(),
            0
        );
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([
                MultiBufferOffset(FRONTMATTER.len())..MultiBufferOffset(FRONTMATTER.len())
            ]);
        });
        assert!(!editor.display_text(cx).contains("title"));
        assert_eq!(editor.text(cx), FRONTMATTER);
    });
}

#[gpui::test]
fn nested_list_and_unknown_fields_round_trip(cx: &mut TestAppContext) {
    let source = "---\ntitle: 嵌套\nmeta:\n  owner: 甲\n  review:\n    - 乙\n    - 丙\ncustom_field: 保留\nnumbers: [1, 2, 3]\n---\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(
            editor
                .markdown_block_previews
                .as_ref()
                .expect("state")
                .previews
                .len(),
            1
        );
        editor.select_all(&crate::SelectAll, window, cx);
        editor.copy(&crate::Copy, window, cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(source)
        );
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn invalid_yaml_keeps_recoverable_source(cx: &mut TestAppContext) {
    let source = "---\n: : :\n\tbroken: [\n---\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(editor.text(cx), source);
        let offset = source.find("broken").expect("field");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(offset)..MultiBufferOffset(offset)]);
        });
        assert!(editor.display_text(cx).contains("broken"));
        editor.insert("修复", window, cx);
        assert!(editor.text(cx).contains("修复"));
        editor.undo(&crate::Undo, window, cx);
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn crlf_frontmatter_is_previewed(cx: &mut TestAppContext) {
    let source = "---\r\ntitle: 换行\r\n---\r\n\r\n正文\r\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, window, cx| {
        // 上游 Buffer::local 会把 CRLF 归一为 LF；这里断言归一后的文本不被预览改写。
        let normalized = editor.text(cx);
        assert_eq!(normalized, "---\ntitle: 换行\n---\n\n正文\n");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([
                MultiBufferOffset(normalized.len())..MultiBufferOffset(normalized.len())
            ]);
        });
        assert_eq!(
            editor
                .markdown_block_previews
                .as_ref()
                .expect("state")
                .previews
                .len(),
            1
        );
        assert_eq!(editor.text(cx), normalized);
    });
}

#[gpui::test]
fn unclosed_frontmatter_keeps_source(cx: &mut TestAppContext) {
    let source = "---\ntitle: 未闭合\n\n正文\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, _, cx| {
        assert!(
            editor
                .markdown_block_previews
                .as_ref()
                .expect("state")
                .previews
                .is_empty()
        );
        assert!(editor.display_text(cx).contains("title"));
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn mermaid_and_frontmatter_coexist_without_duplicate_blocks(cx: &mut TestAppContext) {
    let source = format!("---\ntitle: 混合\n---\n\n{SOURCE}");
    let (editor, cx) = setup(&source, cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections
                .select_ranges([MultiBufferOffset(source.len())..MultiBufferOffset(source.len())]);
        });
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.previews.len(), 2);
        assert_eq!(state.blocks.len(), 2);
        editor.enable_markdown_block_previews(cx);
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.previews.len(), 2);
        assert_eq!(state.blocks.len(), 2);
        assert_eq!(editor.text(cx), source);
        assert!(!editor.display_text(cx).contains("graph TD"));
        assert!(!editor.display_text(cx).contains("title"));
    });
}

#[gpui::test]
fn math_block_renders_svg_and_invalid_latex_falls_back(cx: &mut TestAppContext) {
    let source = "$$\n\\frac{a}{b}\n$$\n\n$$\n\\frac\n$$\n\ntail\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections
                .select_ranges([MultiBufferOffset(source.len())..MultiBufferOffset(source.len())]);
        });
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.previews.len(), 2);
        assert_eq!(state.blocks.len(), 2);
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, cx| {
        assert!(matches!(
            editor.math_state_for("\\frac{a}{b}", true, cx),
            crate::markdown_math::MathCacheState::Ready { .. }
        ));
        assert!(matches!(
            editor.math_state_for("\\frac", true, cx),
            crate::markdown_math::MathCacheState::Failed(_)
        ));
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn oversized_mermaid_diagram_hits_budget_without_crash(cx: &mut TestAppContext) {
    let big_body = "A --> B; ".repeat(8_000);
    let source = format!("```mermaid\ngraph TD\n{big_body}\n```\n\ntail\n");
    assert!(source.len() > crate::markdown_block_preview::MAX_MERMAID_SOURCE_BYTES);
    let (editor, cx) = setup(&source, cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections
                .select_ranges([MultiBufferOffset(source.len())..MultiBufferOffset(source.len())]);
        });
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert!(state.previews.is_empty());
        assert!(state.blocks.is_empty());
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn regular_fenced_code_blocks_stay_editable_without_block_replacement(cx: &mut TestAppContext) {
    let source = "before\n\n```rust\nfn demo() {}\n```\n\nafter\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, _, cx| {
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert!(state.previews.is_empty());
        assert!(state.blocks.is_empty());
        assert!(editor.display_text(cx).contains("fn demo() {}"));
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn leaving_diagram_collapses_preview_on_selection_release(cx: &mut TestAppContext) {
    let padding = "正文\n\n".repeat(30);
    let comments = (0..20).map(|ix| format!("%% {ix}\n")).collect::<String>();
    let source = format!(
        "{padding}```mermaid\ngraph LR\nA --> B\n{comments}```\n\n```text\nfirst\nsecond\n```\n\n{padding}"
    );
    let (editor, cx) = setup(&source, cx);
    let diagram = MultiBufferOffset(source.find("graph LR").expect("diagram source"));
    let first_visible = MultiBufferOffset(source.find("%% 16").expect("visible diagram row"));
    let cursor = MultiBufferOffset(source.find("second").expect("following code") + 2);
    editor.update_in(cx, |editor, window, cx| {
        editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
            selections.select_ranges([diagram..diagram]);
        });
        let snapshot = editor.display_snapshot(cx);
        let anchor = snapshot.buffer_snapshot().anchor_before(first_visible);
        editor.set_scroll_top_row(anchor.to_display_point(&snapshot).row(), window, cx);
    });
    cx.run_until_parked();
    let viewport = size(px(900.), px(620.));
    cx.draw(Default::default(), viewport, |_, _| {
        editor.clone().into_any_element()
    });
    let view_row = |editor: &mut Editor, cx: &mut Context<Editor>| {
        let snapshot = editor.display_snapshot(cx);
        let anchor = snapshot.buffer_snapshot().anchor_before(cursor);
        anchor.to_display_point(&snapshot).row().as_f64() - editor.scroll_position(cx).y
    };
    // 拖拽选区未决时，源码和下方预览保留原布局。
    editor.update_in(cx, |editor, window, cx| {
        let snapshot = editor.display_snapshot(cx);
        let old_row = view_row(editor, cx);
        assert!((0.0..editor.visible_line_count().expect("viewport")).contains(&old_row));
        let target = snapshot
            .buffer_snapshot()
            .anchor_before(cursor)
            .to_display_point(&snapshot);
        editor.begin_selection(target, false, 1, window, cx);
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::LiveBelow);
    });
    cx.draw(Default::default(), viewport, |_, _| {
        editor.clone().into_any_element()
    });
    editor.update_in(cx, |editor, window, cx| {
        editor.end_selection(window, cx);
    });
    cx.draw(Default::default(), viewport, |_, _| {
        editor.clone().into_any_element()
    });
    // 释放后光标落在图外：源码折叠回 Replace 渲染。
    editor.update_in(cx, |editor, _, cx| {
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::Replace);
        assert!(!editor.display_text(cx).contains("graph LR"));
        let selection = editor
            .selections
            .newest::<MultiBufferOffset>(&editor.display_snapshot(cx));
        assert_eq!(selection.range(), cursor..cursor);
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
fn math_block_click_edits_source_in_place_with_ime_guard_and_replace_restore(
    cx: &mut TestAppContext,
) {
    use gpui::EntityInputHandler as _;

    let prefix = (0..30)
        .map(|i| format!("第 {i} 行正文\n"))
        .collect::<String>();
    let source = format!("{prefix}\n$$\n\\frac{{a}}{{b}}\n$$\n\n尾部正文\n");
    let (editor, cx) = setup(&source, cx);

    // 光标在块外：Replace 渲染，latex 源码不可见。
    editor.update_in(cx, |editor, _, cx| {
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.active.len(), 1);
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::Replace);
        assert!(!editor.display_text(cx).contains("\\frac{a}{b}"));
    });
    cx.draw(Default::default(), size(px(900.), px(400.)), |_, _| {
        editor.clone().into_any_element()
    });
    cx.run_until_parked();
    // 再绘制一次，让 Ready 渲染写入 last_good，供后续失败兜底复用。
    cx.draw(Default::default(), size(px(900.), px(400.)), |_, _| {
        editor.clone().into_any_element()
    });

    let math_start = source.find("$$").expect("math");
    editor.update_in(cx, |editor, window, cx| {
        editor.set_scroll_top_row(crate::DisplayRow(18), window, cx);
    });
    cx.draw(Default::default(), size(px(900.), px(400.)), |_, _| {
        editor.clone().into_any_element()
    });

    // The source opens at the formula and the preview moves below it.
    let bounds = cx
        .debug_bounds("markdown-math-block")
        .expect("rendered math block");
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();

    let editing_id = editor.update_in(cx, |editor, _, cx| {
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::LiveBelow);
        let editing_id = *state.blocks.iter().next().expect("live preview block");
        assert_eq!(state.previews.len(), 1);
        assert!(editor.display_text(cx).contains("\\frac{a}{b}"));

        let latex_start = MultiBufferOffset(source.find("\\frac").expect("LaTeX source"));
        let snapshot = editor.display_snapshot(cx);
        let selection = editor.selections.newest::<MultiBufferOffset>(&snapshot);
        assert_eq!(selection.range(), latex_start..latex_start);

        // 光标内无块可锁；no_scroll 进入编辑后源码首行应仍在视口内。
        let scroll_y = editor.scroll_position(cx).y;
        let first_row = snapshot
            .buffer_snapshot()
            .anchor_before(MultiBufferOffset(math_start))
            .to_display_point(&snapshot)
            .row()
            .0 as f64;
        let visible = editor.visible_line_count().expect("viewport");
        assert!(
            (0.0..visible).contains(&(first_row - scroll_y)),
            "math source first row should stay in viewport when entering edit"
        );
        editing_id
    });

    // IME 组合期守卫：preedit 不刷新 previews，提交后才更新（版本复用）。
    let inner = source.find("{a}{b}").expect("args");
    editor.update_in(cx, |editor, window, cx| {
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(inner)..MultiBufferOffset(inner + 6)]);
        });
        editor.replace_and_mark_text_in_range(None, "pin", None, window, cx);
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert!(state.deferred_ime_refresh);
        assert_eq!(
            state.previews[0].math_latex.as_deref(),
            Some("\\frac{a}{b}")
        );

        // Committing incomplete LaTeX keeps the same live preview block.
        editor.replace_text_in_range(None, "", window, cx);
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert!(!state.deferred_ime_refresh);
        assert_eq!(state.previews[0].math_latex.as_deref(), Some("\\frac"));
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::LiveBelow);
        assert!(state.blocks.contains(&editing_id));
    });
    cx.run_until_parked();
    cx.draw(Default::default(), size(px(900.), px(400.)), |_, _| {
        editor.clone().into_any_element()
    });
    assert!(
        cx.debug_bounds("markdown-math-block").is_some(),
        "cursor inside the formula keeps its preview visible"
    );

    // 光标移回块外：恢复 Replace；不完整 latex 走 last_good 兜底而非报错面板。
    editor.update_in(cx, |editor, window, cx| {
        let tail = editor.text(cx).len();
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
        });
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.active.len(), 1);
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::Replace);
        assert!(!editor.display_text(cx).contains("\\frac"));
    });
    cx.draw(Default::default(), size(px(900.), px(400.)), |_, _| {
        editor.clone().into_any_element()
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, cx| {
        assert!(matches!(
            editor.math_state_for("\\frac", true, cx),
            crate::markdown_math::MathCacheState::Failed(_)
        ));
    });
    cx.draw(Default::default(), size(px(900.), px(400.)), |_, _| {
        editor.clone().into_any_element()
    });
    assert!(
        cx.debug_bounds("markdown-math-block").is_some(),
        "Replace preview should fall back to last good image for invalid latex"
    );
}

#[gpui::test]
async fn body_images_render_vault_relative_preserve_inline_prose_and_block_unsafe_paths(
    cx: &mut TestAppContext,
) {
    use language::{Language, LanguageConfig};
    use project::{FakeFs, Fs as _, Project};

    crate::editor_tests::init_test(cx, |_| {});
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/vault",
        serde_json::json!({
            "notes": {
                "doc.md": "![示例图](../attachments/sample.svg)\n\n正文 ![内联图](../attachments/sample.svg) 结尾\n\n![越界](../../../etc/passwd.png)\n"
            },
            "attachments": {}
        }),
    )
    .await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="red"/></svg>"#;
    fs.write("/vault/attachments/sample.svg".as_ref(), svg)
        .await
        .unwrap();

    let project = Project::test(fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let buffer = project
        .update(cx, |project, cx| {
            project.open_local_buffer("/vault/notes/doc.md", cx)
        })
        .await
        .unwrap();
    buffer.update(cx, |buffer, cx| {
        buffer.set_language(
            Some(Arc::new(Language::new(
                LanguageConfig {
                    name: "Markdown".into(),
                    ..Default::default()
                },
                None,
            ))),
            cx,
        );
    });

    let (editor, cx) = cx.add_window_view(|window, cx| {
        Editor::for_buffer(buffer, Some(project.clone()), window, cx)
    });
    cx.run_until_parked();

    editor.update_in(cx, |editor, window, cx| {
        let len = editor.text(cx).len();
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(len)..MultiBufferOffset(len)]);
        });
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.previews.len(), 3);
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::Replace);
        assert_eq!(state.active[1].placement, BlockPreviewPlacement::LiveBelow);
        assert_eq!(state.active[2].placement, BlockPreviewPlacement::Replace);

        let displayed = editor.display_text(cx);
        assert!(!displayed.contains("示例图"));
        assert!(displayed.contains("正文"));
        assert!(displayed.contains("结尾"));

        let safe_state = crate::markdown_image::NoteImageCache::get_or_request_for_editor(
            editor,
            "../attachments/sample.svg",
            cx,
        );
        assert!(!matches!(
            safe_state,
            crate::markdown_image::NoteImageState::Failed(_)
        ));
        let blocked_state = crate::markdown_image::NoteImageCache::get_or_request_for_editor(
            editor,
            "../../../etc/passwd.png",
            cx,
        );
        assert!(matches!(
            blocked_state,
            crate::markdown_image::NoteImageState::Failed(_)
        ));
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, cx| {
        let ready = crate::markdown_image::NoteImageCache::get_or_request_for_editor(
            editor,
            "../attachments/sample.svg",
            cx,
        );
        assert!(matches!(
            ready,
            crate::markdown_image::NoteImageState::Ready { .. }
        ));
    });
}

#[test]
fn horizontal_rule_in_body_is_previewed() {
    let source = "# Title\n\n---\n\nbody\n";
    let ranges = preview_ranges(source);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].kind, PreviewKind::Rule);
    assert_eq!(&source[ranges[0].source.clone()], "---");
}

#[gpui::test]
fn inserted_math_has_a_live_preview_before_typing(cx: &mut TestAppContext) {
    let (editor, cx) = setup("", cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.insert_markdown_math_block(&crate::actions::InsertMathBlock, window, cx);
        let state = editor.markdown_block_previews.as_ref().expect("state");
        assert_eq!(state.active[0].placement, BlockPreviewPlacement::LiveBelow);
        assert_eq!(state.previews[0].math_latex.as_deref(), Some(""));
        assert_eq!(editor.text(cx), "$$\n\n$$\n");
    });
}
