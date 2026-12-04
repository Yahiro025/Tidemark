import { afterAll, expect, test } from "bun:test";

// The connector opens one connection at import and keeps it for the browser's
// lifetime, so every case drives the same socket instead of reimporting.
const sent = [];
let socket;
class Socket {
	constructor() {
		socket = this;
		this.readyState = 1;
	}
	send(value) {
		sent.push(JSON.parse(value));
	}
	close() {
		this.readyState = 3;
	}
}
const previousWebSocket = globalThis.WebSocket;
globalThis.WebSocket = Socket;
globalThis.__TIDEMARK_MEDIA_CONFIG__ = { port: 1234, key: "a".repeat(32), source: "spotify" };
await import("./spotify.js");

afterAll(() => {
	globalThis.__tidemarkMediaConnection?.stop();
	delete globalThis.__TIDEMARK_MEDIA_CONFIG__;
	delete globalThis.Spicetify;
	globalThis.WebSocket = previousWebSocket;
});

function track(uid) {
	return { uid, uri: `spotify:track:${uid}`, metadata: { title: uid, artist_name: "Artist" } };
}

// A new origin object is a new connector session. Swapping the queue on the
// same origin models Spotify moving to another occurrence within one session.
function player(tracks) {
	const state = { current: tracks[0] };
	const seeks = [];
	const origin = {
		getQueue: () => ({ current: state.current, queued: [state.current], nextUp: [] }),
		_queue: {
			getInternalQueue: () => ({
				queueRevision: 1,
				nextTracks: tracks.map((contextTrack) => ({ contextTrack }))
			})
		},
		seekTo(ms) {
			seeks.push(ms);
		}
	};
	globalThis.Spicetify = {
		Player: {
			origin,
			data: { item: state.current },
			getDuration: () => 200000,
			getProgress: () => 1000,
			isPlaying: () => true
		}
	};
	return {
		seeks,
		play(track) {
			state.current = track;
		}
	};
}

async function published() {
	await socket.onmessage({ data: JSON.stringify({ op: "poll" }) });
	return sent.filter((message) => message.op === "inventory").at(-1).snapshots[0];
}

async function request(value) {
	await socket.onmessage({ data: JSON.stringify(value) });
	return sent.filter((message) => message.op === "result" && message.id === value.id).at(-1);
}

test("Spotify answers tab commands as unavailable without reading the player", async () => {
	for (const op of ["mute", "unmute", "show"])
		await socket.onmessage({ data: JSON.stringify({ id: op, session: "tab:1", op }) });
	expect(
		sent.filter((message) => message.op === "result" && ["mute", "unmute", "show"].includes(message.id))
	).toEqual([
		{ op: "result", id: "mute", status: "unavailable" },
		{ op: "result", id: "unmute", status: "unavailable" },
		{ op: "result", id: "show", status: "unavailable" }
	]);
});

test("a lyric seek with the fresh current uid seeks and returns dispatched", async () => {
	const p = player([track("track1"), track("track2")]);
	const snapshot = await published();
	const result = await request({
		id: "lyrics-match",
		session: snapshot.session,
		op: "seek",
		position_ms: 42000,
		lyrics_track_key: snapshot.current_id
	});
	expect(result.status).toBe("dispatched");
	expect(p.seeks).toEqual([42000]);
});

test("a lyric seek after the session moved to another track is stale and seeks nothing", async () => {
	const tracks = [track("track1"), track("track2")];
	const p = player(tracks);
	const snapshot = await published();
	// Same origin and session; only the playing occurrence changes.
	p.play(tracks[1]);
	const result = await request({
		id: "lyrics-moved",
		session: snapshot.session,
		op: "seek",
		position_ms: 42000,
		lyrics_track_key: snapshot.current_id
	});
	expect(result.status).toBe("stale");
	expect(p.seeks).toEqual([]);
	expect((await published()).session).toBe(snapshot.session);
});

test("a plain seek without a lyrics key keeps working", async () => {
	const p = player([track("track1"), track("track2")]);
	const snapshot = await published();
	const result = await request({
		id: "plain-seek",
		session: snapshot.session,
		op: "seek",
		position_ms: 90000
	});
	expect(result.status).toBe("dispatched");
	expect(p.seeks).toEqual([90000]);
});
