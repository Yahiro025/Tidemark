//! Media session control: transport actions, artwork, and progress.
//!
//! One playback model for every source: the Spotify and YouTube connectors and
//! any Windows SMTC session. A source change is the case that matters most —
//! 3.11 could keep a previous player's artwork and play button on screen — so
//! every field a stale source could leave behind is cleared on that edge.

/// What the transport is doing. A stopped session is not paused: it has no
/// position to resume from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Playing,
    Paused,
}

impl PlaybackStatus {
    pub fn is_playing(self) -> bool {
        matches!(self, PlaybackStatus::Playing)
    }
}

/// Where the audio comes from. A Windows session that has no connector carries
/// its own display name, so two SMTC players never collapse into one card.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MediaSource {
    Spotify,
    Youtube,
    Smtc(String),
}

impl MediaSource {
    /// The label the panel shows, matching 3.11's `source` strings.
    pub fn label(&self) -> String {
        match self {
            MediaSource::Spotify => "Spotify".to_owned(),
            MediaSource::Youtube => "YouTube".to_owned(),
            MediaSource::Smtc(app) => app.clone(),
        }
    }

    /// The connector family, for source-scoped caches. An SMTC session has no
    /// connector facts, so it is its own family rather than a shared bucket.
    pub fn family(&self) -> Option<&'static str> {
        match self {
            MediaSource::Spotify => Some("spotify"),
            MediaSource::Youtube => Some("youtube"),
            MediaSource::Smtc(_) => None,
        }
    }
}

/// Everything the playback model reacts to. Positions arrive as ticks so a
/// paused player's reported position still moves the lyric line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaEvent {
    Play,
    Pause,
    Resume,
    Stop,
    SourceChanged(MediaSource),
    Seek(u64),
    PositionTick(u64),
}

/// The single source of truth for the music panel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaState {
    source: Option<MediaSource>,
    status: PlaybackStatus,
    title: String,
    artist: String,
    album: String,
    artwork: Option<String>,
    position_ms: u64,
    duration_ms: u64,
}

impl MediaState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one event and reports whether anything a view paints changed.
    pub fn apply(&mut self, event: MediaEvent) -> bool {
        let before = self.clone();
        match event {
            // A play with no source yet is not a session; the SMTC poller and
            // the connectors always announce the source first.
            MediaEvent::Play => {
                if self.source.is_some() {
                    self.status = PlaybackStatus::Playing;
                }
            }
            // Pause only acts on a live session. Pausing a stopped player would
            // otherwise resurrect a play button with nothing behind it.
            MediaEvent::Pause => {
                if self.status == PlaybackStatus::Playing {
                    self.status = PlaybackStatus::Paused;
                }
            }
            MediaEvent::Resume => {
                if self.status == PlaybackStatus::Paused {
                    self.status = PlaybackStatus::Playing;
                }
            }
            MediaEvent::Stop => {
                self.status = PlaybackStatus::Stopped;
                self.position_ms = 0;
                // Stopped audio has no artwork to show; a stale cover would keep
                // painting after the player closed.
                self.artwork = None;
            }
            MediaEvent::SourceChanged(source) => {
                if self.source.as_ref() == Some(&source) {
                    return false;
                }
                // Everything bound to the old source goes with it: artwork,
                // metadata, status, and position. No stuck play button.
                self.source = Some(source);
                self.status = PlaybackStatus::Stopped;
                self.title.clear();
                self.artist.clear();
                self.album.clear();
                self.artwork = None;
                self.position_ms = 0;
                self.duration_ms = 0;
            }
            MediaEvent::Seek(position_ms) => self.position_ms = self.clamp(position_ms),
            MediaEvent::PositionTick(position_ms) => {
                self.position_ms = self.clamp(position_ms);
            }
        }
        before != *self
    }

    /// Sets the metadata one snapshot carries. Source binding is separate so a
    /// late snapshot for an old source cannot overwrite the new source's card.
    pub fn set_now_playing(&mut self, title: &str, artist: &str, album: &str) -> bool {
        let before = self.clone();
        self.title = title.to_owned();
        self.artist = artist.to_owned();
        self.album = album.to_owned();
        before != *self
    }

    pub fn set_artwork(&mut self, artwork: Option<String>) -> bool {
        let before = self.clone();
        self.artwork = artwork;
        before != *self
    }

    pub fn set_duration(&mut self, duration_ms: u64) -> bool {
        let before = self.clone();
        self.duration_ms = duration_ms;
        self.position_ms = self.clamp(self.position_ms);
        before != *self
    }

    /// A segment that ends before the track does is not a new track, so this
    /// only clears the fields the new segment actually replaces.
    pub fn clear_metadata(&mut self) -> bool {
        let before = self.clone();
        self.title.clear();
        self.artist.clear();
        self.album.clear();
        self.artwork = None;
        self.duration_ms = 0;
        self.position_ms = 0;
        before != *self
    }

    pub fn source(&self) -> Option<&MediaSource> {
        self.source.as_ref()
    }

    pub fn status(&self) -> PlaybackStatus {
        self.status
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn artist(&self) -> &str {
        &self.artist
    }

    pub fn album(&self) -> &str {
        &self.album
    }

    pub fn artwork(&self) -> Option<&str> {
        self.artwork.as_deref()
    }

    pub fn position_ms(&self) -> u64 {
        self.position_ms
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// A player that reports no length cannot be clamped, so the position is
    /// the raw reading.
    fn clamp(&self, position_ms: u64) -> u64 {
        if self.duration_ms > 0 {
            position_ms.min(self.duration_ms)
        } else {
            position_ms
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_state_machine_handles_pause_resume_stop_source_change() {
        let mut state = MediaState::new();

        // No source yet: a stray play cannot invent a session.
        assert!(!state.apply(MediaEvent::Play));
        assert_eq!(state.status(), PlaybackStatus::Stopped);

        // A connector announces its source, then playback starts.
        assert!(state.apply(MediaEvent::SourceChanged(MediaSource::Spotify)));
        assert!(state.apply(MediaEvent::Play));
        assert_eq!(state.status(), PlaybackStatus::Playing);
        assert!(state.status().is_playing());

        assert!(state.set_now_playing("Track A", "Artist", "Album"));
        assert!(state.set_artwork(Some("art://a".to_owned())));
        assert!(state.set_duration(200_000));
        assert!(state.apply(MediaEvent::PositionTick(61_250)));
        assert_eq!(state.position_ms(), 61_250);
        assert_eq!(state.duration_ms(), 200_000);

        // Pause is idempotent, and resume only comes back from pause.
        assert!(state.apply(MediaEvent::Pause));
        assert_eq!(state.status(), PlaybackStatus::Paused);
        assert!(!state.apply(MediaEvent::Pause));
        assert!(state.apply(MediaEvent::Resume), "resume from pause moves");
        assert_eq!(state.status(), PlaybackStatus::Playing);
        assert!(
            !state.apply(MediaEvent::Resume),
            "resume while playing is a no-op"
        );

        // Seeking and ticking clamp to the track length.
        assert!(state.apply(MediaEvent::Seek(999_999)));
        assert_eq!(state.position_ms(), 200_000);
        assert!(state.apply(MediaEvent::PositionTick(0)));

        // Stop clears play state and the cover, and zeroes the position.
        assert!(state.apply(MediaEvent::Stop));
        assert_eq!(state.status(), PlaybackStatus::Stopped);
        assert_eq!(state.position_ms(), 0);
        assert_eq!(state.artwork(), None);
        assert!(
            !state.apply(MediaEvent::Pause),
            "pause cannot revive a stopped player"
        );

        // Source change must not leave the old source's card behind.
        assert!(state.apply(MediaEvent::Play));
        assert!(state.set_artwork(Some("art://spotify".to_owned())));
        assert!(state.apply(MediaEvent::SourceChanged(MediaSource::Smtc(
            "foobar2000".to_owned()
        ))));
        assert_eq!(
            state.source(),
            Some(&MediaSource::Smtc("foobar2000".to_owned()))
        );
        assert_eq!(state.status(), PlaybackStatus::Stopped);
        assert_eq!(state.artwork(), None);
        assert_eq!(state.title(), "");
        assert_eq!(state.artist(), "");
        assert_eq!(state.album(), "");
        assert_eq!(state.position_ms(), 0);
        assert_eq!(state.duration_ms(), 0);
        assert_eq!(
            state.source().map(MediaSource::label),
            Some("foobar2000".to_owned())
        );

        // Re-announcing the same source is not a change, so it keeps state.
        assert!(state.apply(MediaEvent::Play));
        assert!(!state.apply(MediaEvent::SourceChanged(MediaSource::Smtc(
            "foobar2000".to_owned()
        ))));
        assert_eq!(state.status(), PlaybackStatus::Playing);

        // A connector source keeps its family so caches can scope to it.
        assert_eq!(MediaSource::Spotify.family(), Some("spotify"));
        assert_eq!(MediaSource::Youtube.family(), Some("youtube"));
        assert_eq!(MediaSource::Smtc("foobar2000".to_owned()).family(), None);
    }
}
