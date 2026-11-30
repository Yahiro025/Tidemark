import { test, expect, type Locator, type Page } from "@playwright/test";
import path from "node:path";
import type { QuotaAgent } from "../src/quota/protocol";

// Phase 4: the taskbar host surface on all four edges. The app is driven
// through the same fixed contract the Rust backend emits, so these tests pin
// placement, popup direction, and the native input region without a taskbar.

const MOCK = path.join(import.meta.dirname, "tauri-mock.js");
const HOUR = 3_600_000;

const readings: QuotaAgent[] = [
	{
		id: "claude",
		state: "ok",
		used: 20,
		reset5h: new Date(Date.now() + 2 * 60 * 60 * 1000).toISOString(),
		windows: [{ label: "5h", used: 20 }]
	},
	{ id: "codex", state: "ok", used: 45, windows: [{ label: "5h", used: 45 }] },
	{ id: "opendesign", state: "ok", used: 70, windows: [{ label: "5h", used: 70 }] }
];

/** Every agent the taskbar strip can show, including the widest values. */
const fullRoster: QuotaAgent[] = [
	{ id: "claude", state: "ok", used: 8, windows: [{ label: "5h", used: 8 }] },
	{ id: "codex", state: "ok", used: 50, windows: [{ label: "5h", used: 50 }] },
	{ id: "opendesign", state: "failed", err: "Sign-in expired." },
	{ id: "antigravity", state: "failed", err: "CLI not found." },
	{ id: "grokbot", state: "ok", used: 47, windows: [{ label: "week", used: 47 }] },
	{ id: "commandcode", state: "ok", used: 99, windows: [{ label: "5h", used: 99 }] },
	{ id: "qoder", state: "ok", used: 100, windows: [{ label: "5h", used: 100 }] },
	{ id: "opencode", state: "failed", err: "No Go plan." }
];

type Box = { x: number; y: number; width: number; height: number };

const strip = (page: Page) => page.getByTestId("taskbar-quota-strip");
const popup = (page: Page) => page.getByTestId("taskbar-quota-popup");

// A locator's box centre is inside the ring, not on its stroke, so the
// pointer has to land on a real point of the arc path.
const pointOnArc = (path: Locator) =>
	path.evaluate((element: SVGPathElement) => {
		const point = element.getPointAtLength(element.getTotalLength() / 2);
		const screen = new DOMPoint(point.x, point.y).matrixTransform(element.getScreenCTM()!);
		return { x: screen.x, y: screen.y };
	});

// Inline hover reveal moves sibling marks smoothly, so callers wait briefly
// for CSS grid transitions to settle before measuring arc coordinates.
const settleTaskbarStrip = async (page: Page) => {
	await page.mouse.move(0, 0);
	await page.waitForTimeout(260);
};

const lastRegion = async (page: Page): Promise<Box[]> => {
	const invokes = await page.evaluate(() => (window as any).__invokes as { cmd: string; args: any }[]);
	return invokes.filter((i) => i.cmd === "set_window_region").at(-1)?.args?.rects ?? [];
};

const covers = (region: Box[], box: Box) =>
	region.some(
		(r) =>
			r.x <= box.x &&
			r.y <= box.y &&
			r.x + r.width >= box.x + box.width &&
			r.y + r.height >= box.y + box.height
	);

async function openTaskbar(
	page: Page,
	edge: "bottom" | "top" | "left" | "right",
	slotWidth = 560
) {
	await page.addInitScript({ path: MOCK });
	await page.goto("/");
	await page.locator("div.bloom").waitFor({ state: "attached" });
	// Startup animation and the listener registration settle first.
	await page.waitForTimeout(900);
	await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), readings);
	await page.evaluate(
		([side, width]) => {
			const w = window.innerWidth;
			const h = window.innerHeight;
			const slots = {
				bottom: { x: 80, y: h - 48, w: width, h: 48 },
				top: { x: 80, y: 0, w: width, h: 48 },
				left: { x: 0, y: 80, w: 48, h: 560 },
				right: { x: w - 48, y: 80, w: 48, h: 560 }
			};
			(window as any).__emit("host-surface-changed", {
				kind: "taskbar",
				edge: side,
				thickness: 48,
				slot: slots[side as "bottom" | "top" | "left" | "right"],
				scale: 1,
				light: true,
				autoHide: false,
				fullscreen: false
			});
		},
		[edge, slotWidth]
	);
	await expect(page.locator(".taskbar-root.taskbar-light")).toHaveCount(1);
	await expect(strip(page)).toBeVisible();
}

for (const edge of ["bottom", "top", "left", "right"] as const) {
	test(`taskbar ${edge} anchors the strip inside the slot and opens away`, async ({ page }) => {
		await openTaskbar(page, edge);
		const box = (await strip(page).boundingBox())!;
		const view = page.viewportSize()!;

		if (edge === "bottom") {
			expect(box.y).toBeGreaterThanOrEqual(view.height - 48);
			expect(box.y + box.height).toBeLessThanOrEqual(view.height);
		}
		if (edge === "top") {
			expect(box.y).toBeGreaterThanOrEqual(0);
			expect(box.y + box.height).toBeLessThanOrEqual(48);
		}
		if (edge === "left") {
			await expect(strip(page)).toHaveClass(/vertical/);
			expect(box.x).toBeGreaterThanOrEqual(0);
			expect(box.x + box.width).toBeLessThanOrEqual(48);
		}
		if (edge === "right") {
			await expect(strip(page)).toHaveClass(/vertical/);
			expect(box.x).toBeGreaterThanOrEqual(view.width - 48);
			expect(box.x + box.width).toBeLessThanOrEqual(view.width);
		}

		// The housing (not a mark) opens the panel; click the element itself.
		await page.evaluate(() =>
			(document.querySelector('[data-testid="taskbar-quota-strip"]') as HTMLElement).click()
		);
		await expect(popup(page)).toBeVisible();
		const panel = (await popup(page).boundingBox())!;

		if (edge === "bottom") expect(panel.y + panel.height).toBeLessThanOrEqual(box.y);
		if (edge === "top") expect(panel.y).toBeGreaterThanOrEqual(box.y + box.height);
		if (edge === "left") expect(panel.x).toBeGreaterThanOrEqual(box.x + box.width);
		if (edge === "right") expect(panel.x + panel.width).toBeLessThanOrEqual(box.x);
		expect(panel.x).toBeGreaterThanOrEqual(0);
		expect(panel.y).toBeGreaterThanOrEqual(0);
		expect(panel.x + panel.width).toBeLessThanOrEqual(view.width);
		expect(panel.y + panel.height).toBeLessThanOrEqual(view.height);

		// The native click-through region must cover what is painted.
		await expect
			.poll(async () => {
				const region = await lastRegion(page);
				return covers(region, box) && covers(region, panel);
			})
			.toBe(true);

		// The strip, not the notch pill, owns the pointer at its centre.
		const hit = await page.evaluate(
			([x, y]) => !!document.elementFromPoint(x, y)?.closest(".taskbar-root"),
			[box.x + box.width / 2, box.y + box.height / 2]
		);
		expect(hit).toBe(true);
	});
}

test("taskbar mark click toggles the dropdown for that agent", async ({ page }) => {
	await page.setViewportSize({ width: 1280, height: 960 });
	await openTaskbar(page, "bottom");
	await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), fullRoster);

	const codex = page.getByTestId("taskbar-quota-mark-codex");

	// The mark's centre is not on either arc, so it raises no card: only the
	// per-arc targets do. The strip keeps its tint, so the pointer still
	// reads as active.
	await codex.hover();
	await page.waitForTimeout(600);
	await expect(page.locator(".taskbar-strip .status-tooltip")).toHaveCount(0);

	await codex.click();
	await expect(popup(page)).toBeVisible();
	await expect(page.getByTestId("quota-cell-codex")).toHaveAttribute("data-selected", "true");

	// The same mark closes what it opened, exactly like the strip background.
	await codex.click();
	await expect(popup(page)).toBeHidden();

	// A mark on another agent moves the panel instead of stacking a second one.
	await codex.click();
	await expect(popup(page)).toBeVisible();
	await page.getByTestId("taskbar-quota-mark-claude").click();
	await expect(popup(page)).toBeVisible();
	await expect(page.getByTestId("quota-cell-claude")).toHaveAttribute("data-selected", "true");
	await expect(page.getByTestId("quota-cell-codex")).toHaveAttribute("data-selected", "false");
});

test("taskbar arc hover names only the pointed window and click still toggles", async ({ page }) => {
	await page.setViewportSize({ width: 1280, height: 960 });
	await openTaskbar(page, "bottom");
	const arcs: QuotaAgent[] = [
		{
			id: "codex",
			state: "ok",
			used: 20,
			windows: [
				{ label: "5h", used: 20 },
				{ label: "week", used: 80 }
			],
			reset5h: new Date(Date.now() + 4 * HOUR).toISOString(),
			details: [
				{
					label: "Week",
					value: "80% used",
					resetAt: new Date(Date.now() + 5 * 24 * HOUR).toISOString()
				}
			]
		},
		{
			id: "claude",
			state: "ok",
			used: 40,
			windows: [
				{ label: "5h", used: 40 },
				{ label: "week", used: 60 }
			]
		}
	];
	await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), arcs);

	const card = page.getByTestId("quota-arc-card");
	const upper = page.getByTestId("taskbar-arc-codex-upper");
	const lower = page.getByTestId("taskbar-arc-codex-lower");
	await expect(upper).toBeAttached();
	await expect(lower).toBeAttached();

	await settleTaskbarStrip(page);
	const upperPoint = await pointOnArc(upper);
	await page.mouse.move(upperPoint.x, upperPoint.y);
	await page.waitForTimeout(260);
	await expect(card).toBeVisible();
	await expect(card).toHaveAttribute("data-window", "Session");
	await expect(card.locator(".qh-title")).toHaveText("Usage");
	await expect(card.locator(".qh-provider")).toHaveText("Codex");
	await expect(card.locator(".qh-row")).toHaveCount(1);
	await expect(card.locator(".qh-label")).toHaveText("5-hour");
	await expect(card.locator(".qh-val")).toHaveText("80% left");
	// The visible complement moved from "used" to "left"; the exact used
	// value stays on the row's accessible label below.
	await expect(card.locator(".qh-row")).not.toContainText(/used/i);
	await expect(card.locator(".qh-row")).toHaveAttribute(
		"aria-label",
		"5-hour: 80% left, 20% used"
	);
	await expect(card.locator(".qh-meter .qh-reset-chip")).toHaveCount(0);
	await expect(card.locator(".qh-meter-chips > .qh-reset-chip")).toHaveCount(1);
	await expect(card.locator(".qh-reset-chip")).toContainText("4h");
	await expect(card).not.toContainText("Weekly");
	// Hover alone never opens the dropdown.
	await expect(popup(page)).toHaveCount(0);

	const lowerPoint = await pointOnArc(lower);
	await page.mouse.move(lowerPoint.x, lowerPoint.y);
	await expect(card).toHaveAttribute("data-window", "Weekly");
	await expect(card.locator(".qh-row")).toHaveCount(1);
	await expect(card.locator(".qh-label")).toHaveText("Weekly");
	await expect(card.locator(".qh-val")).toHaveText("20% left");
	await expect(card.locator(".qh-row")).not.toContainText(/used/i);
	await expect(card.locator(".qh-row")).toHaveAttribute(
		"aria-label",
		"Weekly: 20% left, 80% used"
	);
	await expect(card.locator(".qh-meter .qh-reset-chip")).toHaveCount(0);
	await expect(card.locator(".qh-meter-chips > .qh-reset-chip")).toHaveCount(1);
	await expect(card.locator(".qh-reset-chip")).toContainText("5d");
	await expect(card).not.toContainText("Session");
	await expect(card).not.toContainText("5-hour");
	await expect(popup(page)).toHaveCount(0);

	// Leaving codex retracts its inline panel; wait before targeting claude.
	await settleTaskbarStrip(page);
	const claudePoint = await pointOnArc(page.getByTestId("taskbar-arc-claude-upper"));
	await page.mouse.move(claudePoint.x, claudePoint.y);
	// One card is mounted at a time: the same single group names the new one.
	const claudeCard = page.getByRole("group", { name: "Claude 5-hour usage" });
	await expect(claudeCard).toBeVisible();
	await expect(page.getByTestId("quota-arc-card")).toHaveCount(1);
	await expect(claudeCard).toHaveAttribute("data-window", "Session");
	await expect(claudeCard.locator(".qh-title")).toHaveText("Usage");
	await expect(claudeCard.locator(".qh-provider")).toHaveText("Claude");
	await expect(claudeCard.locator(".qh-row")).toHaveCount(1);
	await expect(claudeCard.locator(".qh-label")).toHaveText("5-hour");
	await expect(claudeCard.locator(".qh-val")).toHaveText("60% left");
	await expect(claudeCard.locator(".qh-row")).not.toContainText(/used/i);
	await expect(claudeCard.locator(".qh-row")).toHaveAttribute(
		"aria-label",
		"5-hour: 60% left, 40% used"
	);
	await expect(popup(page)).toHaveCount(0);

	// The arc is still the mark's own click target: it opens that agent.
	await settleTaskbarStrip(page);
	const clickPoint = await pointOnArc(lower);
	await page.mouse.click(clickPoint.x, clickPoint.y);
	await expect(popup(page)).toBeVisible();
	await expect(page.getByTestId("quota-cell-codex")).toHaveAttribute("data-selected", "true");
	await expect(card).toHaveCount(0);

	// The same arc closes it again, exactly like the mark and the strip.
	await page.mouse.click(clickPoint.x, clickPoint.y);
	await expect(popup(page)).toBeHidden();

	// Reopen for the panel-owns-space tail below.
	await page.mouse.click(clickPoint.x, clickPoint.y);
	await expect(popup(page)).toBeVisible();

	// An open dropdown owns the space: pointing at an arc cannot stack a card.
	const afterUpper = await pointOnArc(upper);
	await page.mouse.move(afterUpper.x, afterUpper.y);
	await page.waitForTimeout(500);
	await expect(card).toHaveCount(0);
	await expect(popup(page)).toBeVisible();
});

for (const edge of ["bottom", "top", "left", "right"] as const) {
	test(`taskbar ${edge} arc card opens inward and stays in the viewport`, async ({ page }) => {
		await page.setViewportSize({ width: 1280, height: 960 });
		await openTaskbar(page, edge);
		await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), [
			{
				id: "codex",
				state: "ok",
				used: 20,
				windows: [
					{ label: "5h", used: 20 },
					{ label: "week", used: 80 }
				]
			}
		] as QuotaAgent[]);

		await settleTaskbarStrip(page);
		const point = await pointOnArc(page.getByTestId("taskbar-arc-codex-upper"));
		await page.mouse.move(point.x, point.y);
		const card = page.getByTestId("quota-arc-card");
		await expect(card).toBeVisible();
		const bounds = (await card.boundingBox())!;
		const view = page.viewportSize()!;
		const band = (await strip(page).boundingBox())!;
		expect(bounds.x).toBeGreaterThanOrEqual(0);
		expect(bounds.y).toBeGreaterThanOrEqual(0);
		expect(bounds.x + bounds.width).toBeLessThanOrEqual(view.width + 0.5);
		expect(bounds.y + bounds.height).toBeLessThanOrEqual(view.height + 0.5);
		if (edge === "bottom") expect(bounds.y + bounds.height).toBeLessThanOrEqual(band.y + 0.5);
		if (edge === "top") expect(bounds.y).toBeGreaterThanOrEqual(band.y + band.height - 0.5);
		if (edge === "left") expect(bounds.x).toBeGreaterThanOrEqual(band.x + band.width - 0.5);
		if (edge === "right") expect(bounds.x + bounds.width).toBeLessThanOrEqual(band.x + 0.5);
	});
}

test("taskbar arc hover stays silent without a window association or in privacy", async ({ page }) => {
	await page.setViewportSize({ width: 1280, height: 960 });
	await openTaskbar(page, "bottom");
	await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), [
		{
			id: "qoder",
			state: "ok",
			used: 72,
			details: [
				{ label: "Plan credits", value: "72% used" },
				{ label: "Add-on credits", value: "4% used" }
			]
		}
	] as QuotaAgent[]);
	// Detail-only arcs have no session/week association, so no hit targets and
	// no card are invented from their percentages.
	const qoder = page.getByTestId("taskbar-quota-mark-qoder");
	await expect(qoder.locator("[data-testid^='taskbar-arc-']")).toHaveCount(0);
	await qoder.hover();
	await page.waitForTimeout(600);
	await expect(page.getByTestId("quota-arc-card")).toHaveCount(0);

	// Privacy turns the marks into EyeOff glyphs before any pointer arrives.
	await page.evaluate(() =>
		(window as any).__emit("settings-changed", {
			key: "bloom-presentation-enabled",
			value: true
		})
	);
	await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), [
		{
			id: "codex",
			state: "ok",
			used: 20,
			windows: [
				{ label: "5h", used: 20 },
				{ label: "week", used: 80 }
			]
		}
	] as QuotaAgent[]);
	const codex = page.getByTestId("taskbar-quota-mark-codex");
	await codex.click();
	await expect(popup(page)).toBeVisible();
	await page.getByTestId("quota-privacy-toggle").click();
	await page.getByTestId("quota-close").click();
	await expect(popup(page)).toBeHidden();
	await expect(codex).toHaveAttribute("data-state", "protected");
	await expect(codex.locator("[data-testid^='taskbar-arc-']")).toHaveCount(0);
	await codex.hover();
	await page.waitForTimeout(600);
	await expect(page.getByTestId("quota-arc-card")).toHaveCount(0);
});

test("taskbar dropdown shows every agent without scrolling", async ({ page }) => {
	await page.setViewportSize({ width: 1280, height: 960 });
	await openTaskbar(page, "bottom");
	// A full roster is the case that used to clip the footer and force a
	// scroll: the host's monitor-sized canvas must leave room for all rows.
	await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), fullRoster);
	await page.getByTestId("taskbar-quota-mark-claude").click();
	await expect(popup(page)).toBeVisible();
	await expect(page.locator(".qs-menu-row")).toHaveCount(8);

	const metrics = await popup(page).evaluate((el) => ({
		scrollHeight: el.scrollHeight,
		clientHeight: el.clientHeight,
		scrollWidth: el.scrollWidth,
		clientWidth: el.clientWidth
	}));
	expect(metrics.scrollHeight).toBeLessThanOrEqual(metrics.clientHeight + 1);
	expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.clientWidth + 1);
});

test("taskbar strip removes control buttons, keeps padding, and expands inline on hover", async ({
	page
}) => {
	await page.setViewportSize({ width: 1280, height: 960 });
	// 380 is the narrow flank where all eight 42px marks plus the inline
	// hover reserve cannot fit; the fit must fold agents and keep sides clean.
	await openTaskbar(page, "bottom", 380);
	await page.evaluate((snapshot) => (window as any).__emit("quota-snapshot", snapshot), [
		{
			id: "claude",
			state: "ok",
			used: 95,
			windows: [
				{ label: "5h", used: 95 },
				{ label: "week", used: 34 }
			]
		},
		...fullRoster.slice(1)
	] as QuotaAgent[]);

	await expect(page.locator(".taskbar-strip .notch-quota-controls")).toHaveCount(0);
	await expect(page.locator("[data-testid='taskbar-quota-tools']")).toHaveCount(0);
	await expect(page.locator("[data-testid='taskbar-quota-expand']")).toHaveCount(0);
	await expect(page.locator("[data-testid='taskbar-quota-pin']")).toHaveCount(0);

	const measure = () =>
		page.evaluate(() => {
			const s = document.querySelector('[data-testid="taskbar-quota-strip"]') as HTMLElement;
			const sr = s.getBoundingClientRect();
			const marks = Array.from(
				s.querySelectorAll(".notch-quota-item, .quota-seg-more")
			).map((m) => m.getBoundingClientRect());
			const left = Math.min(...marks.map((m) => m.left)) - sr.left;
			const right = sr.right - Math.max(...marks.map((m) => m.right));
			const overflow = marks.some((m) => m.left < sr.left - 0.5 || m.right > sr.right + 0.5);
			return { left, right, overflow, marks: marks.length };
		});

	const rest = await measure();
	expect(rest.marks).toBe(5);
	expect(rest.overflow).toBe(false);
	expect(rest.left).toBeGreaterThanOrEqual(4);
	expect(rest.right).toBeGreaterThanOrEqual(4);
	expect(Math.abs(rest.left - rest.right)).toBeLessThanOrEqual(1);
	await expect(page.locator(".quota-seg-more")).toHaveText("+4");

	// Hovering a mark expands its inline name + 5h + Wk without clipping.
	const claude = page.getByTestId("taskbar-quota-mark-claude");
	const revealWidth = () =>
		claude.locator(".quota-seg-reveal").evaluate((el) => el.getBoundingClientRect().width);
	expect(await revealWidth()).toBeLessThanOrEqual(1);

	await claude.hover();
	await page.waitForTimeout(280);
	expect(await revealWidth()).toBeGreaterThan(40);
	await expect(claude.locator(".quota-seg-limits")).toContainText("5h");
	await expect(claude.locator(".quota-seg-limits")).toContainText("Wk");

	const hover = await measure();
	expect(hover.overflow).toBe(false);
	expect(hover.left).toBeGreaterThanOrEqual(4);
	expect(hover.right).toBeGreaterThanOrEqual(4);

	// Leaving retracts the inline expansion back to the ring mark.
	await page.mouse.move(0, 0);
	await page.waitForTimeout(280);
	expect(await revealWidth()).toBeLessThanOrEqual(1);
});

test("taskbar dropdown reuses the MyDockFinder quota menu", async ({ page }) => {
	await openTaskbar(page, "bottom");

	// Clicking a mark opens the dropdown without needing an expand button.
	await page.getByTestId("taskbar-quota-mark-claude").click();
	await expect(popup(page)).toBeVisible();

	// Same title and flat rows as the MyDockFinder menu, never the standalone
	// ring grid or its "Used" caption.
	await expect(page.locator(".qs-menu-title")).toHaveText("Agent quota");
	await expect(page.locator(".qs-menu-row")).toHaveCount(3);
	await expect(page.getByTestId("quota-cell-claude")).toBeVisible();
	await expect(page.getByTestId("quota-cell-codex")).toBeVisible();
	await expect(page.locator(".qs-menu-row .qs-menu-bar")).toHaveCount(3);
	await expect(page.locator(".qs-menu-row .qs-menu-reset").first()).not.toHaveText("");
	await expect(page.locator(".qs-rings")).toHaveCount(0);
	await expect(page.locator(".qs-caption")).toHaveCount(0);
	await expect(page.locator(".qs-menu-nav")).toHaveCount(0);

	const fonts = await page.evaluate(() => ({
		popup: getComputedStyle(document.querySelector(".taskbar-popup")!).fontFamily,
		row: getComputedStyle(document.querySelector(".qs-menu-row")!).fontFamily,
		title: getComputedStyle(document.querySelector(".qs-menu-title")!).fontFamily
	}));
	for (const family of Object.values(fonts)) expect(family).toContain("Inter");

	// The dropdown stays a compact panel inside the window, not a full-width
	// sheet and not an overflow past either edge.
	const panel = (await popup(page).boundingBox())!;
	const view = page.viewportSize()!;
	expect(panel.width).toBeLessThanOrEqual(620);
	expect(panel.height).toBeLessThanOrEqual(800);
	expect(panel.x).toBeGreaterThanOrEqual(0);
	expect(panel.y).toBeGreaterThanOrEqual(0);
	expect(panel.x + panel.width).toBeLessThanOrEqual(view.width);
	expect(panel.y + panel.height).toBeLessThanOrEqual(view.height);
});
