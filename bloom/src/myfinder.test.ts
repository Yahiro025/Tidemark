import { describe, expect, test } from "bun:test";
import { constrainBarRegions, modeHidden, normalizeNotchMode } from "./myfinder";

describe("normalizeNotchMode", () => {
	test("maps the legacy auto-hide value to smart", () => {
		expect(normalizeNotchMode("auto-hide")).toBe("smart");
	});

	test("keeps known modes unchanged", () => {
		expect(normalizeNotchMode("fixed")).toBe("fixed");
		expect(normalizeNotchMode("smart")).toBe("smart");
		expect(normalizeNotchMode("peek")).toBe("peek");
	});

	test("defaults missing and unknown values to fixed", () => {
		expect(normalizeNotchMode(null)).toBe("fixed");
		expect(normalizeNotchMode(undefined)).toBe("fixed");
		expect(normalizeNotchMode("")).toBe("fixed");
		expect(normalizeNotchMode("bogus")).toBe("fixed");
	});
});

describe("constrainBarRegions", () => {
	test("emits integer coordinates even when strip and boundary are fractional", () => {
		const rects = [{ x: 433, y: 10, width: 342, height: 230 }];
		const strip = { x: 482.5, y: 0, width: 332.5, height: 40.5 };
		const out = constrainBarRegions(rects, strip, 40.5);
		expect(out.length).toBe(2);
		for (const r of out) {
			expect(Number.isInteger(r.x)).toBe(true);
			expect(Number.isInteger(r.y)).toBe(true);
			expect(Number.isInteger(r.width)).toBe(true);
			expect(Number.isInteger(r.height)).toBe(true);
		}
		// Below-boundary rect must still cover the full original horizontal span.
		const lower = out.find((r) => r.y >= 40)!;
		expect(lower.x).toBeLessThanOrEqual(433);
		expect(lower.x + lower.width).toBeGreaterThanOrEqual(433 + 342);
	});
});

describe("modeHidden", () => {
	test("smart mode hides an overlapped idle notch, but never a pinned quota strip", () => {
		expect(modeHidden("smart", true, "none", false, false, false)).toBe(true);
		// The pin keeps the strip and its Pin and Expand controls reachable.
		expect(modeHidden("smart", true, "none", false, false, true)).toBe(false);
	});

	test("smart mode keeps the notch visible while hovered, in grace, or un-overlapped", () => {
		expect(modeHidden("smart", false, "none", false, false, false)).toBe(false);
		expect(modeHidden("smart", true, "active", false, false, false)).toBe(false);
		expect(modeHidden("smart", true, "grace", false, false, false)).toBe(false);
	});

	test("peek mode keeps its shipped guards, pin included", () => {
		expect(modeHidden("peek", false, "none", false, false, false)).toBe(true);
		expect(modeHidden("peek", false, "none", true, false, false)).toBe(false);
		expect(modeHidden("peek", false, "none", false, true, false)).toBe(false);
		expect(modeHidden("peek", false, "none", false, false, true)).toBe(false);
		expect(modeHidden("peek", false, "active", false, false, false)).toBe(false);
	});

	test("fixed mode never hides by mode", () => {
		expect(modeHidden("fixed", true, "none", false, false, false)).toBe(false);
	});
});
