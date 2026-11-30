import { describe, expect, test } from "bun:test";
import type { QuotaAgent } from "./protocol";
import {
	agentArcs,
	anyBusy,
	arcMetricRow,
	basis,
	defaultSelection,
	detailLines,
	nextAgent,
	taskbarInlineLimits
} from "./quotaView";

// Mirrors widget/seam.go seamBasis, widget/seam_test.go and
// widget/reset_test.go; each expectation is a literal from the Go port.
const agent = (over: Partial<QuotaAgent>): QuotaAgent => ({
	id: "devin",
	state: "ok",
	...over
});

const NOW = new Date("2026-10-23T00:00:00Z");

describe("basis", () => {
	test("state labels", () => {
		expect(basis(agent({ state: "waiting" }))).toBe("Checking…");
		expect(basis(agent({ state: "failed" }))).toBe("Unavailable");
		expect(basis(agent({ state: "stale" }))).toBe("Stale");
	});

	test("a 5h window gives 5h, including inside groups", () => {
		expect(basis(agent({ windows: [{ label: "5h", used: 19 }] }))).toBe("5h");
		expect(
			basis(
				agent({
					groups: [{ name: "Gemini", windows: [{ label: "5h", used: 0 }] }]
				})
			)
		).toBe("5h");
	});

	test("Unlimited summary gives Unlimited", () => {
		expect(basis(agent({ summary: "Unlimited" }))).toBe("Unlimited");
		expect(basis(agent({ summary: "unlimited" }))).toBe("Unlimited");
	});

	test("groups give Models", () => {
		expect(
			basis(agent({ groups: [{ name: "Gemini", windows: [] }] }))
		).toBe("Models");
	});

	test("the fullest window gives its name", () => {
		expect(
			basis(
				agent({
					windows: [
						{ label: "week", used: 28 },
						{ label: "day", used: 56 }
					]
				})
			)
		).toBe("Day");
	});

	test("per-agent fallbacks", () => {
		expect(basis(agent({ id: "kiro" }))).toBe("Credits");
		expect(basis(agent({ id: "opendesign" }))).toBe("Usage");
		expect(basis(agent({ id: "grokbot" }))).toBe("Week");
		expect(basis(agent({ id: "copilot" }))).toBe("Premium");
		expect(basis(agent({ id: "qoder" }))).toBe("Credits");
		expect(basis(agent({ id: "devin" }))).toBe("Usage");
		expect(basis(agent({ id: "claude" }))).toBe("Usage");
	});
});

describe("detailLines", () => {
	// The photo fixture: devin 56% Day + 28% Week on a Pro plan.
	const devin = agent({
		used: 56,
		plan: "Pro",
		details: [
			{ label: "Day", value: "56% used", resetAt: "2026-10-23T06:18:00Z" },
			{ label: "Week", value: "28% used", resetAt: "2026-10-25T06:18:00Z" }
		]
	});

	test("countdown rows join label, value and reset", () => {
		expect(detailLines(devin, NOW, false)).toEqual([
			"Day · 56% · resets in 6h 18m",
			"Week · 28% · resets in 2d 6h"
		]);
	});

	test("clock rows use the wall clock", () => {
		const clock = new Date("2026-10-23T06:18:00Z").toLocaleTimeString([], {
			hour: "numeric",
			minute: "2-digit"
		});
		expect(detailLines(devin, NOW, true)[0]).toBe(
			`Day · 56% · resets ${clock}`
		);
	});

	test("a past reset reads resets now, never negative", () => {
		const a = agent({
			details: [
				{ label: "5h", value: "19% used", resetAt: "2026-10-22T23:00:00Z" }
			]
		});
		expect(detailLines(a, NOW, false)).toEqual(["5h · 19% · resets now"]);
	});

	test("resetText stands in when there is no resetAt", () => {
		const a = agent({
			details: [{ label: "ACU", value: "0 used", resetText: "Nov 1" }]
		});
		expect(detailLines(a, NOW, false)).toEqual(["ACU · 0 · resets Nov 1"]);
	});

	// Go only gives a 5h-window reset a display row when the state is OK
	// (main.go buildView), so a stale agent's reset5h must not win over
	// the resetLabel the last good reading still carries.
	test("a stale agent keeps its resetLabel, not the 5h instant", () => {
		const a = agent({
			state: "stale",
			used: 71,
			reset5h: "2026-10-23T01:30:00Z",
			resetLabel: "28 Oct"
		});
		expect(detailLines(a, NOW, false)).toEqual(["Stale · 71% · resets 28 Oct"]);
	});

	test("a stale window row without resetLabel shows metrics only", () => {
		const a = agent({
			state: "stale",
			windows: [{ label: "week", used: 38 }],
			reset5h: "2026-10-23T01:30:00Z"
		});
		expect(detailLines(a, NOW, false)).toEqual(["Week · 38%"]);
	});

	test("waiting reads Checking usage", () => {
		expect(detailLines(agent({ state: "waiting" }), NOW, false)).toEqual([
			"Checking usage…"
		]);
	});

	test("failed surfaces the error, then the detail", () => {
		expect(
			detailLines(agent({ state: "failed", err: "Sign-in expired" }), NOW, false)
		).toEqual(["Sign-in expired"]);
		expect(
			detailLines(
				agent({ state: "failed", detail: "no credentials" }),
				NOW,
				false
			)
		).toEqual(["no credentials"]);
	});
});

describe("agentArcs", () => {
	const sessionReset = "2026-10-23T04:00:00Z";
	const weekReset = "2026-10-28T06:00:00Z";
	const dayReset = "2026-10-23T06:18:00Z";

	test("5h and week become Session and Weekly with the reader's own resets", () => {
		const arcs = agentArcs(
			agent({
				used: 10,
				windows: [
					{ label: "5h", used: 20 },
					{ label: "week", used: 80 }
				],
				reset5h: sessionReset,
				details: [{ label: "Week", value: "80% used", resetAt: weekReset }]
			})
		);
		expect(arcs.inner).toBe(20);
		expect(arcs.outer).toBe(80);
		expect(arcs.upper).toEqual({ label: "Session", used: 20, resetAt: sessionReset });
		expect(arcs.lower).toEqual({ label: "Weekly", used: 80, resetAt: weekReset });
	});

	test("a day window keeps its Day label and only the week arc is Weekly", () => {
		const arcs = agentArcs(
			agent({
				used: 56,
				windows: [
					{ label: "week", used: 28 },
					{ label: "day", used: 56 }
				],
				details: [
					{ label: "Day", value: "56% used", resetAt: dayReset },
					{ label: "Week", value: "28% used", resetAt: weekReset }
				]
			})
		);
		expect(arcs.upper).toEqual({ label: "Day", used: 56, resetAt: dayReset });
		expect(arcs.lower).toEqual({ label: "Weekly", used: 28, resetAt: weekReset });
	});

	test("pooled groups keep the fullest 5h and week but drop conflicting resets", () => {
		const arcs = agentArcs(
			agent({
				used: 100,
				groups: [
					{
						name: "Gemini Models",
						windows: [
							{ label: "week", used: 46 },
							{ label: "5h", used: 0 }
						]
					},
					{
						name: "Claude and GPT models",
						windows: [
							{ label: "week", used: 100 },
							{ label: "5h", used: 20 }
						]
					}
				],
				details: [
					{ label: "Gemini Models / Week", value: "46% used", resetAt: weekReset },
					{
						label: "Claude and GPT models / Week",
						value: "100% used",
						resetAt: "2026-10-29T06:00:00Z"
					}
				]
			})
		);
		expect(arcs.upper).toEqual({ label: "Session", used: 20, resetAt: undefined });
		expect(arcs.lower).toEqual({ label: "Weekly", used: 100, resetAt: undefined });
	});

	test("two group details that agree keep their one reset", () => {
		const arcs = agentArcs(
			agent({
				groups: [
					{ name: "A", windows: [{ label: "5h", used: 0 }, { label: "week", used: 46 }] },
					{ name: "B", windows: [{ label: "5h", used: 0 }, { label: "week", used: 46 }] }
				],
				details: [
					{ label: "A / Week", value: "46% used", resetAt: weekReset },
					{ label: "B / Week", value: "46% used", resetAt: weekReset }
				]
			})
		);
		expect(arcs.lower?.resetAt).toBe(weekReset);
	});

	test("one reset cannot stand for several pooled group windows", () => {
		const arcs = agentArcs(
			agent({
				groups: [
					{ name: "A", windows: [{ label: "5h", used: 0 }, { label: "week", used: 46 }] },
					{ name: "B", windows: [{ label: "5h", used: 0 }, { label: "week", used: 46 }] }
				],
				details: [{ label: "A / Week", value: "46% used", resetAt: weekReset }]
			})
		);
		expect(arcs.lower?.resetAt).toBeUndefined();
	});

	test("the mixed fallback paints values without claiming a session or week label", () => {
		const monthly = agentArcs(
			agent({
				used: 56,
				windows: [
					{ label: "week", used: 28 },
					{ label: "month", used: 56 }
				]
			})
		);
		expect(monthly.inner).toBe(56);
		expect(monthly.outer).toBe(28);
		expect(monthly.upper).toBeUndefined();
		expect(monthly.lower).toBeUndefined();

		const detailsOnly = agentArcs(
			agent({
				used: 72,
				details: [
					{ label: "Plan credits", value: "72% used" },
					{ label: "Add-on credits", value: "4% used" }
				]
			})
		);
		expect(detailsOnly.inner).toBe(72);
		expect(detailsOnly.outer).toBe(4);
		expect(detailsOnly.upper).toBeUndefined();
		expect(detailsOnly.lower).toBeUndefined();
	});

	test("a lone percentage stays on the upper track with no window claim", () => {
		const arcs = agentArcs(agent({ used: 63 }));
		expect(arcs.inner).toBe(63);
		expect(arcs.outer).toBeUndefined();
		expect(arcs.upper).toBeUndefined();
		expect(arcs.lower).toBeUndefined();
	});

	test("true zero windows still keep both labels", () => {
		const arcs = agentArcs(
			agent({
				used: 0,
				windows: [
					{ label: "5h", used: 0 },
					{ label: "week", used: 0 }
				]
			})
		);
		expect(arcs.upper).toEqual({ label: "Session", used: 0, resetAt: undefined });
		expect(arcs.lower).toEqual({ label: "Weekly", used: 0, resetAt: undefined });
	});

	test("waiting and failed agents have no arc targets", () => {
		for (const state of ["waiting", "failed"] as const) {
			expect(agentArcs(agent({ state }))).toEqual({
				inner: undefined,
				outer: undefined
			});
		}
	});
});

describe("arcMetricRow", () => {
	test("formats the one window with the same reset sentence as the panel", () => {
		const row = arcMetricRow(
			{ label: "Weekly", used: 28, resetAt: "2026-10-25T06:18:00Z" },
			NOW
		);
		expect(row).toMatchObject({
			label: "Weekly",
			used: 28,
			value: "28%",
			reset: "resets in 2d 6h"
		});
		expect(row.resetClock).toBeDefined();
	});

	test("starts from the reading and caps paint values at 100", () => {
		expect(arcMetricRow({ label: "Session", used: 0 }, NOW)).toMatchObject({
			used: 0,
			value: "0%"
		});
		expect(arcMetricRow({ label: "Session", used: 104.4 }, NOW)).toMatchObject({
			used: 100,
			value: "100%"
		});
	});
});

describe("anyBusy", () => {
	test("true when any reading is busy", () => {
		expect(anyBusy([agent({ busy: true })])).toBe(true);
		expect(anyBusy([agent({ busy: false }), agent({})])).toBe(false);
	});
});

describe("defaultSelection", () => {
	test("picks the first urgent agent", () => {
		const readings = [
			agent({ id: "claude", used: 10 }),
			agent({ id: "codex", used: 95 })
		];
		expect(defaultSelection(readings)).toBe("codex");
	});

	test("picks the first failed agent when nothing is urgent", () => {
		const readings = [
			agent({ id: "claude", used: 10 }),
			agent({ id: "devin", state: "failed", err: "Sign-in expired" })
		];
		expect(defaultSelection(readings)).toBe("devin");
	});

	test("falls back to the first agent, then undefined for empty", () => {
		expect(defaultSelection([agent({ id: "kiro" })])).toBe("kiro");
		expect(defaultSelection([])).toBeUndefined();
	});
});

describe("nextAgent", () => {
	const row = (id: string, state: QuotaAgent["state"] = "ok"): QuotaAgent => ({
		id,
		state
	});

	test("wraps to the first after the last", () => {
		const readings = [row("claude"), row("codex"), row("opendesign", "failed")];
		expect(nextAgent(readings, "claude")).toBe("codex");
		expect(nextAgent(readings, "opendesign")).toBe("claude");
	});

	test("a single agent stays put, and an empty list is undefined", () => {
		expect(nextAgent([row("codex")], "codex")).toBe("codex");
		expect(nextAgent([])).toBeUndefined();
	});
});

describe("taskbarInlineLimits", () => {
	test("reports both 5h and Wk for dual-pool agents", () => {
		expect(
			taskbarInlineLimits(
				agent({
					id: "codex",
					used: 100,
					windows: [
						{ label: "5h", used: 100 },
						{ label: "week", used: 18 }
					]
				})
			)
		).toEqual({
			status: "ok",
			items: [
				{ label: "5h", used: 100 },
				{ label: "Wk", used: 18 }
			]
		});
	});

	test("reports Day and Wk when day+week exist", () => {
		expect(
			taskbarInlineLimits(
				agent({
					id: "devin",
					used: 12,
					windows: [
						{ label: "day", used: 12 },
						{ label: "week", used: 44 }
					]
				})
			)
		).toEqual({
			status: "ok",
			items: [
				{ label: "Day", used: 12 },
				{ label: "Wk", used: 44 }
			]
		});
	});

	test("reports week-only agents such as Grok Bot", () => {
		expect(
			taskbarInlineLimits(
				agent({
					id: "grokbot",
					used: 27,
					windows: [{ label: "week", used: 27 }]
				})
			)
		).toEqual({
			status: "ok",
			items: [{ label: "Wk", used: 27 }]
		});
	});

	test("aggregates grouped Antigravity pools for 5h and Wk", () => {
		expect(
			taskbarInlineLimits(
				agent({
					id: "antigravity",
					used: 40,
					groups: [
						{
							name: "Claude",
							windows: [
								{ label: "5h", used: 10 },
								{ label: "week", used: 25 }
							]
						},
						{
							name: "Gemini",
							windows: [
								{ label: "5h", used: 40 },
								{ label: "week", used: 15 }
							]
						}
					]
				})
			)
		).toEqual({
			status: "ok",
			items: [
				{ label: "5h", used: 40 },
				{ label: "Wk", used: 25 }
			]
		});
	});

	test("handles Unlimited, waiting, and failed states", () => {
		expect(
			taskbarInlineLimits(agent({ id: "copilot", used: 0, detail: "Unlimited" }))
		).toEqual({ status: "ok", text: "Unlimited" });
		expect(taskbarInlineLimits({ id: "kiro", state: "waiting" })).toEqual({
			status: "waiting",
			text: "Checking…"
		});
		expect(
			taskbarInlineLimits({ id: "qoder", state: "failed", err: "Auth expired" })
		).toEqual({ status: "failed", text: "Unavailable" });
	});
});
