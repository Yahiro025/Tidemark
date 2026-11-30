import { expect, test } from "bun:test";
import {
	activeLyricLine,
	bumpedLyricsRevision,
	canOfferOnlineLyrics,
	lyricSlotView,
	lyricsReplyApplies,
	onlineLyricsOutcome,
	type FetchedLyrics,
	type Lyrics,
	type LyricsSourceView,
	type LyricsStatusEntry
} from "./lyrics";

const sheet = (trackId: string, synced = true): Lyrics => ({
	track_id: trackId,
	synced,
	lines: [
		{ t: 0, text: "first" },
		{ t: 5000, text: "second" }
	]
});

const source = (generation: string, trackKey: string, extra: Partial<LyricsSourceView> = {}) =>
	({ generation, trackKey, sheet: null, eligible: true, ...extra }) as LyricsSourceView;

const fetched = (
	revision: number,
	generation: string,
	trackKey: string,
	trackId = trackKey
): FetchedLyrics => ({ revision, generation, trackKey, lyrics: sheet(trackId) });

test("active line is the last start at or before the position", () => {
	const lines = [
		{ t: 0, text: "intro" },
		{ t: 5000, text: "verse" },
		{ t: 12000, text: "chorus" }
	];
	expect(activeLyricLine(lines, 0)).toBe(0);
	expect(activeLyricLine(lines, 4999)).toBe(0);
	expect(activeLyricLine(lines, 5000)).toBe(1);
	expect(activeLyricLine(lines, 99999)).toBe(2);
});

test("before the first start there is no active line", () => {
	expect(activeLyricLine([{ t: 3000, text: "later" }], 2999)).toBe(-1);
	expect(activeLyricLine([], 1000)).toBe(-1);
});

test("consent off or an ineligible payload never offers a lookup", () => {
	const eligible = source("spotify:a", "entry-a");
	expect(canOfferOnlineLyrics({ onlineEnabled: true, source: eligible })).toBe(true);
	expect(canOfferOnlineLyrics({ onlineEnabled: false, source: eligible })).toBe(false);
	expect(
		canOfferOnlineLyrics({ onlineEnabled: true, source: source("spotify:a", "entry-a", { eligible: false }) })
	).toBe(false);
	expect(
		canOfferOnlineLyrics({ onlineEnabled: true, source: source("", "entry-a") })
	).toBe(false);
	expect(
		canOfferOnlineLyrics({ onlineEnabled: true, source: source("spotify:a", "") })
	).toBe(false);
	expect(
		canOfferOnlineLyrics({
			onlineEnabled: true,
			source: source("spotify:a", "entry-a", { sheet: sheet("entry-a") })
		})
	).toBe(false);
});

test("a connector sheet is shown and stays seekable", () => {
	const view = lyricSlotView({
		onlineEnabled: false,
		source: source("spotify:a", "entry-a", { sheet: sheet("entry-a") }),
		revision: 0,
		fetched: null,
		status: null
	});
	expect(view.kind).toBe("sheet");
	if (view.kind !== "sheet") return;
	expect(view.lyrics.track_id).toBe("entry-a");
	expect(view.seekable).toBe(true);
});

test("an online sheet renders plain text and never becomes seekable", () => {
	const view = lyricSlotView({
		onlineEnabled: true,
		source: source("windows:1", "entry-a"),
		revision: 1,
		fetched: fetched(1, "windows:1", "entry-a", "provider-id"),
		status: null
	});
	expect(view.kind).toBe("sheet");
	if (view.kind !== "sheet") return;
	expect(view.seekable).toBe(false);
});

test("close then reopen bumps twice and rejects the reply from before the close", () => {
	let revision = 0;
	const beforeClose = { revision, generation: "spotify:a", trackKey: "entry-a" };
	revision = bumpedLyricsRevision(revision); // closed
	revision = bumpedLyricsRevision(revision); // reopened
	expect(revision).toBe(2);
	expect(
		lyricsReplyApplies({
			ticket: beforeClose,
			currentRevision: revision,
			onlineEnabled: true,
			current: source("spotify:a", "entry-a")
		})
	).toBe(false);
});

test("consent off then on bumps twice and rejects the reply from before the opt-out", () => {
	let revision = 0;
	const beforeOptOut = { revision, generation: "windows:1", trackKey: "entry-a" };
	revision = bumpedLyricsRevision(revision); // off
	revision = bumpedLyricsRevision(revision); // on
	expect(revision).toBe(2);
	const current = source("windows:1", "entry-a");
	expect(
		lyricsReplyApplies({
			ticket: beforeOptOut,
			currentRevision: revision,
			onlineEnabled: true,
			current
		})
	).toBe(false);
	// Consent itself is also checked after the await.
	expect(
		lyricsReplyApplies({
			ticket: { ...beforeOptOut, revision },
			currentRevision: revision,
			onlineEnabled: false,
			current
		})
	).toBe(false);
});

test("A -> B -> A never returns A's earlier sheet under the new window", () => {
	let revision = 1;
	const a = source("spotify:a", "entry-a");
	const b = source("spotify:b", "entry-b");
	const aSheet = fetched(revision, a.generation, a.trackKey);
	expect(
		lyricSlotView({
			onlineEnabled: true,
			source: a,
			revision,
			fetched: aSheet,
			status: null
		}).kind
	).toBe("sheet");

	revision = bumpedLyricsRevision(revision);
	expect(
		lyricSlotView({
			onlineEnabled: true,
			source: b,
			revision,
			fetched: aSheet,
			status: null
		}).kind
	).toBe("load");

	revision = bumpedLyricsRevision(revision);
	expect(
		lyricSlotView({
			onlineEnabled: true,
			source: a,
			revision,
			fetched: aSheet,
			status: null
		}).kind
	).toBe("load");
});

test("a track change clears the old sheet and status to the Load lyrics prompt", () => {
	const a = source("spotify:a", "entry-a");
	const b = source("spotify:b", "entry-b");
	const oldSheet = fetched(1, a.generation, a.trackKey);
	const oldStatus: LyricsStatusEntry = {
		revision: 1,
		generation: a.generation,
		trackKey: a.trackKey,
		status: "not_found"
	};
	const view = lyricSlotView({
		onlineEnabled: true,
		source: b,
		revision: 2,
		fetched: oldSheet,
		status: oldStatus
	});
	expect(view).toEqual({ kind: "load" });
	// The same stale entries still cannot paint if consent is later turned off.
	expect(
		lyricSlotView({
			onlineEnabled: false,
			source: b,
			revision: 2,
			fetched: oldSheet,
			status: oldStatus
		})
	).toEqual({ kind: "unavailable" });
});

test("a non-actionable status is unavailable with no provider text", () => {
	for (const status of ["disabled", "unsupported", "not_found", "instrumental", "mismatched", "rate_limited", "timeout", "error"] as const) {
		const view = lyricSlotView({
			onlineEnabled: true,
			source: source("windows:1", "entry-a"),
			revision: 1,
			fetched: null,
			status: { revision: 1, generation: "windows:1", trackKey: "entry-a", status }
		});
		expect(view).toEqual({ kind: "unavailable" });
	}
});

test("the reply parser accepts found sheets and degrades malformed payloads to error", () => {
	expect(onlineLyricsOutcome({ status: "found", lyrics: sheet("provider") })).toEqual({
		status: "found",
		lyrics: sheet("provider")
	});
	expect(onlineLyricsOutcome({ status: "found", lyrics: { lines: [] } })).toEqual({
		status: "error",
		lyrics: null
	});
	expect(onlineLyricsOutcome({ status: "unknown-provider-status" })).toEqual({
		status: "error",
		lyrics: null
	});
	expect(onlineLyricsOutcome("nope")).toEqual({ status: "error", lyrics: null });
});
