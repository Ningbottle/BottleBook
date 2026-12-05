use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnimationPhase, App, Context, Div, Entity, Focusable as _,
    Pixels, Render, SharedString, SpringAnimation, SpringConfig, Subscription, WeakEntity, Window,
    div, ease_out_quint, point, prelude::*, px, relative,
};
use multi_buffer::{Anchor, MultiBufferOffset, ToOffset as _};
use theme::ActiveTheme as _;
use ui::{
    Button, ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, IconButton,
    IconName, IconSize, Label, LabelCommon as _, Tooltip, h_flex, v_flex,
};
use util::ResultExt as _;

use crate::{
    Editor, EditorElement, EditorEvent, EditorStyle, ScrollAnchor, SelectAll,
    markdown_frontmatter::{
        FrontmatterParseResult, PropertyValue, infer_property_value, is_valid_property_name,
    },
};

const BUILTIN_NAMES: [(&str, &str); 3] = [
    ("tags", "标签"),
    ("aliases", "别名"),
    ("cssclasses", "样式类"),
];

pub(crate) fn display_property_name(key: &str) -> &str {
    BUILTIN_NAMES
        .iter()
        .find(|(name, _)| key == *name)
        .map_or(key, |(_, label)| *label)
}

pub(crate) fn is_note_title_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("title")
}

fn property_key_from_input(input: &str) -> &str {
    BUILTIN_NAMES
        .iter()
        .find(|(_, label)| *label == input)
        .map_or(input, |(name, _)| *name)
}

pub(crate) fn property_name_column() -> Div {
    h_flex()
        .w(relative(0.37))
        .max_w(px(160.))
        .min_w_0()
        .flex_shrink_0()
        .gap_2()
}

pub(crate) fn property_row(line_height: Pixels) -> Div {
    h_flex()
        .min_h(line_height + px(8.))
        .px_2()
        .items_center()
        .gap_2()
}

pub(crate) const PROPERTY_MOTION: SpringConfig = SpringConfig::new(900., 60., 1.);
const PROPERTY_INPUT_FADE: Duration = Duration::from_millis(140);

pub(crate) struct FrontmatterEdit {
    pub(crate) view: Entity<PropertyInput>,
    pub(crate) is_in_preview: bool,
}

enum PropertyTarget {
    New,
    Existing {
        key: String,
        original: PropertyValue,
    },
}

pub(crate) struct PropertyInput {
    owner: WeakEntity<Editor>,
    target: PropertyTarget,
    name: Option<Entity<Editor>>,
    value: Entity<Editor>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    pub fn add_markdown_property(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_markdown_property(None, window, cx);
    }

    pub(crate) fn begin_markdown_property(
        &mut self,
        key: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) || self.markdown_edit_mode(cx).is_none() {
            return;
        }
        if let Some(edit) = self.frontmatter_edit.as_ref() {
            let focus = edit.view.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
            return;
        }

        let (entries, block_end) = match self.frontmatter_document(cx) {
            FrontmatterParseResult::Parsed {
                entries,
                block_range,
                ..
            } => (entries, Some(block_range.end)),
            FrontmatterParseResult::None => (Vec::new(), None),
            FrontmatterParseResult::InvalidYaml { .. } => {
                if let Some(project) = self.project.as_ref() {
                    project.update(cx, |project, cx| {
                        project.notify_toast(
                            "note-properties-format",
                            "请先修正属性源码。".into(),
                            cx,
                        )
                    });
                }
                let left = self.scroll_position(cx).x;
                self.set_scroll_position(point(left, 0.), window, cx);
                return;
            }
        };

        let target = if let Some(key) = key {
            if is_note_title_key(key) {
                return;
            }
            let Some(entry) = entries.into_iter().find(|entry| entry.key == key) else {
                return;
            };
            if matches!(entry.value, PropertyValue::Opaque) {
                return;
            }
            PropertyTarget::Existing {
                key: entry.key,
                original: entry.value,
            }
        } else {
            PropertyTarget::New
        };

        let owner = cx.weak_entity();
        let view = cx.new(|cx| PropertyInput::new(owner, target, window, cx));
        self.frontmatter_edit = Some(FrontmatterEdit {
            view: view.clone(),
            is_in_preview: self.has_frontmatter_preview(),
        });
        self.frontmatter_collapsed = false;
        if let Some(end) = block_end
            && self.has_frontmatter_preview()
        {
            let snapshot = self.buffer.read(cx).snapshot(cx);
            if self
                .selections
                .disjoint_anchors()
                .iter()
                .any(|selection| selection.start.to_offset(&snapshot).0 < end)
            {
                let closing_row = snapshot.offset_to_point(MultiBufferOffset(end)).row;
                let body_row = (closing_row + 1).min(snapshot.max_point().row);
                let body = snapshot.point_to_offset(language::Point::new(body_row, 0));
                let body = body.max(MultiBufferOffset(end));
                self.change_selections(
                    crate::SelectionEffects::no_scroll(),
                    window,
                    cx,
                    |selections| {
                        selections.select_ranges([body..body]);
                    },
                );
            }
        }
        self.refresh_frontmatter_view(cx);
        if key.is_none() {
            let left = self.scroll_position(cx).x;
            self.set_scroll_anchor(
                ScrollAnchor {
                    anchor: Anchor::Min,
                    offset: point(left, 0.),
                },
                window,
                cx,
            );
        }
        let focus = view.read(cx).input_focus_handle(cx);
        window.focus(&focus, cx);
    }

    pub(crate) fn clear_frontmatter_edit(&mut self, cx: &mut Context<Self>) {
        if self.frontmatter_edit.take().is_some() {
            self.refresh_frontmatter_view(cx);
        }
    }
}

impl PropertyInput {
    fn new(
        owner: WeakEntity<Editor>,
        target: PropertyTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = matches!(target, PropertyTarget::New).then(|| {
            cx.new(|cx| {
                let mut input = Editor::single_line(window, cx);
                input.set_placeholder_text("属性名", window, cx);
                input
            })
        });
        let value = cx.new(|cx| {
            let mut input = Editor::single_line(window, cx);
            input.set_placeholder_text("属性值", window, cx);
            if let PropertyTarget::Existing { original, .. } = &target {
                input.set_text(original.edit_text(), window, cx);
                input.select_all(&SelectAll, window, cx);
            }
            input
        });
        let mut subscriptions = Vec::new();
        if let Some(name) = &name {
            subscriptions.push(cx.subscribe(name, |form, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    form.error = None;
                    cx.notify();
                }
            }));
        }
        subscriptions.push(cx.subscribe(&value, |form, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::BufferEdited) && form.error.take().is_some() {
                cx.notify();
            }
        }));
        Self {
            owner,
            target,
            name,
            value,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn edited_key(&self) -> Option<&str> {
        match &self.target {
            PropertyTarget::New => None,
            PropertyTarget::Existing { key, .. } => Some(key),
        }
    }

    pub(crate) fn extra_rows(&self, cx: &App) -> usize {
        usize::from(self.error.is_some()) + self.suggestions(cx).len()
    }

    fn input_focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.name.as_ref().unwrap_or(&self.value).focus_handle(cx)
    }

    fn tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = &self.name {
            let next = if name.focus_handle(cx).is_focused(window) {
                &self.value
            } else {
                name
            };
            window.focus(&next.focus_handle(cx), cx);
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .name
            .as_ref()
            .is_some_and(|name| name.focus_handle(cx).is_focused(window))
        {
            if self.valid_name(window, cx).is_some() {
                window.focus(&self.value.focus_handle(cx), cx);
            }
        } else {
            self.submit(window, cx);
        }
    }

    fn valid_name(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        if let Some(key) = self.edited_key() {
            return Some(key.to_string());
        }
        let name = self.name.as_ref()?;
        let text = name.read(cx).text(cx);
        let key = property_key_from_input(text.trim());
        self.error = Some(
            if is_note_title_key(key) {
                "笔记标题请在正文中用「# 标题」设置。"
            } else if key.is_empty() {
                "请输入属性名。"
            } else if !is_valid_property_name(key) {
                "属性名格式有误。"
            } else {
                return Some(key.to_string());
            }
            .into(),
        );
        window.focus(&name.focus_handle(cx), cx);
        cx.notify();
        None
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.valid_name(window, cx) else {
            return;
        };
        let value = infer_property_value(&key, &self.value.read(cx).text(cx));
        if matches!(value, PropertyValue::Opaque) {
            self.error = Some("请检查列表格式，复合属性可在源码中编辑。".into());
            cx.notify();
            return;
        }
        self.apply(&key, value, window, cx);
    }

    fn apply(
        &mut self,
        key: &str,
        value: PropertyValue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self
            .owner
            .update(cx, |editor, cx| {
                if editor.read_only(cx) {
                    return Err("当前笔记为只读。");
                }
                let current = match editor.frontmatter_document(cx) {
                    FrontmatterParseResult::Parsed { entries, .. } => entries
                        .into_iter()
                        .find(|entry| entry.key == key)
                        .map(|entry| entry.value),
                    FrontmatterParseResult::None => None,
                    FrontmatterParseResult::InvalidYaml { .. } => return Err("请先修正属性源码。"),
                };
                match &self.target {
                    PropertyTarget::New if current.is_some() => return Err("已有同名属性。"),
                    PropertyTarget::Existing { original, .. }
                        if current.as_ref() != Some(original) =>
                    {
                        return Err("该属性已有变动，请取消后重新编辑。");
                    }
                    _ => {}
                }
                if current.as_ref() != Some(&value)
                    && !editor.set_frontmatter_property(key, value, window, cx)
                {
                    return Err("无法写入此属性，请检查属性源码。");
                }
                editor.clear_frontmatter_edit(cx);
                window.focus(&editor.focus_handle, cx);
                Ok(())
            })
            .log_err();
        if let Some(Err(message)) = result {
            self.error = Some(message.into());
            cx.notify();
        }
    }

    fn cancel(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.owner
            .update(cx, |editor, cx| {
                editor.clear_frontmatter_edit(cx);
                window.focus(&editor.focus_handle, cx);
            })
            .log_err();
    }

    fn suggestions(&self, cx: &App) -> Vec<String> {
        let Some(name) = &self.name else {
            return Vec::new();
        };
        let query = name.read(cx).text(cx).trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let kinds = self
            .owner
            .read_with(cx, |editor, cx| {
                let project = editor.project.as_ref()?;
                Some(
                    project
                        .read(cx)
                        .markdown_index()
                        .read(cx)
                        .property_names_and_kinds(),
                )
            })
            .ok()
            .flatten();
        let mut matches: Vec<_> = BUILTIN_NAMES
            .iter()
            .map(|(key, _)| *key)
            .chain(
                kinds
                    .iter()
                    .flat_map(|kinds| kinds.keys().map(String::as_str)),
            )
            .filter(|key| {
                !is_note_title_key(key)
                    && display_property_name(key) != query
                    && (key.to_lowercase().starts_with(&query)
                        || display_property_name(key).starts_with(&query))
            })
            .collect();
        matches.sort_unstable_by(|a, b| {
            display_property_name(a)
                .cmp(display_property_name(b))
                .then(a.cmp(b))
        });
        matches.dedup();
        matches.into_iter().take(4).map(str::to_string).collect()
    }
}

fn property_field(
    input: Entity<Editor>,
    style: &EditorStyle,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let colors = cx.theme().colors();
    let background = colors.ghost_element_hover;
    let accent = colors.border_focused;
    let focused = input.focus_handle(cx).is_focused(window);
    let id = input.entity_id();
    div()
        .id(("markdown-property-field", id))
        .w_full()
        .min_w_0()
        .px_1()
        .rounded_sm()
        .border_1()
        .child(EditorElement::new(
            &input,
            EditorStyle {
                text: style.text.clone(),
                local_player: style.local_player,
                status: style.status.clone(),
                syntax: style.syntax.clone(),
                background: cx.theme().system().transparent,
                ..EditorStyle::default()
            },
        ))
        .with_spring(
            ("markdown-property-focus", id),
            SpringAnimation::new(PROPERTY_MOTION).to(AnimationPhase::from(focused)),
            move |field, phase| {
                field
                    .bg(background.opacity(phase.0.clamp(0., 1.)))
                    .border_color(accent.opacity(phase.0.clamp(0., 1.)))
            },
        )
}

impl Render for PropertyInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = self
            .owner
            .read_with(cx, |editor, cx| {
                editor
                    .style
                    .clone()
                    .unwrap_or_else(|| editor.create_style(cx))
            })
            .unwrap_or_default();
        let suggestions = self.suggestions(cx);
        let existing_key = self.edited_key().map(str::to_string);
        let confirm_label = if existing_key.is_some() {
            "保存属性"
        } else {
            "添加属性"
        };
        let line_height = style.text.line_height_in_pixels(window.rem_size());
        v_flex()
            .id("markdown-property-input")
            .debug_selector(|| "markdown-property-input".into())
            .key_context("NoteProperties")
            .on_action(cx.listener(|form, _: &menu::Confirm, window, cx| form.confirm(window, cx)))
            .on_action(cx.listener(|form, _: &menu::SelectNext, window, cx| form.tab(window, cx)))
            .on_action(cx.listener(|form, _: &menu::Cancel, window, cx| form.cancel(window, cx)))
            .w_full()
            .font(style.text.font())
            .text_color(style.text.color)
            .text_size(style.text.font_size)
            .line_height(style.text.line_height)
            .child(
                property_row(line_height)
                    .child(
                        property_name_column()
                            .text_color(cx.theme().colors().text_muted)
                            .when_some(self.name.clone(), |column, input| {
                                column.child(property_field(input, &style, window, cx))
                            })
                            .when_some(existing_key.as_ref(), |column, key| {
                                column.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(display_property_name(key).to_string()),
                                )
                            }),
                    )
                    .child(div().min_w_0().flex_1().child(property_field(
                        self.value.clone(),
                        &style,
                        window,
                        cx,
                    )))
                    .child(
                        IconButton::new("markdown-property-save", IconName::Check)
                            .size(ButtonSize::Compact)
                            .style(ButtonStyle::Subtle)
                            .icon_size(IconSize::Small)
                            .aria_label(confirm_label)
                            .tooltip(Tooltip::text(format!("{confirm_label}（回车）")))
                            .on_click(cx.listener(|form, _, window, cx| form.submit(window, cx))),
                    )
                    .child(
                        IconButton::new("markdown-property-cancel", IconName::Close)
                            .size(ButtonSize::Compact)
                            .icon_size(IconSize::Small)
                            .style(ButtonStyle::Subtle)
                            .aria_label("取消")
                            .tooltip(Tooltip::text("取消（Esc）"))
                            .on_click(cx.listener(|form, _, window, cx| form.cancel(window, cx))),
                    ),
            )
            .when_some(self.error.clone(), |row, error| {
                row.child(
                    div()
                        .debug_selector(|| "markdown-property-error".into())
                        .child(Label::new(error).color(Color::Error)),
                )
            })
            .when(!suggestions.is_empty(), |row| {
                row.child(h_flex().gap_1().flex_wrap().children(
                    suggestions.into_iter().enumerate().map(|(index, name)| {
                        Button::new(
                            ("markdown-property-suggestion", index),
                            display_property_name(&name).to_string(),
                        )
                        .size(ButtonSize::Compact)
                        .style(ButtonStyle::Subtle)
                        .on_click(cx.listener(
                            move |form, _, window, cx| {
                                if let Some(input) = &form.name {
                                    input.update(cx, |input, cx| {
                                        input.set_text(display_property_name(&name), window, cx)
                                    });
                                    window.focus(&form.value.focus_handle(cx), cx);
                                }
                            },
                        ))
                    }),
                ))
            })
            .with_animation(
                ("markdown-property-input-fade", cx.entity_id()),
                Animation::new(PROPERTY_INPUT_FADE).with_easing(ease_out_quint()),
                |form, progress| form.opacity(0.7 + 0.3 * progress),
            )
    }
}
