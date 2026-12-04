import { startConnector } from "./client.js";
import { spotifySnapshot } from "./providers.js";
import { createLyricsFeed } from "./lyrics.js";
import { selectOccurrence } from "../proof/spotify-selection.js";
const config = globalThis.__TIDEMARK_MEDIA_CONFIG__;
let api = null,
	session = crypto.randomUUID();
// Failures share the bounded cache, so unavailable lyrics do not retry every poll.
const publishLyrics = createLyricsFeed((path) => globalThis.Spicetify?.CosmosAsync?.get(path));
function current() {
	const next = globalThis.Spicetify?.Player?.origin;
	if (next !== api) {
		api = next;
		session = crypto.randomUUID();
	}
	return spotifySnapshot(globalThis.Spicetify, session);
}
globalThis.__tidemarkMediaConnection?.stop();
globalThis.__tidemarkMediaConnection = startConnector(config, {
	inventory: async () => {
		const snapshot = current();
		return { snapshots: snapshot ? [snapshot] : [], unknown_playing: false };
	},
	onPublished: (send, data) => publishLyrics(send, data.snapshots[0]),
	perform: async (request) => {
		// Tab rows are a Brave concept; Spotify has no tab to mute or reveal.
		if (["mute", "unmute", "show"].includes(request.op)) return { status: "unavailable" };
		if (current()?.session !== request.session) return { status: "stale" };
		let status = "dispatched";
		if (request.op === "select") {
			if (request.entry?.id !== request.entry?.uid) return { status: "stale" };
			status = (
				await selectOccurrence(api, {
					revision: request.revision,
					uri: request.entry?.uri,
					uid: request.entry?.uid
				})
			).status;
		} else if (request.op === "playPause") {
			const method = globalThis.Spicetify.Player.isPlaying() ? "pause" : "resume";
			if (typeof api[method] !== "function") return { status: "unavailable" };
			await api[method]();
		} else if (request.op === "next" || request.op === "previous") {
			const method = request.op === "next" ? "skipToNext" : "skipToPrevious";
			if (typeof api[method] !== "function") return { status: "unavailable" };
			await api[method]();
		} else if (request.op === "seek") {
			const snapshot = current();
			// A lyric seek names the occurrence its lyrics came from; the key may
			// only veto, never choose a track. Read current() here again because
			// Spotify can move on after the backend validated its own snapshot. A
			// same-entry restart can still accept an in-flight seek that lands
			// after the restart; that is expected, with no backward-timeline guess.
			if (
				request.lyrics_track_key !== undefined &&
				snapshot?.current_id !== request.lyrics_track_key
			)
				return { status: "stale" };
			if (
				!snapshot?.seek_enabled ||
				!Number.isSafeInteger(request.position_ms) ||
				request.position_ms < 0 ||
				request.position_ms > snapshot.duration_ms
			)
				return { status: "unavailable" };
			await api.seekTo(request.position_ms);
		}
		return { status, snapshot: current() };
	}
});
