//! The existing Bloom v1 connector protocol: parsed payloads plus the queue
//! state machine that turns them into transport commands.
//!
//! No connector changes. The shapes mirror `bloom/src-tauri/src/media_queue.rs`
//! and `bloom/connectors/runtime/*.js`, including the additive fields a newer
//! helper may publish: every unknown key is carried through `extras` so an
//! older build never drops data it did not understand.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::lyrics::LyricSheet;

/// Field bag for keys this build does not know yet.
pub type Extras = BTreeMap<String, Value>;

/// One queue row. Mirrors `Entry` in `media_queue.rs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackEntry {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub index: Option<u32>,
    #[serde(default)]
    pub video_id: Option<String>,
    #[serde(flatten)]
    pub extras: Extras,
}

/// One player session as the connector publishes it. Mirrors `Snapshot`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InventorySnapshot {
    pub session: String,
    pub revision: String,
    pub current_id: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub position_ms: i64,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub seek_enabled: bool,
    #[serde(default)]
    pub queue_available: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub observed_ms: u64,
    #[serde(default)]
    pub entries: Vec<TrackEntry>,
    #[serde(default)]
    pub total_upcoming: Option<u32>,
    #[serde(flatten)]
    pub extras: Extras,
}

/// One audible browser tab. Mirrors `TabInfo`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TabRow {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub site: String,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub window: i64,
    #[serde(flatten)]
    pub extras: Extras,
}

/// The `op: "inventory"` message: every snapshot one client currently holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InventoryMessage {
    #[serde(default)]
    pub snapshots: Vec<InventorySnapshot>,
    #[serde(default)]
    pub tabs: Vec<TabRow>,
    #[serde(flatten)]
    pub extras: Extras,
}

/// The `op: "lyrics"` message. The sheet is flattened because the wire message
/// is one object: `{op, session, track_id, synced, lines}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LyricsMessage {
    #[serde(default)]
    pub session: String,
    #[serde(flatten)]
    pub sheet: LyricSheet,
    #[serde(flatten)]
    pub extras: Extras,
}

/// A recognised connector message. An unknown `op` is not an error: a newer
/// helper may publish messages this build has no use for.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnectorMessage {
    Inventory(InventoryMessage),
    Lyrics(LyricsMessage),
}

/// Parses one connector payload. `None` means "not a message this build
/// understands", which callers treat as noise rather than a fault.
///
/// The `op` tag is read first rather than through `#[serde(tag)]`, because
/// internally tagged enums reject the flattened `extras` bag that keeps the
/// protocol forward compatible.
pub fn parse_message(value: &Value) -> Option<ConnectorMessage> {
    let op = value.get("op").and_then(Value::as_str)?;
    // The tag is envelope metadata, not data: drop it before parsing so
    // `extras` only ever holds fields this build does not know.
    let mut body = value.as_object()?.clone();
    body.remove("op");
    let body = Value::Object(body);
    match op {
        "inventory" => serde_json::from_value(body)
            .ok()
            .map(ConnectorMessage::Inventory),
        "lyrics" => serde_json::from_value(body)
            .ok()
            .map(ConnectorMessage::Lyrics),
        _ => None,
    }
}

/// Convenience wrapper for a raw websocket text frame.
pub fn parse_message_str(raw: &str) -> Option<ConnectorMessage> {
    parse_message(&serde_json::from_str(raw).ok()?)
}

/// The five player operations the bridge accepts. Tab operations (`mute`,
/// `unmute`, `show`) are not part of the player queue and stay out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayerOp {
    #[serde(rename = "select")]
    Select,
    #[serde(rename = "playPause")]
    PlayPause,
    #[serde(rename = "next")]
    Next,
    #[serde(rename = "previous")]
    Previous,
    #[serde(rename = "seek")]
    Seek,
}

impl PlayerOp {
    pub fn as_str(self) -> &'static str {
        match self {
            PlayerOp::Select => "select",
            PlayerOp::PlayPause => "playPause",
            PlayerOp::Next => "next",
            PlayerOp::Previous => "previous",
            PlayerOp::Seek => "seek",
        }
    }

    pub fn parse(op: &str) -> Option<Self> {
        match op {
            "select" => Some(PlayerOp::Select),
            "playPause" => Some(PlayerOp::PlayPause),
            "next" => Some(PlayerOp::Next),
            "previous" => Some(PlayerOp::Previous),
            "seek" => Some(PlayerOp::Seek),
            _ => None,
        }
    }
}

/// One command for the connector, in the exact shape `media_bridge.rs` sends:
/// `{id, op, session, revision, entry, position_ms}`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConnectorCommand {
    /// The generation string, `"<client>:<session>"`.
    pub id: String,
    pub op: PlayerOp,
    pub session: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<TrackEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_ms: Option<u64>,
}

/// Why a command was refused, so the UI can say something true instead of
/// leaving a control that silently does nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueRefusal {
    /// Nothing is playing, so there is no queue to act on.
    NoSession,
    /// The connector says this player cannot list its queue.
    Unavailable,
    /// A previous command is still unconfirmed.
    Pending,
    /// The row is not in the current queue.
    UnknownEntry,
    /// Already at the first or last row.
    AtBoundary,
    /// Seeking is not offered, or the target is past the end.
    NotSeekable,
}

/// The queue as the panel sees it: order, current row, and the revision every
/// command must quote so a stale click cannot act on a changed queue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueueState {
    entries: Vec<TrackEntry>,
    current_id: Option<String>,
    revision: String,
    session: String,
    available: bool,
    pending: Option<PlayerOp>,
    pending_entry: Option<String>,
}

impl QueueState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one inventory snapshot and reports whether the panel changed.
    ///
    /// Order is preserved across track changes. A snapshot whose entry list
    /// does not contain the new current track is a partial or stale list, so
    /// the known order survives instead of being replaced by a hole.
    pub fn apply(&mut self, snapshot: &InventorySnapshot) -> bool {
        let before = self.clone();

        self.session = snapshot.session.clone();
        self.revision = snapshot.revision.clone();
        self.current_id = Some(snapshot.current_id.clone()).filter(|id| !id.is_empty());

        let mentions_current = snapshot
            .entries
            .iter()
            .any(|entry| entry.id == snapshot.current_id);
        let adopts_order =
            !snapshot.entries.is_empty() && (self.entries.is_empty() || mentions_current);
        if adopts_order {
            // A connector can repeat a row when the player's queue has the same
            // track twice; one id, one row, first position wins.
            let mut seen: Vec<&str> = Vec::new();
            let mut ordered = Vec::with_capacity(snapshot.entries.len());
            for entry in &snapshot.entries {
                if entry.id.is_empty() || seen.iter().any(|id| *id == entry.id) {
                    continue;
                }
                seen.push(&entry.id);
                ordered.push(entry.clone());
            }
            self.entries = ordered;
        }

        self.available = snapshot.queue_available || !self.entries.is_empty();
        // A tracked command finishes the moment a new snapshot lands: the
        // connector has answered with its new state either way.
        self.pending = None;
        self.pending_entry = None;

        before != *self
    }

    pub fn entries(&self) -> &[TrackEntry] {
        &self.entries
    }

    /// Queue order as ids, which is what a test asserts on.
    pub fn order(&self) -> Vec<String> {
        self.entries.iter().map(|entry| entry.id.clone()).collect()
    }

    pub fn current_index(&self) -> Option<usize> {
        let current = self.current_id.as_deref()?;
        self.entries.iter().position(|entry| entry.id == current)
    }

    pub fn current(&self) -> Option<&TrackEntry> {
        self.current_index().map(|index| &self.entries[index])
    }

    pub fn current_id(&self) -> Option<&str> {
        self.current_id.as_deref()
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn available(&self) -> bool {
        self.available
    }

    pub fn pending(&self) -> Option<PlayerOp> {
        self.pending
    }

    pub fn pending_entry(&self) -> Option<&str> {
        self.pending_entry.as_deref()
    }

    /// Marks the in-flight command confirmed. A lost reply is not a fault here:
    /// the next inventory snapshot clears it too.
    pub fn confirm(&mut self) {
        self.pending = None;
        self.pending_entry = None;
    }

    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn command(
        &mut self,
        generation: &str,
        op: PlayerOp,
        entry: Option<TrackEntry>,
        position_ms: Option<u64>,
    ) -> ConnectorCommand {
        self.pending = Some(op);
        self.pending_entry = entry.as_ref().map(|row| row.id.clone());
        ConnectorCommand {
            id: generation.to_owned(),
            op,
            session: self.session.clone(),
            revision: self.revision.clone(),
            entry,
            position_ms,
        }
    }

    /// Selects a queue row. Refused while another command is unconfirmed,
    /// when the queue cannot act, or when the row is gone.
    pub fn select(&mut self, generation: &str, id: &str) -> Result<ConnectorCommand, QueueRefusal> {
        if self.busy() {
            return Err(QueueRefusal::Pending);
        }
        if !self.available {
            return Err(QueueRefusal::Unavailable);
        }
        if self.session.is_empty() {
            return Err(QueueRefusal::NoSession);
        }
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or(QueueRefusal::UnknownEntry)?;
        Ok(self.command(generation, PlayerOp::Select, Some(entry), None))
    }

    /// Play/pause always acts on the current row, so it carries no entry.
    pub fn play_pause(&mut self, generation: &str) -> Result<ConnectorCommand, QueueRefusal> {
        self.simple(generation, PlayerOp::PlayPause)
    }

    pub fn next(&mut self, generation: &str) -> Result<ConnectorCommand, QueueRefusal> {
        if self.busy() {
            return Err(QueueRefusal::Pending);
        }
        if !self.available || self.session.is_empty() {
            return Err(QueueRefusal::Unavailable);
        }
        match self.current_index() {
            Some(index) if index + 1 < self.entries.len() => {
                Ok(self.command(generation, PlayerOp::Next, None, None))
            }
            _ => Err(QueueRefusal::AtBoundary),
        }
    }

    pub fn previous(&mut self, generation: &str) -> Result<ConnectorCommand, QueueRefusal> {
        if self.busy() {
            return Err(QueueRefusal::Pending);
        }
        if !self.available || self.session.is_empty() {
            return Err(QueueRefusal::Unavailable);
        }
        match self.current_index() {
            Some(index) if index > 0 => {
                Ok(self.command(generation, PlayerOp::Previous, None, None))
            }
            _ => Err(QueueRefusal::AtBoundary),
        }
    }

    /// Seeks inside the current track. The position is clamped to the track's
    /// known length rather than refused, because a click on a lyric line near
    /// the end should land at the end, not do nothing.
    pub fn seek(
        &mut self,
        generation: &str,
        position_ms: u64,
        duration_ms: u64,
        seek_enabled: bool,
    ) -> Result<ConnectorCommand, QueueRefusal> {
        if self.busy() {
            return Err(QueueRefusal::Pending);
        }
        if self.session.is_empty() {
            return Err(QueueRefusal::NoSession);
        }
        if !seek_enabled {
            return Err(QueueRefusal::NotSeekable);
        }
        let position = if duration_ms > 0 {
            position_ms.min(duration_ms)
        } else {
            position_ms
        };
        Ok(self.command(generation, PlayerOp::Seek, None, Some(position)))
    }

    fn simple(&mut self, generation: &str, op: PlayerOp) -> Result<ConnectorCommand, QueueRefusal> {
        if self.busy() {
            return Err(QueueRefusal::Pending);
        }
        if self.session.is_empty() {
            return Err(QueueRefusal::NoSession);
        }
        Ok(self.command(generation, op, None, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        revision: &str,
        current_id: &str,
        ids: &[&str],
        queue_available: bool,
    ) -> InventorySnapshot {
        InventorySnapshot {
            session: "session-1".to_owned(),
            revision: revision.to_owned(),
            current_id: current_id.to_owned(),
            title: format!("track {current_id}"),
            entries: ids
                .iter()
                .map(|id| TrackEntry {
                    id: (*id).to_owned(),
                    title: format!("track {id}"),
                    ..TrackEntry::default()
                })
                .collect(),
            queue_available,
            ..InventorySnapshot::default()
        }
    }

    #[test]
    fn connector_sheet_parses_known_and_unknown_fields() {
        let raw = include_str!("../../tests/fixtures/media/connector_snapshot.json");
        let message = parse_message_str(raw).expect("fixture is a bloom.v1 inventory message");
        let ConnectorMessage::Inventory(inventory) = message else {
            panic!("fixture must parse as inventory");
        };

        // Known envelope fields.
        assert!(inventory.tabs.is_empty());
        assert_eq!(inventory.snapshots.len(), 1);
        // Unknown envelope fields are kept, not dropped.
        assert_eq!(
            inventory.extras.get("protocol").and_then(Value::as_str),
            Some("bloom.v1")
        );
        assert_eq!(
            inventory.extras.get("sent_ms").and_then(Value::as_u64),
            Some(1_764_500_000_000)
        );

        let snapshot = &inventory.snapshots[0];
        assert_eq!(snapshot.session, "sess-9f2c");
        assert_eq!(snapshot.revision, "rev-41");
        assert_eq!(snapshot.current_id, "spotify:track:4uLU6hMCjMI75M1A2tKUQC");
        assert_eq!(snapshot.title, "Never Gonna Give You Up");
        assert_eq!(snapshot.artist, "Rick Astley");
        assert!(snapshot.is_playing);
        assert_eq!(snapshot.position_ms, 61_250);
        assert_eq!(snapshot.duration_ms, 213_573);
        assert!(snapshot.seek_enabled);
        assert!(snapshot.queue_available);
        assert_eq!(snapshot.total_upcoming, Some(2));
        assert_eq!(snapshot.reason, None);

        // An unknown snapshot field survives.
        assert_eq!(
            snapshot.extras.get("queue_mode").and_then(Value::as_str),
            Some("repeat_all")
        );

        // Known entry fields, in queue order.
        let entries: Vec<&str> = snapshot
            .entries
            .iter()
            .map(|entry| entry.title.as_str())
            .collect();
        assert_eq!(
            entries,
            vec!["Never Gonna Give You Up", "Take On Me", "Africa"]
        );
        assert_eq!(snapshot.entries[0].duration.as_deref(), Some("3:33"));
        assert_eq!(
            snapshot.entries[1].uri.as_deref(),
            Some("spotify:track:7GhIk7Il098yCjg4BQjzvb")
        );
        assert_eq!(snapshot.entries[1].index, Some(1));
        // An unknown entry field survives.
        assert_eq!(
            snapshot.entries[0]
                .extras
                .get("liked")
                .and_then(Value::as_bool),
            Some(true)
        );

        // A message this build does not know is noise, not a fault.
        assert!(parse_message_str(r#"{"op":"device_changed"}"#).is_none());
        assert!(parse_message_str("not json").is_none());

        // The lyrics message is one flat object: session, track_id, synced,
        // lines. Unknown keys still ride along.
        let lyrics = parse_message_str(include_str!(
            "../../tests/fixtures/media/synced_lyrics.json"
        ))
        .expect("fixture is a bloom.v1 lyrics message");
        let ConnectorMessage::Lyrics(lyrics) = lyrics else {
            panic!("fixture must parse as lyrics");
        };
        assert_eq!(lyrics.session, "sess-9f2c");
        assert_eq!(
            lyrics.sheet.track_id,
            "spotify:track:4uLU6hMCjMI75M1A2tKUQC"
        );
        assert!(lyrics.sheet.synced);
        assert_eq!(lyrics.sheet.lines.len(), 6);
        assert_eq!(lyrics.sheet.lines[1].t_ms, 8_500);
        assert_eq!(lyrics.sheet.lines[1].text, "You know the rules and so do I");
        // The envelope tag is consumed, not reported as an unknown field.
        assert!(lyrics.extras.is_empty());
        assert!(!inventory.extras.contains_key("op"));
    }

    #[test]
    fn queue_order_survives_track_change() {
        let mut queue = QueueState::new();
        let generation = "spotify:sess-9f2c";

        // The queue arrives with the first snapshot.
        assert!(queue.apply(&snapshot("rev-1", "t1", &["t1", "t2", "t3"], true)));
        assert_eq!(queue.order(), vec!["t1", "t2", "t3"]);
        assert_eq!(queue.current_index(), Some(0));

        // The track changes: same rows, new current. Order must not move.
        assert!(queue.apply(&snapshot("rev-2", "t2", &["t1", "t2", "t3"], true)));
        assert_eq!(queue.order(), vec!["t1", "t2", "t3"]);
        assert_eq!(queue.current_index(), Some(1));

        // A track change with no entry list (the connector omits it) still
        // keeps every row it already knew.
        assert!(queue.apply(&snapshot("rev-3", "t3", &[], true)));
        assert_eq!(queue.order(), vec!["t1", "t2", "t3"]);
        assert_eq!(queue.current_index(), Some(2));

        // A partial list that omits the playing track cannot be the new order.
        assert!(queue.apply(&snapshot("rev-4", "t3", &["t1", "t2"], true)));
        assert_eq!(queue.order(), vec!["t1", "t2", "t3"]);
        assert_eq!(queue.current_index(), Some(2));

        // Boundaries refuse instead of wrapping.
        assert_eq!(queue.next(generation), Err(QueueRefusal::AtBoundary));
        let back = queue
            .previous(generation)
            .expect("a middle row can go back");
        assert_eq!(back.op, PlayerOp::Previous);
        assert_eq!(back.session, "session-1");
        assert_eq!(back.revision, "rev-4");
        assert_eq!(back.id, generation);
        // One command in flight at a time.
        assert_eq!(queue.next(generation), Err(QueueRefusal::Pending));
        queue.confirm();
        assert_eq!(queue.pending(), None);

        // Select quotes the frozen revision so a stale click cannot act.
        let select = queue.select(generation, "t1").expect("row exists");
        assert_eq!(select.op, PlayerOp::Select);
        assert_eq!(select.revision, "rev-4");
        assert_eq!(
            select.entry.as_ref().map(|entry| entry.id.as_str()),
            Some("t1")
        );
        queue.confirm();
        assert_eq!(
            queue.select(generation, "gone"),
            Err(QueueRefusal::UnknownEntry)
        );

        // Seek clamps to the track's length.
        let seek = queue
            .seek(generation, 999_999, 213_573, true)
            .expect("seek is offered");
        assert_eq!(seek.position_ms, Some(213_573));
        queue.confirm();
        assert_eq!(
            queue.seek(generation, 10, 213_573, false),
            Err(QueueRefusal::NotSeekable)
        );

        // A changed session is a new queue with its own sighting.
        let other = InventorySnapshot {
            session: "session-2".to_owned(),
            ..snapshot("rev-5", "t1", &["t1"], true)
        };
        assert!(queue.apply(&other));
        assert_eq!(queue.order(), vec!["t1"]);
        assert_eq!(queue.session, "session-2");
    }
}
