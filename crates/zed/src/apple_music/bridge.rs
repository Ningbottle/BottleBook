use std::{path::PathBuf, time::Duration};

use futures::{FutureExt as _, channel::mpsc};
use gpui::BackgroundExecutor;
use smol::process::{Command, Stdio};
use uuid::Uuid;

use super::lyrics::MAX_LOCAL_LYRICS_BYTES;
use super::playlist::{PlayTarget, PlaylistSnapshot, parse_applescript_playlists};
use super::state::{
    ARTWORK_THUMB_MAX_PX, MAX_ARTWORK_THUMB_BYTES, MusicCommand, MusicSnapshot, PlaybackStatus,
    RawNotificationPayload, is_automation_denied, parse_applescript_state,
};

const PGREP_TIMEOUT: Duration = Duration::from_secs(2);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MusicBridgeError {
    PermissionDenied,
    Timeout,
    CommandFailed(String),
}

pub(crate) trait AppleMusicBackend: Send + Sync + 'static {
    fn subscribe(
        &self,
    ) -> Option<(
        Box<dyn Send + 'static>,
        mpsc::UnboundedReceiver<RawNotificationPayload>,
    )>;
    fn is_music_running(&self) -> bool;
    fn query_state(&self) -> Result<MusicSnapshot, MusicBridgeError>;
    fn send_command(
        &self,
        command: MusicCommand,
        launch_if_stopped: bool,
    ) -> Result<(), MusicBridgeError>;
    fn fetch_artwork_png(&self) -> Result<Option<Vec<u8>>, MusicBridgeError>;

    fn query_player_position(&self) -> Result<Option<f64>, MusicBridgeError> {
        Ok(None)
    }

    fn seek_to(&self, _position_secs: f64) -> Result<(), MusicBridgeError> {
        Ok(())
    }

    fn fetch_local_lyrics(&self) -> Result<Option<String>, MusicBridgeError> {
        Ok(None)
    }

    fn fetch_playlists(&self) -> Result<PlaylistSnapshot, MusicBridgeError> {
        Ok(PlaylistSnapshot::default())
    }

    fn play_target(&self, _target: PlayTarget) -> Result<(), MusicBridgeError> {
        Ok(())
    }
}

#[cfg(any(test, not(target_os = "macos")))]
#[derive(Default)]
pub(crate) struct NoopAppleMusicBackend;

#[cfg(any(test, not(target_os = "macos")))]
impl AppleMusicBackend for NoopAppleMusicBackend {
    fn subscribe(
        &self,
    ) -> Option<(
        Box<dyn Send + 'static>,
        mpsc::UnboundedReceiver<RawNotificationPayload>,
    )> {
        None
    }

    fn is_music_running(&self) -> bool {
        false
    }

    fn query_state(&self) -> Result<MusicSnapshot, MusicBridgeError> {
        Ok(MusicSnapshot {
            status: PlaybackStatus::NotRunning,
            track: None,
        })
    }

    fn send_command(&self, _: MusicCommand, _: bool) -> Result<(), MusicBridgeError> {
        Ok(())
    }

    fn fetch_artwork_png(&self) -> Result<Option<Vec<u8>>, MusicBridgeError> {
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
pub(crate) struct MacOsAppleMusicBackend {
    executor: BackgroundExecutor,
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
impl MacOsAppleMusicBackend {
    pub(crate) fn new(executor: BackgroundExecutor) -> Self {
        Self { executor }
    }
}

#[cfg(target_os = "macos")]
impl AppleMusicBackend for MacOsAppleMusicBackend {
    fn subscribe(
        &self,
    ) -> Option<(
        Box<dyn Send + 'static>,
        mpsc::UnboundedReceiver<RawNotificationPayload>,
    )> {
        macos_notifications::subscribe_music_notifications()
            .map(|(guard, rx)| (Box::new(guard) as Box<dyn Send + 'static>, rx))
    }

    fn is_music_running(&self) -> bool {
        let mut cmd = Command::new("/usr/bin/pgrep");
        cmd.args(["-x", "Music"]);
        run_command_with_timeout(&self.executor, cmd, PGREP_TIMEOUT)
            .is_ok_and(|output| output.status.success())
    }

    fn query_state(&self) -> Result<MusicSnapshot, MusicBridgeError> {
        if !self.is_music_running() {
            return Ok(MusicSnapshot {
                status: PlaybackStatus::NotRunning,
                track: None,
            });
        }
        let script = r#"
if application "Music" is not running then
    return "not_running"
end if
tell application "Music"
    set st to player state as string
    if st is "stopped" then
        return "stopped"
    end if
    set sep to character id 31
    set trkName to ""
    set trkArtist to ""
    set trkAlbum to ""
    set trkDur to "0"
    try
        set t to current track
        try
            set trkName to name of t as string
        end try
        try
            set trkArtist to artist of t as string
        end try
        try
            set trkAlbum to album of t as string
        end try
        try
            set trkDur to (duration of t) as string
        end try
    end try
    return st & sep & trkName & sep & trkArtist & sep & trkAlbum & sep & trkDur
end tell
"#;
        let stdout = run_osascript(&self.executor, script, &[], SCRIPT_TIMEOUT)?;
        if stdout.trim() == "not_running" {
            return Ok(MusicSnapshot {
                status: PlaybackStatus::NotRunning,
                track: None,
            });
        }
        Ok(parse_applescript_state(&stdout).unwrap_or(MusicSnapshot {
            status: PlaybackStatus::Stopped,
            track: None,
        }))
    }

    fn send_command(
        &self,
        command: MusicCommand,
        launch_if_stopped: bool,
    ) -> Result<(), MusicBridgeError> {
        if !self.is_music_running() {
            if command == MusicCommand::PlayPause && launch_if_stopped {
                let launch_script = r#"
tell application "Music"
    launch
    play
end tell
"#;
                run_osascript(&self.executor, launch_script, &[], LAUNCH_TIMEOUT)?;
            }
            return Ok(());
        }
        let script = match command {
            MusicCommand::PlayPause => r#"tell application "Music" to playpause"#,
            MusicCommand::NextTrack => r#"tell application "Music" to next track"#,
            MusicCommand::PreviousTrack => r#"tell application "Music" to previous track"#,
        };
        run_osascript(&self.executor, script, &[], SCRIPT_TIMEOUT).map(|_| ())
    }

    fn fetch_artwork_png(&self) -> Result<Option<Vec<u8>>, MusicBridgeError> {
        if !self.is_music_running() {
            return Ok(None);
        }
        let id = Uuid::new_v4();
        let raw_guard = TempFileGuard(
            std::env::temp_dir().join(format!("bottlebook-music-raw-{id}.img")),
        );
        let thumb_guard = TempFileGuard(
            std::env::temp_dir().join(format!("bottlebook-music-thumb-{id}.png")),
        );
        let raw_arg = raw_guard.0.to_string_lossy().into_owned();
        let thumb_arg = thumb_guard.0.to_string_lossy().into_owned();

        let extract_script = r#"
on run argv
    set outPath to POSIX file (item 1 of argv)
    if application "Music" is not running then
        return "missing"
    end if
    tell application "Music"
        if player state is stopped then
            return "missing"
        end if
        try
            if (count of artworks of current track) is 0 then
                return "missing"
            end if
            set rawBytes to raw data of artwork 1 of current track
            set fh to open for access outPath with write permission
            set eof of fh to 0
            write rawBytes to fh
            close access fh
            return "ok"
        on error
            try
                close access outPath
            end try
            return "missing"
        end try
    end tell
end run
"#;
        let status = run_osascript(&self.executor, extract_script, &[&raw_arg], SCRIPT_TIMEOUT)?;
        if status.trim() != "ok" {
            return Ok(None);
        }

        let max_px = ARTWORK_THUMB_MAX_PX.to_string();
        let mut sips = Command::new("/usr/bin/sips");
        sips.args([
            "-Z",
            &max_px,
            "-s",
            "format",
            "png",
            &raw_arg,
            "--out",
            &thumb_arg,
        ]);
        let output = run_command_with_timeout(&self.executor, sips, SCRIPT_TIMEOUT)?;
        if !output.status.success() {
            return Ok(None);
        }

        let Ok(file) = std::fs::File::open(&thumb_guard.0) else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        use std::io::Read as _;
        if file
            .take((MAX_ARTWORK_THUMB_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .is_err()
        {
            return Ok(None);
        }
        if bytes.is_empty() || bytes.len() > MAX_ARTWORK_THUMB_BYTES {
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    fn query_player_position(&self) -> Result<Option<f64>, MusicBridgeError> {
        if !self.is_music_running() {
            return Ok(None);
        }
        let script = r#"
if application "Music" is not running then
    return ""
end if
tell application "Music"
    if player state is stopped then
        return ""
    end if
    try
        return (player position) as string
    end try
    return ""
end tell
"#;
        let stdout = run_osascript(&self.executor, script, &[], SCRIPT_TIMEOUT)?;
        let pos = stdout
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|secs| secs.is_finite() && *secs >= 0.0);
        Ok(pos)
    }

    fn seek_to(&self, position_secs: f64) -> Result<(), MusicBridgeError> {
        if !position_secs.is_finite() || position_secs < 0.0 || !self.is_music_running() {
            return Ok(());
        }
        let script = r#"
on run argv
    if application "Music" is not running then
        return
    end if
    set posMs to (item 1 of argv) as integer
    tell application "Music"
        if player state is not stopped then
            set player position to (posMs / 1000.0)
        end if
    end tell
end run
"#;
        let ms = (position_secs.min(86_400.0) * 1000.0).round() as i64;
        let arg = ms.to_string();
        run_osascript(&self.executor, script, &[&arg], SCRIPT_TIMEOUT).map(|_| ())
    }

    fn fetch_local_lyrics(&self) -> Result<Option<String>, MusicBridgeError> {
        if !self.is_music_running() {
            return Ok(None);
        }
        let script = r#"
if application "Music" is not running then
    return ""
end if
tell application "Music"
    if player state is stopped then
        return ""
    end if
    try
        return lyrics of current track as string
    end try
    return ""
end tell
"#;
        let stdout = run_osascript(&self.executor, script, &[], SCRIPT_TIMEOUT)?;
        let trimmed = stdout.trim();
        if trimmed.is_empty() || trimmed == "missing value" {
            return Ok(None);
        }
        let mut end = trimmed.len().min(MAX_LOCAL_LYRICS_BYTES);
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        Ok(Some(trimmed[..end].to_owned()))
    }

    fn fetch_playlists(&self) -> Result<PlaylistSnapshot, MusicBridgeError> {
        if !self.is_music_running() {
            return Ok(PlaylistSnapshot::default());
        }
        let script = r#"
if application "Music" is not running then
    return "not_running"
end if
tell application "Music"
    set secSep to character id 29
    set rowSep to character id 30
    set fldSep to character id 31
    set curName to ""
    set curPid to ""
    try
        set curName to name of current playlist as string
    end try
    try
        set curPid to persistent ID of current track as string
    end try
    set trkOut to ""
    try
        set cp to current playlist
        set totalTrks to count of tracks of cp
        if totalTrks > 0 then
            set startIdx to 1
            try
                set curIdx to index of current track
                if curIdx > 10 then
                    set startIdx to curIdx - 10
                end if
            end try
            set endIdx to startIdx + 39
            if endIdx > totalTrks then
                set endIdx to totalTrks
            end if
            repeat with i from startIdx to endIdx
                set trk to track i of cp
                set tPid to ""
                set tName to ""
                set tArtist to ""
                set tDur to "0"
                try
                    set tPid to persistent ID of trk as string
                end try
                try
                    set tName to name of trk as string
                end try
                try
                    set tArtist to artist of trk as string
                end try
                try
                    set tDur to (duration of trk) as string
                end try
                set rowStr to (i as string) & fldSep & tPid & fldSep & tName & fldSep & tArtist & fldSep & tDur
                if trkOut is "" then
                    set trkOut to rowStr
                else
                    set trkOut to trkOut & rowSep & rowStr
                end if
            end repeat
        end if
    end try
    if trkOut is "" and player state is not stopped then
        try
            set ct to current track
            set ctName to name of ct as string
            set ctArtist to ""
            set ctDur to "0"
            try
                set ctArtist to artist of ct as string
            end try
            try
                set ctDur to (duration of ct) as string
            end try
            if ctName is not "" then
                set trkOut to "1" & fldSep & curPid & fldSep & ctName & fldSep & ctArtist & fldSep & ctDur
            end if
        end try
    end if
    set plOut to ""
    try
        set uPlaylists to user playlists
        set uCount to count of uPlaylists
        set collected to 0
        repeat with j from 1 to uCount
            if collected >= 24 then
                exit repeat
            end if
            set pl to item j of uPlaylists
            set isPlayable to true
            try
                if special kind of pl is not none then
                    set isPlayable to false
                end if
            end try
            try
                if class of pl is folder playlist then
                    set isPlayable to false
                end if
            end try
            if isPlayable then
                set pPid to ""
                set pName to ""
                set pCnt to "0"
                try
                    set pPid to persistent ID of pl as string
                end try
                try
                    set pName to name of pl as string
                end try
                try
                    set pCnt to (count of tracks of pl) as string
                end try
                if pPid is not "" and pName is not "" then
                    set collected to collected + 1
                    set pRow to pPid & fldSep & pName & fldSep & pCnt
                    if plOut is "" then
                        set plOut to pRow
                    else
                        set plOut to plOut & rowSep & pRow
                    end if
                end if
            end if
        end repeat
    end try
    return curName & fldSep & curPid & secSep & trkOut & secSep & plOut
end tell
"#;
        let stdout = run_osascript(&self.executor, script, &[], SCRIPT_TIMEOUT)?;
        Ok(parse_applescript_playlists(&stdout))
    }

    fn play_target(&self, target: PlayTarget) -> Result<(), MusicBridgeError> {
        if !self.is_music_running() {
            return Ok(());
        }
        match target {
            PlayTarget::CurrentPlaylistTrack {
                index,
                persistent_id,
            } => {
                let script = r#"
on run argv
    set targetPid to item 1 of argv
    set targetIdx to (item 2 of argv) as integer
    tell application "Music"
        if targetPid is not "" then
            try
                play (first track of current playlist whose persistent ID is targetPid)
                return
            end try
        end if
        try
            play (track targetIdx of current playlist)
        on error
            if player state is not playing then
                play
            end if
        end try
    end tell
end run
"#;
                let idx_str = index.to_string();
                run_osascript(
                    &self.executor,
                    script,
                    &[&persistent_id, &idx_str],
                    SCRIPT_TIMEOUT,
                )
                .map(|_| ())
            }
            PlayTarget::UserPlaylist { persistent_id } => {
                let script = r#"
on run argv
    set targetPid to item 1 of argv
    tell application "Music"
        play (first user playlist whose persistent ID is targetPid)
    end tell
end run
"#;
                run_osascript(&self.executor, script, &[&persistent_id], SCRIPT_TIMEOUT).map(|_| ())
            }
        }
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run_osascript(
    executor: &BackgroundExecutor,
    script: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<String, MusicBridgeError> {
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args(["-e", script]);
    cmd.args(args);
    let output = run_command_with_timeout(executor, cmd, timeout)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_automation_denied(&stderr) {
            return Err(MusicBridgeError::PermissionDenied);
        }
        return Err(MusicBridgeError::CommandFailed(stderr.trim().to_owned()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_command_with_timeout(
    executor: &BackgroundExecutor,
    mut cmd: Command,
    timeout: Duration,
) -> Result<std::process::Output, MusicBridgeError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|err| MusicBridgeError::CommandFailed(err.to_string()))?;
    let timer = executor.timer(timeout);
    smol::block_on(async move {
        let output_fut = child.output().fuse();
        let timer_fut = timer.fuse();
        futures::pin_mut!(output_fut, timer_fut);
        futures::select_biased! {
            result = output_fut => {
                result.map_err(|err| MusicBridgeError::CommandFailed(err.to_string()))
            }
            _ = timer_fut => Err(MusicBridgeError::Timeout),
        }
    })
}

#[cfg(target_os = "macos")]
mod macos_notifications {
    use std::{
        ffi::{CStr, c_char, c_void},
        ptr,
    };

    use futures::channel::mpsc;

    use crate::apple_music::state::{MAX_METADATA_BYTES, RawNotificationPayload, clamp_metadata};

    type CFNotificationCenterRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFTypeID = usize;
    type CFIndex = isize;
    type CFNotificationSuspensionBehavior = isize;
    type CFNotificationCallback = unsafe extern "C" fn(
        center: CFNotificationCenterRef,
        observer: *mut c_void,
        name: CFStringRef,
        object: *const c_void,
        user_info: CFDictionaryRef,
    );

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_FLOAT64_TYPE: CFIndex = 6;
    const K_CF_NOTIFICATION_DELIVER_IMMEDIATELY: CFNotificationSuspensionBehavior = 4;
    const MUSIC_NOTIFICATION_NAME: &str = "com.apple.Music.playerInfo";

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFNotificationCenterGetDistributedCenter() -> CFNotificationCenterRef;
        fn CFNotificationCenterAddObserver(
            center: CFNotificationCenterRef,
            observer: *const c_void,
            call_back: CFNotificationCallback,
            name: CFStringRef,
            object: *const c_void,
            suspension_behavior: CFNotificationSuspensionBehavior,
        );
        fn CFNotificationCenterRemoveEveryObserver(
            center: CFNotificationCenterRef,
            observer: *const c_void,
        );
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFRelease(cf: CFTypeRef);
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFNumberGetTypeID() -> CFTypeID;
        fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFNumberGetValue(number: CFTypeRef, the_type: CFIndex, value_ptr: *mut c_void) -> u8;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    }

    struct OwnedCfString(CFStringRef);

    impl OwnedCfString {
        fn from_str(s: &str) -> Option<Self> {
            let len = CFIndex::try_from(s.len()).ok()?;
            // SAFETY: `s` points to `len` valid UTF-8 bytes for the duration of this call;
            // `CFStringCreateWithBytes` copies the bytes into an owned `CFStringRef`.
            let cf = unsafe {
                CFStringCreateWithBytes(ptr::null(), s.as_ptr(), len, K_CF_STRING_ENCODING_UTF8, 0)
            };
            (!cf.is_null()).then_some(Self(cf))
        }
    }

    impl Drop for OwnedCfString {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an owned non-null `CFStringRef` created in `from_str`.
            unsafe { CFRelease(self.0) };
        }
    }

    pub(super) struct DistributedMusicObserver {
        observer: *mut mpsc::UnboundedSender<RawNotificationPayload>,
    }

    // SAFETY: `DistributedMusicObserver` is created and dropped on the GPUI main thread
    // (or unregisters via `CFNotificationCenterRemoveEveryObserver` before freeing `observer`).
    unsafe impl Send for DistributedMusicObserver {}

    impl Drop for DistributedMusicObserver {
        fn drop(&mut self) {
            // SAFETY: Removing all observers before calling `Box::from_raw` guarantees
            // CoreFoundation will not invoke `music_notification_callback` with `self.observer`
            // after it is reclaimed.
            unsafe {
                let center = CFNotificationCenterGetDistributedCenter();
                if !center.is_null() {
                    CFNotificationCenterRemoveEveryObserver(center, self.observer as *const c_void);
                }
                drop(Box::from_raw(self.observer));
            }
        }
    }

    pub(super) fn subscribe_music_notifications() -> Option<(
        DistributedMusicObserver,
        mpsc::UnboundedReceiver<RawNotificationPayload>,
    )> {
        let name = OwnedCfString::from_str(MUSIC_NOTIFICATION_NAME)?;
        // SAFETY: `CFNotificationCenterGetDistributedCenter` returns the singleton distributed
        // notification center or null.
        let center = unsafe { CFNotificationCenterGetDistributedCenter() };
        if center.is_null() {
            return None;
        }
        let (tx, rx) = mpsc::unbounded();
        let observer = Box::into_raw(Box::new(tx));
        // SAFETY: `observer` remains alive until `DistributedMusicObserver::drop` unregisters it;
        // `name.0` is a valid non-null `CFStringRef` copied/retained by CoreFoundation.
        unsafe {
            CFNotificationCenterAddObserver(
                center,
                observer as *const c_void,
                music_notification_callback,
                name.0,
                ptr::null(),
                K_CF_NOTIFICATION_DELIVER_IMMEDIATELY,
            );
        }
        Some((DistributedMusicObserver { observer }, rx))
    }

    unsafe extern "C" fn music_notification_callback(
        _center: CFNotificationCenterRef,
        observer: *mut c_void,
        _name: CFStringRef,
        _object: *const c_void,
        user_info: CFDictionaryRef,
    ) {
        if observer.is_null() || user_info.is_null() {
            return;
        }
        // SAFETY: `observer` is a valid `Box<UnboundedSender<RawNotificationPayload>>`
        // while this callback is registered.
        let sender = unsafe { &*(observer as *const mpsc::UnboundedSender<RawNotificationPayload>) };
        let Some(player_state) = dict_string(user_info, "Player State") else {
            return;
        };
        let payload = RawNotificationPayload {
            player_state,
            name: dict_string(user_info, "Name"),
            artist: dict_string(user_info, "Artist"),
            album: dict_string(user_info, "Album"),
            duration_ms: dict_f64(user_info, "Total Time"),
        };
        let _ = sender.unbounded_send(payload);
    }

    fn dict_string(dict: CFDictionaryRef, key: &str) -> Option<String> {
        let key_cf = OwnedCfString::from_str(key)?;
        // SAFETY: `dict` is verified non-null by the caller and `key_cf.0` is a valid `CFStringRef`.
        let value = unsafe { CFDictionaryGetValue(dict, key_cf.0) };
        if value.is_null() {
            return None;
        }
        // SAFETY: `value` is non-null; `CFGetTypeID` verifies it is a `CFString` before calling string APIs.
        if unsafe { CFGetTypeID(value) != CFStringGetTypeID() } {
            return None;
        }
        // SAFETY: `value` is a verified `CFStringRef`.
        let len = unsafe { CFStringGetLength(value) };
        if len <= 0 {
            return Some(String::new());
        }
        // SAFETY: `value` is a verified `CFStringRef`.
        let max_bytes = unsafe { CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) };
        let cap = (max_bytes + 1).clamp(1, (MAX_METADATA_BYTES * 4 + 1) as CFIndex) as usize;
        let mut buf = vec![0u8; cap];
        // SAFETY: `buf` is writable for `cap` bytes and `CFStringGetCString` NUL-terminates on success.
        let ok = unsafe {
            CFStringGetCString(
                value,
                buf.as_mut_ptr().cast::<c_char>(),
                cap as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        // SAFETY: `CFStringGetCString` returned non-zero, guaranteeing a NUL byte within `buf`.
        let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) };
        Some(clamp_metadata(&cstr.to_string_lossy()))
    }

    fn dict_f64(dict: CFDictionaryRef, key: &str) -> Option<f64> {
        let key_cf = OwnedCfString::from_str(key)?;
        // SAFETY: `dict` is non-null and `key_cf.0` is a valid `CFStringRef`.
        let value = unsafe { CFDictionaryGetValue(dict, key_cf.0) };
        if value.is_null() {
            return None;
        }
        // SAFETY: `value` is non-null; `CFGetTypeID` verifies it is a `CFNumber` before reading `f64`.
        if unsafe { CFGetTypeID(value) != CFNumberGetTypeID() } {
            return None;
        }
        let mut out: f64 = 0.0;
        // SAFETY: `out` is a valid aligned `f64` buffer for `kCFNumberFloat64Type`.
        let ok = unsafe {
            CFNumberGetValue(
                value,
                K_CF_NUMBER_FLOAT64_TYPE,
                (&mut out as *mut f64).cast::<c_void>(),
            )
        };
        (ok != 0 && out.is_finite()).then_some(out)
    }
}
