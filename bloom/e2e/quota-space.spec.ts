import { test, expect, type Locator, type Page } from "@playwright/test";
import path from "node:path";
import type { QuotaAgent } from "../src/quota/protocol";

const MOCK = path.join(import.meta.dirname, "tauri-mock.js");

const later = (ms: number) => new Date(Date.now() + ms).toISOString();
const HOUR = 3600_000;

// The reference photo's snapshot: Claude unavailable, Codex 10% on its 5h
// window, Open Design 71% on its 5h window, Devin 56% Day + 28% Week on a Pro plan, and
// Antigravity idle at 0% on three model groups.
const fixture = (): QuotaAgent[] => [
	{
		id: "claude",
		state: "failed",
		err: "Sign-in expired.",
		help: "Open Claude Code to renew its sign-in, then choose Refresh."
	},
	{
		id: "codex",
		state: "ok",
		used: 10,
		windows: [{ label: "5h", used: 10 }],
		reset5h: later(3.4 * HOUR)
	},
	{ id: "opendesign", state: "ok", used: 71, windows: [{ label: "5h", used: 71 }, { label: "week", used: 23 }] },
	{
		id: "devin",
		state: "ok",
		used: 56,
		plan: "Pro",
		windows: [
			{ label: "week", used: 28 },
			{ label: "day", used: 56 }
		],
		details: [
			{ label: "Day", value: "56% used", resetAt: later(6.3 * HOUR) },
			{ label: "Week", value: "28% used", resetAt: later(2 * 24 * HOUR + 6.3 * HOUR) }
		]
	},
	{
		id: "antigravity",
		state: "ok",
		used: 0,
		reset5h: later(4.9 * HOUR),
		groups: [
			{ name: "Gemini 3 Pro", windows: [{ label: "5h", used: 0 }] },
			{ name: "Claude Sonnet 4.5", windows: [{ label: "5h", used: 0 }] },
			{ name: "GPT-OSS 120B", windows: [{ label: "5h", used: 0 }] }
		]
	}
];

const emitReadings = (page: Page, readings: QuotaAgent[]) =>
	page.evaluate(([ev, pl]) => (window as any).__emit(ev, pl), ["quota-snapshot", readings]);

const emitSnapshot = (page: Page) => emitReadings(page, fixture());

const invokes = (page: Page): Promise<{ cmd: string; args: any }[]> =>
	page.evaluate(() => (window as any).__invokes);

const tooltipIsClipped = (tooltip: Locator): Promise<boolean> => tooltip.evaluate((element) => {
	const box = element.getBoundingClientRect();
	if (box.left < 0 || box.top < 0 || box.right > innerWidth || box.bottom > innerHeight) return true;
	for (let parent = element.parentElement; parent; parent = parent.parentElement) {
		const bounds = parent.getBoundingClientRect();
		const style = getComputedStyle(parent);
		if ((style.overflowX === "hidden" || style.overflowX === "clip") &&
			(box.left < bounds.left - 1 || box.right > bounds.right + 1)) return true;
		if ((style.overflowY === "hidden" || style.overflowY === "clip") &&
			(box.top < bounds.top - 1 || box.bottom > bounds.bottom + 1)) return true;
	}
	return false;
});

// The redesigned card is a warm light surface: a pale background with a
// hairline border and a modest radius, not the old dark glow shell.
const lightSurface = (card: Locator) =>
	card.evaluate((element) => {
		const style = getComputedStyle(element);
		const rgb = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(style.backgroundColor);
		const [r, g, b] = rgb ? rgb.slice(1).map(Number) : [0, 0, 0];
		return {
			light: (r + g + b) / 3,
			warm: r >= b,
			radius: parseFloat(style.borderTopLeftRadius),
			border: parseFloat(style.borderTopWidth)
		};
	});

const expectLightSurface = async (card: Locator) => {
	const surface = await lightSurface(card);
	expect(surface.light).toBeGreaterThan(200);
	expect(surface.warm).toBe(true);
	expect(surface.radius).toBeGreaterThanOrEqual(4);
	expect(surface.radius).toBeLessThanOrEqual(20);
	// App scaling (1.25x device scale) renders the 1px hairline as 0.8
	// subpixels, so the check is that the hairline exists, not its pixel width.
	expect(surface.border).toBeGreaterThan(0);
};

// The light card has no decorative loop of its own: any animation it runs
// must be a one-shot entrance or a value tween, never an infinite glow.
const infiniteAnimations = (card: Locator) =>
	card.evaluate((element) =>
		element
			.getAnimations({ subtree: true })
			.filter((animation) => animation.effect?.getTiming().iterations === Infinity).length
	);

const quotaSpace = (page: Page) => page.getByTestId("quota-space");

// Click the resting pill row, then cycle panels until the quota space mounts.
// The agent badge at the row's left end only cycles agents, so the click goes
// to the last item in the row, a status widget. The
// remembered default may already be quotas, so this never assumes a count.
const openQuotaSpace = async (page: Page) => {
	const row = page.locator(".pill-cluster > :last-child");
	const qs = quotaSpace(page);
	// One panel leaves before the next mounts, so wait out that handoff after
	// each click; clicking again too early cycles past the quota space.
	for (let i = 0; i < 4 && (await qs.count()) === 0; i++) {
		await row.click();
		await qs.waitFor({ state: "visible", timeout: 1000 }).catch(() => {});
	}
	await expect(qs).toBeVisible();
};

test.beforeEach(async ({ page }) => {
	await page.addInitScript({ path: MOCK });
	await page.goto("/");
	await expect(page.locator("div.bloom")).toBeVisible();
	// Startup animation: visibility poll -> ready -> expand.
	await page.waitForTimeout(900);
	await emitSnapshot(page);
	await openQuotaSpace(page);
});

test("renders the reference layout", async ({ page }, testInfo) => {
	const qs = quotaSpace(page);
	// Header caption and the five ring cells, in order.
	await expect(qs.locator(".qs-caption")).toHaveText("Used");
	await expect(page.getByTestId("quota-pin")).toBeVisible();
	await expect(page.getByTestId("quota-close")).toBeVisible();
	await expect(page.getByTestId("quota-cell-claude").locator(".qs-basis")).toHaveText(
		"Unavailable"
	);
	await expect(page.getByTestId("quota-cell-codex").locator(".qs-pct")).toHaveText("10%");
	await expect(page.getByTestId("quota-cell-codex").locator(".qs-basis")).toHaveText("5h");
	await expect(page.getByTestId("quota-cell-opendesign").locator(".qs-pct")).toHaveText("71%");
	await expect(page.getByTestId("quota-cell-opendesign").locator(".qs-basis")).toHaveText("5h");
	await expect(page.getByTestId("quota-cell-devin").locator(".qs-pct")).toHaveText("56%");
	await expect(page.getByTestId("quota-cell-devin").locator(".qs-basis")).toHaveText("Day");
	await expect(page.getByTestId("quota-cell-antigravity").locator(".qs-pct")).toHaveText("0%");
	await expect(page.getByTestId("quota-cell-antigravity").locator(".qs-basis")).toHaveText("5h");

	// The photo selects Devin; click its cell to match.
	await page.getByTestId("quota-cell-devin").click();
	const detail = page.getByTestId("quota-detail");
	await expect(detail.locator(".qs-detail-title")).toHaveText("Devin · Pro");
	const rows = detail.locator(".qs-metric-row");
	await expect(rows).toHaveCount(2);
	await expect(rows.nth(0).locator(".qs-metric-label")).toHaveText("Day");
	await expect(rows.nth(0).locator(".qs-metric-val")).toHaveText("56%");
	await expect(rows.nth(0).locator(".qs-metric-reset")).toContainText("resets in 6h");
	await expect(rows.nth(1).locator(".qs-metric-label")).toHaveText("Week");
	await expect(rows.nth(1).locator(".qs-metric-val")).toHaveText("28%");
	await expect(rows.nth(1).locator(".qs-metric-reset")).toContainText("resets in 2d 6h");
	await expect(qs.locator(".qs-divider")).toHaveCount(0);
	await expect(page.getByTestId("quota-failed")).toHaveCount(0);
	await expect(qs.locator(".qs-header-actions .qs-icon-btn").first()).toBeVisible();
	await expect(page.getByTestId("quota-refresh")).toBeVisible();
	await expect(page.getByTestId("quota-refresh")).toHaveAttribute("aria-label", "Refresh");

	// The panel reports a real height to the window fitter while mounted.
	const heights = (await invokes(page))
		.filter((i) => i.cmd === "set_quota_panel_height")
		.map((i) => i.args?.height);
	expect(heights.some((h) => typeof h === "number" && h > 0)).toBe(true);

	// Screenshot the space itself: `.qs` is the unconstrained content, so the
	// shot keeps the footer the island's scroll cap would crop on screen.
	await qs.screenshot({ path: testInfo.outputPath("quota-space.png") });
});

test("the detail card stays inside the island", async ({ page }) => {
	// The island grows to hold the status row plus the measured `.qs` extent;
	// the detail card is the lowest block, so it proves the fit.
	await page.waitForTimeout(1200);
	const pill = (await page.locator("div.bloom").boundingBox())!;
	const detail = (await page.getByTestId("quota-detail").boundingBox())!;
	expect(detail.y + detail.height).toBeLessThanOrEqual(pill.y + pill.height);
});

test("selecting a ring cell swaps the detail", async ({ page }) => {
	await page.getByTestId("quota-cell-codex").click();
	await expect(page.getByTestId("quota-cell-codex")).toHaveClass(/selected/);
	await expect(page.getByTestId("quota-cell-devin")).not.toHaveClass(/selected/);
	const detail = page.getByTestId("quota-detail");
	await expect(detail.locator(".qs-detail-title")).toHaveText("Codex");
	await expect(detail.locator(".qs-metric-label")).toHaveText("5h");
	await expect(detail.locator(".qs-metric-reset")).toContainText("resets in");
});

test("the reset display toggles countdown to clock", async ({ page }) => {
	await page.getByTestId("quota-cell-codex").click();
	const reset = page.getByTestId("quota-reset");
	const metricReset = page.getByTestId("quota-detail").locator(".qs-metric-reset");
	await expect(reset).toContainText("Countdown");
	await expect(metricReset).toContainText("resets in");
	await reset.click();
	await expect(reset).toContainText("Clock");
	await expect(metricReset).not.toContainText("resets in");
	await expect(metricReset).toContainText(/\d{1,2}:\d{2}/);
	await reset.click();
	await expect(metricReset).toContainText("resets in");
});

test("refresh and the recovery hint call the helper", async ({ page }) => {
	await page.getByTestId("quota-refresh").click();
	let calls = (await invokes(page)).filter((i) => i.cmd === "refresh_quota");
	expect(calls).toContainEqual({ cmd: "refresh_quota", args: { id: null } });

	// The failed agent's hint is a per-agent refresh button.
	await page.getByTestId("quota-cell-claude").click();
	const hint = page.getByTestId("quota-hint");
	await expect(hint).toContainText("Open Claude Code");
	await hint.click();
	calls = (await invokes(page)).filter((i) => i.cmd === "refresh_quota");
	expect(calls).toContainEqual({ cmd: "refresh_quota", args: { id: "claude" } });
});

test("model groups expand from the toggle", async ({ page }) => {
	await page.getByTestId("quota-cell-antigravity").click();
	const toggle = page.getByTestId("quota-groups-toggle");
	await expect(toggle).toContainText("3 model groups");
	await expect(page.getByTestId("quota-groups")).toHaveCount(0);
	await toggle.click();
	const groups = page.getByTestId("quota-groups");
	await expect(groups).toBeVisible();
	await expect(groups.locator(".qs-group-name")).toHaveText([
		"Gemini 3 Pro",
		"Claude Sonnet 4.5",
		"GPT-OSS 120B"
	]);
});

test("pin holds the notch open through pointer-leave", async ({ page }) => {
	const qs = quotaSpace(page);
	// Sanity: unpinned, leaving the pointer collapses the notch.
	await page.mouse.move(640, 780);
	await expect(qs).toHaveCount(0, { timeout: 4000 });

	await openQuotaSpace(page);
	await page.getByTestId("quota-pin").click();
	await page.mouse.move(640, 780);
	await page.waitForTimeout(700);
	await expect(qs).toBeVisible();

	// Unpinning releases the deferred leave and the notch closes.
	await page.getByTestId("quota-pin").click();
	await expect(qs).toHaveCount(0, { timeout: 4000 });
});

test("close collapses the notch", async ({ page }) => {
	const qs = quotaSpace(page);
	const before = (await page.locator("div.bloom").boundingBox())!;
	await page.getByTestId("quota-close").click();
	await expect(qs).toHaveCount(0, { timeout: 4000 });
	const after = (await page.locator("div.bloom").boundingBox())!;
	expect(after.height).toBeLessThan(before.height);
});

test("compact moves the marks into the notch row", async ({ page }) => {
	const before = (await page.locator("div.bloom").boundingBox())!;
	await page.getByTestId("quota-compact").click();
	// The panel is gone; the marks now stand where the CPU/network widgets sit.
	await expect(page.getByTestId("quota-space")).toHaveCount(0);
	const strip = page.getByTestId("notch-quota-strip");
	await expect(strip).toBeVisible();
	await expect(strip.locator("[data-testid^='notch-quota-mark-']")).toHaveCount(5);
	await expect(page.getByTestId("notch-quota-mark-opendesign")).toHaveClass(/selected/);
	await expect(page.getByTestId("notch-quota-expand")).toBeVisible();
	await expect
		.poll(async () => (await page.locator("div.bloom").boundingBox())!.height)
		.toBeLessThan(before.height);
	expect(
		(await invokes(page)).some(
			(i) =>
				i.cmd === "save_setting" &&
				i.args?.key === "bloom-quota-compact" &&
				i.args?.value === "true"
		)
	).toBe(true);

	// Pinning holds the strip on screen after the pointer leaves.
	await page.getByTestId("notch-quota-pin").click();
	await page.mouse.move(640, 780);
	await page.waitForTimeout(700);
	await expect(strip).toBeVisible();

	// Expanding restores the full panel.
	await page.getByTestId("notch-quota-expand").click();
	await expect(page.getByTestId("quota-space")).toBeVisible();
});

test("double-clicking a MyFinder quota mark opens that agent's full detail", async ({ page }) => {
	await page.evaluate(() => {
		const mock = window as Window & { __emit: (event: string, payload: unknown) => void };
		mock.__emit("myfinder-changed", {
			revision: 1, available: true, hidden: false, height: 24,
			color: [22, 23, 25], menuRight: 100
		});
	});
	await page.getByTestId("quota-compact").click();
	const strip = page.getByTestId("notch-quota-strip");
	const codex = strip.getByTestId("notch-quota-mark-codex");
	await codex.click();
	await expect(codex).toHaveClass(/selected/);
	await expect(quotaSpace(page)).toHaveCount(0);

	await strip.getByTestId("notch-quota-mark-antigravity").dblclick();
	const panel = quotaSpace(page);
	await expect(panel.getByTestId("quota-cell-antigravity")).toHaveAttribute("aria-pressed", "true");
	await expect(panel.getByTestId("quota-detail")).toContainText("Antigravity");
});

test("hovering a strip mark shows that agent's usage", async ({ page }) => {
	await page.getByTestId("quota-compact").click();
	const mark = page.getByTestId("notch-quota-mark-devin");
	await mark.hover();
	const card = page.getByTestId("quota-hover-card");
	await expect(card).toBeVisible();
	await expect(card).toContainText("Devin");
	await expect(card).toContainText("Day");
	await expect(card).toContainText("44%");
	await expect(card).toContainText("72%");
	const resetRow = card.locator(".qh-row").first();
	await resetRow.hover();
	const resetTooltip = resetRow.locator(".qh-reset-tooltip");
	await expect(resetTooltip).toBeVisible();
	await expect(resetTooltip).toContainText("Resets");
	// The exact reset: a clock today; a later day puts its date in front of the clock.
	await expect(resetTooltip.locator("strong")).toHaveText(/^(?:\d{1,2} [A-Z][a-z]{2} )?\d{1,2}:\d{2}/);
	await expect(card.locator(".qh-row").nth(1).locator(".qh-reset-tooltip strong")).toHaveText(/^\d{1,2} [A-Z][a-z]{2} \d{1,2}:\d{2}/);
	expect(await tooltipIsClipped(resetTooltip)).toBe(false);
	const resetTipBox = (await resetTooltip.boundingBox())!;
	const cardBox = (await card.boundingBox())!;
	expect(resetTipBox.y + resetTipBox.height).toBeLessThanOrEqual(cardBox.y + cardBox.height + 1);

	// Leave the mark: the card goes with it.
	await page.mouse.move(640, 780);
	await expect(card).toHaveCount(0);
});

test("controls never take focus", async ({ page }) => {
	// Opening the panel itself can leave the time control focused; the contract
	// is that clicking quota-space controls never moves that focus.
	const active = () =>
		page.evaluate(() => `${document.activeElement?.tagName}.${document.activeElement?.className}`);
	const before = await active();
	await page.getByTestId("quota-cell-codex").click();
	expect(await active()).toBe(before);
	await page.getByTestId("quota-reset").click();
	expect(await active()).toBe(before);
	await page.getByTestId("quota-refresh").click();
	expect(await active()).toBe(before);
	await page.getByTestId("quota-pin").click();
	expect(await active()).toBe(before);
});

/* The helper reports up to seven readers. With all of them present the
   island must grow to fit the ring row — never the other way round. */
const SEVEN_IDS = ["claude", "kiro", "codex", "opendesign", "copilot", "devin", "antigravity"];

const sevenFixture = (): QuotaAgent[] => [
	{
		id: "claude",
		state: "failed",
		err: "Sign-in expired.",
		help: "Open Claude Code to renew its sign-in, then choose Refresh."
	},
	{
		id: "kiro",
		state: "ok",
		used: 62,
		detail: "Credits",
		windows: [{ label: "credits", used: 62 }]
	},
	{
		id: "codex",
		state: "ok",
		used: 10,
		windows: [{ label: "5h", used: 10 }],
		reset5h: later(3.4 * HOUR)
	},
	{ id: "opendesign", state: "ok", used: 71, windows: [{ label: "5h", used: 71 }, { label: "week", used: 23 }] },
	{
		id: "copilot",
		state: "stale",
		used: 90,
		err: "gh api timed out",
		lastGoodAt: new Date(Date.now() - 42 * 60000).toISOString(),
		observedAt: new Date(Date.now() - 60000).toISOString()
	},
	{
		id: "devin",
		state: "ok",
		used: 56,
		plan: "Pro",
		windows: [
			{ label: "week", used: 28 },
			{ label: "day", used: 56 }
		],
		details: [
			{ label: "Day", value: "56% used", resetAt: later(6.3 * HOUR) },
			{ label: "Week", value: "28% used", resetAt: later(2 * 24 * HOUR + 6.3 * HOUR) }
		]
	},
	{
		id: "antigravity",
		state: "ok",
		used: 0,
		reset5h: later(4.9 * HOUR),
		groups: [
			{ name: "Gemini 3 Pro", windows: [{ label: "5h", used: 0 }] },
			{ name: "Claude Sonnet 4.5", windows: [{ label: "5h", used: 0 }] },
			{ name: "GPT-OSS 120B", windows: [{ label: "5h", used: 0 }] }
		]
	}
];

// The reference photo's Antigravity card: one row per model group, with the
// full model names that a single-line label lane used to ellipsize.
const HOVER_MODELS = [
	"Gemini 3 Pro (High) / 5h",
	"Gemini 3 Pro (Low) / 5h",
	"Claude Sonnet 4.5 (Thinking) / 5h",
	"Claude Sonnet 4.5 / 5h",
	"Gemini 2.5 Pro / 5h"
];

const hoverModelFixture = (): QuotaAgent[] => {
	const agents = sevenFixture();
	agents[6] = {
		id: "antigravity",
		state: "ok",
		used: 100,
		reset5h: later(4.9 * HOUR),
		details: HOVER_MODELS.map((label, i) => ({
			label,
			value: `${[1, 1, 94, 100, 1][i]}% used`,
			resetAt: later((i + 1) * 6 * HOUR)
		}))
	};
	return agents;
};

// A selected agent whose detail block is far taller than any screen cap.
const longFixture = (): QuotaAgent[] => [
	{
		id: "claude",
		state: "ok",
		used: 12,
		details: Array.from({ length: 60 }, (_, i) => ({
			label: `Window ${i + 1} with a long quota label`,
			value: `${i}% used`,
			resetAt: later((i + 1) * HOUR)
		}))
	},
	...sevenFixture().slice(1)
];

const box = async (page: Page, selector: string) => (await page.locator(selector).boundingBox())!;

// The island's width and position spring together; wait until the rect is
// stable for three samples before asserting geometry.
const settlePill = async (page: Page) => {
	let last = "";
	for (let i = 0; i < 30; i++) {
		const b = await box(page, "div.bloom");
		const cur = `${b.x}|${b.width}|${b.height}`;
		if (cur === last) {
			const again = await box(page, "div.bloom");
			if (`${again.x}|${again.width}|${again.height}` === cur) return;
		}
		last = cur;
		await page.waitForTimeout(120);
	}
};

test.describe("seven-agent density", () => {
	test("the ring row stays inside the island", async ({ page }) => {
		await emitReadings(page, sevenFixture());
		await settlePill(page);
		const pill = await box(page, "div.bloom");
		const qs = await box(page, "[data-testid=quota-space]");
		expect(qs.x).toBeGreaterThanOrEqual(pill.x - 0.5);
		expect(qs.x + qs.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
		for (const id of SEVEN_IDS) {
			const cell = await box(page, `[data-testid=quota-cell-${id}]`);
			expect(cell.x).toBeGreaterThanOrEqual(pill.x - 0.5);
			expect(cell.x + cell.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
		}
	});

	test("each cell's contents stay inside its own box", async ({ page }) => {
		await emitReadings(page, sevenFixture());
		await settlePill(page);
		for (const id of SEVEN_IDS) {
			const cell = page.getByTestId(`quota-cell-${id}`);
			const cr = (await cell.boundingBox())!;
			// Text lines ellipsize at the cell edge; the ring block sits
			// inside the tile like in the standalone widget.
			for (const part of [".qs-name", ".qs-basis", ".qs-cell-top"]) {
				const pr = (await cell.locator(part).boundingBox())!;
				expect(pr.x).toBeGreaterThanOrEqual(cr.x - 0.5);
				expect(pr.x + pr.width).toBeLessThanOrEqual(cr.x + cr.width + 0.5);
			}
		}
	});

	// zoom leaves scrollWidth in unzoomed CSS px while rects scale: the
	// width contract must hold at every Bloom scale, not just 1.
	for (const bloomScale of [0.8, 1.25]) {
		test(`the ring row stays inside the island at scale ${bloomScale}`, async ({ page }) => {
			await page.evaluate((v) => localStorage.setItem("bloom-scale", v), String(bloomScale));
			await page.reload();
			await page.waitForTimeout(900);
			await emitReadings(page, sevenFixture());
			await openQuotaSpace(page);
			await settlePill(page);
			const pill = await box(page, "div.bloom");
			const qs = await box(page, "[data-testid=quota-space]");
			expect(qs.x).toBeGreaterThanOrEqual(pill.x - 0.5);
			expect(qs.x + qs.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
			for (const id of SEVEN_IDS) {
				const cell = await box(page, `[data-testid=quota-cell-${id}]`);
				expect(cell.x).toBeGreaterThanOrEqual(pill.x - 0.5);
				expect(cell.x + cell.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
			}
		});
	}

	test("the selected cell reads differently from a hovered one", async ({ page }) => {
		await emitReadings(page, sevenFixture());
		const sel = page.getByTestId("quota-cell-devin");
		await sel.click();
		const hov = page.getByTestId("quota-cell-codex");
		await hov.hover();
		const paint = (el: typeof sel) =>
			el.evaluate((e) => {
				const s = getComputedStyle(e);
				return `${s.backgroundColor}|${s.boxShadow}`;
			});
		expect(await paint(sel)).not.toBe(await paint(hov));
	});

	test("the detail card keeps clearance above the island's bottom edge", async ({ page }) => {
		await emitReadings(page, sevenFixture());
		await page.waitForTimeout(1200);
		const pill = await box(page, "div.bloom");
		const detail = await box(page, ".qs-detail");
		expect(pill.y + pill.height - (detail.y + detail.height)).toBeGreaterThanOrEqual(4);
	});

	test("long detail content scrolls and keeps the detail card reachable", async ({ page }) => {
		await emitReadings(page, longFixture());
		await page.getByTestId("quota-cell-claude").click();
		await page.waitForTimeout(400);
		const dims = await page
			.locator(".quota-viewport")
			.evaluate((e) => ({ scroll: e.scrollHeight, client: e.clientHeight }));
		expect(dims.scroll).toBeGreaterThan(dims.client);
		await page.locator(".qs-detail").scrollIntoViewIfNeeded();
		await expect(page.locator(".qs-detail")).toBeVisible();
	});

	test("leaving the quota space releases its height", async ({ page }) => {
		await emitReadings(page, sevenFixture());
		await page.waitForTimeout(1200);
		// Cycle to the next panel; the quota space must unmount and report a
		// zero height so the window can shrink back.
		const next = page.locator(".pill-cluster > :last-child");
		for (let i = 0; i < 4 && (await quotaSpace(page).count()) > 0; i++) {
			await next.click();
			await page.waitForTimeout(400);
		}
		await expect(quotaSpace(page)).toHaveCount(0);
		const heights = (await invokes(page))
			.filter((i) => i.cmd === "set_quota_panel_height")
			.map((i) => i.args?.height);
		expect(heights).toContain(0);
	});
});

const TEN_IDS = [
	"claude",
	"kiro",
	"codex",
	"opendesign",
	"copilot",
	"devin",
	"antigravity",
	"grokbot",
	"commandcode",
	"qoder"
];

const tenFixture = (): QuotaAgent[] => [
	...sevenFixture(),
	{
		id: "grokbot",
		state: "ok",
		used: 24,
		plan: "Pro",
		windows: [{ label: "week", used: 24 }]
	},
	{
		id: "commandcode",
		state: "ok",
		used: 32,
		plan: "Go",
		windows: [
			{ label: "5h", used: 10 },
			{ label: "week", used: 32 }
		],
		reset5h: later(1.5 * HOUR)
	},
	{
		id: "qoder",
		state: "ok",
		used: 72,
		plan: "Pro Trial",
		details: [
			{ label: "Plan credits", value: "72% used · 215 / 300 credits" },
			{ label: "Add-on credits", value: "4% used · 12 / 300 credits" },
			{ label: "Plan ends", value: "15 Nov" }
		]
	}
];

test.describe("ten-agent density", () => {
	test("the ring row and compact strip stay inside the island with 10 agents", async ({ page }) => {
		await emitReadings(page, tenFixture());
		await settlePill(page);
		const pill = await box(page, "div.bloom");
		const qs = await box(page, "[data-testid=quota-space]");
		expect(qs.x).toBeGreaterThanOrEqual(pill.x - 0.5);
		expect(qs.x + qs.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
		for (const id of TEN_IDS) {
			const cell = await box(page, `[data-testid=quota-cell-${id}]`);
			expect(cell.x).toBeGreaterThanOrEqual(pill.x - 0.5);
			expect(cell.x + cell.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
		}

		// Also check compact strip with 10 agents
		await page.getByTestId("quota-compact").click();
		await expect(page.getByTestId("quota-space")).toHaveCount(0);
		const strip = page.getByTestId("notch-quota-strip");
		await expect(strip).toBeVisible();
		await expect(strip.locator("[data-testid^='notch-quota-mark-']")).toHaveCount(10);
		await settlePill(page);
		const compactPill = await box(page, "div.bloom");
		const stripBox = (await strip.boundingBox())!;
		expect(stripBox.x).toBeGreaterThanOrEqual(compactPill.x - 0.5);
		expect(stripBox.x + stripBox.width).toBeLessThanOrEqual(compactPill.x + compactPill.width + 0.5);
	});
});

/* The island is bounded by the display, not by content alone: max-content
   measures every string unwrapped, so reader errors, hints, detail labels
   and group names can otherwise push cells offscreen (width) or drop the
   footer past the window's bottom edge (height). */
const LONG_STRING = `reader failed fetching https://quota.invalid/api/${"segment-".repeat(24)}end`;

// Long unbroken strings in every lane that feeds `.qs` max-content.
const wideFixture = (): QuotaAgent[] => {
	const agents = sevenFixture();
	agents[0] = { ...agents[0], err: LONG_STRING, help: LONG_STRING };
	agents[5] = {
		...agents[5],
		details: [{ label: LONG_STRING, value: "56% used", resetAt: later(6.3 * HOUR) }]
	};
	agents[6] = {
		...agents[6],
		groups: [{ name: LONG_STRING, windows: [{ label: "5h", used: 0 }] }]
	};
	return agents;
};

// Load at a chosen scale and viewport, then open quotas on wideFixture.
const openWide = async (page: Page, bloomScale: number, w: number, h: number) => {
	await page.setViewportSize({ width: w, height: h });
	await page.evaluate((v) => localStorage.setItem("bloom-scale", v), String(bloomScale));
	await page.reload();
	await page.waitForTimeout(900);
	await emitReadings(page, wideFixture());
	await openQuotaSpace(page);
	await settlePill(page);
};

test.describe("display bounds", () => {
	// A narrow display plus unbounded strings: the island must stop at the
	// available width while capped cells ellipsize rather than clip.
	for (const bloomScale of [0.8, 1, 1.25]) {
		test(`long strings keep the island inside the display at scale ${bloomScale}`, async ({
			page
		}) => {
			await openWide(page, bloomScale, 560, 720);
			const innerWidth = await page.evaluate(() => window.innerWidth);
			const pill = await box(page, "div.bloom");
			const qs = await box(page, "[data-testid=quota-space]");
			expect(pill.width).toBeLessThanOrEqual(innerWidth + 0.5);
			expect(qs.x).toBeGreaterThanOrEqual(pill.x - 0.5);
			expect(qs.x + qs.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
			for (const id of SEVEN_IDS) {
				const cell = await box(page, `[data-testid=quota-cell-${id}]`);
				expect(cell.x).toBeGreaterThanOrEqual(pill.x - 0.5);
				expect(cell.x + cell.width).toBeLessThanOrEqual(pill.x + pill.width + 0.5);
			}
			// Capped cells ellipsize; the name lane keeps its own type size.
			const name = page.getByTestId("quota-cell-devin").locator(".qs-name");
			expect(await name.evaluate((e) => getComputedStyle(e).fontSize)).toBe("10.5px");
		});
	}

	// Sixty detail rows outgrow any monitor: the scrollport must stop at
	// the window's interior (below the 36px status row) so the footer is
	// reachable inside the window, not merely DOM-visible past its edge.
	for (const bloomScale of [0.8, 1, 1.25]) {
		test(`the scrolled detail card stays inside the window at scale ${bloomScale}`, async ({
			page
		}) => {
			await page.setViewportSize({ width: 640, height: 480 });
			await page.evaluate((v) => localStorage.setItem("bloom-scale", v), String(bloomScale));
			await page.reload();
			await page.waitForTimeout(900);
			await emitReadings(page, longFixture());
			await openQuotaSpace(page);
			await page.getByTestId("quota-cell-claude").click();
			await page.waitForTimeout(400);
			const innerHeight = await page.evaluate(() => window.innerHeight);
			const vp = page.locator(".quota-viewport");
			const dims = await vp.evaluate((e) => ({
				scroll: e.scrollHeight,
				client: e.clientHeight,
				bottom: e.getBoundingClientRect().bottom
			}));
			expect(dims.scroll).toBeGreaterThan(dims.client);
			// The viewport's painted bottom edge may not pass the window's
			// bottom edge — the physical clip a mocked harness cannot show.
			expect(dims.bottom).toBeLessThanOrEqual(innerHeight + 0.5);
			await vp.evaluate((e) => {
				e.scrollTop = e.scrollHeight;
			});
			const detail = await box(page, ".qs-detail");
			expect(detail.y + detail.height).toBeLessThanOrEqual(innerHeight + 0.5);
		});
	}
});

/* The collapsed notch's hover badge: one compact ring tile for the pinned
   agent (or the busiest reading when nothing is pinned), beside the status widgets. */
test.describe("hover quota badge", () => {
	// Close the space the beforeEach opened, then hover the collapsed pill.
	const hoverCollapsed = async (page: Page) => {
		await page.getByTestId("quota-close").click();
		await expect(quotaSpace(page)).toHaveCount(0, { timeout: 4000 });
		await page.locator("div.bloom").hover();
	};

	test("shows the busiest agent's dual-ring mark beside the status widgets", async ({ page }) => {
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toBeVisible();
		// Default CPU and Net widgets remain visible beside it.
		const widgets = page.locator(".pill-cluster .passive-feature");
		await expect(widgets).toHaveCount(2);
		const badgeBox = (await badge.boundingBox())!;
		const cpuBox = (await widgets.nth(0).boundingBox())!;
		expect(badgeBox.x + badgeBox.width).toBeLessThanOrEqual(cpuBox.x + 0.5);

		// Open Design is the fixture's highest-used agent at 71%.
		await expect(badge).toHaveAttribute("aria-label", "Open Design. Show next agent");
		// Always both arc tracks, plus the brand mark — and no text.
		await expect(badge.locator("path.qs-ring-track")).toHaveCount(2);
		await expect(badge.locator("svg[aria-label='Open Design']")).toHaveCount(1);
		await expect(badge).not.toContainText("%");
	});

	test("shows the Codex credit balance on the light usage card", async ({ page }, testInfo) => {
		const readings = fixture().map((a) =>
			a.id === "codex"
				? {
						...a,
						used: 100,
						windows: [],
						details: [
							{ label: "5h", value: "0% used", resetAt: later(25 * 60_000) },
							{ label: "Week", value: "100% used", resetAt: later(3 * 24 * HOUR + 8 * HOUR) },
							{ label: "Credits", value: "1862.7016517500" }
						]
					}
				: a
		);
		await emitReadings(page, readings);
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toHaveAttribute("aria-label", "Codex. Show next agent");
		await badge.hover();

		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		await expect(card.locator(".qh-title")).toHaveText("Usage");
		await expect(card.locator(".qh-heading")).toContainText("Codex");
		await expectLightSurface(card);
		const rows = card.locator(".qh-row");
		await expect(rows).toHaveCount(2);
		await expect(rows.first().locator(".qh-label")).toHaveText("5-hour");
		await expect(rows.first().locator(".qh-val")).toHaveText("100% left");
		await expect(rows.nth(1).locator(".qh-label")).toHaveText("Weekly");
		const rounded = await page.evaluate(() => (1862.7).toLocaleString(undefined, { useGrouping: false }));
		const credits = card.locator(".qh-credits");
		await expect(credits).toHaveText(`Credits remaining: ${rounded}`);
		expect((await credits.boundingBox())!.y).toBeLessThan((await rows.first().boundingBox())!.y);
		expect(await card.getByText("Credits remaining", { exact: false }).count()).toBe(1);
		// The old dark shell's legend, info toggle, edge glow and wrapper are gone.
		await expect(
			card.locator(
				".qh-legend, .qh-info, .qh-edge-light, .qh-edge-ring, .qh-content, .qh-subtitle, .qh-used, .qh-reading"
			)
		).toHaveCount(0);
		expect(await infiniteAnimations(card)).toBe(0);
		await card.screenshot({ path: testInfo.outputPath("credits-light.png") });
	});

	test("shows the reference light usage card for Claude", async ({ page }, testInfo) => {
		await emitReadings(page, [{
			id: "claude",
			state: "ok",
			used: 100,
			details: [
				{ label: "5h", value: "100% used", resetAt: later(2 * HOUR + 9 * 60_000) },
				{ label: "Week", value: "22% used", resetAt: later(5 * 24 * HOUR + 13 * HOUR) }
			]
		}]);
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toHaveAttribute("aria-label", "Claude. Show next agent");
		await badge.hover();

		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		await expect(card.locator(".qh-title")).toHaveText("Usage");
		// The title's icon is decorative; the reset lane carries text only.
		await expect(card.locator(".qh-title svg")).toHaveAttribute("aria-hidden", "true");
		await expect(card.locator(".qh-provider")).toHaveText("Claude");
		await expectLightSurface(card);
		const rows = card.locator(".qh-row");
		await expect(rows.locator(".qh-label")).toHaveText(["5-hour", "Weekly"]);
		await expect(rows.locator(".qh-val")).toHaveText(["0% left", "78% left"]);
		// The unit is a separate flex item whose leading space trims away, so a
		// zero gap would weld "0%" to "left" with no pixel between them.
		const valueGaps = await rows.locator(".qh-val").evaluateAll((values) =>
			values.map((value) => {
				const small = value.querySelector("small")!;
				const number = value.querySelector(":scope > span")!;
				return small.getBoundingClientRect().left - number.getBoundingClientRect().right;
			})
		);
		expect(valueGaps).toHaveLength(2);
		for (const gap of valueGaps) expect(gap).toBeGreaterThan(0);
		await expect(rows.locator(".qh-reset-chip > span:first-child")).toHaveText(["2h 9m", "5d 13h"]);
		await expect(card.locator(".qh-reset-chip svg")).toHaveCount(0);
		// The row label keeps the exact reading; the visible lane stays rounded.
		await expect(rows.nth(0)).toHaveAttribute("aria-label", "5-hour: 0% left, 100% used");
		await expect(rows.nth(1)).toHaveAttribute("aria-label", "Weekly: 78% left, 22% used");
		await card.screenshot({ path: testInfo.outputPath("reference-light-hover.png") });
	});

	test("keeps one light surface while the badge cycles agents", async ({ page }, testInfo) => {
		await emitReadings(page, [
			{ id: "codex", state: "ok", used: 100, details: [{ label: "5h", value: "0% used", resetAt: later(HOUR) }] },
			{ id: "claude", state: "ok", used: 62, details: [{ label: "5h", value: "62% used", resetAt: later(HOUR) }] }
		]);
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toHaveAttribute("aria-label", "Codex. Show next agent");
		await badge.hover();
		const card = page.getByTestId("quota-hover-card");
		await expect(card).toHaveAttribute("aria-label", "Codex usage limits");
		await expect(card.locator(".qh-layout")).toHaveCount(1);
		await expect(card.locator(".qh-title")).toHaveText("Usage");
		await expect(card.locator(".qh-provider")).toHaveText("Codex");
		await expectLightSurface(card);
		await card.screenshot({ path: testInfo.outputPath("codex-light.png") });

		await badge.click();
		await expect(card).toHaveAttribute("aria-label", "Claude usage limits");
		await expect(card.locator(".qh-layout")).toHaveCount(1);
		await expect(card.locator(".qh-title")).toHaveText("Usage");
		await expect(card.locator(".qh-provider")).toHaveText("Claude");
		await expectLightSurface(card);
		await card.screenshot({ path: testInfo.outputPath("claude-light.png") });
	});

	test("does not reveal the selected agent in privacy mode", async ({ page }) => {
		await page.evaluate(() => (window as any).__emit("settings-changed", {
			key: "bloom-presentation-enabled", value: true
		}));
		const privacy = page.getByTestId("quota-privacy-toggle");
		await expect(privacy).toBeVisible();
		await privacy.click();
		await expect(privacy).toHaveAttribute("aria-pressed", "true");
		await emitReadings(page, [
			{ id: "codex", state: "ok", used: 100, details: [{ label: "5h", value: "0% used", resetAt: later(HOUR) }] },
			{ id: "claude", state: "ok", used: 62, details: [{ label: "5h", value: "62% used", resetAt: later(HOUR) }] }
		]);
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await badge.hover();
		const card = page.getByTestId("quota-hover-card");
		await expect(card).toHaveAttribute("aria-label", "Protected agent");
		await expect(card.locator(".qh-provider").first()).toHaveText("Protected agent");
		// Neither the mark nor the heading names the hidden agent.
		await expect(card.locator(".qh-mark[data-agent]")).toHaveCount(0);
		await expect(card).not.toContainText("Codex");
		await expect(card).not.toContainText("Claude");
		const firstId = await card.getAttribute("id");
		await badge.click();
		await expect(card).not.toHaveAttribute("id", firstId!);
		await expect(card).toHaveAttribute("aria-label", "Protected agent");
		await expect(card.locator(".qh-provider").first()).toHaveText("Protected agent");
	});

	test("plays no perpetual decoration on hover or keyboard focus", async ({ page }) => {
		await emitReadings(page, [
			{ id: "codex", state: "ok", used: 30, details: [{ label: "5h", value: "30% used", resetAt: later(HOUR) }] }
		]);
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await badge.hover();
		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		// Settle the one-shot entrance before counting loops.
		await page.waitForTimeout(800);
		expect(await infiniteAnimations(card)).toBe(0);
		await page.mouse.move(0, 500);
		await expect(card).toHaveCount(0, { timeout: 4000 });
		await page.keyboard.press("Tab");
		await badge.focus();
		await expect(card).toBeVisible();
		expect(await infiniteAnimations(card)).toBe(0);
	});

	test("keeps quota updates continuous and synchronizes text, fill, and pace", async ({ page }) => {
		const resetAt = later(2.5 * HOUR);
		const reading = (used: number, reset = resetAt): QuotaAgent => ({
			id: "codex", state: "ok", used,
			details: [
				{ label: "5h", value: `${used}% used`, resetAt: reset },
				{ label: "Week", value: "20% used", resetAt: later(3 * 24 * HOUR) },
				{ label: "Credits", value: "1862.7" }
			]
		});
		await emitReadings(page, [reading(30)]);
		await hoverCollapsed(page);
		await page.getByTestId("notch-hover-quota").hover();
		const card = page.getByTestId("quota-hover-card");
		const row = card.locator(".qh-row").first();
		await expect(row.locator(".qh-val")).toHaveText("70% left");
		const marker = row.locator(".qh-pace-marker");
		const markerBefore = (await marker.boundingBox())!;
		const timerBefore = (await row.locator(".qh-reset-chip").boundingBox())!;
		const samples = await card.evaluate((element, readings) => {
			const { promise, resolve } = Promise.withResolvers<{ time: number; fill: number; text: number }[]>();
			const row = element.querySelector(".qh-row")!;
			const fill = row.querySelector(".qh-meter-fill")!;
			const meter = row.querySelector(".qh-meter")!;
			const text = row.querySelector(".qh-val > span")!;
			const frames: { time: number; fill: number; text: number }[] = [];
			const start = performance.now();
			let changed = false;
			(window as any).__emit("quota-snapshot", [readings[0]]);
			const frame = (time: number) => {
				const elapsed = time - start;
				frames.push({
					time: elapsed,
					fill: 100 * fill.getBoundingClientRect().width / meter.getBoundingClientRect().width,
					text: Number.parseFloat(text.textContent ?? "")
				});
				if (!changed && elapsed >= 100) {
					changed = true;
					(window as any).__emit("quota-snapshot", [readings[1]]);
				}
				if (elapsed >= 750) resolve(frames);
				else requestAnimationFrame(frame);
			};
			requestAnimationFrame(frame);
			return promise;
		}, [reading(70), reading(50)]);
		const beforeInterrupt = samples.filter((sample) => sample.time < 100).at(-1)!;
		const afterInterrupt = samples.find((sample) => sample.time >= 100)!;
		expect(beforeInterrupt.fill).toBeGreaterThan(30);
		expect(beforeInterrupt.fill).toBeLessThan(70);
		expect(Math.abs(afterInterrupt.fill - beforeInterrupt.fill)).toBeLessThan(12);
		expect(samples.every((sample) => Math.abs(sample.fill - sample.text) < 2)).toBe(true);
		expect(samples.at(-1)!.fill).toBeCloseTo(50, 0);
		await expect(row.locator(".qh-val")).toHaveText("50% left");
		expect(Math.abs((await marker.boundingBox())!.x - markerBefore.x)).toBeLessThan(1);
		const timerAfter = (await row.locator(".qh-reset-chip").boundingBox())!;
		expect(timerAfter.x + timerAfter.width).toBeCloseTo(timerBefore.x + timerBefore.width, 0);
		expect(timerAfter.width).toBeCloseTo(timerBefore.width, 0);
		expect(await row.locator(".qh-reset-chip").evaluate((el) => el.getAnimations().length)).toBe(0);

		await emitReadings(page, [reading(50, later(3.5 * HOUR))]);
		await page.waitForTimeout(80);
		const markerDuring = (await marker.boundingBox())!;
		await page.waitForTimeout(500);
		const markerAfter = (await marker.boundingBox())!;
		expect(markerDuring.x).toBeGreaterThan(markerBefore.x);
		expect(markerDuring.x).toBeLessThan(markerAfter.x);

		const meterBefore = (await row.locator(".qh-meter").boundingBox())!;
		const rowBefore = (await row.boundingBox())!;
		const timer = row.locator(".qh-reset-chip");
		await emitReadings(page, [reading(50, later(2 * HOUR))]);
		await expect(timer).toContainText("2h");
		await emitReadings(page, [reading(50, later(2 * HOUR - 60_000))]);
		await expect(timer).toContainText("1h 59m");
		const meterAfter = (await row.locator(".qh-meter").boundingBox())!;
		const rowAfter = (await row.boundingBox())!;
		expect(meterAfter).toEqual(meterBefore);
		expect(rowAfter).toEqual(rowBefore);
		expect(await timer.evaluate((el) => el.getAnimations().length)).toBe(0);
	});

	test("shows separate reported plan and add-on balances", async ({ page }, testInfo) => {
		await emitReadings(page, [{
			id: "qoder", state: "ok", used: 72,
			details: [
				{ label: "Plan credits", value: "72% used · 215 / 300 credits" },
				{ label: "Add-on credits", value: "4% used · 12 / 300 credits" },
				{ label: "Plan credits remaining", value: "85" },
				{ label: "Add-on credits remaining", value: "288" }
			]
		}]);
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toHaveAttribute("aria-label", "Qoder. Show next agent");
		await badge.hover();
		const card = page.getByTestId("quota-hover-card");
		await expect(card).toContainText("Plan credits remaining: 85");
		await expect(card).toContainText("Add-on credits remaining: 288");
		await card.screenshot({ path: testInfo.outputPath("credit-balances.png") });
	});

	test("groups Antigravity windows under model families", async ({ page }) => {
		const agents = sevenFixture();
		agents[6] = {
			id: "antigravity",
			state: "ok",
			used: 100,
			groups: [
				{ name: "Gemini Models", windows: [{ label: "week", used: 46 }] },
				{ name: "Claude and GPT models", windows: [{ label: "week", used: 100 }] },
				{ name: "Gemini 4 Argon", windows: [{ label: "week", used: 29 }] }
			],
			details: [
				{ label: "Gemini Models / Week", value: "46% used", resetAt: later(5 * 24 * HOUR) },
				{ label: "Gemini Models / 5h", value: "0% used", resetAt: later(2.5 * HOUR) },
				{
					label: "Claude and GPT models / Week",
					value: "100% used",
					resetAt: later(2 * 24 * HOUR)
				},
				{ label: "Claude and GPT models / 5h", value: "0% used", resetAt: later(2.7 * HOUR) },
				{ label: "Gemini 4 Argon / Week", value: "29% used", resetAt: later(5.8 * 24 * HOUR) }
			]
		};
		await emitReadings(page, agents);
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toHaveAttribute("aria-label", "Antigravity. Show next agent");
		await badge.hover();

		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		await expect(card.locator(".qh-group")).toHaveCount(3);
		await expect(card.locator(".qh-group-name")).toHaveText([
			"Gemini Models",
			"Claude and GPT models",
			"Gemini 4 Argon"
		]);
		const groupBoxes = await card.locator(".qh-group").evaluateAll((groups) =>
			groups.map((group) => {
				const box = group.getBoundingClientRect();
				return { left: box.left, top: box.top, width: box.width };
			})
		);
		expect(groupBoxes[0].top).toBeCloseTo(groupBoxes[1].top, 0);
		expect(groupBoxes[0].left + groupBoxes[0].width).toBeLessThan(groupBoxes[1].left);
		await expect(card.locator(".qh-label")).toHaveText([
			"Weekly",
			"5-hour",
			"Weekly",
			"5-hour",
			"Weekly"
		]);
		await expect(card).not.toContainText("Gemini Models / Week");
	});

	test("shows every full model name in the hover card", async ({ page }) => {
		await emitReadings(page, hoverModelFixture());
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toHaveAttribute("aria-label", "Antigravity. Show next agent");
		await badge.hover();

		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		await expect(card).toHaveCSS("font-family", /Inter/);
		await expectLightSurface(card);

		// Every reader-supplied model name is rendered in full, not clipped
		// with an ellipsis in a narrow first grid track.
		const labels = card.locator(".qh-label");
		await expect(labels).toHaveText(HOVER_MODELS);
		for (const label of await labels.all()) {
			const metrics = await label.evaluate((el) => ({
				clientWidth: el.clientWidth,
				scrollWidth: el.scrollWidth,
				whiteSpace: getComputedStyle(el).whiteSpace,
				textOverflow: getComputedStyle(el).textOverflow
			}));
			expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.clientWidth + 1);
			expect(metrics.whiteSpace).not.toBe("nowrap");
			expect(metrics.textOverflow).not.toBe("ellipsis");
		}

		// Each row reads label, then meter, then value, then the reset column,
		// left to right with no overlap.
		const rows = card.locator(".qh-row");
		await expect(rows).toHaveCount(HOVER_MODELS.length);
		for (let i = 0; i < HOVER_MODELS.length; i++) {
			const row = rows.nth(i);
			const label = (await row.locator(".qh-label").boundingBox())!;
			const meter = (await row.locator(".qh-meter-wrap").boundingBox())!;
			const value = (await row.locator(".qh-val").boundingBox())!;
			const chips = (await row.locator(".qh-meter-chips").boundingBox())!;
			expect(label.x + label.width).toBeLessThanOrEqual(meter.x + 0.5);
			expect(meter.x + meter.width).toBeLessThanOrEqual(value.x + 0.5);
			expect(value.x + value.width).toBeLessThanOrEqual(chips.x + 2);
		}

		// The wider content grows downward, never sideways out of the display.
		const innerWidth = await page.evaluate(() => window.innerWidth);
		const box = (await card.boundingBox())!;
		expect(box.x).toBeGreaterThanOrEqual(0);
		expect(box.x + box.width).toBeLessThanOrEqual(innerWidth + 0.5);
	});

	test("keeps full model names readable on a narrow display and larger scale", async ({ page }) => {
		await page.setViewportSize({ width: 560, height: 720 });
		await page.evaluate(() => localStorage.setItem("bloom-scale", "1.25"));
		await page.reload();
		await page.waitForTimeout(900);

		// A longer future name must wrap inside the label line, not ellipsize.
		const longLabel = "Claude Sonnet 4.5 (Thinking) with Extended Context / 5h";
		const agents = hoverModelFixture();
		agents[6] = {
			...agents[6],
			details: [longLabel, ...HOVER_MODELS.slice(1)].map((label, i) => ({
				label,
				value: `${[94, 1, 1, 100, 1][i]}% used`,
				resetAt: later((i + 1) * 6 * HOUR)
			}))
		};
		await emitReadings(page, agents);
		await openQuotaSpace(page);
		await hoverCollapsed(page);

		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toHaveAttribute("aria-label", "Antigravity. Show next agent");
		await badge.hover();
		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		await expect(card.locator(".qh-label").first()).toHaveText(longLabel);

		for (const label of await card.locator(".qh-label").all()) {
			const metrics = await label.evaluate((el) => ({
				clientWidth: el.clientWidth,
				scrollWidth: el.scrollWidth
			}));
			expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.clientWidth + 1);
		}

		const viewport = await page.evaluate(() => ({
			width: window.innerWidth,
			height: window.innerHeight
		}));
		const box = (await card.boundingBox())!;
		expect(box.x).toBeGreaterThanOrEqual(0);
		expect(box.y).toBeGreaterThanOrEqual(0);
		expect(box.x + box.width).toBeLessThanOrEqual(viewport.width + 0.5);
		expect(box.y + box.height).toBeLessThanOrEqual(viewport.height + 0.5);
	});

	test("follows the agent selected in the quota space", async ({ page }) => {
		await page.getByTestId("quota-cell-devin").click();
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toBeVisible();
		await expect(badge).toHaveAttribute("aria-label", "Devin. Show next agent");
		await expect(badge.locator("svg[aria-label='Devin']")).toHaveCount(1);
	});

	test("cycles to the next agent without opening or taking focus", async ({ page }) => {
		await hoverCollapsed(page);
		const badge = page.getByTestId("notch-hover-quota");
		await expect(badge).toBeVisible();
		const active = () =>
			page.evaluate(
				() => `${document.activeElement?.tagName}.${document.activeElement?.className}`
			);
		const before = await active();
		await badge.click();
		await expect(quotaSpace(page)).toHaveCount(0);
		await expect(badge.locator("svg[aria-label='Devin']")).toHaveCount(1);
		expect(await active()).toBe(before);
	});

	// Resting cluster order: waveform, quota, then album art (no clock).
	test("shows waveform, quota and album art in resting order without overlap", async ({
		page
	}) => {
		await page.evaluate(() =>
			(window as any).__emit("media-update", {
				title: "Starlight",
				artist: "Muse",
				is_playing: true,
				has_media: true,
				artwork: [],
				position_ms: 1000,
				duration_ms: 180000
			})
		);
		await emitReadings(page, fixture());
		await hoverCollapsed(page);
		await settlePill(page);

		const visualizer = page.locator(".visualizer-horizontal");
		const badge = page.getByTestId("notch-hover-quota");
		const art = page.locator(".album-art-activity");
		await expect(visualizer).toBeVisible();
		await expect(badge).toBeVisible();
		await expect(page.locator(".time-center")).toHaveText("");
		await expect(art).toBeVisible();
		await expect(page.locator(".passive-feature")).toHaveCount(0);

		const pillBox = await box(page, "div.bloom");
		const visualizerBox = (await visualizer.boundingBox())!;
		const badgeBox = (await badge.boundingBox())!;
		const artBox = (await art.boundingBox())!;

		expect(visualizerBox.x).toBeGreaterThanOrEqual(pillBox.x - 0.5);
		expect(visualizerBox.x + visualizerBox.width).toBeLessThanOrEqual(badgeBox.x + 0.5);
		expect(badgeBox.x + badgeBox.width).toBeLessThanOrEqual(artBox.x + 0.5);
		expect(artBox.x + artBox.width).toBeLessThanOrEqual(pillBox.x + pillBox.width + 0.5);
	});
});

test.describe("motion polish verification", () => {
	test("panel pad glides to newly selected cell without snapping and matches settled bounds", async ({
		page
	}) => {
		const pad = page.locator("[data-testid=quota-space] .qs-pad");
		const devin = page.getByTestId("quota-cell-devin");

		// Click a different agent cell
		await devin.click();

		// ~60ms after the click, glide is active: data-instant must NOT be "true"
		await page.waitForTimeout(60);
		const instantAttr = await pad.getAttribute("data-instant");
		expect(instantAttr).not.toBe("true");

		// Once settled, pad bounding box matches the selected cell within 1px
		await expect.poll(async () => {
			const pb = await pad.boundingBox();
			const cb = await devin.boundingBox();
			if (!pb || !cb) return 999;
			return Math.max(
				Math.abs(pb.x - cb.x),
				Math.abs(pb.y - cb.y),
				Math.abs(pb.width - cb.width),
				Math.abs(pb.height - cb.height)
			);
		}, { timeout: 2000 }).toBeLessThanOrEqual(1);
	});

	test("detail card records slide direction next when index increases and prev when index decreases", async ({
		page
	}) => {
		// Start at first agent
		await page.getByTestId("quota-cell-claude").click();
		await page.waitForTimeout(300);

		// Record attribute changes / newly added detail elements
		await page.evaluate(() => {
			(window as any).__recordedDirections = [];
			const target = document.querySelector('[data-testid="quota-space"]') || document.body;
			const record = (el: Element | null) => {
				if (!el) return;
				const dir = el.getAttribute("data-direction");
				if (dir && dir !== "none") (window as any).__recordedDirections.push(dir);
			};
			const observer = new MutationObserver((mutations) => {
				for (const m of mutations) {
					if (m.type === "childList") {
						for (const node of m.addedNodes) {
							if (node instanceof HTMLElement) {
								if (node.matches('[data-testid="quota-detail"]')) {
									record(node);
								}
								const child = node.querySelector('[data-testid="quota-detail"]');
								if (child) record(child);
							}
						}
					} else if (m.type === "attributes" && m.attributeName === "data-direction") {
						record(m.target as HTMLElement);
					}
				}
			});
			observer.observe(target, {
				childList: true,
				subtree: true,
				attributes: true,
				attributeFilter: ["data-direction"]
			});
			(window as any).__dirObserver = observer;
		});

		// Higher index (devin)
		await page.getByTestId("quota-cell-devin").click();
		await expect.poll(async () => {
			return await page.evaluate(() => (window as any).__recordedDirections);
		}, { timeout: 1000 }).toContain("next");

		// Clear recorded directions
		await page.evaluate(() => {
			(window as any).__recordedDirections = [];
		});

		// Lower index (codex)
		await page.getByTestId("quota-cell-codex").click();
		await expect.poll(async () => {
			return await page.evaluate(() => (window as any).__recordedDirections);
		}, { timeout: 1000 }).toContain("prev");

		await page.evaluate(() => {
			if ((window as any).__dirObserver) {
				(window as any).__dirObserver.disconnect();
			}
		});
	});

	test("compact strip pad is visible on first open and moves to selected mark", async ({
		page
	}) => {
		// Open compact strip
		await page.getByTestId("quota-compact").click();
		const strip = page.getByTestId("notch-quota-strip");
		await expect(strip).toBeVisible();

		const stripPad = strip.locator(".qs-pad");
		await expect(stripPad).toBeVisible();

		// Opacity is 1 and non-zero size
		const opacity = await stripPad.evaluate((el) => getComputedStyle(el).opacity);
		expect(opacity).toBe("1");

		const padBox = (await stripPad.boundingBox())!;
		expect(padBox.width).toBeGreaterThan(0);
		expect(padBox.height).toBeGreaterThan(0);

		// Box matches the .selected mark within 1px
		const selectedMark = strip.locator(".notch-quota-mark.selected");
		await expect(selectedMark).toBeVisible();
		const markBox = (await selectedMark.boundingBox())!;
		expect(Math.abs(padBox.x - markBox.x)).toBeLessThanOrEqual(1);
		expect(Math.abs(padBox.y - markBox.y)).toBeLessThanOrEqual(1);
		expect(Math.abs(padBox.width - markBox.width)).toBeLessThanOrEqual(1);
		expect(Math.abs(padBox.height - markBox.height)).toBeLessThanOrEqual(1);

		// Click another mark and verify pad moves to that mark
		const nonSelected = strip.locator(".notch-quota-mark:not(.selected)").first();
		const targetTestId = (await nonSelected.getAttribute("data-testid"))!;
		const targetMark = page.getByTestId(targetTestId);
		await targetMark.click();

		await expect.poll(async () => {
			const pb = await stripPad.boundingBox();
			const mb = await targetMark.boundingBox();
			if (!pb || !mb) return 999;
			return Math.max(
				Math.abs(pb.x - mb.x),
				Math.abs(pb.y - mb.y),
				Math.abs(pb.width - mb.width),
				Math.abs(pb.height - mb.height)
			);
		}, { timeout: 2000 }).toBeLessThanOrEqual(1);
	});

	test("panel handoff wrapper computed filter is none after settling", async ({
		page
	}) => {
		// Quota space is open in beforeEach; check its wrapper filter
		const quotaWrapper = page.locator(".quota-viewport").locator("..");
		await expect.poll(async () => {
			return await quotaWrapper.evaluate((el) => getComputedStyle(el).filter);
		}, { timeout: 2000 }).toBe("none");

		// Cycle to Timer panel
		const row = page.locator(".pill-cluster > :last-child");
		// Quota space -> qp-body -> calendar-timer-content
		for (let i = 0; i < 4; i++) {
			await row.click();
			if ((await page.locator(".calendar-timer-content").count()) > 0) break;
			await page.waitForTimeout(200);
		}
		const timerPanel = page.locator(".calendar-timer-content");
		await expect(timerPanel).toBeVisible();
		await expect.poll(async () => {
			return await timerPanel.evaluate((el) => getComputedStyle(el).filter);
		}, { timeout: 2000 }).toBe("none");
	});

	test("compact quota strip keeps resting housing visuals and full panel keeps open rim", async ({
		page
	}) => {
		const bloom = page.locator("div.bloom");

		// Converse: with full quota panel open (not compact), div.bloom has class is-open
		// and its computed border-bottom-left-radius settles to 24px.
		await expect(bloom).toHaveClass(/is-open/);
		await expect.poll(async () => {
			const radius = await bloom.evaluate((el) => parseFloat(getComputedStyle(el).borderBottomLeftRadius));
			return radius;
		}, { timeout: 2000 }).toBeCloseTo(24, 0);

		// Enter compact strip
		await page.getByTestId("quota-compact").click();
		const strip = page.getByTestId("notch-quota-strip");
		await expect(strip).toBeVisible();

		// (a) div.bloom does not have class is-open
		await expect(bloom).not.toHaveClass(/is-open/);

		// (b) getComputedStyle(div.bloom).boxShadow is none
		await expect.poll(async () => {
			return await bloom.evaluate((el) => getComputedStyle(el).boxShadow);
		}, { timeout: 2000 }).toBe("none");

		// (c) getComputedStyle(document.querySelector('.edge-surface'), '::before').boxShadow contains no inset
		await expect.poll(async () => {
			return await page.evaluate(() => {
				const el = document.querySelector(".edge-surface");
				return el ? getComputedStyle(el, "::before").boxShadow : "";
			});
		}, { timeout: 2000 }).not.toContain("inset");

		// (d) computed border-bottom-left-radius of div.bloom is 18px (poll up to 2s, allow 17.5-18.5)
		await expect.poll(async () => {
			const radius = await bloom.evaluate((el) => parseFloat(getComputedStyle(el).borderBottomLeftRadius));
			return radius >= 17.5 && radius <= 18.5;
		}, { timeout: 2000 }).toBe(true);
	});
});

test.describe("compact pinned strip tools", () => {
	for (const integrated of [false, true]) {
	test(`pinned compact strip opens Camera (${integrated ? "MyFinder" : "standalone"})`, async ({
		page
	}) => {
		await page.evaluate(() => {
			localStorage.setItem("bloom-quota-pinned", "true");
			localStorage.setItem("bloom-quota-compact", "true");
		});
		await page.reload();
		await page.waitForTimeout(900);
		await page.evaluate(() => (window as any).__emit("settings-changed", {
			key: "bloom-camera-enabled", value: "true"
		}));
		await emitSnapshot(page);
		if (integrated) {
			await page.evaluate(() => (window as any).__emit("myfinder-changed", {
				revision: 1, available: true, hidden: false, height: 24,
				color: [22, 23, 25], menuRight: 100
			}));
		}

		const strip = page.getByTestId("notch-quota-strip");
		await expect(strip).toBeVisible();
		const toolsBtn = page.getByTestId("notch-quota-tools");
		await expect(toolsBtn).toBeVisible();
		if (integrated) {
			await expect(toolsBtn.locator("..")).toHaveCSS("max-width", "74px");
			await page.getByTestId("notch-quota-pin").click();
			await expect(page.getByTestId("notch-quota-pin")).toHaveAttribute("aria-pressed", "false");
			await page.getByTestId("notch-quota-pin").click();
		}

		// Agent marks still cycle selection without stealing focus.
		const active = () =>
			page.evaluate(() => `${document.activeElement?.tagName}.${document.activeElement?.className}`);
		const focusBefore = await active();
		await page.getByTestId("notch-quota-mark-codex").click();
		await expect(page.getByTestId("notch-quota-mark-codex")).toHaveClass(/selected/);
		expect(await active()).toBe(focusBefore);

		// Clicking Tools expands from compact strip into the actual FlatToolMenu and Camera panel.
		await toolsBtn.click();
		expect(await active()).toBe(focusBefore);
		await expect(quotaSpace(page)).toBeVisible();
		const menu = page.getByTestId("flat-tools-menu");
		await expect(menu).toBeVisible();
		await menu.getByRole("button", { name: /Camera Check/i }).click();
		await expect(page.getByTestId("feature-camera-check-C")).toBeVisible();
	});
	}

	test("pinned compact strip hides Tools when all features are off", async ({ page }) => {
		await page.evaluate(() => {
			localStorage.setItem("bloom-quota-pinned", "true");
			localStorage.setItem("bloom-quota-compact", "true");
			localStorage.setItem("bloom-camera-enabled", "false");
		});
		await page.reload();
		await page.waitForTimeout(900);
		await emitSnapshot(page);

		await expect(page.getByTestId("notch-quota-strip")).toBeVisible();
		await expect(page.getByTestId("notch-quota-tools")).toHaveCount(0);
		await expect(page.getByTestId("notch-quota-expand")).toBeVisible();
	});
});

test.describe("MyFinder quota hover card", () => {
	test("pinned compact MyFinder hover card at 1.25x scale sends integer window regions covering full card", async ({
		browser
	}, testInfo) => {
		const context = await browser.newContext({
			viewport: { width: 1280, height: 800 },
			deviceScaleFactor: 1.25
		});
		const page = await context.newPage();
		await page.addInitScript({ path: MOCK });
		await page.goto("/");
		await expect(page.locator("div.bloom")).toBeVisible();
		await page.waitForTimeout(900);

		await page.evaluate(() => {
			localStorage.setItem("bloom-quota-pinned", "true");
			localStorage.setItem("bloom-quota-compact", "true");
			localStorage.setItem("bloom-scale", "1.25");
		});
		await page.reload();
		await page.waitForTimeout(900);

		await emitReadings(page, [
			{
				id: "codex",
				state: "ok",
				used: 0,
				windows: [
					{ label: "5h", used: 0 },
					{ label: "week", used: 100 }
				],
				reset5h: later(2 * 60_000),
				details: [
					{ label: "5h", value: "0% used", resetAt: later(2 * 60_000) },
					{ label: "Week", value: "100% used", resetAt: later(1.7 * 24 * HOUR) },
					{ label: "Credits", value: "2927" },
					{ label: "Banked resets", value: "3 available" }
				],
				resetCredits: { status: "available", grants: [{ kind: "unknown", count: 3 }] }
			},
			{ id: "claude", state: "ok", used: 81, reset5h: later(8 * HOUR) },
			{ id: "opendesign", state: "ok", used: 0 }
		]);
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

		const codexMark = page.getByTestId("notch-quota-mark-codex");
		await expect(codexMark).toBeVisible();
		await codexMark.hover();

		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible({ timeout: 2000 });
		// Wait beyond the previous mode's 700ms hold timer to catch stale overwrites.
		await page.waitForTimeout(1000);

		await expect(card).toHaveAttribute("aria-label", "Codex usage limits");
		await expect(card.locator(".qh-title")).toHaveText("Usage");
		await expect(card.locator(".qh-label").nth(0)).toHaveText("5-hour");
		await expect(card.locator(".qh-val").nth(0)).toHaveText("100% left");
		await expect(card.locator(".qh-label").nth(1)).toHaveText("Weekly");
		await expect(card.locator(".qh-val").nth(1)).toHaveText("0% left");
		await expect(card.getByRole("button", { name: /banked reset 3/i })).toBeVisible();
		await expect(card.locator(".qh-reset-chip")).toHaveCount(2);
		const markBox = (await card.locator(".qh-mark").boundingBox())!;
		const row = card.locator(".qh-row").first();
		const labelBox = (await row.locator(".qh-label").boundingBox())!;
		const meterBox = (await row.locator(".qh-meter-wrap").boundingBox())!;
		const chipsBox = (await row.locator(".qh-meter-chips").boundingBox())!;
		const resetBox = (await row.locator(".qh-reset-chip").boundingBox())!;
		const valueBox = (await row.locator(".qh-val").boundingBox())!;
		expect(markBox.width).toBeGreaterThanOrEqual(18);
		// Left to right: label, meter, value, then the reset column.
		expect(labelBox.x + labelBox.width).toBeLessThanOrEqual(meterBox.x + 0.5);
		expect(meterBox.x + meterBox.width).toBeLessThanOrEqual(valueBox.x + 0.5);
		expect(valueBox.x + valueBox.width).toBeLessThanOrEqual(chipsBox.x + 2);
		expect(resetBox.x).toBeGreaterThanOrEqual(chipsBox.x - 0.5);
		const secondMeter = (await card.locator(".qh-row").nth(1).locator(".qh-meter-wrap").boundingBox())!;
		expect(Math.abs(meterBox.x - secondMeter.x)).toBeLessThan(1);
		const firstPace = row.locator(".qh-pace-marker");
		await firstPace.hover();
		const paceTooltip = firstPace.locator(".qh-pace-tooltip");
		await expect(paceTooltip).toBeVisible();
		expect(await tooltipIsClipped(paceTooltip)).toBe(false);
		await expect(card).toContainText("Credits remaining");
		await expect(card).toContainText("2927");
		const geometry = await row.evaluate((element) => {
			const meter = getComputedStyle(element.querySelector(".qh-meter")!);
			const label = getComputedStyle(element.querySelector(".qh-label")!);
			const reset = getComputedStyle(element.querySelector(".qh-reset-chip")!);
			return {
				meterHeight: parseFloat(meter.height),
				meterRadius: parseFloat(meter.borderTopLeftRadius),
				labelSize: parseFloat(label.fontSize),
				resetSize: parseFloat(reset.fontSize)
			};
		});
		// A hairline track with a pill end, and a quiet reset lane under the label.
		expect(geometry.meterHeight).toBeLessThanOrEqual(6);
		expect(geometry.meterRadius).toBeGreaterThanOrEqual(geometry.meterHeight / 2);
		expect(geometry.resetSize).toBeLessThanOrEqual(geometry.labelSize);
		await expectLightSurface(card);
		// A flat paper fill, not the old dark gradient shell.
		await expect(card).toHaveCSS("background-image", "none");

		const qhBox = (await card.boundingBox())!;
		const lastRegion = (await invokes(page))
			.filter((i) => i.cmd === "set_window_region")
			.at(-1)?.args?.rects as { x: number; y: number; width: number; height: number }[];
		const tipBox = (await paceTooltip.boundingBox())!;
		expect(lastRegion.some((r) =>
			r.x <= tipBox.x && r.y <= tipBox.y &&
			r.x + r.width >= tipBox.x + tipBox.width &&
			r.y + r.height >= tipBox.y + tipBox.height
		), JSON.stringify({ tipBox, lastRegion })).toBe(true);
		expect(lastRegion.length).toBeGreaterThan(0);
		for (const r of lastRegion) {
			expect(Number.isInteger(r.x)).toBe(true);
			expect(Number.isInteger(r.y)).toBe(true);
			expect(Number.isInteger(r.width)).toBe(true);
			expect(Number.isInteger(r.height)).toBe(true);
		}
		expect(
			lastRegion.some(
				(r) =>
					r.x <= qhBox.x &&
					r.x + r.width >= qhBox.x + qhBox.width &&
					r.y <= qhBox.y + 8 &&
					r.y + r.height >= qhBox.y + qhBox.height
			)
		).toBe(true);
		// MyFinder constrains the native window above the hanging card. The
		// card's own subtle border must remain in the region, not just its body.
		for (const point of [
			{ x: qhBox.x + 20, y: qhBox.y - 3 },
			{ x: qhBox.x + qhBox.width - 20, y: qhBox.y - 3 },
			{ x: qhBox.x - 3, y: qhBox.y + qhBox.height / 2 },
			{ x: qhBox.x + qhBox.width + 3, y: qhBox.y + qhBox.height / 2 },
			{ x: qhBox.x + qhBox.width / 2, y: qhBox.y + qhBox.height + 3 }
		]) {
			expect(lastRegion.some((r) =>
				r.x <= point.x && r.y <= point.y &&
				r.x + r.width >= point.x && r.y + r.height >= point.y
			), JSON.stringify({ point, qhBox, lastRegion })).toBe(true);
		}
		expect(qhBox.height).toBeLessThanOrEqual(210);
		await card.screenshot({ path: testInfo.outputPath("codex-hover.png") });
		await emitReadings(page, [{
			id: "codex",
			state: "ok",
			used: 0,
			details: [{ label: "Banked resets", value: "0 available" }],
			resetCredits: { status: "available", grants: [] }
		}]);
		await expect(card.getByRole("button", { name: /banked reset/i })).toHaveCount(0);
		await emitReadings(page, [{
			id: "codex",
			state: "stale",
			used: 0,
			err: "Offline",
			details: [{ label: "Banked resets", value: "0 available" }]
		}]);
		await expect(codexMark).toHaveAttribute("data-state", "stale");
		await page.mouse.move(0, 500);
		await codexMark.hover();
		await expect(card).toContainText("Offline");
		await expect(card.getByRole("button", { name: /banked reset/i })).toHaveCount(0);
		await emitReadings(page, [{ id: "codex", state: "failed", err: "Offline" }]);
		await expect(codexMark).toHaveAttribute("data-state", "failed");
		await page.mouse.move(0, 500);
		await codexMark.hover();
		await expect(card).toContainText("Offline");
		await emitReadings(page, [{ id: "codex", state: "waiting" }]);
		await expect(codexMark).toHaveAttribute("data-state", "waiting");
		await page.mouse.move(0, 500);
		await codexMark.hover();
		await expect(card).toContainText("Checking");

		await context.close();
	});

	test("shows reported Fable and opens reset details without redeeming", async ({ browser }, testInfo) => {
		const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
		const page = await context.newPage();
		await page.addInitScript({ path: MOCK });
		await page.goto("/");
		await page.evaluate(() => {
			localStorage.setItem("bloom-quota-pinned", "true");
			localStorage.setItem("bloom-quota-compact", "true");
		});
		await page.reload();
		await expect(page.locator("div.bloom")).toBeVisible();
		await page.waitForTimeout(900);
		await emitReadings(page, [{
			id: "claude",
			state: "ok",
			used: 43,
			details: [
				{ label: "5h", value: "0% used", resetAt: later(4.9 * HOUR) },
				{ label: "Week", value: "43% used", resetAt: later(3 * 24 * HOUR) },
				{ label: "Weekly · Fable", value: "42% used", resetAt: later(3 * 24 * HOUR) }
			],
			resetCredits: {
				status: "available",
				grants: [
					{ kind: "weekly", count: 1, expiresAt: later(30 * 24 * HOUR) },
					{ kind: "fable", count: 1, expiresAt: later(120 * 24 * HOUR) },
					{ kind: "full", count: 1, expiresAt: later(30 * 24 * HOUR) }
				]
			}
		}]);
		await page.evaluate(() =>
			(window as any).__emit("myfinder-changed", {
				revision: 1, available: true, hidden: false, height: 24,
				color: [22, 23, 25], menuRight: 100
			})
		);
		await page.getByTestId("notch-quota-mark-claude").hover();
		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		await expect(card.getByText(/weekly.*fable/i)).toBeVisible();
		const fableReset = card.getByRole("button", { name: /fable reset 1/i });
		await expect(fableReset).toBeVisible();
		await fableReset.hover();
		const fableTooltip = fableReset.getByRole("tooltip");
		await expect(fableTooltip).toContainText(/expires/i);
		expect(await tooltipIsClipped(fableTooltip)).toBe(false);
		expect((await fableTooltip.boundingBox())!.y + (await fableTooltip.boundingBox())!.height)
			.toBeLessThanOrEqual((await card.boundingBox())!.y + (await card.boundingBox())!.height);
		const fullReset = card.getByRole("button", { name: /full reset 1/i });
		await expect(card.locator(".qh-grants").getByRole("button", { name: /full reset 1/i })).toBeVisible();
		await fullReset.hover();
		await expect(fullReset.getByRole("tooltip")).toContainText(/expires/i);
		const cardBox = (await card.boundingBox())!;
		const firstRowBox = (await card.locator(".qh-row").first().boundingBox())!;
		expect(firstRowBox.x - cardBox.x).toBeLessThanOrEqual(16);
		expect(firstRowBox.width).toBeGreaterThan(cardBox.width - 40);
		const sessionPace = card.getByRole("button", { name: /pace/i }).first();
		await sessionPace.hover();
		const sessionTooltip = sessionPace.locator(".qh-pace-tooltip");
		await expect(sessionTooltip).toBeVisible();
		expect(await tooltipIsClipped(sessionTooltip)).toBe(false);
		const sessionTipBox = (await sessionTooltip.boundingBox())!;
		const tooltipRegion = (await invokes(page))
			.filter((i) => i.cmd === "set_window_region")
			.at(-1)?.args?.rects as { x: number; y: number; width: number; height: number }[];
		expect(tooltipRegion.some((r) =>
			r.x <= sessionTipBox.x && r.y <= sessionTipBox.y &&
			r.x + r.width >= sessionTipBox.x + sessionTipBox.width &&
			r.y + r.height >= sessionTipBox.y + sessionTipBox.height
		)).toBe(true);
		const pace = card.getByRole("button", { name: /pace/i }).nth(1);
		await pace.hover();
		await expect(pace.getByRole("tooltip")).toContainText(/even pace/i);
		await expect(pace.getByRole("tooltip")).toContainText(/actual/i);
		await expect(card.locator(".qh-row").nth(1).locator(".qh-val")).toHaveText("57% left");
		await expect(card.locator(".qh-row").nth(1).locator(".qh-val > span")).toHaveText("57%");
		await expect(card.locator(".qh-row").nth(2).locator(".qh-val")).toHaveText("58% left");
		await page.screenshot({ path: testInfo.outputPath("reference-pace.png"), clip: (await card.boundingBox())! });
		const chip = card.getByRole("button", { name: /weekly reset/i });
		await chip.hover();
		await expect(chip.getByRole("tooltip")).toContainText(/expires/i);
		await page.screenshot({ path: testInfo.outputPath("fable-hover.png"), clip: (await card.boundingBox())! });
		await chip.click();
		await expect(chip).toHaveAttribute("aria-expanded", "true");
		await expect(card.locator(".qh-grant-detail:visible")).toContainText(/expires/i);
		await page.keyboard.press("Escape");
		await expect(chip).toHaveAttribute("aria-expanded", "false");
		const weekly = card.locator(".qh-row").nth(1);
		await expect(weekly.locator(".qh-val")).toHaveText("57% left");
		const before = await card.boundingBox();
		await weekly.evaluate((node) => {
			const changes: number[] = [];
			(window as any).__weeklyChanges = changes;
			new MutationObserver(() => {
				const value = node.querySelector(".qh-val")?.textContent;
				if (value) changes.push(Number.parseInt(value, 10));
			}).observe(node, { subtree: true, childList: true, characterData: true });
		});
		await emitReadings(page, [{
			id: "claude", state: "ok", used: 60,
			details: [
				{ label: "5h", value: "20% used", resetAt: later(2 * HOUR) },
				{ label: "Week", value: "60% used", resetAt: later(3 * 24 * HOUR) },
				{ label: "Weekly · Fable", value: "42% used", resetAt: later(3 * 24 * HOUR) }
			],
			resetCredits: { status: "available", grants: [{ kind: "weekly", count: 1, expiresAt: later(30 * 24 * HOUR) }] }
		}]);
		await expect(weekly.locator(".qh-val")).toHaveText("40% left");
		const changes = await page.evaluate(() => (window as any).__weeklyChanges as number[]);
		expect(changes.length).toBeGreaterThan(0);
		expect(changes.every((value) => value >= 40 && value <= 57)).toBe(true);
		const after = await card.boundingBox();
		expect(after?.height).toBe(before?.height);
		expect((await invokes(page)).some((call) => /redeem|consume.*reset/i.test(call.cmd))).toBe(false);
		await emitReadings(page, [{
			id: "claude",
			state: "ok",
			used: 43,
			details: [
				{ label: "5h", value: "20% used", resetAt: later(2 * HOUR) },
				{ label: "Week", value: "43% used", resetAt: later(3 * 24 * HOUR) }
			],
			resetCredits: { status: "unavailable", reason: "Claude Code’s sign-in has expired — run claude to renew it." }
		}]);
		await page.mouse.move(0, 500);
		await page.getByTestId("notch-quota-mark-claude").hover();
		await expect(card).toBeVisible();
		await expect(card.getByText(/fable/i)).toHaveCount(0);
		await expect(card.getByRole("button", { name: /weekly reset|fable reset|banked reset/i })).toHaveCount(0);
		await expect(card).toContainText("Banked resets unavailable");
		await expect(card).toContainText("sign-in has expired");
		await page.screenshot({ path: testInfo.outputPath("unavailable-reset.png"), clip: (await card.boundingBox())! });
		const lastVerified = new Date(Date.now() - HOUR).toISOString();
		await emitReadings(page, [{
			id: "claude",
			state: "ok",
			used: 43,
			observedAt: lastVerified,
			details: [
				{ label: "5h", value: "20% used", resetAt: later(2 * HOUR) },
				{ label: "Week", value: "43% used", resetAt: later(3 * 24 * HOUR) }
			],
			resetCredits: {
				status: "stale",
				observedAt: lastVerified,
				reason: "Claude Code’s sign-in has expired — run claude to renew it.",
				grants: [{ kind: "weekly", count: 1, expiresAt: later(30 * 24 * HOUR) }]
			}
		}]);
		await expect(card.locator(".qh-grants").getByRole("button", { name: /weekly reset 1, last verified/i })).toBeVisible();
		await expect(card).toContainText(/last verified.*current availability unknown/i);
		await expect(card).toContainText(/usage and resets last verified/i);
		await expect(card).toContainText(/sign-in has expired/i);
		await page.screenshot({ path: testInfo.outputPath("historical-reset.png"), clip: (await card.boundingBox())! });
		await page.getByTestId("notch-quota-mark-claude").focus();
		await page.keyboard.press("Escape");
		await expect(card).toBeHidden();
		await context.close();
	});

	test("shows final quota immediately with reduced motion", async ({ browser }) => {
		const context = await browser.newContext({
			viewport: { width: 1280, height: 800 },
			reducedMotion: "reduce"
		});
		const page = await context.newPage();
		await page.addInitScript({ path: MOCK });
		await page.goto("/");
		await page.evaluate(() => {
			localStorage.setItem("bloom-quota-pinned", "true");
			localStorage.setItem("bloom-quota-compact", "true");
		});
		await page.reload();
		await page.waitForTimeout(900);
		await emitReadings(page, [{
			id: "claude", state: "ok", used: 20,
			details: [{ label: "5h", value: "20% used", resetAt: later(2 * HOUR) }]
		}]);
		await page.evaluate(() => (window as any).__emit("myfinder-changed", {
			revision: 1, available: true, hidden: false, height: 24,
			color: [22, 23, 25], menuRight: 100
		}));
		await page.getByTestId("notch-quota-mark-claude").hover();
		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible();
		await expect(card.locator(".qh-val").first()).toHaveText("80% left");
		await emitReadings(page, [{
			id: "claude", state: "ok", used: 60,
			details: [{ label: "5h", value: "60% used", resetAt: later(2 * HOUR) }]
		}]);
		await expect(card.locator(".qh-val").first()).toHaveText("40% left");
		const fill = await card.locator(".qh-meter-fill").first().evaluate((el) =>
			100 * el.getBoundingClientRect().width / el.parentElement!.getBoundingClientRect().width
		);
		expect(fill).toBeCloseTo(40, 0);
		const animations = await card.evaluate((el) =>
			el.getAnimations({ subtree: true }).filter((animation) => animation.playState === "running").length
		);
		expect(animations).toBe(0);
		expect(await infiniteAnimations(card)).toBe(0);
		await context.close();
	});

	test("clamps quota hover card inside narrow edge display viewport", async ({ browser }, testInfo) => {
		const context = await browser.newContext({
			viewport: { width: 320, height: 600 },
			deviceScaleFactor: 1
		});
		const page = await context.newPage();
		await page.addInitScript({ path: MOCK });
		await page.goto("/");
		await expect(page.locator("div.bloom")).toBeVisible();
		await page.waitForTimeout(900);

		await page.evaluate(() => {
			localStorage.setItem("bloom-quota-pinned", "true");
			localStorage.setItem("bloom-quota-compact", "true");
		});
		await page.reload();
		await page.waitForTimeout(900);

		await emitReadings(page, [
			{
				id: "claude",
				state: "ok",
				used: 0,
				plan: "Pro",
				reset5h: later(1.5 * HOUR),
				details: [
					{ label: "Session (5h)", value: "0% used", resetAt: later(1.5 * HOUR) },
					{ label: "Banked resets", value: "1 available" }
				],
				resetCredits: { status: "available", grants: [{ kind: "unknown", count: 1 }] }
			},
			{ id: "codex", state: "ok", used: 81, reset5h: later(8 * HOUR) },
			{ id: "opendesign", state: "ok", used: 0 }
		]);
		await page.evaluate(() =>
			(window as any).__emit("myfinder-changed", {
				revision: 1,
				available: true,
				hidden: false,
				height: 24,
				color: [22, 23, 25],
				menuRight: 10
			})
		);

		const claudeMark = page.getByTestId("notch-quota-mark-claude");
		await expect(claudeMark).toBeVisible();
		await claudeMark.hover();

		const card = page.getByTestId("quota-hover-card");
		await expect(card).toBeVisible({ timeout: 2000 });
		await expect(card).not.toContainText("Pro");
		await expect(card.locator(".qh-val").first()).toHaveText("100% left");
		await expect(card.getByRole("button", { name: /banked reset 1/i })).toBeVisible();
		await expect(card.locator(".qh-reset-chip").first()).toBeVisible();
		await page.waitForTimeout(300);

		const qhBox = (await card.boundingBox())!;
		expect(qhBox.x).toBeGreaterThanOrEqual(0);
		expect(qhBox.x + qhBox.width).toBeLessThanOrEqual(320);
		const clipped = await card.locator(".qh-label, .qh-val, .qh-reset-chip").evaluateAll((nodes) =>
			nodes.some((node) => node.scrollWidth > node.clientWidth + 1)
		);
		expect(clipped).toBe(false);
		const marker = card.getByRole("button", { name: /pace/i });
		await marker.hover();
		const tooltip = marker.locator(".qh-pace-tooltip");
		await expect(tooltip).toBeVisible();
		expect(await tooltipIsClipped(tooltip)).toBe(false);
		const tip = (await tooltip.boundingBox())!;
		const regions = (await invokes(page))
			.filter((i) => i.cmd === "set_window_region")
			.at(-1)?.args?.rects as { x: number; y: number; width: number; height: number }[];
		expect(regions.some((r) =>
			r.x <= tip.x && r.y <= tip.y &&
			r.x + r.width >= tip.x + tip.width && r.y + r.height >= tip.y + tip.height
		)).toBe(true);
		await card.screenshot({ path: testInfo.outputPath("narrow-hover.png") });

		await emitReadings(page, [{
			id: "qoder", state: "ok", used: 72,
			details: [
				{ label: "Plan credits", value: "72% used · 215 / 300 credits" },
				{ label: "Add-on credits", value: "4% used · 12 / 300 credits" },
				{ label: "Plan credits remaining", value: "85" },
				{ label: "Add-on credits remaining", value: "288" }
			]
		}]);
		await page.mouse.move(0, 500);
		await page.getByTestId("notch-quota-mark-qoder").hover();
		await expect(card).toContainText("Plan credits remaining: 85");
		await expect(card).toContainText("Add-on credits remaining: 288");
		await expect(card.locator(".qh-legend, .qh-info, .qh-edge-light")).toHaveCount(0);
		const metadataClipped = await card.locator(".qh-credits").evaluateAll((nodes) =>
			nodes.some((node) => {
				const box = node.getBoundingClientRect();
				const parent = node.closest(".qh")!.getBoundingClientRect();
				return box.left < parent.left || box.right > parent.right || node.scrollWidth > node.clientWidth + 1;
			})
		);
		expect(metadataClipped).toBe(false);
		await card.screenshot({ path: testInfo.outputPath("narrow-credit-metadata.png") });

		await context.close();
	});
});

test("quota header has no token usage control", async ({ page }) => {
	await expect(page.getByTestId("quota-token-toggle")).toHaveCount(0);
	await expect(page.getByTestId("quota-cell-codex")).toBeVisible();
});
