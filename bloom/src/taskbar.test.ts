import { describe, expect, test } from "bun:test";
import {
	clampToBox,
	fitTaskbarStack,
	popupSide,
	stripLayout,
	taskbarIdleHidden,
	TASKBAR_MORE_HEIGHT,
	TASKBAR_ROW_HEIGHT
} from "./taskbar";
import { constrainEdgeRegions } from "./windowRegion";

describe("popupSide", () => {
	test("each edge opens its popups away from itself", () => {
		expect(popupSide("bottom")).toBe("up");
		expect(popupSide("top")).toBe("down");
		expect(popupSide("left")).toBe("right");
		expect(popupSide("right")).toBe("left");
	});
});

describe("stripLayout", () => {
	const slot = { x: 560, y: 1032, w: 800, h: 48 };

	test("a bottom edge centers the horizontal strip inside the slot", () => {
		const laid = stripLayout("bottom", slot, { w: 300, h: 48 });
		expect(laid.orientation).toBe("horizontal");
		expect(laid.popup).toBe("up");
		expect(laid.box).toEqual({ x: 810, y: 1032, w: 300, h: 48 });
	});

	test("a start-aligned slot keeps the strip at its left edge", () => {
		const laid = stripLayout("top", slot, { w: 300, h: 48 }, "start");
		expect(laid.popup).toBe("down");
		expect(laid.box.x).toBe(slot.x);
		expect(laid.box.w).toBe(300);
	});

	test("left and right edges stack vertically, centered, opening sideways", () => {
		const left = stripLayout("left", { x: 0, y: 200, w: 48, h: 400 }, { w: 48, h: 176 });
		expect(left.orientation).toBe("vertical");
		expect(left.popup).toBe("right");
		expect(left.box).toEqual({ x: 0, y: 312, w: 48, h: 176 });

		const right = stripLayout("right", { x: 1872, y: 200, w: 48, h: 400 }, { w: 48, h: 176 });
		expect(right.popup).toBe("left");
		expect(right.box).toEqual({ x: 1872, y: 312, w: 48, h: 176 });
	});

	test("content larger than the slot clamps inside it and stays whole-pixel", () => {
		const laid = stripLayout("bottom", { x: 100.5, y: 1000.25, w: 320, h: 47.6 }, { w: 900, h: 60 });
		expect(laid.box).toEqual({ x: 101, y: 1000, w: 320, h: 48 });
		const stacked = stripLayout("left", { x: 0, y: 100.5, w: 47.5, h: 220.25 }, { w: 48, h: 400 });
		expect(stacked.box).toEqual({ x: 0, y: 101, w: 48, h: 220 });
	});
});

describe("fitTaskbarStack", () => {
	test("room for every row keeps all agents", () => {
		expect(fitTaskbarStack(3, 3 * TASKBAR_ROW_HEIGHT)).toEqual({
			stage: "rows",
			shown: 3,
			hidden: 0
		});
	});

	test("short room truncates into one +N row", () => {
		const fit = fitTaskbarStack(3, 2 * TASKBAR_ROW_HEIGHT + TASKBAR_MORE_HEIGHT);
		expect(fit).toEqual({ stage: "count", shown: 2, hidden: 1 });
	});

	test("room without space for a row plus its counter falls back to the dot", () => {
		expect(fitTaskbarStack(2, TASKBAR_ROW_HEIGHT).stage).toBe("dot");
		expect(fitTaskbarStack(2, TASKBAR_ROW_HEIGHT).hidden).toBe(2);
		expect(fitTaskbarStack(1, 0).stage).toBe("dot");
	});

	test("no agents or exact fits never invent hidden rows", () => {
		expect(fitTaskbarStack(0, 500)).toEqual({ stage: "rows", shown: 0, hidden: 0 });
		expect(fitTaskbarStack(1, TASKBAR_ROW_HEIGHT)).toEqual({ stage: "rows", shown: 1, hidden: 0 });
	});
});

describe("clampToBox", () => {
	const bounds = { x: 0, y: 0, w: 1920, h: 1080 };

	test("clamps every side that crosses the bounds", () => {
		expect(clampToBox({ x: -20, y: 1040, w: 100, h: 80 }, bounds)).toEqual({
			x: 0,
			y: 1040,
			w: 80,
			h: 40
		});
		expect(clampToBox({ x: 1880, y: -10, w: 100, h: 60 }, bounds)).toEqual({
			x: 1880,
			y: 0,
			w: 40,
			h: 50
		});
	});

	test("a rect outside the bounds disappears", () => {
		expect(clampToBox({ x: 2000, y: 0, w: 50, h: 50 }, bounds)).toBeNull();
	});

	test("a slot partly off-monitor keeps only its painted part, whole pixels", () => {
		expect(clampToBox({ x: 1900.5, y: 1032.25, w: 48, h: 60 }, bounds)).toEqual({
			x: 1900,
			y: 1032,
			w: 20,
			h: 48
		});
	});
});

describe("taskbarIdleHidden", () => {
	test("fullscreen or auto-hide hides an idle strip, like smart mode hides an overlapped notch", () => {
		expect(taskbarIdleHidden(true, false, "none", false)).toBe(true);
		expect(taskbarIdleHidden(false, true, "none", false)).toBe(true);
		expect(taskbarIdleHidden(false, false, "none", false)).toBe(false);
	});

	test("an active or grace interaction keeps the strip reachable", () => {
		expect(taskbarIdleHidden(true, false, "active", false)).toBe(false);
		expect(taskbarIdleHidden(false, true, "grace", false)).toBe(false);
	});

	test("the quota pin overrides both, keeping the controls available", () => {
		expect(taskbarIdleHidden(true, true, "none", true)).toBe(false);
	});
});

describe("constrainEdgeRegions", () => {
	test("a bottom-edge band clamps the strip inside it and passes a card above it whole", () => {
		const band = { x: 600, y: 1032, width: 700, height: 48 };
		const [strip] = constrainEdgeRegions(
			[{ x: 600, y: 1032, width: 700, height: 48 }],
			band,
			"bottom"
		);
		expect(strip).toEqual({ x: 600, y: 1032, width: 700, height: 48 });

		const [card] = constrainEdgeRegions(
			[{ x: 200, y: 800, width: 300, height: 120 }],
			band,
			"bottom"
		);
		expect(card).toEqual({ x: 200, y: 800, width: 300, height: 120 });
	});

	test("a rect straddling the band splits: the band part clamps, the popup side passes", () => {
		const band = { x: 600, y: 1032, width: 700, height: 48 };
		const parts = constrainEdgeRegions([{ x: 500, y: 980, width: 400, height: 120 }], band, "bottom");
		expect(parts).toEqual([
			{ x: 600, y: 1032, width: 300, height: 48 },
			{ x: 500, y: 980, width: 400, height: 52 }
		]);
	});

	test("a top-edge band passes the panel below it whole", () => {
		const band = { x: 600, y: 0, width: 700, height: 48 };
		const [panel] = constrainEdgeRegions(
			[{ x: 610, y: 56, width: 380, height: 300 }],
			band,
			"top"
		);
		expect(panel).toEqual({ x: 610, y: 56, width: 380, height: 300 });
	});

	test("left and right bands clamp along their own axis", () => {
		const band = { x: 0, y: 400, width: 48, height: 200 };
		const [mark] = constrainEdgeRegions([{ x: 0, y: 400, width: 48, height: 200 }], band, "left");
		expect(mark).toEqual({ x: 0, y: 400, width: 48, height: 200 });
		const [card] = constrainEdgeRegions(
			[{ x: 56, y: 380, width: 300, height: 240 }],
			band,
			"left"
		);
		expect(card).toEqual({ x: 56, y: 380, width: 300, height: 240 });

		const rightBand = { x: 1872, y: 400, width: 48, height: 200 };
		const [leftCard] = constrainEdgeRegions(
			[{ x: 1500, y: 380, width: 360, height: 240 }],
			rightBand,
			"right"
		);
		expect(leftCard).toEqual({ x: 1500, y: 380, width: 360, height: 240 });
	});

	test("output stays whole pixels for fractional inputs", () => {
		const band = { x: 600.4, y: 1031.6, width: 700.3, height: 48.2 };
		const [part] = constrainEdgeRegions(
			[{ x: 599.7, y: 1030.9, width: 400.6, height: 60.4 }],
			band,
			"bottom"
		);
		expect(Number.isInteger(part.x)).toBe(true);
		expect(Number.isInteger(part.y)).toBe(true);
		expect(Number.isInteger(part.width)).toBe(true);
		expect(Number.isInteger(part.height)).toBe(true);
	});
});
