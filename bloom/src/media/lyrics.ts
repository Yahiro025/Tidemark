export interface LyricLine {
	t: number;
	text: string;
}

export interface Lyrics {
	track_id: string;
	synced: boolean;
	lines: LyricLine[];
}

/** Persisted consent for the opt-in online fallback. */
export const ONLINE_LYRICS_SETTING_KEY = "bloom-media-lyrics-online-enabled";
/** Closed-state prompt, shared so copy tests cannot drift from the toggle. */
export const LOAD_LYRICS_LABEL = "Load lyrics";
/** Status for a payload with no sheet the UI may show. */
export const LYRICS_UNAVAILABLE_LABEL = "Lyrics unavailable";
/** Fixed three-line viewport; App reserves this plus the slot's margins. */
export const LYRIC_SLOT_HEIGHT = 52;
/** Vertical margin around the viewport that the island must also reserve. */
export const LYRIC_SLOT_MARGIN = 6;

export type OnlineLyricsStatus =
	| "found"
	| "not_found"
	| "instrumental"
	| "mismatched"
	| "unsupported"
	| "disabled"
	| "stale"
	| "timeout"
	| "rate_limited"
	| "error";

const ONLINE_STATUSES = new Set<string>([
	"found",
	"not_found",
	"instrumental",
	"mismatched",
	"unsupported",
	"disabled",
	"stale",
	"timeout",
	"rate_limited",
	"error"
]);

/** The one displayed payload: a card or a single-player `MediaInfo`. */
export interface LyricsSourceView {
	generation: string;
	trackKey: string;
	sheet: Lyrics | null;
	eligible: boolean;
}

/** A reply is bound to the render window that asked for it. */
export interface LyricsRequestTicket {
	revision: number;
	generation: string;
	trackKey: string;
}

export interface FetchedLyrics extends LyricsRequestTicket {
	lyrics: Lyrics;
}

export interface LyricsStatusEntry extends LyricsRequestTicket {
	status: OnlineLyricsStatus;
}

export type LyricsView =
	| { kind: "sheet"; lyrics: Lyrics; seekable: boolean }
	| { kind: "load" }
	| { kind: "unavailable" };

const isText = (value: unknown): value is string => typeof value === "string";

/** One validator for connector and online sheets, so the renderer stays single. */
export function parseLyrics(value: unknown): Lyrics | null {
	if (!value || typeof value !== "object") return null;
	const sheet = value as Record<string, unknown>;
	if (!isText(sheet.track_id) || !sheet.track_id) return null;
	if (typeof sheet.synced !== "boolean" || !Array.isArray(sheet.lines)) return null;
	const lines: LyricLine[] = [];
	for (const line of sheet.lines) {
		if (!line || typeof line !== "object") return null;
		const entry = line as Record<string, unknown>;
		if (typeof entry.t !== "number" || !Number.isFinite(entry.t) || !isText(entry.text))
			return null;
		lines.push({ t: entry.t, text: entry.text });
	}
	return { track_id: sheet.track_id, synced: sheet.synced, lines };
}

/** Every invalidation window gets a new revision, including A -> B -> A. */
export function bumpedLyricsRevision(revision: number): number {
	return revision + 1;
}

export function sameLyricsTicket(a: LyricsRequestTicket, b: LyricsRequestTicket): boolean {
	return (
		a.revision === b.revision &&
		a.generation === b.generation &&
		a.trackKey === b.trackKey
	);
}

/** The only conditions that may offer a lookup. */
export function canOfferOnlineLyrics(args: {
	onlineEnabled: boolean;
	source: LyricsSourceView;
}): boolean {
	const { onlineEnabled, source } = args;
	return (
		onlineEnabled &&
		source.eligible &&
		!(source.sheet && source.sheet.lines.length > 0) &&
		source.generation.length > 0 &&
		source.trackKey.length > 0
	);
}

/** A reply paints only in the window and on the payload that asked for it. */
export function lyricsReplyApplies(args: {
	ticket: LyricsRequestTicket;
	currentRevision: number;
	onlineEnabled: boolean;
	current: LyricsSourceView | null;
}): boolean {
	const { ticket, currentRevision, onlineEnabled, current } = args;
	return (
		onlineEnabled &&
		current !== null &&
		current.eligible &&
		ticket.revision === currentRevision &&
		ticket.generation === current.generation &&
		ticket.trackKey === current.trackKey
	);
}

/** Normalize the command reply without ever exposing provider text. */
export function onlineLyricsOutcome(value: unknown): {
	status: OnlineLyricsStatus;
	lyrics: Lyrics | null;
} {
	if (!value || typeof value !== "object") return { status: "error", lyrics: null };
	const reply = value as Record<string, unknown>;
	const status =
		isText(reply.status) && ONLINE_STATUSES.has(reply.status)
			? (reply.status as OnlineLyricsStatus)
			: "error";
	if (status !== "found") return { status, lyrics: null };
	const lyrics = parseLyrics(reply.lyrics);
	if (lyrics && lyrics.lines.length > 0) return { status: "found", lyrics };
	return { status: "error", lyrics: null };
}

/**
 * Derive the visible slot from one source. Connector sheets win because they
 * belong to the payload; a fetched sheet must match both the same identity and
 * the current revision, so a reply from an earlier window can never paint.
 */
export function lyricSlotView(args: {
	onlineEnabled: boolean;
	source: LyricsSourceView;
	revision: number;
	fetched: FetchedLyrics | null;
	status: LyricsStatusEntry | null;
}): LyricsView {
	const { onlineEnabled, source, revision, fetched, status } = args;
	if (source.sheet && source.sheet.lines.length > 0) {
		return { kind: "sheet", lyrics: source.sheet, seekable: true };
	}
	if (!onlineEnabled) return { kind: "unavailable" };
	if (
		fetched &&
		fetched.revision === revision &&
		fetched.generation === source.generation &&
		fetched.trackKey === source.trackKey &&
		fetched.lyrics.lines.length > 0
	) {
		return { kind: "sheet", lyrics: fetched.lyrics, seekable: false };
	}
	if (
		status &&
		status.revision === revision &&
		status.generation === source.generation &&
		status.trackKey === source.trackKey
	) {
		return { kind: "unavailable" };
	}
	return canOfferOnlineLyrics({ onlineEnabled, source })
		? { kind: "load" }
		: { kind: "unavailable" };
}

/**
 * Connector generations are "<client>:<entry>"; native cards carry a bare
 * revision id and tabs carry ":tab:". A lyric seek is connector-only.
 */
export function isConnectorGeneration(generation?: string | null): boolean {
	return !!generation && generation.includes(":") && !generation.includes(":tab:");
}

/// The line being sung at `positionMs`: the last one whose start has passed.
/// Binary search because a long sheet ticks four times a second.
export function activeLyricLine(lines: LyricLine[], positionMs: number): number {
	let low = 0,
		high = lines.length - 1,
		found = -1;
	while (low <= high) {
		const mid = (low + high) >> 1;
		if (lines[mid].t <= positionMs) {
			found = mid;
			low = mid + 1;
		} else {
			high = mid - 1;
		}
	}
	return found;
}
