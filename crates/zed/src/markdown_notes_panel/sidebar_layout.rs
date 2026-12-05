use std::{path::Path, sync::Arc};

use anyhow::{Context as _, Result};
use db::kvp::KeyValueStore;
use gpui::{App, Context, EntityId, IntoElement, Pixels, Render, Window, prelude::*};
use serde::{Deserialize, Deserializer, Serialize};
use theme::ActiveTheme as _;
use ui::{
    Button, ButtonCommon as _, ButtonSize, ButtonStyle, Clickable as _, Color, ContextMenu,
    IconPosition, Label, SelectableButton as _, Toggleable as _, Tooltip, h_flex, right_click_menu,
};
use util::ResultExt as _;
use workspace::Workspace;

use super::MarkdownNotesPanel;
use crate::note_calendar::{self, CalendarPlacement};

const LAYOUT_KEY: &str = "layout";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InspectorPage {
    Outline,
    /// Earlier layouts stored separate backlink and outgoing-link pages.
    #[serde(alias = "backlinks", alias = "outgoing_links")]
    Links,
}

impl InspectorPage {
    const ALL: [Self; 2] = [Self::Outline, Self::Links];

    fn label(self) -> &'static str {
        match self {
            Self::Outline => "大纲",
            Self::Links => "链接",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Outline => "note-outline",
            Self::Links => "note-links",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SidebarLayout {
    #[serde(deserialize_with = "deserialize_tab_order")]
    tab_order: [InspectorPage; 2],
    pub default_page: InspectorPage,
    pub calendar_height: Pixels,
    pub calendar_placement: CalendarPlacement,
}

impl Default for SidebarLayout {
    fn default() -> Self {
        Self {
            tab_order: InspectorPage::ALL,
            default_page: InspectorPage::Outline,
            calendar_height: note_calendar::DEFAULT_HEIGHT,
            calendar_placement: CalendarPlacement::RightBottom,
        }
    }
}

fn deserialize_tab_order<'de, D>(deserializer: D) -> Result<[InspectorPage; 2], D::Error>
where
    D: Deserializer<'de>,
{
    let stored = Vec::<InspectorPage>::deserialize(deserializer)?;
    let mut order = Vec::with_capacity(InspectorPage::ALL.len());
    for page in stored.into_iter().chain(InspectorPage::ALL) {
        if !order.contains(&page) {
            order.push(page);
        }
    }
    Ok(order.try_into().unwrap_or(InspectorPage::ALL))
}

impl SidebarLayout {
    pub(crate) fn scope(workspace: &Workspace, cx: &App) -> Option<String> {
        let roots = workspace
            .project()
            .read(cx)
            .visible_worktrees(cx)
            .filter_map(|worktree| {
                let worktree = worktree.read(cx);
                worktree.is_local().then(|| worktree.abs_path())
            })
            .collect();
        Self::scope_for_roots(roots).log_err().flatten()
    }

    fn scope_for_roots(mut roots: Vec<Arc<Path>>) -> Result<Option<String>> {
        if roots.is_empty() {
            return Ok(None);
        }
        roots.sort_unstable();
        roots.dedup();
        let paths: Vec<_> = roots
            .iter()
            .map(|path| path.as_os_str().as_encoded_bytes())
            .collect();
        let identity =
            serde_json::to_string(&paths).context("encode note sidebar vault identity")?;
        Ok(Some(format!("bottlebook:note-sidebar:{identity}")))
    }

    pub(crate) fn read(db: &KeyValueStore, scope: &str) -> Result<Self> {
        let Some(value) = db
            .scoped(scope)
            .read(LAYOUT_KEY)
            .context("read note sidebar layout")?
        else {
            return Ok(Self::default());
        };
        let mut layout =
            serde_json::from_str::<Self>(&value).context("decode note sidebar layout")?;
        layout.calendar_height = note_calendar::clamp_height(layout.calendar_height);
        Ok(layout)
    }

    pub(super) async fn write(self, db: &KeyValueStore, scope: &str) -> Result<()> {
        let value = serde_json::to_string(&self).context("encode note sidebar layout")?;
        db.scoped(scope)
            .write(LAYOUT_KEY.to_owned(), value)
            .await
            .context("save note sidebar layout")
    }

    fn move_tab(&mut self, page: InspectorPage, target: InspectorPage) -> bool {
        let Some((from, to)) = self.tab_index(page).zip(self.tab_index(target)) else {
            return false;
        };
        match from.cmp(&to) {
            std::cmp::Ordering::Less => self.tab_order[from..=to].rotate_left(1),
            std::cmp::Ordering::Greater => self.tab_order[to..=from].rotate_right(1),
            std::cmp::Ordering::Equal => return false,
        }
        true
    }

    fn tab_index(&self, page: InspectorPage) -> Option<usize> {
        self.tab_order
            .iter()
            .position(|candidate| *candidate == page)
    }
}

#[derive(Clone, Copy)]
struct DraggedInspectorPage {
    panel: EntityId,
    page: InspectorPage,
}

impl Render for DraggedInspectorPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .px_2()
            .py_1()
            .bg(cx.theme().colors().elevated_surface_background)
            .child(Label::new(self.page.label()))
    }
}

impl MarkdownNotesPanel {
    pub(super) fn inspector_tabs(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .min_h_10()
            .flex_shrink_0()
            .flex_wrap()
            .gap_1()
            .px_3()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .children(
                self.layout
                    .tab_order
                    .map(|page| self.inspector_tab(page, cx)),
            )
    }

    fn inspector_tab(&self, page: InspectorPage, cx: &Context<Self>) -> impl IntoElement + use<> {
        let panel_id = cx.entity_id();
        let panel = cx.weak_entity();
        let is_default = self.layout.default_page == page;
        let is_selected = self.page == page;
        let underline = if is_selected {
            cx.theme().colors().text_muted
        } else {
            gpui::transparent_black()
        };
        let button = Button::new(page.id(), page.label())
            .size(ButtonSize::Medium)
            .style(ButtonStyle::Transparent)
            .color(Color::Muted)
            .toggle_state(is_selected)
            .selected_style(ButtonStyle::Transparent)
            .selected_label_color(Color::Default)
            .tooltip(Tooltip::text("拖动调整顺序，右键设置默认页签"))
            .on_click(cx.listener(move |panel, _, _, cx| panel.show_page(page, cx)));
        let set_default = move |_: &mut Window, cx: &mut App| {
            panel
                .update(cx, |panel, cx| {
                    if panel.layout.default_page != page {
                        panel.layout.default_page = page;
                        panel.save_layout(cx);
                    }
                    panel.show_page(page, cx);
                })
                .log_err();
        };
        let reorder = cx.listener(move |panel, dragged: &DraggedInspectorPage, _, cx| {
            if dragged.panel == panel_id && panel.layout.move_tab(dragged.page, page) {
                panel.save_layout(cx);
                cx.notify();
            }
        });
        right_click_menu(("note-inspector-tab-menu", page as usize))
            .menu(move |window, cx| {
                let set_default = set_default.clone();
                ContextMenu::build(window, cx, |menu, _, _| {
                    menu.toggleable_entry(
                        "设为默认页签",
                        is_default,
                        IconPosition::Start,
                        None,
                        set_default,
                    )
                })
            })
            .trigger(move |_, _, _| {
                gpui::div()
                    .id(("note-inspector-tab-slot", page as usize))
                    .border_b_1()
                    .border_color(underline)
                    .on_drag(
                        DraggedInspectorPage {
                            panel: panel_id,
                            page,
                        },
                        |drag, _, _, cx| cx.new(|_| *drag),
                    )
                    .drag_over::<DraggedInspectorPage>(move |style, drag, _, cx| {
                        if drag.panel == panel_id && drag.page != page {
                            style.bg(cx.theme().colors().drop_target_background)
                        } else {
                            style
                        }
                    })
                    .on_drop(reorder)
                    .child(button)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    #[test]
    fn layout_scope_uses_the_set_of_local_vault_roots() {
        let notes: Arc<Path> = Path::new("/vault/笔记").into();
        let journal: Arc<Path> = Path::new("/vault/日记").into();
        let scope = |roots| SidebarLayout::scope_for_roots(roots).expect("encode vault roots");
        let identity = scope(vec![notes.clone(), journal.clone()]);
        assert_eq!(identity, scope(vec![journal, notes.clone(), notes.clone()]));
        assert_ne!(identity, scope(vec![notes]));
        assert_eq!(scope(Vec::new()), None);
    }

    #[test]
    fn outline_order_and_default_page_round_trip() {
        let mut layout = SidebarLayout::default();
        assert!(layout.move_tab(InspectorPage::Outline, InspectorPage::Links));
        assert_eq!(
            layout.tab_order,
            [InspectorPage::Links, InspectorPage::Outline]
        );
        assert!(!layout.move_tab(InspectorPage::Outline, InspectorPage::Outline));
        layout.default_page = InspectorPage::Links;
        layout.calendar_placement = CalendarPlacement::LeftTop;
        layout.calendar_height = px(340.);
        let serialized = serde_json::to_string(&layout).expect("serialize sidebar preferences");
        let restored = serde_json::from_str::<SidebarLayout>(&serialized)
            .expect("restore sidebar preferences");
        assert_eq!(restored, layout);
        assert!(layout.move_tab(InspectorPage::Outline, InspectorPage::Links));
        assert_eq!(layout.tab_order, InspectorPage::ALL);
    }

    #[test]
    fn legacy_layout_with_separate_link_pages_still_decodes() {
        let legacy_json = r#"{"tab_order":["backlinks","outline","outgoing_links"],"default_page":"outgoing_links","links_view_mode":"star_chain","calendar_height":260.0,"calendar_placement":"left_bottom"}"#;
        let legacy = serde_json::from_str::<SidebarLayout>(legacy_json).expect("decode legacy");
        assert_eq!(
            legacy.tab_order,
            [InspectorPage::Links, InspectorPage::Outline]
        );
        assert_eq!(legacy.default_page, InspectorPage::Links);
        assert_eq!(legacy.calendar_placement, CalendarPlacement::LeftBottom);
        assert_eq!(legacy.calendar_height, px(260.));

        let oldest_json = r#"{"tab_order":["outline","backlinks","outgoing_links"],"default_page":"outline","calendar_height":260.0}"#;
        let oldest = serde_json::from_str::<SidebarLayout>(oldest_json).expect("decode oldest");
        assert_eq!(oldest.tab_order, InspectorPage::ALL);
        assert_eq!(oldest.calendar_placement, CalendarPlacement::RightBottom);
    }
}
