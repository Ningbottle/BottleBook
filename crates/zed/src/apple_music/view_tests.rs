use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::channel::mpsc;
use gpui::{TestAppContext, VisualTestContext, px, size};
use parking_lot::Mutex;
use workspace::{DockAccessoryPlacement, StandaloneAccessorySide, Workspace};

use super::*;
use crate::apple_music::playlist::{PlayTarget, PlaylistSnapshot, PlaylistTrack, UserPlaylist};
use crate::apple_music::state::TrackInfo;

fn tiny_png_bytes(rgba: [u8; 4]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(2, 2, image::Rgba(rgba));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("encode png");
    out
}

struct MockState {
    running: bool,
    snapshot: MusicSnapshot,
    artwork_png: Option<Vec<u8>>,
    local_lyrics: Option<String>,
    player_position: Option<f64>,
    playlists: PlaylistSnapshot,
    deny_permission: bool,
    commands: Vec<(MusicCommand, bool)>,
    seeks: Vec<f64>,
    played_targets: Vec<PlayTarget>,
    tx: Option<mpsc::UnboundedSender<RawNotificationPayload>>,
}

struct MockAppleMusicBackend {
    state: Mutex<MockState>,
    query_calls: AtomicUsize,
    artwork_calls: AtomicUsize,
    playlist_calls: AtomicUsize,
    active_observers: Arc<AtomicUsize>,
}

impl MockAppleMusicBackend {
    fn new(active_observers: Arc<AtomicUsize>) -> Self {
        Self {
            state: Mutex::new(MockState {
                running: false,
                snapshot: MusicSnapshot {
                    status: PlaybackStatus::NotRunning,
                    track: None,
                },
                artwork_png: None,
                local_lyrics: None,
                player_position: None,
                playlists: PlaylistSnapshot::default(),
                deny_permission: false,
                commands: Vec::new(),
                seeks: Vec::new(),
                played_targets: Vec::new(),
                tx: None,
            }),
            query_calls: AtomicUsize::new(0),
            artwork_calls: AtomicUsize::new(0),
            playlist_calls: AtomicUsize::new(0),
            active_observers,
        }
    }

    fn emit(&self, payload: RawNotificationPayload) {
        if let Some(tx) = self.state.lock().tx.as_ref() {
            let _ = tx.unbounded_send(payload);
        }
    }

    fn commands(&self) -> Vec<(MusicCommand, bool)> {
        self.state.lock().commands.clone()
    }
}

struct MockObserverGuard(Arc<AtomicUsize>);

impl Drop for MockObserverGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AppleMusicBackend for MockAppleMusicBackend {
    fn subscribe(
        &self,
    ) -> Option<(
        Box<dyn Send + 'static>,
        mpsc::UnboundedReceiver<RawNotificationPayload>,
    )> {
        let (tx, rx) = mpsc::unbounded();
        self.state.lock().tx = Some(tx);
        self.active_observers.fetch_add(1, Ordering::SeqCst);
        Some((Box::new(MockObserverGuard(self.active_observers.clone())), rx))
    }

    fn is_music_running(&self) -> bool {
        self.state.lock().running
    }

    fn query_state(&self) -> Result<MusicSnapshot, MusicBridgeError> {
        self.query_calls.fetch_add(1, Ordering::SeqCst);
        let state = self.state.lock();
        if state.deny_permission {
            return Err(MusicBridgeError::PermissionDenied);
        }
        Ok(state.snapshot.clone())
    }

    fn send_command(
        &self,
        command: MusicCommand,
        launch_if_stopped: bool,
    ) -> Result<(), MusicBridgeError> {
        let mut state = self.state.lock();
        if state.deny_permission {
            return Err(MusicBridgeError::PermissionDenied);
        }
        state.commands.push((command, launch_if_stopped));
        if command == MusicCommand::PlayPause && launch_if_stopped {
            state.running = true;
            state.snapshot = MusicSnapshot {
                status: PlaybackStatus::Playing,
                track: Some(TrackInfo {
                    name: "晴天".into(),
                    artist: "周杰伦".into(),
                    album: "叶惠美".into(),
                    duration_secs: Some(269.0),
                }),
            };
            state.artwork_png = Some(tiny_png_bytes([200, 80, 90, 255]));
        }
        Ok(())
    }

    fn fetch_artwork_png(&self) -> Result<Option<Vec<u8>>, MusicBridgeError> {
        self.artwork_calls.fetch_add(1, Ordering::SeqCst);
        let state = self.state.lock();
        if state.deny_permission {
            return Err(MusicBridgeError::PermissionDenied);
        }
        Ok(state.artwork_png.clone())
    }

    fn query_player_position(&self) -> Result<Option<f64>, MusicBridgeError> {
        Ok(self.state.lock().player_position)
    }

    fn seek_to(&self, position_secs: f64) -> Result<(), MusicBridgeError> {
        self.state.lock().seeks.push(position_secs);
        Ok(())
    }

    fn fetch_local_lyrics(&self) -> Result<Option<String>, MusicBridgeError> {
        Ok(self.state.lock().local_lyrics.clone())
    }

    fn fetch_playlists(&self) -> Result<PlaylistSnapshot, MusicBridgeError> {
        self.playlist_calls.fetch_add(1, Ordering::SeqCst);
        let state = self.state.lock();
        if state.deny_permission {
            return Err(MusicBridgeError::PermissionDenied);
        }
        Ok(state.playlists.clone())
    }

    fn play_target(&self, target: PlayTarget) -> Result<(), MusicBridgeError> {
        self.state.lock().played_targets.push(target);
        Ok(())
    }
}

async fn setup_music_workspace(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<AppleMusicView>,
    Arc<MockAppleMusicBackend>,
    Arc<AtomicUsize>,
    &mut VisualTestContext,
) {
    let app = crate::zed::tests::init_test(cx);
    cx.update(|cx| cx.set_global(db::AppDatabase::test_new()));
    app.fs
        .as_fake()
        .insert_tree("/vault", serde_json::json!({ "note.md": "# Note\n" }))
        .await;
    let project =
        project::Project::test(app.fs.clone(), [std::path::Path::new("/vault")], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    cx.run_until_parked();

    let observers = Arc::new(AtomicUsize::new(0));
    let backend = Arc::new(MockAppleMusicBackend::new(observers.clone()));
    let backend_dyn: Arc<dyn AppleMusicBackend> = backend.clone();
    let music = cx
        .update(|window, cx| {
            AppleMusicView::load_with_backend(
                workspace.downgrade(),
                backend_dyn,
                window.to_async(cx),
            )
        })
        .await
        .expect("load apple music");
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.add_dock_accessory(Arc::new(MusicDockAccessory::new(music.clone())), cx);
    });
    cx.run_until_parked();
    (workspace, music, backend, observers, cx)
}

#[gpui::test]
async fn startup_stays_idle_and_play_launches_then_caches_and_drops_artwork(
    cx: &mut TestAppContext,
) {
    let (_workspace, music, backend, observers, cx) = setup_music_workspace(cx).await;
    assert_eq!(observers.load(Ordering::SeqCst), 1);
    assert_eq!(backend.query_calls.load(Ordering::SeqCst), 1);
    assert_eq!(backend.artwork_calls.load(Ordering::SeqCst), 0);
    music.read_with(cx, |view, _| {
        assert_eq!(view.snapshot.status, PlaybackStatus::NotRunning);
        assert!(view.artwork.is_none());
    });

    // Clicking play while NotRunning sends launch=true and refreshes after delay.
    music.update(cx, |view, cx| {
        view.dispatch_command(MusicCommand::PlayPause, cx);
    });
    music.read_with(cx, |view, _| {
        assert_eq!(view.snapshot.status, PlaybackStatus::Launching);
    });
    cx.background_executor.advance_clock(LAUNCH_FOLLOWUP_DELAY);
    cx.run_until_parked();

    assert_eq!(backend.commands(), vec![(MusicCommand::PlayPause, true)]);
    assert_eq!(backend.artwork_calls.load(Ordering::SeqCst), 1);
    let first_artwork_id = music.read_with(cx, |view, _| {
        assert_eq!(view.snapshot.status, PlaybackStatus::Playing);
        assert_eq!(
            view.snapshot.track.as_ref().map(|t| t.name.as_str()),
            Some("晴天")
        );
        view.artwork.as_ref().expect("decoded artwork").id
    });

    // Notification for another track in the SAME album reuses cached artwork.
    backend.emit(RawNotificationPayload {
        player_state: "Playing".into(),
        name: Some("以父之名".into()),
        artist: Some("周杰伦".into()),
        album: Some("叶惠美".into()),
        duration_ms: Some(340_000.0),
    });
    cx.run_until_parked();
    assert_eq!(backend.artwork_calls.load(Ordering::SeqCst), 1);
    music.read_with(cx, |view, _| {
        assert_eq!(
            view.artwork.as_ref().expect("reused artwork").id,
            first_artwork_id
        );
    });

    // Notification for a DIFFERENT album replaces artwork and fetches once more.
    backend.state.lock().artwork_png = Some(tiny_png_bytes([40, 120, 240, 255]));
    backend.emit(RawNotificationPayload {
        player_state: "Playing".into(),
        name: Some("七里香".into()),
        artist: Some("周杰伦".into()),
        album: Some("七里香".into()),
        duration_ms: Some(299_000.0),
    });
    cx.run_until_parked();
    assert_eq!(backend.artwork_calls.load(Ordering::SeqCst), 2);
    let second_artwork_id = music.read_with(cx, |view, _| {
        view.artwork.as_ref().expect("new artwork").id
    });
    assert_ne!(second_artwork_id, first_artwork_id);

    // Next & previous commands pass through without launch.
    music.update(cx, |view, cx| {
        view.dispatch_command(MusicCommand::NextTrack, cx);
        view.dispatch_command(MusicCommand::PreviousTrack, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        backend.commands(),
        vec![
            (MusicCommand::PlayPause, true),
            (MusicCommand::NextTrack, false),
            (MusicCommand::PreviousTrack, false),
        ]
    );

    // Hiding stops observer and drops artwork; restoring re-subscribes.
    music.update_in(cx, |view, window, cx| {
        view.set_placement(MusicPlacement::Hidden, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(observers.load(Ordering::SeqCst), 0);
    music.read_with(cx, |view, _| {
        assert!(view.artwork.is_none());
    });

    music.update_in(cx, |view, window, cx| {
        view.toggle_visible(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(observers.load(Ordering::SeqCst), 1);
    assert_eq!(backend.artwork_calls.load(Ordering::SeqCst), 3);
}

#[gpui::test]
async fn permission_denied_and_all_placements_work_cleanly(cx: &mut TestAppContext) {
    let (_workspace, music, backend, _observers, cx) = setup_music_workspace(cx).await;
    cx.simulate_resize(size(px(1000.), px(720.)));
    cx.run_until_parked();

    for (placement, expected_selector) in [
        (MusicPlacement::LeftBottom, "apple-music-card"),
        (MusicPlacement::Top, "top-accessory-bar"),
        (MusicPlacement::Bottom, "bottom-accessory-bar"),
        (MusicPlacement::StandaloneLeft, "standalone-left-sidebar"),
        (MusicPlacement::StandaloneRight, "standalone-right-sidebar"),
    ] {
        music.update_in(cx, |view, window, cx| {
            view.set_placement(placement, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(music.read_with(cx, |view, _| view.config.placement), placement);
        assert_eq!(
            cx.read(|cx| MusicDockAccessory::new(music.clone()).placement(cx)),
            placement.dock_placement()
        );
        let _ = DockAccessoryPlacement::RightTop;
        let _ = StandaloneAccessorySide::Left;
        #[cfg(debug_assertions)]
        {
            assert!(
                cx.debug_bounds(expected_selector).is_some(),
                "missing {expected_selector} for {placement:?}"
            );
            assert!(cx.debug_bounds("apple-music-card").is_some());
        }
        let _ = expected_selector;
    }

    // Permission error clears artwork and enters PermissionDenied state.
    backend.state.lock().deny_permission = true;
    music.update(cx, |view, cx| {
        view.refresh_state(cx);
    });
    cx.run_until_parked();
    music.read_with(cx, |view, _| {
        assert_eq!(view.snapshot.status, PlaybackStatus::PermissionDenied);
        assert!(view.artwork.is_none());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn card_fills_container_and_artwork_scales_with_height(cx: &mut TestAppContext) {
    let (_workspace, music, _backend, _observers, cx) = setup_music_workspace(cx).await;
    cx.simulate_resize(size(px(1200.), px(900.)));
    cx.run_until_parked();

    let mut card_heights = Vec::new();
    let mut artwork_heights = Vec::new();
    for height in [px(148.), px(224.), px(320.)] {
        music.update(cx, |view, cx| {
            view.config.height = height;
            cx.notify();
        });
        cx.run_until_parked();
        let card = cx
            .debug_bounds("apple-music-card")
            .expect("apple-music-card bounds");
        let artwork = cx
            .debug_bounds("apple-music-artwork")
            .expect("apple-music-artwork bounds");
        assert!(
            card.size.height >= height - px(24.),
            "card collapsed: {card:?} for widget height {height:?}"
        );
        card_heights.push(card.size.height);
        artwork_heights.push(artwork.size.height);
    }
    assert!(card_heights[1] > card_heights[0] + px(50.));
    assert!(card_heights[2] > card_heights[1] + px(70.));
    assert!(artwork_heights[1] > artwork_heights[0] + px(10.));
    assert!(artwork_heights[2] > artwork_heights[1] + px(40.));
}

#[gpui::test]
async fn lrclib_synced_lyrics_lazy_load_advance_seek_and_release(cx: &mut TestAppContext) {
    let (_workspace, music, backend, _observers, cx) = setup_music_workspace(cx).await;
    let http_calls = Arc::new(AtomicUsize::new(0));
    let seen_urls = Arc::new(Mutex::new(Vec::<String>::new()));

    let calls_ref = http_calls.clone();
    let urls_ref = seen_urls.clone();
    let executor = cx.background_executor.clone();
    let fake_http = http_client::FakeHttpClient::create(move |req| {
        calls_ref.fetch_add(1, Ordering::SeqCst);
        let uri = req.uri().to_string();
        urls_ref.lock().push(uri.clone());
        let executor = executor.clone();
        async move {
            if uri.starts_with("https://lrclib.net/api/get?") {
                // Simulate 404 on exact match so `/api/search` fallback is also exercised.
                Ok(http_client::Response::builder()
                    .status(404)
                    .body(http_client::AsyncBody::default())
                    .unwrap())
            } else {
                executor.timer(Duration::from_millis(800)).await;
                let payload = serde_json::json!([
                    {
                        "trackName": "晴天",
                        "artistName": "周杰伦",
                        "duration": 269.0,
                        "instrumental": false,
                        "syncedLyrics": "[00:10.00]故事的小黄花\n[00:16.50]从出生那年就飘着\n[00:24.00]童年的荡秋千"
                    }
                ]);
                Ok(http_client::Response::builder()
                    .status(200)
                    .body(http_client::AsyncBody::from(payload.to_string()))
                    .unwrap())
            }
        }
    });
    cx.update(|_, cx| cx.set_http_client(fake_http));

    // At default height (224px < 256px threshold), playing a track does NOT fetch lyrics.
    backend.emit(RawNotificationPayload {
        player_state: "Playing".into(),
        name: Some("晴天".into()),
        artist: Some("周杰伦".into()),
        album: Some("叶惠美".into()),
        duration_ms: Some(269_000.0),
    });
    cx.run_until_parked();
    assert_eq!(http_calls.load(Ordering::SeqCst), 0);
    music.read_with(cx, |view, _| {
        assert_eq!(view.lyrics_state, LyricsState::Idle);
    });

    // Expanding height into Tall mode fetches LRCLIB lyrics with track + artist + duration.
    backend.state.lock().player_position = Some(9.5);
    music.update(cx, |view, cx| {
        view.set_height_animated(px(348.), cx);
    });
    cx.run_until_parked();
    assert_eq!(http_calls.load(Ordering::SeqCst), 2);
    {
        let urls = seen_urls.lock();
        assert!(urls[0].contains("duration=269"));
        assert!(!urls[0].contains("album_name"));
        assert!(urls[1].starts_with("https://lrclib.net/api/search?"));
    }

    music.read_with(cx, |view, _| {
        assert_eq!(view.lyrics_state, LyricsState::Loading);
        assert_eq!(view.active_lyric_index, None);
    });

    cx.background_executor
        .advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    music.read_with(cx, |view, _| {
        assert!(matches!(
            view.lyrics_state,
            LyricsState::Ready(LyricsData::Synced(_))
        ));
        assert_eq!(view.active_lyric_index, Some(0));
    });

    // Deadline timer advances active line without polling.
    cx.background_executor
        .advance_clock(Duration::from_millis(6_600));
    cx.run_until_parked();
    music.read_with(cx, |view, _| {
        assert_eq!(view.active_lyric_index, Some(1));
    });

    // Seeking to line 2 updates active index immediately and notifies backend.
    music.update(cx, |view, cx| {
        view.seek_to_ms(24_000, cx);
    });
    cx.run_until_parked();
    music.read_with(cx, |view, _| {
        assert_eq!(view.active_lyric_index, Some(2));
    });
    assert_eq!(backend.state.lock().seeks, vec![24.0]);

    // Shrinking back to default height releases cached lyrics immediately.
    music.update(cx, |view, cx| {
        view.set_height_animated(px(224.), cx);
    });
    cx.run_until_parked();
    music.read_with(cx, |view, _| {
        assert_eq!(view.lyrics_state, LyricsState::Idle);
        assert!(view.loaded_lyrics_key.is_none());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn playlist_drawer_stays_hidden_until_clicked_and_plays_items(cx: &mut TestAppContext) {
    let (_workspace, music, backend, _observers, cx) = setup_music_workspace(cx).await;
    cx.simulate_resize(size(px(1000.), px(720.)));
    backend.state.lock().running = true;
    backend.state.lock().playlists = PlaylistSnapshot {
        current_name: "轻音乐专注".into(),
        current_track_pid: "TRK01".into(),
        tracks: vec![PlaylistTrack {
            index: 1,
            persistent_id: "TRK01".into(),
            name: "晴天".into(),
            artist: "周杰伦".into(),
            duration_secs: Some(269.0),
        }],
        playlists: vec![UserPlaylist {
            persistent_id: "PL99".into(),
            name: "深夜写字".into(),
            track_count: 15,
        }],
    };
    backend.emit(RawNotificationPayload {
        player_state: "Playing".into(),
        name: Some("晴天".into()),
        artist: Some("周杰伦".into()),
        album: Some("叶惠美".into()),
        duration_ms: Some(269_000.0),
    });
    cx.run_until_parked();

    // Playlist button exists at bottom, but playlist drawer is hidden until clicked.
    assert!(cx.debug_bounds("apple-music-playlist-btn").is_some());
    assert!(cx.debug_bounds("apple-music-playlist-drawer").is_none());
    assert_eq!(backend.playlist_calls.load(Ordering::SeqCst), 0);

    music.update(cx, |view, cx| view.toggle_playlist(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("apple-music-playlist-drawer").is_some());
    assert_eq!(backend.playlist_calls.load(Ordering::SeqCst), 1);

    music.update(cx, |view, cx| {
        view.dispatch_play_target(
            PlayTarget::UserPlaylist {
                persistent_id: "PL99".into(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        backend.state.lock().played_targets,
        vec![PlayTarget::UserPlaylist {
            persistent_id: "PL99".into()
        }]
    );

    // Toggling again hides the drawer and drops cached playlist state.
    music.update(cx, |view, cx| view.toggle_playlist(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("apple-music-playlist-drawer").is_none());
    music.read_with(cx, |view, _| {
        assert_eq!(view.playlist_state, PlaylistState::Idle);
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn agent_exclusive_right_dock_routes_drag_and_toggle_to_standalone_two_slots(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, MouseButton, point};
    use workspace::dock::{DockPosition, test::TestPanel};

    let (workspace, music, _backend, _observers, cx) = setup_music_workspace(cx).await;
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();

    assert!(cx.debug_bounds("ribbon-calendar").is_some());
    assert!(cx.debug_bounds("ribbon-apple-music").is_some());
    let calendar_height = cx.debug_bounds("note-calendar-card").unwrap().size.height;
    let music_height = cx.debug_bounds("apple-music-card").unwrap().size.height;

    let calendar = workspace.read_with(cx, |ws, _| {
        ws.dock_accessories()
            .iter()
            .find_map(|acc| {
                acc.view()
                    .downcast::<crate::note_calendar::NoteCalendarView>()
                    .ok()
            })
            .expect("calendar accessory")
    });

    // Open an exclusive Agent panel in the main Right Dock.
    workspace.update_in(cx, |ws, window, cx| {
        let agent = cx.new(|cx| {
            let mut panel = TestPanel::new(DockPosition::Right, 100, cx);
            panel.is_agent_panel = true;
            panel
        });
        ws.add_panel(agent, window, cx);
        ws.focus_panel::<TestPanel>(window, cx);
    });
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |ws, cx| {
        ws.is_dock_showing_agent_panel(DockPosition::Right, cx)
    }));
    // Calendar was in RightBottom and yields inside the main Right Dock.
    assert!(cx.debug_bounds("calendar-month-drag").is_none());

    // Clicking Calendar toggle automatically redirects to StandaloneRightBottom and expands
    // the adjacent standalone right sidebar while keeping the Agent panel open in Right Dock.
    let button = cx.debug_bounds("ribbon-calendar").unwrap().center();
    cx.simulate_click(button, Default::default());
    cx.run_until_parked();
    assert_eq!(
        calendar.read_with(cx, |cal, _| cal.current_placement()),
        crate::note_calendar::CalendarPlacement::StandaloneRightBottom
    );
    assert!(cx.debug_bounds("standalone-right-sidebar").is_some());
    assert!(cx.debug_bounds("calendar-month-drag").is_some());
    let standalone_calendar = cx.debug_bounds("note-calendar-card").unwrap();
    assert!((standalone_calendar.size.height - calendar_height).abs() <= px(1.));
    assert!(workspace.read_with(cx, |ws, cx| {
        ws.is_dock_showing_agent_panel(DockPosition::Right, cx)
    }));

    // Dragging Apple Music onto the upper half of the Agent-occupied Right Dock places it in
    // StandaloneRight (top slot), above Calendar (bottom slot).
    let start = cx
        .debug_bounds("apple-music-drag")
        .expect("music header")
        .center();
    let target_top = point(px(1140.), px(160.));
    let modifiers = Modifiers::default();
    cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(point(start.x, start.y - px(14.)), MouseButton::Left, modifiers);
    cx.simulate_mouse_move(target_top, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(target_top, MouseButton::Left, modifiers);
    cx.run_until_parked();

    assert_eq!(
        music.read_with(cx, |view, _| view.config.placement),
        MusicPlacement::StandaloneRight
    );
    let music_bounds = cx.debug_bounds("apple-music-card").expect("music card");
    assert!((music_bounds.size.height - music_height).abs() <= px(1.));
    let cal_bounds = cx.debug_bounds("calendar-month-drag").expect("calendar header");
    assert!(
        music_bounds.top() < cal_bounds.top(),
        "expected Music at top slot and Calendar at bottom slot: music={music_bounds:?}, cal={cal_bounds:?}"
    );

    // Swap them inside the standalone right sidebar: drag Music to bottom half and Calendar to top half.
    let sidebar_bounds = cx
        .debug_bounds("standalone-right-sidebar")
        .expect("standalone right sidebar");
    let drop_bottom = point(sidebar_bounds.center().x, sidebar_bounds.bottom() - px(80.));
    let start_music = cx.debug_bounds("apple-music-drag").unwrap().center();
    cx.simulate_mouse_down(start_music, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(
        point(start_music.x, start_music.y + px(14.)),
        MouseButton::Left,
        modifiers,
    );
    cx.simulate_mouse_move(drop_bottom, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(drop_bottom, MouseButton::Left, modifiers);
    cx.run_until_parked();

    let drop_top = point(sidebar_bounds.center().x, sidebar_bounds.top() + px(100.));
    let start_cal = cx.debug_bounds("calendar-month-drag").unwrap().center();
    cx.simulate_mouse_down(start_cal, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(
        point(start_cal.x, start_cal.y - px(14.)),
        MouseButton::Left,
        modifiers,
    );
    cx.simulate_mouse_move(drop_top, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(drop_top, MouseButton::Left, modifiers);
    cx.run_until_parked();

    assert_eq!(
        calendar.read_with(cx, |cal, _| cal.current_placement()),
        crate::note_calendar::CalendarPlacement::StandaloneRight
    );
    assert_eq!(
        music.read_with(cx, |view, _| view.config.placement),
        MusicPlacement::StandaloneRightBottom
    );
    let music_bounds_after = cx.debug_bounds("apple-music-card").expect("music card");
    let cal_bounds_after = cx.debug_bounds("calendar-month-drag").expect("calendar header");
    assert!(
        cal_bounds_after.top() < music_bounds_after.top(),
        "expected Calendar at top slot and Music at bottom slot after swap: cal={cal_bounds_after:?}, music={music_bounds_after:?}"
    );
}

#[gpui::test]
async fn lyrics_and_playlist_memory_overhead_stays_bounded(cx: &mut TestAppContext) {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    let sample_rss = || -> Option<u64> {
        let pid = sysinfo::get_current_pid().ok()?;
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            false,
            ProcessRefreshKind::nothing().with_memory(),
        );
        sys.process(pid).map(|p| p.memory())
    };

    let (_workspace, music, backend, _observers, cx) = setup_music_workspace(cx).await;
    cx.simulate_resize(size(px(1200.), px(860.)));

    let eighty_line_lrc: String = (0..80)
        .map(|i| {
            let mins = (i * 3) / 60;
            let secs = (i * 3) % 60;
            format!("[{mins:02}:{secs:02}.20]第 {i:02} 句时间轴同步歌词示例文本，保持轻量渲染\n")
        })
        .collect();
    let fake_http = http_client::FakeHttpClient::create(move |_| {
        let synced = eighty_line_lrc.clone();
        async move {
            let body = serde_json::json!({
                "trackName": "晴天",
                "artistName": "周杰伦",
                "duration": 269.0,
                "instrumental": false,
                "syncedLyrics": synced,
            });
            Ok(http_client::Response::builder()
                .status(200)
                .body(http_client::AsyncBody::from(body.to_string()))
                .unwrap())
        }
    });
    cx.update(|_, cx| cx.set_http_client(fake_http));

    backend.state.lock().running = true;
    backend.state.lock().playlists = PlaylistSnapshot {
        current_name: "常听歌单".into(),
        current_track_pid: "TRK00".into(),
        tracks: (0..40)
            .map(|i| PlaylistTrack {
                index: i + 1,
                persistent_id: format!("TRK{i:02}"),
                name: format!("示例歌曲 {i:02}"),
                artist: "示例歌手".into(),
                duration_secs: Some(215.0),
            })
            .collect(),
        playlists: (0..24)
            .map(|i| UserPlaylist {
                persistent_id: format!("PL{i:02}"),
                name: format!("我的歌单 {i:02}"),
                track_count: 30 + i,
            })
            .collect(),
    };
    backend.emit(RawNotificationPayload {
        player_state: "Playing".into(),
        name: Some("晴天".into()),
        artist: Some("周杰伦".into()),
        album: Some("叶惠美".into()),
        duration_ms: Some(269_000.0),
    });
    cx.run_until_parked();

    let rss_compact = sample_rss();
    let (idle_lyrics_bytes, idle_playlist_bytes) = music.read_with(cx, |view, _| {
        (
            view.lyrics_state.retained_bytes(),
            view.playlist_state.retained_bytes(),
        )
    });
    assert_eq!(idle_lyrics_bytes, 0);
    assert_eq!(idle_playlist_bytes, 0);

    // Expand to Tall mode (360px) so 80-line synced lyrics load and render.
    music.update(cx, |view, cx| view.set_height_animated(px(360.), cx));
    cx.run_until_parked();
    for _ in 0..15 {
        cx.background_executor
            .advance_clock(Duration::from_millis(3_100));
        cx.run_until_parked();
    }
    let rss_with_lyrics = sample_rss();
    let active_lyrics_bytes = music.read_with(cx, |view, _| view.lyrics_state.retained_bytes());
    assert!(active_lyrics_bytes > 0 && active_lyrics_bytes < 16 * 1024);

    // Open Playlist drawer (40 tracks + 24 playlists).
    music.update(cx, |view, cx| view.toggle_playlist(cx));
    cx.run_until_parked();
    let rss_with_playlist = sample_rss();
    let active_playlist_bytes = music.read_with(cx, |view, _| view.playlist_state.retained_bytes());
    assert!(active_playlist_bytes > 0 && active_playlist_bytes < 16 * 1024);

    // Run 20 expand/collapse/playlist cycles and ensure memory cleans up completely.
    music.update(cx, |view, cx| view.toggle_playlist(cx));
    for _ in 0..20 {
        music.update(cx, |view, cx| view.set_height_animated(px(360.), cx));
        cx.run_until_parked();
        music.update(cx, |view, cx| view.set_height_animated(px(224.), cx));
        cx.run_until_parked();
    }
    let rss_after_cycles = sample_rss();
    music.read_with(cx, |view, _| {
        assert_eq!(view.lyrics_state.retained_bytes(), 0);
        assert_eq!(view.playlist_state.retained_bytes(), 0);
    });

    println!(
        "[apple_music_mem] active_lyrics_heap={}B active_playlist_heap={}B rss_compact={:?} rss_with_lyrics={:?} rss_with_playlist={:?} rss_after_20_cycles={:?}",
        active_lyrics_bytes,
        active_playlist_bytes,
        rss_compact,
        rss_with_lyrics,
        rss_with_playlist,
        rss_after_cycles,
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn lyrics_toggle_from_playlist_and_collapsed_sidebar_suppresses_background_fetch(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, MouseButton, point};
    use workspace::dock::{DockPosition, test::TestPanel};

    let (workspace, music, backend, _observers, cx) = setup_music_workspace(cx).await;
    cx.simulate_resize(size(px(1200.), px(820.)));
    cx.run_until_parked();

    // Workspace deduplicates accessory registration by view type.
    let music_count = workspace.read_with(cx, |ws, _| {
        ws.dock_accessories()
            .iter()
            .filter(|acc| acc.view().downcast::<AppleMusicView>().is_ok())
            .count()
    });
    assert_eq!(music_count, 1);

    let http_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = http_calls.clone();
    let fake_http = http_client::FakeHttpClient::create(move |_| {
        calls_ref.fetch_add(1, Ordering::SeqCst);
        async move {
            let body = serde_json::json!({
                "instrumental": false,
                "syncedLyrics": "[00:08.00]君の名は\n[00:08.00]你的名字\n[00:15.00]下一句歌词"
            });
            Ok(http_client::Response::builder()
                .status(200)
                .body(http_client::AsyncBody::from(body.to_string()))
                .unwrap())
        }
    });
    cx.update(|_, cx| cx.set_http_client(fake_http));

    // Tag-only local lyrics must not clobber remote LRCLIB lyrics.
    backend.state.lock().local_lyrics = Some("[ti:前前前世]\n".into());
    backend.emit(RawNotificationPayload {
        player_state: "Playing".into(),
        name: Some("前前前世".into()),
        artist: Some("RADWIMPS".into()),
        album: Some("君の名は。".into()),
        duration_ms: Some(285_000.0),
    });
    music.update(cx, |view, cx| view.set_height_animated(px(348.), cx));
    cx.run_until_parked();
    assert_eq!(http_calls.load(Ordering::SeqCst), 1);
    assert!(cx.debug_bounds("apple-music-lyrics").is_some());

    // Open playlist drawer while at 348px, then click lyrics toggle ("词") to return to lyrics.
    music.update(cx, |view, cx| view.toggle_playlist(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("apple-music-playlist-drawer").is_some());
    assert!(cx.debug_bounds("apple-music-lyrics").is_none());

    music.update(cx, |view, cx| view.toggle_lyrics_expanded(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("apple-music-playlist-drawer").is_none());
    assert!(cx.debug_bounds("apple-music-lyrics").is_some());
    music.read_with(cx, |view, _| {
        assert!(!view.is_playlist_open);
        assert_eq!(view.playlist_state, PlaylistState::Idle);
    });

    // Collapsing the host Left Dock immediately drops lyrics and suppresses network fetches on track change.
    workspace.update_in(cx, |ws, window, cx| {
        ws.left_dock().update(cx, |dock, cx| dock.set_open(false, window, cx));
    });
    cx.run_until_parked();
    music.read_with(cx, |view, _| {
        assert_eq!(view.lyrics_state, LyricsState::Idle);
        assert!(view.loaded_lyrics_key.is_none());
    });

    let calls_before_hidden_change = http_calls.load(Ordering::SeqCst);
    backend.emit(RawNotificationPayload {
        player_state: "Playing".into(),
        name: Some("スパークル".into()),
        artist: Some("RADWIMPS".into()),
        album: Some("君の名は。".into()),
        duration_ms: Some(534_000.0),
    });
    cx.run_until_parked();
    assert_eq!(http_calls.load(Ordering::SeqCst), calls_before_hidden_change);

    // Invoking ToggleAppleMusicPlaylist when Music is in RightBottom and Agent Panel owns RightDock
    // automatically expands StandaloneRightBottom and opens the playlist drawer.
    music.update_in(cx, |view, window, cx| {
        view.set_placement(MusicPlacement::RightBottom, window, cx);
    });
    workspace.update_in(cx, |ws, window, cx| {
        let agent = cx.new(|cx| {
            let mut panel = TestPanel::new(DockPosition::Right, 100, cx);
            panel.is_agent_panel = true;
            panel
        });
        ws.add_panel(agent, window, cx);
        ws.focus_panel::<TestPanel>(window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("apple-music-card").is_none());

    cx.dispatch_action(ToggleAppleMusicPlaylist);
    cx.run_until_parked();
    assert_eq!(
        music.read_with(cx, |view, _| view.config.placement),
        MusicPlacement::StandaloneRightBottom
    );
    assert!(cx.debug_bounds("standalone-right-sidebar").is_some());
    assert!(cx.debug_bounds("apple-music-playlist-drawer").is_some());

    // When Agent Panel is removed and RightDock is closed while StandaloneRightSidebar is open,
    // dragging Music to the outer right window edge docks it back into RightTop and opens RightDock.
    workspace.update_in(cx, |ws, window, cx| {
        if let Some(agent) = ws.panel::<TestPanel>(cx) {
            ws.remove_panel(&agent, window, cx);
        }
        ws.right_dock().update(cx, |dock, cx| dock.set_open(false, window, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("standalone-right-sidebar").is_some());

    let start_drag = cx.debug_bounds("apple-music-drag").expect("music drag").center();
    let outer_right = point(px(1188.), px(160.));
    let modifiers = Modifiers::default();
    cx.simulate_mouse_down(start_drag, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(point(start_drag.x, start_drag.y - px(14.)), MouseButton::Left, modifiers);
    cx.simulate_mouse_move(outer_right, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(outer_right, MouseButton::Left, modifiers);
    cx.run_until_parked();

    assert_eq!(
        music.read_with(cx, |view, _| view.config.placement),
        MusicPlacement::RightTop
    );
    assert!(workspace.read_with(cx, |ws, cx| ws.is_dock_open(DockPosition::Right, cx)));
}
