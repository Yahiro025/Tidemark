import { test, expect, type Page } from "@playwright/test";
import path from "node:path";
import { LOAD_LYRICS_LABEL, LYRICS_UNAVAILABLE_LABEL } from "../src/media/lyrics";

const MOCK = path.join(import.meta.dirname, "tauri-mock.js");

const sheet = (trackId: string) => ({
	track_id: trackId,
	synced: true,
	lines: [
		{ t: 0, text: "first line" },
		{ t: 5000, text: "second line" },
		{ t: 10000, text: "third line" },
		{ t: 15000, text: "fourth line" }
	]
});

const media = (extra: Record<string, unknown> = {}) => ({
	target_generation: "spotify:a",
	title: "Current item",
	artist: "Artist",
	is_playing: true,
	has_media: true,
	position_ms: 10000,
	duration_ms: 180000,
	seek_enabled: true,
	position_updated_at: Date.now(),
	track_key: "entry-a",
	lyrics_lookup_eligible: true,
	...extra
});

const card = (generation: string, source = "Spotify", extra: Record<string, unknown> = {}) => ({
	generation,
	source,
	app: source,
	title: `Track ${generation}`,
	artist: "Artist",
	is_playing: true,
	artwork: null,
	position_ms: 10000,
	duration_ms: 180000,
	seek_enabled: true,
	position_updated_at: Date.now(),
	queue: true,
	primary: false,
	track_key: "entry-a",
	lyrics_lookup_eligible: false,
	lyrics: null,
	...extra
});

async function enableMyFinder(page: Page) {
	await page.evaluate(() =>
		(window as any).__emit("myfinder-changed", {
			revision: 1,
			available: true,
			hidden: false,
			height: 24,
			color: [22, 23, 25],
			menuRight: 100
		})
	);
	await page.waitForTimeout(400);
}

async function boot(
	page: Page,
	layout: "compact" | "classic" = "compact",
	integrated = false,
	onlineLyrics = false
) {
	await page.addInitScript({ path: MOCK });
	await page.addInitScript(
		({ layout, onlineLyrics }) => {
			localStorage.setItem("bloom-media-layout", layout);
			localStorage.setItem(
				"bloom-media-lyrics-online-enabled",
				onlineLyrics ? "true" : "false"
			);
			const w = window as any;
			const original = w.__TAURI_INTERNALS__.invoke;
			w.__mediaAvailable = 420;
			w.__lyricsFetch = null;
			w.__lyricsResolve = null;
			w.__TAURI_INTERNALS__.invoke = (cmd: string, args: any) => {
				if (cmd === "media_lyrics_fetch") {
					const safeArgs = args === undefined ? {} : args;
					w.__invokes.push({ cmd, args: JSON.parse(JSON.stringify(safeArgs)) });
					if (typeof w.__lyricsFetch === "function") return w.__lyricsFetch(args);
					return Promise.resolve({ status: "not_found" });
				}
				if (cmd === "media_panel_bounds") return Promise.resolve(w.__mediaAvailable);
				if (cmd === "media_lyrics_seek") return Promise.resolve("dispatched");
				if (cmd === "media_queue_get")
					return Promise.resolve({
						generation: args.generation,
						available: true,
						source: "Spotify",
						revision: "rev1",
						entries: Array.from({ length: 6 }, (_, i) => ({
							id: `occurrence-${i}`,
							title: "Same title",
							artist: "Artist",
							duration: "3:20"
						}))
					});
				return original(cmd, args);
			};
		},
		{ layout, onlineLyrics }
	);
	await page.goto("/");
	await expect(page.locator(".bloom")).toBeVisible();
	await page.waitForTimeout(800);
	if (integrated) await enableMyFinder(page);
}

async function emitMedia(page: Page, info: Record<string, unknown>) {
	await page.evaluate((payload) => (window as any).__emit("media-update", payload), info);
}

async function emitList(page: Page, cards: unknown[], otherAudio = false) {
	await page.evaluate((payload) => (window as any).__emit("media-list", payload), {
		cards,
		other_audio: otherAudio
	});
}

async function openMusic(page: Page) {
	await page.getByRole("button", { name: "Open music" }).click();
	await expect(page.locator(".cmp, .msf, .compact-premium-layout").first()).toBeVisible();
	await page.waitForTimeout(500);
}

const islandHeight = (page: Page) =>
	page.evaluate(() => document.querySelector(".bloom")!.getBoundingClientRect().height);

const lyricInvokes = (page: Page) =>
	page.evaluate(() =>
		(window as any).__invokes.filter((entry: any) => entry.cmd === "media_lyrics_fetch")
	);

async function setOnlineConsent(page: Page, enabled: boolean) {
	await page.evaluate((enabled) => {
		const key = "bloom-media-lyrics-online-enabled";
		localStorage.setItem(key, String(enabled));
		(window as any).__emit("settings-changed", { key, value: String(enabled) });
	}, enabled);
	await page.waitForTimeout(80);
}

async function serveFoundLyrics(page: Page, line: string) {
	await page.evaluate((line) => {
		(window as any).__lyricsFetch = (args: { trackKey: string }) =>
			Promise.resolve({
				status: "found",
				lyrics: {
					track_id: args.trackKey,
					synced: true,
					lines: [
						{ t: 0, text: line },
						{ t: 60000, text: `${line} later` }
					]
				}
			});
	}, line);
}

async function holdLyricsReply(page: Page) {
	await page.evaluate(() => {
		(window as any).__lyricsFetch = (args: unknown) =>
			new Promise((resolve) => {
				(window as any).__lyricsResolve = resolve;
			});
	});
}

async function resolveLyricsReply(page: Page, status: string, line: string) {
	await page.evaluate(
		({ status, line }) => {
			(window as any).__lyricsResolve({
				status,
				lyrics:
					status === "found"
						? {
								track_id: "provider",
								synced: true,
								lines: [{ t: 0, text: line }]
							}
						: null
			});
		},
		{ status, line }
	);
}

test("compact: a closed sheet keeps the base height and the open slot grows once", async ({
	page
}) => {
	await boot(page);
	await emitMedia(page, media({ lyrics: null }));
	await openMusic(page);
	await expect(page.locator(".cmp")).toBeVisible();
	await page.waitForTimeout(700);
	const withoutSheet = await islandHeight(page);

	await emitMedia(page, media({ lyrics: sheet("entry-a") }));
	await page.waitForTimeout(700);
	const closed = await islandHeight(page);
	expect(Math.abs(closed - withoutSheet)).toBeLessThanOrEqual(1);
	await expect(page.locator(".cmp-lyrics")).toHaveCount(0);

	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.locator(".cmp-lyrics")).toBeVisible();
	await page.waitForTimeout(700);
	const open = await islandHeight(page);
	expect(open - closed).toBeGreaterThan(40);
	expect(open - closed).toBeLessThan(75);
	await expect(page.getByRole("button", { name: "Pause", exact: true })).toBeInViewport();
});

test("classic: the slot follows the transport, adds no scrubber, and keeps chrome", async ({
	page
}) => {
	await boot(page, "classic");
	await emitMedia(page, media({ lyrics: sheet("entry-a") }));
	await openMusic(page);
	await expect(page.locator(".compact-premium-layout")).toBeVisible();
	await enableMyFinder(page);
	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.locator(".cmp-lyrics")).toHaveCount(1);

	const followsTransport = await page.evaluate(() => {
		const controls = document.querySelector(".controls-row-sleek");
		const lyrics = document.querySelector(".cmp-lyrics");
		if (!controls || !lyrics) return false;
		return (controls.compareDocumentPosition(lyrics) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
	});
	expect(followsTransport).toBe(true);
	expect(await page.locator(".cmp-seek, .msf-seek").count()).toBe(0);

	const play = page.locator(".play-pause-btn-floating");
	await expect(play).toBeInViewport();
	const box = (await play.boundingBox())!;
	const hit = await page.evaluate(
		({ x, y }) => {
			const el = document.elementFromPoint(x, y);
			return !!el?.closest(".play-pause-btn-floating");
		},
		{ x: box.x + box.width / 2, y: box.y + box.height / 2 }
	);
	expect(hit).toBe(true);
	await expect(page.getByRole("button", { name: "Close", exact: true })).toBeInViewport();
});

test("560px stack: opening lyrics closes Up next and keeps one internal scroller", async ({
	page
}) => {
	await page.setViewportSize({ width: 1280, height: 560 });
	await boot(page);
	await page.evaluate(() => ((window as any).__mediaAvailable = 560));
	await emitMedia(page, media());
	await emitList(page, [
		card("spotify:a", "Spotify", { primary: true, lyrics: sheet("entry-a") }),
		card("youtube:b", "YouTube")
	]);
	await openMusic(page);
	await expect(page.locator(".msf-focus")).toBeVisible();
	await enableMyFinder(page);
	await page.getByRole("button", { name: "Up next", exact: true }).click();
	await expect(page.getByRole("region", { name: "Up next" })).toBeVisible();
	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.getByRole("region", { name: "Up next" })).toHaveCount(0);
	await expect(page.locator(".cmp-lyrics")).toBeVisible();
	await page.waitForTimeout(800);

	expect(await islandHeight(page)).toBeLessThanOrEqual(560);
	const scrollState = await page.evaluate(() => {
		const root = document.querySelector(".msf") as HTMLElement;
		const scrollers: string[] = [];
		for (const el of [root, ...root.querySelectorAll<HTMLElement>("*")]) {
			const style = getComputedStyle(el);
			if (!/(auto|scroll)/.test(style.overflowY)) continue;
			if (el.scrollHeight > el.clientHeight + 1) scrollers.push(el.className);
		}
		return { overflow: root.scrollHeight - root.clientHeight, scrollers };
	});
	expect(scrollState.overflow).toBeLessThanOrEqual(1);
	expect(scrollState.scrollers).toEqual(["cmp-lyrics"]);
	await expect(page.locator(".msf-play")).toBeInViewport();
	await expect(page.getByRole("button", { name: "Close", exact: true })).toBeInViewport();
});

test("stack: lyrics take the lower region, then give the queue back without moving focus", async ({
	page
}) => {
	await boot(page);
	await emitMedia(page, media());
	await emitList(page, [
		card("spotify:a", "Spotify", { primary: true, lyrics: sheet("entry-a") }),
		card("youtube:b", "YouTube")
	]);
	await openMusic(page);
	const focus = page.locator(".msf-focus");
	await expect(focus).toHaveAttribute("aria-label", "Spotify: Track spotify:a");
	await page.getByRole("button", { name: "Up next", exact: true }).click();
	await expect(page.getByRole("region", { name: "Up next" })).toBeVisible();

	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.getByRole("region", { name: "Up next" })).toHaveCount(0);
	await expect(page.locator(".cmp-lyrics")).toBeVisible();
	await expect(focus).toHaveAttribute("aria-label", "Spotify: Track spotify:a");

	await page.getByRole("button", { name: "Hide lyrics", exact: true }).click();
	await expect(page.getByRole("region", { name: "Up next" })).toBeVisible();
	await expect(focus).toHaveAttribute("aria-label", "Spotify: Track spotify:a");
});

test("copy: the closed prompt and unavailable status are the exported strings", async ({
	page
}) => {
	await boot(page);
	await emitMedia(page, media({ lyrics: null }));
	await openMusic(page);
	const toggle = page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true });
	await expect(toggle).toHaveAccessibleName(LOAD_LYRICS_LABEL);
	await toggle.click();
	await expect(page.locator(".cmp-lyrics-status")).toHaveText(LYRICS_UNAVAILABLE_LABEL);
	await expect(page.getByText("lyrics slot", { exact: true })).toHaveCount(0);
});

test("online consent off: opening shows unavailable and issues zero lookups", async ({ page }) => {
	await boot(page);
	await emitMedia(page, media({ lyrics: null, lyrics_lookup_eligible: true }));
	await openMusic(page);
	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.locator(".cmp-lyrics-status")).toHaveText(LYRICS_UNAVAILABLE_LABEL);
	expect(await lyricInvokes(page)).toHaveLength(0);
});

test("online consent on: one open issues one lookup and the sheet is plain spans", async ({
	page
}) => {
	await boot(page, "compact", false, true);
	await serveFoundLyrics(page, "online first line");
	await emitMedia(page, media({ lyrics: null, lyrics_lookup_eligible: true }));
	await openMusic(page);
	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.locator(".cmp-lyrics")).toContainText("online first line");

	const calls = await lyricInvokes(page);
	expect(calls).toHaveLength(1);
	expect(calls[0].args).toEqual({ generation: "spotify:a", trackKey: "entry-a" });

	// Synced online sheets never become seek buttons.
	expect(await page.locator(".cmp-lyrics button").count()).toBe(0);
	expect(await page.locator(".cmp-lyrics span.cmp-lyric").count()).toBeGreaterThan(0);
	const seekCalls = await page.evaluate(() =>
		(window as any).__invokes.filter((entry: any) => entry.cmd === "media_lyrics_seek")
	);
	expect(seekCalls).toHaveLength(0);
});

test("dismiss mid-flight: a late reply never paints", async ({ page }) => {
	await boot(page, "compact", false, true);
	await holdLyricsReply(page);
	await emitMedia(page, media({ lyrics: null, lyrics_lookup_eligible: true }));
	await openMusic(page);
	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	expect(await lyricInvokes(page)).toHaveLength(1);

	await page.getByRole("button", { name: "Hide lyrics", exact: true }).click();
	await resolveLyricsReply(page, "found", "late reply line");
	await page.waitForTimeout(300);

	await expect(page.locator(".cmp-lyrics")).toHaveCount(0);
	await expect(page.getByText("late reply line", { exact: true })).toHaveCount(0);
});

test("track change while open clears to Load lyrics, then one manual lookup", async ({ page }) => {
	await boot(page, "compact", false, true);
	await serveFoundLyrics(page, "old track line");
	await emitMedia(page, media({ lyrics: null, lyrics_lookup_eligible: true }));
	await openMusic(page);
	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.locator(".cmp-lyrics")).toContainText("old track line");
	expect(await lyricInvokes(page)).toHaveLength(1);

	await serveFoundLyrics(page, "new track line");
	await emitMedia(
		page,
		media({
			target_generation: "spotify:b",
			track_key: "entry-b",
			title: "Next item",
			lyrics: null,
			lyrics_lookup_eligible: true
		})
	);
	await expect(page.locator(".cmp-lyric")).toHaveCount(0);
	await expect(page.locator(".cmp-lyrics")).toHaveCount(0);
	const load = page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true });
	await expect(load).toBeVisible();
	// Clearing is not a new lookup.
	expect(await lyricInvokes(page)).toHaveLength(1);

	await load.click();
	await expect(page.locator(".cmp-lyrics")).toContainText("new track line");
	const calls = await lyricInvokes(page);
	expect(calls).toHaveLength(2);
	expect(calls[1].args).toEqual({ generation: "spotify:b", trackKey: "entry-b" });
});

test("stack focus change clears to Load lyrics with no automatic lookup", async ({ page }) => {
	await boot(page, "compact", false, true);
	await serveFoundLyrics(page, "focus a line");
	await emitMedia(page, media());
	await emitList(page, [
		card("spotify:a", "Spotify", {
			primary: true,
			track_key: "entry-a",
			lyrics_lookup_eligible: true
		}),
		card("youtube:b", "YouTube", {
			track_key: "entry-b",
			lyrics_lookup_eligible: true
		})
	]);
	await openMusic(page);
	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.locator(".cmp-lyrics")).toContainText("focus a line");
	expect(await lyricInvokes(page)).toHaveLength(1);

	await serveFoundLyrics(page, "focus b line");
	// Dropping the focused card hands focus to the primary, still with two
	// players so the stack (not the single card) stays on screen.
	await emitList(page, [
		card("youtube:b", "YouTube", {
			primary: true,
			track_key: "entry-b",
			lyrics_lookup_eligible: true
		}),
		card("spotify:c", "Spotify", {
			track_key: "entry-c",
			lyrics_lookup_eligible: true
		})
	]);
	await expect(page.locator(".cmp-lyric")).toHaveCount(0);
	await expect(page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true })).toBeVisible();
	expect(await lyricInvokes(page)).toHaveLength(1);

	await page.getByRole("button", { name: LOAD_LYRICS_LABEL, exact: true }).click();
	await expect(page.locator(".cmp-lyrics")).toContainText("focus b line");
	const calls = await lyricInvokes(page);
	expect(calls).toHaveLength(2);
	expect(calls[1].args).toEqual({ generation: "youtube:b", trackKey: "entry-b" });
});
