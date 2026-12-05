use anyhow::{Context as _, Result};
use db::kvp::KeyValueStore;
use gpui::{Pixels, px};
use serde::{Deserialize, Serialize};
use workspace::{DockAccessoryPlacement, StandaloneAccessorySide, dock::DockPosition};

pub(crate) const DEFAULT_HEIGHT: Pixels = px(224.);
const MIN_HEIGHT: Pixels = px(144.);
const MAX_HEIGHT: Pixels = px(560.);
pub(crate) const LYRICS_HEIGHT_THRESHOLD: Pixels = px(256.);
pub(crate) const HORIZONTAL_MIN_WIDTH: Pixels = px(280.);
pub(crate) const HORIZONTAL_MAX_WIDTH: Pixels = px(380.);
pub(super) const MAX_PANEL_FRACTION: f32 = 0.65;
const MUSIC_KVP_KEY: &str = "apple_music";
pub(super) const GLOBAL_SCOPE: &str = "apple_music_global";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MusicPlacement {
    LeftTop,
    #[default]
    LeftBottom,
    RightTop,
    RightBottom,
    Top,
    Bottom,
    StandaloneLeft,
    StandaloneLeftBottom,
    StandaloneRight,
    StandaloneRightBottom,
    Hidden,
}

impl MusicPlacement {
    pub(crate) fn dock_placement(self) -> Option<DockAccessoryPlacement> {
        match self {
            Self::LeftTop => Some(DockAccessoryPlacement::LeftTop),
            Self::LeftBottom => Some(DockAccessoryPlacement::LeftBottom),
            Self::RightTop => Some(DockAccessoryPlacement::RightTop),
            Self::RightBottom => Some(DockAccessoryPlacement::RightBottom),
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
            Self::Hidden => "隐藏 Apple Music",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct MusicConfig {
    pub placement: MusicPlacement,
    pub height: Pixels,
    pub(super) last_visible_placement: MusicPlacement,
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            placement: MusicPlacement::LeftBottom,
            height: DEFAULT_HEIGHT,
            last_visible_placement: MusicPlacement::LeftBottom,
        }
    }
}

impl MusicConfig {
    pub(crate) fn read(db: &KeyValueStore, scope: &str) -> Result<Self> {
        let Some(value) = db
            .scoped(scope)
            .read(MUSIC_KVP_KEY)
            .context("read apple music config")?
        else {
            return Ok(Self::default());
        };
        let mut config =
            serde_json::from_str::<Self>(&value).context("decode apple music config")?;
        config.height = clamp_height(config.height);
        if config.last_visible_placement == MusicPlacement::Hidden {
            config.last_visible_placement = MusicPlacement::default();
        }
        Ok(config)
    }

    pub(crate) async fn write(self, db: &KeyValueStore, scope: &str) -> Result<()> {
        let value = serde_json::to_string(&self).context("encode apple music config")?;
        db.scoped(scope)
            .write(MUSIC_KVP_KEY.to_owned(), value)
            .await
            .context("save apple music config")
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ConfigEdit {
    Placement(MusicPlacement),
    Height(Pixels),
}

#[derive(Default)]
pub(super) struct PendingConfigEdits {
    placement: Option<MusicPlacement>,
    height: Option<Pixels>,
}

impl PendingConfigEdits {
    pub(super) fn record(&mut self, edit: ConfigEdit) {
        match edit {
            ConfigEdit::Placement(placement) => self.placement = Some(placement),
            ConfigEdit::Height(height) => self.height = Some(height),
        }
    }

    pub(super) fn apply(self, config: &mut MusicConfig) {
        if let Some(placement) = self.placement {
            config.placement = placement;
        }
        if let Some(height) = self.height {
            config.height = height;
        }
    }
}

pub(crate) fn compute_resized_height(
    placement: MusicPlacement,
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
    fn music_placement_round_trips_all_variants() {
        for placement in [
            MusicPlacement::LeftTop,
            MusicPlacement::LeftBottom,
            MusicPlacement::RightTop,
            MusicPlacement::RightBottom,
            MusicPlacement::Top,
            MusicPlacement::Bottom,
            MusicPlacement::StandaloneLeft,
            MusicPlacement::StandaloneLeftBottom,
            MusicPlacement::StandaloneRight,
            MusicPlacement::StandaloneRightBottom,
            MusicPlacement::Hidden,
        ] {
            let cfg = MusicConfig {
                placement,
                height: px(164.),
                last_visible_placement: MusicPlacement::Top,
            };
            let json = serde_json::to_string(&cfg).expect("serialize");
            let restored: MusicConfig = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(restored, cfg);
        }
    }

    #[test]
    fn music_resize_handles_top_bottom_and_standalone() {
        assert_eq!(
            compute_resized_height(
                MusicPlacement::StandaloneLeft,
                px(100.),
                px(224.),
                px(140.),
                px(700.),
            ),
            Some(px(264.))
        );
        assert_eq!(
            compute_resized_height(
                MusicPlacement::Bottom,
                px(600.),
                px(224.),
                px(560.),
                px(700.),
            ),
            Some(px(264.))
        );
    }
}
