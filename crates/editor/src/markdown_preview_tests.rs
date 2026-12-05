use std::{path::Path, sync::Arc};

use fs::Fs as _;
use gpui::{
    AppContext as _, Context, Entity, IntoElement as _, TestAppContext, VisualTestContext, px, size,
};
use language::{Buffer, Capability, Language, LanguageConfig};
use multi_buffer::{MultiBuffer, MultiBufferOffset};
use project::{FakeFs, Project};
use text::Point;
use util::path;
use workspace::item::{Item, SaveOptions};

use crate::{
    Editor, MarkdownEditMode, Undo,
    display_map::{Block, DisplayRow},
    markdown_frontmatter::PropertyValue,
};

const SOURCE: &str = "# 标题\n\n正文 **强调**\n\n```mermaid\ngraph TD\n  A --> B\n```\n";

fn markdown_language() -> Arc<Language> {
    Arc::new(Language::new(
        LanguageConfig {
            name: "Markdown".into(),
            ..Default::default()
        },
        None,
    ))
}

fn markdown_buffer(source: &str, cx: &mut TestAppContext) -> Entity<Buffer> {
    cx.new(|cx| {
        let mut buffer = Buffer::local(source, cx);
        buffer.set_language(Some(markdown_language()), cx);
        buffer
    })
}

fn setup<'a>(
    source: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Editor>, &'a mut VisualTestContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = markdown_buffer(source, cx);
    cx.add_window_view(|window, cx| Editor::for_buffer(buffer, None, window, cx))
}

fn custom_blocks(editor: &Editor, cx: &mut Context<Editor>) -> usize {
    let snapshot = editor.display_snapshot(cx);
    snapshot
        .blocks_in_range(DisplayRow(0)..DisplayRow(snapshot.max_row().0 + 1))
        .filter(|(_, block)| matches!(block, Block::Custom(_)))
        .count()
}

fn hidden_marker_folds(editor: &Editor, cx: &mut Context<Editor>) -> usize {
    let snapshot = editor.display_snapshot(cx);
    snapshot
        .folds_in_range(MultiBufferOffset(0)..MultiBufferOffset(editor.text(cx).len()))
        .count()
}

#[gpui::test]
fn markdown_edit_mode_round_trip_preserves_the_buffer_and_undo(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(
            editor.markdown_edit_mode(cx),
            Some(MarkdownEditMode::LivePreview)
        );
        let buffer = editor.buffer().clone();
        assert!(hidden_marker_folds(editor, cx) > 0);
        assert_eq!(custom_blocks(editor, cx), 1);

        editor.set_markdown_edit_mode(MarkdownEditMode::Source, window, cx);
        assert_eq!(
            editor.markdown_edit_mode(cx),
            Some(MarkdownEditMode::Source)
        );
        assert_eq!(editor.display_text(cx), SOURCE);
        assert_eq!(hidden_marker_folds(editor, cx), 0);
        assert_eq!(custom_blocks(editor, cx), 0);
        editor.insert("示例\n", window, cx);

        editor.set_markdown_edit_mode(MarkdownEditMode::LivePreview, window, cx);
        assert_eq!(editor.buffer(), &buffer);
        assert!(editor.text(cx).starts_with("示例\n"));
        assert!(hidden_marker_folds(editor, cx) > 0);
        assert_eq!(custom_blocks(editor, cx), 1);
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn markdown_typing_renders_completed_emphasis_without_moving_the_caret(cx: &mut TestAppContext) {
    use crate::display_map::HighlightKey;

    let source = "# 写作\n\n";
    let (editor, cx) = setup(source, cx);
    editor.update_in(cx, |editor, window, cx| {
        let end = MultiBufferOffset(source.len());
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([end..end]);
        });
        editor.handle_input("**粗体*", window, cx);
        editor.finalize_last_transaction(cx);
        assert_eq!(editor.text(cx), format!("{source}**粗体*"));
        assert!(
            editor
                .display_map
                .read(cx)
                .text_highlights(HighlightKey::MarkdownStrong)
                .is_none_or(|(_, ranges)| ranges.is_empty())
        );
        editor.handle_input("*", window, cx);
        editor.finalize_last_transaction(cx);
        assert_eq!(editor.display_text(cx), "写作\n\n粗体");
        let (style, ranges) = editor
            .display_map
            .read(cx)
            .text_highlights(HighlightKey::MarkdownStrong)
            .expect("strong style");
        assert_eq!(style.font_weight, Some(gpui::FontWeight::BOLD));
        assert_eq!(ranges.len(), 1);
        let inside = MultiBufferOffset(source.len() + 2);
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([inside..inside]);
        });
        assert_eq!(editor.display_text(cx), "写作\n\n粗体");
        let inner_end = MultiBufferOffset(inside.0 + "粗体".len());
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([inside..inner_end]);
        });
        editor.copy(&crate::Copy, window, cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("粗体".to_string())
        );
        editor.insert("改写", window, cx);
        editor.finalize_last_transaction(cx);
        assert_eq!(editor.text(cx), format!("{source}**改写**"));
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), format!("{source}**粗体**"));
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), format!("{source}**粗体*"));
        assert!(
            editor
                .display_map
                .read(cx)
                .text_highlights(HighlightKey::MarkdownStrong)
                .is_none_or(|(_, ranges)| ranges.is_empty())
        );
        editor.redo(&crate::Redo, window, cx);
        assert_eq!(editor.text(cx), format!("{source}**粗体**"));
        editor.select_all(&crate::SelectAll, window, cx);
        editor.copy(&crate::Copy, window, cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(editor.text(cx))
        );
        editor.set_markdown_edit_mode(MarkdownEditMode::Source, window, cx);
        assert!(
            editor
                .display_map
                .read(cx)
                .text_highlights(HighlightKey::MarkdownStrong)
                .is_none()
        );
        assert_eq!(editor.display_text(cx), editor.text(cx));
    });
}

#[gpui::test]
fn markdown_reading_keeps_rendering_and_preserves_unsaved_edits(cx: &mut TestAppContext) {
    let source = format!("---\ndone: false\n---\n\n{SOURCE}");
    let (editor, cx) = setup(&source, cx);
    editor.update_in(cx, |editor, window, cx| {
        let buffer = editor.buffer().clone();
        let body = source.find("正文").expect("body");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(body)..MultiBufferOffset(body)]);
        });
        editor.insert("新增 ", window, cx);
        editor.finalize_last_transaction(cx);
        let edited = editor.text(cx);
        assert!(edited.contains("新增 正文"));

        // 光标停在 `#` 标记上时标题前缀可见，阅读模式下必须隐藏。
        let heading = edited.find("# 标题").expect("heading");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(heading)..MultiBufferOffset(heading)]);
        });
        assert!(editor.display_text(cx).contains("# 标题"));

        editor.toggle_markdown_reading(window, cx);
        assert_eq!(
            editor.markdown_edit_mode(cx),
            Some(MarkdownEditMode::Reading)
        );
        assert_eq!(editor.buffer(), &buffer);
        assert!(editor.read_only(cx));
        assert!(!editor.is_underlying_read_only(cx));
        assert_eq!(custom_blocks(editor, cx), 2);
        assert!(!editor.display_text(cx).contains("# 标题"));

        editor.insert("误输入", window, cx);
        editor.undo(&Undo, window, cx);
        assert!(!editor.set_frontmatter_property(
            "done",
            PropertyValue::Checkbox(true),
            window,
            cx
        ));
        assert_eq!(editor.text(cx), edited);

        editor.toggle_markdown_reading(window, cx);
        assert!(!editor.read_only(cx));
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), source);
    });
}

#[gpui::test]
async fn markdown_reading_allows_saving_prior_edits(cx: &mut TestAppContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/vault"), serde_json::json!({ "note.md": "正文\n" }))
        .await;
    let project = Project::test(fs.clone(), [path!("/vault").as_ref()], cx).await;
    let buffer = project
        .update(cx, |project, cx| {
            project.open_local_buffer(path!("/vault/note.md"), cx)
        })
        .await
        .expect("open test note");
    buffer.update(cx, |buffer, cx| {
        buffer.set_language(Some(markdown_language()), cx)
    });
    let (editor, cx) = cx.add_window_view(|window, cx| {
        Editor::for_buffer(buffer, Some(project.clone()), window, cx)
    });

    editor
        .update_in(cx, |editor, window, cx| {
            editor.insert("新增 ", window, cx);
            editor.toggle_markdown_reading(window, cx);
            assert!(editor.read_only(cx));
            assert!(Item::can_save(editor, cx));
            let options = SaveOptions {
                format: false,
                ..SaveOptions::default()
            };
            Item::save(editor, options, project, window, cx)
        })
        .await
        .expect("save pending edits while reading");

    let saved = fs
        .load(Path::new(path!("/vault/note.md")))
        .await
        .expect("read saved note");
    assert_eq!(saved, "新增 正文\n");
}

#[gpui::test]
fn singleton_multibuffer_enables_in_place_preview(cx: &mut TestAppContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = markdown_buffer(SOURCE, cx);
    let multibuffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx));
    let (editor, cx) =
        cx.add_window_view(|window, cx| Editor::for_multibuffer(multibuffer, None, window, cx));
    editor.update_in(cx, |editor, _, cx| {
        assert!(editor.markdown_reveal.is_some());
        assert!(editor.markdown_tables.is_some());
        assert!(editor.markdown_block_previews.is_some());
        assert!(!editor.display_text(cx).contains("**"));
        assert!(!editor.display_text(cx).contains("graph TD"));
        assert_eq!(custom_blocks(editor, cx), 1);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn input_editors_keep_source(cx: &mut TestAppContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = markdown_buffer(SOURCE, cx);
    let multibuffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx));
    let (single_line, cx) = cx.add_window_view(|window, cx| {
        Editor::new(
            crate::EditorMode::SingleLine,
            multibuffer.clone(),
            None,
            window,
            cx,
        )
    });
    single_line.update_in(cx, |editor, window, cx| {
        editor.enable_markdown_preview(window, cx);
        assert!(editor.markdown_reveal.is_none());
        assert!(editor.markdown_tables.is_none());
        assert!(editor.markdown_block_previews.is_none());
        assert!(editor.display_text(cx).contains("**"));
        assert_eq!(custom_blocks(editor, cx), 0);
    });

    let (auto_height, cx) = cx.add_window_view(|window, cx| {
        Editor::new(
            crate::EditorMode::AutoHeight {
                min_lines: 1,
                max_lines: None,
            },
            multibuffer,
            None,
            window,
            cx,
        )
    });
    auto_height.update_in(cx, |editor, window, cx| {
        editor.enable_markdown_preview(window, cx);
        assert!(editor.markdown_reveal.is_none());
        assert!(editor.display_text(cx).contains("**"));
        assert_eq!(custom_blocks(editor, cx), 0);
    });
}

#[gpui::test]
fn excerpt_multibuffer_keeps_source(cx: &mut TestAppContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = markdown_buffer(SOURCE, cx);
    let multibuffer = cx.new(|cx| {
        let mut multibuffer = MultiBuffer::new(Capability::ReadWrite);
        let max_point = buffer.read(cx).max_point();
        multibuffer.set_excerpts_for_buffer(buffer, [Point::new(0, 0)..max_point], 0, cx);
        multibuffer
    });
    let (editor, cx) =
        cx.add_window_view(|window, cx| Editor::for_multibuffer(multibuffer, None, window, cx));
    editor.update_in(cx, |editor, _, cx| {
        assert!(editor.markdown_reveal.is_none());
        assert!(editor.markdown_tables.is_none());
        assert!(editor.markdown_block_previews.is_none());
        assert!(editor.display_text(cx).contains("**"));
        assert!(editor.display_text(cx).contains("graph TD"));
        assert_eq!(custom_blocks(editor, cx), 0);
    });
}

#[gpui::test]
fn re_enabling_does_not_accumulate_blocks_or_folds(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    editor.update_in(cx, |editor, window, cx| {
        let blocks = custom_blocks(editor, cx);
        let folds = hidden_marker_folds(editor, cx);
        assert!(blocks > 0 && folds > 0);
        editor.enable_markdown_preview(window, cx);
        editor.enable_markdown_preview(window, cx);
        assert_eq!(custom_blocks(editor, cx), blocks);
        assert_eq!(hidden_marker_folds(editor, cx), folds);
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn clone_owns_preview_state_and_blocks(cx: &mut TestAppContext) {
    let (editor, cx) = setup(SOURCE, cx);
    // 必须在 cx.new 内调用 clone：闭包里的 cx 属于克隆自己，
    // 用原编辑器的上下文会让块与订阅绑到原编辑器。
    let clone = editor.update_in(cx, |editor, window, cx| {
        cx.new(|cx| editor.clone(window, cx))
    });
    let fence = SOURCE.find("```mermaid").expect("fence");
    clone.update_in(cx, |clone, window, cx| {
        assert!(clone.markdown_block_previews.is_some());
        assert_eq!(custom_blocks(clone, cx), 1);
        assert!(!clone.display_text(cx).contains("graph TD"));
        clone.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(fence)..MultiBufferOffset(fence)]);
        });
        assert!(clone.display_text(cx).contains("```mermaid"));
        // 光标进入块内后源码原位可编辑，图表仍在下方实时预览。
        assert_eq!(custom_blocks(clone, cx), 1);
        clone.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(0)]);
        });
        assert!(!clone.display_text(cx).contains("graph TD"));
        assert_eq!(custom_blocks(clone, cx), 1);
    });
    editor.update_in(cx, |editor, _, cx| {
        assert_eq!(custom_blocks(editor, cx), 1);
        assert!(!editor.display_text(cx).contains("graph TD"));
        assert_eq!(
            editor
                .selections
                .newest::<MultiBufferOffset>(&editor.display_snapshot(cx))
                .start
                .0,
            0
        );
        assert_eq!(editor.text(cx), SOURCE);
    });
}

#[gpui::test]
fn block_click_targets_its_own_editor(cx: &mut TestAppContext) {
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = markdown_buffer(SOURCE, cx);
    let (first, cx) =
        cx.add_window_view(|window, cx| Editor::for_buffer(buffer.clone(), None, window, cx));
    let (second, second_cx) =
        cx.add_window_view(|window, cx| Editor::for_buffer(buffer, None, window, cx));
    let code_start = MultiBufferOffset(SOURCE.find("graph TD").expect("diagram source"));
    second.update_in(second_cx, |second, _, cx| {
        assert_eq!(custom_blocks(second, cx), 1);
    });
    second_cx.draw(Default::default(), size(px(900.), px(700.)), |_, _| {
        second.clone().into_any_element()
    });
    let bounds = second_cx
        .debug_bounds("markdown-diagram")
        .expect("rendered diagram");
    assert!(bounds.size.height > px(0.));
    second_cx.simulate_click(bounds.center(), Default::default());
    second_cx.run_until_parked();
    second.update_in(second_cx, |second, _, cx| {
        assert!(second.display_text(cx).contains("```mermaid"));
        let selection = second
            .selections
            .newest::<MultiBufferOffset>(&second.display_snapshot(cx));
        assert_eq!(selection.range(), code_start..code_start);
    });
    first.update_in(cx, |first, _, cx| {
        assert_eq!(custom_blocks(first, cx), 1);
        assert!(!first.display_text(cx).contains("graph TD"));
        assert_eq!(
            first
                .selections
                .newest::<MultiBufferOffset>(&first.display_snapshot(cx))
                .start
                .0,
            0
        );
    });
}

#[gpui::test]
async fn m1_cross_block_selection_copy_undo_ime_and_save_reopen_roundtrip(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;

    crate::editor_tests::init_test(cx, |_| {});
    let initial = "# 标题\n\n- 第一项\n\n> 引用一段\n\n```rust\nlet v = 1;\n```\n\n$$\nx^2\n$$\n";
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/vault"), serde_json::json!({ "note.md": initial }))
        .await;
    let project = Project::test(fs.clone(), [path!("/vault").as_ref()], cx).await;
    let buffer = project
        .update(cx, |project, cx| {
            project.open_local_buffer(path!("/vault/note.md"), cx)
        })
        .await
        .expect("open note");
    buffer.update(cx, |buffer, cx| {
        buffer.set_language(Some(markdown_language()), cx)
    });
    let (editor, cx) = cx.add_window_view(|window, cx| {
        Editor::for_buffer(buffer, Some(project.clone()), window, cx)
    });

    let saved_text = editor.update_in(cx, |editor, window, cx| {
        // Cross-block selection copy returns raw markdown source verbatim.
        editor.select_all(&crate::SelectAll, window, cx);
        editor.copy(&crate::Copy, window, cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(initial)
        );

        // Simulate Chinese IME composition and commit inside blockquote line.
        let quote_pos = initial.find("一段").expect("quote body");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(quote_pos)..MultiBufferOffset(quote_pos)]);
        });
        editor.replace_and_mark_text_in_range(None, "zhongwen", None, window, cx);
        editor.replace_text_in_range(None, "中文", window, cx);
        editor.finalize_last_transaction(cx);
        assert!(editor.text(cx).contains("> 引用中文一段"));

        // Undo & redo preserve exact content.
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.text(cx), initial);
        editor.redo(&crate::Redo, window, cx);
        assert!(editor.text(cx).contains("> 引用中文一段"));

        let text = editor.text(cx);
        let options = SaveOptions {
            format: false,
            ..SaveOptions::default()
        };
        let task = Item::save(editor, options, project.clone(), window, cx);
        (task, text)
    });
    saved_text.0.await.expect("save edited note");

    // Reopen from disk and verify exact source matches.
    let reopened = project
        .update(cx, |project, cx| {
            project.open_local_buffer(path!("/vault/note.md"), cx)
        })
        .await
        .expect("reopen note");
    reopened.update(cx, |buf, _| {
        assert_eq!(buf.text(), saved_text.1);
    });
}

#[gpui::test]
fn shared_markdown_parse_reuses_version_cache_and_parses_atx_and_setext_headings(
    cx: &mut TestAppContext,
) {
    let doc = concat!(
        "---\ntitle: 测试\n# not heading\n---\n\n",
        "Setext 一级\n===========\n\n",
        "Setext 二级\n-----------\n\n",
        "# **加粗** ATX 标题 ##\n\n",
        "```rust\n# Not a heading\n```\n\n",
        "| 列A | 列B |\n| --- | --- |\n| 1 | 2 |\n\n",
        "行内公式 $x^2$ 与块公式：\n\n$$\ny^2\n$$\n",
    );
    let (editor, cx) = setup(doc, cx);
    editor.update_in(cx, |editor, window, cx| {
        let parse_a = editor
            .shared_markdown_parse(cx)
            .expect("cached shared markdown parse");
        let parse_b = editor
            .shared_markdown_parse(cx)
            .expect("same version reuses cached parse");
        assert!(std::sync::Arc::ptr_eq(&parse_a, &parse_b));

        let (_, _, headings) = editor
            .markdown_headings(cx)
            .expect("extract headings from shared parse");
        assert_eq!(
            headings,
            vec![
                super::EditorMarkdownHeading {
                    level: 1,
                    title: "Setext 一级".to_string(),
                    row: 5,
                },
                super::EditorMarkdownHeading {
                    level: 2,
                    title: "Setext 二级".to_string(),
                    row: 8,
                },
                super::EditorMarkdownHeading {
                    level: 1,
                    title: "加粗 ATX 标题".to_string(),
                    row: 11,
                },
            ]
        );
        // Calling markdown_headings must not discard or duplicate the cached parse.
        let parse_c = editor.shared_markdown_parse(cx).expect("still cached");
        assert!(std::sync::Arc::ptr_eq(&parse_a, &parse_c));

        // Editing invalidates the parse cache cleanly for the new buffer version.
        let tail = doc.len();
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(tail)..MultiBufferOffset(tail)]);
        });
        editor.insert("\n## 新增节\n", window, cx);
        let parse_next = editor
            .shared_markdown_parse(cx)
            .expect("updated parse after edit");
        assert!(!std::sync::Arc::ptr_eq(&parse_a, &parse_next));
        let (_, _, updated_headings) = editor.markdown_headings(cx).expect("updated headings");
        assert_eq!(updated_headings.len(), 4);
        assert_eq!(updated_headings[3].title, "新增节");
        assert_eq!(updated_headings[3].level, 2);
    });
}

#[gpui::test]
fn long_markdown_doc_cursor_moves_and_edits_stay_responsive(cx: &mut TestAppContext) {
    let mut long_doc = String::from("# 长文档性能样本\n\n");
    for i in 0..80 {
        long_doc.push_str(&format!(
            "## 章节 {i}\n\n这里包含 **加粗** 与 [链接{i}](https://example.test/{i}) 以及普通段落正文。\n\n> 引用第 {i} 段\n\n```rust\nlet x_{i} = {i};\n```\n\n"
        ));
    }
    crate::editor_tests::init_test(cx, |_| {});
    let buffer = markdown_buffer(&long_doc, cx);
    let (editor, cx) =
        cx.add_window_view(|window, cx| Editor::for_buffer(buffer, None, window, cx));
    editor.update_in(cx, |editor, window, cx| {
        let initial_parse = editor.shared_markdown_parse(cx).expect("cached parse");
        let mut offsets = Vec::with_capacity(20);
        for (idx, (pos, _)) in long_doc.match_indices("普通段落正文").enumerate() {
            if idx % 3 == 0 {
                offsets.push(pos + 3);
                if offsets.len() == 20 {
                    break;
                }
            }
        }
        for offset in offsets {
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(offset)..MultiBufferOffset(offset)]);
            });
        }
        let after_cursor_parse = editor.shared_markdown_parse(cx).expect("still cached");
        assert!(std::sync::Arc::ptr_eq(&initial_parse, &after_cursor_parse));

        let edit_pos = long_doc.find("普通段落正文").expect("prose target");
        editor.change_selections(Default::default(), window, cx, |selections| {
            selections.select_ranges([MultiBufferOffset(edit_pos)..MultiBufferOffset(edit_pos)]);
        });
        for ch in ["一", "二", "三"] {
            editor.insert(ch, window, cx);
        }
        assert!(editor.text(cx).contains("一二三普通段落正文"));
    });
}
