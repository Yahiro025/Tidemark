import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** The free taskbar area reserved for Bloom, in the window's logical
 *  pixels (the fixed Rust contract of `get_host_surface`). */
export interface HostSurfaceSlot {
	x: number;
	y: number;
	w: number;
	h: number;
}

export interface HostSurface {
	kind: "myfinder" | "taskbar" | "standalone";
	edge: "bottom" | "top" | "left" | "right" | null;
	/** Taskbar thickness in logical pixels. */
	thickness: number;
	slot: HostSurfaceSlot | null;
	/** Display scale the host measured with. */
	scale: number;
	/** The taskbar's own tone: light surface means dark ink. */
	light: boolean;
	autoHide: boolean;
	fullscreen: boolean;
}

/** Before the first reply the app renders exactly as it did before this
 *  contract existed: a standalone notch. */
export const STANDALONE_SURFACE: HostSurface = {
	kind: "standalone",
	edge: null,
	thickness: 0,
	slot: null,
	scale: 1,
	light: false,
	autoHide: false,
	fullscreen: false
};

/**
 * The host surface the window is anchored to. Subscribes before the initial
 * fetch so a change emitted between the two cannot be missed, and stays on
 * the default when the backend does not answer yet.
 */
export function useHostSurface(): HostSurface {
	const [surface, setSurface] = useState<HostSurface>(STANDALONE_SURFACE);
	useEffect(() => {
		let disposed = false;
		let stop: (() => void) | undefined;
		const accept = (next: HostSurface) => {
			if (!disposed && next && next.kind !== undefined) setSurface(next);
		};
		void listen<HostSurface>("host-surface-changed", (event) => accept(event.payload))
			.then(async (unlisten) => {
				if (disposed) {
					unlisten();
					return;
				}
				stop = unlisten;
				accept(await invoke<HostSurface>("get_host_surface"));
			})
			.catch(() => {});
		return () => {
			disposed = true;
			stop?.();
		};
	}, []);
	return surface;
}
