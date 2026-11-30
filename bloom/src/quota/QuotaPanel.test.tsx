import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { QuotaAgent } from "./protocol";
import { agentName, QUOTA_AGENT_IDS } from "./marks";
import { QuotaArcCard, QuotaChip, QuotaHoverCard, QuotaPanel, QuotaRingMark } from "./QuotaPanel";

// Server markup keeps these tests DOM-free: effects (and therefore the
// ResizeObserver / invoke calls) never run, so nothing needs Tauri.

const noop = () => {};
const props = {
	selected: undefined,
	onSelect: noop,
	pinned: false,
	onPin: noop,
	onCompact: noop,
	onClose: noop
};

describe("QuotaPanel", () => {
	test("the MyFinder menu keeps waiting and failed agents selectable without inventing usage", () => {
		const readings: QuotaAgent[] = [
			{ id: "claude", state: "waiting" },
			{ id: "kiro", state: "failed", err: "Usage unavailable" },
			{ id: "codex", state: "stale", used: 76, err: "Latest check failed" }
		];
		const html = renderToStaticMarkup(<QuotaPanel readings={readings} {...props} selected="codex" menu />);
		expect((html.match(/class="qs-menu-row"/g) ?? []).length).toBe(3);
		expect(html).toContain("Checking…");
		expect(html).toContain("Unavailable");
		expect(html).toContain("76% used, last good reading");
		expect(html).toContain("Latest check failed");
		expect(html).not.toContain(">0%<");
		expect(html).not.toContain('class="qs-rings"');
	});

	test("the MyFinder menu renders QuotaDisplay, segmented meters, groups, and nav without HTML title tooltips", () => {
		const readings: QuotaAgent[] = [
			{
				id: "claude",
				state: "ok",
				plan: "Max",
				used: 42,
				windows: [
					{ label: "5h", used: 42 },
					{ label: "week", used: 84 }
				],
				reset5h: new Date(Date.now() + 2 * 3600_000).toISOString(),
				groups: [{ name: "Sonnet", windows: [{ label: "5h", used: 42 }] }]
			},
			{
				id: "codex",
				state: "ok",
				used: 95,
				windows: [{ label: "5h", used: 95 }]
			}
		];
		const html = renderToStaticMarkup(
			<QuotaPanel
				readings={readings}
				{...props}
				selected="claude"
				menu
				onModeChange={noop}
				musicAvailable={false}
			/>
		);
		expect(html).toContain("Agent quota");
		expect(html).toContain("qs-display");
		expect(html).toContain("% used");
		expect(html).toContain('class="qs-meter"');
		expect(html).toContain('data-band="green"');
		expect(html).toContain('data-band="amber"');
		expect(html).toContain('data-band="red"');
		expect(html).toMatch(/--lit:41\.6/);
		expect(html).toContain('data-testid="quota-groups-toggle"');
		expect(html).toContain('data-testid="quota-nav-quotas"');
		expect(html).toContain('data-testid="quota-nav-music"');
		expect(html).toContain('data-testid="quota-nav-timer"');
		// Music tab is disabled when musicAvailable={false}
		const musicBtn = html.match(/<button\b[^>]*data-testid="quota-nav-music"[^>]*>/)?.[0] ?? "";
		expect(musicBtn).toContain('disabled=""');
		// Every button in menu mode must be focus-free and omit native title tooltips
		const buttons = html.match(/<button\b[^>]*>/g) ?? [];
		expect(buttons.length).toBeGreaterThanOrEqual(8);
		for (const tag of buttons) {
			expect(tag).toContain('tabindex="-1"');
			expect(tag).toContain('type="button"');
			expect(tag).not.toContain(" title=");
		}
	});

	test("the MyFinder menu enables Music tab when musicAvailable is true and displays failed refresh action", () => {
		const readings: QuotaAgent[] = [
			{
				id: "kiro",
				state: "failed",
				err: "Session expired",
				help: "Retry check"
			}
		];
		const html = renderToStaticMarkup(
			<QuotaPanel
				readings={readings}
				{...props}
				selected="kiro"
				menu
				onModeChange={noop}
				musicAvailable
			/>
		);
		const musicBtn = html.match(/<button\b[^>]*data-testid="quota-nav-music"[^>]*>/)?.[0] ?? "";
		expect(musicBtn).not.toContain("disabled");
		expect(html).toContain("Session expired");
		expect(html).toContain("Retry check");
		expect(html).toContain('data-testid="quota-hint"');
	});

	test("the MyFinder menu displays ShinyText on busy or waiting agents, and shows stale/failed notes with actions", () => {
		const readings: QuotaAgent[] = [
			{ id: "opendesign", state: "waiting" },
			{ id: "claude", state: "ok", used: 30, busy: true },
			{ id: "kiro", state: "failed", err: "Unauthorized", help: "Re-authenticate" },
			{ id: "codex", state: "stale", used: 75, lastGoodAt: new Date(Date.now() - 120_000).toISOString(), err: "Rate limited" }
		];

		// Selected = waiting agent: ShinyText on status "Checking…"
		const htmlWaiting = renderToStaticMarkup(
			<QuotaPanel readings={readings} {...props} selected="opendesign" menu onModeChange={noop} />
		);
		expect(htmlWaiting).toContain("qs-display");
		expect(htmlWaiting).toContain("shiny-text");
		expect(htmlWaiting).toContain("Checking…");

		// Selected = busy agent: ShinyText on agent name
		const htmlBusy = renderToStaticMarkup(
			<QuotaPanel readings={readings} {...props} selected="claude" menu onModeChange={noop} />
		);
		expect(htmlBusy).toContain("shiny-text");
		expect(htmlBusy).toContain("Claude");

		// Selected = failed agent: note and refresh hint action button
		const htmlFailed = renderToStaticMarkup(
			<QuotaPanel readings={readings} {...props} selected="kiro" menu onModeChange={noop} />
		);
		expect(htmlFailed).toContain("Unauthorized");
		expect(htmlFailed).toContain("Re-authenticate");
		expect(htmlFailed).toContain('data-testid="quota-hint"');

		// Selected = stale agent: last good note and error
		const htmlStale = renderToStaticMarkup(
			<QuotaPanel readings={readings} {...props} selected="codex" menu onModeChange={noop} />
		);
		expect(htmlStale).toContain("Last good");
		expect(htmlStale).toContain("Rate limited");
		expect(htmlStale).toContain("75% used, last good reading");
	});

	test("the MyFinder compact menu renders all agents as QuotaChip capsules, a 1-line detail strip, and focus-free controls", () => {
		const readings: QuotaAgent[] = [
			{
				id: "claude",
				state: "ok",
				plan: "Max",
				used: 100,
				windows: [{ label: "5h", used: 100 }],
				reset5h: new Date(Date.now() + 14 * 60_000).toISOString()
			},
			{
				id: "commandcode",
				state: "ok",
				plan: "Go",
				used: 58,
				windows: [
					{ label: "5h", used: 1 },
					{ label: "week", used: 58 }
				],
				reset5h: new Date(Date.now() + 4.8 * 3600_000).toISOString()
			},
			{ id: "opendesign", state: "waiting" },
			{ id: "kiro", state: "failed", err: "Session expired", help: "Retry" },
			{
				id: "codex",
				state: "stale",
				used: 63,
				lastGoodAt: new Date(Date.now() - 120_000).toISOString(),
				err: "Rate limited"
			}
		];

		// Non-compact MyFinder menu renders Compact button in header
		const htmlExpanded = renderToStaticMarkup(
			<QuotaPanel readings={readings} {...props} selected="commandcode" menu onModeChange={noop} />
		);
		expect(htmlExpanded).toContain('data-testid="quota-compact"');
		expect(htmlExpanded).not.toContain('data-testid="quota-expand"');

		// Compact MyFinder menu renders QuotaChip grid, compact detail, Expand button, and no row list / SpotlightCard
		const htmlCompact = renderToStaticMarkup(
			<QuotaPanel
				readings={readings}
				{...props}
				selected="commandcode"
				menu
				compact
				onExpand={noop}
				onModeChange={noop}
			/>
		);
		expect(htmlCompact).toContain("qs-menu-compact");
		expect(htmlCompact).toContain("qs-menu-chips");
		expect((htmlCompact.match(/class="quota-chip"/g) ?? []).length).toBe(5);
		expect(htmlCompact).toContain('data-testid="quota-expand"');
		expect(htmlCompact).toContain('data-testid="quota-compact-detail"');
		expect(htmlCompact).toContain("Command Code");
		expect(htmlCompact).toContain("Go");
		expect(htmlCompact).toContain("5h 1%");
		expect(htmlCompact).not.toContain('class="qs-menu-rows"');
		expect(htmlCompact).not.toContain('class="qs-display');
		expect(htmlCompact).not.toContain('class="qs-rings"');

		const buttons = htmlCompact.match(/<button\b[^>]*>/g) ?? [];
		expect(buttons.length).toBeGreaterThanOrEqual(10);
		for (const tag of buttons) {
			expect(tag).toContain('tabindex="-1"');
			expect(tag).toContain('type="button"');
			expect(tag).not.toContain(" title=");
		}

		// Failed selected agent in compact mode shows error and inline retry hint
		const htmlFailed = renderToStaticMarkup(
			<QuotaPanel
				readings={readings}
				{...props}
				selected="kiro"
				menu
				compact
				onExpand={noop}
				onModeChange={noop}
			/>
		);
		expect(htmlFailed).toContain("Session expired");
		expect(htmlFailed).toContain("Retry");
		expect(htmlFailed).toContain('data-testid="quota-hint"');

		// Stale selected agent shows Last good timestamp
		const htmlStale = renderToStaticMarkup(
			<QuotaPanel
				readings={readings}
				{...props}
				selected="codex"
				menu
				compact
				onExpand={noop}
				onModeChange={noop}
			/>
		);
		expect(htmlStale).toContain("Last good");
	});
	test("a zero-agent snapshot renders the empty state", () => {
		const html = renderToStaticMarkup(<QuotaPanel readings={[]} {...props} />);
		expect(html).toContain("No agents enabled");
		expect(html).toContain(">Used<");
		expect(html).not.toContain("quota-failed");
		expect(html).not.toContain("quota-cell-");
	});

	test("all agents failed keeps the ring row, error and hint, no global count", () => {
		const readings: QuotaAgent[] = [
			{
				id: "claude",
				state: "failed",
				err: "oauth expired",
				help: "Sign in again"
			},
			{ id: "devin", state: "failed", detail: "http 400", help: "Run devin login" }
		];
		const html = renderToStaticMarkup(<QuotaPanel readings={readings} {...props} />);
		expect(html).toContain('data-testid="quota-cell-claude"');
		expect(html).toContain('data-testid="quota-cell-devin"');
		expect(html).not.toContain("quota-failed");
		// The default selection is the first failed agent.
		expect(html).toContain("oauth expired");
		expect(html).toContain("Sign in again");
		expect(html).toContain('data-testid="quota-hint"');
		expect(html).toContain("Unavailable");
	});

	test("a past 5h reset reads now, never a negative countdown", () => {
		const readings: QuotaAgent[] = [
			{
				id: "claude",
				state: "ok",
				used: 40,
				windows: [{ label: "5h", used: 40 }],
				reset5h: new Date(Date.now() - 60_000).toISOString()
			}
		];
		const html = renderToStaticMarkup(<QuotaPanel readings={readings} {...props} />);
		expect(html).toContain('data-testid="quota-reset"');
		expect(html).toContain("resets now");
		expect(html).not.toContain("-1m");
	});

	test("refresh is disabled while any agent is busy", () => {
		const readings: QuotaAgent[] = [
			{ id: "kiro", state: "ok", used: 10, busy: true },
			{ id: "devin", state: "ok", used: 20 }
		];
		const html = renderToStaticMarkup(<QuotaPanel readings={readings} {...props} />);
		expect(html).toContain('data-testid="quota-refresh"');
		expect(html).toContain('disabled=""');
		expect(html).toContain('aria-label="Checking…"');
	});

	test("the header offers the compact toggle", () => {
		const readings: QuotaAgent[] = [{ id: "claude", state: "ok", used: 40 }];
		const html = renderToStaticMarkup(<QuotaPanel readings={readings} {...props} />);
		expect(html).toContain('data-testid="quota-compact"');
		expect(html).toContain('aria-label="Compact quota space"');
	});

	test("reportHeight false renders the same panel for a host-anchored popup", () => {
		// The taskbar strip's popup is positioned by the host window; it must
		// still render every control while suppressing the window-resize
		// reports, which only a live effect would issue.
		const readings: QuotaAgent[] = [
			{ id: "claude", state: "ok", used: 40, windows: [{ label: "5h", used: 40 }] }
		];
		const html = renderToStaticMarkup(
			<QuotaPanel readings={readings} {...props} selected="claude" reportHeight={false} />
		);
		expect(html).toContain('data-testid="quota-space"');
		expect(html).toContain('data-testid="quota-pin"');
		expect(html).toContain('data-testid="quota-close"');
		expect(html).toContain("Just checked");
	});

	test("every control is a focus-free button", () => {
		const readings: QuotaAgent[] = [
			{
				id: "claude",
				state: "ok",
				used: 40,
				windows: [{ label: "5h", used: 40 }],
				reset5h: new Date(Date.now() + 3600_000).toISOString()
			}
		];
		const html = renderToStaticMarkup(<QuotaPanel readings={readings} {...props} />);
		const buttons = html.match(/<button\b[^>]*>/g) ?? [];
		expect(buttons.length).toBeGreaterThan(2);
		for (const tag of buttons) {
			expect(tag).toContain('tabindex="-1"');
			expect(tag).toContain('type="button"');
		}
		expect(html).not.toContain("onkeydown");
		expect(html).toContain("Just checked");
		expect(html).not.toContain("1 failed");
	});
});

describe("QuotaHoverCard", () => {
	test("shows the Usage heading, agent identity, window rows, resets, and reported credit balance", () => {
		const weeklyReset = new Date(Date.now() + 5 * 86400_000);
		const html = renderToStaticMarkup(
			<QuotaHoverCard
				a={{
					id: "codex",
					state: "ok",
					used: 55,
					details: [
						{
							label: "5h",
							value: "55% used",
							resetAt: new Date(Date.now() + 4 * 3600_000).toISOString()
						},
						{
							label: "Week",
							value: "16% used",
							resetAt: weeklyReset.toISOString()
						},
						{ label: "Credits", value: "4399" }
					]
				}}
			/>
		);
		expect(html).toContain(">Usage<");
		expect(html).toContain("qh-title");
		expect(html).toContain("Codex");
		expect(html).toContain('data-testid="quota-hover-card"');
		expect(html).toContain('aria-label="Codex usage limits"');
		expect(html).toContain("qh-heading");
		expect(html).toContain("qh-mark");
		expect(html).toContain("qh-rows");
		expect(html).toContain("qh-row");
		expect(html).toContain("qh-label");
		expect(html).toContain('class="qh-meter"');
		expect(html).toContain("qh-meter-wrap");
		expect(html).toContain("qh-meter-fill");
		expect((html.match(/class="qh-row"/g) ?? []).length).toBe(2);
		// Meter rows grid in order: label, meter, value, then the reset column.
		const label = html.indexOf('class="qh-label"');
		const meter = html.indexOf('class="qh-meter-wrap"');
		const val = html.indexOf('class="qh-val"');
		const chips = html.indexOf('class="qh-meter-chips"');
		expect(label).toBeGreaterThan(-1);
		expect(label).toBeLessThan(meter);
		expect(meter).toBeLessThan(val);
		expect(val).toBeLessThan(chips);
		expect(html).toContain(">5-hour<");
		expect(html).toContain("<small> left</small>");
		expect(html).toContain(">Weekly<");
		expect(html).toContain("qh-reset-chip");
		expect(html).toContain("qh-meter-chips");
		expect(html).toContain(">4h<");
		expect(html).not.toContain("Banked reset");
		expect(html).not.toContain("Resets in");
		// The chip stays the countdown; the exact wall-clock reset appears in
		// its tooltip, with a date in front when it lands on a later day.
		expect(html).toContain("qh-reset-tooltip");
		expect(html).toMatch(/Resets<\/span><strong>[^<]+<\/strong>/);
		expect(html).toContain("Credits remaining");
		expect(html).toContain("4399");
		expect(html.indexOf("Credits remaining")).toBeLessThan(html.indexOf('class="qh-rows'));
		expect(html.match(/Credits remaining/g)).toHaveLength(1);
		expect(html).not.toContain("1 failed");
		expect(html).not.toContain("Source observed");
		// The old glow card's legend, info button, and edge light are gone.
		expect(html).not.toContain("qh-legend");
		expect(html).not.toContain("qh-info");
		expect(html).not.toContain("qh-edge-light");
		expect(html).not.toContain("qh-used");
		expect(html).toMatch(/aria-label="5-hour: \d+% left, \d+% used"/);
	});

	test("shows the remaining share as the headline and keeps the used complement in the row label", () => {
		const html = renderToStaticMarkup(
			<QuotaHoverCard
				a={{
					id: "claude",
					state: "ok",
					used: 14,
					details: [{ label: "5h", value: "14% used" }]
				}}
			/>
		);
		// The animated first frame still starts at 0% left; only the row label
		// carries the exact reading, so no used complement is painted.
		expect(html).toContain(
			'<span class="qh-val"><span>0%</span><small> left</small></span>'
		);
		expect(html).not.toContain("qh-used");
		expect(html).toContain('aria-label="5-hour: 86% left, 14% used"');
	});

	test("keeps meter rows out of text and protected rows", () => {
		const text = renderToStaticMarkup(
			<QuotaHoverCard a={{ id: "claude", state: "ok", used: 62, details: [{ label: "Plan", value: "Max" }] }} />
		);
		expect(text).toContain("qh-row is-text");
		expect(text).toContain(">Max<");
		expect(text).not.toContain("qh-meter");
		const protectedHtml = renderToStaticMarkup(
			<QuotaHoverCard
				a={{ id: "claude", state: "ok", used: 14, details: [{ label: "5h", value: "14% used" }] }}
				privacyActive
			/>
		);
		expect(protectedHtml).toContain("Protected agent");
		expect(protectedHtml).not.toContain("qh-meter");
		expect(protectedHtml).not.toContain("% used");
	});

	test("maps Command Code's Month window to a Monthly meter row with a pace marker", () => {
		// The reader reports only the subscription period end; half of the
		// assumed 30 days remains, so even pace expects 50% left.
		const periodEnd = new Date(Date.now() + 15 * 86400_000).toISOString();
		const html = renderToStaticMarkup(
			<QuotaHoverCard
				a={{
					id: "commandcode",
					state: "ok",
					windows: [
						{ label: "5h", used: 0 },
						{ label: "week", used: 0 }
					],
					details: [{ label: "Month", value: "99% used", resetAt: periodEnd }]
				}}
			/>
		);
		expect(html).toContain("Command Code");
		expect(html).toContain(">Monthly<");
		expect(html).toContain('aria-label="Month pace: expected 50% left; actual 1% left"');
	});

	test("keeps the Usage heading, every provider's mark, and two usage rows without extra metadata", () => {
		for (const id of QUOTA_AGENT_IDS) {
			const html = renderToStaticMarkup(
				<QuotaHoverCard a={{ id, state: "ok", used: 20, details: [
					{ label: "5h", value: "20% used" },
					{ label: "week", value: "40% used" }
				] }} />
			);
			expect(html).toContain(">Usage<");
			expect(html).toContain('class="qh-heading"');
			expect(html).toContain(`aria-label="${agentName(id)}"`);
			expect(html).toContain('class="qh-mark"');
			expect((html.match(/class="qh-row"/g) ?? []).length).toBe(2);
			expect(html).toContain(">5-hour<");
			expect(html).not.toContain('class="qh-meta"');
		}
	});

	test("explains unavailable Claude resets without inventing a count", () => {
		const a: QuotaAgent = {
			id: "claude", state: "ok", used: 62,
			details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
			resetCredits: { status: "unavailable", reason: "Sign in again to load banked resets." }
		};
		const html = renderToStaticMarkup(<QuotaHoverCard a={a} />);
		expect(html).toContain("Banked resets unavailable");
		expect(html).toContain("Sign in again to load banked resets.");
		expect(html).not.toContain("qh-grant-chip");
		const protectedHtml = renderToStaticMarkup(<QuotaHoverCard a={a} privacyActive />);
		expect(protectedHtml).not.toContain("Banked resets unavailable");
		expect(protectedHtml).not.toContain("Sign in again to load banked resets.");
	});

	test("labels the last verified reset as historical", () => {
		const observedAt = new Date(Date.now() - 30 * 60_000);
		const observedText = new Intl.DateTimeFormat(undefined, {
			dateStyle: "medium",
			timeStyle: "short"
		}).format(observedAt);
		const a: QuotaAgent = {
			id: "claude", state: "ok", used: 62, observedAt: observedAt.toISOString(),
			details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
			resetCredits: {
				status: "stale",
				reason: "Claude Code’s sign-in has expired.",
				observedAt: observedAt.toISOString(),
				grants: [{ kind: "weekly", count: 1, expiresAt: new Date(Date.now() + 3600_000).toISOString() }]
			}
		};
		const html = renderToStaticMarkup(<QuotaHoverCard a={a} />);
		expect(html).toMatch(/last verified/i);
		expect(html).toMatch(/usage and resets last verified/i);
		expect(html).toMatch(/current availability unknown/i);
		expect(html).toContain("sign-in has expired.");
		expect(html).toContain(observedText);
		expect(html).toContain("qh-grant-chip");
		expect(html).toContain('class="qh-grants"');
		expect(html).toMatch(/reset.*1|1.*reset/i);
		expect(html).not.toMatch(/redeem/i);
		const protectedHtml = renderToStaticMarkup(<QuotaHoverCard a={a} privacyActive />);
		expect(protectedHtml).not.toMatch(/last verified/i);
		expect(protectedHtml).not.toMatch(/current availability unknown/i);
		expect(protectedHtml).not.toContain("qh-grant-chip");
	});

	test("treats an available observation older than five minutes as historical", () => {
		const observedAt = new Date(Date.now() - 6 * 60_000);
		const observedText = new Intl.DateTimeFormat(undefined, {
			dateStyle: "medium",
			timeStyle: "short"
		}).format(observedAt);
		const a: QuotaAgent = {
			id: "claude", state: "ok", used: 62,
			details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
			resetCredits: {
				status: "available",
				observedAt: observedAt.toISOString(),
				grants: [{ kind: "session", count: 1, expiresAt: new Date(Date.now() + 3600_000).toISOString() }]
			}
		};
		const html = renderToStaticMarkup(<QuotaHoverCard a={a} />);
		expect(html).toMatch(/last verified/i);
		expect(html).toContain(observedText);
		expect(html).toContain("qh-grant-chip");
	});

	test("shows unknown status instead of zero when historical grants expired", () => {
		const a: QuotaAgent = {
			id: "claude", state: "ok", used: 62,
			details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
			resetCredits: {
				status: "stale",
				observedAt: new Date(Date.now() - 30 * 60_000).toISOString(),
				grants: [{ kind: "weekly", count: 1, expiresAt: new Date(Date.now() - 60_000).toISOString() }]
			}
		};
		const html = renderToStaticMarkup(<QuotaHoverCard a={a} />);
		expect(html).toMatch(/current availability unknown/i);
		expect(html).not.toContain("qh-grant-chip");
		expect(html).not.toMatch(/>0</);
		expect(html).not.toMatch(/0 (?:available|resets)/i);
	});

	test("does not turn missing, future, or invalid observations into a count", () => {
		const grants = [{ kind: "weekly" as const, count: 1, expiresAt: new Date(Date.now() + 3600_000).toISOString() }];
		for (const observedAt of [
			new Date(Date.now() + 60_000).toISOString(),
			"not-a-date"
		]) {
			const a: QuotaAgent = {
				id: "claude", state: "ok", used: 62,
				details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
				resetCredits: {
					status: "stale",
					observedAt,
					grants
				}
			};
			const html = renderToStaticMarkup(<QuotaHoverCard a={a} />);
			expect(html).toMatch(/current availability unknown/i);
			expect(html).not.toContain("qh-grant-chip");
			expect(html).not.toMatch(/last verified/i);
		}
		const missing = renderToStaticMarkup(
			<QuotaHoverCard a={{
				id: "claude", state: "ok", used: 62,
				details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
				resetCredits: { status: "stale", grants }
			}} />
		);
		expect(missing).toMatch(/current availability unknown/i);
		expect(missing).not.toContain("qh-grant-chip");
		expect(missing).not.toMatch(/last verified/i);
	});

	test("keeps live grants when the observation is fresh or was never reported", () => {
		const grant = { kind: "weekly" as const, count: 1, expiresAt: new Date(Date.now() + 3600_000).toISOString() };
		const fresh = renderToStaticMarkup(
			<QuotaHoverCard a={{
				id: "claude", state: "ok", used: 62,
				details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
				resetCredits: { status: "available", observedAt: new Date().toISOString(), grants: [grant] }
			}} />
		);
		expect(fresh).toContain("qh-grant-chip");
		expect(fresh).not.toMatch(/last verified/i);
		const legacy = renderToStaticMarkup(
			<QuotaHoverCard a={{
				id: "claude", state: "ok", used: 62,
				details: [{ label: "5h", value: "62% used" }, { label: "week", value: "51% used" }],
				resetCredits: { status: "available", grants: [grant] }
			}} />
		);
		expect(legacy).toContain("qh-grant-chip");
		expect(legacy).not.toMatch(/last verified/i);
	});

	test("rounds credit balances for display without hiding small positive balances", () => {
		const local = (value: number) => value.toLocaleString(undefined, { useGrouping: false });
		for (const [value, displayed] of [
			["1862.7016517500", local(1862.7)],
			["1862.7091517500", local(1862.71)],
			["0.0001", `&lt;${local(0.01)}`],
			["0", local(0)]
		]) {
			const html = renderToStaticMarkup(
				<QuotaHoverCard a={{ id: "codex", state: "ok", used: 20, details: [
					{ label: "5h", value: "20% used" },
					{ label: "Credits", value }
				] }} />
			);
			const amount = html.match(/Credits remaining: ([^<]+)/)?.[1] ?? "";
			expect(amount).toBe(displayed);
		}
	});

	test("shows reported credit balances across providers without exposing them in privacy mode", () => {
		for (const [id, label, value] of [
			["kiro", "Credits remaining", "48.34"],
			["qoder", "Plan credits remaining", "85"],
			["opendesign", "5h credits remaining", "37420"],
			["commandcode", "Monthly credits remaining", "8.39"]
		]) {
			const a: QuotaAgent = { id, state: "ok", used: 20, details: [
				{ label: "5h", value: "20% used" },
				{ label, value }
			] };
			const html = renderToStaticMarkup(<QuotaHoverCard a={a} />);
			expect(html).toContain(label);
			expect(html).toContain(Number(value).toLocaleString(undefined, { useGrouping: false }));
			const protectedHtml = renderToStaticMarkup(<QuotaHoverCard a={a} privacyActive />);
			expect(protectedHtml).not.toContain(label);
			expect(protectedHtml).not.toContain(Number(value).toLocaleString(undefined, { useGrouping: false }));
		}
	});

	test("does not mislabel used credit totals as a remaining balance", () => {
		const html = renderToStaticMarkup(
			<QuotaHoverCard a={{ id: "kiro", state: "ok", used: 42, details: [
				{ label: "5h", value: "42% used" },
				{ label: "Credits", value: "21 of 50 credits" }
			] }} />
		);
		expect(html).not.toContain("Credits remaining");
	});

	test("groups Antigravity rows under model-family headers", () => {
		const html = renderToStaticMarkup(
			<QuotaHoverCard
				a={{
					id: "antigravity",
					state: "ok",
					used: 100,
					groups: [
						{ name: "Gemini Models", windows: [{ label: "week", used: 46 }, { label: "5h", used: 0 }] },
						{
							name: "Claude and GPT models",
							windows: [{ label: "week", used: 46 }, { label: "5h", used: 0 }]
						},
						{ name: "Gemini 4 Argon", windows: [{ label: "week", used: 29 }] }
					],
					details: [
						{ label: "Gemini Models / Week", value: "46% used" },
						{ label: "Gemini Models / 5h", value: "0% used" },
						{ label: "Claude and GPT models / Week", value: "46% used" },
						{ label: "Claude and GPT models / 5h", value: "0% used" },
						{ label: "Gemini 4 Argon / Week", value: "29% used" }
					]
				}}
			/>
		);
		expect(html).toContain("qh-rows is-grouped");
		expect(html).toContain(">Gemini Models<");
		expect(html).toContain(">Claude and GPT models<");
		expect(html).toContain(">Gemini 4 Argon<");
		expect(html).toContain(">Weekly<");
		expect(html).toContain(">5-hour<");
		expect(html).not.toContain("Gemini Models / Week");
	});
});

describe("QuotaRingMark", () => {
	const dual: QuotaAgent = {
		id: "codex",
		state: "ok",
		used: 30,
		windows: [
			{ label: "5h", used: 30 },
			{ label: "week", used: 60 }
		]
	};
	const count = (html: string, cls: string) => (html.match(new RegExp(`class="${cls}[ "]`, "g")) ?? []).length;
	const paths = (html: string, cls: string) =>
		[...html.matchAll(new RegExp(`<path[^>]*class="${cls}"[^>]*>`, "g"))].map(
			(m) => /d="([^"]+)"/.exec(m[0])?.[1] ?? ""
		);
	// Central angle between a path's move point and its arc end point.
	const sweep = (d: string) => {
		const n = (d.match(/-?\d+(?:\.\d+)?/g) ?? []).map(Number);
		const angle = (x: number, y: number) => (Math.atan2(y - 14, x - 14) * 180) / Math.PI;
		return (angle(n[7], n[8]) - angle(n[0], n[1]) + 360) % 360;
	};

	test("the notch keeps both arcs on one 12px circle", () => {
		const html = renderToStaticMarkup(<QuotaRingMark a={dual} />);
		expect(count(html, "qs-ring-track")).toBe(2);
		expect(count(html, "qs-ring-fill")).toBe(2);
		const arcPaths = paths(html, "qs-ring-track");
		expect(arcPaths).toHaveLength(2);
		for (const d of arcPaths) expect(d).toContain("A 12 12 0");
	});

	test("the upper arc is short and the lower arc is long", () => {
		const [upper, lower] = paths(renderToStaticMarkup(<QuotaRingMark a={dual} />), "qs-ring-track").map(sweep);
		expect(upper).toBeCloseTo(94, 0);
		expect(lower).toBeCloseTo(220, 0);
		expect(upper).toBeLessThan(lower);
	});

	test("the short window leaves its remaining headroom on the upper arc", () => {
		const html = renderToStaticMarkup(<QuotaRingMark a={dual} />);
		expect(html).toMatch(/class="qs-ring-fill qs-ring-upper"[^>]*stroke-dasharray="70 100"/);
		expect(html).toMatch(/class="qs-ring-fill qs-ring-lower"[^>]*stroke-dasharray="40 100"/);
	});

	test("an ongoing fill uses a dash cycle longer than the arc, so it cannot repeat", () => {
		const html = renderToStaticMarkup(<QuotaRingMark a={dual} />);
		const cycles = [...html.matchAll(/qs-ring-fill [^"]*"[^>]*stroke-dasharray="([^"]+)"/g)].map(
			(match) => match[1].split(" ").map(Number)
		);
		expect(cycles).toHaveLength(2);
		for (const [dash, gap] of cycles) {
			expect(dash).toBeLessThan(100);
			expect(gap).toBeGreaterThanOrEqual(100);
			expect(dash + gap).toBeGreaterThan(100);
		}
	});

	test("a fully used arc leaves no headroom, so only tracks paint", () => {
		const html = renderToStaticMarkup(
			<QuotaRingMark
				a={{
					id: "codex",
					state: "ok",
					used: 100,
					windows: [{ label: "5h", used: 100 }, { label: "week", used: 100 }]
				}}
			/>
		);
		expect(count(html, "qs-ring-track")).toBe(2);
		expect(count(html, "qs-ring-fill")).toBe(0);
	});

	test("ring colour still grades consumption, not headroom", () => {
		const html = renderToStaticMarkup(
			<QuotaRingMark
				a={{
					id: "codex",
					state: "ok",
					used: 95,
					windows: [{ label: "5h", used: 95 }]
				}}
			/>
		);
		expect(html).toMatch(/class="qs-ring-fill qs-ring-upper"[^>]*data-band="red"/);
		expect(html).toMatch(/class="qs-ring-fill qs-ring-upper"[^>]*stroke-dasharray="5 100"/);
	});

	test("zero usage fills both arcs; waiting draws only tracks", () => {
		const zero = renderToStaticMarkup(
			<QuotaRingMark
				a={{
					id: "codex",
					state: "ok",
					used: 0,
					windows: [{ label: "5h", used: 0 }, { label: "week", used: 0 }]
				}}
			/>
		);
		expect(count(zero, "qs-ring-track")).toBe(2);
		expect(count(zero, "qs-ring-fill")).toBe(2);
		expect(zero.match(/stroke-dasharray="100 100"/g)).toHaveLength(2);
		const waiting = renderToStaticMarkup(<QuotaRingMark a={{ id: "kiro", state: "waiting" }} />);
		expect(count(waiting, "qs-ring-track")).toBe(2);
		expect(count(waiting, "qs-ring-fill")).toBe(0);
	});

	test("taskbar arc targets span both tracks even at true zero", () => {
		const zero = renderToStaticMarkup(
			<QuotaRingMark
				a={{
					id: "codex",
					state: "ok",
					used: 0,
					windows: [{ label: "5h", used: 0 }, { label: "week", used: 0 }]
				}}
				arcHover={{ onEnter: noop, active: "upper", testIdPrefix: "taskbar-arc-codex" }}
			/>
		);
		expect(zero).toContain('data-testid="taskbar-arc-codex-upper"');
		expect(zero).toContain('data-testid="taskbar-arc-codex-lower"');
		expect(zero).toContain('data-hot="upper"');
		expect(count(zero, "qs-ring-hit")).toBe(2);
		// The hit strokes ride just outside/inside the painted circle and stop
		// short of each other, so the visible 12px arcs are untouched.
		const tracks = paths(zero, "qs-ring-track");
		expect(tracks).toHaveLength(2);
		for (const d of tracks) expect(d).toContain("A 12 12 0");
		const hits = paths(zero, "qs-ring-hit");
		expect(hits).toHaveLength(2);
		expect(hits.some((d) => d.includes("A 13 13 0"))).toBe(true);
		expect(hits.some((d) => d.includes("A 11 11 0"))).toBe(true);
	});

	test("a plain notch ring has no pointer targets", () => {
		const html = renderToStaticMarkup(<QuotaRingMark a={dual} />);
		expect(html).not.toContain("qs-ring-hit");
		expect(html).not.toContain("taskbar-arc-");
	});
});

describe("QuotaArcCard", () => {
	const resetAt = new Date(Date.now() + 4 * 3600_000).toISOString();

	test("shows the Usage heading and draws only the hovered window from its actual reading", () => {
		const html = renderToStaticMarkup(
			<QuotaArcCard
				a={{
					id: "codex",
					state: "ok",
					used: 20,
					windows: [{ label: "5h", used: 20 }, { label: "week", used: 80 }]
				}}
				arc={{ label: "Session", used: 20, resetAt }}
			/>
		);
		expect((html.match(/class="qh-row"/g) ?? []).length).toBe(1);
		expect(html).toContain('data-testid="quota-arc-card"');
		expect(html).toContain(">Usage<");
		expect(html).toContain('class="qh-heading"');
		expect(html).toContain(">5-hour<");
		expect(html).toContain("<span>80%</span><small> left</small>");
		expect(html).not.toContain("qh-used");
		expect(html).not.toContain(">Weekly<");
		expect(html).toContain("qh-reset-chip");
		expect(html).not.toContain("qh-pace-marker");
		expect(html).toMatch(/aria-label="5-hour: 80% left, 20% used"/);
		expect(html).toContain('aria-label="Codex 5-hour usage"');
		expect(html).toContain('data-window="Session"');
	});

	test("keeps a Day window named Day and shows stale state", () => {
		const html = renderToStaticMarkup(
			<QuotaArcCard
				a={{
					id: "devin",
					state: "stale",
					used: 56,
					lastGoodAt: new Date(Date.now() - 120_000).toISOString(),
					err: "Latest check failed"
				}}
				arc={{ label: "Day", used: 56 }}
			/>
		);
		expect(html).toContain(">Day<");
		expect(html).not.toContain(">5-hour<");
		expect(html).toContain("<span>44%</span><small> left</small>");
		expect(html).toContain("qh-stale");
		expect(html).toContain("Stale");
		expect(html).toContain("Latest check failed");
	});

	test("omits the reset chip when the arc has no unambiguous reset", () => {
		const html = renderToStaticMarkup(
			<QuotaArcCard a={{ id: "codex", state: "ok", used: 20 }} arc={{ label: "Weekly", used: 80 }} />
		);
		expect(html).toContain(">Weekly<");
		expect(html).not.toContain("qh-reset-chip");
	});
});

describe("QuotaChip", () => {
	const chip = (a: QuotaAgent) =>
		renderToStaticMarkup(
			<QuotaChip a={a}>
				<i />
			</QuotaChip>
		);

	test("the meter fills to the headline value in its band colour", () => {
		const html = chip({ id: "qoder", state: "ok", used: 100 });
		expect(html).toContain("--quota-fill:100%");
		expect(html).toContain("--quota-color:#FF453A");
		expect(html).toContain(">100<");
	});

	test("the number stays true past the cap while the fill stops at full", () => {
		const html = chip({ id: "opendesign", state: "ok", used: 104.4 });
		expect(html).toContain("--quota-fill:100%");
		expect(html).toContain(">104<");
	});

	test("a waiting or failed agent shows a dash and no meter, never zero", () => {
		for (const state of ["waiting", "failed"] as const) {
			const html = chip({ id: "claude", state });
			expect(html).toContain("—");
			expect(html).not.toContain("--quota-fill");
			expect(html).not.toContain(">0<");
		}
	});

	test("a stale reading keeps its last good value and says so", () => {
		const html = chip({ id: "codex", state: "stale", used: 76 });
		expect(html).toContain('data-state="stale"');
		expect(html).toContain("--quota-fill:76%");
	});
});
