//! Lyrics fetch and cache, including the local synchronized-lyrics store.
//!
//! The sheet shapes mirror `bloom/src/media/lyrics.ts`, so a connector payload
//! parses into the same model the 3.11 renderer used. The cache is keyed by the
//! full track identity, never by title: two players can hold tracks that share
//! a title, and a title-only key would paint one track's words over the other.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// One line, in milliseconds from the start of the track. The connector wire
/// key is `t`; the field name says what the unit is.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct LyricLine {
    #[serde(rename = "t")]
    pub t_ms: u64,
    pub text: String,
}

/// One track's sheet. `track_id` is the connector's own identity for the track,
/// so a late reply for a skipped track can never land on the next one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct LyricSheet {
    pub track_id: String,
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub lines: Vec<LyricLine>,
}

/// The only safe cache key. A title is display text, not an identity: the same
/// song can play from two sources, and the same source can hold two different
/// tracks that share a title.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrackIdentity {
    pub source: String,
    pub session: String,
    pub track_id: String,
}

impl TrackIdentity {
    pub fn new(
        source: impl Into<String>,
        session: impl Into<String>,
        track_id: impl Into<String>,
    ) -> Self {
        Self {
            source: source.into(),
            session: session.into(),
            track_id: track_id.into(),
        }
    }
}

/// The line being sung at `position_ms`: the last line whose start has passed.
///
/// Clamps at both ends. Before the first timestamp the first line is current,
/// and past the last timestamp the last line stays current, which is what the
/// 3.11 viewport showed. An empty sheet has no active line at all.
pub fn active_line_index(sheet: &LyricSheet, position_ms: u64) -> Option<usize> {
    let lines = &sheet.lines;
    if lines.is_empty() {
        return None;
    }
    // Binary search because a long sheet ticks several times a second.
    let mut low = 0usize;
    let mut high = lines.len() - 1;
    let mut found = 0usize;
    while low <= high {
        let mid = (low + high) / 2;
        if lines[mid].t_ms <= position_ms {
            found = mid;
            low = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            high = mid - 1;
        }
    }
    Some(found)
}

/// Sheets keyed by identity. Replacing a sheet for the same identity is the
/// only allowed overwrite; a different identity keeps its own row.
#[derive(Debug, Default)]
pub struct LyricsCache {
    sheets: HashMap<TrackIdentity, LyricSheet>,
}

impl LyricsCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether the stored sheet changed, so a view only repaints when
    /// the words actually moved.
    pub fn insert(&mut self, identity: TrackIdentity, sheet: LyricSheet) -> bool {
        match self.sheets.insert(identity, sheet.clone()) {
            Some(previous) => previous != sheet,
            None => true,
        }
    }

    pub fn get(&self, identity: &TrackIdentity) -> Option<&LyricSheet> {
        self.sheets.get(identity)
    }

    pub fn get_for(&self, source: &str, session: &str, track_id: &str) -> Option<&LyricSheet> {
        self.sheets
            .get(&TrackIdentity::new(source, session, track_id))
    }

    /// A disconnected connector cannot answer for its sheets any more, so its
    /// rows go with it rather than serving a stale sheet for a live track.
    pub fn remove_source(&mut self, source: &str) -> usize {
        let before = self.sheets.len();
        self.sheets.retain(|identity, _| identity.source != source);
        before - self.sheets.len()
    }

    pub fn len(&self) -> usize {
        self.sheets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sheets.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lyric_sheet(track_id: &str, lines: &[(u64, &str)]) -> LyricSheet {
        LyricSheet {
            track_id: track_id.to_owned(),
            synced: true,
            lines: lines
                .iter()
                .map(|(t_ms, text)| LyricLine {
                    t_ms: *t_ms,
                    text: (*text).to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn lyrics_line_selection_clamps_at_both_ends() {
        let sheet = lyric_sheet(
            "track-a",
            &[(4_000, "first"), (12_000, "second"), (20_000, "third")],
        );

        // Before the first timestamp the first line is current, not `None`.
        assert_eq!(active_line_index(&sheet, 0), Some(0));
        assert_eq!(active_line_index(&sheet, 3_999), Some(0));
        // Exactly on a timestamp that line becomes current.
        assert_eq!(active_line_index(&sheet, 4_000), Some(0));
        assert_eq!(active_line_index(&sheet, 4_001), Some(0));
        assert_eq!(active_line_index(&sheet, 12_000), Some(1));
        assert_eq!(active_line_index(&sheet, 19_999), Some(1));
        // Past the last timestamp the last line stays current.
        assert_eq!(active_line_index(&sheet, 20_000), Some(2));
        assert_eq!(active_line_index(&sheet, u64::MAX), Some(2));

        // An empty sheet has nothing to point at.
        let empty = lyric_sheet("track-b", &[]);
        assert_eq!(active_line_index(&empty, 0), None);
        assert_eq!(active_line_index(&empty, 10_000), None);
    }

    #[test]
    fn lyrics_cache_is_keyed_by_track_identity() {
        let mut cache = LyricsCache::new();
        // Same title, different source and session: a title key would collide.
        let spotify = TrackIdentity::new("spotify", "session-1", "spotify:track:aaa");
        let youtube = TrackIdentity::new("youtube", "session-2", "yt:track:aaa");
        assert!(
            cache.insert(
                spotify.clone(),
                lyric_sheet("spotify:track:aaa", &[(0, "spotify words")])
            ),
            "a first sheet is always a change"
        );
        assert!(
            cache.insert(
                youtube.clone(),
                lyric_sheet("yt:track:aaa", &[(0, "youtube words")])
            ),
            "a different identity is its own row"
        );
        assert_eq!(cache.len(), 2);

        assert_eq!(
            cache
                .get(&spotify)
                .map(|sheet| sheet.lines[0].text.as_str()),
            Some("spotify words")
        );
        assert_eq!(
            cache
                .get(&youtube)
                .map(|sheet| sheet.lines[0].text.as_str()),
            Some("youtube words")
        );

        // Re-inserting an identical sheet for one identity changes nothing.
        assert!(!cache.insert(
            spotify.clone(),
            lyric_sheet("spotify:track:aaa", &[(0, "spotify words")])
        ));
        assert!(cache.insert(
            spotify.clone(),
            lyric_sheet("spotify:track:aaa", &[(0, "edited words")])
        ));
        assert_eq!(
            cache
                .get_for("spotify", "session-1", "spotify:track:aaa")
                .map(|sheet| sheet.lines[0].text.as_str()),
            Some("edited words")
        );
        assert_eq!(cache.remove_source("spotify"), 1);
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&spotify).is_none());
    }

    #[test]
    fn synced_sheet_fixture_parses_with_wire_timestamps() {
        let raw = include_str!("../../tests/fixtures/media/synced_lyrics.json");
        let sheet: LyricSheet = serde_json::from_str(raw).expect("fixture is a lyric sheet");
        assert_eq!(sheet.track_id, "spotify:track:4uLU6hMCjMI75M1A2tKUQC");
        assert!(sheet.synced);
        assert_eq!(sheet.lines.len(), 6);
        assert_eq!(sheet.lines[0].t_ms, 0);
        assert_eq!(sheet.lines[2].t_ms, 17_500);
        assert_eq!(
            active_line_index(&sheet, 18_000),
            Some(2),
            "18 s into the track is the third line"
        );
        // The wire key is `t`, so a round trip must not invent `t_ms` on disk.
        let encoded = serde_json::to_string(&sheet).expect("sheet serializes");
        assert!(encoded.contains("\"t\":0"));
    }
}
