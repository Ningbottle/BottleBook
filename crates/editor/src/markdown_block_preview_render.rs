use std::{ops::Range, sync::Arc};

use gpui::{AnimationExt as _, AnimationPhase, SpringAnimation, WeakEntity, div, prelude::*, px};
use markdown::{
    CodeBlockRenderer, CopyButtonVisibility, MarkdownElement, MarkdownFont, MarkdownStyle,
    MermaidRenderStatus, WrapButtonVisibility,
};
use multi_buffer::Anchor;
use theme::ActiveTheme as _;
use ui::{
    ButtonCommon as _, ButtonSize, ButtonStyle, Checkbox, Clickable as _, ContextMenu, CopyButton,
    IconButton, IconName, IconSize, Label, LabelCommon as _, LabelSize, ToggleState, Tooltip,
    h_flex, prelude::*, right_click_menu, v_flex,
};
use util::ResultExt;

use super::{BlockPreviewPlacement, PreviewContent, PreviewKind, SharedLastGoodPreview};
use crate::{
    Editor,
    display_map::{BlockContext, BlockPlacement, BlockProperties, BlockStyle},
    markdown_frontmatter::{
        FrontmatterEntry, FrontmatterParseResult, PropertyValue, parse_frontmatter,
    },
    markdown_frontmatter_input::{
        PROPERTY_MOTION, display_property_name, is_note_title_key, property_name_column,
        property_row,
    },
    markdown_image::{NoteImageCache, NoteImageState, render_note_image},
    markdown_math::{MathCacheState, render_math_image},
};

pub(super) const LIVE_PREVIEW_MAX_HEIGHT: gpui::Pixels = px(280.0);

pub(super) fn preview_block(
    preview_ix: usize,
    range: Range<Anchor>,
    edit_at: Anchor,
    kind: PreviewKind,
    placement: BlockPreviewPlacement,
    content: PreviewContent,
    math_latex: Option<String>,
    last_good: SharedLastGoodPreview,
    owner: WeakEntity<Editor>,
) -> BlockProperties<Anchor> {
    BlockProperties {
        placement: match placement {
            BlockPreviewPlacement::Replace => BlockPlacement::Replace(range.start..=range.end),
            BlockPreviewPlacement::LiveBelow => BlockPlacement::Below(range.end),
        },
        height: Some(1),
        style: BlockStyle::Flex,
        priority: 0,
        render: Arc::new(move |cx| {
            let mut style = MarkdownStyle::themed(MarkdownFont::Editor, cx.window, cx.app);
            style.base_text_style = cx.editor_style.text.clone();
            style.prevent_mouse_interaction = true;
            let owner = owner.clone();
            let can_edit = owner
                .read_with(cx.app, |editor, cx| !editor.read_only(cx))
                .unwrap_or(false);
            let selector = match kind {
                PreviewKind::Mermaid => "markdown-diagram",
                PreviewKind::Frontmatter => "markdown-frontmatter",
                PreviewKind::MathBlock => "markdown-math-block",
                PreviewKind::Rule => "markdown-rule",
                PreviewKind::ImageBlock { .. } => "markdown-image-block",
            };

            let mut is_stale = false;
            let max_preview_height = if placement == BlockPreviewPlacement::LiveBelow {
                px(240.0)
            } else {
                px(420.0)
            };

            let body: gpui::AnyElement = match kind {
                PreviewKind::Rule => div()
                    .w_full()
                    .py_3()
                    .flex()
                    .items_center()
                    .child(div().w_full().h(px(1.0)).bg(cx.app.theme().colors().border))
                    .into_any_element(),
                PreviewKind::MathBlock => {
                    let latex = math_latex.as_deref().unwrap_or("");
                    let is_editing = placement == BlockPreviewPlacement::LiveBelow;
                    let math_state = (!latex.is_empty())
                        .then(|| {
                            owner
                                .update(cx.app, |editor, cx| editor.math_state_for(latex, true, cx))
                                .ok()
                        })
                        .flatten();
                    match math_state {
                        Some(MathCacheState::Ready {
                            image,
                            logical_size,
                        }) => {
                            *last_good.lock() = Some((image.clone(), logical_size));
                            div()
                                .w_full()
                                .py_2()
                                .flex()
                                .justify_center()
                                .child(render_math_image(image, logical_size, None))
                                .into_any_element()
                        }
                        Some(MathCacheState::Failed(err)) => {
                            is_stale = true;
                            if let Some((last_img, last_size)) = last_good.lock().clone() {
                                div()
                                    .w_full()
                                    .py_1()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_1()
                                    .child(render_math_image(last_img, last_size, None))
                                    .into_any_element()
                            } else if is_editing {
                                Label::new("公式尚未完成")
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .into_any_element()
                            } else {
                                let source_text = content.source(cx.app).to_string();
                                div()
                                    .w_full()
                                    .p_2()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(cx.app.theme().colors().border)
                                    .child(
                                        Label::new(format!("公式渲染失败：{err}"))
                                            .size(LabelSize::XSmall)
                                            .color(Color::Warning),
                                    )
                                    .child(div().pt_1().child(source_text))
                                    .into_any_element()
                            }
                        }
                        _ if latex.is_empty() => div()
                            .min_h(cx.line_height)
                            .when(is_editing, |row| {
                                row.child(Label::new("输入 LaTeX 公式").color(Color::Muted))
                            })
                            .into_any_element(),
                        _ => {
                            if let Some((last_img, last_size)) = last_good.lock().clone() {
                                div()
                                    .w_full()
                                    .py_2()
                                    .flex()
                                    .justify_center()
                                    .child(render_math_image(last_img, last_size, None))
                                    .into_any_element()
                            } else if is_editing {
                                div().min_h(cx.line_height).into_any_element()
                            } else {
                                let source_text = content.source(cx.app).to_string();
                                div().w_full().py_1().child(source_text).into_any_element()
                            }
                        }
                    }
                }
                PreviewKind::Frontmatter => {
                    let parsed = parse_frontmatter(content.source(cx.app));
                    let kind_conflicts = owner
                        .read_with(cx.app, |editor, cx| {
                            editor
                                .project
                                .as_ref()
                                .map(|project| {
                                    project
                                        .read(cx)
                                        .markdown_index()
                                        .read(cx)
                                        .property_names_and_kinds()
                                })
                                .unwrap_or_default()
                        })
                        .unwrap_or_default();
                    render_frontmatter_section(
                        parsed,
                        &kind_conflicts,
                        edit_at,
                        owner.clone(),
                        can_edit,
                        cx,
                    )
                }
                PreviewKind::Mermaid => {
                    if let PreviewContent::Mermaid(view) = &content {
                        let mermaid_body: gpui::AnyElement = match view
                            .read(cx.app)
                            .first_mermaid_status()
                        {
                            MermaidRenderStatus::Ready {
                                image,
                                logical_size,
                            } => {
                                *last_good.lock() = Some((image, logical_size));
                                MarkdownElement::new(view.clone(), style)
                                    .code_block_renderer(CodeBlockRenderer::Default {
                                        copy_button_visibility: CopyButtonVisibility::Hidden,
                                        wrap_button_visibility: WrapButtonVisibility::Hidden,
                                        border: true,
                                    })
                                    .into_any_element()
                            }
                            MermaidRenderStatus::Failed(err) => {
                                is_stale = true;
                                if let Some((last_img, last_size)) = last_good.lock().clone() {
                                    div()
                                        .w_full()
                                        .py_1()
                                        .flex()
                                        .justify_center()
                                        .child(render_note_image(
                                            last_img,
                                            last_size,
                                            cx.max_width,
                                            max_preview_height,
                                        ))
                                        .into_any_element()
                                } else {
                                    v_flex()
                                        .w_full()
                                        .p_2()
                                        .gap_1()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(cx.app.theme().colors().border)
                                        .child(
                                            Label::new(format!("Mermaid 渲染失败：{err}"))
                                                .size(LabelSize::XSmall)
                                                .color(Color::Warning),
                                        )
                                        .into_any_element()
                                }
                            }
                            MermaidRenderStatus::Pending => {
                                if let Some((last_img, last_size)) = last_good.lock().clone() {
                                    is_stale = true;
                                    div()
                                        .w_full()
                                        .py_1()
                                        .flex()
                                        .justify_center()
                                        .child(render_note_image(
                                            last_img,
                                            last_size,
                                            cx.max_width,
                                            max_preview_height,
                                        ))
                                        .into_any_element()
                                } else {
                                    MarkdownElement::new(view.clone(), style)
                                        .code_block_renderer(CodeBlockRenderer::Default {
                                            copy_button_visibility: CopyButtonVisibility::Hidden,
                                            wrap_button_visibility: WrapButtonVisibility::Hidden,
                                            border: true,
                                        })
                                        .into_any_element()
                                }
                            }
                        };
                        let copy_source = content.source(cx.app).to_string();
                        div()
                            .group("mermaid-block")
                            .relative()
                            .w_full()
                            .child(mermaid_body)
                            .child(
                                div().absolute().top_1().right_1().child(
                                    CopyButton::new(("mermaid-copy", preview_ix), copy_source)
                                        .icon_size(IconSize::Small)
                                        .visible_on_hover("mermaid-block"),
                                ),
                            )
                            .into_any_element()
                    } else {
                        gpui::Empty.into_any_element()
                    }
                }
                PreviewKind::ImageBlock { .. } => {
                    if let PreviewContent::Image { dest, alt, .. } = &content {
                        let image_state = owner
                            .update(cx.app, |editor, cx| {
                                NoteImageCache::get_or_request_for_editor(editor, dest, cx)
                            })
                            .ok();
                        match image_state {
                            Some(NoteImageState::Ready {
                                image,
                                logical_size,
                                ..
                            }) => v_flex()
                                .w_full()
                                .py_1()
                                .gap_1()
                                .child(div().rounded_sm().overflow_hidden().child(
                                    render_note_image(
                                        image,
                                        logical_size,
                                        cx.max_width,
                                        max_preview_height,
                                    ),
                                ))
                                .when(!alt.is_empty(), |this| {
                                    this.child(
                                        Label::new(alt.clone())
                                            .size(LabelSize::XSmall)
                                            .color(Color::Muted),
                                    )
                                })
                                .into_any_element(),
                            Some(NoteImageState::Failed(err)) => v_flex()
                                .w_full()
                                .p_2()
                                .gap_0p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(cx.app.theme().colors().border_variant)
                                .bg(cx.app.theme().colors().surface_background)
                                .child(
                                    Label::new(format!("图片不可用：{err}"))
                                        .size(LabelSize::XSmall)
                                        .color(Color::Warning),
                                )
                                .child(
                                    Label::new(dest.clone())
                                        .size(LabelSize::XSmall)
                                        .color(Color::Muted),
                                )
                                .into_any_element(),
                            Some(NoteImageState::Pending)
                            | Some(NoteImageState::Deferred)
                            | None => div()
                                .w_full()
                                .p_2()
                                .rounded_sm()
                                .border_1()
                                .border_color(cx.app.theme().colors().border_variant)
                                .child(
                                    Label::new(format!("正在加载图片：{dest}"))
                                        .size(LabelSize::XSmall)
                                        .color(Color::Muted),
                                )
                                .into_any_element(),
                        }
                    } else {
                        gpui::Empty.into_any_element()
                    }
                }
            };

            let content_element: gpui::AnyElement = if placement == BlockPreviewPlacement::LiveBelow
            {
                let colors = cx.app.theme().colors();
                let status_colors = cx.app.theme().status();
                let header_title = match kind {
                    PreviewKind::Mermaid => "Mermaid 实时预览",
                    PreviewKind::MathBlock => "公式实时预览",
                    _ => "图片预览",
                };
                v_flex()
                    .w_full()
                    .mt_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(if is_stale {
                        status_colors.warning
                    } else {
                        colors.border_variant
                    })
                    .bg(colors.surface_background)
                    .px_3()
                    .py_2()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(
                                Label::new(header_title)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            )
                            .when(is_stale, |header| {
                                header.child(
                                    div()
                                        .id("markdown-live-preview-stale")
                                        .debug_selector(|| "markdown-live-preview-stale".into())
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_xs()
                                        .bg(status_colors.warning.opacity(0.18))
                                        .child(
                                            Label::new("预览未更新")
                                                .size(LabelSize::XSmall)
                                                .color(Color::Warning),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(("markdown-live-preview-scroll", preview_ix))
                            .w_full()
                            .max_h(LIVE_PREVIEW_MAX_HEIGHT)
                            .overflow_y_scroll()
                            .child(body),
                    )
                    .into_any_element()
            } else {
                body
            };

            div()
                .id(selector)
                .debug_selector(move || selector.into())
                .w_full()
                .pl(cx.margins.gutter.margin)
                .pr(cx.margins.right + px(12.0))
                .block_mouse_except_scroll()
                .when(
                    can_edit
                        && placement == BlockPreviewPlacement::Replace
                        && kind != PreviewKind::Frontmatter,
                    |preview| {
                        preview.cursor_text().on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            owner
                                .update(cx, |editor, cx| {
                                    editor.edit_markdown_preview(edit_at, window, cx)
                                })
                                .log_err();
                        })
                    },
                )
                .child(content_element)
                .into_any_element()
        }),
    }
}

fn render_frontmatter_section(
    parsed: FrontmatterParseResult,
    vault_kinds: &collections::HashMap<
        String,
        collections::HashSet<project::markdown_index::PropertyKind>,
    >,
    edit_at: Anchor,
    owner: WeakEntity<Editor>,
    can_edit: bool,
    cx: &mut BlockContext<'_, '_>,
) -> gpui::AnyElement {
    let (collapsed, input) = owner
        .read_with(cx.app, |editor, _| {
            (
                editor.is_frontmatter_collapsed(),
                editor
                    .frontmatter_edit
                    .as_ref()
                    .filter(|edit| edit.is_in_preview)
                    .map(|edit| edit.view.clone()),
            )
        })
        .unwrap_or_default();
    let (entries, error) = match parsed {
        FrontmatterParseResult::Parsed { mut entries, .. } => {
            entries.retain(|entry| !is_note_title_key(&entry.key));
            (entries, None)
        }
        FrontmatterParseResult::InvalidYaml { reason, .. } => (Vec::new(), Some(reason)),
        FrontmatterParseResult::None => return gpui::Empty.into_any_element(),
    };
    let has_header = !entries.is_empty() || error.is_some();
    let text = &cx.editor_style.text;
    let section = v_flex()
        .w_full()
        .max_w(px(620.))
        .group("note-properties")
        .font(text.font())
        .text_size(text.font_size)
        .text_color(text.color)
        .line_height(cx.line_height)
        .when(has_header, |section| {
            section.child(frontmatter_header(
                collapsed,
                edit_at,
                &owner,
                can_edit,
                error.is_some(),
                cx,
            ))
        });
    let extra_rows = input
        .as_ref()
        .map_or(0, |input| input.read(cx.app).extra_rows(cx.app));
    let max_height = (cx.line_height + px(8.)) * (entries.len() + extra_rows + 1) as f32;
    let mut body = v_flex().w_full().min_h_0().overflow_hidden();
    if let Some(error) = error {
        body = body
            .child(
                div()
                    .id("markdown-property-format-warning")
                    .tooltip(Tooltip::text(error))
                    .text_color(cx.theme().status().warning)
                    .child("属性格式有误"),
            )
            .children(input);
    } else {
        let edit_key = input
            .as_ref()
            .and_then(|input| input.read(cx.app).edited_key())
            .map(str::to_string);
        let mut input = input;
        body = body.children(entries.into_iter().enumerate().map(|(row, entry)| {
            if edit_key.as_ref() == Some(&entry.key)
                && let Some(input) = input.take()
            {
                return input.into_any_element();
            }
            let has_conflict = vault_kinds
                .get(&entry.key)
                .is_some_and(|kinds| kinds.len() > 1);
            frontmatter_row(row, entry, &owner, can_edit, has_conflict, cx)
        }));
        if let Some(input) = input {
            body = body.child(input);
        } else if edit_key.is_some() {
            body = body.child(property_row(cx.line_height));
        } else if can_edit {
            body = body.child(add_property_row(owner, cx));
        }
    }
    section
        .child(body.with_spring(
            "markdown-properties-expand",
            SpringAnimation::new(PROPERTY_MOTION).to(AnimationPhase::from(!collapsed)),
            move |body, phase| {
                let progress = phase.0.clamp(0., 1.);
                body.max_h(max_height * progress).opacity(progress)
            },
        ))
        .into_any_element()
}

fn add_property_row(owner: WeakEntity<Editor>, cx: &BlockContext<'_, '_>) -> impl IntoElement {
    let colors = cx.theme().colors();
    property_row(cx.line_height)
        .id("fm-edit-props")
        .role(gpui::Role::Button)
        .self_start()
        .rounded_sm()
        .cursor_pointer()
        .text_color(colors.text_muted)
        .hover(|style| {
            style
                .bg(colors.ghost_element_hover)
                .text_color(cx.editor_style.text.color)
        })
        .active(|style| style.bg(cx.theme().colors().ghost_element_active))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            owner
                .update(cx, |editor, cx| editor.add_markdown_property(window, cx))
                .log_err();
        })
        .child("添加属性")
}

fn frontmatter_header(
    collapsed: bool,
    edit_at: Anchor,
    owner: &WeakEntity<Editor>,
    can_edit: bool,
    has_error: bool,
    cx: &BlockContext<'_, '_>,
) -> impl IntoElement {
    let collapse_owner = owner.clone();
    let source_owner = owner.clone();
    property_row(cx.line_height)
        .w_full()
        .justify_between()
        .mb_1()
        .border_b_1()
        .border_color(cx.theme().colors().border_variant)
        .child(
            h_flex()
                .id("fm-collapse-toggle")
                .debug_selector(|| "markdown-property-header".into())
                .role(gpui::Role::Button)
                .cursor_pointer()
                .gap_2()
                .tooltip(Tooltip::text(if collapsed {
                    "展开属性"
                } else {
                    "收起属性"
                }))
                .rounded_sm()
                .hover(|style| style.bg(cx.theme().colors().ghost_element_hover))
                .child(
                    Label::new("属性")
                        .size(LabelSize::Small)
                        .weight(gpui::FontWeight::SEMIBOLD),
                )
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    collapse_owner
                        .update(cx, |editor, cx| {
                            if editor.frontmatter_edit.is_some() {
                                editor.clear_frontmatter_edit(cx);
                                window.focus(&editor.focus_handle, cx);
                            }
                            editor.toggle_frontmatter_collapsed(cx);
                        })
                        .log_err();
                }),
        )
        .when(can_edit, |header| {
            header.child(
                h_flex()
                    .when(!has_error, |action| {
                        action
                            .invisible()
                            .group_hover("note-properties", |style| style.visible())
                    })
                    .child(
                        IconButton::new("fm-edit-source", IconName::Code)
                            .size(ButtonSize::Compact)
                            .style(ButtonStyle::Subtle)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .aria_label("编辑属性源码")
                            .tooltip(Tooltip::text("编辑属性源码"))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                source_owner
                                    .update(cx, |editor, cx| {
                                        editor.clear_frontmatter_edit(cx);
                                        editor.edit_markdown_preview(edit_at, window, cx);
                                    })
                                    .log_err();
                            }),
                    ),
            )
        })
}

fn frontmatter_row(
    row: usize,
    entry: FrontmatterEntry,
    owner: &WeakEntity<Editor>,
    can_edit: bool,
    has_conflict: bool,
    cx: &BlockContext<'_, '_>,
) -> gpui::AnyElement {
    let value_editable = can_edit && !matches!(entry.value, PropertyValue::Opaque);
    let name = display_property_name(&entry.key).to_string();
    let kind = if has_conflict {
        "与库内同名属性的类型不一致"
    } else {
        entry.value.kind_label()
    };
    let name_owner = owner.clone();
    let name_key = entry.key.clone();
    let muted = cx.theme().colors().text_muted;
    let foreground = cx.editor_style.text.color;
    let name_cell = property_name_column()
        .id(("fm-name", row))
        .tooltip(Tooltip::text(format!("{name} · {kind}")))
        .text_color(if has_conflict {
            cx.theme().status().warning
        } else {
            muted
        })
        .when(value_editable, |cell| {
            cell.cursor_pointer()
                .hover(|style| style.text_color(foreground))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    name_owner
                        .update(cx, |editor, cx| {
                            editor.begin_markdown_property(Some(&name_key), window, cx)
                        })
                        .log_err();
                })
        })
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .debug_selector(move || format!("markdown-property-name-{name}"))
                .child(display_property_name(&entry.key).to_string()),
        );

    let remove_key = value_editable.then(|| entry.key.clone());
    let value_owner = owner.clone();
    let key = entry.key;
    let value = match entry.value {
        PropertyValue::Checkbox(checked) => {
            Checkbox::new(("fm-check", row), ToggleState::from(checked))
                .visualization_only(!can_edit)
                .when(can_edit, |checkbox| {
                    checkbox.on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        value_owner
                            .update(cx, |editor, cx| {
                                editor.toggle_frontmatter_checkbox(&key, window, cx)
                            })
                            .log_err();
                    })
                })
                .into_any_element()
        }
        value => {
            let text = match &value {
                PropertyValue::Tags(items) | PropertyValue::List(items) => items.join("、"),
                PropertyValue::Opaque => "复合属性 · 源码中编辑".to_string(),
                value => value.display_text(),
            };
            div()
                .id(("fm-value", row))
                .min_w_0()
                .w_full()
                .rounded_sm()
                .truncate()
                .when(!text.is_empty(), |cell| {
                    cell.tooltip(Tooltip::text(text.clone()))
                })
                .when(text.is_empty(), |cell| cell.text_color(muted))
                .when(value_editable, |cell| {
                    cell.cursor_text()
                        .hover(|style| style.bg(cx.theme().colors().ghost_element_hover))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            value_owner
                                .update(cx, |editor, cx| {
                                    editor.begin_markdown_property(Some(&key), window, cx)
                                })
                                .log_err();
                        })
                })
                .child(if text.is_empty() && value_editable {
                    "输入属性值".into()
                } else {
                    text
                })
                .into_any_element()
        }
    };
    let row_content = property_row(cx.line_height)
        .w_full()
        .rounded_sm()
        .hover(|style| style.bg(cx.theme().colors().ghost_element_hover.opacity(0.5)))
        .child(name_cell)
        .child(
            div()
                .debug_selector(move || format!("markdown-property-value-{row}"))
                .min_w_0()
                .flex_1()
                .px_1()
                .child(value),
        );
    let Some(key) = remove_key else {
        return row_content.into_any_element();
    };
    let owner = owner.clone();
    right_click_menu(("fm-property-menu", row))
        .menu(move |window, cx| {
            let owner = owner.clone();
            let key = key.clone();
            ContextMenu::build(window, cx, move |menu, _, _| {
                menu.entry("删除属性", None, move |window, cx| {
                    owner
                        .update(cx, |editor, cx| {
                            if !editor.remove_frontmatter_property(&key, window, cx)
                                && let Some(project) = editor.project.as_ref()
                            {
                                project.update(cx, |project, cx| {
                                    project.notify_toast(
                                        "note-property-remove",
                                        "无法删除该属性，请重新打开菜单。".into(),
                                        cx,
                                    )
                                });
                            }
                        })
                        .log_err();
                })
            })
        })
        .trigger(move |_, _, _| row_content)
        .into_any_element()
}
