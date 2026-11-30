/** A rectangle in a window's CSS pixels, as `set_window_region` takes it. */
export interface RegionRect {
	x: number;
	y: number;
	width: number;
	height: number;
}

/** An earlier region kept until an animation away from it has settled. */
export interface HeldRegion {
	rects: RegionRect[];
	until: number;
}

export interface RegionState {
	key: string;
	current: RegionRect[];
	held: HeldRegion[];
}

export function padRect(rect: RegionRect, pad: number): RegionRect {
	return {
		x: rect.x - pad,
		y: rect.y - pad,
		width: rect.width + pad * 2,
		height: rect.height + pad * 2
	};
}

/** Whole pixels, rounded outwards; null if nothing of it is inside the window. */
export function clipToWindow(rect: RegionRect, width: number, height: number): RegionRect | null {
	const left = Math.max(0, Math.floor(rect.x));
	const top = Math.max(0, Math.floor(rect.y));
	const right = Math.min(width, Math.ceil(rect.x + rect.width));
	const bottom = Math.min(height, Math.ceil(rect.y + rect.height));
	if (right <= left || bottom <= top) return null;
	return { x: left, y: top, width: right - left, height: bottom - top };
}

/**
 * The notch pill's box in window CSS px, from the size and offset it is
 * animating toward. The pill is centered horizontally and hangs from the top
 * edge; `pad` covers its shadow and the edge flares beside it.
 */
export function notchPillBox(
	windowWidth: number,
	scale: number,
	targetY: number,
	targetWidth: number,
	targetHeight: number,
	pad: number
): RegionRect {
	const width = targetWidth * scale;
	return {
		x: (windowWidth - width) / 2 - pad * scale,
		y: targetY * scale,
		width: width + pad * 2 * scale,
		height: targetHeight * scale + pad * scale
	};
}

/**
 * Splits each rectangle at the anchored strip band of a taskbar on any edge.
 * The part inside the band is clamped to the band, so the input region never
 * extends past the painted slot; the part on the popup side of the edge
 * passes whole, keeping hover cards and panels clickable where they paint.
 * `band` is in window CSS pixels, like the rects. Output is whole pixels.
 */
export function constrainEdgeRegions(
	rects: RegionRect[],
	band: RegionRect,
	edge: "bottom" | "top" | "left" | "right"
): RegionRect[] {
	return rects.flatMap((r) => {
		const parts: RegionRect[] = [];
		const insideX = Math.max(Math.floor(r.x), Math.floor(band.x));
		const insideY = Math.max(Math.floor(r.y), Math.floor(band.y));
		const insideRight = Math.min(Math.ceil(r.x + r.width), Math.ceil(band.x + band.width));
		const insideBottom = Math.min(Math.ceil(r.y + r.height), Math.ceil(band.y + band.height));
		if (insideRight > insideX && insideBottom > insideY) {
			parts.push({ x: insideX, y: insideY, width: insideRight - insideX, height: insideBottom - insideY });
		}
		// The popup side: past the band along the edge's axis, full span.
		if (edge === "top" || edge === "bottom") {
			const y = Math.floor(edge === "top" ? Math.max(r.y, band.y + band.height) : r.y);
			const bottom = Math.ceil(
				edge === "top" ? r.y + r.height : Math.min(r.y + r.height, band.y)
			);
			const x = Math.floor(r.x);
			const right = Math.ceil(r.x + r.width);
			if (bottom > y && right > x) parts.push({ x, y, width: right - x, height: bottom - y });
		} else {
			const x = Math.floor(edge === "left" ? Math.max(r.x, band.x + band.width) : r.x);
			const right = Math.ceil(
				edge === "left" ? r.x + r.width : Math.min(r.x + r.width, band.x)
			);
			const y = Math.floor(r.y);
			const bottom = Math.ceil(r.y + r.height);
			if (right > x && bottom > y) parts.push({ x, y, width: right - x, height: bottom - y });
		}
		return parts;
	});
}

/**
 * Calls `callback` whenever the window's device pixel ratio (the display
 * scale) changes. Returns a function that stops listening.
 */
export function onPixelRatioChange(callback: () => void): () => void {
	let query: MediaQueryList | null = null;
	const changed = () => {
		watch();
		callback();
	};
	// A resolution query only matches the ratio it was made for, so each
	// change re-arms it for the new one.
	const watch = () => {
		query?.removeEventListener("change", changed);
		query = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
		query.addEventListener("change", changed);
	};
	watch();
	return () => query?.removeEventListener("change", changed);
}

/**
 * Boxes for elements matching each selector, padded per selector for the
 * shadow or glow they paint outside themselves.
 */
export function measureElements(selectors: [string, number][]): RegionRect[] {
	return selectors.flatMap(([selector, pad]) =>
		Array.from(document.querySelectorAll(selector)).map((el) => {
			const r = el.getBoundingClientRect();
			return padRect({ x: r.left, y: r.top, width: r.width, height: r.height }, pad);
		})
	);
}

/**
 * Feeds the rectangles a window needs into `nextRegion` and calls `send` with
 * the region whenever it changes, recomputing on its own when a held region
 * expires or the display scale changes. Rectangles are clipped to the window
 * first. Meant to live as long as its window.
 */
export function createRegionSender(send: (rects: RegionRect[]) => void, holdMs = 700) {
	let state: RegionState = { key: "", current: [], held: [] };
	let latest: RegionRect[] = [];
	let currentHoldMs = holdMs;
	let timer: ReturnType<typeof setTimeout> | null = null;
	const update = (wanted: RegionRect[], nextHoldMs = currentHoldMs) => {
		latest = wanted;
		currentHoldMs = nextHoldMs;
		const current = wanted
			.map((r) => clipToWindow(r, window.innerWidth, window.innerHeight))
			.filter((r): r is RegionRect => r !== null);
		const next = nextRegion(state, current, performance.now(), currentHoldMs, window.devicePixelRatio);
		state = next.state;
		if (next.changed) send(next.rects);
		if (timer) clearTimeout(timer);
		timer =
			next.nextExpiry === null
				? null
				: setTimeout(() => update(latest), next.nextExpiry - performance.now() + 5);
	};
	onPixelRatioChange(() => update(latest));
	return update;
}

function regionKey(rects: RegionRect[]): string {
	return rects.map((r) => `${r.x},${r.y},${r.width},${r.height}`).join(";");
}

/**
 * Folds the rectangles the window needs now into its region. A region that
 * grows takes effect at once; when it shrinks, the previous rectangles are
 * held for `holdMs` so an animation leaving them isn't clipped. `changed` says
 * whether the region to send differs from the last one, and `nextExpiry` when
 * a held region runs out and the region should be recomputed. The backend
 * turns the rectangles into physical pixels, so a change of `pixelRatio`
 * (the display scale) also counts as a change.
 */
export function nextRegion(
	state: RegionState,
	current: RegionRect[],
	now: number,
	holdMs: number,
	pixelRatio = 1
): { state: RegionState; rects: RegionRect[]; changed: boolean; nextExpiry: number | null } {
	let held = holdMs === 0 ? [] : state.held;
	if (state.current.length > 0 && regionKey(current) !== regionKey(state.current)) {
		held = [...held, { rects: state.current, until: now + holdMs }];
	}
	held = held.filter((h) => h.until > now);
	const rects = [...current, ...held.flatMap((h) => h.rects)];
	const key = `${pixelRatio}|${regionKey(rects)}`;
	const nextExpiry = held.length > 0 ? Math.min(...held.map((h) => h.until)) : null;
	return {
		state: { key, current, held },
		rects,
		changed: key !== state.key,
		nextExpiry
	};
}
