import { describe, expect, test } from "bun:test";
import type { QuotaAgent } from "./protocol";
import {
	fitQuotaStrip,
	fitTaskbarMarks,
	housingWidth,
	stripSecond,
	TASKBAR_SEGMENT,
	TASKBAR_VALUE_NOTE_WIDTH,
	worstBand
} from "./stripFit";

const agent = (id: string, used: number, week?: number): QuotaAgent => ({
	id,
	state: "ok",
	used,
	windows:
		week === undefined
			? undefined
			: [
					{ label: "5h", used },
					{ label: "week", used: week }
				]
});

const seven = [
	agent("claude", 26, 3),
	agent("codex", 64, 12),
	agent("opendesign", 0),
	agent("antigravity", 100),
	agent("grokbot", 9),
	agent("commandcode", 59, 20),
	agent("qoder", 100)
];

describe("fitQuotaStrip", () => {
	test("gives up detail in order as the room falls", () => {
		const stages = [1000, 420, 300, 220, 120, 20].map((room) => fitQuotaStrip(seven, room).stage);
		expect(stages).toEqual(["full", "value", "hot", "marks", "top", "dot"]);
	});

	test("every chosen stage fits the room it was given", () => {
		for (let room = 0; room <= 700; room += 7) {
			const fit = fitQuotaStrip(seven, room);
			if (fit.stage === "dot") continue;
			const more = fit.hidden > 0 ? 30 : 0;
			expect(housingWidth(fit.shown, fit.stage === "top" ? "marks" : fit.stage) + more).toBeLessThanOrEqual(room);
		}
	});

	test("the fullest agents stay when some are folded into +N", () => {
		const fit = fitQuotaStrip(seven, 100);
		expect(fit.stage).toBe("top");
		expect(fit.shown.map((a) => a.id)).toEqual(["antigravity", "qoder"]);
		expect(fit.hidden).toBe(5);
	});

	test("unbounded room shows everything", () => {
		expect(fitQuotaStrip(seven, Infinity)).toEqual({ stage: "full", shown: seven, hidden: 0 });
	});

	test("the taskbar fit uses its 42px marks, not the compact MyFinder segment", () => {
		const room = 42 * seven.length + 6;
		expect(housingWidth(seven, "marks", 0, TASKBAR_SEGMENT)).toBe(room);
		const fit = fitQuotaStrip(seven, room, TASKBAR_VALUE_NOTE_WIDTH, TASKBAR_SEGMENT);
		expect(fit.stage).toBe("marks");
		expect(fit.shown).toHaveLength(7);
		// One pixel less cannot hold seven 42px marks, so one folds into +N.
		const tight = fitQuotaStrip(seven, room - 1, TASKBAR_VALUE_NOTE_WIDTH, TASKBAR_SEGMENT);
		expect(tight.stage).toBe("top");
		expect(tight.shown).toHaveLength(6);
		expect(tight.hidden).toBe(1);
	});

	test("a taskbar value note widens shown values and drops a stage sooner", () => {
		const one = [agent("claude", 95)];
		const bare = housingWidth(one, "full");
		expect(housingWidth(one, "full", TASKBAR_VALUE_NOTE_WIDTH)).toBe(
			bare + TASKBAR_VALUE_NOTE_WIDTH
		);
		// A marks-only stage has no value, so the note must not reserve width.
		expect(housingWidth(one, "marks", TASKBAR_VALUE_NOTE_WIDTH)).toBe(housingWidth(one, "marks"));
		// An agent with no numeric value paints no percentage, so no note either.
		const failed = [{ id: "claude", state: "failed" } as QuotaAgent];
		expect(housingWidth(failed, "full", TASKBAR_VALUE_NOTE_WIDTH)).toBe(housingWidth(failed, "full"));
		expect(fitQuotaStrip(one, bare).stage).toBe("full");
		expect(fitQuotaStrip(one, bare, TASKBAR_VALUE_NOTE_WIDTH).stage).toBe("marks");
	});
});

test("the second number is the lower of two windows", () => {
	expect(stripSecond(seven[0])).toBe(3);
	expect(stripSecond(seven[2])).toBeUndefined();
});

test("the dot takes the band of the fullest agent", () => {
	expect(worstBand(seven)).toBe("red");
	expect(worstBand([agent("claude", 26)])).toBe("green");
	expect(worstBand([{ id: "claude", state: "failed" }])).toBeUndefined();
});

describe("fitTaskbarMarks", () => {
	test("keeps marks stage when all fit and folds lowest-usage into +N when tight", () => {
		const room = housingWidth(seven, "marks", 0, TASKBAR_SEGMENT);
		expect(fitTaskbarMarks(seven, room)).toEqual({ stage: "marks", shown: seven, hidden: 0 });
		const folded = fitTaskbarMarks(seven, room - 1);
		expect(folded.stage).toBe("top");
		expect(folded.shown).toHaveLength(6);
		expect(folded.hidden).toBe(1);
		expect(fitTaskbarMarks(seven, 40)).toEqual({ stage: "dot", shown: [], hidden: 7 });
	});
});
