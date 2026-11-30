import { describe, expect, test } from "bun:test";
import {
	clipToWindow,
	nextRegion,
	notchPillBox,
	padRect,
	type RegionRect,
	type RegionState
} from "./windowRegion";

const empty = (): RegionState => ({ key: "", current: [], held: [] });

const rect = (x: number, y: number, width: number, height: number): RegionRect => ({
	x,
	y,
	width,
	height
});

describe("padRect", () => {
	test("grows the box by the pad on all four sides", () => {
		expect(padRect(rect(100, 10, 20, 30), 5)).toEqual(rect(95, 5, 30, 40));
	});

	test("a zero pad returns the same box", () => {
		expect(padRect(rect(1, 2, 3, 4), 0)).toEqual(rect(1, 2, 3, 4));
	});
});

describe("clipToWindow", () => {
	test("rounds outwards and clamps to the window", () => {
		// Floor on the top-left, ceil on the bottom-right, so nothing drawn
		// at a fractional edge is clipped.
		expect(clipToWindow(rect(10.4, -2.2, 20.4, 11.6), 100, 50)).toEqual(
			rect(10, 0, 21, 10)
		);
	});

	test("keeps the part that is inside", () => {
		expect(clipToWindow(rect(-5, 0, 10, 5), 100, 50)).toEqual(rect(0, 0, 5, 5));
	});

	test("null when nothing of it is inside the window", () => {
		expect(clipToWindow(rect(0, 60, 10, 5), 100, 50)).toBe(null);
	});
});

describe("notchPillBox", () => {
	test("centers the pill and pads its shadow in window pixels", () => {
		// The pill hangs from the top edge: y is the scaled target, the pad
		// spreads both sides horizontally but only downward vertically.
		expect(notchPillBox(1000, 2, 5, 100, 40, 3)).toEqual(
			rect(394, 10, 212, 86)
		);
	});

	test("keeps fractional edges for the backend to round outwards", () => {
		expect(notchPillBox(901, 1.5, 0, 60, 20, 2)).toEqual(
			rect(402.5, 0, 96, 33)
		);
	});

	test("a hidden target above the window leaves no clickable box", () => {
		const box = notchPillBox(1000, 1, -100, 30, 44, 24);
		expect(box.y).toBe(-100);
		expect(clipToWindow(box, 1000, 800)).toBe(null);
	});
});

describe("nextRegion", () => {
	test("the first region sends at once", () => {
		const a = rect(0, 0, 100, 20);
		const next = nextRegion(empty(), [a], 1000, 700);
		expect(next.rects).toEqual([a]);
		expect(next.changed).toBe(true);
		expect(next.nextExpiry).toBe(null);
	});

	test("a shrink holds the boxes it leaves until the hold runs out", () => {
		const a = rect(0, 0, 100, 20);
		const small = rect(0, 0, 40, 20);
		let state = nextRegion(empty(), [a], 1000, 700).state;
		const held = nextRegion(state, [small], 1100, 700);
		// The old box stays clickable while the pill animates out of it.
		expect(held.rects).toEqual([small, a]);
		expect(held.changed).toBe(true);
		expect(held.nextExpiry).toBe(1800);
		// The same input must not resend the region.
		const again = nextRegion(held.state, [small], 1200, 700);
		expect(again.changed).toBe(false);
		// Past the hold the old box is dropped and the change is sent.
		const settled = nextRegion(held.state, [small], 1900, 700);
		expect(settled.rects).toEqual([small]);
		expect(settled.changed).toBe(true);
		expect(settled.nextExpiry).toBe(null);
		state = settled.state;
		expect(state.held).toEqual([]);
	});

	test("a hold of zero keeps nothing", () => {
		const a = rect(0, 0, 100, 20);
		const state = nextRegion(empty(), [a], 1000, 700).state;
		const next = nextRegion(state, [rect(0, 0, 40, 20)], 1100, 0);
		expect(next.rects).toEqual([rect(0, 0, 40, 20)]);
		expect(next.nextExpiry).toBe(null);
	});

	test("a display-scale change resends the same boxes", () => {
		const a = rect(0, 0, 100, 20);
		const state = nextRegion(empty(), [a], 1000, 700, 1).state;
		const same = nextRegion(state, [a], 1100, 700, 1);
		expect(same.changed).toBe(false);
		const rescaled = nextRegion(state, [a], 1100, 700, 2);
		expect(rescaled.changed).toBe(true);
		expect(rescaled.rects).toEqual([a]);
	});
});
