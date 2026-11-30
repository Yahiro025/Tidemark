//! Authenticated, bounded connector transport inside Bloom's existing process.
use crate::media_queue::Source;
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::handshake::server::Request;

#[derive(Clone, Deserialize, Serialize)]
pub struct Settings {
    pub port: u16,
    pub spotify: String,
    pub youtube: String,
}
fn authenticate(request: &Request, settings: &Settings) -> Option<Source> {
    if request.headers().get("Host")?.to_str().ok()? != format!("127.0.0.1:{}", settings.port) {
        return None;
    }
    let origin = request.headers().get("Origin")?.to_str().ok()?;
    let (source, secret) = match request.uri().path() {
        "/spotify" if origin == "https://xpui.app.spotify.com" => {
            (Source::Spotify, &settings.spotify)
        }
        "/youtube"
            if origin
                .strip_prefix("chrome-extension://")
                .is_some_and(|id| {
                    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
                }) =>
        {
            (Source::Youtube, &settings.youtube)
        }
        _ => return None,
    };
    let protocols: Vec<_> = request
        .headers()
        .get("Sec-WebSocket-Protocol")?
        .to_str()
        .ok()?
        .split(',')
        .map(str::trim)
        .collect();
    if protocols.len() != 2
        || protocols[0] != "bloom.v1"
        || protocols[1].len() != 32
        || secret.len() != 32
    {
        return None;
    }
    let different = protocols[1]
        .bytes()
        .zip(secret.bytes())
        .fold(0u8, |sum, (a, b)| sum | (a ^ b));
    (different == 0).then_some(source)
}

use crate::media_queue::{
    validate, Broker, Entry, LyricLine, Lyrics, NativeHint, NoTarget, Snapshot, TabInfo, Target,
};
// The diagnostics log exists only in the app binary, not the lib test crate.
#[cfg(not(test))]
use crate::media_queue::{invalid_field, Rejected};
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::sync::{mpsc, oneshot, OnceCell};
struct Pending {
    generation: String,
    client: String,
    session: String,
    entry: Option<Entry>,
    expires: u64,
    reply: oneshot::Sender<String>,
    /// A tab command answers with its own status and no snapshot, so `finish`
    /// must not ask a player's confirmation rules to judge it.
    tab: bool,
}
#[derive(Default)]
struct State {
    broker: Broker,
    senders: HashMap<String, mpsc::Sender<Value>>,
    pending: HashMap<String, Pending>,
    uncertain: HashMap<String, u64>,
    // Windows-only players have no connector to publish them, so the media
    // thread hands them over here for `build` to append.
    native_cards: Vec<MediaCard>,
    // One sheet per client: a connector publishes one playing session, and the
    // sheet names its track so a stale reply cannot attach to the next one.
    lyrics: HashMap<String, (String, Lyrics)>,
}
const PLAYER_OPS: [&str; 5] = ["select", "playPause", "next", "previous", "seek"];
const TAB_OPS: [&str; 3] = ["mute", "unmute", "show"];
impl State {
    fn accept_lyrics(&mut self, client: &str, session: String, sheet: Lyrics) -> bool {
        if session.is_empty()
            || session.len() > 256
            || sheet.track_id.is_empty()
            || sheet.track_id.len() > 256
            || sheet.lines.len() > 500
            || sheet
                .lines
                .iter()
                .any(|line| line.text.len() > 500 || line.t > 31_536_000_000)
            || (sheet.synced && sheet.lines.windows(2).any(|pair| pair[0].t > pair[1].t))
        {
            return false;
        }
        // A late response is harmless noise, never a replacement for the current sheet.
        let stored = self.broker.clients.get(client).is_some_and(|source| {
            source.source == Source::Spotify
                && source.inventory.iter().any(|snapshot| {
                    snapshot.session == session && snapshot.current_id == sheet.track_id
                })
        });
        if stored {
            self.lyrics.insert(client.to_owned(), (session, sheet));
        }
        // Content-free: counts only, never text, ids or sessions. This is the
        // only observation of whether the connector's lyric feed delivers.
        #[cfg(not(test))]
        crate::diagnostics::record(
            "media-connector-lyrics",
            &format!(
                "lines={} synced={} stored={stored}",
                self.lyrics
                    .get(client)
                    .map_or(0, |(_, sheet)| sheet.lines.len()),
                self.lyrics
                    .get(client)
                    .is_some_and(|(_, sheet)| sheet.synced)
            ),
        );
        true
    }
    /// Borrow-only projection for `build`, which already holds the state guard.
    /// The public `lyrics_for` locks once and delegates here; never call that
    /// from code that holds the lock.
    ///
    /// One sheet per connector client is all the store keeps, so A -> B -> A
    /// only reattaches A's sheet while A is still stored or a fresh A sheet
    /// arrives. The return to A alone never proves the stored sheet is A's.
    fn lyrics_for_target(&self, generation: &str, current_id: &str) -> Option<&Lyrics> {
        let client = generation.split_once(':')?.0;
        self.lyrics.get(client).and_then(|(session, sheet)| {
            (generation == format!("{client}:{session}") && sheet.track_id == current_id)
                .then_some(sheet)
        })
    }
    fn prepare(
        &mut self,
        generation: &str,
        op: &str,
        revision: Option<&str>,
        entry: Option<&str>,
        position: Option<i64>,
        now: u64,
    ) -> Result<oneshot::Receiver<String>, String> {
        self.prepare_tagged(generation, op, revision, entry, position, None, now)
    }
    /// `prepare` plus the optional lyric key a lyric-originated seek carries.
    /// The key only vetoes: it must name the live target's current entry, so a
    /// stale sheet can never move the track that replaced it.
    #[allow(clippy::too_many_arguments)]
    fn prepare_tagged(
        &mut self,
        generation: &str,
        op: &str,
        revision: Option<&str>,
        entry: Option<&str>,
        position: Option<i64>,
        lyrics_track_key: Option<&str>,
        now: u64,
    ) -> Result<oneshot::Receiver<String>, String> {
        let tab = self.broker.tab_for(generation, now);
        let tab_op = TAB_OPS.contains(&op);
        // Tab and player generations are disjoint address spaces, so each op
        // family only reaches its own kind. Unknown ops fail both checks.
        if tab_op != tab.is_some() || (!tab_op && !PLAYER_OPS.contains(&op)) {
            return Err("Unsupported media action.".into());
        }
        if self.pending.len() >= 16
            || self.uncertain.contains_key(generation)
            || self.pending.values().any(|p| p.generation == generation)
        {
            return Err("Waiting for the previous action. Check playback before retrying.".into());
        }
        if let Some((client, tab)) = tab {
            let sender = self.senders.get(&client).ok_or("Player disconnected.")?;
            let id = uuid::Uuid::new_v4().simple().to_string();
            let (tx, rx) = oneshot::channel();
            let session = format!("tab:{}", tab.id);
            let command = json!({"op":op,"id":id,"session":session});
            sender
                .try_send(command)
                .map_err(|_| "Player is busy or disconnected.")?;
            self.pending.insert(
                id,
                Pending {
                    generation: generation.into(),
                    client,
                    session,
                    entry: None,
                    expires: now + 5000,
                    reply: tx,
                    tab: true,
                },
            );
            return Ok(rx);
        }
        if (op == "select" && entry.is_none()) || (op != "select" && entry.is_some()) {
            return Err("Unsupported media action.".into());
        }
        let (target, selected) = self
            .broker
            .resolve_action(generation, revision, entry, now)?;
        if let Some(key) = lyrics_track_key {
            // Lyric seeks stay connector-only, and the live target must still
            // be the track whose sheet the click came from.
            if target.source != Source::Spotify {
                return Err("Lyrics are available for Spotify only.".into());
            }
            if key != target.snapshot.current_id {
                return Err("Track changed. Load lyrics again.".into());
            }
        }
        if op == "seek"
            && (!target.snapshot.seek_enabled
                || position.is_none_or(|p| p < 0 || p > target.snapshot.duration_ms))
        {
            return Err("Seeking is unavailable.".into());
        }
        let sender = self
            .senders
            .get(&target.client)
            .ok_or("Player disconnected.")?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        let mut command = json!({"id":id,"op":op,"session":target.snapshot.session,"revision":target.snapshot.revision,"entry":selected,"position_ms":position});
        if let Some(key) = lyrics_track_key {
            command["lyrics_track_key"] = json!(key);
        }
        sender
            .try_send(command)
            .map_err(|_| "Player is busy or disconnected.")?;
        self.pending.insert(
            id,
            Pending {
                generation: generation.into(),
                client: target.client,
                session: target.snapshot.session,
                entry: selected,
                expires: now + 5000,
                reply: tx,
                tab: false,
            },
        );
        Ok(rx)
    }
    /// A lyric seek is connector-only. Validate against the live broker target
    /// here, under the same guard, rather than a list the UI built earlier.
    fn prepare_lyrics_seek(
        &mut self,
        generation: &str,
        track_key: &str,
        position_ms: i64,
        now: u64,
    ) -> Result<oneshot::Receiver<String>, String> {
        if self.broker.target_for(generation, now).is_none() {
            let native = self.broker.native_generation == generation
                || self
                    .native_cards
                    .iter()
                    .any(|card| card.generation == generation);
            return Err(
                if native || self.broker.tab_for(generation, now).is_some() {
                    "Lyrics are available for Spotify only.".into()
                } else {
                    "Media changed. Try again.".into()
                },
            );
        }
        self.prepare_tagged(
            generation,
            "seek",
            None,
            None,
            Some(position_ms),
            Some(track_key),
            now,
        )
    }
    fn finish(
        &mut self,
        client: &str,
        id: &str,
        status: &str,
        snapshot: Option<Snapshot>,
        now: u64,
    ) {
        self.reap(now);
        if !self.pending.get(id).is_some_and(|p| p.client == client) {
            return;
        }
        let p = self.pending.remove(id).unwrap();
        let mut observed = false;
        // A tab row is not a session: no snapshot can confirm it, and a
        // connector must not smuggle one in under a tab's session name.
        if !p.tab {
            if let Some(c) = self.broker.clients.get_mut(client) {
                if let Some(s) = snapshot.filter(|s| {
                    s.session == p.session
                        && validate(c.source, s)
                        && now.saturating_sub(s.observed_ms) < 6000
                        && s.observed_ms <= now + 1000
                }) {
                    if let Some(old) = c
                        .inventory
                        .iter_mut()
                        .find(|old| old.session == p.session && old.observed_ms <= s.observed_ms)
                    {
                        observed = p
                            .entry
                            .as_ref()
                            .is_none_or(|e| s.current_id == e.id && s.is_playing);
                        *old = s;
                    }
                }
            }
        }
        let result = if p.tab {
            // The connector's tab command answers with its own status; there
            // is no snapshot to confirm, so "confirmed" stays "confirmed".
            match status {
                "confirmed" | "dispatched" | "stale" | "unavailable" | "busy" => status,
                _ => "uncertain",
            }
        } else {
            match status {
                "confirmed" if observed => "confirmed",
                "dispatched" if p.entry.is_none() => "dispatched",
                "stale" => "stale",
                "busy" => "busy",
                "unavailable" => "unavailable",
                _ => "uncertain",
            }
        };
        if result == "uncertain" {
            self.uncertain.insert(p.generation, now);
        }
        let _ = p.reply.send(result.into());
    }
    fn reap(&mut self, now: u64) {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.expires <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(p) = self.pending.remove(&id) {
                self.uncertain.insert(p.generation, now);
                let _ = p.reply.send("uncertain".into());
            }
        }
    }
    fn inventory(
        &mut self,
        client: &str,
        source: Source,
        snapshots: Vec<Snapshot>,
        tabs: Vec<TabInfo>,
        unknown: bool,
        now: u64,
    ) -> bool {
        // The broker's bool cannot say which bound refused the inventory, so
        // name the reason once per episode in the diagnostics log.
        #[cfg(not(test))]
        let (count, field) = (
            snapshots.len(),
            snapshots
                .iter()
                .find(|s| !validate(source, s))
                .map(|s| invalid_field(source, s)),
        );
        if let Err(_rejected) = self
            .broker
            .try_update_tabs(client, source, snapshots, tabs, unknown, now)
        {
            #[cfg(not(test))]
            record_rejection(
                source,
                _rejected,
                // Only a validation refusal has a field; other bounds do not.
                if _rejected == Rejected::InvalidSnapshot {
                    field.unwrap_or("-")
                } else {
                    "-"
                },
                count,
                unknown,
            );
            return false;
        }
        #[cfg(not(test))]
        clear_rejection(source);
        let c = &self.broker.clients[client];
        self.uncertain.retain(|generation, deadline| {
            // A tab generation names a row, not a session, so an accepted
            // inventory is the only observation the connector can give: it
            // clears that generation's uncertainty.
            if generation.starts_with(&format!("{client}:tab:")) {
                return false;
            }
            !generation.starts_with(&format!("{client}:"))
                || c.inventory.iter().any(|s| {
                    *generation == format!("{client}:{}", s.session) && s.observed_ms <= *deadline
                })
        });
        true
    }
    fn disconnect(&mut self, client: &str) {
        self.broker.clients.remove(client);
        self.senders.remove(client);
        self.lyrics.remove(client);
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.client == client)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(p) = self.pending.remove(&id) {
                let _ = p.reply.send("disconnected".into());
            }
        }
        self.uncertain
            .retain(|generation, _| !generation.starts_with(&format!("{client}:")));
    }
}

use futures_util::{SinkExt, StreamExt};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{Emitter, Manager};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
};

fn shared() -> &'static Arc<Mutex<State>> {
    static STATE: OnceLock<Arc<Mutex<State>>> = OnceLock::new();
    STATE.get_or_init(|| Arc::new(Mutex::new(State::default())))
}
// The UI polls this command, so one line per distinct refusal episode is
// enough; repeating it every poll would bury the first occurrence.
// lib.rs compiles only the pure media modules for its test target, so these
// live only in the app binary, where the diagnostics log lives too.
#[cfg(not(test))]
fn refused_episode() -> &'static Mutex<Option<String>> {
    static LAST: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}
#[cfg(not(test))]
fn reset_refusal_episode() {
    if let Ok(mut last) = refused_episode().lock() {
        *last = None;
    }
}
// A refused inventory repeats every poll, so keep the episode keyed by the
// reason and log only when it changes; an accepted update clears it so the
// next refusal is a new episode.
#[cfg(not(test))]
type RejectionEpisode = (Source, Rejected, &'static str);
#[cfg(not(test))]
fn rejection_episode() -> &'static Mutex<Option<RejectionEpisode>> {
    static LAST: OnceLock<Mutex<Option<RejectionEpisode>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}
#[cfg(not(test))]
fn clear_rejection(source: Source) {
    if let Ok(mut last) = rejection_episode().lock() {
        if last
            .as_ref()
            .is_some_and(|(episode, _, _)| *episode == source)
        {
            *last = None;
        }
    }
}
#[cfg(not(test))]
fn record_rejection(
    source: Source,
    rejected: Rejected,
    field: &'static str,
    snapshots: usize,
    unknown: bool,
) {
    if let Ok(mut last) = rejection_episode().lock() {
        let episode = (source, rejected, field);
        let changed = *last != Some(episode);
        *last = Some(episode);
        if changed {
            // Diagnostics stay content-free: no titles, artists, URLs or sessions.
            crate::diagnostics::record(
                "media-connector-rejected",
                &format!(
                    "source={} reason={rejected:?} field={field} snapshots={snapshots} unknown={unknown}",
                    card_source(source)
                ),
            );
        }
    }
}
// A connector that reconnects in a loop would otherwise write a line every
// few seconds, so a repeated reason waits for this interval.
const CLOSE_LOG_AFTER_MS: u128 = 30_000;
/// The last logged close for one source: its reason, when it was logged, and
/// how many closes were suppressed since.
#[cfg(not(test))]
type CloseEpisode = (String, std::time::Instant, u32);
#[cfg(not(test))]
fn close_episode() -> &'static Mutex<HashMap<&'static str, CloseEpisode>> {
    static LAST: OnceLock<Mutex<HashMap<&'static str, CloseEpisode>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}
/// A close line repeats only when its reason changed or the interval passed.
fn should_log_close(last: &Option<(String, u128)>, reason: &str, elapsed_ms: u128) -> bool {
    match last {
        Some((previous, _)) if previous.as_str() == reason => elapsed_ms >= CLOSE_LOG_AFTER_MS,
        _ => true,
    }
}
/// Content-free by construction: a source name, a reason label and counters.
fn close_detail(
    source: &str,
    reason: &str,
    lifetime_ms: u128,
    messages: u32,
    max_gap_ms: u128,
    suppressed: u32,
) -> String {
    let mut detail = format!(
        "source={source} reason={reason} lifetime_ms={lifetime_ms} messages={messages} max_gap_ms={max_gap_ms}"
    );
    if suppressed > 0 {
        detail.push_str(&format!(" suppressed={suppressed}"));
    }
    detail
}
/// `crate::diagnostics` exists only in the app binary, so the lib test target
/// builds this line and drops it.
fn record_close(
    source: &'static str,
    reason: &'static str,
    lifetime_ms: u128,
    messages: u32,
    max_gap_ms: u128,
) {
    #[cfg(not(test))]
    {
        let Ok(mut episodes) = close_episode().lock() else {
            return;
        };
        let now = std::time::Instant::now();
        let last = episodes.get(source).map(|(reason, at, _)| {
            (
                reason.clone(),
                now.saturating_duration_since(*at).as_millis(),
            )
        });
        let elapsed_ms = last.as_ref().map_or(0, |(_, elapsed)| *elapsed);
        if !should_log_close(&last, reason, elapsed_ms) {
            if let Some((_, _, suppressed)) = episodes.get_mut(source) {
                *suppressed = suppressed.saturating_add(1);
            }
            return;
        }
        let suppressed = episodes
            .get(source)
            .map_or(0, |(_, _, suppressed)| *suppressed);
        // Diagnostics stay content-free: no titles, artists, URLs or sessions.
        crate::diagnostics::record(
            "media-connector-closed",
            &close_detail(
                source,
                reason,
                lifetime_ms,
                messages,
                max_gap_ms,
                suppressed,
            ),
        );
        episodes.insert(source, (reason.to_string(), now, 0));
    }
    #[cfg(test)]
    let _ = (source, reason, lifetime_ms, messages, max_gap_ms);
}
static REFRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn take_refresh() -> bool {
    REFRESH.swap(false, std::sync::atomic::Ordering::Relaxed)
}
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub fn active() -> Option<Target> {
    shared().lock().ok()?.broker.active(now())
}
pub fn native_update(hint: NativeHint, generation: &str) {
    if let Ok(mut s) = shared().lock() {
        s.broker.native = hint;
        s.broker.native_generation = generation.into();
    }
}
pub fn native_allowed(generation: &str) -> bool {
    shared().lock().is_ok_and(|s| {
        // The primary keeps the old rule; every other Windows player is
        // addressable while its published card is in the list.
        (s.broker.native_generation == generation && s.broker.active(now()).is_none())
            || s.native_cards.iter().any(|c| c.generation == generation)
    })
}
/// The media thread owns the Windows cards; publishing them here lets the
/// command surface and the list builder see one consistent set.
pub fn set_native_cards(cards: Vec<MediaCard>) {
    if let Ok(mut s) = shared().lock() {
        s.native_cards = cards;
    }
}
/// Source families whose connector currently shows at least one playing card.
pub fn playing_sources(broker: &Broker, now: u64) -> Vec<Source> {
    let mut sources = Vec::new();
    for target in broker.targets(now) {
        if !sources.contains(&target.source) {
            sources.push(target.source);
        }
    }
    // A fresh tab list represents the YouTube family too: Brave exposes one
    // SMTC session for all its tabs, and a tab row already names that audio.
    if !sources.contains(&Source::Youtube)
        && broker.clients.values().any(|c| {
            c.source == Source::Youtube
                && !c.tabs.is_empty()
                && now.saturating_sub(c.received) < 6000
        })
    {
        sources.push(Source::Youtube);
    }
    sources
}
/// The shared broker's playing sources; the media thread owns no broker handle.
pub fn playing_sources_now(now: u64) -> Vec<Source> {
    shared()
        .lock()
        .map(|s| playing_sources(&s.broker, now))
        .unwrap_or_default()
}
/// A Windows session is already represented when its app family's connector is
/// showing a playing card for that source. A live client that shows no card
/// cannot own the session: Brave exposes one SMTC session for every tab, so a
/// non-YouTube tab is unknown to the YouTube connector and would otherwise
/// lose its native card. A family without a playing card needs its own card.
pub fn connector_represented(family: Option<Source>, playing: &[Source]) -> bool {
    family.is_some_and(|f| playing.contains(&f))
}

#[derive(Serialize)]
pub struct QueueView {
    generation: String,
    available: bool,
    source: String,
    revision: String,
    entries: Vec<Entry>,
    reason: Option<String>,
    total_upcoming: Option<u32>,
    pending: bool,
    needs_check: bool,
}
#[tauri::command]
pub fn media_queue_get(generation: String) -> Result<QueueView, String> {
    let mut state = shared().lock().map_err(|_| "Media unavailable.")?;
    state.reap(now());
    // Any card owns its own queue, not just the primary.
    let refusal = match state.broker.target_for(&generation, now()) {
        Some(target) => {
            // A target resolves again, so the next refusal is a new episode.
            #[cfg(not(test))]
            reset_refusal_episode();
            return Ok(QueueView {
                generation,
                available: target.snapshot.queue_available,
                source: match target.source {
                    Source::Spotify => "Spotify",
                    Source::Youtube => "YouTube · Brave",
                }
                .into(),
                revision: target.snapshot.revision,
                entries: target.snapshot.entries,
                reason: target.snapshot.reason,
                total_upcoming: target.snapshot.total_upcoming,
                pending: state
                    .pending
                    .values()
                    .any(|p| p.generation == target.generation),
                needs_check: state.uncertain.contains_key(&target.generation),
            });
        }
        None => match state.broker.resolve(now()) {
            // The primary still resolves, so this generation is stale.
            Ok(_) => return Err("Media changed. Check the queue again.".into()),
            Err(refusal) => refusal,
        },
    };
    let native = &state.broker.native;
    let reason = match native.source {
        Some(Source::Spotify) if !state.broker.clients.values().any(|c|c.source==Source::Spotify && now().saturating_sub(c.received)<6000)=>
            "Spotify connector disconnected. Open Spotify and enable Bloom’s Spicetify extension, then check the queue.",
        Some(Source::Youtube) if !state.broker.clients.values().any(|c|c.source==Source::Youtube && now().saturating_sub(c.received)<6000)=>
            "YouTube connector disconnected. Open a YouTube playlist in Brave and enable Bloom Media Connector, then check the queue.",
        // Windows names a player Bloom has no connector for, so no queue exists.
        _ if native.source.is_none() && native.has_media =>
            "Queue works with Spotify and YouTube in Brave. This player isn’t supported.",
        _ => match refusal {
            NoTarget::UnknownAudible => "Another tab is playing audio, so Bloom can’t tell which queue is yours. Pause it, then check again.",
            NoTarget::AmbiguousPlaying => "More than one item is playing in this player. Pause the extras, then check again.",
            NoTarget::NativeMismatch | NoTarget::NoSession => "Waiting for the player to report. Check again in a moment.",
        },
    };
    #[cfg(not(test))]
    {
        let source = match native.source {
            Some(Source::Spotify) => "Spotify",
            Some(Source::Youtube) => "YouTube",
            None => "none",
        };
        // The episode key is the refusal tuple, so a poll that changes nothing
        // logs nothing.
        let episode = format!("{refusal:?}|{source}|{}", native.has_media);
        // Freshness flaps every poll, so the counts inform the detail but stay
        // out of the episode key; only the refusal tuple may re-log.
        let at = now();
        let count = |wanted: Source, fresh_only: bool| {
            state
                .broker
                .clients
                .values()
                .filter(|c| {
                    c.source == wanted && (!fresh_only || at.saturating_sub(c.received) < 6000)
                })
                .count()
        };
        let (spotify_fresh, youtube_fresh) =
            (count(Source::Spotify, true), count(Source::Youtube, true));
        let (spotify_total, youtube_total) =
            (count(Source::Spotify, false), count(Source::Youtube, false));
        if let Ok(mut last) = refused_episode().lock() {
            let changed = last.as_deref() != Some(episode.as_str());
            *last = Some(episode);
            if changed {
                // Diagnostics stay content-free: no titles, artists, URLs or sessions.
                crate::diagnostics::record(
                    "media-queue-refused",
                    &format!(
                        "reason={refusal:?} source={source} clients={} spotify={spotify_fresh}/{spotify_total} youtube={youtube_fresh}/{youtube_total}",
                        state.broker.clients.len()
                    ),
                );
            }
        }
    }
    Ok(QueueView {
        generation,
        available: false,
        source: String::new(),
        revision: String::new(),
        entries: vec![],
        reason: Some(reason.into()),
        total_upcoming: None,
        pending: false,
        needs_check: false,
    })
}
#[derive(Serialize, Clone, PartialEq)]
pub struct MediaCard {
    pub generation: String,
    pub source: String,
    /// The player's name for the card chip: "Spotify"/"YouTube" for a
    /// connector, the SMTC app's display name for a Windows player.
    pub app: String,
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
    pub artwork: Option<Vec<String>>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub seek_enabled: bool,
    pub position_updated_at: u64,
    /// The connector sheet for this exact track, projected by `build` while it
    /// holds the state guard. Never a sheet for another entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<Lyrics>,
    /// Identity of the displayed entry inside its generation. Connector cards
    /// carry the connector's current id; Windows cards carry a revision token;
    /// tab cards carry an empty string.
    pub track_key: String,
    /// Backend authority for an online lyric lookup. Phase 1 leaves this false.
    pub lyrics_lookup_eligible: bool,
    pub queue: bool,
    pub primary: bool,
    /// "player" or "tab": the two card families render differently.
    pub kind: String,
    pub muted: bool,
    /// A Windows card's SMTC family. Routing state for `build` only: the UI
    /// cannot use it, so it never crosses the wire.
    #[serde(skip)]
    pub family: Option<Source>,
}
#[derive(Serialize, Clone, PartialEq)]
pub struct MediaList {
    pub cards: Vec<MediaCard>,
    pub other_audio: bool,
}
fn card_source(source: Source) -> &'static str {
    match source {
        Source::Spotify => "Spotify",
        Source::Youtube => "YouTube",
    }
}
/// A player's name for the card chip, from its SMTC AppUserModelId. Known
/// players get their brand spelling; anything else falls back to its exe stem
/// or package prefix, so the chip never says "Windows".
pub fn app_display_name(aumid: &str) -> String {
    let id = aumid.trim();
    if id.is_empty() {
        return "Media".into();
    }
    // AUMIDs arrive as a bare exe name, a full path, or a package id whose app
    // suffix follows "!". The stem is what the brand table matches.
    let segment = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let before_app = segment.split('!').next().unwrap_or(segment);
    let stem = before_app
        .len()
        .checked_sub(4)
        .filter(|&i| {
            before_app
                .get(i..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".exe"))
        })
        .map_or(before_app, |i| &before_app[..i]);
    let lower = stem.to_ascii_lowercase();
    let known = if lower == "spotify" || lower.starts_with("spotifyab.spotify") {
        Some("Spotify")
    } else if lower == "brave" || lower.starts_with("brave.") {
        Some("Brave")
    } else if lower.starts_with("msedge") || lower.starts_with("microsoft.microsoftedge") {
        Some("Edge")
    } else if lower.starts_with("chrome") {
        Some("Chrome")
    } else if lower.starts_with("firefox") || lower == "308046b0af4a39cb" {
        // Firefox's AUMID is a hash on some installs, not a name.
        Some("Firefox")
    } else if lower.starts_with("vlc") {
        Some("VLC")
    } else {
        None
    };
    match known {
        Some(name) => name.into(),
        // Only the first letter changes, so "SomeApp" keeps its inner casing.
        None => match stem.chars().next() {
            Some(first) => first.to_uppercase().chain(stem.chars().skip(1)).collect(),
            None => "Media".into(),
        },
    }
}
/// The one Spotify-family SMTC session, if exactly one exists: the Spotify
/// connector card may then show that player's cover. Matching is by app family
/// only; a cover is never associated with a card by track text.
pub fn spotify_art_session(families: &[Option<Source>]) -> Option<usize> {
    let mut spotify = families
        .iter()
        .enumerate()
        .filter(|(_, family)| **family == Some(Source::Spotify))
        .map(|(index, _)| index);
    match (spotify.next(), spotify.next()) {
        (Some(index), None) => Some(index),
        _ => None,
    }
}
fn build(state: &State, now: u64) -> MediaList {
    let broker = &state.broker;
    let primary = broker.resolve(now).ok().map(|t| t.generation);
    let mut cards: Vec<MediaCard> = broker
        .targets(now)
        .into_iter()
        .map(|target| {
            // Only a connector player card can carry a sheet in Phase 1, and
            // the sheet must name the entry this card shows.
            let lyrics = state
                .lyrics_for_target(&target.generation, &target.snapshot.current_id)
                .cloned();
            MediaCard {
                primary: primary.as_ref() == Some(&target.generation),
                source: card_source(target.source).into(),
                app: card_source(target.source).into(),
                generation: target.generation,
                title: target.snapshot.title,
                artist: target.snapshot.artist,
                is_playing: target.snapshot.is_playing,
                // Artwork stays primary-only; services.rs fills that one card.
                artwork: None,
                position_ms: target.snapshot.position_ms,
                duration_ms: target.snapshot.duration_ms,
                seek_enabled: target.snapshot.seek_enabled,
                position_updated_at: now,
                lyrics,
                track_key: target.snapshot.current_id,
                lyrics_lookup_eligible: false,
                queue: true,
                kind: "player".into(),
                muted: false,
                family: None,
            }
        })
        .collect();
    cards.extend(tab_cards(broker, now));
    // Native cards follow the connectors, ordered by their stable generation
    // so a map rebuilt every poll cannot shuffle them.
    let mut native = state.native_cards.clone();
    native.sort_by(|a, b| a.generation.cmp(&b.generation));
    // Brave exposes one SMTC session for all its tabs, so a Brave-family
    // Windows card already shows the browser audio the YouTube connector could
    // not attribute. "Other audio playing" would name that audio twice.
    let brave_native = native
        .iter()
        .any(|card| card.family == Some(Source::Youtube));
    cards.extend(native);
    MediaList {
        cards,
        other_audio: broker.other_audio(now) && !brave_native,
    }
}
/// One card per tab the YouTube connector listed, ordered by window and then
/// id so the shelf keeps its place between polls. A tab's player is inside a
/// cross-origin iframe, so the card has no queue, no scrubber and no transport.
fn tab_cards(broker: &Broker, now: u64) -> Vec<MediaCard> {
    let mut tabs: Vec<_> = broker
        .clients
        .iter()
        .filter(|(_, c)| c.source == Source::Youtube && now.saturating_sub(c.received) < 6000)
        .flat_map(|(client, c)| c.tabs.iter().map(move |tab| (client, tab)))
        .collect();
    tabs.sort_by_key(|(client, tab)| (tab.window, tab.id, client.as_str()));
    tabs.into_iter()
        .map(|(client, tab)| MediaCard {
            generation: format!("{client}:tab:{}", tab.id),
            source: "Tab".into(),
            app: "Brave".into(),
            title: tab.title.clone(),
            artist: tab.site.clone(),
            is_playing: true,
            artwork: None,
            position_ms: 0,
            duration_ms: 0,
            seek_enabled: false,
            position_updated_at: now,
            lyrics: None,
            track_key: String::new(),
            lyrics_lookup_eligible: false,
            queue: false,
            primary: false,
            kind: "tab".into(),
            muted: tab.muted,
            family: None,
        })
        .collect()
}
/// Change-only and content-free: the detail is the episode key, so an
/// unchanged list is silent. Counts and one bool only, never a title, site or
/// id. `crate::diagnostics` exists only in the app binary.
#[cfg(not(test))]
fn last_list_summary() -> &'static Mutex<Option<String>> {
    static LAST: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}
#[cfg(not(test))]
fn record_list_summary(list: &MediaList) {
    let count = |kind: &str, source: &str| {
        list.cards
            .iter()
            .filter(|c| c.kind == kind && c.source == source)
            .count()
    };
    let detail = format!(
        "players={}/{} tabs={} windows={} other_audio={}",
        count("player", "Spotify"),
        count("player", "YouTube"),
        list.cards.iter().filter(|c| c.kind == "tab").count(),
        list.cards.iter().filter(|c| c.source == "Windows").count(),
        list.other_audio
    );
    if let Ok(mut last) = last_list_summary().lock() {
        if last.as_deref() != Some(detail.as_str()) {
            *last = Some(detail.clone());
            crate::diagnostics::record("media-list-summary", &detail);
        }
    }
}
pub fn media_list(now: u64) -> MediaList {
    match shared().lock() {
        Ok(state) => {
            let list = build(&state, now);
            #[cfg(not(test))]
            record_list_summary(&list);
            list
        }
        Err(_) => MediaList {
            cards: vec![],
            other_audio: false,
        },
    }
}
#[tauri::command]
pub fn media_list_get() -> MediaList {
    media_list(now())
}
/// The sheet for a generation only while it still names that track. A track
/// change leaves the old sheet behind rather than showing it on the new song.
pub fn lyrics_for(generation: &str, current_id: &str) -> Option<Lyrics> {
    shared()
        .lock()
        .ok()?
        .lyrics_for_target(generation, current_id)
        .cloned()
}
pub fn target_for_generation(generation: &str) -> Option<Target> {
    shared()
        .lock()
        .ok()
        .and_then(|state| state.broker.target_for(generation, now()))
}
/// A fresh tab the generation names, so the command surface can tell a tab
/// address from a player's before it chooses a transport.
pub fn tab_for_generation(generation: &str) -> Option<TabInfo> {
    shared()
        .lock()
        .ok()
        .and_then(|state| state.broker.tab_for(generation, now()))
        .map(|(_, tab)| tab)
}
/// Position advances every poll, so compare it with the same 1 s tolerance
/// `media-update` uses. `position_updated_at` is the poll time and must never
/// count as a change, or every poll would re-emit the list.
pub fn same_list(a: &MediaList, b: &MediaList) -> bool {
    a.other_audio == b.other_audio
        && a.cards.len() == b.cards.len()
        && a.cards.iter().zip(&b.cards).all(|(x, y)| {
            x.generation == y.generation
                && x.source == y.source
                && x.app == y.app
                && x.title == y.title
                && x.artist == y.artist
                && x.is_playing == y.is_playing
                && x.artwork == y.artwork
                && x.duration_ms == y.duration_ms
                && x.seek_enabled == y.seek_enabled
                && x.lyrics == y.lyrics
                && x.track_key == y.track_key
                && x.lyrics_lookup_eligible == y.lyrics_lookup_eligible
                && x.queue == y.queue
                && x.primary == y.primary
                && x.kind == y.kind
                && x.muted == y.muted
                && (x.position_ms - y.position_ms).abs() <= 1000
        })
}
async fn request(
    generation: &str,
    op: &str,
    revision: Option<&str>,
    entry: Option<&str>,
    position: Option<i64>,
) -> Result<String, String> {
    let reply = {
        let mut state = shared().lock().map_err(|_| "Media unavailable.")?;
        state.reap(now());
        state.prepare(generation, op, revision, entry, position, now())?
    };
    match tokio::time::timeout(Duration::from_secs(5), reply).await {
        Ok(Ok(result)) => Ok(result),
        _ => {
            if let Ok(mut state) = shared().lock() {
                state.reap(now().saturating_add(1));
            }
            Ok("uncertain".into())
        }
    }
}
#[tauri::command]
pub async fn media_queue_select(
    generation: String,
    revision: String,
    entry_id: String,
) -> Result<String, String> {
    request(
        &generation,
        "select",
        Some(&revision),
        Some(&entry_id),
        None,
    )
    .await
}
pub async fn connector_action(
    generation: &str,
    op: &str,
    position: Option<i64>,
) -> Result<String, String> {
    request(generation, op, None, None, position).await
}
/// A lyric seek carries the sheet's track key so the connector can veto a seek
/// that would land on the track that replaced it.
pub async fn lyrics_seek(
    generation: &str,
    track_key: &str,
    position_ms: i64,
) -> Result<String, String> {
    let reply = {
        let mut state = shared().lock().map_err(|_| "Media unavailable.")?;
        state.reap(now());
        state.prepare_lyrics_seek(generation, track_key, position_ms, now())?
    };
    // The guard is released above, so the reply future waits without the lock.
    match tokio::time::timeout(Duration::from_secs(5), reply).await {
        Ok(Ok(result)) => Ok(result),
        _ => {
            if let Ok(mut state) = shared().lock() {
                state.reap(now().saturating_add(1));
            }
            Ok("uncertain".into())
        }
    }
}

/// Consent key documented in `bloom/SETTINGS.md`. Phase 2 stays off by default.
/// Only the app binary reads settings; the test build never touches the key.
#[cfg(not(test))]
pub const LYRICS_ONLINE_SETTING: &str = "bloom-media-lyrics-online-enabled";
const LYRICS_ENDPOINT: &str = "https://lrclib.net/api/get";
const LYRICS_USER_AGENT: &str = "Bloom/3.10.0 (https://github.com/sehaz/bloom)";
const LYRICS_TIMEOUT: Duration = Duration::from_secs(5);
/// A provider reply larger than this is refused before it can grow memory.
const LYRICS_BODY_CAP: usize = 262_144;
const LYRICS_CACHE_CAP: usize = 24;
const LYRICS_LINE_CAP: usize = 500;
/// `accept_lyrics` measures line text in bytes, so the parser caps bytes too.
const LYRICS_LINE_BYTES: usize = 500;
const LYRICS_COOLDOWN_MS: u64 = 60_000;
const LYRICS_MAX_TRACK_KEY: usize = 256;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LyricsFetchStatus {
    Found,
    NotFound,
    Instrumental,
    Mismatched,
    Unsupported,
    Disabled,
    Stale,
    Timeout,
    RateLimited,
    Error,
}

/// One explicit online lookup's outcome. A failure carries a status only: no
/// metadata, no provider text, and no query ever enters an error string.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct LyricsFetchResult {
    pub status: LyricsFetchStatus,
    pub lyrics: Option<Lyrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

impl LyricsFetchResult {
    fn status(status: LyricsFetchStatus) -> Self {
        Self {
            status,
            lyrics: None,
            retry_after_ms: None,
        }
    }
    fn found(lyrics: Lyrics) -> Self {
        Self {
            status: LyricsFetchStatus::Found,
            lyrics: Some(lyrics),
            retry_after_ms: None,
        }
    }
    fn limited(retry_after_ms: Option<u64>) -> Self {
        Self {
            status: LyricsFetchStatus::RateLimited,
            lyrics: None,
            retry_after_ms,
        }
    }
}

/// The metadata one lookup needs, copied from the current built list. The
/// frontend never supplies any of it.
#[derive(Clone)]
struct LyricsCard {
    title: String,
    artist: String,
    duration_ms: i64,
    track_key: String,
    source: String,
    kind: String,
    family: Option<Source>,
    eligible: bool,
    has_sheet: bool,
}

impl LyricsCard {
    fn from_card(card: &MediaCard) -> Self {
        Self {
            title: card.title.clone(),
            artist: card.artist.clone(),
            duration_ms: card.duration_ms,
            track_key: card.track_key.clone(),
            source: card.source.clone(),
            kind: card.kind.clone(),
            family: card.family,
            eligible: card.lyrics_lookup_eligible,
            has_sheet: card.lyrics.is_some(),
        }
    }
    fn supported(&self) -> bool {
        self.kind != "tab"
            && self.source == "Windows"
            && self.family.is_none()
            && self.eligible
            && !self.title.trim().is_empty()
            && !self.artist.trim().is_empty()
            && (1000..=3_600_000).contains(&self.duration_ms)
            && !self.has_sheet
    }
    fn seconds(&self) -> f64 {
        (self.duration_ms as f64 / 1000.0).round()
    }
}

/// Bounded insertion-order cache. One sheet per `(generation, track_key)`;
/// the oldest insert is dropped, and nothing is ever written to disk.
type LyricsKey = (String, String);
type LyricsFlight = Arc<OnceCell<LyricsFetchResult>>;

#[derive(Default)]
struct LyricsCache {
    sheets: HashMap<LyricsKey, Lyrics>,
    order: std::collections::VecDeque<LyricsKey>,
}

impl LyricsCache {
    fn get(&self, key: &LyricsKey) -> Option<Lyrics> {
        self.sheets.get(key).cloned()
    }
    fn insert(&mut self, key: LyricsKey, sheet: Lyrics) {
        if let Some(slot) = self.sheets.get_mut(&key) {
            *slot = sheet;
            return;
        }
        while self.order.len() >= LYRICS_CACHE_CAP {
            if let Some(oldest) = self.order.pop_front() {
                self.sheets.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.sheets.insert(key, sheet);
    }
}

/// One provider reply's parsed shape. Field names follow `lrclib.net/api/get`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderTrack {
    #[serde(default)]
    track_name: String,
    #[serde(default)]
    artist_name: String,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    instrumental: Option<bool>,
    #[serde(default)]
    synced_lyrics: Option<String>,
    #[serde(default)]
    plain_lyrics: Option<String>,
}

enum FetchOutcome {
    Sheet(Lyrics),
    Status(LyricsFetchStatus),
    RateLimited {
        retry_after_ms: Option<u64>,
        cooldown_ms: u64,
    },
}

/// The whole fetch state: a bounded cache, one provider-wide cooldown, and one
/// in-flight slot per cache key. Each test builds its own; the app builds one.
struct LyricsFetcher {
    endpoint: String,
    cache: Mutex<LyricsCache>,
    cooldown_until_ms: Mutex<Option<u64>>,
    inflight: Mutex<HashMap<LyricsKey, LyricsFlight>>,
}

impl LyricsFetcher {
    fn new(endpoint: &str) -> Self {
        Self {
            endpoint: endpoint.to_owned(),
            cache: Mutex::new(LyricsCache::default()),
            cooldown_until_ms: Mutex::new(None),
            inflight: Mutex::new(HashMap::new()),
        }
    }
    fn cached(&self, key: &LyricsKey) -> Option<Lyrics> {
        self.cache.lock().ok()?.get(key)
    }
    fn store(&self, key: LyricsKey, sheet: Lyrics) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(key, sheet);
        }
    }
    fn cooldown_remaining(&self) -> Option<u64> {
        let until = (*self.cooldown_until_ms.lock().ok()?)?;
        let now = now();
        (until > now).then(|| until - now)
    }
    fn start_cooldown(&self, ms: u64) {
        let deadline = now().saturating_add(ms);
        if let Ok(mut until) = self.cooldown_until_ms.lock() {
            *until = Some(until.map_or(deadline, |old| old.max(deadline)));
        }
    }
    /// Consent excludes every network path: it is checked before the cache and
    /// again after the response, so an opt-out mid-flight discards the reply.
    async fn fetch<C, L>(
        &self,
        generation: &str,
        track_key: &str,
        consent: C,
        lookup: L,
    ) -> LyricsFetchResult
    where
        C: Fn() -> bool,
        L: Fn() -> Result<LyricsCard, LyricsFetchStatus>,
    {
        if !consent() {
            return LyricsFetchResult::status(LyricsFetchStatus::Disabled);
        }
        if track_key.trim().is_empty() || track_key.len() > LYRICS_MAX_TRACK_KEY {
            return LyricsFetchResult::status(LyricsFetchStatus::Unsupported);
        }
        let card = match lookup() {
            Ok(card) => card,
            Err(status) => return LyricsFetchResult::status(status),
        };
        if !card.supported() {
            return LyricsFetchResult::status(LyricsFetchStatus::Unsupported);
        }
        let key = (generation.to_owned(), track_key.to_owned());
        if let Some(sheet) = self.cached(&key) {
            return LyricsFetchResult::found(sheet);
        }
        if let Some(remaining) = self.cooldown_remaining() {
            return LyricsFetchResult::limited(Some(remaining));
        }
        // Single flight per key: one owner initializes the cell, every other
        // caller awaits that same value and opens no second socket.
        let (slot, owner) = {
            let Ok(mut flights) = self.inflight.lock() else {
                return LyricsFetchResult::status(LyricsFetchStatus::Error);
            };
            match flights.get(&key) {
                Some(slot) => (slot.clone(), false),
                None => {
                    let slot = Arc::new(OnceCell::new());
                    flights.insert(key.clone(), slot.clone());
                    (slot, true)
                }
            }
        };
        let result = slot
            .get_or_init(|| self.request(&key, &card, &consent, &lookup))
            .await
            .clone();
        if owner {
            if let Ok(mut flights) = self.inflight.lock() {
                if flights
                    .get(&key)
                    .is_some_and(|existing| Arc::ptr_eq(existing, &slot))
                {
                    flights.remove(&key);
                }
            }
        }
        result
    }
    async fn request<C, L>(
        &self,
        key: &LyricsKey,
        card: &LyricsCard,
        consent: &C,
        lookup: &L,
    ) -> LyricsFetchResult
    where
        C: Fn() -> bool,
        L: Fn() -> Result<LyricsCard, LyricsFetchStatus>,
    {
        // A cooldown set by another card's reply also stops this queued call
        // before it opens a socket.
        if let Some(remaining) = self.cooldown_remaining() {
            return LyricsFetchResult::limited(Some(remaining));
        }
        let outcome = match tokio::time::timeout(LYRICS_TIMEOUT, self.get(card)).await {
            Err(_) => return LyricsFetchResult::status(LyricsFetchStatus::Timeout),
            Ok(outcome) => outcome,
        };
        match outcome {
            FetchOutcome::RateLimited {
                retry_after_ms,
                cooldown_ms,
            } => {
                self.start_cooldown(cooldown_ms);
                LyricsFetchResult::limited(retry_after_ms)
            }
            FetchOutcome::Status(status) => LyricsFetchResult::status(status),
            FetchOutcome::Sheet(sheet) => {
                // The user may have closed lyrics, changed track, or opted out
                // while the request ran. Discard and cache nothing then.
                if !consent() {
                    return LyricsFetchResult::status(LyricsFetchStatus::Stale);
                }
                match lookup() {
                    Ok(current) if current.track_key == key.1 => {}
                    _ => return LyricsFetchResult::status(LyricsFetchStatus::Stale),
                }
                self.store(key.clone(), sheet.clone());
                LyricsFetchResult::found(sheet)
            }
        }
    }
    async fn get(&self, card: &LyricsCard) -> FetchOutcome {
        let client = match lyrics_client() {
            Ok(client) => client,
            Err(status) => return FetchOutcome::Status(status),
        };
        let Ok(mut url) = reqwest::Url::parse(&self.endpoint) else {
            return FetchOutcome::Status(LyricsFetchStatus::Error);
        };
        url.query_pairs_mut()
            .append_pair("track_name", card.title.trim())
            .append_pair("artist_name", card.artist.trim())
            .append_pair("duration", &(card.seconds() as i64).to_string());
        let response = match client.get(url).send().await {
            Ok(response) => response,
            Err(error) => {
                return FetchOutcome::Status(if error.is_timeout() {
                    LyricsFetchStatus::Timeout
                } else {
                    LyricsFetchStatus::Error
                })
            }
        };
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return FetchOutcome::Status(LyricsFetchStatus::NotFound);
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status == reqwest::StatusCode::SERVICE_UNAVAILABLE
        {
            let retry_after = retry_after_ms(response.headers());
            return FetchOutcome::RateLimited {
                retry_after_ms: retry_after,
                cooldown_ms: retry_after.unwrap_or(LYRICS_COOLDOWN_MS),
            };
        }
        // `redirect::Policy::none()` leaves a 3xx unfollowed; a redirect is a
        // provider failure, never a second request.
        if status.is_redirection() || !status.is_success() {
            return FetchOutcome::Status(LyricsFetchStatus::Error);
        }
        if response
            .content_length()
            .is_some_and(|length| length > LYRICS_BODY_CAP as u64)
        {
            return FetchOutcome::Status(LyricsFetchStatus::Error);
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else {
                return FetchOutcome::Status(LyricsFetchStatus::Error);
            };
            if body.len().saturating_add(chunk.len()) > LYRICS_BODY_CAP {
                return FetchOutcome::Status(LyricsFetchStatus::Error);
            }
            body.extend_from_slice(&chunk);
        }
        let Ok(track) = serde_json::from_slice::<ProviderTrack>(&body) else {
            return FetchOutcome::Status(LyricsFetchStatus::Error);
        };
        validate_track(card, &track)
    }
}

fn retry_after_ms(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(|seconds| seconds.saturating_mul(1000))
}

/// Prefer "unavailable" over a guessed match: a missing duration or a name
/// that differs after trimming and case-folding is a rejection, never a fixup.
fn validate_track(card: &LyricsCard, track: &ProviderTrack) -> FetchOutcome {
    let Some(duration) = track.duration else {
        return FetchOutcome::Status(LyricsFetchStatus::Mismatched);
    };
    if (duration - card.seconds()).abs() > 2.0 {
        return FetchOutcome::Status(LyricsFetchStatus::Mismatched);
    }
    if !names_match(&track.track_name, &card.title)
        || !names_match(&track.artist_name, &card.artist)
    {
        return FetchOutcome::Status(LyricsFetchStatus::Mismatched);
    }
    if track.instrumental == Some(true) {
        return FetchOutcome::Status(LyricsFetchStatus::Instrumental);
    }
    match provider_sheet(track, &card.track_key) {
        Some(sheet) => FetchOutcome::Sheet(sheet),
        None => FetchOutcome::Status(LyricsFetchStatus::NotFound),
    }
}

fn names_match(provider: &str, local: &str) -> bool {
    let provider = provider.trim().to_lowercase();
    !provider.is_empty() && provider == local.trim().to_lowercase()
}

/// Synced lines win when they parse; otherwise plain text becomes a sheet with
/// every line at `t: 0`. Both paths keep the `accept_lyrics` bounds.
fn provider_sheet(track: &ProviderTrack, track_key: &str) -> Option<Lyrics> {
    if let Some(synced) = track.synced_lyrics.as_deref() {
        let mut lines = parse_lrc(synced);
        cap_lines(&mut lines);
        if !lines.is_empty() {
            return Some(Lyrics {
                track_id: track_key.to_owned(),
                synced: true,
                lines,
            });
        }
    }
    let plain = track.plain_lyrics.as_deref()?;
    let mut lines: Vec<LyricLine> = plain
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(LYRICS_LINE_CAP)
        .map(|line| LyricLine {
            t: 0,
            text: truncate_bytes(line, LYRICS_LINE_BYTES),
        })
        .collect();
    lines.retain(|line| !line.text.is_empty());
    (!lines.is_empty()).then(|| Lyrics {
        track_id: track_key.to_owned(),
        synced: false,
        lines,
    })
}

/// Parse `[mm:ss.xx]` / `[mm:ss.xxx]` stamps. A line may carry several stamps.
/// Metadata tags such as `[ar:...]` fail the numeric parse and are skipped.
fn parse_lrc(source: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in source.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(after) = rest.strip_prefix('[') {
            let Some(end) = after.find(']') else { break };
            match lrc_timestamp(&after[..end]) {
                Some(at) => {
                    stamps.push(at);
                    rest = after[end + 1..].trim_start();
                }
                None => break,
            }
        }
        if stamps.is_empty() {
            continue;
        }
        let text = rest.trim();
        for t in stamps {
            lines.push(LyricLine {
                t,
                text: text.to_owned(),
            });
        }
    }
    lines
}

fn lrc_timestamp(stamp: &str) -> Option<u64> {
    let (minutes, seconds) = stamp.split_once(':')?;
    let minutes: u64 = minutes.trim().parse().ok()?;
    let (whole, fraction) = match seconds.split_once(['.', ',']) {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (seconds, None),
    };
    let seconds: u64 = whole.trim().parse().ok()?;
    // LRC seconds never reach 60; a larger value marks a malformed stamp.
    if seconds >= 60 {
        return None;
    }
    let millis = match fraction {
        Some(frac) => {
            let digits: String = frac.chars().take(3).collect();
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let value: u64 = digits.parse().ok()?;
            match digits.len() {
                1 => value * 100,
                2 => value * 10,
                _ => value,
            }
        }
        None => 0,
    };
    minutes
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(millis)
}

/// Enforce exactly the checks `accept_lyrics` applies before this sheet is
/// stored or rendered.
fn cap_lines(lines: &mut Vec<LyricLine>) {
    lines.retain(|line| line.t <= 31_536_000_000);
    lines.sort_by_key(|line| line.t);
    lines.truncate(LYRICS_LINE_CAP);
    for line in lines.iter_mut() {
        line.text = truncate_bytes(line.text.trim(), LYRICS_LINE_BYTES);
    }
    lines.retain(|line| !line.text.is_empty());
}

fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn lyrics_client() -> Result<&'static reqwest::Client, LyricsFetchStatus> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        // The updater links this provider already, but it only installs it as
        // the process default when it runs a check. A lyric lookup can happen
        // first, and `rustls-no-provider` panics without a default.
        let _ = rustls::crypto::ring::default_provider().install_default();
        reqwest::Client::builder()
            .timeout(LYRICS_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(LYRICS_USER_AGENT)
            .build()
            .ok()
    });
    client.as_ref().ok_or(LyricsFetchStatus::Error)
}

fn fetch_card(generation: &str, track_key: &str) -> Result<LyricsCard, LyricsFetchStatus> {
    if track_key.trim().is_empty() || track_key.len() > LYRICS_MAX_TRACK_KEY {
        return Err(LyricsFetchStatus::Unsupported);
    }
    let list = media_list(now());
    let card = list
        .cards
        .iter()
        .find(|card| card.generation == generation)
        .ok_or(LyricsFetchStatus::Stale)?;
    if card.track_key != track_key {
        return Err(LyricsFetchStatus::Stale);
    }
    Ok(LyricsCard::from_card(card))
}

fn lyrics_consent(app: &tauri::AppHandle) -> bool {
    #[cfg(not(test))]
    {
        crate::utils::get_setting_str(app, LYRICS_ONLINE_SETTING).as_deref() == Some("true")
    }
    #[cfg(test)]
    {
        let _ = app;
        false
    }
}

/// One explicit open's lookup. Consent is re-read here, and the card metadata
/// comes from the built list only, never from the caller's arguments.
pub async fn lyrics_fetch(
    app: &tauri::AppHandle,
    generation: &str,
    track_key: &str,
) -> LyricsFetchResult {
    static FETCHER: OnceLock<LyricsFetcher> = OnceLock::new();
    let fetcher = FETCHER.get_or_init(|| LyricsFetcher::new(LYRICS_ENDPOINT));
    fetcher
        .fetch(
            generation,
            track_key,
            || lyrics_consent(app),
            || fetch_card(generation, track_key),
        )
        .await
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Incoming {
    Inventory {
        snapshots: Vec<Snapshot>,
        /// Audible browser tabs. Only the YouTube connector may send them.
        #[serde(default)]
        tabs: Vec<TabInfo>,
        #[serde(default)]
        unknown_playing: bool,
        /// Opt-in: the client asks the server to drive its publish cadence,
        /// because Chromium throttles the client's own timer chain.
        #[serde(default)]
        pull: bool,
    },
    Result {
        id: String,
        status: String,
        #[serde(default)]
        snapshot: Option<Snapshot>,
    },
    Lyrics {
        session: String,
        track_id: String,
        #[serde(default)]
        synced: bool,
        #[serde(default)]
        lines: Vec<LyricLine>,
    },
}

/// Why a connector socket's loop stopped. Every arm breaks exactly where the
/// loop broke before; only the diagnostics line is new.
#[derive(Clone, Copy)]
enum CloseReason {
    ClientClosed,
    StreamEnded,
    /// The read failed; the payload names the error family only, because
    /// tungstenite's Display text can echo frame contents.
    ReadError(&'static str),
    /// The frame did not parse as `Incoming`; the payload is serde's category.
    BadJson(&'static str),
    Invalid,
    Idle,
    SendFailed,
    CommandChannelClosed,
    /// The shared state mutex was poisoned.
    StateLockFailed,
}
impl CloseReason {
    fn label(self) -> &'static str {
        match self {
            CloseReason::ClientClosed => "ClientClosed",
            CloseReason::StreamEnded => "StreamEnded",
            CloseReason::ReadError(kind) => match kind {
                "message_too_big" => "ReadError:message_too_big",
                "protocol" => "ReadError:protocol",
                "closed" => "ReadError:closed",
                "io" => "ReadError:io",
                _ => "ReadError:other",
            },
            CloseReason::BadJson(kind) => match kind {
                "syntax" => "BadJson:syntax",
                "data" => "BadJson:data",
                "eof" => "BadJson:eof",
                _ => "BadJson:io",
            },
            CloseReason::Invalid => "Invalid",
            CloseReason::Idle => "Idle",
            CloseReason::SendFailed => "SendFailed",
            CloseReason::CommandChannelClosed => "CommandChannelClosed",
            CloseReason::StateLockFailed => "StateLockFailed",
        }
    }
}
fn read_error_kind(error: &tokio_tungstenite::tungstenite::Error) -> &'static str {
    use tokio_tungstenite::tungstenite::Error;
    match error {
        Error::Capacity(_) => "message_too_big",
        Error::Protocol(_) | Error::Utf8(_) | Error::AttackAttempt => "protocol",
        Error::ConnectionClosed | Error::AlreadyClosed => "closed",
        Error::Io(_) => "io",
        _ => "other",
    }
}
fn json_error_kind(error: &serde_json::Error) -> &'static str {
    match error.classify() {
        serde_json::error::Category::Syntax => "syntax",
        serde_json::error::Category::Data => "data",
        serde_json::error::Category::Eof => "eof",
        serde_json::error::Category::Io => "io",
    }
}
/// Only an opted-in client is polled, and never faster than once per 2000 ms.
fn poll_due(pull: bool, since_last_poll_ms: u128) -> bool {
    pull && since_last_poll_ms >= 2000
}

// tokio-tungstenite's callback signature fixes Response as the Err type.
#[allow(clippy::result_large_err)]
async fn socket(
    stream: tokio::net::TcpStream,
    settings: Settings,
    state: Arc<Mutex<State>>,
    notify: Arc<dyn Fn() + Send + Sync>,
) {
    let mut source = None;
    let callback =
        |request: &Request,
         mut response: tokio_tungstenite::tungstenite::handshake::server::Response| {
            source = authenticate(request, &settings);
            if source.is_none() {
                return Err(tokio_tungstenite::tungstenite::http::Response::builder()
                    .status(401)
                    .body(None)
                    .unwrap());
            }
            response
                .headers_mut()
                .insert("Sec-WebSocket-Protocol", "bloom.v1".parse().unwrap());
            Ok(response)
        };
    // Tungstenite 0.30 also bounds pre-authentication handshake bytes (64 KiB)
    // and packets. An explicit deadline prevents idle handshakes occupying slots.
    let config = WebSocketConfig::default()
        .read_buffer_size(4096)
        .write_buffer_size(4096)
        .max_write_buffer_size(2097152)
        .max_message_size(Some(1048576))
        .max_frame_size(Some(1048576));
    let Ok(Ok(mut socket)) = tokio::time::timeout(
        Duration::from_secs(2),
        accept_hdr_async_with_config(stream, callback, Some(config)),
    )
    .await
    else {
        return;
    };
    let Some(source) = source else {
        return;
    };
    let client = uuid::Uuid::new_v4().simple().to_string();
    let (tx, mut rx) = mpsc::channel::<Value>(16);
    {
        let Ok(mut state) = state.lock() else {
            return;
        };
        if state.senders.len() >= 4 {
            return;
        }
        state.senders.insert(client.clone(), tx);
    }
    let connected_at = std::time::Instant::now();
    let mut last_message = connected_at;
    // Accepted messages drive the gap, so an idle close shows how long the
    // player had been quiet before the socket went.
    let mut last_accepted = connected_at;
    let mut messages: u32 = 0;
    let mut max_gap_ms: u128 = 0;
    // An opted-in client is polled from the tick; the connect instant starts
    // the first interval so a poll never races the handshake.
    let mut pull = false;
    let mut last_poll = connected_at;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let reason = loop {
        tokio::select! {
            incoming=socket.next()=>{
                let message=match incoming {
                    Some(Ok(message))=>message,
                    Some(Err(error))=>break CloseReason::ReadError(read_error_kind(&error)),
                    None=>break CloseReason::StreamEnded,
                };
                if message.is_close(){break CloseReason::ClientClosed;}
                if let Message::Text(text)=message {
                    let message=match serde_json::from_str::<Incoming>(&text) {
                        Ok(message)=>message,
                        Err(error)=>break CloseReason::BadJson(json_error_kind(&error)),
                    };
                    let Ok(mut state)=state.lock()else{break CloseReason::StateLockFailed;};
                    let mut wants_pull=false;
                    let valid=match message {
                        Incoming::Inventory{snapshots,tabs,unknown_playing,pull}=>{wants_pull=pull;state.inventory(&client,source,snapshots,tabs,unknown_playing,now())},
                        Incoming::Result{id,status,snapshot}=>{if id.len()>128 || status.len()>32{false}else{state.finish(&client,&id,&status,snapshot,now());true}},
                        Incoming::Lyrics{session,track_id,synced,lines}=>{
                            // A sheet is display-only, so it carries its own
                            // bounds instead of trusting the connector's.
                            state.accept_lyrics(&client,session,Lyrics{track_id,synced,lines})
                        },
                    };
                    if !valid{break CloseReason::Invalid;}
                    // The opt-in latches only once the inventory was accepted.
                    if wants_pull{pull=true;}
                    let accepted=std::time::Instant::now();
                    max_gap_ms=max_gap_ms.max(accepted.saturating_duration_since(last_accepted).as_millis());
                    last_accepted=accepted;last_message=accepted;messages=messages.saturating_add(1);
                    drop(state);notify();
                }
            },
            command=rx.recv()=>{
                let Some(command)=command else{break CloseReason::CommandChannelClosed;};
                if !matches!(tokio::time::timeout(Duration::from_secs(2),socket.send(Message::Text(command.to_string().into()))).await,Ok(Ok(()))){break CloseReason::SendFailed;}
            },
            _=tick.tick()=>{
                if last_message.elapsed()>Duration::from_secs(8){break CloseReason::Idle;}
                // The idle rule and reap keep running whether or not a poll is due.
                if poll_due(pull,last_poll.elapsed().as_millis()){
                    if !matches!(tokio::time::timeout(Duration::from_secs(2),socket.send(Message::Text(r#"{"op":"poll"}"#.into()))).await,Ok(Ok(()))){break CloseReason::SendFailed;}
                    last_poll=std::time::Instant::now();
                }
                if let Ok(mut state)=state.lock(){state.reap(now());}
            }
        }
    };
    record_close(
        card_source(source),
        reason.label(),
        connected_at.elapsed().as_millis(),
        messages,
        max_gap_ms,
    );
    if let Ok(mut state) = state.lock() {
        state.disconnect(&client);
    }
    notify();
}

pub fn start(app: &tauri::AppHandle) -> Result<(), String> {
    use std::io::Read;
    let directory = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Media connector folder unavailable.")?;
    std::fs::create_dir_all(&directory).map_err(|_| "Media connector folder unavailable.")?;
    let path = directory.join("media-connectors.json");
    let existing = path.exists();
    let mut settings = if existing {
        let mut text = String::new();
        std::fs::File::open(&path)
            .map_err(|_| "Media connector configuration unavailable.")?
            .take(4097)
            .read_to_string(&mut text)
            .map_err(|_| "Media connector configuration unavailable.")?;
        if text.len() > 4096 {
            return Err("Media connector configuration is invalid.".into());
        }
        serde_json::from_str::<Settings>(&text)
            .map_err(|_| "Media connector configuration is invalid.")?
    } else {
        Settings {
            port: 0,
            spotify: uuid::Uuid::new_v4().simple().to_string(),
            youtube: uuid::Uuid::new_v4().simple().to_string(),
        }
    };
    if settings.spotify.len() != 32
        || settings.youtube.len() != 32
        || settings.spotify == settings.youtube
    {
        return Err("Media connector configuration is invalid.".into());
    }
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, settings.port))
        .map_err(|_| "Media connector port unavailable.")?;
    settings.port = listener
        .local_addr()
        .map_err(|_| "Media connector address unavailable.")?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|_| "Media connector listener unavailable.")?;
    if !existing {
        let temp = directory.join("media-connectors.json.tmp");
        std::fs::write(
            &temp,
            serde_json::to_vec(&settings)
                .map_err(|_| "Media connector configuration unavailable.")?,
        )
        .map_err(|_| "Media connector configuration unavailable.")?;
        std::fs::rename(temp, path).map_err(|_| "Media connector configuration unavailable.")?;
    }
    let handle = app.clone();
    let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        REFRESH.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = handle.emit("media-queue-update", ());
    });
    let state = Arc::clone(shared());
    tauri::async_runtime::spawn(async move {
        let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
            return;
        };
        let slots = Arc::new(tokio::sync::Semaphore::new(4));
        loop {
            if crate::state::SHUTTING_DOWN.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            match listener.accept().await {
                Ok((stream, _)) => {
                    let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let (settings, state, notify) =
                        (settings.clone(), Arc::clone(&state), Arc::clone(&notify));
                    tauri::async_runtime::spawn(async move {
                        let _slot = slot;
                        socket(stream, settings, state, notify).await;
                    });
                }
                Err(err) => {
                    // A transient accept failure must not end the connector for the
                    // rest of the session, so log it and retry instead of exiting.
                    crate::diagnostics::record(
                        "media_bridge",
                        &format!("connector accept error: {err}"),
                    );
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_result_after_the_deadline_is_uncertain_even_before_the_timer_tick() {
        let (mut s, mut rx) = state();
        let mut reply = s
            .prepare(
                "conn:tab/document/player",
                "select",
                Some("1"),
                Some("1:BBBBBBBBBBB"),
                None,
                101,
            )
            .unwrap();
        let cmd = rx.try_recv().unwrap();
        let mut observed = s.broker.clients["conn"].inventory[0].clone();
        observed.current_id = "1:BBBBBBBBBBB".into();
        observed.observed_ms = 5102;
        s.finish(
            "conn",
            cmd["id"].as_str().unwrap(),
            "confirmed",
            Some(observed),
            5102,
        );
        assert_eq!(reply.try_recv().unwrap(), "uncertain");
    }
    #[test]
    fn uncertainty_does_not_retain_sessions_removed_from_a_connected_source() {
        let (mut s, _rx) = state();
        s.uncertain.insert("conn:removed-session".into(), 100);
        let mut snapshot = s.broker.clients["conn"].inventory[0].clone();
        snapshot.observed_ms = 102;
        assert!(s.inventory("conn", Source::Youtube, vec![snapshot], vec![], false, 102));
        assert!(s.uncertain.is_empty());
    }
    #[test]
    fn handshake_requires_source_secret_origin_and_loopback_host() {
        let settings = Settings {
            port: 39641,
            spotify: "s".repeat(32),
            youtube: "y".repeat(32),
        };
        let request = |path: &str, host: &str, origin: &str, secret: &str| {
            Request::builder()
                .uri(path)
                .header("Host", host)
                .header("Origin", origin)
                .header("Sec-WebSocket-Protocol", format!("bloom.v1, {secret}"))
                .body(())
                .unwrap()
        };
        assert_eq!(
            authenticate(
                &request(
                    "/spotify",
                    "127.0.0.1:39641",
                    "https://xpui.app.spotify.com",
                    &settings.spotify
                ),
                &settings
            ),
            Some(Source::Spotify)
        );
        assert!(authenticate(
            &request(
                "/spotify",
                "evil.example",
                "https://xpui.app.spotify.com",
                &settings.spotify
            ),
            &settings
        )
        .is_none());
        assert!(authenticate(
            &request(
                "/spotify",
                "127.0.0.1:39641",
                "https://www.youtube.com",
                &settings.spotify
            ),
            &settings
        )
        .is_none());
        assert!(authenticate(
            &request(
                "/youtube",
                "127.0.0.1:39641",
                "https://xpui.app.spotify.com",
                &settings.youtube
            ),
            &settings
        )
        .is_none());
        assert_eq!(
            authenticate(
                &request(
                    "/youtube",
                    "127.0.0.1:39641",
                    &format!("chrome-extension://{}", "a".repeat(32)),
                    &settings.youtube
                ),
                &settings
            ),
            Some(Source::Youtube)
        );
        assert!(authenticate(
            &request(
                "/youtube",
                "127.0.0.1:39641",
                &format!("chrome-extension://{}", "a".repeat(32)),
                &settings.spotify
            ),
            &settings
        )
        .is_none());
    }
    fn state() -> (State, mpsc::Receiver<Value>) {
        let mut state = State::default();
        let (tx, rx) = mpsc::channel(16);
        let snapshot = Snapshot {
            session: "tab/document/player".into(),
            revision: "1".into(),
            current_id: "0:AAAAAAAAAAA".into(),
            title: "Current".into(),
            is_playing: true,
            queue_available: true,
            entries: vec![Entry {
                id: "1:BBBBBBBBBBB".into(),
                title: "Next".into(),
                index: Some(1),
                video_id: Some("BBBBBBBBBBB".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        state
            .broker
            .update("conn", Source::Youtube, vec![snapshot], false, 100);
        state.senders.insert("conn".into(), tx);
        (state, rx)
    }
    fn state_with(broker: Broker) -> State {
        State {
            broker,
            ..State::default()
        }
    }
    fn spotify_snapshot(current_id: &str, seek_enabled: bool, duration_ms: i64) -> Snapshot {
        spotify_snapshot_at(current_id, seek_enabled, duration_ms, 100)
    }
    fn spotify_snapshot_at(
        current_id: &str,
        seek_enabled: bool,
        duration_ms: i64,
        observed_ms: u64,
    ) -> Snapshot {
        Snapshot {
            session: "song".into(),
            revision: "1".into(),
            current_id: current_id.into(),
            title: "Song".into(),
            is_playing: true,
            duration_ms,
            seek_enabled,
            queue_available: true,
            observed_ms,
            ..Default::default()
        }
    }
    fn spotify_state(current_id: &str, seek_enabled: bool, duration_ms: i64) -> State {
        let mut state = State::default();
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot(current_id, seek_enabled, duration_ms)],
            false,
            100
        ));
        state
    }
    fn sheet(track_id: &str) -> Lyrics {
        Lyrics {
            track_id: track_id.into(),
            synced: true,
            lines: vec![LyricLine {
                t: 0,
                text: track_id.into(),
            }],
        }
    }
    #[test]
    fn dispatch_uses_stored_entry_and_excludes_conflicting_clicks() {
        let (mut state, mut rx) = state();
        let _reply = state
            .prepare(
                "conn:tab/document/player",
                "select",
                Some("1"),
                Some("1:BBBBBBBBBBB"),
                None,
                101,
            )
            .unwrap();
        let cmd = rx.try_recv().unwrap();
        assert_eq!(cmd["entry"]["video_id"], "BBBBBBBBBBB");
        assert_eq!(cmd["session"], "tab/document/player");
        assert!(state
            .prepare("conn:tab/document/player", "next", None, None, None, 102)
            .is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn rejects_invalid_actions_and_stale_rows_without_dispatch() {
        let (mut state, mut rx) = state();
        assert!(state
            .prepare("conn:tab/document/player", "shell", None, None, None, 101)
            .is_err());
        assert!(state
            .prepare(
                "conn:tab/document/player",
                "select",
                Some("0"),
                Some("1:BBBBBBBBBBB"),
                None,
                101
            )
            .is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn confirmed_selection_requires_observed_occurrence_playing() {
        let (mut s, mut rx) = state();
        let mut reply = s
            .prepare(
                "conn:tab/document/player",
                "select",
                Some("1"),
                Some("1:BBBBBBBBBBB"),
                None,
                101,
            )
            .unwrap();
        let cmd = rx.try_recv().unwrap();
        let wrong = s.broker.clients["conn"].inventory[0].clone();
        s.finish(
            "conn",
            cmd["id"].as_str().unwrap(),
            "confirmed",
            Some(wrong),
            102,
        );
        assert_eq!(reply.try_recv().unwrap(), "uncertain");
    }
    #[test]
    fn timeout_is_uncertain_and_does_not_dispatch_a_retry() {
        let (mut s, mut rx) = state();
        let mut reply = s
            .prepare(
                "conn:tab/document/player",
                "select",
                Some("1"),
                Some("1:BBBBBBBBBBB"),
                None,
                101,
            )
            .unwrap();
        rx.try_recv().unwrap();
        s.reap(5102);
        assert_eq!(reply.try_recv().unwrap(), "uncertain");
        assert!(s
            .prepare("conn:tab/document/player", "next", None, None, None, 5103)
            .is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn unknown_or_late_results_cannot_replace_the_current_snapshot() {
        let (mut s, _rx) = state();
        let mut old = s.broker.clients["conn"].inventory[0].clone();
        old.title = "Old result".into();
        s.finish("conn", "unknown", "confirmed", Some(old), 102);
        assert_eq!(s.broker.clients["conn"].inventory[0].title, "Current");
    }
    #[test]
    fn real_loopback_socket_routes_an_occurrence_and_cleans_up_on_disconnect() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async{
            use tokio_tungstenite::tungstenite::client::IntoClientRequest;
            let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port=listener.local_addr().unwrap().port();let config=Settings{port,spotify:"s".repeat(32),youtube:"y".repeat(32)};
            let state=Arc::new(Mutex::new(State::default()));let event=Arc::new(tokio::sync::Notify::new());
            let worker={let state=Arc::clone(&state);let event=Arc::clone(&event);let config=config.clone();tokio::spawn(async move{
                let(stream,_)=listener.accept().await.unwrap();socket(stream,config,state,Arc::new(move||event.notify_one())).await;
            })};
            let mut request=format!("ws://127.0.0.1:{port}/spotify").into_client_request().unwrap();
            request.headers_mut().insert("Origin","https://xpui.app.spotify.com".parse().unwrap());
            request.headers_mut().insert("Sec-WebSocket-Protocol",format!("bloom.v1, {}",config.spotify).parse().unwrap());
            let stream=tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST,port)).await.unwrap();
            let(mut client,_)=tokio_tungstenite::client_async(request,stream).await.unwrap();
            let mut snapshot=Snapshot{session:"spotify-instance".into(),revision:"r1".into(),title:"Before".into(),current_id:"old".into(),is_playing:true,queue_available:true,observed_ms:now(),
                entries:vec![Entry{id:"q2".into(),title:"Target".into(),uid:Some("q2".into()),uri:Some("spotify:track:a".into()),..Default::default()}],..Default::default()};
            client.send(Message::Text(json!({"op":"inventory","snapshots":[snapshot]}).to_string().into())).await.unwrap();
            tokio::time::timeout(Duration::from_secs(2),event.notified()).await.unwrap();
            let generation=state.lock().unwrap().broker.active(now()).unwrap().generation;
            let reply=state.lock().unwrap().prepare(&generation,"select",Some("r1"),Some("q2"),None,now()).unwrap();
            let command=tokio::time::timeout(Duration::from_secs(2),client.next()).await.unwrap().unwrap().unwrap();
            let command:Value=serde_json::from_str(command.to_text().unwrap()).unwrap();assert_eq!(command["entry"]["uid"],"q2");
            snapshot.current_id="q2".into();snapshot.title="Target".into();snapshot.entries.clear();snapshot.revision="r2".into();snapshot.observed_ms=now();
            client.send(Message::Text(json!({"op":"result","id":command["id"],"status":"confirmed","snapshot":snapshot}).to_string().into())).await.unwrap();
            assert_eq!(tokio::time::timeout(Duration::from_secs(2),reply).await.unwrap().unwrap(),"confirmed");
            client.close(None).await.unwrap();tokio::time::timeout(Duration::from_secs(2),worker).await.unwrap().unwrap();
            assert!(state.lock().unwrap().broker.clients.is_empty());assert!(state.lock().unwrap().pending.is_empty());
        });
    }
    async fn bridge() -> (Settings, Arc<Mutex<State>>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Settings {
            port,
            spotify: "s".repeat(32),
            youtube: "y".repeat(32),
        };
        let state = Arc::new(Mutex::new(State::default()));
        let event = Arc::new(tokio::sync::Notify::new());
        let worker = {
            let state = Arc::clone(&state);
            let event = Arc::clone(&event);
            let config = config.clone();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                socket(stream, config, state, Arc::new(move || event.notify_one())).await;
            })
        };
        (config, state, worker)
    }
    async fn bridge_client(
        config: &Settings,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let port = config.port;
        let mut request = format!("ws://127.0.0.1:{port}/spotify")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("Origin", "https://xpui.app.spotify.com".parse().unwrap());
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            format!("bloom.v1, {}", config.spotify).parse().unwrap(),
        );
        let stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        tokio_tungstenite::client_async(request, stream)
            .await
            .unwrap()
            .0
    }
    fn inventory(pull: Option<bool>) -> String {
        let snapshot = Snapshot {
            session: "spotify-instance".into(),
            revision: "r1".into(),
            title: "Song".into(),
            current_id: "old".into(),
            is_playing: true,
            queue_available: true,
            observed_ms: now(),
            ..Default::default()
        };
        let mut message = json!({"op":"inventory","snapshots":[snapshot]});
        if let Some(pull) = pull {
            message["pull"] = json!(pull);
        }
        message.to_string()
    }
    async fn next_poll(
        client: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) -> Value {
        let message = tokio::time::timeout(Duration::from_secs(3), client.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(message.to_text().unwrap()).unwrap()
    }
    #[test]
    fn an_opted_in_client_is_polled_about_every_two_seconds() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (config, state, worker) = bridge().await;
                let mut client = bridge_client(&config).await;
                client
                    .send(Message::Text(inventory(Some(true)).into()))
                    .await
                    .unwrap();
                assert_eq!(next_poll(&mut client).await, json!({"op":"poll"}));
                let polled = std::time::Instant::now();
                // The reply to a poll is another inventory; the next poll follows it.
                client
                    .send(Message::Text(inventory(Some(true)).into()))
                    .await
                    .unwrap();
                assert_eq!(next_poll(&mut client).await, json!({"op":"poll"}));
                assert!(polled.elapsed() >= Duration::from_millis(1900));
                assert_eq!(state.lock().unwrap().broker.clients.len(), 1);
                client.close(None).await.unwrap();
                tokio::time::timeout(Duration::from_secs(2), worker)
                    .await
                    .unwrap()
                    .unwrap();
            });
    }
    #[test]
    fn a_client_that_never_opts_in_receives_no_poll_and_stays_connected() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (config, state, worker) = bridge().await;
                let mut client = bridge_client(&config).await;
                client
                    .send(Message::Text(inventory(None).into()))
                    .await
                    .unwrap();
                assert!(tokio::time::timeout(Duration::from_secs(3), client.next())
                    .await
                    .is_err());
                assert_eq!(state.lock().unwrap().broker.clients.len(), 1);
                client.close(None).await.unwrap();
                tokio::time::timeout(Duration::from_secs(2), worker)
                    .await
                    .unwrap()
                    .unwrap();
            });
    }
    #[test]
    fn polling_needs_the_opt_in_and_two_seconds_since_the_last_poll() {
        assert!(!poll_due(false, 0));
        assert!(!poll_due(false, 10_000));
        assert!(!poll_due(true, 0));
        assert!(!poll_due(true, 1999));
        assert!(poll_due(true, 2000));
        assert!(poll_due(true, 2001));
    }
    #[test]
    fn card_list_marks_the_resolved_primary() {
        let (state, _rx) = state();
        let list = build(&state, 101);
        assert_eq!(list.cards.len(), 1);
        assert_eq!(list.cards[0].generation, "conn:tab/document/player");
        assert_eq!(list.cards[0].source, "YouTube");
        assert!(list.cards[0].primary && list.cards[0].queue);
        assert!(list.cards[0].artwork.is_none() && !list.other_audio);
    }
    fn native(generation: &str) -> MediaCard {
        MediaCard {
            generation: generation.into(),
            source: "Windows".into(),
            app: "Edge".into(),
            title: "Native".into(),
            artist: "Artist".into(),
            is_playing: true,
            artwork: None,
            position_ms: 1,
            duration_ms: 2,
            seek_enabled: true,
            position_updated_at: 1,
            lyrics: None,
            track_key: String::new(),
            lyrics_lookup_eligible: false,
            queue: false,
            primary: false,
            kind: "player".into(),
            muted: false,
            family: None,
        }
    }
    #[test]
    fn native_cards_follow_the_connector_cards_in_generation_order() {
        let (mut state, _rx) = state();
        let mut first = native("a");
        first.artwork = Some(vec!["data:image/png;base64,AA==".into()]);
        state.native_cards = vec![first, native("b")];
        let list = build(&state, 101);
        assert_eq!(list.cards.len(), 3);
        assert_eq!(list.cards[0].generation, "conn:tab/document/player");
        assert_eq!(list.cards[1].generation, "a");
        assert_eq!(list.cards[2].generation, "b");
        assert_eq!(list.cards[1].source, "Windows");
        assert!(!list.cards[1].queue && list.cards[1].is_playing);
        assert_eq!(
            list.cards[1].artwork,
            Some(vec!["data:image/png;base64,AA==".into()])
        );
        // A published order the thread did not sort must not move cards.
        state.native_cards = vec![native("b"), native("a")];
        let reversed = build(&state, 101);
        assert_eq!(reversed.cards[1].generation, "a");
        assert_eq!(reversed.cards[2].generation, "b");
    }
    #[test]
    fn published_native_generations_are_addressable_and_unknown_ones_are_not() {
        native_update(NativeHint::default(), "primary-generation");
        set_native_cards(vec![]);
        assert!(playing_sources_now(now()).is_empty());
        assert!(native_allowed("primary-generation"));
        assert!(!native_allowed("unknown"));
        set_native_cards(vec![native("card-generation")]);
        assert!(native_allowed("card-generation"));
        assert!(native_allowed("primary-generation"));
        assert!(!native_allowed("unknown"));
        set_native_cards(vec![]);
    }
    #[test]
    fn only_a_playing_connector_family_represents_a_windows_session() {
        // A playing connector card for the family's source owns the session.
        assert!(connector_represented(
            Some(Source::Spotify),
            &[Source::Spotify]
        ));
        assert!(connector_represented(
            Some(Source::Youtube),
            &[Source::Youtube]
        ));
        // A stale connector shows no playing card, so the session stays native.
        assert!(!connector_represented(Some(Source::Spotify), &[]));
        assert!(!connector_represented(Some(Source::Youtube), &[]));
        // A live client with no card of its own (a non-YouTube Brave tab) is not
        // a playing target either, so the other family's session is native.
        assert!(!connector_represented(
            Some(Source::Youtube),
            &[Source::Spotify]
        ));
        assert!(!connector_represented(
            Some(Source::Spotify),
            &[Source::Youtube]
        ));
        // No connector family can own Edge, Chrome or VLC sessions.
        assert!(!connector_represented(
            None,
            &[Source::Spotify, Source::Youtube]
        ));
    }
    #[test]
    fn a_fresh_connector_without_a_playing_card_does_not_represent_its_family() {
        let mut broker = Broker::default();
        let spotify = Snapshot {
            session: "spotify:track".into(),
            revision: "1".into(),
            current_id: "0:AAAAAAAAAAA".into(),
            title: "Song".into(),
            is_playing: true,
            observed_ms: 100,
            ..Default::default()
        };
        assert!(broker.update("sp", Source::Spotify, vec![spotify], false, 100));
        // The YouTube connector is fresh but heard a tab it cannot attribute.
        assert!(broker.update("yt", Source::Youtube, vec![], true, 100));
        let playing = playing_sources(&broker, 101);
        assert_eq!(playing, vec![Source::Spotify]);
        assert!(connector_represented(Some(Source::Spotify), &playing));
        assert!(!connector_represented(Some(Source::Youtube), &playing));
    }
    #[test]
    fn list_equality_treats_a_retitled_native_card_as_a_change() {
        let list = MediaList {
            cards: vec![native("card")],
            other_audio: false,
        };
        assert!(same_list(&list, &list.clone()));
        let mut retitled = list.clone();
        retitled.cards[0].title = "Other".into();
        assert!(!same_list(&list, &retitled));
    }
    #[test]
    fn list_equality_ignores_only_small_position_drift() {
        let (state, _rx) = state();
        let list = build(&state, 101);
        let mut same = list.clone();
        same.cards[0].position_ms += 1000;
        same.cards[0].position_updated_at = 9000;
        assert!(same_list(&list, &same));
        same.cards[0].position_ms += 1;
        assert!(!same_list(&list, &same));
        let mut retitled = list.clone();
        retitled.cards[0].title = "Other".into();
        assert!(!same_list(&list, &retitled));
    }
    #[test]
    fn close_logging_repeats_only_after_the_interval_or_a_new_reason() {
        // The first close for a source always logs.
        assert!(should_log_close(&None, "Idle", 0));
        let last = Some(("Idle".to_string(), 1_000));
        // The same reason inside the interval is suppressed.
        assert!(!should_log_close(&last, "Idle", 0));
        assert!(!should_log_close(&last, "Idle", 29_999));
        // At the interval the line returns, carrying the suppressed count.
        assert!(should_log_close(&last, "Idle", 30_000));
        // A changed reason always logs, however soon it follows.
        assert!(should_log_close(&last, "ReadError:io", 0));
    }
    #[test]
    fn close_detail_is_content_free_and_names_the_source_and_reason() {
        let detail = close_detail("Spotify", "ReadError:io", 18_750, 4, 8_100, 0);
        assert_eq!(
            detail,
            "source=Spotify reason=ReadError:io lifetime_ms=18750 messages=4 max_gap_ms=8100"
        );
        // A suppressed run appends its count; nothing else may appear.
        let suppressed = close_detail("YouTube", "Idle", 30_000, 0, 0, 7);
        assert_eq!(
            suppressed,
            "source=YouTube reason=Idle lifetime_ms=30000 messages=0 max_gap_ms=0 suppressed=7"
        );
        for detail in [&detail, &suppressed] {
            assert!(detail.split(' ').all(|field| {
                let (key, _) = field.split_once('=').unwrap();
                [
                    "source",
                    "reason",
                    "lifetime_ms",
                    "messages",
                    "max_gap_ms",
                    "suppressed",
                ]
                .contains(&key)
            }));
        }
    }
    #[test]
    fn json_failures_are_classified_without_the_error_text() {
        let kind =
            |text: &str| json_error_kind(&serde_json::from_str::<Incoming>(text).err().unwrap());
        assert_eq!(kind(r#"{"op":}"#), "syntax");
        assert_eq!(kind(r#"{"op":"nope"}"#), "data");
        assert_eq!(kind(""), "eof");
        assert_eq!(kind("{"), "eof");
    }
    #[test]
    fn read_failures_are_classified_without_the_error_text() {
        use tokio_tungstenite::tungstenite::error::CapacityError;
        use tokio_tungstenite::tungstenite::Error;
        let too_big = Error::Capacity(CapacityError::MessageTooLong {
            size: 2,
            max_size: 1,
        });
        assert_eq!(read_error_kind(&too_big), "message_too_big");
        assert_eq!(
            read_error_kind(&Error::Io(std::io::Error::from(
                std::io::ErrorKind::ConnectionReset
            ))),
            "io"
        );
        assert_eq!(read_error_kind(&Error::ConnectionClosed), "closed");
        assert_eq!(read_error_kind(&Error::AttackAttempt), "protocol");
        assert_eq!(
            read_error_kind(&Error::WriteBufferFull(Box::new(Message::text("")))),
            "other"
        );
    }
    #[test]
    fn app_names_come_from_the_smtc_app_id_not_from_the_source() {
        for (aumid, expected) in [
            ("spotify.exe", "Spotify"),
            ("Spotify", "Spotify"),
            ("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "Spotify"),
            ("brave.exe", "Brave"),
            ("Brave", "Brave"),
            ("Brave.5UPU3OQA2NIDBH5RNJ7GS34UL4", "Brave"),
            ("MSEdge", "Edge"),
            ("msedge.exe", "Edge"),
            (
                "Microsoft.MicrosoftEdge_8wekyb3d8bbwe!MicrosoftEdge",
                "Edge",
            ),
            ("Chrome", "Chrome"),
            ("chrome.exe", "Chrome"),
            ("308046B0AF4A39CB", "Firefox"),
            ("firefox.exe", "Firefox"),
            (r"C:\Program Files\VideoLAN\VLC\vlc.exe", "VLC"),
            ("SomeApp.exe", "SomeApp"),
            ("", "Media"),
        ] {
            assert_eq!(app_display_name(aumid), expected, "aumid={aumid:?}");
        }
    }
    #[test]
    fn a_connector_card_names_its_app() {
        let (state, _rx) = state();
        let list = build(&state, 101);
        assert_eq!(list.cards[0].app, "YouTube");
        let mut broker = Broker::default();
        broker.update(
            "sp",
            Source::Spotify,
            vec![Snapshot {
                session: "spotify:track".into(),
                revision: "1".into(),
                title: "Song".into(),
                is_playing: true,
                observed_ms: 100,
                ..Default::default()
            }],
            false,
            100,
        );
        assert_eq!(build(&state_with(broker), 101).cards[0].app, "Spotify");
    }
    #[test]
    fn a_brave_windows_card_suppresses_the_other_audio_note() {
        let (mut state, _rx) = state();
        // A fresh client that heard audio it could not attribute.
        assert!(state
            .broker
            .update("yt", Source::Youtube, vec![], true, 100));
        assert!(build(&state, 101).other_audio);
        let mut brave = native("brave");
        brave.family = Some(Source::Youtube);
        state.native_cards = vec![brave];
        assert!(!build(&state, 101).other_audio);
        // A Windows player from another family leaves the note alone.
        let mut vlc = native("vlc");
        vlc.family = None;
        state.native_cards = vec![vlc];
        assert!(build(&state, 101).other_audio);
    }
    #[test]
    fn list_equality_treats_a_renamed_app_as_a_change() {
        let (state, _rx) = state();
        let list = build(&state, 101);
        let mut renamed = list.clone();
        renamed.cards[0].app = "Brave".into();
        assert!(!same_list(&list, &renamed));
    }
    #[test]
    fn spotify_art_comes_only_from_one_spotify_session() {
        assert_eq!(spotify_art_session(&[]), None);
        assert_eq!(spotify_art_session(&[None, Some(Source::Youtube)]), None);
        assert_eq!(spotify_art_session(&[None, Some(Source::Spotify)]), Some(1));
        // Two Spotify players cannot say whose cover belongs on the card.
        assert_eq!(
            spotify_art_session(&[Some(Source::Spotify), Some(Source::Spotify)]),
            None
        );
        assert_eq!(
            spotify_art_session(&[Some(Source::Youtube), Some(Source::Spotify), None]),
            Some(1)
        );
    }
    fn playing_youtube() -> Snapshot {
        Snapshot {
            session: "video".into(),
            revision: "1".into(),
            current_id: "0:AAAAAAAAAAA".into(),
            title: "Video".into(),
            is_playing: true,
            queue_available: true,
            observed_ms: 100,
            ..Default::default()
        }
    }
    fn tab(id: i64, window: i64, muted: bool) -> TabInfo {
        TabInfo {
            id,
            title: format!("Tab {id}"),
            site: "example.com".into(),
            muted,
            window,
        }
    }
    #[test]
    fn tab_cards_follow_players_and_precede_windows_cards() {
        let mut broker = Broker::default();
        assert!(broker
            .try_update_tabs(
                "yt",
                Source::Youtube,
                vec![playing_youtube()],
                vec![tab(9, 2, true), tab(3, 1, false), tab(5, 1, false)],
                false,
                100
            )
            .is_ok());
        let mut state = state_with(broker);
        state.native_cards = vec![native("native-1")];
        let list = build(&state, 101);
        let order: Vec<_> = list
            .cards
            .iter()
            .map(|c| (c.kind.as_str(), c.generation.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                ("player", "yt:video"),
                ("tab", "yt:tab:3"),
                ("tab", "yt:tab:5"),
                ("tab", "yt:tab:9"),
                ("player", "native-1"),
            ]
        );
        let tab = &list.cards[1];
        assert_eq!(tab.source, "Tab");
        assert_eq!(tab.app, "Brave");
        assert_eq!(tab.title, "Tab 3");
        assert_eq!(tab.artist, "example.com");
        assert!(tab.is_playing && !tab.seek_enabled && !tab.queue && !tab.primary);
        assert!(tab.artwork.is_none() && tab.duration_ms == 0 && tab.position_ms == 0);
        assert!(!tab.muted);
        assert!(list.cards[3].muted);
        // Player cards keep their old shape: a player, never muted.
        assert_eq!(list.cards[0].kind, "player");
        assert!(!list.cards[0].muted);
        assert!(list.cards[0].queue);
    }
    #[test]
    fn stale_tabs_leave_the_card_list() {
        let mut broker = Broker::default();
        assert!(broker
            .try_update_tabs(
                "yt",
                Source::Youtube,
                vec![],
                vec![tab(1, 1, false)],
                false,
                100
            )
            .is_ok());
        assert_eq!(tab_cards(&broker, 6099).len(), 1);
        assert!(tab_cards(&broker, 6100).is_empty());
        assert!(build(&state_with(broker), 6100).cards.is_empty());
    }
    #[test]
    fn a_fresh_tab_list_represents_the_youtube_family() {
        let mut broker = Broker::default();
        assert!(broker
            .try_update_tabs(
                "yt",
                Source::Youtube,
                vec![],
                vec![tab(1, 1, false)],
                false,
                100
            )
            .is_ok());
        let playing = playing_sources(&broker, 101);
        assert_eq!(playing, vec![Source::Youtube]);
        assert!(connector_represented(Some(Source::Youtube), &playing));
        // Spotify keeps its old rule: no playing card, no representation.
        assert!(!connector_represented(Some(Source::Spotify), &playing));
        // A stale tab list stops representing the family.
        assert!(playing_sources(&broker, 6100).is_empty());
    }
    #[test]
    fn list_equality_treats_a_muted_flip_as_a_change() {
        let mut broker = Broker::default();
        assert!(broker
            .try_update_tabs(
                "yt",
                Source::Youtube,
                vec![],
                vec![tab(1, 1, false)],
                false,
                100
            )
            .is_ok());
        let list = build(&state_with(broker), 101);
        assert!(same_list(&list, &list.clone()));
        let mut muted = list.clone();
        muted.cards[0].muted = true;
        assert!(!same_list(&list, &muted));
    }
    #[test]
    fn card_carries_matching_connector_lyrics() {
        let mut state = spotify_state("a", true, 30_000);
        assert!(state.accept_lyrics("sp", "song".into(), sheet("a")));
        let list = build(&state, 101);
        let card = list
            .cards
            .iter()
            .find(|card| card.generation == "sp:song")
            .unwrap();
        assert_eq!(card.track_key, "a");
        assert_eq!(card.lyrics.as_ref(), Some(&sheet("a")));
    }
    #[test]
    fn card_drops_lyrics_after_track_change() {
        let mut state = spotify_state("a", true, 30_000);
        assert!(state.accept_lyrics("sp", "song".into(), sheet("a")));
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot_at("b", true, 30_000, 101)],
            false,
            101
        ));
        let list = build(&state, 102);
        let card = list
            .cards
            .iter()
            .find(|card| card.generation == "sp:song")
            .unwrap();
        assert_eq!(card.track_key, "b");
        assert!(card.lyrics.is_none());
    }
    #[test]
    fn card_never_reuses_older_track_sheet_after_a_b_a() {
        let mut state = spotify_state("a", true, 30_000);
        assert!(state.accept_lyrics("sp", "song".into(), sheet("a")));
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot_at("b", true, 30_000, 101)],
            false,
            101
        ));
        assert!(state.accept_lyrics("sp", "song".into(), sheet("b")));
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot_at("a", true, 30_000, 102)],
            false,
            102
        ));
        let list = build(&state, 103);
        let card = list
            .cards
            .iter()
            .find(|card| card.generation == "sp:song")
            .unwrap();
        assert_eq!(card.track_key, "a");
        assert!(card.lyrics.is_none());
    }
    #[test]
    fn card_reuses_sheet_when_returning_track_is_still_stored() {
        let mut state = spotify_state("a", true, 30_000);
        assert!(state.accept_lyrics("sp", "song".into(), sheet("a")));
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot_at("b", true, 30_000, 101)],
            false,
            101
        ));
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot_at("a", true, 30_000, 102)],
            false,
            102
        ));
        let list = build(&state, 103);
        let card = list
            .cards
            .iter()
            .find(|card| card.generation == "sp:song")
            .unwrap();
        assert_eq!(card.lyrics.as_ref(), Some(&sheet("a")));
    }
    #[test]
    fn card_accepts_fresh_sheet_after_a_b_a() {
        let mut state = spotify_state("a", true, 30_000);
        assert!(state.accept_lyrics("sp", "song".into(), sheet("a")));
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot_at("b", true, 30_000, 101)],
            false,
            101
        ));
        assert!(state.accept_lyrics("sp", "song".into(), sheet("b")));
        assert!(state.broker.update(
            "sp",
            Source::Spotify,
            vec![spotify_snapshot_at("a", true, 30_000, 102)],
            false,
            102
        ));
        assert!(state.accept_lyrics("sp", "song".into(), sheet("a")));
        let list = build(&state, 103);
        let card = list
            .cards
            .iter()
            .find(|card| card.generation == "sp:song")
            .unwrap();
        assert_eq!(card.lyrics.as_ref(), Some(&sheet("a")));
    }
    #[test]
    fn tab_card_never_carries_lyrics() {
        let mut state = State::default();
        assert!(state
            .broker
            .try_update_tabs(
                "yt",
                Source::Youtube,
                vec![playing_youtube()],
                vec![tab(1, 1, false)],
                false,
                100
            )
            .is_ok());
        assert!(state.accept_lyrics("yt", "video".into(), sheet("0:AAAAAAAAAAA")));
        let list = build(&state, 101);
        let tab = list.cards.iter().find(|card| card.kind == "tab").unwrap();
        assert!(tab.lyrics.is_none());
        assert_eq!(tab.track_key, "");
    }
    #[test]
    fn lyrics_projection_does_not_deadlock() {
        let mut state = shared().lock().unwrap();
        assert!(state.broker.update(
            "deadlock",
            Source::Spotify,
            vec![spotify_snapshot_at("a", true, 30_000, now())],
            false,
            now()
        ));
        assert!(state.accept_lyrics("deadlock", "song".into(), sheet("a")));
        drop(state);
        // Both reacquire the shared lock; a `build` that locked again would hang.
        let list = media_list(now());
        let card = list
            .cards
            .iter()
            .find(|card| card.generation == "deadlock:song")
            .unwrap();
        assert!(card.lyrics.is_some());
        assert!(lyrics_for("deadlock:song", "a").is_some());
        shared().lock().unwrap().disconnect("deadlock");
    }
    #[test]
    fn same_list_changes_when_lyrics_arrive() {
        let state = spotify_state("a", true, 30_000);
        let list = build(&state, 101);
        let mut with_sheet = list.clone();
        with_sheet.cards[0].lyrics = Some(sheet("a"));
        assert!(!same_list(&list, &with_sheet));
    }
    #[test]
    fn same_list_changes_when_track_key_changes() {
        let state = spotify_state("a", true, 30_000);
        let list = build(&state, 101);
        let mut moved = list.clone();
        moved.cards[0].track_key = "b".into();
        assert!(!same_list(&list, &moved));
    }
    #[test]
    fn same_list_ignores_position_within_one_second() {
        let state = spotify_state("a", true, 30_000);
        let list = build(&state, 101);
        let mut same = list.clone();
        same.cards[0].position_ms += 1000;
        same.cards[0].position_updated_at = 9000;
        assert!(same_list(&list, &same));
        same.cards[0].position_ms += 1;
        assert!(!same_list(&list, &same));
    }
    #[test]
    fn lyrics_seek_rejects_unknown_generation() {
        let mut state = spotify_state("a", true, 30_000);
        assert_eq!(
            state
                .prepare_lyrics_seek("missing:song", "a", 1000, 101)
                .err()
                .as_deref(),
            Some("Media changed. Try again.")
        );
    }
    #[test]
    fn lyrics_seek_rejects_stale_track_key() {
        let mut state = spotify_state("a", true, 30_000);
        assert_eq!(
            state
                .prepare_lyrics_seek("sp:song", "b", 1000, 101)
                .err()
                .as_deref(),
            Some("Track changed. Load lyrics again.")
        );
    }
    #[test]
    fn lyrics_seek_rejects_disabled_seek() {
        let mut state = spotify_state("a", false, 30_000);
        assert_eq!(
            state
                .prepare_lyrics_seek("sp:song", "a", 1000, 101)
                .err()
                .as_deref(),
            Some("Seeking is unavailable.")
        );
    }
    #[test]
    fn lyrics_seek_rejects_out_of_range_position() {
        let mut state = spotify_state("a", true, 30_000);
        for position in [-1, 30_001] {
            assert_eq!(
                state
                    .prepare_lyrics_seek("sp:song", "a", position, 101)
                    .err()
                    .as_deref(),
                Some("Seeking is unavailable."),
                "position={position}"
            );
        }
    }
    #[test]
    fn ordinary_seek_request_has_no_lyrics_key() {
        let mut state = spotify_state("a", true, 30_000);
        let (tx, mut rx) = mpsc::channel(16);
        state.senders.insert("sp".into(), tx);
        let _reply = state
            .prepare("sp:song", "seek", None, None, Some(1000), 101)
            .unwrap();
        let command = rx.try_recv().unwrap();
        assert_eq!(command["position_ms"], 1000);
        assert!(command.get("lyrics_track_key").is_none());
        // Only a lyric seek carries the key, and it names the live entry.
        let mut state = spotify_state("a", true, 30_000);
        let (tx, mut rx) = mpsc::channel(16);
        state.senders.insert("sp".into(), tx);
        let _reply = state
            .prepare_lyrics_seek("sp:song", "a", 2000, 101)
            .unwrap();
        let command = rx.try_recv().unwrap();
        assert_eq!(command["lyrics_track_key"], "a");
        assert_eq!(command["position_ms"], 2000);
    }
    #[test]
    fn a_player_operation_never_reaches_a_tab_generation() {
        let mut state = State::default();
        assert!(state
            .broker
            .try_update_tabs(
                "yt",
                Source::Youtube,
                vec![],
                vec![tab(4, 1, false)],
                false,
                100
            )
            .is_ok());
        assert_eq!(
            state
                .prepare("yt:tab:4", "playPause", None, None, None, 101)
                .err()
                .as_deref(),
            Some("Unsupported media action.")
        );
        // The tab's own operations are the only ones it accepts.
        let (tx, _rx) = mpsc::channel(16);
        state.senders.insert("yt".into(), tx);
        assert!(state
            .prepare("yt:tab:4", "mute", None, None, None, 101)
            .is_ok());
    }
    #[test]
    fn a_tab_operation_never_reaches_a_player_generation() {
        let (mut state, mut rx) = state();
        assert_eq!(
            state
                .prepare("conn:tab/document/player", "mute", None, None, None, 101)
                .err()
                .as_deref(),
            Some("Unsupported media action.")
        );
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn real_loopback_tab_mute_reaches_the_connector() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async{
            let (config,state,worker)=bridge().await;
            let mut client=youtube_client(&config).await;
            client.send(Message::Text(json!({"op":"inventory","snapshots":[],"tabs":[{"id":7,"title":"Clip","site":"youtube.com","muted":false,"window":1}]}).to_string().into())).await.unwrap();
            // The client id is minted by the server, so read it back once the
            // inventory is stored instead of guessing the generation.
            let id=tokio::time::timeout(Duration::from_secs(2),async{
                loop{
                    if let Some(id)=state.lock().unwrap().broker.clients.keys().next().cloned(){break id;}
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            let reply=state.lock().unwrap().prepare(&format!("{id}:tab:7"),"mute",None,None,None,now()).unwrap();
            let command=tokio::time::timeout(Duration::from_secs(2),client.next()).await.unwrap().unwrap().unwrap();
            let command:Value=serde_json::from_str(command.to_text().unwrap()).unwrap();
            assert_eq!(command["op"],"mute");
            assert_eq!(command["session"],"tab:7");
            client.send(Message::Text(json!({"op":"result","id":command["id"],"status":"confirmed"}).to_string().into())).await.unwrap();
            assert_eq!(tokio::time::timeout(Duration::from_secs(2),reply).await.unwrap().unwrap(),"confirmed");
            client.close(None).await.unwrap();tokio::time::timeout(Duration::from_secs(2),worker).await.unwrap().unwrap();
        });
    }
    async fn youtube_client(
        config: &Settings,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let port = config.port;
        let mut request = format!("ws://127.0.0.1:{port}/youtube")
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "Origin",
            format!("chrome-extension://{}", "a".repeat(32))
                .parse()
                .unwrap(),
        );
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            format!("bloom.v1, {}", config.youtube).parse().unwrap(),
        );
        let stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        tokio_tungstenite::client_async(request, stream)
            .await
            .unwrap()
            .0
    }
}

#[cfg(test)]
mod lyrics_tests {
    use super::*;

    #[test]
    fn stale_track_and_session_sheets_cannot_replace_current_lyrics() {
        let mut state = State::default();
        let snapshot = Snapshot {
            session: "session".into(),
            revision: "1".into(),
            current_id: "b".into(),
            title: "B".into(),
            observed_ms: 100,
            ..Default::default()
        };
        assert!(state
            .broker
            .update("client", Source::Spotify, vec![snapshot], false, 100));
        let sheet = |id: &str| Lyrics {
            track_id: id.into(),
            synced: true,
            lines: vec![LyricLine {
                t: 0,
                text: id.into(),
            }],
        };
        assert!(state.accept_lyrics("client", "session".into(), sheet("b")));
        assert!(state.accept_lyrics("client", "session".into(), sheet("a")));
        assert!(state.accept_lyrics("client", "previous-session".into(), sheet("b")));
        assert_eq!(state.lyrics["client"].0, "session");
        assert_eq!(state.lyrics["client"].1.lines[0].text, "b");
        let mut oversized = sheet("b");
        oversized.lines[0].text = "x".repeat(501);
        assert!(!state.accept_lyrics("client", "session".into(), oversized));
        state.disconnect("client");
        assert!(state.lyrics.is_empty());
    }
}

#[cfg(test)]
mod fetch_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct TestServer {
        base: String,
        requests: Arc<AtomicUsize>,
        task: tokio::task::JoinHandle<()>,
    }

    impl TestServer {
        fn requests(&self) -> usize {
            self.requests.load(Ordering::SeqCst)
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    struct Reply {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    }

    fn reply(status: u16, body: String) -> Reply {
        Reply {
            status,
            headers: Vec::new(),
            body,
        }
    }

    async fn serve<F>(handler: F) -> TestServer
    where
        F: Fn(usize, &str) -> Reply + Send + Sync + 'static,
    {
        serve_delayed(handler, 0).await
    }

    async fn serve_delayed<F>(handler: F, delay_ms: u64) -> TestServer
    where
        F: Fn(usize, &str) -> Reply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => {
                                buffer.extend_from_slice(&chunk[..read]);
                                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    let request = String::from_utf8_lossy(&buffer).into_owned();
                    let reply = handler(count, &request);
                    let mut response = format!("HTTP/1.1 {} X\r\n", reply.status);
                    for (name, value) in &reply.headers {
                        response.push_str(&format!("{name}: {value}\r\n"));
                    }
                    response.push_str(&format!(
                        "Content-Length: {}\r\nConnection: close\r\n\r\n",
                        reply.body.len()
                    ));
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(reply.body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        TestServer {
            base: format!("http://{addr}/api/get"),
            requests,
            task,
        }
    }

    fn provider(
        track: &str,
        artist: &str,
        duration: f64,
        instrumental: bool,
        synced: Option<&str>,
        plain: Option<&str>,
    ) -> String {
        serde_json::json!({
            "id": 3396226,
            "type": "lyrics",
            "trackName": track,
            "artistName": artist,
            "albumName": "Album",
            "duration": duration,
            "instrumental": instrumental,
            "syncedLyrics": synced,
            "plainLyrics": plain,
        })
        .to_string()
    }

    fn card(track_key: &str, title: &str, artist: &str, duration_ms: i64) -> LyricsCard {
        LyricsCard {
            title: title.into(),
            artist: artist.into(),
            duration_ms,
            track_key: track_key.into(),
            source: "Windows".into(),
            kind: "player".into(),
            family: None,
            eligible: true,
            has_sheet: false,
        }
    }

    fn fixed(card: LyricsCard) -> impl Fn() -> Result<LyricsCard, LyricsFetchStatus> {
        move || Ok(card.clone())
    }

    #[tokio::test]
    async fn lyrics_fetch_requires_consent() {
        let server = serve(|_, _| reply(200, String::new())).await;
        let result = LyricsFetcher::new(&server.base)
            .fetch(
                "gen",
                "k1",
                || false,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Disabled);
        assert_eq!(server.requests(), 0);
    }

    #[tokio::test]
    async fn lyrics_fetch_rechecks_consent_after_response() {
        let server = serve(|_, _| {
            reply(
                200,
                provider(
                    "Song",
                    "Artist",
                    200.0,
                    false,
                    Some("[00:01.00]hello"),
                    None,
                ),
            )
        })
        .await;
        let fetcher = LyricsFetcher::new(&server.base);
        let calls = Arc::new(AtomicUsize::new(0));
        let consent_calls = calls.clone();
        // On at the start, off before the post-response recheck.
        let consent = move || consent_calls.fetch_add(1, Ordering::SeqCst) == 0;
        let result = fetcher
            .fetch(
                "gen",
                "k1",
                consent,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Stale);
        assert!(result.lyrics.is_none());
        assert_eq!(server.requests(), 1);
        // A stale reply was not cached: the next allowed open asks again.
        let again = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(again.status, LyricsFetchStatus::Found);
        assert_eq!(server.requests(), 2);
    }

    #[tokio::test]
    async fn lyrics_fetch_rejects_ineligible_card() {
        let server = serve(|_, _| reply(200, String::new())).await;
        let mut ineligible = card("k1", "Song", "Artist", 200_000);
        ineligible.eligible = false;
        let result = LyricsFetcher::new(&server.base)
            .fetch("gen", "k1", || true, fixed(ineligible))
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Unsupported);
        assert_eq!(server.requests(), 0);
    }

    #[tokio::test]
    async fn lyrics_fetch_rejects_tab_and_connector_families() {
        let server = serve(|_, _| reply(200, String::new())).await;
        let fetcher = LyricsFetcher::new(&server.base);
        let mut tab = card("k1", "Song", "Artist", 200_000);
        tab.kind = "tab".into();
        let mut spotify = card("k1", "Song", "Artist", 200_000);
        spotify.source = "Spotify".into();
        let mut native_spotify = card("k1", "Song", "Artist", 200_000);
        native_spotify.family = Some(Source::Spotify);
        let mut native_youtube = card("k1", "Song", "Artist", 200_000);
        native_youtube.family = Some(Source::Youtube);
        for rejected in [tab, spotify, native_spotify, native_youtube] {
            let result = fetcher.fetch("gen", "k1", || true, fixed(rejected)).await;
            assert_eq!(result.status, LyricsFetchStatus::Unsupported);
        }
        assert_eq!(server.requests(), 0);
    }

    #[tokio::test]
    async fn lyrics_fetch_rejects_out_of_range_duration() {
        let server = serve(|_, _| reply(200, String::new())).await;
        let fetcher = LyricsFetcher::new(&server.base);
        for duration in [0, 3_601_000] {
            let result = fetcher
                .fetch(
                    "gen",
                    "k1",
                    || true,
                    fixed(card("k1", "Song", "Artist", duration)),
                )
                .await;
            assert_eq!(result.status, LyricsFetchStatus::Unsupported);
        }
        assert_eq!(server.requests(), 0);
    }

    #[tokio::test]
    async fn lyrics_fetch_rejects_mismatched_track() {
        let server = serve(|count, _| match count {
            1 => reply(
                200,
                provider(
                    "Song",
                    "Artist",
                    203.0,
                    false,
                    Some("[00:01.00]hello"),
                    None,
                ),
            ),
            _ => reply(
                200,
                provider(
                    "Song",
                    "Someone Else",
                    200.0,
                    false,
                    Some("[00:01.00]hello"),
                    None,
                ),
            ),
        })
        .await;
        let fetcher = LyricsFetcher::new(&server.base);
        let duration_mismatch = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(duration_mismatch.status, LyricsFetchStatus::Mismatched);
        assert!(duration_mismatch.lyrics.is_none());
        let artist_mismatch = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(artist_mismatch.status, LyricsFetchStatus::Mismatched);
        assert_eq!(server.requests(), 2);
    }

    #[tokio::test]
    async fn lyrics_fetch_reports_instrumental() {
        let server = serve(|_, _| {
            reply(
                200,
                provider("Song", "Artist", 200.0, true, Some("[00:01.00]hello"), None),
            )
        })
        .await;
        let result = LyricsFetcher::new(&server.base)
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Instrumental);
        assert!(result.lyrics.is_none());
    }

    #[tokio::test]
    async fn lyrics_fetch_falls_back_to_plain_lyrics() {
        let server = serve(|_, _| {
            reply(
                200,
                provider(
                    "Song",
                    "Artist",
                    200.0,
                    false,
                    Some("not an lrc timestamp"),
                    Some("plain one\n\nplain two"),
                ),
            )
        })
        .await;
        let result = LyricsFetcher::new(&server.base)
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Found);
        let sheet = result.lyrics.unwrap();
        assert!(!sheet.synced);
        assert_eq!(sheet.track_id, "k1");
        assert_eq!(sheet.lines.len(), 2);
        assert!(sheet.lines.iter().all(|line| line.t == 0));
        assert_eq!(sheet.lines[0].text, "plain one");
        assert_eq!(sheet.lines[1].text, "plain two");
    }

    #[tokio::test]
    async fn lyrics_fetch_handles_429_retry_after() {
        let server = serve(|_, _| Reply {
            status: 429,
            headers: vec![("Retry-After".into(), "7".into())],
            body: String::new(),
        })
        .await;
        let result = LyricsFetcher::new(&server.base)
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::RateLimited);
        assert_eq!(result.retry_after_ms, Some(7_000));
        assert_eq!(server.requests(), 1);
    }

    #[tokio::test]
    async fn lyrics_fetch_sets_provider_cooldown_on_429_and_503() {
        for status in [429u16, 503] {
            let server = serve(move |_, _| Reply {
                status,
                headers: Vec::new(),
                body: String::new(),
            })
            .await;
            let fetcher = LyricsFetcher::new(&server.base);
            let first = fetcher
                .fetch(
                    "gen",
                    "k1",
                    || true,
                    fixed(card("k1", "Song", "Artist", 200_000)),
                )
                .await;
            assert_eq!(first.status, LyricsFetchStatus::RateLimited);
            assert_eq!(first.retry_after_ms, None);
            // Another card, same provider: the cooldown is shared.
            let second = fetcher
                .fetch(
                    "gen-other",
                    "k2",
                    || true,
                    fixed(card("k2", "Other", "Artist", 200_000)),
                )
                .await;
            assert_eq!(second.status, LyricsFetchStatus::RateLimited);
            assert!(second.retry_after_ms.is_some_and(|ms| ms > 0));
            assert_eq!(server.requests(), 1);
        }
    }

    #[tokio::test]
    async fn lyrics_fetch_does_not_retry() {
        let server = serve(|_, _| Reply {
            status: 500,
            headers: Vec::new(),
            body: String::new(),
        })
        .await;
        let fetcher = LyricsFetcher::new(&server.base);
        let result = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Error);
        assert_eq!(server.requests(), 1);
        // Only an explicit second open asks again; the failed call never does.
        let _ = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(server.requests(), 2);
    }

    #[tokio::test]
    async fn lyrics_fetch_single_flight_per_key() {
        let server = serve_delayed(
            |_, _| {
                reply(
                    200,
                    provider(
                        "Song",
                        "Artist",
                        200.0,
                        false,
                        Some("[00:01.00]hello"),
                        None,
                    ),
                )
            },
            100,
        )
        .await;
        let fetcher = LyricsFetcher::new(&server.base);
        let sheet = card("k1", "Song", "Artist", 200_000);
        let (first, second) = tokio::join!(
            fetcher.fetch("gen", "k1", || true, fixed(sheet.clone())),
            fetcher.fetch("gen", "k1", || true, fixed(sheet.clone()))
        );
        assert_eq!(first.status, LyricsFetchStatus::Found);
        assert_eq!(second.status, LyricsFetchStatus::Found);
        assert_eq!(first.lyrics, second.lyrics);
        assert_eq!(server.requests(), 1);
        // The shared result is cached for the next open.
        let cached = fetcher.fetch("gen", "k1", || true, fixed(sheet)).await;
        assert_eq!(cached.status, LyricsFetchStatus::Found);
        assert_eq!(server.requests(), 1);
    }

    #[tokio::test]
    async fn lyrics_fetch_does_not_follow_redirects() {
        let server = serve(|_, _| Reply {
            status: 302,
            headers: vec![("Location".into(), "/elsewhere".into())],
            body: String::new(),
        })
        .await;
        let result = LyricsFetcher::new(&server.base)
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Error);
        assert!(result.lyrics.is_none());
        assert_eq!(server.requests(), 1);
    }

    #[tokio::test]
    async fn lyrics_fetch_rejects_oversize_body() {
        let server = serve(|_, _| reply(200, "x".repeat(LYRICS_BODY_CAP + 1))).await;
        let fetcher = LyricsFetcher::new(&server.base);
        let result = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Error);
        assert!(result.lyrics.is_none());
        assert_eq!(server.requests(), 1);
        let _ = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(server.requests(), 2);
    }

    #[tokio::test]
    async fn lyrics_fetch_discards_stale_key() {
        let server = serve(|_, _| {
            reply(
                200,
                provider(
                    "Song",
                    "Artist",
                    200.0,
                    false,
                    Some("[00:01.00]hello"),
                    None,
                ),
            )
        })
        .await;
        let fetcher = LyricsFetcher::new(&server.base);
        let calls = Arc::new(AtomicUsize::new(0));
        let lookup_calls = calls.clone();
        let lookup = move || {
            if lookup_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(card("k1", "Song", "Artist", 200_000))
            } else {
                Err(LyricsFetchStatus::Stale)
            }
        };
        let result = fetcher.fetch("gen", "k1", || true, lookup).await;
        assert_eq!(result.status, LyricsFetchStatus::Stale);
        assert!(result.lyrics.is_none());
        assert_eq!(server.requests(), 1);
        // Nothing was cached, so the next open must ask again.
        let again = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(again.status, LyricsFetchStatus::Found);
        assert_eq!(server.requests(), 2);
    }

    #[tokio::test]
    async fn lyrics_fetch_does_not_reuse_old_a_key_after_a_b_a() {
        let server = serve(|count, _| match count {
            1 => reply(
                200,
                provider(
                    "Song A",
                    "Artist A",
                    200.0,
                    false,
                    Some("[00:01.00]A one"),
                    None,
                ),
            ),
            2 => reply(
                200,
                provider(
                    "Song B",
                    "Artist B",
                    200.0,
                    false,
                    Some("[00:01.00]B one"),
                    None,
                ),
            ),
            _ => reply(
                200,
                provider(
                    "Song A",
                    "Artist A",
                    200.0,
                    false,
                    Some("[00:02.00]A again"),
                    None,
                ),
            ),
        })
        .await;
        let fetcher = LyricsFetcher::new(&server.base);
        let a1 = fetcher
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song A", "Artist A", 200_000)),
            )
            .await;
        let b = fetcher
            .fetch(
                "gen",
                "k2",
                || true,
                fixed(card("k2", "Song B", "Artist B", 200_000)),
            )
            .await;
        let a2 = fetcher
            .fetch(
                "gen",
                "k3",
                || true,
                fixed(card("k3", "Song A", "Artist A", 200_000)),
            )
            .await;
        assert_eq!(a1.status, LyricsFetchStatus::Found);
        assert_eq!(b.status, LyricsFetchStatus::Found);
        assert_eq!(a2.status, LyricsFetchStatus::Found);
        assert_eq!(server.requests(), 3);
        let b_text = b.lyrics.unwrap().lines[0].text.clone();
        let a_text = a2.lyrics.unwrap().lines[0].text.clone();
        assert_eq!(a_text, "A again");
        assert_ne!(a_text, b_text);
    }

    #[tokio::test]
    async fn lyrics_fetch_error_never_contains_metadata() {
        let title = "Private Song";
        let artist = "Private Artist";
        let failure = format!("provider body mentions {title} and {artist}");
        let server = serve(move |_, _| Reply {
            status: 500,
            headers: Vec::new(),
            body: failure.clone(),
        })
        .await;
        let result = LyricsFetcher::new(&server.base)
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", title, artist, 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Error);
        assert!(result.lyrics.is_none());
        let visible = format!("{result:?}");
        assert!(!visible.contains(title));
        assert!(!visible.contains(artist));
        assert!(!visible.contains("provider body"));
    }

    #[tokio::test]
    async fn lyrics_fetch_parses_provider_fixture() {
        let fixture = r#"{"id":3396226,"type":"lyrics","trackName":"Song","artistName":"Artist","albumName":"Album","duration":200,"instrumental":false,"plainLyrics":"plain one\nplain two","syncedLyrics":"[00:12.34] line one\n[00:15.50] line two\n"}"#;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = seen.clone();
        let server = serve(move |_, request| {
            recorder.lock().unwrap().push(request.to_owned());
            reply(200, fixture.to_owned())
        })
        .await;
        let result = LyricsFetcher::new(&server.base)
            .fetch(
                "gen",
                "k1",
                || true,
                fixed(card("k1", "Song", "Artist", 200_000)),
            )
            .await;
        assert_eq!(result.status, LyricsFetchStatus::Found);
        let sheet = result.lyrics.unwrap();
        assert!(sheet.synced);
        assert_eq!(sheet.track_id, "k1");
        assert_eq!(sheet.lines.len(), 2);
        assert_eq!(sheet.lines[0].t, 12_340);
        assert_eq!(sheet.lines[0].text, "line one");
        assert_eq!(sheet.lines[1].t, 15_500);
        assert_eq!(sheet.lines[1].text, "line two");
        let requests = seen.lock().unwrap();
        let target = &requests[0];
        assert!(target.contains("track_name=Song"));
        assert!(target.contains("artist_name=Artist"));
        assert!(target.contains("duration=200"));
    }
}
