# Bloom Now-Playing Lyrics Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Show now-playing lyrics in Bloom in two independently shippable phases. Phase 1 projects the existing Spicetify lyric feed onto media cards and adds a key-checked lyric seek. Phase 2 adds a default-off LRCLIB fallback for Windows players that positively prove they are playing music.

**Architecture:** The Rust backend owns media identity, eligibility, and every network request. Phase 1 adds `lyrics`, `track_key`, and `lyrics_lookup_eligible` to both `MediaCard` and `MediaInfo`, projects a validated connector sheet inside `build` through a pure borrow helper that must never reacquire the state lock, and routes lyric seeks through a command that rechecks the track key in Rust and again inside the Spotify connector. Classic and Compact draw lyrics, clock, eligibility, and seeks from their own displayed `MediaInfo`; only the focused stack uses a `MediaCard`. Phase 2 adds one fetch command, a bounded in-memory cache keyed by `(generation, track_key)`, and returns the sheet directly to the caller; it does not merge online lyrics into cards. Each single-player surface keeps one source of truth, so a sheet or key is never borrowed across sources.

**Tech stack:** React 19 / TypeScript / Tauri v2 / Rust, Bun (`bun run build`, `bun test`), Cargo (`cargo test --locked`), Playwright (`bun run e2e`), existing `media_bridge` state and Spicetify connector.

**Spec:** User scope: Spotify through the existing Spicetify feed; YouTube Music and other Windows players through Windows SMTC metadata. Phase 2 is opt-in and never runs before the user opens lyrics.

## Global Constraints

- Planning only. This file is the sole writable artifact; no code, build, or app launch.
- Preserve the Spotify feed, every existing media action, and existing card identity and routing. Do not change the `Source` enum or connector routing.
- No website permissions, host permissions, or `tauri.conf.json` CSP change in this plan. The Phase 2 request starts in Rust, so browser-origin permissions do not apply. Do not add a webview fetch.
- Phase 2 is off by default. No request before the user both enables online lyrics and opens lyrics for an eligible track. One explicit open grants exactly one lookup; a track or focus change while open clears immediately and never starts another lookup on its own.
- Never log, persist, or transmit track metadata or lyrics to disk or to any party other than the single provider request. That request sends the track title, artist, and duration, and the provider sees ordinary network metadata such as the caller's IP address. No raw query or error is logged, and no history, export, or cached file is written.
- Prefer "unavailable" over a guessed match. No fuzzy title or artist matching, no matching from metadata completeness, and no matching from a browser AUMID.
- Keep the lyric viewport bounded. No layout redesign outside the slots named in this plan. Reserve the close control and the existing transport row on every surface, and size against the real work area.
- Never call a locking public reader from code that already holds the state lock. `build` receives `&State` and uses a borrow-only helper; `lyrics_for` locks once and clones.

## Ownership Map

One owner per concern; do not duplicate logic across these files.

| Concern | Owner |
| --- | --- |
| SMTC session, media properties, playback type, native card creation, native revision counter, `MediaInfo` emission | `bloom/src-tauri/src/services.rs` |
| Card identity, `build`, `same_list`, lyric projection, lyric cache, seek recheck | `bloom/src-tauri/src/media_bridge.rs` |
| Single-player `MediaInfo` identity (`track_key`, eligibility) | `bloom/src-tauri/src/types.rs`, filled in `services.rs` |
| Lyric sheet model and validation (`Lyrics`, `LyricLine`) | `bloom/src-tauri/src/media_queue.rs` |
| IPC wrappers and `generate_handler!` registration | `bloom/src-tauri/src/commands.rs`, `bloom/src-tauri/src/main.rs` |
| Spotify connector request handling | `bloom/connectors/runtime/spotify.js`, request shape in `bloom/src-tauri/src/media_bridge.rs` (`State::prepare`) |
| Session UI state (lyrics open, invalidation revision, focus) | `bloom/src/App.tsx` and `bloom/src/media/*` |
| Lyric rendering | `bloom/src/media/LyricsSection.tsx`, `bloom/src/media/lyrics.ts` |

## Verified Baseline

Read these before editing; the plan depends on them.

- `MediaCard` in `bloom/src-tauri/src/media_bridge.rs` has no lyric field; `family: Option<Source>` is `#[serde(skip)]` routing state only, so any new wire field must be a real serialized field.
- `lyrics_for(generation, current_id)` locks `shared()` and returns a sheet only when the client session and `sheet.track_id` match. The store holds one sheet per connector client, so an older track's sheet is replaced when a new sheet is accepted.
- `media_list` already holds the `shared()` lock when it calls `build(&state.broker, &state.native_cards, now)`. Calling the public `lyrics_for` inside `build` would reacquire the same non-reentrant mutex and deadlock. `build` must take `&State` and read the sheet through a borrow-only helper.
- `build()` produces connector cards, then tab cards, then native cards from `State.native_cards`; `services.rs` adds artwork to the built list afterwards and emits only when `same_list` says the list changed.
- `MediaInfo` lives in `bloom/src-tauri/src/types.rs` and already carries `lyrics: Option<Lyrics>`. `services.rs` fills it for the primary connector target through `lyrics_for`, and emits `media-update` twice (native path and connector path) after comparing against `last_emitted_info`.
- `LyricsSection` seeks by calling `media_action` with `op: "seek"` whenever the sheet is synced.
- Windows native cards are created in `services.rs` from a `(session, props, title, artist, is_playing)` tuple, so `props.PlaybackType()` is available at card creation and is currently unread.
- `services.rs` already computes `native_generation` from SMTC session identity and a `track` string from `native\n{generation}\n{title}\n{artist}`.
- Compact single-card height allowance is one unconditional `+58` in `App.tsx` (`mediaLayout === "compact"` branch of `getDynamicHeight`), applied whenever `mediaInfo.lyrics` has lines. Compact extrapolates its own clock from `position_ms` plus elapsed time since `position_updated_at`, clamped to `duration_ms`.
- Classic renders a metadata header and then `controls-row-sleek` (transport, volume, actions). It has no progress scrubber, so Phase 1 must not add one. The focused `MediaStack` card renders its own scrubber and its own `MediaCard`.
- `bloom/src-tauri/Cargo.toml` declares no HTTP client. `Cargo.lock` already contains `reqwest 0.13.2` transitively; Phase 2 may pin it directly only after the dependency approval in Task 14. `tokio` gains `rt` only if a direct spawn or timer requires it.
- `bloom/src/media/mediaList.test.ts` exists with Bun tests; `bloom/e2e/media-queue.spec.ts` and `bloom/playwright.config.ts` exist.
- Connector bundles are produced and validated by `bloom/connectors/runtime/build.js`, and the two bundles are `youtube` (`youtube-worker.js`) and `spotify` (`spotify.js`). A YouTube Music web player in a tab reaches Bloom only through SMTC; this plan adds no connector, no bundle, and no `host_permissions` entry.

## Phase 1 — Spotify sheet on cards, keyed seeks, real layout slots

### Task 1: Add the identity and eligibility fields to cards and single-player media info

**Files:** `bloom/src-tauri/src/media_bridge.rs`, `bloom/src-tauri/src/types.rs`, `bloom/src-tauri/src/services.rs`, `bloom/src/media/mediaList.ts`, `bloom/src/App.tsx`, `bloom/src/CompactMediaPlayer.tsx`

**Interfaces:**
- `MediaCard.lyrics: Option<Lyrics>` (serialized; omit when `None`)
- `MediaCard.track_key: String` — the identity of the displayed entry inside its `generation`. Spotify: the connector's `snapshot.current_id`. Windows: a backend revision token (Task 13). Tabs: `""`.
- `MediaCard.lyrics_lookup_eligible: bool` — backend authority for online lookup. `false` everywhere in Phase 1; `true` only for a Windows card that passed Task 12.
- `MediaInfo.track_key: String` and `MediaInfo.lyrics_lookup_eligible: bool` in `bloom/src-tauri/src/types.rs`. Classic and Compact read these from the `media-update` payload they already display, never from a card guessed out of media-list.
- TS `MediaCard` mirrors all three as `lyrics?: Lyrics | null`, `track_key: string`, `lyrics_lookup_eligible: boolean`. The `MediaInfo` interfaces in `App.tsx` and `CompactMediaPlayer.tsx` mirror the two new fields.

- [ ] Add the fields to the Rust structs and fill them at every construction site: connector cards and tab cards in `build`, native cards in `services.rs`, the test helper `native()`, and both `MediaInfo` assignments in `services.rs` (native branch and connector branch).
- [ ] Connector cards and the connector `MediaInfo` set `track_key` from `target.snapshot.current_id`; tab cards set `""`; native cards and native `MediaInfo` set `""` until Task 13.
- [ ] Add the fields to the TS interfaces and to `parseCard` with defaults `null`, `""`, and `false` so an older backend payload still parses.
- [ ] Add `track_key` and `lyrics_lookup_eligible` to the frontend `media-update` equality guard in `App.tsx` and to both backend changed-event comparisons in `services.rs` (`last_emitted_info` for the native path and the connector path). A key change or a capability change must emit even when `title` and `artist` are identical.
- [ ] Do not derive `track_key` from title, artist, position, or `observed_ms`.

**Assertions:**
- `cargo test --locked` passes; every `MediaCard { .. }` and `MediaInfo { .. }` literal compiles with the new fields.
- `same_title_different_key_emits_media_update`: two `MediaInfo` payloads with equal title and artist but different `track_key` are not equal, and the native and connector change guards both emit.
- `eligibility_change_emits_media_update`: same title and key, eligibility flips, and the payload is emitted.
- `media_update_order_keeps_identity`: a payload whose key changes arrives, then a sheet payload for the previous key; the frontend attaches the sheet only to the payload whose key matches, so out-of-order delivery never repaints the old track on the new one.
- `bun test src/media/mediaList.test.ts` passes, including a case where an old payload without the three fields parses with the defaults.

### Task 2: Project the connector sheet in `build` without reacquiring the state lock

**Files:** `bloom/src-tauri/src/media_bridge.rs` (tests included)

**Interfaces:**
- Borrow-only helper: `impl State { fn lyrics_for_target(&self, generation: &str, current_id: &str) -> Option<&Lyrics> }`. It reads `self.lyrics` and returns a reference. It never locks.
- `build(state: &State, now: u64) -> MediaList` replaces `build(broker, native, now)`. It reads `state.broker` and `state.native_cards` and assigns `card.lyrics = state.lyrics_for_target(&target.generation, &target.snapshot.current_id).cloned()` for connector player cards.
- Public `lyrics_for(generation, current_id) -> Option<Lyrics>` locks `shared()` exactly once, calls the helper on the guarded `State`, and clones the result. Nothing that already holds the lock may call it.

- [ ] `media_list` keeps its single `shared().lock()` and passes `&state` into `build`. The helper borrows from that same guard.
- [ ] Rewrite the public `lyrics_for` in terms of the helper; do not duplicate the session and `track_id` predicate in two places.
- [ ] Project only for connector player cards, never for tab cards and never for native cards in Phase 1. `track_key` stays `snapshot.current_id`.
- [ ] Leave `services.rs`'s `MediaInfo.lyrics` path on the public `lyrics_for`; it runs outside the lock and must not be routed through `build`.
- [ ] Projection runs inside `build` so `media_list_get` and the poll emit the same card shape. Do not merge lyrics in `services.rs` after the build: the poll rebuilds the list from connectors and `State.native_cards` on every tick, so a sheet written there would be lost.

**Assertions (Rust tests):**
- `card_carries_matching_connector_lyrics`: after `accept_lyrics` for the live session and track, the built card has the sheet and `track_key == current_id`.
- `card_drops_lyrics_after_track_change`: change `current_id`, rebuild, and the card has no sheet.
- `card_never_reuses_older_track_sheet_after_a_b_a`: accept A's sheet, accept B's sheet, then rebuild for A again with no new sheet. The card has `lyrics: None`; it never shows B's sheet.
- `card_reuses_sheet_when_returning_track_is_still_stored`: A's sheet is stored, the current id moves to B and back to A without a B sheet being accepted, and A's sheet still attaches.
- `card_accepts_fresh_sheet_after_a_b_a`: after the return to A, a newly delivered valid A sheet attaches to A's card.
- `tab_card_never_carries_lyrics`: a tab card has `lyrics: None` even when a sheet exists for the same generation prefix.
- `lyrics_projection_does_not_deadlock`: one test calls `media_list` and then `lyrics_for` and both return; the test hangs if `build` ever reacquires the lock.

**Limitation to document in the code comment:** the store keeps one sheet per connector client, so an older track's sheet is gone once a newer one is accepted. Reuse of A after A→B→A therefore depends on A still being stored or on a fresh A sheet arriving; it is never inferred from the return alone.

### Task 3: Keep `same_list` honest about lyrics

**Files:** `bloom/src-tauri/src/media_bridge.rs`

- [ ] Compare `lyrics`, `track_key`, and `lyrics_lookup_eligible` alongside the existing fields so a late sheet reaches the notch.
- [ ] Preserve the existing 1-second position tolerance.

**Assertions:**
- `same_list_changes_when_lyrics_arrive`: identical cards, one with a sheet, are not the same list.
- `same_list_changes_when_track_key_changes`: only `track_key` differs, so the list is not the same.
- `same_list_ignores_position_within_one_second`: unchanged behavior.

### Task 4: Add `media_lyrics_seek` with a Rust-side key recheck

**Files:** `bloom/src-tauri/src/media_bridge.rs`, `bloom/src-tauri/src/commands.rs`, `bloom/src-tauri/src/main.rs`

**Interfaces:**
- Command: `media_lyrics_seek(generation: String, track_key: String, position_ms: i64) -> Result<String, String>`
- Wire field on the connector request: `lyrics_track_key: Option<String>`, added in `State::prepare` and serialized only for lyric-originated seeks. Ordinary `media_action` keeps emitting no such field.
- Registration in `generate_handler!` in `main.rs`.

- [ ] Validate at dispatch inside `State::prepare`, under the guard it already holds, against the live broker target for that `generation`: the target resolves, `seek_enabled` is true, the source is the Spotify connector, `track_key` equals the live target's `snapshot.current_id`, and `0 <= position_ms <= duration_ms`. Reject otherwise with a plain reason. Do not validate only against a list built earlier.
- [ ] Dispatch through the existing request path with the new optional field; keep `connector_action` and `media_action` signatures unchanged for every current caller.
- [ ] Keep the lyric seek path connector-only. A native (Windows) card returns `Err` for lyric seeks in both phases.
- [ ] Never hold the state lock across the await: `prepare` returns the reply future, and the lock is released before it is awaited.

**Assertions:**
- `lyrics_seek_rejects_unknown_generation` and `lyrics_seek_rejects_stale_track_key`.
- `lyrics_seek_rejects_disabled_seek` and `lyrics_seek_rejects_out_of_range_position`.
- `ordinary_seek_request_has_no_lyrics_key`: a request built through `media_action` serializes without `lyrics_track_key`.

### Task 5: Recheck the Spotify side against a fresh `uid` before seeking

**Files:** `bloom/connectors/runtime/spotify.js`

- [ ] In the `seek` branch, when `request.lyrics_track_key` is present, read `current()` again immediately before `api.seekTo` and require `snapshot.current_id === request.lyrics_track_key`, plus the existing `seek_enabled` and range checks. Return `{ status: "stale" }` on mismatch.
- [ ] Never trust the Rust check alone and never use the request's key to pick a track; it only vetoes.
- [ ] Leave normal seek behavior (no `lyrics_track_key`) byte-for-byte unchanged.

**Assertions:**
- `lyrics_seek` with a matching fresh `uid` seeks and returns `dispatched`.
- `lyrics_seek` where the connector has already moved to another track in the same session returns `stale` and calls no seek.
- A same-entry restart can still accept an in-flight seek that lands after the restart. Document this in a comment beside the check; do not add a backward-timeline heuristic.

### Task 6: Parse and test the new card fields in TypeScript

**Files:** `bloom/src/media/mediaList.ts`, `bloom/src/media/mediaList.test.ts`

- [ ] Accept a payload that carries `lyrics`, `track_key`, and `lyrics_lookup_eligible`; keep the sheet only when `track_id`, `synced`, and the line array are well formed.
- [ ] Drop a malformed sheet without dropping the card.
- [ ] Add Bun tests: `parse keeps lyrics, track_key, and eligibility`, `malformed lyrics drop the sheet but keep the card`, `old payload gets safe defaults`.

**Assertions:** `bun test src/media/mediaList.test.ts` passes with the new cases.

### Task 7: Make the lyric view's seek handler explicit

**Files:** `bloom/src/media/LyricsSection.tsx`, `bloom/src/CompactMediaPlayer.tsx`

**Interfaces:** `LyricsSection({ lyrics, positionMs, onSeek? })`. Remove the internal `invoke("media_action")` call and the `generation` prop.

- [ ] Render seek buttons only when `onSeek` is provided and the sheet is synced; otherwise render plain spans.
- [ ] Keep the three-line viewport, the scroll centering, the `prefers-reduced-motion` path, and the `onClick`/`onWheel` propagation guards.
- [ ] `CompactMediaPlayer` forwards an optional `onSeekLyric(positionMs)` prop; it builds the call from the same `mediaInfo` it displays, using that payload's `target_generation` and `track_key`. It never reads a card from media-list for a single-player seek.
- [ ] `LyricsSection` stays presentational: it receives no generation, key, or card, so a renderer cannot seek with an identity its displayed payload did not supply.

**Assertions:**
- A synced sheet with no `onSeek` renders no buttons and no `is-seekable` class.
- Clicking a line calls `onSeek` with that line's `t` exactly once.

### Task 8: One shared open state, and a bounded Classic slot

**Files:** `bloom/src/App.tsx`, `bloom/src/media/LyricsSection.tsx` (copy constant only)

- [ ] Add one session-only `lyricsOpen` state (default `false`) plus a `toggleLyrics` handler. Do not persist it as a setting.
- [ ] Add the toggle to the expanded music surface for both layouts, next to the existing transport controls, and keep it out of the collapsed notch.
- [ ] Classic has a metadata header and then `controls-row-sleek`; it has no scrubber, and this task adds none. Render `LyricsSection` after the existing transport row inside the same bounded player body, in a slot with the fixed 52 px viewport. The lyric slot must not push the transport or the close control out of view, and must not introduce a second scroll container around the player body.
- [ ] The lyric clock reads the same displayed `MediaInfo` that Classic renders. Extrapolate it with the compact math: `position_ms + (is_playing ? Date.now() - position_updated_at : 0)`, clamped to `duration_ms`. Do not create a second timer or read a card from media-list.
- [ ] Pass `onSeekLyric` only when that displayed `MediaInfo` is a connector source with `seek_enabled`; bind the call to that same `MediaInfo`'s `target_generation` and `track_key`. A native or tab payload gets no seek.
- [ ] Give Classic its own height allowance in the non-compact branch of `getDynamicHeight`, using the same slot constant as the viewport, only when `lyricsOpen` and the displayed sheet has lines. Clamp against the real work area that `media_panel_bounds` supplies so a short viewport still shows the close control and the transport row. Keep the MyFinder measured body as the authority when `finderBodyHeight > 0`.
- [ ] Keep one exported copy constant for the closed-state prompt, `Load lyrics`, used by both the toggle and the tests. The unavailable line stays `Lyrics unavailable`. Tests assert these exact strings; no test refers to a placeholder label such as `lyrics slot`.

**Assertions:**
- With `lyricsOpen` false, Classic, Compact, and the stack render no lyric DOM.
- With `lyricsOpen` true and a sheet present, Classic shows exactly one `LyricsSection` inside the player body, after the transport row, and the transport row stays visible. No scrubber element exists.
- The active line follows the displayed `MediaInfo` timeline; pausing freezes it at the extrapolated position.
- Eligibility and sheet both come from that displayed `MediaInfo`; a card in media-list with a different key never changes the Classic or Compact lyric state.
- Toggling lyrics does not change `mediaLayout`, does not reset focus, and does not start a fetch.
- At a 560 px-tall work area with lyrics open, the close control and the transport remain visible and only the three-line lyric viewport scrolls internally.
- The disabled/closed prompt renders exactly `Load lyrics`; the same constant is asserted, so the copy test cannot drift from the component.
- With no sheet, no consent, or an ineligible payload, the status renders exactly `Lyrics unavailable`, and no test asserts a generic placeholder such as `lyrics slot`.

### Task 9: Replace the compact `+58` with an open-slot allowance

**Files:** `bloom/src/App.tsx`

- [ ] Delete the unconditional `if ((mediaInfo.lyrics?.lines.length ?? 0) > 0) h += 58;`.
- [ ] Add the allowance only when `lyricsOpen` and the displayed `mediaInfo` sheet has lines, and derive it from the same constant the lyric viewport uses so the two cannot drift.
- [ ] Keep the existing ordering: progress-bar base, lyric allowance, volume expansion, then `Math.max(h, Math.min(mediaStackHeight, mediaAvailableHeight - 24))`.

**Assertions:**
- Compact with a sheet but lyrics closed keeps today's height (no 58 px gap).
- Compact with lyrics open grows by the slot height once and does not double-count with the stack's measured height.
- The grown height never exceeds `mediaAvailableHeight - 24`.

### Task 10: Reserve a bounded lyric slot in the focused stack

**Files:** `bloom/src/media/MediaStack.tsx`, `bloom/src/media/MediaStack.css`, `bloom/src/App.tsx`

- [ ] Add props `lyricsOpen: boolean` and `onSeekLyric?: (generation: string, trackKey: string, positionMs: number) => void`.
- [ ] Render `LyricsSection` above the transport row in the focus block, using only the focused `MediaCard`'s `lyrics` and `track_key`. The stack never borrows the single-player `MediaInfo` sheet or key, and it never borrows another card's sheet.
- [ ] While lyrics are open, treat the shelf and the queue drawer as alternate lower content: the lyric slot occupies the lower region and the shelf is not also expanded. Keep the transport row visible in both states.
- [ ] Make the switch explicit: opening lyrics closes the queue drawer and collapses the shelf; closing lyrics restores them. Never destroy focus when lyrics open or close, and keep the lyrics toggle reachable while lyrics are open so the user can close them and reach the shelf again.
- [ ] Recompute the available height for the lyric slot even when the queue drawer is closed; cap it against `mediaAvailableHeight - 24`, which already comes from the real work area through `media_panel_bounds`.
- [ ] Keep `measure()` reporting the whole content height so the island grows once, not per lyric line.
- [ ] Do not show lyrics for a focused tab card, and do not seek from a focused native card.
- [ ] The focused stack keeps its own `MediaCard` identity end to end: sheet, key, clock, eligibility, and seek all come from that card. A change of focus switches the sheet in the same render that switches the title.

**Assertions:**
- Stack with two cards, lyrics open: transport and lyric slot are both visible at 720 px viewport height.
- Opening lyrics while the queue drawer is open closes the drawer without changing the focused generation.
- Closing lyrics restores the drawer's previous open state for that focus.
- Focused tab card shows no lyric slot even when another card has a sheet.
- Moving focus from a card with a sheet to a card without one clears the lyric slot in the same render; the first card's sheet never paints on the second.
- A stack sheet and key never equal the single-player `MediaInfo` sheet and key in the same render when the focused card is not the displayed player.

### Task 11: Playwright layout checks

**Files:** `bloom/e2e/media-lyrics.spec.ts` (new), `bloom/e2e/tauri-mock.js` if the mock needs a card with a sheet

- [ ] Compact: sheet present, lyrics closed -> island height equals the no-lyrics height; open -> height grows once by the slot and the transport remains in the viewport.
- [ ] Classic: lyrics open shows one `LyricsSection` after the transport row; no scrubber appears; the transport row is still hit-testable; the close control is visible.
- [ ] Short viewport (for example 560 px tall) with the stack, a previously open queue, and lyrics open: opening lyrics closes the queue, the island is clamped, the three-line lyric viewport is the only internal scroller, and the close control and transport are not clipped off-screen.
- [ ] Stack: opening lyrics closes the queue; closing restores it; focus does not change.
- [ ] Copy: the closed-state prompt is exactly `Load lyrics`, matching the exported constant.

**Assertions:** `bun run e2e -- media-lyrics` passes; `bun run build` still typechecks.

## Phase 2 — Default-off LRCLIB fallback for Windows music

### Task 12: Gate eligibility on positive music evidence

**Files:** `bloom/src-tauri/src/services.rs`

**Interfaces:** `fn lyrics_lookup_eligible(props: &GlobalSystemMediaTransportControlsSessionMediaProperties) -> bool`

`PlaybackType()` returns `Result<IReference<windows::Media::MediaPlaybackType>>`, so unwrap the reference before comparing. The enum is the `MediaPlaybackType(pub i32)` newtype with `Unknown`, `Music`, `Video`, and `Image` constants.

- [ ] Return `true` only when `props.PlaybackType()` yields a value that equals `windows::Media::MediaPlaybackType::Music` after `IReference::Value()`.
- [ ] Return `false` for `Video`, `Image`, `Unknown`, a missing value, and any error; `false` for tab cards and for any card whose `family` is `Some(Source::Spotify)` or `Some(Source::Youtube)`.
- [ ] Set `native_cards[index].lyrics_lookup_eligible` from this helper at card creation. Do not infer eligibility from a complete title/artist/duration and do not use an AUMID allowlist.
- [ ] Set the native `MediaInfo.lyrics_lookup_eligible` from the same helper in the same pass, so Classic and Compact see the identical eligibility the card carries.
- [ ] If live proof (Gate 2) shows a target music app reporting `Unknown`, stop and record a decision. A reviewed allowlist would be a separate, explicit change; do not add it here.

**Assertions:**
- Rust test with a stub properties value for each enum member maps to the expected boolean.
- A connector-represented family never produces an eligible native card.
- `lyrics_lookup_eligible` is `false` on every card when `PlaybackType` errors.
- The native card and the native `MediaInfo` from the same pass carry identical `lyrics_lookup_eligible` and `track_key`; neither surface derives its own value.

### Task 13: Give Windows cards a monotonic per-session revision token

**Files:** `bloom/src-tauri/src/services.rs`

**Interfaces:** native `track_key = format!("{generation}:r{revision}")`. `revision: u64` is one per-session counter in `services.rs`; it starts at `0` for a new SMTC generation and increments on every observed metadata or evidence transition: title, artist, duration, and `PlaybackType`.

- [ ] Build the key from a monotonically increasing per-session counter, not from a content hash. A→B→A must produce three distinct keys, because the transition to B and the return to A are each observed.
- [ ] Increment on the observed transition. Identical consecutive polls that change no evidence keep the key.
- [ ] Do not derive the key from playback position, wall-clock time, or poll count.
- [ ] Reset the counter only when the SMTC generation itself changes; a new generation starts at revision 0.
- [ ] Put the same key on the native `MediaInfo` and on its native card in the same pass, so the single-player surface and the stack never disagree.

**Assertions:**
- `native_track_key_changes_on_a_b_a`: three observed tracks yield three distinct keys, even when A's title, artist, and duration return unchanged.
- `native_track_key_is_stable_without_observed_change`: repeated identical polls keep one key.
- `native_track_key_changes_on_duration_or_playback_type`: either evidence change yields a new key.
- `native_card_and_media_info_share_key_and_eligibility`: the native card and the native `MediaInfo` from one pass carry the same two values.
- A key never contains a URL, an AUMID, or a lyric payload.

**Documented blind spot:** if a player repeats a track without any observed intermediate transition — for example repeat-one on the same metadata with no sampled gap — the revision does not advance and the existing key is reused. The same sheet may then be reused for that replay. The plan accepts this; a content hash would be worse, because A→B→A would reuse an old key.

### Task 14: Add the fetch command, the bounded cache, and the LRCLIB client

**Files:** `bloom/src-tauri/src/media_bridge.rs`, `bloom/src-tauri/src/commands.rs`, `bloom/src-tauri/src/main.rs`, `bloom/src-tauri/Cargo.toml`

**Interfaces:**
- Command: `media_lyrics_fetch(generation: String, track_key: String) -> Result<LyricsFetchResult, String>`
- `LyricsFetchResult { status: LyricsFetchStatus, lyrics: Option<Lyrics>, retry_after_ms: Option<u64> }`
- `LyricsFetchStatus`: `found`, `not_found`, `instrumental`, `mismatched`, `unsupported`, `disabled`, `stale`, `timeout`, `rate_limited`, `error`
- Cache key: `(generation, track_key)`. Cap the map at 24 entries and drop the oldest insert. Memory only, cleared on process exit.

- [ ] Read the sheet and metadata from the current built list only; the frontend never sends title, artist, duration, or any other metadata.
- [ ] Enforce, in order: consent, `lyrics_lookup_eligible`, non-tab, non-Spotify/Youtube family, exact title and artist present, duration in `1..=3600` seconds, and no existing sheet on the card. Read consent through `utils::get_setting_str` for `bloom-media-lyrics-online-enabled` and require `"true"`. Return `disabled` or `unsupported` with no request. Re-check consent after the response completes and discard the result when it was turned off.
- [ ] Return a cached sheet without a request when the key still matches.
- [ ] Request `GET https://lrclib.net/api/get` with `track_name`, `artist_name`, and `duration`, a Bloom-identifying `User-Agent`, a 5 s total timeout, and a 256 KiB streamed response cap. Re-verify the provider's field names against its docs before writing the parser.
- [ ] Disable redirects (`redirect::Policy::none()`); treat a 3xx as `error` without following it. Read the body as a stream and stop at the cap rather than buffering an unbounded response.
- [ ] Reject a provider duration differing by more than 2 s, and reject a title or artist that differs after trimming and case-folding. Leave version words (live, remix, cover) intact; a mismatch is a rejection, not a rewrite.
- [ ] Treat `instrumental === true` as `instrumental`. Fall back to `plainLyrics` as `synced: false` when `syncedLyrics` is missing or malformed. Cap 500 lines and 500 chars per line, and run lines through the same validation `accept_lyrics` applies.
- [ ] Allow at most one in-flight request per cache key. A second open for the same key returns the same pending result and never starts a second socket. No automatic retry on any status, including timeout, 429, 5xx, or a malformed body.
- [ ] On 429 or 503, parse `Retry-After` when present and return `rate_limited` with `retry_after_ms`. Record a provider-wide cooldown until that instant, so a manual retry before it returns `rate_limited` without a request. Never sleep inside the command.
- [ ] After the response, recheck that the card still exists with the same `track_key` and that consent is still on. Otherwise return `stale` and cache nothing.
- [ ] On any error path, return a status and a short fixed reason. Never include metadata, lyrics, the raw query, or the provider body in the error string, and never log the request URL, query, or raw error.
- [ ] Dependency: `src-tauri/Cargo.toml` declares no HTTP client. `Cargo.lock` already resolves `reqwest 0.13.2` transitively; pinning it directly still needs the dependency approval AGENTS.md requires, with the reason in the commit message. Verify the resolved version and the exact features needed (`rustls-tls`, JSON) before editing, and do not duplicate a TLS stack that is already enabled. Add `tokio`'s `rt` feature only if a direct spawn or timer needs it; Tauri's existing async runtime may already drive the future. Do not add a webview fetch and do not change CSP.

**Assertions:**
- `lyrics_fetch_requires_consent`: consent off -> `disabled`, zero requests.
- `lyrics_fetch_rechecks_consent_after_response`: consent turned off mid-flight -> `stale`, nothing cached.
- `lyrics_fetch_rejects_ineligible_card`: eligibility false -> `unsupported`.
- `lyrics_fetch_rejects_tab_and_connector_families`: both -> `unsupported`.
- `lyrics_fetch_rejects_out_of_range_duration`: `0` and `3601` -> `unsupported`.
- `lyrics_fetch_rejects_mismatched_track`: duration off by 3 s or a different artist -> `mismatched`.
- `lyrics_fetch_reports_instrumental` and `lyrics_fetch_falls_back_to_plain_lyrics`.
- `lyrics_fetch_handles_429_retry_after`: status `rate_limited` with the parsed delay, no retry inside the call.
- `lyrics_fetch_sets_provider_cooldown_on_429_and_503`: a second manual call inside the cooldown returns `rate_limited` with zero requests, and the cooldown is shared by every card.
- `lyrics_fetch_does_not_retry`: a local server that fails once records exactly one request for one command call.
- `lyrics_fetch_single_flight_per_key`: two concurrent opens for one key create one request and both receive the same result.
- `lyrics_fetch_does_not_follow_redirects`: a 302 -> `error`, no second request, no body stored.
- `lyrics_fetch_rejects_oversize_body`: a body over 256 KiB -> `error`, nothing cached.
- `lyrics_fetch_discards_stale_key`: key changes before the response -> `stale`, nothing cached.
- `lyrics_fetch_does_not_reuse_old_a_key_after_a_b_a`: fetch A, switch to B, return to A with A's new revision key -> a new request is made because the key changed; A's earlier sheet is never returned under the new key, and B's sheet is never returned for A.
- `lyrics_fetch_error_never_contains_metadata`: assert the error string for a failing request excludes the title, artist, query, and provider text.
- One test drives the parser with a captured provider fixture through `httptest`-style local server, so the network shape is checked without the real provider.

### Task 15: One explicit open, monotonic invalidation, non-interactive rendering

**Files:** `bloom/src/App.tsx`, `bloom/src/media/MediaStack.tsx`, `bloom/src/media/LyricsSection.tsx`, `bloom/SETTINGS.md`

**Interfaces:**
- Session state: `onlineLyricsEnabled` (from the persisted setting) and a monotonic `lyricsRevision: number` that starts at `0` for the session.
- Setting: `bloom-media-lyrics-online-enabled`, default `"false"`, documented in `SETTINGS.md` next to the other `bloom-media-*` keys.

- [ ] Read consent through the existing `useSettingsSync` path, which covers `settings-changed`, save, reset/import, and `settings-external-changed` watcher edits. The Rust command re-reads `utils::get_setting_str` and remains the authority; the UI value only decides whether to offer the lookup.
- [ ] One explicit open of lyrics for an eligible track grants exactly one lookup. Never fetch automatically on mount, on track change, on focus change, or when consent is enabled.
- [ ] Increment `lyricsRevision` on every invalidation event: lyrics closed, lyrics reopened, track change, focus change, consent turned off, and consent turned back on. A reply applies only when its captured revision still equals the current revision and its `(generation, track_key)` still matches the displayed payload. Do not use a content hash.
- [ ] While lyrics are open and the track or focus changes, clear the displayed sheet and pending reply immediately, then show the closed-state prompt `Load lyrics` for the newly eligible track. Start no request until the user opens again.
- [ ] Cover close→reopen and off→on explicitly: close then reopen increments the revision twice, and off then on increments twice more, so a reply from either earlier window cannot paint.
- [ ] Show `found` sheets as timed highlight when `synced` and as plain text otherwise. Never pass `onSeek` for an online or Windows sheet: no Windows seek from lyrics in this plan.
- [ ] Keep one short status line for `disabled`, `unsupported`, `not_found`, `instrumental`, `rate_limited`, and `timeout`; no raw provider text and no metadata in the UI. Use the exact copy `Lyrics unavailable` for the non-actionable states and `Load lyrics` for a closed eligible track.
- [ ] Keep fetched sheets in component memory only; a remount may refetch, and the backend cache makes that cheap.
- [ ] Copy both connector and online sheets into the same `Lyrics` shape so `LyricsSection` stays the single renderer.
- [ ] For Classic and Compact, the revision, clock, eligibility, and seek identity all come from the displayed `MediaInfo`. For the stack, they come from the focused `MediaCard`. Never compare or borrow across those sources.

**Assertions:**
- Off by default: opening lyrics on an eligible card makes no request.
- Opening lyrics once issues exactly one invoke; a track change while open issues none, and reopening lyrics after that issues one.
- Late reply after close, after focus move, after a card change, or after switching consent off is ignored and does not paint.
- Close→reopen invalidates a reply captured before the close, and off→on invalidates a reply captured before the opt-out.
- A reply for generation A never paints on generation B, including the A, B, A sequence, because both the revision and the new `track_key` must match.
- A track change while lyrics are open clears the old sheet in the same render and shows `Load lyrics`; no network request starts.
- Windows sheet lines are not clickable; `media_action` and `media_lyrics_seek` are never invoked from an online sheet.
- No console log or DOM attribute contains the title, artist, or a lyric line beyond the rendered rows.

### Task 16: Phase 2 end-to-end checks

**Files:** `bloom/e2e/media-lyrics.spec.ts`, `bloom/src/media/mediaList.test.ts`

- [ ] Playwright: eligible card with consent off -> open lyrics shows `Lyrics unavailable` and issues no invoke; consent on -> one invoke and lines render; dismiss mid-flight -> no paint.
- [ ] Playwright: a track change while lyrics are open clears the sheet and shows `Load lyrics` with zero new invokes.
- [ ] Playwright: the online sheet's lines are `span`, not `button`.
- [ ] Bun: a card with `lyrics_lookup_eligible: false` is never offered the fetch path by the selection helper.
- [ ] Bun: the display helper returns the sheet, key, and eligibility from the same `MediaCard` or the same `MediaInfo`, never from a mix.

**Assertions:** `bun run e2e -- media-lyrics` passes, `bun test src/media` passes, and `bun run build` typechecks. The copy assertions use the exported strings, so a label change fails the test instead of silently drifting.

## Verification

Run from `bloom/` unless noted.

- `bun install --frozen-lockfile`
- `bun run build` (TypeScript strict, `noUnusedLocals`, `noUnusedParameters`)
- `bun test src/media`
- `bun run e2e -- media-lyrics media-queue`
- `cargo fmt --check` then `cargo clippy --locked --all-targets` and `cargo test --locked` in `src-tauri`
- Whitespace: `git diff --no-index --check -- NUL docs/superpowers/plans/2026-11-20-now-playing-lyrics.md` on this untracked file, plus a trailing-whitespace and final-newline scan. Do not stage it.

## Open Gates

Only these two remain open; everything else above is decided.

1. **Distribution terms.** Re-read the lyric provider's terms before release. Display only, no persistence, no export, no bulk fetching, no claim that lyrics are licensed. If the terms forbid this use, Phase 2 does not ship.
2. **Live media proof.** Before claiming YouTube Music or any Windows player is supported, prove on a real machine that (a) YouTube Music in Chrome, (b) YouTube Music in Edge or the installed YouTube Music web app, and (c) one representative native music player each produce an SMTC session with `PlaybackType == Music`, exact title and artist, and a duration within 2 s. Also prove the negative: a video tab and a podcast player do not become eligible. If any target fails the music-evidence check, record a decision and stop; do not broaden eligibility in code.

## Out Of Scope

- Album name matching, caching to disk, offline lyric packs, translations, karaoke vocal removal, and any second lyric provider.
- New connector permissions, a YouTube Music connector, or metadata scraping from a browser tab.
- Seeking native Windows players from a lyric line.
- Any change to the collapsed notch, quota surfaces, or unrelated media layout.
