use chrono::{Datelike as _, Days, NaiveDate};
use gpui::{
    AnyElement, Context, EntityId, FontWeight, IntoElement, Pixels, Role,
    StatefulInteractiveElement, div, prelude::*, px,
};
use theme::ActiveTheme as _;
use ui::{
    Button, ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, Label,
    LabelCommon as _, LabelSize, Tooltip, h_flex, right_click_menu, v_flex,
};
use workspace::DraggedDockAccessory;

use super::config::CalendarViewMode;
use super::dates::{day_accessibility_label, days_in_month, weekday_short_label};
use super::lunar::solar_to_lunar;
use super::{DailyNotes, NoteCalendarView, day_has_note};

const COMPACT_HEIGHT_THRESHOLD: Pixels = px(216.);

struct CardScale {
    header_size: Pixels,
    header_lh: Pixels,
    day_size: Pixels,
    day_lh: Pixels,
    lunar_size: Pixels,
    lunar_lh: Pixels,
    inner_gap: Pixels,
    hero_gap: Pixels,
}

impl CardScale {
    fn for_height(height: Pixels, lunar_chars: usize) -> Self {
        let has_five_chars = lunar_chars > 4;
        if height < COMPACT_HEIGHT_THRESHOLD {
            Self {
                header_size: px(12.),
                header_lh: px(14.),
                day_size: px(42.),
                day_lh: px(40.),
                lunar_size: if has_five_chars { px(7.5) } else { px(8.5) },
                lunar_lh: if has_five_chars { px(7.8) } else { px(9.0) },
                inner_gap: px(2.),
                hero_gap: px(5.),
            }
        } else if height < px(300.) {
            Self {
                header_size: px(14.),
                header_lh: px(18.),
                day_size: px(62.),
                day_lh: px(58.),
                lunar_size: if has_five_chars { px(9.5) } else { px(11.0) },
                lunar_lh: if has_five_chars { px(9.5) } else { px(11.5) },
                inner_gap: px(3.),
                hero_gap: px(7.),
            }
        } else {
            Self {
                header_size: px(15.),
                header_lh: px(20.),
                day_size: px(74.),
                day_lh: px(70.),
                lunar_size: if has_five_chars { px(10.5) } else { px(12.5) },
                lunar_lh: if has_five_chars { px(11.0) } else { px(13.5) },
                inner_gap: px(4.),
                hero_gap: px(8.),
            }
        }
    }
}

impl NoteCalendarView {
    pub(super) fn card_view(
        &self,
        today: NaiveDate,
        effective_height: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let is_compact = effective_height < COMPACT_HEIGHT_THRESHOLD;
        let notes = self.daily_notes(cx);
        let today_is_active = notes.active_date == Some(today);
        let card_border = if today_is_active {
            colors.border_selected
        } else {
            colors.border_variant
        };
        let tomorrow = today.checked_add_days(Days::new(1));
        let day_after = today.checked_add_days(Days::new(2));

        let outer = if is_compact {
            v_flex().pt(px(2.)).pb(px(6.))
        } else {
            v_flex().pt(px(4.)).pb_3()
        };

        let strip = if is_compact {
            h_flex().py(px(4.))
        } else {
            h_flex().py(px(8.))
        };

        let entity_id = cx.entity_id();
        outer.flex_1().min_h_0().px_3().child(
            drag_calendar(
                v_flex()
                    .id("note-calendar-card")
                    .debug_selector(|| "note-calendar-card".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .rounded(px(14.))
                    .bg(colors.elevated_surface_background)
                    .border_1()
                    .border_color(card_border)
                    .overflow_hidden()
                    .cursor_grab(),
                entity_id,
            )
            .child(self.card_header(today, is_compact, cx))
            .child(self.today_hero_zone(today, effective_height, is_compact, &notes, cx))
            .child(
                strip
                    .flex_shrink_0()
                    .mx(px(12.))
                    .border_t_1()
                    .border_color(colors.border_variant)
                    .items_center()
                    .gap(px(6.))
                    .when_some(tomorrow, |row, date| {
                        row.child(self.upcoming_item(
                            "note-calendar-tomorrow",
                            "明天",
                            date,
                            today,
                            &notes,
                            cx,
                        ))
                    })
                    .when(tomorrow.is_some() && day_after.is_some(), |row| {
                        row.child(
                            div()
                                .w(px(1.))
                                .h(px(24.))
                                .bg(colors.border_variant)
                                .flex_none(),
                        )
                    })
                    .when_some(day_after, |row, date| {
                        row.child(self.upcoming_item(
                            "note-calendar-day-after-tomorrow",
                            "后天",
                            date,
                            today,
                            &notes,
                            cx,
                        ))
                    }),
            ),
        )
    }

    fn card_header(
        &self,
        today: NaiveDate,
        is_compact: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let total_days = days_in_month(today);
        let remaining = total_days.saturating_sub(today.day());
        let remaining_text = if remaining == 0 {
            "本月最后一天".to_owned()
        } else {
            format!("余 {remaining} 天")
        };
        let drag_tooltip = format!(
            "{}年{}月共 {total_days} 天 · {remaining_text} · 拖动调整日历位置",
            today.year(),
            today.month(),
        );

        let header_base = if is_compact {
            h_flex().h(px(24.)).pt(px(2.))
        } else {
            h_flex().h(px(28.)).pt(px(4.))
        };

        let header = header_base
            .id("calendar-card-header")
            .flex_shrink_0()
            .px(px(12.))
            .gap_1()
            .justify_between()
            .items_center()
            .child(
                h_flex()
                    .id("calendar-month-drag")
                    .debug_selector(|| "calendar-month-drag".into())
                    .h_full()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .cursor_grab()
                    .tooltip(Tooltip::text(drag_tooltip))
                    .child(
                        div()
                            .id("note-calendar-month-days")
                            .debug_selector(|| "note-calendar-month-days".into())
                            .child(
                                Label::new(format!("本月共 {total_days} 天"))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_0p5()
                    .flex_shrink_0()
                    .items_center()
                    .child(
                        Button::new("calendar-view-toggle", "月历")
                            .style(ButtonStyle::Transparent)
                            .color(Color::Muted)
                            .size(ButtonSize::Compact)
                            .label_size(LabelSize::Small)
                            .tooltip(Tooltip::text("切换到月历网格"))
                            .on_click(cx.listener(|cal, _, _, cx| {
                                cal.set_view_mode(CalendarViewMode::Month, cx);
                            })),
                    )
                    .child(self.placement_popover(cx)),
            );

        right_click_menu("calendar-header-context")
            .maybe_menu(move |window, cx| {
                view.update(cx, |cal, cx| cal.placement_menu(window, cx))
                    .ok()
            })
            .trigger(move |_, _, _| header)
    }

    fn today_hero_zone(
        &self,
        today: NaiveDate,
        effective_height: Pixels,
        is_compact: bool,
        notes: &DailyNotes,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let ghost_hover = colors.ghost_element_hover;
        let is_active = notes.active_date == Some(today);
        let has_note = day_has_note(notes, &self.config.daily_note_folder, today, cx);
        let day_color = if is_active {
            colors.text_accent
        } else {
            colors.text
        };
        let lunar_chars = solar_to_lunar(today)
            .map(|lunar| lunar.vertical_chars())
            .unwrap_or_default();
        let scale = CardScale::for_height(effective_height, lunar_chars.len());
        let accessibility_label = day_accessibility_label(today);
        let tooltip_label = format!("今天 · {accessibility_label} · 点击打开或新建日记");
        let weekday_text = weekday_short_label(today.weekday());
        let month_text = format!("{}月", today.month());

        let entity_id = cx.entity_id();
        let zone = drag_calendar(
            v_flex()
                .id(("note-calendar-day", today.num_days_from_ce() as usize))
                .debug_selector(move || format!("note-calendar-day-{today}"))
                .role(Role::Button)
                .aria_label(accessibility_label)
                .tooltip(Tooltip::text(tooltip_label))
                .w_full()
                .py(if is_compact { px(4.) } else { px(8.) })
                .justify_center()
                .items_center()
                .gap(scale.inner_gap)
                .rounded(px(10.))
                .cursor_pointer()
                .hover(move |style| style.bg(ghost_hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_daily_note(today, window, cx);
                })),
            entity_id,
        )
        .child(
            h_flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .when(has_note, |row| row.child(div().size(px(4.5))))
                .child(
                    div()
                        .text_size(scale.header_size)
                        .line_height(scale.header_lh)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text)
                        .child(weekday_text),
                )
                .child(
                    div()
                        .text_size(scale.header_size)
                        .line_height(scale.header_lh)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colors.text_muted)
                        .child(month_text),
                )
                .when(has_note, |row| {
                    row.child(div().size(px(4.5)).rounded_full().bg(colors.text_accent))
                }),
        )
        .child(
            h_flex()
                .items_center()
                .justify_center()
                .gap(scale.hero_gap)
                .child(
                    div()
                        .text_size(scale.day_size)
                        .line_height(scale.day_lh)
                        .font_weight(FontWeight::BOLD)
                        .text_color(day_color)
                        .child(today.day().to_string()),
                )
                .when(!lunar_chars.is_empty(), |row| {
                    row.child(v_flex().items_center().justify_center().children(
                        lunar_chars.into_iter().map(|ch| {
                            div()
                                .text_size(scale.lunar_size)
                                .line_height(scale.lunar_lh)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colors.text_muted)
                                .child(ch.to_string())
                        }),
                    ))
                }),
        );

        let view = cx.weak_entity();
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(8.))
            .justify_center()
            .child(
                right_click_menu(("note-calendar-day-menu", today.num_days_from_ce() as usize))
                    .maybe_menu(move |window, cx| {
                        view.update(cx, |cal, cx| cal.day_context_menu(today, window, cx))
                            .ok()
                    })
                    .trigger(move |_, _, _| zone),
            )
            .into_any_element()
    }

    fn upcoming_item(
        &self,
        selector: &'static str,
        relative_title: &'static str,
        date: NaiveDate,
        today: NaiveDate,
        notes: &DailyNotes,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let ghost_hover = colors.ghost_element_hover;
        let is_active = notes.active_date == Some(date);
        let has_note = day_has_note(notes, &self.config.daily_note_folder, date, cx);
        let is_weekend = date.weekday().num_days_from_monday() >= 5;
        let weekday_color = if is_weekend {
            colors.text_accent.alpha(0.85)
        } else {
            colors.text_placeholder
        };
        let day_color = if is_active {
            colors.text_accent
        } else {
            colors.text
        };
        let day_text = if date.month() != today.month() {
            format!("{}/{}", date.month(), date.day())
        } else {
            format!("{}日", date.day())
        };
        let lunar_text = solar_to_lunar(date)
            .map(|lunar| lunar.short_label())
            .unwrap_or_default();
        let accessibility_label = format!("{relative_title} · {}", day_accessibility_label(date));

        let entity_id = cx.entity_id();
        let item = drag_calendar(
            v_flex()
                .id(selector)
                .debug_selector(move || selector.into())
                .role(Role::Button)
                .aria_label(accessibility_label.clone())
                .tooltip(Tooltip::text(format!(
                    "{accessibility_label} · 点击打开或新建日记"
                )))
                .w_full()
                .items_center()
                .justify_center()
                .rounded_md()
                .py(px(4.))
                .px(px(4.))
                .gap(px(3.))
                .when(is_active, |item| item.bg(colors.ghost_element_selected))
                .cursor_pointer()
                .hover(move |style| style.bg(ghost_hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_daily_note(date, window, cx);
                })),
            entity_id,
        )
        .child(
            h_flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(10.5))
                        .line_height(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colors.text_muted)
                        .child(relative_title),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .line_height(px(13.))
                        .text_color(weekday_color)
                        .child(weekday_short_label(date.weekday())),
                )
                .when(has_note, |row| {
                    row.child(div().size(px(3.5)).rounded_full().bg(colors.text_accent))
                }),
        )
        .child(
            h_flex()
                .items_baseline()
                .justify_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(day_color)
                        .child(day_text),
                )
                .when(!lunar_text.is_empty(), |row| {
                    row.child(
                        div()
                            .text_size(px(11.))
                            .line_height(px(14.))
                            .text_color(colors.text_muted)
                            .child(lunar_text),
                    )
                }),
        );

        let view = cx.weak_entity();
        v_flex()
            .flex_1()
            .min_w_0()
            .child(
                right_click_menu(("note-calendar-day-menu", date.num_days_from_ce() as usize))
                    .maybe_menu(move |window, cx| {
                        view.update(cx, |cal, cx| cal.day_context_menu(date, window, cx))
                            .ok()
                    })
                    .trigger(move |_, _, _| item),
            )
            .into_any_element()
    }
}

fn drag_calendar<E: StatefulInteractiveElement>(element: E, entity_id: EntityId) -> E {
    element.on_drag(
        DraggedDockAccessory {
            entity_id,
            label: "日历".into(),
        },
        |drag, _, _, cx| cx.new(|_| drag.clone()),
    )
}
