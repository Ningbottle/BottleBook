use anyhow::{Context as _, Result};
use db::kvp::KeyValueStore;
use gpui::{Pixels, px};
use serde::{Deserialize, Serialize};
use workspace::{DockAccessoryPlacement, StandaloneAccessorySide, dock::DockPosition};

use crate::markdown_notes_panel::sidebar_layout::SidebarLayout;

pub(crate) const DEFAULT_HEIGHT: Pixels = px(248.);
const MIN_HEIGHT: Pixels = px(184.);
const MAX_HEIGHT: Pixels = px(440.);
pub(super) const MAX_PANEL_FRACTION: f32 = 0.6;
const CALENDAR_KVP_KEY: &str = "calendar";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CalendarPlacement {
    #[default]
    RightBottom,
    RightTop,
    LeftBottom,
    LeftTop,
    Top,
    Bottom,
    StandaloneLeft,
    StandaloneLeftBottom,
    StandaloneRight,
    StandaloneRightBottom,
    Hidden,
}

impl CalendarPlacement {
    pub(crate) fn dock_placement(self) -> Option<DockAccessoryPlacement> {
        match self {
            Self::RightBottom => Some(DockAccessoryPlacement::RightBottom),
            Self::RightTop => Some(DockAccessoryPlacement::RightTop),
            Self::LeftBottom => Some(DockAccessoryPlacement::LeftBottom),
            Self::LeftTop => Some(DockAccessoryPlacement::LeftTop),
            Self::Top => Some(DockAccessoryPlacement::Top),
            Self::Bottom => Some(DockAccessoryPlacement::Bottom),
            Self::StandaloneLeft => Some(DockAccessoryPlacement::StandaloneLeft),
            Self::StandaloneLeftBottom => Some(DockAccessoryPlacement::StandaloneLeftBottom),
            Self::StandaloneRight => Some(DockAccessoryPlacement::StandaloneRight),
            Self::StandaloneRightBottom => Some(DockAccessoryPlacement::StandaloneRightBottom),
            Self::Hidden => None,
        }
    }

    pub(crate) fn from_dock_placement(placement: DockAccessoryPlacement) -> Self {
        match placement {
            DockAccessoryPlacement::LeftTop => Self::LeftTop,
            DockAccessoryPlacement::LeftBottom => Self::LeftBottom,
            DockAccessoryPlacement::RightTop => Self::RightTop,
            DockAccessoryPlacement::RightBottom => Self::RightBottom,
            DockAccessoryPlacement::Top => Self::Top,
            DockAccessoryPlacement::Bottom => Self::Bottom,
            DockAccessoryPlacement::StandaloneLeft => Self::StandaloneLeft,
            DockAccessoryPlacement::StandaloneLeftBottom => Self::StandaloneLeftBottom,
            DockAccessoryPlacement::StandaloneRight => Self::StandaloneRight,
            DockAccessoryPlacement::StandaloneRightBottom => Self::StandaloneRightBottom,
        }
    }

    pub(crate) fn agent_fallback_standalone(self) -> Self {
        match self {
            Self::LeftTop => Self::StandaloneLeft,
            Self::LeftBottom => Self::StandaloneLeftBottom,
            Self::RightTop => Self::StandaloneRight,
            Self::RightBottom => Self::StandaloneRightBottom,
            other => other,
        }
    }

    pub(crate) fn dock_position(self) -> Option<DockPosition> {
        match self {
            Self::LeftTop | Self::LeftBottom => Some(DockPosition::Left),
            Self::RightTop | Self::RightBottom => Some(DockPosition::Right),
            Self::Top
            | Self::Bottom
            | Self::StandaloneLeft
            | Self::StandaloneLeftBottom
            | Self::StandaloneRight
            | Self::StandaloneRightBottom
            | Self::Hidden => None,
        }
    }

    pub(crate) fn standalone_side(self) -> Option<StandaloneAccessorySide> {
        match self {
            Self::StandaloneLeft | Self::StandaloneLeftBottom => Some(StandaloneAccessorySide::Left),
            Self::StandaloneRight | Self::StandaloneRightBottom => {
                Some(StandaloneAccessorySide::Right)
            }
            _ => None,
        }
    }

    pub(crate) fn is_horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    pub(crate) fn is_top(self) -> bool {
        matches!(
            self,
            Self::LeftTop | Self::RightTop | Self::Top | Self::StandaloneLeft | Self::StandaloneRight
        )
    }

    pub(super) fn menu_label(self) -> &'static str {
        match self {
            Self::LeftTop => "停靠到左侧栏顶部",
            Self::LeftBottom => "停靠到左侧栏底部",
            Self::RightTop => "停靠到右侧栏顶部",
            Self::RightBottom => "停靠到右侧栏底部",
            Self::Top => "停靠到顶部",
            Self::Bottom => "停靠到底部",
            Self::StandaloneLeft => "独立左侧栏 · 顶部",
            Self::StandaloneLeftBottom => "独立左侧栏 · 底部",
            Self::StandaloneRight => "独立右侧栏 · 顶部",
            Self::StandaloneRightBottom => "独立右侧栏 · 底部",
            Self::Hidden => "隐藏日历",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CalendarViewMode {
    #[default]
    Card,
    Month,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CalendarConfig {
    pub placement: CalendarPlacement,
    pub view_mode: CalendarViewMode,
    pub height: Pixels,
    pub show_week_numbers: bool,
    pub daily_note_folder: String,
    pub(super) last_visible_placement: CalendarPlacement,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self {
            placement: CalendarPlacement::RightBottom,
            view_mode: CalendarViewMode::Card,
            height: DEFAULT_HEIGHT,
            show_week_numbers: false,
            daily_note_folder: String::new(),
            last_visible_placement: CalendarPlacement::RightBottom,
        }
    }
}

impl CalendarConfig {
    pub(crate) fn read(db: &KeyValueStore, scope: &str) -> Result<Self> {
        if let Some(value) = db
            .scoped(scope)
            .read(CALENDAR_KVP_KEY)
            .context("read note calendar config")?
        {
            let mut config =
                serde_json::from_str::<Self>(&value).context("decode note calendar config")?;
            config.height = clamp_height(config.height);
            if config.last_visible_placement == CalendarPlacement::Hidden {
                config.last_visible_placement = CalendarPlacement::default();
            }
            return Ok(config);
        }
        // Migrate legacy calendar_height from SidebarLayout if present.
        let legacy = SidebarLayout::read(db, scope)?;
        Ok(Self {
            placement: legacy.calendar_placement,
            height: clamp_height(legacy.calendar_height),
            ..Self::default()
        })
    }

    pub(crate) async fn write(self, db: &KeyValueStore, scope: &str) -> Result<()> {
        let value = serde_json::to_string(&self).context("encode note calendar config")?;
        db.scoped(scope)
            .write(CALENDAR_KVP_KEY.to_owned(), value)
            .await
            .context("save note calendar config")
    }
}

/// A user mutation recorded while a vault's config read is still in flight, so
/// the read result can be merged instead of clobbering the edit.
#[derive(Clone, Copy, Debug)]
pub(super) enum ConfigEdit {
    Placement(CalendarPlacement),
    ViewMode(CalendarViewMode),
    Height(Pixels),
    ShowWeekNumbers(bool),
}

#[derive(Default)]
pub(super) struct PendingConfigEdits {
    placement: Option<CalendarPlacement>,
    view_mode: Option<CalendarViewMode>,
    height: Option<Pixels>,
    show_week_numbers: Option<bool>,
}

impl PendingConfigEdits {
    pub(super) fn record(&mut self, edit: ConfigEdit) {
        match edit {
            ConfigEdit::Placement(placement) => self.placement = Some(placement),
            ConfigEdit::ViewMode(view_mode) => self.view_mode = Some(view_mode),
            ConfigEdit::Height(height) => self.height = Some(height),
            ConfigEdit::ShowWeekNumbers(show) => self.show_week_numbers = Some(show),
        }
    }

    pub(super) fn apply(self, config: &mut CalendarConfig) {
        if let Some(placement) = self.placement {
            config.placement = placement;
        }
        if let Some(view_mode) = self.view_mode {
            config.view_mode = view_mode;
        }
        if let Some(height) = self.height {
            config.height = height;
        }
        if let Some(show) = self.show_week_numbers {
            config.show_week_numbers = show;
        }
    }
}

pub(crate) fn compute_resized_height(
    placement: CalendarPlacement,
    start_y: Pixels,
    start_height: Pixels,
    pointer_y: Pixels,
    dock_height: Pixels,
) -> Option<Pixels> {
    let max_height = (dock_height * MAX_PANEL_FRACTION).min(MAX_HEIGHT);
    let min_height = MIN_HEIGHT.min(max_height);
    let start_height = start_height.min(max_height);
    let delta = if placement.is_top() {
        pointer_y - start_y
    } else {
        start_y - pointer_y
    };
    let next = (start_height + delta).clamp(min_height, max_height);
    (next != start_height).then_some(next)
}

pub(crate) fn clamp_height(height: Pixels) -> Pixels {
    if f32::from(height).is_finite() {
        height.clamp(MIN_HEIGHT, MAX_HEIGHT)
    } else {
        DEFAULT_HEIGHT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_placement_round_trips_with_new_fields() {
        for (placement, view_mode) in [
            (CalendarPlacement::LeftTop, CalendarViewMode::Card),
            (CalendarPlacement::LeftBottom, CalendarViewMode::Month),
            (CalendarPlacement::RightTop, CalendarViewMode::Card),
            (CalendarPlacement::RightBottom, CalendarViewMode::Month),
            (CalendarPlacement::Top, CalendarViewMode::Card),
            (CalendarPlacement::Bottom, CalendarViewMode::Month),
            (CalendarPlacement::StandaloneLeft, CalendarViewMode::Card),
            (CalendarPlacement::StandaloneLeftBottom, CalendarViewMode::Month),
            (CalendarPlacement::StandaloneRight, CalendarViewMode::Month),
            (CalendarPlacement::StandaloneRightBottom, CalendarViewMode::Card),
            (CalendarPlacement::Hidden, CalendarViewMode::Card),
        ] {
            let cfg = CalendarConfig {
                placement,
                view_mode,
                height: px(280.),
                show_week_numbers: true,
                daily_note_folder: "日记".to_owned(),
                last_visible_placement: CalendarPlacement::LeftTop,
            };
            let json = serde_json::to_string(&cfg).expect("serialize");
            let restored: CalendarConfig = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(restored, cfg);
        }

        // Backwards compatibility with empty or legacy config objects.
        let legacy: CalendarConfig = serde_json::from_str("{}").expect("default decode");
        assert_eq!(legacy, CalendarConfig::default());
        assert_eq!(legacy.view_mode, CalendarViewMode::Card);
        assert!(!legacy.show_week_numbers);
        assert!(legacy.daily_note_folder.is_empty());

        let old_json =
            r#"{"placement":"left_top","height":300.0,"last_visible_placement":"left_top"}"#;
        let old: CalendarConfig = serde_json::from_str(old_json).expect("decode old config");
        assert_eq!(old.placement, CalendarPlacement::LeftTop);
        assert_eq!(old.view_mode, CalendarViewMode::Card);
        assert_eq!(old.height, px(300.));
        assert!(!old.show_week_numbers);
        assert!(old.daily_note_folder.is_empty());
    }

    #[test]
    fn pending_edits_merge_onto_loaded_config() {
        let mut edits = PendingConfigEdits::default();
        edits.record(ConfigEdit::Placement(CalendarPlacement::LeftBottom));
        edits.record(ConfigEdit::ViewMode(CalendarViewMode::Month));
        edits.record(ConfigEdit::Height(px(320.)));
        edits.record(ConfigEdit::ShowWeekNumbers(true));
        edits.record(ConfigEdit::Height(px(360.)));
        let mut config = CalendarConfig {
            placement: CalendarPlacement::RightTop,
            height: px(240.),
            ..CalendarConfig::default()
        };
        edits.apply(&mut config);
        assert_eq!(config.placement, CalendarPlacement::LeftBottom);
        assert_eq!(config.view_mode, CalendarViewMode::Month);
        assert_eq!(config.height, px(360.));
        assert!(config.show_week_numbers);
        assert!(config.daily_note_folder.is_empty());
    }

    #[test]
    fn resize_is_bidirectional_and_clamped() {
        // Top placement grows when dragging downward; Bottom placement grows when dragging upward.
        let top_grown = compute_resized_height(
            CalendarPlacement::LeftTop,
            px(200.),
            px(240.),
            px(260.),
            px(800.),
        );
        assert_eq!(top_grown, Some(px(300.)));

        let bottom_grown = compute_resized_height(
            CalendarPlacement::RightBottom,
            px(500.),
            px(240.),
            px(430.),
            px(800.),
        );
        assert_eq!(bottom_grown, Some(px(310.)));

        // Clamped by dock fraction and minimum height.
        let clamped_max = compute_resized_height(
            CalendarPlacement::RightTop,
            px(100.),
            px(240.),
            px(700.),
            px(600.),
        );
        assert_eq!(clamped_max, Some(px(360.)));
        assert_eq!(clamp_height(px(2000.)), MAX_HEIGHT);
        assert_eq!(clamp_height(Pixels::from(f32::NAN)), DEFAULT_HEIGHT);
        assert_eq!(
            compute_resized_height(
                CalendarPlacement::LeftTop,
                px(100.),
                px(400.),
                px(80.),
                px(600.)
            ),
            Some(px(340.))
        );
        assert_eq!(
            compute_resized_height(
                CalendarPlacement::LeftTop,
                px(100.),
                px(320.),
                px(150.),
                px(280.)
            ),
            None
        );
    }
}
