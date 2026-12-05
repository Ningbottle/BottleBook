use crate::{
    Copy, CopyAndTrim, CopyMarkdownLink, CopyMarkdownLinkAtCursor, CopyPermalinkToLine,
    CopyWikiLink, CopyWikiLinkAtCursor, Cut, DisplayPoint, DisplaySnapshot, Editor,
    EvaluateSelectedText, FindAllReferences, GoToDeclaration, GoToDefinition, GoToDefinitionSplit,
    GoToImplementation, GoToTypeDefinition, InsertCallout, InsertCodeBlock, InsertHorizontalRule,
    InsertImageFromFile, InsertMarkdownTable, InsertMathBlock, InsertWikiLink,
    MarkdownCalloutCategory, Paste, Rename, RevealInFileManager, RunToCursor, SelectAll,
    SelectMode, SelectionEffects, SelectionExt, SetMarkdownHeading, ToDisplayPoint,
    ToggleBlockQuote, ToggleBold, ToggleBulletList, ToggleCodeActions, ToggleHighlight,
    ToggleInlineCode, ToggleItalic, ToggleOrderedList, ToggleStrikethrough, ToggleTaskCheckbox,
    ToggleTaskList, UnfoldLines,
    actions::{Fold, Format, FormatSelections},
    markdown_reveal::list_marker_parts,
    markdown_wikilinks::extract_markdown_link_at,
    selections_collection::SelectionsCollection,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, Context, DismissEvent, Entity, Focusable as _, Pixels, Point, Subscription, Window,
};
use language::ToOffset as _;
use multi_buffer::MultiBufferRow;
use project::DisableAiSettings;
use std::ops::Range;
use text::PointUtf16;
use workspace::OpenInTerminal;
use zed_actions::agent::AddSelectionToThread;
use zed_actions::buffer_search::Deploy;
use zed_actions::preview::{
    markdown::OpenPreview as OpenMarkdownPreview, svg::OpenPreview as OpenSvgPreview,
};

#[derive(Debug)]
pub enum MenuPosition {
    /// When the editor is scrolled, the context menu stays on the exact
    /// same position on the screen, never disappearing.
    PinnedToScreen(Point<Pixels>),
    /// When the editor is scrolled, the context menu follows the position it is associated with.
    /// Disappears when the position is no longer visible.
    PinnedToEditor {
        source: multi_buffer::Anchor,
        offset: Point<Pixels>,
    },
}

pub struct MouseContextMenu {
    pub(crate) position: MenuPosition,
    pub(crate) context_menu: Entity<ui::ContextMenu>,
    _dismiss_subscription: Subscription,
    _cursor_move_subscription: Subscription,
}

impl std::fmt::Debug for MouseContextMenu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MouseContextMenu")
            .field("position", &self.position)
            .field("context_menu", &self.context_menu)
            .finish()
    }
}

impl MouseContextMenu {
    pub(crate) fn pinned_to_editor(
        editor: &mut Editor,
        source: multi_buffer::Anchor,
        position: Point<Pixels>,
        context_menu: Entity<ui::ContextMenu>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Option<Self> {
        let editor_snapshot = editor.snapshot(window, cx);
        let content_origin = editor.last_bounds?.origin
            + Point {
                x: editor.gutter_dimensions.width,
                y: Pixels::ZERO,
            };
        let source_position = editor.to_pixel_point(source, &editor_snapshot, window, cx)?;
        let menu_position = MenuPosition::PinnedToEditor {
            source,
            offset: position - (source_position + content_origin),
        };
        Some(MouseContextMenu::new(
            editor,
            menu_position,
            context_menu,
            window,
            cx,
        ))
    }

    pub(crate) fn new(
        editor: &Editor,
        position: MenuPosition,
        context_menu: Entity<ui::ContextMenu>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Self {
        let context_menu_focus = context_menu.focus_handle(cx);

        // Since `ContextMenu` is rendered in a deferred fashion its focus
        // handle is not linked to the Editor's until after the deferred draw
        // callback runs.
        // We need to wait for that to happen before focusing it, so that
        // calling `contains_focused` on the editor's focus handle returns
        // `true` when the `ContextMenu` is focused.
        let focus_handle = context_menu_focus.clone();
        cx.on_next_frame(window, move |_, window, cx| {
            cx.on_next_frame(window, move |_, window, cx| {
                window.focus(&focus_handle, cx);
            });
        });

        let _dismiss_subscription = cx.subscribe_in(&context_menu, window, {
            let context_menu_focus = context_menu_focus.clone();
            move |editor, _, _event: &DismissEvent, window, cx| {
                editor.mouse_context_menu.take();
                if context_menu_focus.contains_focused(window, cx) {
                    window.focus(&editor.focus_handle(cx), cx);
                }
            }
        });

        let selection_init = *editor.selections.newest_anchor();

        let _cursor_move_subscription = cx.subscribe_in(
            &cx.entity(),
            window,
            move |editor, _, event: &crate::EditorEvent, window, cx| {
                let crate::EditorEvent::SelectionsChanged { local: true } = event else {
                    return;
                };
                let display_snapshot = &editor
                    .display_map
                    .update(cx, |display_map, cx| display_map.snapshot(cx));
                let selection_init_range = selection_init.display_range(display_snapshot);
                let selection_now_range = editor
                    .selections
                    .newest_anchor()
                    .display_range(display_snapshot);
                if selection_now_range == selection_init_range {
                    return;
                }
                editor.mouse_context_menu.take();
                if context_menu_focus.contains_focused(window, cx) {
                    window.focus(&editor.focus_handle(cx), cx);
                }
            },
        );

        Self {
            position,
            context_menu,
            _dismiss_subscription,
            _cursor_move_subscription,
        }
    }
}

fn display_ranges<'a>(
    display_map: &'a DisplaySnapshot,
    selections: &'a SelectionsCollection,
) -> impl Iterator<Item = Range<DisplayPoint>> + 'a {
    let pending = selections.pending_anchor();
    selections
        .disjoint_anchors()
        .iter()
        .chain(pending)
        .map(move |s| s.start.to_display_point(display_map)..s.end.to_display_point(display_map))
}

pub fn deploy_context_menu(
    editor: &mut Editor,
    position: Option<Point<Pixels>>,
    point: DisplayPoint,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    if !editor.is_focused(window) {
        window.focus(&editor.focus_handle(cx), cx);
    }

    let display_map = editor.display_snapshot(cx);
    let source_anchor = display_map.display_point_to_anchor(point, text::Bias::Right);
    let context_menu = if let Some(custom) = editor.custom_context_menu.take() {
        let menu = custom(editor, point, window, cx);
        editor.custom_context_menu = Some(custom);
        let Some(menu) = menu else {
            return;
        };
        menu
    } else {
        // Don't show context menu for inline editors (only applies to default menu)
        if !editor.mode().is_full() {
            return;
        }

        // Don't show the context menu if there isn't a project associated with this editor
        let Some(project) = editor.project.clone() else {
            return;
        };

        let snapshot = editor.snapshot(window, cx);
        let display_map = editor.display_snapshot(cx);
        let buffer = snapshot.buffer_snapshot();
        let anchor = buffer.anchor_before(point.to_point(&display_map));
        if !display_ranges(&display_map, &editor.selections).any(|r| r.contains(&point)) {
            // Move the cursor to the clicked location so that dispatched actions make sense
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |s| {
                s.clear_disjoint();
                s.set_pending_anchor_range(anchor..anchor, SelectMode::Character);
            });
        }

        let focus = window.focused(cx);
        let has_reveal_target = editor.target_file(cx).is_some();
        let has_selections = editor
            .selections
            .all::<PointUtf16>(&display_map)
            .into_iter()
            .any(|s| !s.is_empty());
        let has_git_repo =
            buffer
                .anchor_to_buffer_anchor(anchor)
                .is_some_and(|(buffer_anchor, _)| {
                    project
                        .read(cx)
                        .git_store()
                        .read(cx)
                        .repository_and_path_for_buffer_id(buffer_anchor.buffer_id, cx)
                        .is_some()
                });

        let evaluate_selection = window.is_action_available(&EvaluateSelectedText, cx);
        let run_to_cursor = window.is_action_available(&RunToCursor, cx);
        let format_selections = window.is_action_available(&FormatSelections, cx);
        let disable_ai = DisableAiSettings::is_ai_disabled_for_buffer(
            editor.buffer.read(cx).as_singleton().as_ref(),
            cx,
        );

        let is_markdown = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).language())
            .is_some_and(|language| language.name().as_ref() == "Markdown");

        let is_svg = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).file())
            .is_some_and(|file| {
                std::path::Path::new(file.file_name(cx))
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
            });

        if is_markdown {
            let cursor_row = MultiBufferRow(point.to_point(&display_map).row);
            let can_unfold = display_map.is_line_folded(cursor_row);
            let state = MarkdownMenuState {
                is_read_only: editor.read_only(cx),
                is_reading: editor.is_markdown_reading(),
                has_link: markdown_link_at_cursor(editor, cx),
                on_task_line: cursor_on_task_line(editor, cx),
                can_fold: !can_unfold && display_map.crease_for_buffer_row(cursor_row).is_some(),
                can_unfold,
                has_reveal_target,
            };
            return finish_context_menu(
                editor,
                position,
                source_anchor,
                ui::ContextMenu::build(window, cx, |menu, _window, cx| {
                    let builder = build_markdown_context_menu(menu, cx, state);
                    match focus {
                        Some(focus) => builder.context(focus),
                        None => builder,
                    }
                }),
                window,
                cx,
            );
        }

        ui::ContextMenu::build(window, cx, |menu, _window, _cx| {
            let builder = menu
                .on_blur_subscription(Subscription::new(|| {}))
                .when(run_to_cursor, |builder| {
                    builder.action("Run to Cursor", Box::new(RunToCursor))
                })
                .when(evaluate_selection && has_selections, |builder| {
                    builder.action("Evaluate Selection", Box::new(EvaluateSelectedText))
                })
                .when(
                    run_to_cursor || (evaluate_selection && has_selections),
                    |builder| builder.separator(),
                )
                .action("Go to Definition", Box::new(GoToDefinition::default()))
                .action("Go to Declaration", Box::new(GoToDeclaration::default()))
                .action(
                    "Go to Type Definition",
                    Box::new(GoToTypeDefinition::default()),
                )
                .action(
                    "Go to Implementation",
                    Box::new(GoToImplementation::default()),
                )
                .action(
                    "Find All References",
                    Box::new(FindAllReferences::default()),
                )
                .action(
                    "Show Incoming Calls",
                    Box::new(zed_actions::ShowIncomingCalls),
                )
                .action(
                    "Show Outgoing Calls",
                    Box::new(zed_actions::ShowOutgoingCalls),
                )
                .separator()
                .action("Rename Symbol", Box::new(Rename))
                .action("Format Buffer", Box::new(Format))
                .when(format_selections, |cx| {
                    cx.action("Format Selections", Box::new(FormatSelections))
                })
                .action(
                    "Show Code Actions",
                    Box::new(ToggleCodeActions {
                        deployed_from: None,
                        quick_launch: false,
                    }),
                )
                .when(!disable_ai && has_selections, |this| {
                    this.action("Add to Agent Thread", Box::new(AddSelectionToThread))
                })
                .separator()
                .action("Cut", Box::new(Cut))
                .action("Copy", Box::new(Copy))
                .action("Copy and Trim", Box::new(CopyAndTrim))
                .action("Paste", Box::new(Paste))
                .separator()
                .action_disabled_when(
                    !has_reveal_target,
                    ui::utils::reveal_in_file_manager_label(false),
                    Box::new(RevealInFileManager),
                )
                .when(is_markdown, |builder| {
                    builder.action("Open Markdown Preview", Box::new(OpenMarkdownPreview))
                })
                .when(is_svg, |builder| {
                    builder.action("Open SVG Preview", Box::new(OpenSvgPreview))
                })
                .action_disabled_when(
                    !has_reveal_target,
                    "Open in Terminal",
                    Box::new(OpenInTerminal),
                )
                .action_disabled_when(
                    !has_git_repo,
                    "Copy Permalink to Line",
                    Box::new(CopyPermalinkToLine),
                )
                .action_disabled_when(
                    !has_git_repo,
                    "View File History",
                    Box::new(git::FileHistory),
                );
            match focus {
                Some(focus) => builder.context(focus),
                None => builder,
            }
        })
    };

    finish_context_menu(editor, position, source_anchor, context_menu, window, cx);
}

fn finish_context_menu(
    editor: &mut Editor,
    position: Option<Point<Pixels>>,
    source_anchor: multi_buffer::Anchor,
    context_menu: Entity<ui::ContextMenu>,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    editor.mouse_context_menu = match position {
        Some(position) => MouseContextMenu::pinned_to_editor(
            editor,
            source_anchor,
            position,
            context_menu,
            window,
            cx,
        ),
        None => {
            let character_size = editor.character_dimensions(window, cx);
            let menu_position = MenuPosition::PinnedToEditor {
                source: source_anchor,
                offset: gpui::point(character_size.em_width, character_size.line_height),
            };
            Some(MouseContextMenu::new(
                editor,
                menu_position,
                context_menu,
                window,
                cx,
            ))
        }
    };
    cx.notify();
}

#[derive(Clone, Copy)]
struct MarkdownMenuState {
    is_read_only: bool,
    is_reading: bool,
    has_link: bool,
    on_task_line: bool,
    can_fold: bool,
    can_unfold: bool,
    has_reveal_target: bool,
}

fn build_markdown_context_menu(
    menu: ui::ContextMenu,
    cx: &App,
    state: MarkdownMenuState,
) -> ui::ContextMenu {
    let mut menu = menu.on_blur_subscription(Subscription::new(|| {}));
    if !state.is_read_only {
        menu = menu.action("剪切", Box::new(Cut));
    }
    menu = menu.action("复制", Box::new(Copy));
    if !state.is_read_only {
        menu = menu.action("粘贴", Box::new(Paste));
    }
    menu = menu
        .action("全选", Box::new(SelectAll))
        .action("查找替换", Box::new(Deploy::find()));
    if !state.is_read_only {
        menu = menu
            .separator()
            .submenu("格式", markdown_format_submenu)
            .submenu("段落", markdown_paragraph_submenu)
            .submenu("插入", markdown_insert_submenu);
    }
    menu = markdown_context_items(menu, state);
    if state.has_link {
        menu = menu
            .separator()
            .action("打开链接", Box::new(GoToDefinition::default()))
            .action("在新拆分中打开", Box::new(GoToDefinitionSplit))
            .action("复制光标处 wikilink", Box::new(CopyWikiLinkAtCursor))
            .action(
                "复制光标处 Markdown 链接",
                Box::new(CopyMarkdownLinkAtCursor),
            );
    }
    markdown_note_group(menu.separator(), cx, state)
}

fn markdown_context_items(menu: ui::ContextMenu, state: MarkdownMenuState) -> ui::ContextMenu {
    let show_task = !state.is_read_only && state.on_task_line;
    if !show_task && !state.can_fold && !state.can_unfold {
        return menu;
    }
    let mut menu = menu.separator();
    if show_task {
        menu = menu.action("勾选任务", Box::new(ToggleTaskCheckbox));
    }
    if state.can_fold {
        menu = menu.action("折叠", Box::new(Fold));
    }
    if state.can_unfold {
        menu = menu.action("展开", Box::new(UnfoldLines));
    }
    menu
}

fn markdown_note_group(
    menu: ui::ContextMenu,
    cx: &App,
    state: MarkdownMenuState,
) -> ui::ContextMenu {
    let mut menu = menu;
    if !state.is_read_only {
        menu = note_action(menu, cx, "添加属性", "markdown_notes_panel::EditProperties");
    }
    menu = note_action(menu, cx, "反链关系", "markdown_notes_panel::OpenRelations");
    let toggle_label = if state.is_reading {
        "切换到编辑视图"
    } else {
        "切换到阅读视图"
    };
    menu = note_action(
        menu,
        cx,
        toggle_label,
        "markdown_notes_panel::ToggleReadingView",
    );
    menu = menu
        .action("复制当前笔记 wikilink", Box::new(CopyWikiLink))
        .action("复制当前笔记 Markdown 链接", Box::new(CopyMarkdownLink));
    menu.action_disabled_when(
        !state.has_reveal_target,
        "在 Finder 中显示",
        Box::new(RevealInFileManager),
    )
}

// 笔记工作区动作定义在 zed crate，editor 不依赖其类型，按名构建；未注册时省略该项。
fn note_action(
    menu: ui::ContextMenu,
    cx: &App,
    label: &'static str,
    action_name: &str,
) -> ui::ContextMenu {
    match cx.build_action(action_name, None) {
        Ok(action) => menu.action(label, action),
        Err(error) => {
            log::error!("笔记菜单动作 {action_name} 不可用：{error}");
            menu
        }
    }
}

fn markdown_format_submenu(
    menu: ui::ContextMenu,
    _: &mut Window,
    _: &mut Context<ui::ContextMenu>,
) -> ui::ContextMenu {
    menu.action("加粗", Box::new(ToggleBold))
        .action("斜体", Box::new(ToggleItalic))
        .action("删除线", Box::new(ToggleStrikethrough))
        .action("高亮", Box::new(ToggleHighlight))
        .action("行内代码", Box::new(ToggleInlineCode))
}

fn markdown_paragraph_submenu(
    menu: ui::ContextMenu,
    _: &mut Window,
    _: &mut Context<ui::ContextMenu>,
) -> ui::ContextMenu {
    menu.submenu("标题", markdown_heading_submenu)
        .action("无序列表", Box::new(ToggleBulletList))
        .action("有序列表", Box::new(ToggleOrderedList))
        .action("任务列表", Box::new(ToggleTaskList))
        .action("引用", Box::new(ToggleBlockQuote))
}

fn markdown_heading_submenu(
    menu: ui::ContextMenu,
    _: &mut Window,
    _: &mut Context<ui::ContextMenu>,
) -> ui::ContextMenu {
    menu.action("标题 1", Box::new(SetMarkdownHeading { level: 1 }))
        .action("标题 2", Box::new(SetMarkdownHeading { level: 2 }))
        .action("标题 3", Box::new(SetMarkdownHeading { level: 3 }))
        .action("标题 4", Box::new(SetMarkdownHeading { level: 4 }))
        .action("标题 5", Box::new(SetMarkdownHeading { level: 5 }))
        .action("标题 6", Box::new(SetMarkdownHeading { level: 6 }))
        .action("正文", Box::new(SetMarkdownHeading { level: 0 }))
}

fn markdown_insert_submenu(
    menu: ui::ContextMenu,
    _: &mut Window,
    _: &mut Context<ui::ContextMenu>,
) -> ui::ContextMenu {
    menu.action("表格", Box::new(InsertMarkdownTable))
        .action("代码块", Box::new(InsertCodeBlock))
        .action("公式块", Box::new(InsertMathBlock))
        .submenu("提示块", markdown_callout_submenu)
        .action("分割线", Box::new(InsertHorizontalRule))
        .action("图片", Box::new(InsertImageFromFile))
        .action("双链", Box::new(InsertWikiLink))
}

fn markdown_callout_submenu(
    menu: ui::ContextMenu,
    _: &mut Window,
    _: &mut Context<ui::ContextMenu>,
) -> ui::ContextMenu {
    menu.action(
        "信息",
        Box::new(InsertCallout {
            category: MarkdownCalloutCategory::Info,
        }),
    )
    .action(
        "提示",
        Box::new(InsertCallout {
            category: MarkdownCalloutCategory::Tip,
        }),
    )
    .action(
        "警告",
        Box::new(InsertCallout {
            category: MarkdownCalloutCategory::Warning,
        }),
    )
    .action(
        "危险",
        Box::new(InsertCallout {
            category: MarkdownCalloutCategory::Danger,
        }),
    )
    .action(
        "引用",
        Box::new(InsertCallout {
            category: MarkdownCalloutCategory::Quote,
        }),
    )
}

fn cursor_line(editor: &Editor, cx: &App) -> Option<(String, usize, usize)> {
    let head = editor.selections.newest_anchor().head();
    let (buffer, anchor) = editor.buffer.read(cx).text_anchor_for_position(head, cx)?;
    let snapshot = buffer.read(cx).snapshot();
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
    Some((line, line_start, offset))
}

fn markdown_link_at_cursor(editor: &Editor, cx: &App) -> bool {
    let Some((line, line_start, offset)) = cursor_line(editor, cx) else {
        return false;
    };
    extract_markdown_link_at(&line, line_start, offset).is_some()
}

fn cursor_on_task_line(editor: &Editor, cx: &App) -> bool {
    let Some((line, _, _)) = cursor_line(editor, cx) else {
        return false;
    };
    list_marker_parts(line.trim_start()).is_some_and(|(_, checkbox)| checkbox.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        editor_tests::init_test,
        test::{
            editor_lsp_test_context::EditorLspTestContext, editor_test_context::EditorTestContext,
        },
    };
    use indoc::indoc;

    #[gpui::test]
    async fn test_mouse_context_menu(cx: &mut gpui::TestAppContext) {
        init_test(cx, |_| {});

        let mut cx = EditorLspTestContext::new_rust(
            lsp::ServerCapabilities {
                hover_provider: Some(lsp::HoverProviderCapability::Simple(true)),
                ..Default::default()
            },
            cx,
        )
        .await;

        cx.set_state(indoc! {"
            fn teˇst() {
                do_work();
            }
        "});
        let point = cx.display_point(indoc! {"
            fn test() {
                do_wˇork();
            }
        "});
        cx.editor(|editor, _window, _app| assert!(editor.mouse_context_menu.is_none()));

        cx.update_editor(|editor, window, cx| {
            deploy_context_menu(editor, Some(Default::default()), point, window, cx);

            // Assert that, even after deploying the editor's mouse context
            // menu, the editor's focus handle still contains the focused
            // element. The pane's tab bar relies on this to determine whether
            // to show the tab bar buttons and there was a small flicker when
            // deploying the mouse context menu that would cause this to not be
            // true, making it so that the buttons would disappear for a couple
            // of frames.
            assert!(editor.focus_handle.contains_focused(window, cx));
        });

        cx.assert_editor_state(indoc! {"
            fn test() {
                do_wˇork();
            }
        "});
        cx.editor(|editor, _window, _app| assert!(editor.mouse_context_menu.is_some()));
    }

    #[gpui::test]
    async fn test_mouse_context_menu_at_pixel_snapped_scroll_position(
        cx: &mut gpui::TestAppContext,
    ) {
        init_test(cx, |_| {});

        let mut cx = EditorTestContext::new(cx).await;
        cx.set_state(&format!("ˇ{}", "aaaaa\n".repeat(100)));
        cx.update(|window, _| window.set_scale_factor(1.25));
        cx.update_editor(|editor, _, cx| {
            editor.set_text_style_refinement(gpui::TextStyleRefinement {
                font_size: Some(gpui::px(14.).into()),
                line_height: Some(gpui::relative(1.3)),
                ..Default::default()
            });
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_editor(|editor, window, cx| {
            assert_eq!(window.scale_factor(), 1.25);
            let line_height = editor
                .style(cx)
                .text
                .line_height_in_pixels(window.rem_size());
            assert_eq!(line_height, gpui::px(18.));
            assert!(window.pixel_snap_f64(f64::from(line_height)) / f64::from(line_height) < 1.);
            editor.set_scroll_position(gpui::point(0., 1.), window, cx);
            assert_eq!(editor.snapshot(window, cx).scroll_position().y, 1.);

            deploy_context_menu(
                editor,
                Some(gpui::point(gpui::px(200.), gpui::px(200.))),
                DisplayPoint::new(crate::display_map::DisplayRow(5), 0),
                window,
                cx,
            );
            assert!(editor.mouse_context_menu.is_some());
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("MENU_ITEM-Copy").is_some());
    }

    // 笔记工作区动作真实定义在 zed crate；editor 测试不链接 zed，这里按同名注册桩件，
    // 让按名构建（build_action）在契约测试中可解析，仅用于测试二进制。
    gpui::actions!(
        markdown_notes_panel,
        [EditProperties, OpenRelations, ToggleReadingView]
    );

    fn set_markdown_language(cx: &mut EditorTestContext) {
        let language = std::sync::Arc::new(language::Language::new(
            language::LanguageConfig {
                name: "Markdown".into(),
                ..language::LanguageConfig::default()
            },
            None,
        ));
        cx.update_editor(|editor, _, cx| {
            editor.buffer().update(cx, |buffer, cx| {
                if let Some(buffer) = buffer.as_singleton() {
                    buffer.update(cx, |buffer, cx| buffer.set_language(Some(language), cx));
                }
            });
        });
    }

    fn deploy_at(cx: &mut EditorTestContext, marked_text: &str) {
        cx.set_state(marked_text);
        let point = cx.display_point(marked_text);
        cx.update_editor(|editor, window, cx| {
            deploy_context_menu(editor, Some(Default::default()), point, window, cx);
        });
        cx.run_until_parked();
    }

    fn assert_items(cx: &mut EditorTestContext, present: &[&str], absent: &[&str]) {
        for label in present {
            let selector = format!("MENU_ITEM-{label}").leak();
            assert!(cx.debug_bounds(selector).is_some(), "缺少菜单项 {label}");
        }
        for label in absent {
            let selector = format!("MENU_ITEM-{label}").leak();
            assert!(
                cx.debug_bounds(selector).is_none(),
                "不应出现菜单项 {label}"
            );
        }
    }

    #[gpui::test]
    async fn markdown_context_menu_items_and_dead_items(cx: &mut gpui::TestAppContext) {
        init_test(cx, |_| {});
        let mut cx = EditorTestContext::new(cx).await;
        set_markdown_language(&mut cx);
        deploy_at(&mut cx, "# 标题\n\n正文ˇ内容\n");
        assert_items(
            &mut cx,
            &[
                "剪切",
                "复制",
                "粘贴",
                "全选",
                "查找替换",
                "添加属性",
                "反链关系",
                "切换到阅读视图",
                "复制当前笔记 wikilink",
                "复制当前笔记 Markdown 链接",
                "在 Finder 中显示",
            ],
            &[
                "Go to Definition",
                "Go to Declaration",
                "Go to Type Definition",
                "Go to Implementation",
                "Find All References",
                "Show Incoming Calls",
                "Show Outgoing Calls",
                "Rename Symbol",
                "Format Buffer",
                "Show Code Actions",
                "Copy and Trim",
                "Open Markdown Preview",
                "Open in Terminal",
                "Copy Permalink to Line",
                "View File History",
                "打开链接",
                "加粗",
                "表格",
            ],
        );
    }

    #[gpui::test]
    async fn markdown_context_menu_read_only_hides_editing(cx: &mut gpui::TestAppContext) {
        init_test(cx, |_| {});
        let mut cx = EditorTestContext::new(cx).await;
        set_markdown_language(&mut cx);
        cx.update_editor(|editor, _, _| editor.set_read_only(true));
        deploy_at(&mut cx, "正文ˇ内容\n");
        assert_items(
            &mut cx,
            &[
                "复制",
                "全选",
                "查找替换",
                "反链关系",
                "切换到阅读视图",
                "复制当前笔记 wikilink",
                "在 Finder 中显示",
            ],
            &["剪切", "粘贴", "添加属性", "勾选任务"],
        );
    }

    #[gpui::test]
    async fn markdown_context_menu_link_group_is_conditional(cx: &mut gpui::TestAppContext) {
        init_test(cx, |_| {});
        let mut cx = EditorTestContext::new(cx).await;
        set_markdown_language(&mut cx);
        deploy_at(&mut cx, "see [[Noˇte]] here\n");
        assert_items(
            &mut cx,
            &[
                "打开链接",
                "在新拆分中打开",
                "复制光标处 wikilink",
                "复制光标处 Markdown 链接",
            ],
            &[],
        );
    }

    #[gpui::test]
    async fn non_markdown_context_menu_preserves_upstream(cx: &mut gpui::TestAppContext) {
        init_test(cx, |_| {});
        let mut cx = EditorTestContext::new(cx).await;
        deploy_at(&mut cx, "hello ˇworld\n");
        assert_items(
            &mut cx,
            &[
                "Go to Definition",
                "Go to Declaration",
                "Rename Symbol",
                "Format Buffer",
                "Cut",
                "Copy",
                "Copy and Trim",
                "Paste",
                "Open in Terminal",
            ],
            &["剪切", "添加属性", "反链关系"],
        );
    }
}
