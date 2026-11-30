// Chooses how much of each agent the MyFinder bar strip shows. MyFinder's own
// menu grows and shrinks with the foreground app, and Bloom's strip must
// never cover it, so the strip gives up detail in steps as the free width
// between the menu and the clock falls.
import { band, type QuotaAgent } from "./protocol";
import { agentRings } from "./quotaView";

/** Widest first. Each later stage drops something the earlier one shows. */
export type StripStage = "full" | "value" | "hot" | "marks" | "top" | "dot";

export interface StripFit {
	stage: StripStage;
	/** The agents drawn, in their snapshot order. */
	shown: QuotaAgent[];
	/** Agents folded into the "+N" segment. */
	hidden: number;
}

/** The headline percent, or undefined while the agent has no reading. */
export function stripHeadline(a: QuotaAgent): number | undefined {
	return (a.state === "ok" || a.state === "stale") && typeof a.used === "number"
		? Math.round(a.used)
		: undefined;
}

/** The other window's percent when the agent reports two of them. */
export function stripSecond(a: QuotaAgent): number | undefined {
	const { inner, outer } = agentRings(a);
	return inner === undefined || outer === undefined
		? undefined
		: Math.round(Math.min(inner, outer));
}

/** An agent at or above the amber band keeps its number in the "hot" stage. */
export function stripShowsValue(a: QuotaAgent, stage: StripStage): boolean {
	if (stage === "full" || stage === "value") return true;
	const used = stripHeadline(a);
	return stage === "hot" && used !== undefined && band(used) !== "green";
}

// These widths mirror `.quota-housing` in myfinder.css: a 20px ring with 5px
// either side, 12px digits and an 11px second number. An estimate a few pixels
// off is harmless, because the caller keeps a 16px gap to the menu.
const SEGMENT = 30;
/** The taskbar strip draws each mark as a 42px target, not the compact
 *  MyFinder segment, so its fit needs the same base width its CSS enforces.
 *  42 × 44 still clears the 44px-tall touch target and keeps eight marks plus
 *  the three hover controls inside a narrow taskbar flank. */
export const TASKBAR_SEGMENT = 42;
const HOUSING_PAD = 6;
const digits = (n: number | undefined, each: number) => (n === undefined ? 1 : String(n).length) * each;

// The taskbar appends " used" to each visible value; MyFinder does not. Keep
// the note's width here so the taskbar's fit and its painted content agree.
export const TASKBAR_VALUE_NOTE_WIDTH = 24;
/** Width reserved inside `taskbarBox` so one hovered logo expands inline
 *  with its name, 5h, and weekly limits without shifting the outer window. */
export const TASKBAR_EXPAND_RESERVE = 128;

function segmentWidth(
	a: QuotaAgent,
	stage: StripStage,
	valueNote: number,
	segment: number
): number {
	let width = segment;
	const headline = stripHeadline(a);
	if (stripShowsValue(a, stage)) {
		width += 4 + digits(headline, 7.5) + 9;
		// Only a painted percentage carries the taskbar's "used" note.
		if (headline !== undefined) width += valueNote;
	}
	if (stage === "full" && stripSecond(a) !== undefined) width += 4 + digits(stripSecond(a), 6.5);
	return width;
}

/** Width of the housing for `agents` at `stage`, in CSS pixels. */
export function housingWidth(
	agents: QuotaAgent[],
	stage: StripStage,
	valueNote = 0,
	segment = SEGMENT
): number {
	return HOUSING_PAD + agents.reduce((sum, a) => sum + segmentWidth(a, stage, valueNote, segment), 0);
}

const DOT_WIDTH = 22;
/** The "+N folded" segment. Both the fit and the painted CSS reserve it. */
export const MORE_WIDTH = 30;

/** The widest stage whose housing fits in `room` CSS pixels. */
export function fitQuotaStrip(
	agents: QuotaAgent[],
	room: number,
	valueNote = 0,
	segment = SEGMENT
): StripFit {
	for (const stage of ["full", "value", "hot", "marks"] as const) {
		if (housingWidth(agents, stage, valueNote, segment) <= room) {
			return { stage, shown: agents, hidden: 0 };
		}
	}
	// The fullest agents stay: the strip exists to warn, and a full agent
	// folded into "+N" would defeat that.
	const byUsage = agents
		.map((a, index) => ({ a, index, used: stripHeadline(a) ?? -1 }))
		.sort((x, y) => y.used - x.used || x.index - y.index);
	for (let keep = agents.length - 1; keep >= 1; keep--) {
		const kept = new Set(byUsage.slice(0, keep).map((entry) => entry.a.id));
		const shown = agents.filter((a) => kept.has(a.id));
		if (housingWidth(shown, "marks", 0, segment) + MORE_WIDTH <= room) {
			return { stage: "top", shown, hidden: agents.length - keep };
		}
	}
	return { stage: "dot", shown: [], hidden: agents.length };
}

/** Taskbar strip shows bare ring marks at rest; overflow folds lowest-usage
 *  agents into `+N` (`top`) or falls back to a single status dot. */
export function fitTaskbarMarks(
	agents: QuotaAgent[],
	room: number,
	segment = TASKBAR_SEGMENT
): StripFit {
	if (housingWidth(agents, "marks", 0, segment) <= room) {
		return { stage: "marks", shown: agents, hidden: 0 };
	}
	const byUsage = agents
		.map((a, index) => ({ a, index, used: stripHeadline(a) ?? -1 }))
		.sort((x, y) => y.used - x.used || x.index - y.index);
	for (let keep = agents.length - 1; keep >= 1; keep--) {
		const kept = new Set(byUsage.slice(0, keep).map((entry) => entry.a.id));
		const shown = agents.filter((a) => kept.has(a.id));
		if (housingWidth(shown, "marks", 0, segment) + MORE_WIDTH <= room) {
			return { stage: "top", shown, hidden: agents.length - keep };
		}
	}
	return { stage: "dot", shown: [], hidden: agents.length };
}

/** The band of the fullest agent: the colour of the single dot. */
export function worstBand(agents: QuotaAgent[]): ReturnType<typeof band> | undefined {
	const used = agents.map(stripHeadline).filter((n): n is number => n !== undefined);
	return used.length === 0 ? undefined : band(Math.max(...used));
}

export const STRIP_DOT_WIDTH = DOT_WIDTH;
