import { useEffect, useRef } from "react";
import {
	activeLyricLine,
	LOAD_LYRICS_LABEL,
	LYRIC_SLOT_HEIGHT,
	LYRICS_UNAVAILABLE_LABEL,
	type Lyrics,
	type LyricsView
} from "./lyrics";
import "./LyricsSection.css";

// A fixed three-line viewport: the notch grows once per track, never per line.
export {
	LOAD_LYRICS_LABEL,
	LYRICS_UNAVAILABLE_LABEL,
	LYRIC_SLOT_HEIGHT,
	LYRIC_SLOT_MARGIN
} from "./lyrics";

/**
 * The line list without hooks, so a unit test can inspect the rendered
 * elements and invoke the same handler the button uses.
 */
export function LyricLineList({
	lyrics,
	active,
	onSeek,
	lineRefs
}: {
	lyrics: Lyrics;
	active: number;
	onSeek?: (positionMs: number) => void;
	lineRefs: { current: (HTMLElement | null)[] };
}) {
	return (
		<>
			{lyrics.lines.map((line, index) => {
				const seek = onSeek;
				// A synced sheet is clickable only when the caller supplied a
				// seek handler bound to its own identity; otherwise plain text.
				const seekable = lyrics.synced && seek !== undefined;
				const className = `cmp-lyric${index === active ? " is-active" : ""}${
					seekable ? " is-seekable" : ""
				}`;
				const ref = (el: HTMLElement | null) => {
					lineRefs.current[index] = el;
				};
				return seekable ? (
					<button
						key={`${line.t}-${index}`}
						ref={ref}
						className={className}
						aria-current={index === active ? "true" : undefined}
						title="Play from this line"
						onClick={() => seek?.(line.t)}
					>
						{line.text}
					</button>
				) : (
					<span key={`${line.t}-${index}`} ref={ref} className={className}>
						{line.text}
					</span>
				);
			})}
		</>
	);
}

export function LyricsSection({
	lyrics,
	positionMs,
	onSeek
}: {
	lyrics: Lyrics;
	positionMs: number;
	onSeek?: (positionMs: number) => void;
}) {
	const boxRef = useRef<HTMLDivElement>(null);
	const lineRefs = useRef<(HTMLElement | null)[]>([]);
	const active = lyrics.synced ? activeLyricLine(lyrics.lines, positionMs) : -1;

	useEffect(() => {
		const box = boxRef.current;
		const line = active >= 0 ? lineRefs.current[active] : null;
		if (!box || !line) return;
		const behavior = matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth";
		box.scrollTo({ top: line.offsetTop - (box.clientHeight - line.offsetHeight) / 2, behavior });
	}, [active]);

	return (
		<div
			ref={boxRef}
			className="cmp-lyrics"
			style={{ height: LYRIC_SLOT_HEIGHT }}
			role="list"
			aria-label="Lyrics"
			onClick={(e) => e.stopPropagation()}
			onWheel={(e) => e.stopPropagation()}
		>
			<LyricLineList
				lyrics={lyrics}
				active={active}
				onSeek={onSeek}
				lineRefs={lineRefs}
			/>
		</div>
	);
}

/**
 * The whole lyric slot: one renderer, one prompt, one quiet status line.
 * Online sheets are never seekable, so their lines stay plain spans.
 */
export function LyricsSlot({
	view,
	positionMs,
	onSeek,
	onLoad,
	pending,
	statusClassName = "cmp-lyrics-status"
}: {
	view: LyricsView;
	positionMs: number;
	onSeek?: (positionMs: number) => void;
	onLoad?: () => void;
	pending?: boolean;
	statusClassName?: string;
}) {
	if (view.kind === "sheet") {
		return (
			<LyricsSection
				lyrics={view.lyrics}
				positionMs={positionMs}
				onSeek={view.seekable ? onSeek : undefined}
			/>
		);
	}
	if (view.kind === "load") {
		return (
			<div className={statusClassName}>
				<button
					type="button"
					className="cmp-lyrics-load"
					disabled={pending}
					aria-busy={pending || undefined}
					onClick={(event) => {
						event.stopPropagation();
						onLoad?.();
					}}
					style={{
						background: "none",
						border: 0,
						padding: 0,
						color: "inherit",
						font: "inherit",
						cursor: pending ? "default" : "pointer"
					}}
				>
					{LOAD_LYRICS_LABEL}
				</button>
			</div>
		);
	}
	return <div className={statusClassName}>{LYRICS_UNAVAILABLE_LABEL}</div>;
}
