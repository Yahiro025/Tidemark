// Pure layout helpers for the Windows taskbar quota strip. The host surface
// (Rust `get_host_surface` / `host-surface-changed`) names the edge and the
// slot in logical pixels; these helpers turn that payload into geometry.
// No React, no DOM, no Tauri: everything here is unit-testable as-is.

export type TaskbarEdge = "bottom" | "top" | "left" | "right";

/** A box in the window's CSS pixels. Mirrors the slot shape of the host
 *  surface contract, so payload geometry passes through unchanged. */
export interface TaskbarBox {
	x: number;
	y: number;
	w: number;
	h: number;
}

/** Minimum touch target for one stacked mark or control. */
export const TASKBAR_ROW_HEIGHT = 44;
/** The "+N more agents" row, and the single-dot fallback. */
export const TASKBAR_MORE_HEIGHT = 28;
/** The compact expand control a vertical strip reserves at its end. */
export const TASKBAR_CTL_HEIGHT = 22;

/** The direction popups open away from the taskbar edge. */
export function popupSide(edge: TaskbarEdge): "up" | "down" | "left" | "right" {
	switch (edge) {
		case "bottom":
			return "up";
		case "top":
			return "down";
		case "left":
			return "right";
		case "right":
			return "left";
	}
}

export interface StripLayout {
	/** The anchored strip box, inside the slot, whole pixels. */
	box: TaskbarBox;
	/** Horizontal edges lay the marks in a row; vertical edges stack them. */
	orientation: "horizontal" | "vertical";
	/** The direction panels and hover cards open away from the edge. */
	popup: "up" | "down" | "left" | "right";
}

/**
 * Places the quota strip inside the taskbar slot. Horizontal edges (bottom,
 * top) lay the strip along the slot, centered or start-aligned, filling the
 * slot's height; vertical edges (left, right) stack it, filling the slot's
 * thickness. Content larger than the slot clamps inside it, so the strip
 * never paints over the host's tray or menu.
 */
export function stripLayout(
	edge: TaskbarEdge,
	slot: TaskbarBox,
	content: { w: number; h: number },
	align: "center" | "start" = "center"
): StripLayout {
	const popup = popupSide(edge);
	if (edge === "bottom" || edge === "top") {
		const w = Math.min(Math.max(0, content.w), slot.w);
		const x = align === "center" ? slot.x + (slot.w - w) / 2 : slot.x;
		return {
			box: {
				x: Math.round(x),
				y: Math.round(slot.y),
				w: Math.round(w),
				h: Math.round(slot.h)
			},
			orientation: "horizontal",
			popup
		};
	}
	const h = Math.min(Math.max(0, content.h), slot.h);
	const y = align === "center" ? slot.y + (slot.h - h) / 2 : slot.y;
	return {
		box: {
			x: Math.round(slot.x),
			y: Math.round(y),
			w: Math.round(slot.w),
			h: Math.round(h)
		},
		orientation: "vertical",
		popup
	};
}

export interface StackFit {
	/** "rows": every agent gets a row. "count": rows plus one "+N" row.
	 *  "dot": the slot is too short for even one row and its counter. */
	stage: "rows" | "count" | "dot";
	/** Agents drawn as stacked rows, in snapshot order. */
	shown: number;
	/** Agents folded into the "+N" row. */
	hidden: number;
}

/**
 * How many 44px rows fit `room` CSS pixels of slot height. The remainder
 * folds into one "+N" row; a slot too short for a row plus that row shows
 * a single dot instead, so a crowded strip never overflows its slot.
 */
export function fitTaskbarStack(count: number, room: number): StackFit {
	if (count <= 0) return { stage: "rows", shown: 0, hidden: 0 };
	const rows = Math.floor(room / TASKBAR_ROW_HEIGHT);
	if (rows >= count) return { stage: "rows", shown: count, hidden: 0 };
	const withMore = Math.floor((room - TASKBAR_MORE_HEIGHT) / TASKBAR_ROW_HEIGHT);
	if (withMore >= 1) return { stage: "count", shown: withMore, hidden: count - withMore };
	return { stage: "dot", shown: 0, hidden: count };
}

/** `rect` clamped inside `bounds`, whole pixels, or null when nothing of
 *  it remains. This is the 4-edge clamp: any side may cross a bound. */
export function clampToBox(rect: TaskbarBox, bounds: TaskbarBox): TaskbarBox | null {
	const x = Math.max(Math.floor(rect.x), Math.floor(bounds.x));
	const y = Math.max(Math.floor(rect.y), Math.floor(bounds.y));
	const right = Math.min(Math.ceil(rect.x + rect.w), Math.ceil(bounds.x + bounds.w));
	const bottom = Math.min(Math.ceil(rect.y + rect.h), Math.ceil(bounds.y + bounds.h));
	if (right <= x || bottom <= y) return null;
	return { x, y, w: right - x, h: bottom - y };
}

/**
 * Fullscreen or auto-hide taskbars hide the strip while idle — the same rule
 * smart mode uses for an overlapped notch: an active or grace interaction
 * keeps it on screen, and so does the quota pin.
 */
export function taskbarIdleHidden(
	fullscreen: boolean,
	autoHide: boolean,
	interaction: "active" | "grace" | "none",
	pinned: boolean
): boolean {
	if (pinned) return false;
	if (interaction !== "none") return false;
	return fullscreen || autoHide;
}
