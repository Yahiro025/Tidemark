import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import {
	LOAD_LYRICS_LABEL,
	LYRIC_SLOT_HEIGHT,
	LYRICS_UNAVAILABLE_LABEL,
	LyricLineList,
	LyricsSection
} from "./LyricsSection";
import type { Lyrics } from "./lyrics";

const sheet: Lyrics = {
	track_id: "spotify:entry-a",
	synced: true,
	lines: [
		{ t: 0, text: "intro" },
		{ t: 5000, text: "verse" },
		{ t: 12000, text: "chorus" }
	]
};

test("a synced sheet without onSeek renders plain lines, never seek buttons", () => {
	const html = renderToStaticMarkup(<LyricsSection lyrics={sheet} positionMs={6000} />);
	expect(html).toContain("intro");
	expect(html).not.toContain("<button");
	expect(html).not.toContain("is-seekable");
	expect(html).toContain(`height:${LYRIC_SLOT_HEIGHT}px`);
});

test("a synced sheet with onSeek renders seekable buttons", () => {
	const html = renderToStaticMarkup(
		<LyricsSection lyrics={sheet} positionMs={6000} onSeek={() => {}} />
	);
	expect(html).toContain("<button");
	expect(html).toContain("is-seekable");
});

test("clicking a seekable line calls onSeek with that line's start once", () => {
	const calls: number[] = [];
	const tree = LyricLineList({
		lyrics: sheet,
		active: 1,
		onSeek: (ms) => calls.push(ms),
		lineRefs: { current: [] }
	});
	const lines = tree.props.children as Array<{ props: Record<string, any> }>;
	expect(lines).toHaveLength(3);
	expect(lines[1].props.className).toContain("is-seekable");
	lines[1].props.onClick();
	expect(calls).toEqual([5000]);
});

test("copy constants are the exact strings the tests assert", () => {
	expect(LOAD_LYRICS_LABEL).toBe("Load lyrics");
	expect(LYRICS_UNAVAILABLE_LABEL).toBe("Lyrics unavailable");
});
