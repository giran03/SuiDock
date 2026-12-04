//! Now-playing information from any app that uses Windows media controls
//! (Spotify, Apple Music, browsers, ...), plus transport commands.

use std::sync::OnceLock;
use std::sync::Mutex;

use windows::core::Result;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;

use crate::events::{post, Event, MediaInfo};

static MANAGER: OnceLock<Manager> = OnceLock::new();
static SUBSCRIBED: Mutex<Option<(Session, [i64; 3])>> = Mutex::new(None);
static LAST_ART_KEY: Mutex<u64> = Mutex::new(0);
const ART_MAX_PX: u32 = 128;
/// A player's word for a title or the like is cut here: it is laid out every frame.
const TEXT_MAX: usize = 300;
const GENRES_MAX: u32 = 8;
/// No cover art needs more; the size is whatever the player says.
const ART_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Timeline updates within this much of where playback should be are not worth a redraw.
const POSITION_SLACK_MS: u64 = 1500;

/// Title, artist, album and player of the current track, read only when the track changes.
#[derive(Clone)]
struct Track {
    title: String,
    artist: String,
    album: String,
    album_artist: String,
    track_number: u32,
    track_count: u32,
    genres: Vec<String>,
    subtitle: String,
    app_id: String,
}

static TRACK: Mutex<Option<Track>> = Mutex::new(None);
static LAST_POSTED: Mutex<Option<(MediaInfo, std::time::Instant)>> = Mutex::new(None);
/// Player chosen with the source toggle; None follows the session Windows considers current.
static PINNED: Mutex<Option<(SourceKey, std::time::Instant)>> = Mutex::new(None);
/// Player remembered from the last pick; chosen again whenever its session (re)appears.
static PREFERRED: Mutex<String> = Mutex::new(String::new());
/// Players open at the last check, to notice the remembered one coming back.
static KNOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// A fresh pick survives Windows switching its current session for this long.
const PIN_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// A player's AppUserModelID plus which of its sessions this is, since one browser can hold several.
type SourceKey = (String, usize);

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    Seek(u64),
    NextSource,
}

/// Forgets the remembered player, so the next one Windows considers current is followed.
#[allow(dead_code)]
pub fn forget_preferred() {
    PREFERRED.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub fn start(preferred: String) {
    *PREFERRED.lock().unwrap_or_else(|e| e.into_inner()) = preferred;
    std::thread::spawn(|| {
        if let Err(e) = run() {
            crate::log(&format!("media controls unavailable: {e}"));
        }
    });
}

fn run() -> Result<()> {
    let manager = Manager::RequestAsync()?.get()?;
    manager.CurrentSessionChanged(&TypedEventHandler::new(|_, _| {
        // Something else started playing: follow it rather than an earlier pick.
        let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
        if pinned.as_ref().is_some_and(|(_, at)| at.elapsed() > PIN_GRACE) {
            *pinned = None;
        }
        drop(pinned);
        resubscribe();
        Ok(())
    }))?;
    manager.SessionsChanged(&TypedEventHandler::new(|_, _| {
        adopt_preferred();
        resubscribe();
        Ok(())
    }))?;
    let _ = MANAGER.set(manager);
    adopt_preferred();
    resubscribe();
    Ok(())
}

fn sessions() -> Vec<Session> {
    let Some(list) = MANAGER.get().and_then(|m| m.GetSessions().ok()) else { return Vec::new() };
    (0..list.Size().unwrap_or(0)).filter_map(|i| list.GetAt(i).ok()).collect()
}

fn source_keys(sessions: &[Session]) -> Vec<SourceKey> {
    let ids: Vec<String> = sessions.iter().map(|s| s.SourceAppUserModelId().map(|id| id.to_string()).unwrap_or_default()).collect();
    ids.iter().enumerate().map(|(i, id)| (id.clone(), ids[..i].iter().filter(|other| *other == id).count())).collect()
}

/// The player picked with the toggle while it stays open, otherwise the one Windows considers current.
fn active_session() -> Option<Session> {
    let manager = MANAGER.get()?;
    let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((key, _)) = pinned.clone() {
        let all = sessions();
        match source_keys(&all).iter().position(|k| *k == key) {
            Some(i) => return all.into_iter().nth(i),
            None => *pinned = None,
        }
    }
    drop(pinned);
    manager.GetCurrentSession().ok()
}

/// The source after `current`, wrapping around; None when there is nothing to switch to.
fn next_source(keys: &[SourceKey], current: Option<&SourceKey>) -> Option<SourceKey> {
    if keys.len() < 2 {
        return None;
    }
    let next = current.and_then(|c| keys.iter().position(|k| k == c)).map_or(0, |i| (i + 1) % keys.len());
    Some(keys[next].clone())
}

fn cycle_source() {
    let all = sessions();
    let keys = source_keys(&all);
    let pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner()).clone().map(|(k, _)| k);
    let current = pinned.or_else(|| {
        // Windows may hand back a new object for the same session, so fall back to its player id.
        let s = active_session()?;
        let id = s.SourceAppUserModelId().map(|id| id.to_string()).unwrap_or_default();
        let i = all.iter().position(|o| *o == s).or_else(|| keys.iter().position(|k| k.0 == id))?;
        Some(keys[i].clone())
    });
    // Skip players with no track loaded (an idle browser tab), which would leave nothing to show.
    let mut candidate = current;
    for _ in 0..keys.len() {
        let Some(next) = next_source(&keys, candidate.as_ref()) else { return };
        let i = keys.iter().position(|k| *k == next).unwrap_or(0);
        if has_track(&all[i]) {
            *PREFERRED.lock().unwrap_or_else(|e| e.into_inner()) = next.0.clone();
            post(Event::PlayerPicked(next.0.clone()));
            pin(next);
            resubscribe();
            return;
        }
        candidate = Some(next);
    }
}

fn pin(key: SourceKey) {
    *PINNED.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, std::time::Instant::now()));
}

/// A live session handle keeps a menu selection tied to its player even if the list changes.
#[allow(dead_code)]
pub struct SourceChoice {
    pub label: String,
    pub selected: bool,
    session: Session,
}

#[allow(dead_code)]
pub fn source_choices() -> Vec<SourceChoice> {
    let all = sessions();
    let keys = source_keys(&all);
    let active = active_session();
    all.iter().zip(&keys).map(|(session, key)| {
        let name = source_name(&key.0);
        let label = if keys.iter().filter(|other| other.0 == key.0).count() > 1 {
            format!("{name} (session {})", key.1 + 1)
        } else { name };
        SourceChoice { label, selected: active.as_ref() == Some(session), session: session.clone() }
    }).collect()
}

#[allow(dead_code)]
pub fn select_source(choice: SourceChoice) {
    std::thread::spawn(move || {
        let all = sessions();
        // A player closed while its menu was open: leave the current selection alone.
        let Some(index) = all.iter().position(|session| *session == choice.session) else { return };
        let key = source_keys(&all)[index].clone();
        *PREFERRED.lock().unwrap_or_else(|e| e.into_inner()) = key.0.clone();
        post(Event::PlayerPicked(key.0.clone()));
        pin(key);
        resubscribe();
    });
}

/// Picks the remembered player when its session appears: at startup, or when the app reopens.
fn adopt_preferred() {
    let ids: Vec<String> = source_keys(&sessions()).into_iter().map(|k| k.0).collect();
    let preferred = PREFERRED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let appeared = !preferred.is_empty() && ids.contains(&preferred) && !known.contains(&preferred);
    *known = ids;
    drop(known);
    if appeared {
        pin((preferred, 0));
    }
}

fn has_track(session: &Session) -> bool {
    session.TryGetMediaPropertiesAsync().and_then(|op| op.get()).and_then(|p| p.Title()).is_ok_and(|t| !t.is_empty())
}

fn resubscribe() {
    let current = active_session();
    let mut sub = SUBSCRIBED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((old, tokens)) = sub.take() {
        let _ = old.RemoveMediaPropertiesChanged(tokens[0]);
        let _ = old.RemovePlaybackInfoChanged(tokens[1]);
        let _ = old.RemoveTimelinePropertiesChanged(tokens[2]);
    }
    if let Some(session) = current {
        let t0 = session.MediaPropertiesChanged(&TypedEventHandler::new(|_, _| {
            refresh(true);
            Ok(())
        }));
        let t1 = session.PlaybackInfoChanged(&TypedEventHandler::new(|_, _| {
            refresh(false);
            Ok(())
        }));
        let t2 = session.TimelinePropertiesChanged(&TypedEventHandler::new(|_, _| {
            refresh(false);
            Ok(())
        }));
        if let (Ok(a), Ok(b), Ok(c)) = (t0, t1, t2) {
            *sub = Some((session, [a, b, c]));
        }
    }
    drop(sub);
    refresh(true);
}

fn filetime_now() -> i64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

fn clip(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(TEXT_MAX) {
        text.truncate(end);
    }
    text
}

fn track(session: &Session, reload: bool) -> Result<Track> {
    let mut cached = TRACK.lock().unwrap_or_else(|e| e.into_inner());
    if let (false, Some(t)) = (reload, cached.as_ref()) {
        return Ok(t.clone());
    }
    let props = session.TryGetMediaPropertiesAsync()?.get()?;
    let t = Track {
        title: clip(props.Title()?.to_string()),
        artist: clip(props.Artist()?.to_string()),
        album: props.AlbumTitle().map(|s| clip(s.to_string())).unwrap_or_default(),
        album_artist: props.AlbumArtist().map(|s| clip(s.to_string())).unwrap_or_default(),
        track_number: props.TrackNumber().unwrap_or(0).max(0) as u32,
        track_count: props.AlbumTrackCount().unwrap_or(0).max(0) as u32,
        genres: props.Genres().map(|g| (0..g.Size().unwrap_or(0).min(GENRES_MAX)).filter_map(|i| g.GetAt(i).ok()).map(|s| clip(s.to_string())).collect()).unwrap_or_default(),
        subtitle: props.Subtitle().map(|s| clip(s.to_string())).unwrap_or_default(),
        app_id: session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default(),
    };
    *cached = Some(t.clone());
    Ok(t)
}

fn snapshot(session: &Session, reload: bool) -> Result<MediaInfo> {
    let t = track(session, reload)?;
    let playback = session.GetPlaybackInfo()?;
    let timeline = session.GetTimelineProperties()?;
    let playing = playback.PlaybackStatus()? == Status::Playing;
    let duration_ms = (timeline.EndTime()?.Duration / 10_000).max(0) as u64;
    let mut position = timeline.Position()?.Duration;
    if playing {
        // Position is reported as of LastUpdatedTime; move it forward to now.
        let updated = timeline.LastUpdatedTime()?.UniversalTime;
        if updated > 0 {
            position = position.saturating_add((filetime_now().saturating_sub(updated)).max(0));
        }
    }
    let position_ms = ((position / 10_000).max(0) as u64).min(duration_ms.max(1));
    Ok(MediaInfo {
        kind: match playback.PlaybackType().and_then(|v| v.Value()).ok() {
            Some(windows::Media::MediaPlaybackType::Music) => crate::events::MediaKind::Music,
            Some(windows::Media::MediaPlaybackType::Video) => crate::events::MediaKind::Video,
            _ => crate::events::MediaKind::Unknown,
        },
        title: t.title,
        artist: t.artist,
        album: t.album,
        album_artist: t.album_artist,
        track_number: t.track_number,
        track_count: t.track_count,
        genres: t.genres,
        subtitle: t.subtitle,
        app_id: t.app_id,
        playing,
        position_ms,
        duration_ms,
        sources: sessions().len(),
    })
}

fn read_thumbnail(session: &Session) -> Result<Vec<u8>> {
    let props = session.TryGetMediaPropertiesAsync()?.get()?;
    let stream = props.Thumbnail()?.OpenReadAsync()?.get()?;
    let size = stream.Size()?;
    if size > ART_MAX_BYTES {
        return Ok(Vec::new());
    }
    let size = size as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.get()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

fn refresh(with_art: bool) {
    let Some(session) = active_session() else {
        post_nothing_playing();
        return;
    };
    match snapshot(&session, with_art) {
        Ok(info) if !info.title.is_empty() => {
            let key = info.track_key();
            if worth_posting(&info) {
                post(Event::Media(Some(info)));
            }
            let mut last = LAST_ART_KEY.lock().unwrap_or_else(|e| e.into_inner());
            if with_art || *last != key {
                *last = key;
                drop(last);
                // Some players publish the artwork a moment after the title.
                let bytes = read_thumbnail(&session).ok().filter(|b| !b.is_empty());
                // Decode here, not on the UI thread, so a track change never stalls an animation.
                let art = bytes.and_then(|b| crate::render::image::decode(&b, ART_MAX_PX));
                // Read once per track, here, for the music pulse.
                let colors = art.as_ref().map(crate::render::palette::cover_colors).unwrap_or_default();
                post(Event::Artwork { key, art, colors });
            }
        }
        _ => post_nothing_playing(),
    }
}

/// Tells the UI nothing is playing and forgets what was last sent, so the same track
/// coming back (identical info, same position) is not mistaken for "no change" and dropped.
fn post_nothing_playing() {
    *LAST_POSTED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *LAST_ART_KEY.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    *TRACK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    post(Event::Media(None));
}

/// Skips updates that only confirm where playback already is, so steady playback costs no redraws.
fn worth_posting(info: &MediaInfo) -> bool {
    let mut last = LAST_POSTED.lock().unwrap_or_else(|e| e.into_inner());
    let unchanged = last.as_ref().is_some_and(|(prev, at)| {
        let expected = prev.position_ms + if prev.playing { at.elapsed().as_millis() as u64 } else { 0 };
        let same_track = MediaInfo { position_ms: 0, ..prev.clone() } == MediaInfo { position_ms: 0, ..info.clone() };
        same_track && info.position_ms.abs_diff(expected) < POSITION_SLACK_MS
    });
    if !unchanged {
        *last = Some((info.clone(), std::time::Instant::now()));
    }
    !unchanged
}

pub fn command(cmd: Command) {
    std::thread::spawn(move || {
        if let Command::NextSource = cmd {
            cycle_source();
            return;
        }
        let Some(session) = active_session() else { return };
        let result = match cmd {
            Command::NextSource => return,
            Command::PlayPause => session.TryTogglePlayPauseAsync().and_then(|op| op.get()),
            Command::Next => session.TrySkipNextAsync().and_then(|op| op.get()),
            Command::Previous => session.TrySkipPreviousAsync().and_then(|op| op.get()),
            Command::Seek(ms) => session.TryChangePlaybackPositionAsync(ms as i64 * 10_000).and_then(|op| op.get()),
        };
        if let Err(e) = result {
            crate::log(&format!("media command {cmd:?} failed: {e}"));
        }
        refresh(false);
    });
}

/// Friendly player name from an AppUserModelID such as "Spotify.exe" or "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic".
pub fn source_name(app_id: &str) -> String {
    let lower = app_id.to_ascii_lowercase();
    let known = [
        ("spotify", "Spotify"),
        ("applemusic", "Apple Music"),
        ("zunemusic", "Media Player"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("opera", "Opera"),
        ("brave", "Brave"),
        ("vlc", "VLC"),
        ("foobar", "foobar2000"),
        ("tidal", "TIDAL"),
        ("deezer", "Deezer"),
        ("youtube", "YouTube Music"),
    ];
    for (needle, name) in known {
        if lower.contains(needle) {
            return name.to_string();
        }
    }
    let base = app_id.rsplit(['!', '\\', '/']).next().unwrap_or(app_id);
    base.trim_end_matches(".exe").to_string()
}

#[cfg(test)]
mod tests {
    use super::{clip, next_source, source_name, SourceKey, TEXT_MAX};

    #[test]
    fn long_words_from_a_player_are_cut_between_characters() {
        assert_eq!(clip("短".repeat(TEXT_MAX + 5)).chars().count(), TEXT_MAX);
        assert_eq!(clip("Song".into()), "Song");
    }

    fn key(id: &str, n: usize) -> SourceKey {
        (id.to_string(), n)
    }

    #[test]
    fn next_source_wraps_and_needs_two_players() {
        let keys = [key("Spotify.exe", 0), key("Chrome", 0), key("Chrome", 1)];
        assert_eq!(next_source(&keys, Some(&keys[0])), Some(key("Chrome", 0)));
        assert_eq!(next_source(&keys, Some(&keys[1])), Some(key("Chrome", 1)));
        assert_eq!(next_source(&keys, Some(&keys[2])), Some(key("Spotify.exe", 0)));
        // A player that has since closed starts the cycle from the top.
        assert_eq!(next_source(&keys, Some(&key("vlc.exe", 0))), Some(key("Spotify.exe", 0)));
        assert_eq!(next_source(&keys[..1], Some(&keys[0])), None);
        assert_eq!(next_source(&[], None), None);
    }

    #[test]
    fn friendly_source_names() {
        assert_eq!(source_name("Spotify.exe"), "Spotify");
        assert_eq!(source_name("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App"), "Apple Music");
        assert_eq!(source_name("C:\\Tools\\mpv.exe"), "mpv");
    }
}
