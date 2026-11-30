import type { RegionRect } from "./windowRegion";

export interface MyFinderState {
	revision: number;
	available: boolean;
	hidden: boolean;
	height: number;
	color: [number, number, number] | null;
	/** Right edge of MyFinder's menu, physical pixels from the monitor's left. 0: unknown. */
	menuRight: number;
}

export const NO_MYFINDER: MyFinderState = {
	revision: 0,
	available: false,
	hidden: false,
	height: 0,
	color: null,
	menuRight: 0
};

export type NotchMode = "fixed" | "smart" | "peek";

/**
 * Single source of truth for the persisted notch mode. Older builds wrote
 * "auto-hide" for smart mode; any unknown or missing value is fixed.
 */
export function normalizeNotchMode(value: string | null | undefined): NotchMode {
	if (value === "smart" || value === "peek") return value;
	if (value === "auto-hide") return "smart";
	return "fixed";
}

/** Local CSS units, before Bloom's zoom; never scale the whole app to fit. */
export function fittedBarHeight(physicalHeight: number, dpi: number, scale: number): number {
	return Math.max(24, physicalHeight / (Math.max(1, dpi) * Math.max(0.25, scale)));
}

/** All regions, including animation holds/tooltips, obey the narrow top row. */
export function constrainBarRegions(
	rects: RegionRect[],
	strip: RegionRect,
	boundary: number
): RegionRect[] {
	return rects.flatMap((r) => {
		const result: RegionRect[] = [];
		const bottom = r.y + r.height;
		if (r.y < boundary) {
			// Rust `IntRect` rejects fractional JSON numbers; keep every edge integer.
			const x = Math.round(Math.max(r.x, strip.x));
			const right = Math.round(Math.min(r.x + r.width, strip.x + strip.width));
			const top = Math.floor(Math.max(0, r.y, strip.y));
			const end = Math.ceil(Math.min(bottom, boundary, strip.y + strip.height));
			if (right > x && end > top) result.push({ x, y: top, width: right - x, height: end - top });
		}
		const y = Math.floor(Math.max(r.y, boundary));
		const b = Math.ceil(bottom);
		const left = Math.floor(r.x);
		const right = Math.ceil(r.x + r.width);
		if (b > y && right > left) result.push({ x: left, y, width: right - left, height: b - y });
		return result;
	});
}

export function myfinderIdleHidden(state: MyFinderState, open: boolean, hovered: boolean): boolean {
	return state.available && state.hidden && !open && !hovered;
}

/**
 * The notch's own mode-based hiding (smart and peek). A pinned quota strip
 * overrides it in both modes: the pin exists to keep the strip on screen and
 * reachable, so hiding it would also take its Pin and Expand controls away
 * with no way back but unpinned hovering. `interaction` is the notch's
 * hover/grace state; "active" or "grace" means a pointer just used it.
 */
export function modeHidden(
	notchMode: string,
	overlapped: boolean,
	interaction: "active" | "grace" | "none",
	eventPeek: boolean,
	quotaAlertHold: boolean,
	quotaPinned: boolean
): boolean {
	if (notchMode === "smart") {
		return overlapped && interaction === "none" && !quotaPinned;
	}
	if (notchMode === "peek") {
		return interaction === "none" && !eventPeek && !quotaAlertHold && !quotaPinned;
	}
	return false;
}

function luminance(rgb: number[]): number {
	const channels = rgb.map((v) => {
		const s = v / 255;
		return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
	});
	return channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722;
}

export function myfinderMaterial(color: MyFinderState["color"]) {
	const bar = color ?? [180, 180, 190];
	const light = luminance(bar) > 0.179;
	const panel = bar.map((v) => Math.round(v * 0.26 + (light ? 240 : 24) * 0.74));
	return {
		light,
		style: {
			// Opaque: backdrop-filter cannot blur another window, so any alpha
			// lets the app behind the panel ghost through its text.
			"--bloom-bg": `rgb(${panel.join(" ")})`,
			"--bloom-bg-expanded": `rgb(${panel.join(" ")})`,
			"--bloom-text": light ? "#202428" : "#ecece7",
			"--bloom-text-muted": light ? "#48515a" : "#a6adae",
			"--bloom-border": light ? "#aeb2bc" : "#353b40",
			"--bloom-group-bg": light ? "#0000000c" : "#ffffff0c",
			"--bloom-accent": light ? "#365d70" : "#a0bdc6",
			"--myfinder-strip-ink": light ? "#000000" : "#ffffff",
			"--usage-normal-text": light ? "#47725a" : "#78ad89",
			"--usage-warning-text": light ? "#80662e" : "#cfb77b",
			"--usage-critical-text": light ? "#91524d" : "#d18c84"
		}
	};
}
