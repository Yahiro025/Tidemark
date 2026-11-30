//! The system media session, for the Music panel.
//!
//! One read per lazy tick while the Music tab is open, never a subscription: the
//! panel is the only consumer and it is closed most of the time, so a poll that
//! costs nothing while collapsed is cheaper than keeping an event stream alive.
//!
//! WinRT activation needs an apartment. `RoInitialize` is not reachable with the
//! Win32 features this crate pins, but `CoInitializeEx` is the call RoInitialize
//! itself wraps, and it is enough for `RoGetActivationFactory`.

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

/// One paint's worth of the current session. Empty `title` means "nothing is
/// playing", which the panel already renders as its idle card.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The player's own app name, e.g. `Spotify` or `foobar2000`.
    pub source: String,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
}

/// Reads the current session once. `None` when no player has a session or the
/// platform refuses the call.
pub fn read_now_playing() -> Option<NowPlaying> {
    let _com = super::audio::ComScope::enter();
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .ok()?
        .join()
        .ok()?;
    let session = manager.GetCurrentSession().ok()?;

    let source = session
        .SourceAppUserModelId()
        .map(|id| friendly_source(&id.to_string_lossy()))
        .unwrap_or_default();

    let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = properties.Title().map(|text| text.to_string_lossy()).ok()?;
    if title.is_empty() {
        return None;
    }
    let artist = properties
        .Artist()
        .map(|text| text.to_string_lossy())
        .unwrap_or_default();
    let album = properties
        .AlbumTitle()
        .map(|text| text.to_string_lossy())
        .unwrap_or_default();

    let playing = session
        .GetPlaybackInfo()
        .ok()
        .and_then(|info| info.PlaybackStatus().ok())
        .is_some_and(|status| {
            status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
        });

    let (position_ms, duration_ms) = session
        .GetTimelineProperties()
        .map(|timeline| {
            let position = timeline.Position().map(|span| span.Duration).unwrap_or(0);
            let end = timeline.EndTime().map(|span| span.Duration).unwrap_or(0);
            (
                (position.max(0) / 10_000) as u64,
                (end.max(0) / 10_000) as u64,
            )
        })
        .unwrap_or((0, 0));

    Some(NowPlaying {
        title,
        artist,
        album,
        source,
        playing,
        position_ms,
        duration_ms,
    })
}

/// `SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify` paints as `Spotify`.
///
/// The touch task keeps the source a string so a player nobody has seen before
/// is still labelled correctly instead of falling back to "Now playing".
pub fn friendly_source(app_id: &str) -> String {
    let stem = app_id.split('!').next().unwrap_or(app_id);
    let stem = stem.split('_').next().unwrap_or(stem);
    let last = stem.rsplit('.').next().unwrap_or(stem);
    if last.is_empty() {
        stem.to_string()
    } else {
        last.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_labels_strip_the_package_identity() {
        assert_eq!(
            friendly_source("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "SpotifyMusic"
        );
        assert_eq!(friendly_source("foobar2000"), "foobar2000");
        assert_eq!(
            friendly_source("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"),
            "ZuneMusic"
        );
        assert_eq!(friendly_source(""), "");
    }
}
