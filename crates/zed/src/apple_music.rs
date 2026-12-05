#[cfg_attr(test, allow(dead_code))]
mod bridge;
mod card_view;
mod config;
mod lyrics;
mod lyrics_view;
mod playlist;
mod state;
#[cfg(test)]
mod view_tests;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use db::kvp::KeyValueStore;
use futures::{FutureExt as _, StreamExt as _, future::Shared};
use gpui::{
    Anchor, Animation, AnimationExt as _, AnyView, App, AsyncWindowContext, Context, Entity,
    EntityId, Image, ImageFormat, IntoElement, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    Render, RenderImage, Role, Subscription, Task, WeakEntity, Window, actions, div,
    ease_out_quint, prelude::*, px, relative,
};
use project::worktree_store::WorktreeStoreEvent;
use theme::ActiveTheme as _;
use ui::{
    ButtonCommon as _, ButtonSize, ContextMenu, IconButton, IconName, IconPosition, IconSize,
    PopoverMenu, Tooltip, h_flex, v_flex,
};
use util::ResultExt as _;
use workspace::{
    DockAccessoryHandle, DockAccessoryPlacement, ResizingDockAccessory, Workspace,
};

use crate::markdown_notes_panel::sidebar_layout::SidebarLayout;
#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(unused_imports))]
use bridge::MacOsAppleMusicBackend;
#[cfg(any(test, not(target_os = "macos")))]
use bridge::NoopAppleMusicBackend;
use bridge::{AppleMusicBackend, MusicBridgeError};
use card_view::EXPANDED_LYRICS_HEIGHT;
use config::{
    ConfigEdit, DEFAULT_HEIGHT, GLOBAL_SCOPE, HORIZONTAL_MAX_WIDTH, HORIZONTAL_MIN_WIDTH,
    LYRICS_HEIGHT_THRESHOLD, MAX_PANEL_FRACTION, MusicConfig, PendingConfigEdits, clamp_height,
    compute_resized_height,
};
use lyrics::{
    LyricsData, LyricsState, active_line_index_at, delay_until_next_line, fetch_lrclib_lyrics,
    parse_lyrics_text,
};
use playlist::{PlayTarget, PlaylistState, PlaylistTab};
use state::{
    MusicSnapshot, PlaybackStatus, RawNotificationPayload, parse_notification_payload,
};

pub(crate) use config::MusicPlacement;
pub(crate) use state::MusicCommand;

actions!(
    apple_music,
    [
        /// 显示或隐藏 Apple Music 小组件。
        ToggleAppleMusic,
        /// 展开或收起 Apple Music 播放列表。
        ToggleAppleMusicPlaylist,
        /// 将 Apple Music 停靠到左侧栏顶部。
        PlaceAppleMusicLeftTop,
        /// 将 Apple Music 停靠到左侧栏底部。
        PlaceAppleMusicLeftBottom,
        /// 将 Apple Music 停靠到右侧栏顶部。
        PlaceAppleMusicRightTop,
        /// 将 Apple Music 停靠到右侧栏底部。
        PlaceAppleMusicRightBottom,
        /// 将 Apple Music 停靠到顶部。
        PlaceAppleMusicTop,
        /// 将 Apple Music 停靠到底部。
        PlaceAppleMusicBottom,
        /// 将 Apple Music 放入新开的独立左侧栏顶部。
        PlaceAppleMusicStandaloneLeft,
        /// 将 Apple Music 放入新开的独立左侧栏底部。
        PlaceAppleMusicStandaloneLeftBottom,
        /// 将 Apple Music 放入新开的独立右侧栏顶部。
        PlaceAppleMusicStandaloneRight,
        /// 将 Apple Music 放入新开的独立右侧栏底部。
        PlaceAppleMusicStandaloneRightBottom,
        /// 隐藏 Apple Music 小组件。
        HideAppleMusic,
        /// 播放或暂停 Apple Music。
        AppleMusicPlayPause,
        /// 切换 Apple Music 下一首。
        AppleMusicNextTrack,
        /// 切换 Apple Music 上一首。
        AppleMusicPreviousTrack,
    ]
);

const HANDLE_HEIGHT: Pixels = px(10.);
const LAUNCH_FOLLOWUP_DELAY: Duration = Duration::from_millis(850);

struct MusicResize {
    start_y: Pixels,
    height: Option<Pixels>,
}

pub(crate) struct AppleMusicView {
    workspace: WeakEntity<Workspace>,
    scope: String,
    config: MusicConfig,
    snapshot: MusicSnapshot,
    artwork: Option<Arc<RenderImage>>,
    loaded_artwork_key: Option<String>,
    artwork_generation: u64,
    command_generation: u64,
    lyrics_state: LyricsState,
    loaded_lyrics_key: Option<String>,
    lyrics_generation: u64,
    active_lyric_index: Option<usize>,
    position_anchor_secs: f64,
    position_anchor_at: Option<Instant>,
    is_playlist_open: bool,
    playlist_tab: PlaylistTab,
    playlist_state: PlaylistState,
    playlist_generation: u64,
    resize: Option<MusicResize>,
    pending_io: Option<Shared<Task<()>>>,
    pending_read_edits: Option<PendingConfigEdits>,
    backend: Arc<dyn AppleMusicBackend>,
    observer_guard: Option<Box<dyn Send + 'static>>,
    _notification_task: Option<Task<()>>,
    _query_task: Option<Task<()>>,
    _artwork_task: Option<Task<()>>,
    _lyrics_task: Option<Task<()>>,
    _lyrics_timer_task: Option<Task<()>>,
    _position_task: Option<Task<()>>,
    _playlist_task: Option<Task<()>>,
    command_chain: Option<Shared<Task<()>>>,
    _subscriptions: Vec<Subscription>,
}

impl AppleMusicView {
    pub(crate) fn load(
        workspace: WeakEntity<Workspace>,
        cx: AsyncWindowContext,
    ) -> Task<Result<Entity<Self>>> {
        let backend = default_backend(cx.background_executor().clone());
        Self::load_with_backend(workspace, backend, cx)
    }

    pub(super) fn load_with_backend(
        workspace: WeakEntity<Workspace>,
        backend: Arc<dyn AppleMusicBackend>,
        cx: AsyncWindowContext,
    ) -> Task<Result<Entity<Self>>> {
        cx.spawn(async move |cx| {
            let scope = workspace
                .read_with(cx, SidebarLayout::scope)?
                .unwrap_or_else(|| GLOBAL_SCOPE.to_owned());
            let db = cx.update(|_, cx| KeyValueStore::global(cx))?;
            let read_scope = scope.clone();
            let config = cx
                .background_spawn(async move { MusicConfig::read(&db, &read_scope) })
                .await
                .log_err()
                .unwrap_or_default();
            let workspace_for_new = workspace.clone();
            workspace.update_in(cx, |workspace, _, cx| {
                let ws_entity = cx.entity();
                let worktrees = workspace.project().read(cx).worktree_store();
                cx.new(|cx| {
                    Self::new(
                        workspace_for_new,
                        &ws_entity,
                        worktrees,
                        scope,
                        config,
                        backend,
                        cx,
                    )
                })
            })
        })
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        ws_entity: &Entity<Workspace>,
        worktrees: Entity<project::worktree_store::WorktreeStore>,
        scope: String,
        config: MusicConfig,
        backend: Arc<dyn AppleMusicBackend>,
        cx: &mut Context<Self>,
    ) -> Self {
        let worktree_sub = cx.subscribe(&worktrees, |this, _, event: &WorktreeStoreEvent, cx| {
            if matches!(
                event,
                WorktreeStoreEvent::WorktreeAdded(_)
                    | WorktreeStoreEvent::WorktreeRemoved(_, _)
                    | WorktreeStoreEvent::WorktreeOrderChanged
            ) && let Some(workspace) = this.workspace.upgrade()
            {
                this.reload_for_vault(&workspace, cx);
            }
        });
        let ws_sub = cx.subscribe(ws_entity, |this, ws, event: &workspace::Event, cx| {
            if matches!(
                event,
                workspace::Event::ActiveItemChanged | workspace::Event::ItemRemoved { .. }
            ) {
                this.reload_for_vault(&ws, cx);
            }
        });
        let ws_obs = cx.observe(ws_entity, |this, _, cx| {
            if !this.needs_lyrics(cx) {
                if this.loaded_lyrics_key.is_some()
                    || !matches!(this.lyrics_state, LyricsState::Idle)
                {
                    this.clear_lyrics();
                    cx.notify();
                }
            } else if this.loaded_lyrics_key.is_none() {
                this.sync_lyrics_and_timeline(cx);
                cx.notify();
            }
        });
        let release_sub = cx.on_release(|this, cx| {
            this.stop_observing_and_release(cx);
        });

        let mut this = Self {
            workspace,
            scope,
            config,
            snapshot: MusicSnapshot::default(),
            artwork: None,
            loaded_artwork_key: None,
            artwork_generation: 0,
            command_generation: 0,
            lyrics_state: LyricsState::Idle,
            loaded_lyrics_key: None,
            lyrics_generation: 0,
            active_lyric_index: None,
            position_anchor_secs: 0.0,
            position_anchor_at: None,
            is_playlist_open: false,
            playlist_tab: PlaylistTab::Queue,
            playlist_state: PlaylistState::Idle,
            playlist_generation: 0,
            resize: None,
            pending_io: None,
            pending_read_edits: None,
            backend,
            observer_guard: None,
            _notification_task: None,
            _query_task: None,
            _artwork_task: None,
            _lyrics_task: None,
            _lyrics_timer_task: None,
            _position_task: None,
            _playlist_task: None,
            command_chain: None,
            _subscriptions: vec![worktree_sub, ws_sub, ws_obs, release_sub],
        };
        if this.config.placement != MusicPlacement::Hidden {
            this.start_observing(cx);
            this.refresh_state(cx);
        }
        this
    }

    fn start_observing(&mut self, cx: &mut Context<Self>) {
        if self.observer_guard.is_some() {
            return;
        }
        let Some((guard, mut rx)) = self.backend.subscribe() else {
            return;
        };
        self.observer_guard = Some(guard);
        self._notification_task = Some(cx.spawn(async move |this, cx| {
            while let Some(payload) = rx.next().await {
                let Ok(()) = this.update(cx, |this, cx| {
                    this.apply_notification(payload, cx);
                }) else {
                    break;
                };
            }
        }));
    }

    fn stop_observing_and_release(&mut self, cx: &mut App) {
        self._notification_task = None;
        self._query_task = None;
        self._artwork_task = None;
        self._lyrics_task = None;
        self._lyrics_timer_task = None;
        self._position_task = None;
        self._playlist_task = None;
        self.command_chain = None;
        self.observer_guard = None;
        self.artwork_generation += 1;
        self.command_generation += 1;
        self.lyrics_generation += 1;
        self.playlist_generation += 1;
        self.lyrics_state = LyricsState::Idle;
        self.loaded_lyrics_key = None;
        self.active_lyric_index = None;
        self.position_anchor_secs = 0.0;
        self.position_anchor_at = None;
        self.is_playlist_open = false;
        self.playlist_state = PlaylistState::Idle;
        self.clear_artwork(cx);
    }

    fn clear_artwork(&mut self, cx: &mut App) {
        self.loaded_artwork_key = None;
        if let Some(old) = self.artwork.take() {
            cx.drop_image(old, None);
        }
    }

    fn clear_lyrics(&mut self) {
        self._lyrics_task = None;
        self._lyrics_timer_task = None;
        self._position_task = None;
        self.lyrics_generation += 1;
        self.loaded_lyrics_key = None;
        self.lyrics_state = LyricsState::Idle;
        self.active_lyric_index = None;
    }

    fn effective_target_height(&self) -> Pixels {
        self.resize
            .as_ref()
            .and_then(|resize| resize.height)
            .unwrap_or(self.config.height)
    }

    fn needs_lyrics(&self, cx: &App) -> bool {
        let is_visible = self
            .workspace
            .read_with(cx, |workspace, cx| self.is_visible_in_workspace(workspace, cx))
            .unwrap_or(self.config.placement != MusicPlacement::Hidden);
        is_visible
            && !self.is_playlist_open
            && self.effective_target_height() >= LYRICS_HEIGHT_THRESHOLD
            && self.snapshot.status.is_active()
    }

    pub(super) fn current_elapsed_secs(&self, cx: &App) -> f64 {
        let extra = self
            .position_anchor_at
            .map_or(0.0, |started| {
                cx.background_executor()
                    .now()
                    .saturating_duration_since(started)
                    .as_secs_f64()
            });
        let raw = (self.position_anchor_secs + extra).max(0.0);
        if let Some(dur) = self
            .snapshot
            .track
            .as_ref()
            .and_then(|t| t.duration_secs)
            .filter(|d| d.is_finite() && *d > 0.0)
        {
            raw.min(dur)
        } else {
            raw
        }
    }

    fn refresh_state(&mut self, cx: &mut Context<Self>) {
        if self.artwork.is_none() {
            self.loaded_artwork_key = None;
        }
        let backend = self.backend.clone();
        self._query_task = Some(cx.spawn(async move |this, cx| {
            let (result, pos) = cx
                .background_spawn(async move {
                    let state = backend.query_state();
                    let pos = if state.as_ref().is_ok_and(|s| s.status.is_active()) {
                        backend.query_player_position().ok().flatten()
                    } else {
                        None
                    };
                    (state, pos)
                })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(snapshot) => this.apply_snapshot_with_position(snapshot, pos, cx),
                Err(MusicBridgeError::PermissionDenied) => {
                    this.apply_permission_denied(cx);
                }
                Err(_) => {}
            })
            .log_err();
        }));
    }

    fn apply_notification(&mut self, payload: RawNotificationPayload, cx: &mut Context<Self>) {
        let snapshot = parse_notification_payload(&payload);
        self.apply_snapshot_with_position(snapshot, None, cx);
    }

    fn apply_permission_denied(&mut self, cx: &mut Context<Self>) {
        self.snapshot = MusicSnapshot {
            status: PlaybackStatus::PermissionDenied,
            track: None,
        };
        self.artwork_generation += 1;
        self._artwork_task = None;
        self.clear_lyrics();
        self.clear_artwork(cx);
        cx.notify();
    }

    fn apply_snapshot_with_position(
        &mut self,
        snapshot: MusicSnapshot,
        known_position_secs: Option<f64>,
        cx: &mut Context<Self>,
    ) {
        let prev_status = self.snapshot.status;
        let prev_lyrics_key = self
            .snapshot
            .track
            .as_ref()
            .and_then(|track| track.lyrics_key());
        let next_lyrics_key = snapshot
            .track
            .as_ref()
            .and_then(|track| track.lyrics_key());
        let now = cx.background_executor().now();

        if let Some(pos) = known_position_secs {
            self.position_anchor_secs = pos.max(0.0);
            self.position_anchor_at = (snapshot.status == PlaybackStatus::Playing).then_some(now);
        } else if prev_lyrics_key != next_lyrics_key {
            self.position_anchor_secs = 0.0;
            self.position_anchor_at = (snapshot.status == PlaybackStatus::Playing).then_some(now);
        } else if prev_status != snapshot.status {
            match snapshot.status {
                PlaybackStatus::Playing => {
                    self.position_anchor_at = Some(now);
                }
                PlaybackStatus::Paused => {
                    self.position_anchor_secs = self.current_elapsed_secs(cx);
                    self.position_anchor_at = None;
                }
                _ => {
                    self.position_anchor_secs = 0.0;
                    self.position_anchor_at = None;
                }
            }
        }

        self.snapshot = snapshot;
        let next_art_key = self
            .snapshot
            .track
            .as_ref()
            .and_then(|track| track.artwork_key());

        match next_art_key {
            None => {
                self.artwork_generation += 1;
                self._artwork_task = None;
                self.clear_artwork(cx);
            }
            Some(key) if self.loaded_artwork_key.as_deref() == Some(key.as_str()) => {}
            Some(key) => {
                self.clear_artwork(cx);
                self.loaded_artwork_key = Some(key.clone());
                self.request_artwork(key, cx);
            }
        }

        if known_position_secs.is_none()
            && prev_lyrics_key == next_lyrics_key
            && self.loaded_lyrics_key.is_some()
            && self.needs_lyrics(cx)
        {
            self.request_position_sync(cx);
        }
        self.sync_lyrics_and_timeline(cx);
        if self.is_playlist_open && prev_lyrics_key != next_lyrics_key && self.snapshot.status.is_active() {
            self.refresh_playlists(cx);
        }
        cx.notify();
    }

    fn request_position_sync(&mut self, cx: &mut Context<Self>) {
        let expected_key = self
            .snapshot
            .track
            .as_ref()
            .and_then(|t| t.lyrics_key());
        let backend = self.backend.clone();
        self._position_task = Some(cx.spawn(async move |this, cx| {
            let pos = cx
                .background_spawn(async move { backend.query_player_position().ok().flatten() })
                .await;
            let Some(pos) = pos else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.snapshot.track.as_ref().and_then(|t| t.lyrics_key()) != expected_key {
                    return;
                }
                this.position_anchor_secs = pos.max(0.0);
                this.position_anchor_at = (this.snapshot.status == PlaybackStatus::Playing)
                    .then(|| cx.background_executor().now());
                this.refresh_active_lyric_line(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn sync_lyrics_and_timeline(&mut self, cx: &mut Context<Self>) {
        if !self.needs_lyrics(cx) {
            if self.loaded_lyrics_key.is_some() || !matches!(self.lyrics_state, LyricsState::Idle) {
                self.clear_lyrics();
            }
            return;
        }

        let Some(track) = self.snapshot.track.clone() else {
            self.clear_lyrics();
            return;
        };
        let Some(key) = track.lyrics_key() else {
            self.clear_lyrics();
            return;
        };

        if self.loaded_lyrics_key.as_deref() == Some(key.as_str()) {
            self.refresh_active_lyric_line(cx);
            return;
        }

        self.lyrics_generation += 1;
        let generation = self.lyrics_generation;
        self.loaded_lyrics_key = Some(key.clone());
        self.lyrics_state = LyricsState::Loading;
        self.active_lyric_index = None;
        self._lyrics_timer_task = None;
        self.request_position_sync(cx);

        let backend = self.backend.clone();
        let http = cx.http_client();
        let name = track.name.clone();
        let artist = track.artist.clone();
        let duration_secs = track.duration_secs;

        self._lyrics_task = Some(cx.spawn(async move |this, cx| {
            let local_raw = cx
                .background_spawn(async move { backend.fetch_local_lyrics().ok().flatten() })
                .await;

            let local_parsed = local_raw
                .as_deref()
                .map(parse_lyrics_text)
                .filter(LyricsData::has_visible_content);
            let resolved = if let Some(data @ LyricsData::Synced(_)) = local_parsed {
                data
            } else if let Some(remote) =
                fetch_lrclib_lyrics(http, &name, &artist, duration_secs).await
            {
                if remote.is_synced() || local_parsed.is_none() {
                    remote
                } else {
                    local_parsed.unwrap_or(remote)
                }
            } else {
                local_parsed.unwrap_or(LyricsData::Empty)
            };

            this.update(cx, |this, cx| {
                if this.lyrics_generation != generation
                    || this.loaded_lyrics_key.as_deref() != Some(key.as_str())
                    || !this.needs_lyrics(cx)
                {
                    return;
                }
                this.lyrics_state = match resolved {
                    LyricsData::Empty => LyricsState::Unavailable,
                    data => LyricsState::Ready(data),
                };
                this.refresh_active_lyric_line(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn refresh_active_lyric_line(&mut self, cx: &mut Context<Self>) {
        self._lyrics_timer_task = None;
        let LyricsState::Ready(LyricsData::Synced(lines)) = &self.lyrics_state else {
            self.active_lyric_index = None;
            return;
        };
        let elapsed_ms = (self.current_elapsed_secs(cx) * 1000.0).round() as u32;
        self.active_lyric_index = active_line_index_at(lines, elapsed_ms);
        if self.snapshot.status != PlaybackStatus::Playing || !self.needs_lyrics(cx) {
            return;
        }
        let Some(delay) = delay_until_next_line(lines, elapsed_ms) else {
            return;
        };
        let generation = self.lyrics_generation;
        self._lyrics_timer_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                if this.lyrics_generation == generation {
                    this.refresh_active_lyric_line(cx);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    pub(super) fn seek_to_ms(&mut self, time_ms: u32, cx: &mut Context<Self>) {
        self._position_task = None;
        let secs = f64::from(time_ms) / 1000.0;
        self.position_anchor_secs = secs;
        self.position_anchor_at = (self.snapshot.status == PlaybackStatus::Playing)
            .then(|| cx.background_executor().now());
        self.refresh_active_lyric_line(cx);
        cx.notify();
        let backend = self.backend.clone();
        cx.background_spawn(async move {
            let _ = backend.seek_to(secs);
        })
        .detach();
    }

    pub(super) fn toggle_lyrics_expanded(&mut self, cx: &mut Context<Self>) {
        if self.is_playlist_open {
            self.is_playlist_open = false;
            self._playlist_task = None;
            self.playlist_generation += 1;
            self.playlist_state = PlaylistState::Idle;
            if self.effective_target_height() < LYRICS_HEIGHT_THRESHOLD {
                let target = clamp_height(EXPANDED_LYRICS_HEIGHT);
                self.config.height = target;
                self.save_config(ConfigEdit::Height(target), cx);
            }
            self.sync_lyrics_and_timeline(cx);
            cx.notify();
            return;
        }
        let next_height = if self.effective_target_height() >= LYRICS_HEIGHT_THRESHOLD {
            DEFAULT_HEIGHT
        } else {
            EXPANDED_LYRICS_HEIGHT
        };
        self.set_height_animated(next_height, cx);
    }

    pub(crate) fn toggle_playlist(&mut self, cx: &mut Context<Self>) {
        self.is_playlist_open = !self.is_playlist_open;
        if self.is_playlist_open {
            if self.config.height < DEFAULT_HEIGHT {
                self.config.height = DEFAULT_HEIGHT;
                self.save_config(ConfigEdit::Height(DEFAULT_HEIGHT), cx);
            }
            self.clear_lyrics();
            self.refresh_playlists(cx);
        } else {
            self._playlist_task = None;
            self.playlist_generation += 1;
            self.playlist_state = PlaylistState::Idle;
            self.sync_lyrics_and_timeline(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_playlist_interactive(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let currently_shown = self
            .workspace
            .read_with(cx, |workspace, cx| self.is_visible_in_workspace(workspace, cx))
            .unwrap_or(false);
        if !currently_shown {
            let desired = if self.config.placement != MusicPlacement::Hidden {
                self.config.placement
            } else {
                self.config.last_visible_placement
            };
            self.set_placement_interactive(desired, window, cx);
            self.is_playlist_open = false;
        }
        self.toggle_playlist(cx);
    }

    pub(super) fn set_playlist_tab(&mut self, tab: PlaylistTab, cx: &mut Context<Self>) {
        if self.playlist_tab != tab {
            self.playlist_tab = tab;
            cx.notify();
        }
    }

    pub(super) fn refresh_playlists(&mut self, cx: &mut Context<Self>) {
        if !self.is_playlist_open {
            return;
        }
        self.playlist_generation += 1;
        let generation = self.playlist_generation;
        self.playlist_state = PlaylistState::Loading;
        let backend = self.backend.clone();
        self._playlist_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { backend.fetch_playlists() })
                .await;
            this.update(cx, |this, cx| {
                if this.playlist_generation != generation || !this.is_playlist_open {
                    return;
                }
                match result {
                    Ok(data) => {
                        this.playlist_state = PlaylistState::Ready(data);
                        cx.notify();
                    }
                    Err(MusicBridgeError::PermissionDenied) => {
                        this.apply_permission_denied(cx);
                    }
                    Err(_) => {
                        this.playlist_state = PlaylistState::Ready(Default::default());
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub(super) fn dispatch_play_target(&mut self, target: PlayTarget, cx: &mut Context<Self>) {
        self.command_generation += 1;
        let generation = self.command_generation;
        let previous = self.command_chain.take();
        let backend = self.backend.clone();
        let task = cx
            .spawn(async move |this, cx| {
                if let Some(previous) = previous {
                    previous.await;
                }
                let result = cx
                    .background_spawn(async move { backend.play_target(target) })
                    .await;
                let Ok(()) = this.update(cx, |this, cx| {
                    if this.command_generation != generation {
                        return;
                    }
                    if let Err(MusicBridgeError::PermissionDenied) = result {
                        this.apply_permission_denied(cx);
                    } else if result.is_ok() {
                        this.refresh_state(cx);
                    }
                }) else {
                    return;
                };
            })
            .shared();
        cx.spawn({
            let task = task.clone();
            async move |_, _| {
                task.await;
            }
        })
        .detach();
        self.command_chain = Some(task);
    }

    fn request_artwork(&mut self, expected_key: String, cx: &mut Context<Self>) {
        self.artwork_generation += 1;
        let generation = self.artwork_generation;
        let backend = self.backend.clone();
        let svg_renderer = cx.svg_renderer();
        self._artwork_task = Some(cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_spawn(async move {
                    let bytes = backend.fetch_artwork_png()?;
                    let Some(bytes) = bytes else {
                        return Ok(None);
                    };
                    let image = Image::from_bytes(ImageFormat::Png, bytes)
                        .to_image_data(svg_renderer)
                        .ok();
                    Ok::<_, MusicBridgeError>(image)
                })
                .await;

            this.update(cx, |this, cx| {
                if this.artwork_generation != generation
                    || this.loaded_artwork_key.as_deref() != Some(expected_key.as_str())
                {
                    if let Ok(Some(stale)) = decoded {
                        cx.drop_image(stale, None);
                    }
                    return;
                }
                match decoded {
                    Ok(Some(image)) => {
                        if let Some(old) = this.artwork.replace(image) {
                            cx.drop_image(old, None);
                        }
                        cx.notify();
                    }
                    Ok(None) => {}
                    Err(MusicBridgeError::PermissionDenied) => {
                        this.apply_permission_denied(cx);
                    }
                    Err(_) => {}
                }
            })
            .log_err();
        }));
    }

    pub(crate) fn dispatch_command(&mut self, command: MusicCommand, cx: &mut Context<Self>) {
        let was_not_running = matches!(
            self.snapshot.status,
            PlaybackStatus::NotRunning | PlaybackStatus::PermissionDenied
        );
        let launch_if_stopped = command == MusicCommand::PlayPause && was_not_running;
        if launch_if_stopped {
            self.snapshot.status = PlaybackStatus::Launching;
            cx.notify();
        }
        self.command_generation += 1;
        let generation = self.command_generation;
        let previous = self.command_chain.take();
        let backend = self.backend.clone();
        let task = cx
            .spawn(async move |this, cx| {
                if let Some(previous) = previous {
                    previous.await;
                }
                let result = cx
                    .background_spawn(async move { backend.send_command(command, launch_if_stopped) })
                    .await;
                let Ok(()) = this.update(cx, |this, cx| {
                    if this.command_generation != generation {
                        return;
                    }
                    match result {
                        Ok(()) => {}
                        Err(MusicBridgeError::PermissionDenied) => {
                            this.apply_permission_denied(cx);
                        }
                        Err(_) => {
                            if launch_if_stopped {
                                this.snapshot.status = PlaybackStatus::NotRunning;
                                cx.notify();
                            }
                        }
                    }
                }) else {
                    return;
                };
                if result.is_ok() && launch_if_stopped {
                    cx.background_executor().timer(LAUNCH_FOLLOWUP_DELAY).await;
                    this.update(cx, |this, cx| {
                        if this.command_generation == generation {
                            this.refresh_state(cx);
                            if this.is_playlist_open {
                                this.refresh_playlists(cx);
                            }
                        }
                    })
                    .log_err();
                }
            })
            .shared();
        cx.spawn({
            let task = task.clone();
            async move |_, _| {
                task.await;
            }
        })
        .detach();
        self.command_chain = Some(task);
    }

    fn reload_for_vault(&mut self, workspace: &Entity<Workspace>, cx: &mut Context<Self>) {
        let scope = SidebarLayout::scope(workspace.read(cx), cx)
            .unwrap_or_else(|| GLOBAL_SCOPE.to_owned());
        if self.scope == scope {
            return;
        }
        self.scope = scope.clone();
        self.resize = None;
        self.pending_read_edits = Some(PendingConfigEdits::default());
        let db = KeyValueStore::global(cx);
        let previous = self.pending_io.take();
        let workspace = workspace.downgrade();
        let read = cx
            .spawn(async move |this, cx| {
                if let Some(previous) = previous {
                    previous.await;
                }
                let read_scope = scope.clone();
                let config = cx
                    .background_spawn(async move { MusicConfig::read(&db, &read_scope) })
                    .await
                    .log_err()
                    .unwrap_or_default();
                let applied = this
                    .update(cx, |this, cx| {
                        if this.scope != scope {
                            return false;
                        }
                        let mut config = config;
                        if let Some(edits) = this.pending_read_edits.take() {
                            edits.apply(&mut config);
                        }
                        let was_hidden = this.config.placement == MusicPlacement::Hidden;
                        this.config = config;
                        if this.config.placement == MusicPlacement::Hidden {
                            this.stop_observing_and_release(cx);
                        } else if was_hidden {
                            this.start_observing(cx);
                            this.refresh_state(cx);
                        } else {
                            this.sync_lyrics_and_timeline(cx);
                        }
                        cx.notify();
                        true
                    })
                    .log_err()
                    .unwrap_or(false);
                if applied {
                    workspace
                        .update(cx, |workspace, cx| {
                            workspace.notify_accessories_changed(cx);
                        })
                        .log_err();
                }
            })
            .shared();
        cx.spawn({
            let read = read.clone();
            async move |_, _| {
                read.await;
            }
        })
        .detach();
        self.pending_io = Some(read);
    }

    fn save_config(&mut self, edit: ConfigEdit, cx: &mut Context<Self>) {
        if let Some(edits) = &mut self.pending_read_edits {
            edits.record(edit);
        }
        let scope = self.scope.clone();
        let db = KeyValueStore::global(cx);
        let previous = self.pending_io.take();
        let this = cx.weak_entity();
        let write = cx
            .spawn(async move |_, cx| {
                if let Some(previous) = previous {
                    previous.await;
                }
                let config = this
                    .read_with(cx, |this, _| {
                        (this.scope == scope).then_some(this.config.clone())
                    })
                    .log_err()
                    .flatten();
                let Some(config) = config else {
                    return;
                };
                cx.background_spawn(async move {
                    config.write(&db, &scope).await.log_err();
                })
                .await;
            })
            .shared();
        cx.spawn({
            let write = write.clone();
            async move |_, _| {
                write.await;
            }
        })
        .detach();
        self.pending_io = Some(write);
    }

    pub(crate) fn is_visible_in_workspace(&self, workspace: &Workspace, cx: &App) -> bool {
        self.config
            .placement
            .dock_placement()
            .is_some_and(|slot| workspace.is_accessory_visible(slot, cx))
    }

    pub(crate) fn resolve_interactive_placement(
        &self,
        target: MusicPlacement,
        cx: &App,
    ) -> MusicPlacement {
        let Some(pos) = target.dock_position() else {
            return target;
        };
        let is_agent_exclusive = self
            .workspace
            .read_with(cx, |workspace, cx| {
                workspace.should_route_accessory_to_standalone(pos, cx)
            })
            .unwrap_or(false);
        if is_agent_exclusive {
            target.agent_fallback_standalone()
        } else {
            target
        }
    }

    pub(crate) fn set_placement_interactive(
        &mut self,
        target: MusicPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolved = self.resolve_interactive_placement(target, cx);
        self.set_placement(resolved, window, cx);
    }

    pub(crate) fn set_placement(
        &mut self,
        placement: MusicPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_hidden = self.config.placement == MusicPlacement::Hidden;
        if self.config.placement != placement {
            self.resize = None;
            if placement == MusicPlacement::Hidden {
                self.config.last_visible_placement = self.config.placement;
                self.stop_observing_and_release(cx);
            } else if was_hidden {
                self.start_observing(cx);
                self.refresh_state(cx);
            }
            self.config.placement = placement;
            self.save_config(ConfigEdit::Placement(placement), cx);
        }
        let dock_pos = placement.dock_position();
        let standalone_side = placement.standalone_side();
        let ws = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            ws.update(cx, |workspace, cx| {
                if let Some(pos) = dock_pos {
                    workspace.open_dock(pos, window, cx);
                }
                if let Some(side) = standalone_side {
                    workspace.open_standalone_sidebar(side, cx);
                }
                workspace.notify_accessories_changed(cx);
            })
            .log_err();
        });
        cx.notify();
    }

    pub(crate) fn toggle_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let currently_shown = self
            .workspace
            .read_with(cx, |workspace, cx| self.is_visible_in_workspace(workspace, cx))
            .unwrap_or(false);
        if currently_shown {
            self.set_placement(MusicPlacement::Hidden, window, cx);
            return;
        }
        let desired = if self.config.placement != MusicPlacement::Hidden {
            self.config.placement
        } else {
            self.config.last_visible_placement
        };
        self.set_placement_interactive(desired, window, cx);
    }

    pub(super) fn set_height_animated(&mut self, height: Pixels, cx: &mut Context<Self>) {
        let clamped = clamp_height(height);
        if self.config.height != clamped {
            self.config.height = clamped;
            self.save_config(ConfigEdit::Height(clamped), cx);
            self.sync_lyrics_and_timeline(cx);
            cx.notify();
        }
    }

    fn update_resize(&mut self, pointer_y: Pixels, dock_height: Pixels, cx: &mut Context<Self>) {
        let Some(resize) = &mut self.resize else {
            return;
        };
        let next = compute_resized_height(
            self.config.placement,
            resize.start_y,
            self.config.height,
            pointer_y,
            dock_height,
        );
        if resize.height != next {
            resize.height = next;
            self.sync_lyrics_and_timeline(cx);
            cx.notify();
        }
    }

    fn finish_resize(&mut self, should_save: bool, cx: &mut Context<Self>) {
        if let Some(height) = self.resize.take().and_then(|resize| resize.height) {
            if should_save {
                self.config.height = height;
                self.save_config(ConfigEdit::Height(height), cx);
            }
            self.sync_lyrics_and_timeline(cx);
            cx.notify();
        }
    }

    pub(crate) fn placement_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ContextMenu> {
        let current = self.config.placement;
        let playlist_open = self.is_playlist_open;
        let view = cx.weak_entity();
        ContextMenu::build(window, cx, move |menu, _, _| {
            let refresh_view = view.clone();
            let playlist_view = view.clone();
            let menu = menu
                .entry("刷新播放状态", None, move |_, cx| {
                    refresh_view
                        .update(cx, |music, cx| music.refresh_state(cx))
                        .log_err();
                })
                .toggleable_entry(
                    "显示播放列表",
                    playlist_open,
                    IconPosition::Start,
                    None,
                    move |_, cx| {
                        playlist_view
                            .update(cx, |music, cx| music.toggle_playlist(cx))
                            .log_err();
                    },
                )
                .separator();
            let add_target = |menu: ContextMenu, target: MusicPlacement| {
                let view = view.clone();
                menu.toggleable_entry(
                    target.menu_label(),
                    current == target,
                    IconPosition::Start,
                    None,
                    move |window, cx| {
                        view.update(cx, |music, cx| music.set_placement_interactive(target, window, cx))
                            .log_err();
                    },
                )
            };
            let menu = add_target(menu, MusicPlacement::LeftTop);
            let menu = add_target(menu, MusicPlacement::LeftBottom);
            let menu = add_target(menu, MusicPlacement::RightTop);
            let menu = add_target(menu, MusicPlacement::RightBottom);
            let menu = add_target(menu, MusicPlacement::Top);
            let menu = add_target(menu, MusicPlacement::Bottom);
            let menu = menu.separator();
            let menu = add_target(menu, MusicPlacement::StandaloneLeft);
            let menu = add_target(menu, MusicPlacement::StandaloneLeftBottom);
            let menu = add_target(menu, MusicPlacement::StandaloneRight);
            let menu = add_target(menu, MusicPlacement::StandaloneRightBottom);
            let menu = menu.separator();
            add_target(menu, MusicPlacement::Hidden)
        })
    }

    pub(super) fn placement_popover(&self, cx: &Context<Self>) -> PopoverMenu<ContextMenu> {
        let view = cx.weak_entity();
        PopoverMenu::new("apple-music-placement-popover")
            .anchor(Anchor::TopRight)
            .trigger_with_tooltip(
                IconButton::new("apple-music-placement-btn", IconName::Ellipsis)
                    .size(ButtonSize::Compact)
                    .icon_size(IconSize::XSmall)
                    .aria_label("调整 Apple Music 位置"),
                Tooltip::text("调整或隐藏 Apple Music，也可拖动卡片到四周"),
            )
            .menu(move |window, cx| {
                view.update(cx, |music, cx| music.placement_menu(window, cx))
                    .ok()
            })
    }
}

pub(crate) struct MusicDockAccessory {
    entity: Entity<AppleMusicView>,
}

impl MusicDockAccessory {
    pub(crate) fn new(entity: Entity<AppleMusicView>) -> Self {
        Self { entity }
    }
}

impl DockAccessoryHandle for MusicDockAccessory {
    fn entity_id(&self) -> EntityId {
        self.entity.entity_id()
    }

    fn view(&self) -> AnyView {
        self.entity.clone().into()
    }

    fn placement(&self, cx: &App) -> Option<DockAccessoryPlacement> {
        self.entity.read(cx).config.placement.dock_placement()
    }

    fn set_placement(&self, placement: DockAccessoryPlacement, window: &mut Window, cx: &mut App) {
        let target = MusicPlacement::from_dock_placement(placement);
        self.entity.update(cx, |music, cx| {
            music.set_placement(target, window, cx);
        });
    }

    fn on_resize_move(&self, pointer_y: Pixels, dock_height: Pixels, cx: &mut App) {
        self.entity.update(cx, |music, cx| {
            music.update_resize(pointer_y, dock_height, cx);
        });
    }
}

impl Render for AppleMusicView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_lyrics(cx) && self.loaded_lyrics_key.is_none() {
            self.sync_lyrics_and_timeline(cx);
        } else if !self.needs_lyrics(cx) && self.loaded_lyrics_key.is_some() {
            self.clear_lyrics();
        }

        let is_top = self.config.placement.is_top();
        let is_horizontal = self.config.placement.is_horizontal();
        let is_resizing = cx.is_dragging::<ResizingDockAccessory>();
        let effective_height = self
            .resize
            .as_ref()
            .filter(|_| is_resizing)
            .and_then(|resize| resize.height)
            .unwrap_or(self.config.height);

        let content = self
            .card_view(effective_height, is_horizontal, cx)
            .into_any_element();
        let handle = resize_handle(is_top, cx);

        let root = v_flex()
            .id("apple-music-widget")
            .role(Role::Group)
            .aria_label("Apple Music")
            .min_w_0()
            .map(|this| {
                if is_horizontal {
                    this.flex_1()
                        .min_w(HORIZONTAL_MIN_WIDTH)
                        .max_w(HORIZONTAL_MAX_WIDTH)
                } else {
                    this.flex_none().w_full()
                }
            })
            .h(effective_height)
            .max_h(relative(MAX_PANEL_FRACTION))
            .min_h_0()
            .overflow_hidden()
            .bg(cx.theme().colors().panel_background);
        let root = if is_top {
            root.child(content).child(handle)
        } else {
            root.child(handle).child(content)
        };
        root.with_animation(
            ("apple-music-slot", self.config.placement as usize),
            Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
            |el, delta| el.opacity(0.55 + 0.45 * delta),
        )
    }
}

fn resize_handle(is_top: bool, cx: &Context<AppleMusicView>) -> impl IntoElement + use<> {
    let colors = cx.theme().colors();
    let handle = colors.border;
    let hover = colors.element_hover;
    let entity_id = cx.entity_id();
    let finish = |music: &mut AppleMusicView,
                  _: &MouseUpEvent,
                  _: &mut Window,
                  cx: &mut Context<AppleMusicView>| {
        music.finish_resize(cx.is_dragging::<ResizingDockAccessory>(), cx);
    };
    let row = if is_top {
        h_flex().border_b_1()
    } else {
        h_flex().border_t_1()
    };
    row.id("apple-music-resize")
        .debug_selector(|| "apple-music-resize".into())
        .flex_none()
        .w_full()
        .h(HANDLE_HEIGHT)
        .border_color(colors.border_variant)
        .justify_center()
        .cursor_row_resize()
        .hover(move |style| style.bg(hover))
        .child(div().w(px(28.)).h(px(3.)).rounded_full().bg(handle))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|music, event: &MouseDownEvent, _, _| {
                music.resize = Some(MusicResize {
                    start_y: event.position.y,
                    height: None,
                });
            }),
        )
        .on_drag(ResizingDockAccessory { entity_id }, |drag, _, _, cx| {
            cx.new(|_| *drag)
        })
        .on_mouse_up(MouseButton::Left, cx.listener(finish))
        .on_mouse_up_out(MouseButton::Left, cx.listener(finish))
}

fn default_backend(executor: gpui::BackgroundExecutor) -> Arc<dyn AppleMusicBackend> {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        Arc::new(MacOsAppleMusicBackend::new(executor))
    }
    #[cfg(not(all(target_os = "macos", not(test))))]
    {
        let _ = executor;
        Arc::new(NoopAppleMusicBackend)
    }
}
