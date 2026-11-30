import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ArrowLeft, Minus, Pause, Play, Plus } from "lucide-react";

interface PrompterPanelProps {
	privacyActive: boolean;
	isVisible: boolean;
	onBack: () => void;
}

const noFocus = {
	tabIndex: -1 as const,
	onMouseDown: (e: React.MouseEvent) => e.preventDefault()
};

const MIN_WPM = 60;
const MAX_WPM = 240;

export function splitPrompterChunks(raw: string): string[] {
	const cleaned = raw.replace(/\r\n/g, "\n").trim();
	if (!cleaned) return [];
	const blocks = cleaned
		.split(/\n\s*\n/)
		.map((b) => b.replace(/\s+/g, " ").trim())
		.filter(Boolean);

	const out: string[] = [];
	for (const block of blocks) {
		if (block.length <= 240) {
			out.push(block);
			continue;
		}
		const words = block.split(" ");
		let current = "";
		for (const word of words) {
			if ((current + " " + word).trim().length > 220 && current) {
				out.push(current.trim());
				current = word;
			} else {
				current = current ? `${current} ${word}` : word;
			}
		}
		if (current.trim()) out.push(current.trim());
	}
	return out;
}

export function PrompterPanel({
	privacyActive,
	isVisible,
	onBack
}: PrompterPanelProps) {
	const [notes, setNotes] = useState("");
	// Always initialize paused per Guided Focus contract.
	const [playing, setPlaying] = useState(false);
	const [hoverPaused, setHoverPaused] = useState(false);
	const [chunkIdx, setChunkIdx] = useState(0);
	const [wpm, setWpm] = useState(140);
	const lastWheelRef = useRef(0);

	useEffect(() => {
		invoke<string>("get_prompter_notes")
			.then((val) => setNotes(val))
			.catch(() => {});

		const unlisten = listen<string>("prompter-notes-updated", (event) => {
			setNotes(typeof event.payload === "string" ? event.payload : "");
		});
		return () => {
			unlisten.then((fn) => fn());
		};
	}, []);

	const chunks = useMemo(() => splitPrompterChunks(notes), [notes]);

	useEffect(() => {
		setChunkIdx((idx) => (chunks.length === 0 ? 0 : Math.min(idx, chunks.length - 1)));
	}, [chunks.length]);

	// Pause immediately when panel closes, hides, or Presentation Privacy activates.
	useEffect(() => {
		if (!isVisible || privacyActive) {
			setPlaying(false);
			setHoverPaused(false);
		}
	}, [isVisible, privacyActive]);

	const activeChunk = chunks[chunkIdx] ?? "";

	useEffect(() => {
		if (!playing || hoverPaused || privacyActive || chunks.length === 0) return;
		if (chunkIdx >= chunks.length - 1) {
			setPlaying(false);
			return;
		}
		const words = Math.max(4, activeChunk.split(/\s+/).filter(Boolean).length);
		const durationMs = Math.max(1800, Math.min(20_000, Math.round((words / wpm) * 60_000)));
		const id = window.setTimeout(() => {
			setChunkIdx((prev) => Math.min(prev + 1, chunks.length - 1));
		}, durationMs);
		return () => window.clearTimeout(id);
	}, [playing, hoverPaused, privacyActive, chunkIdx, chunks.length, activeChunk, wpm]);

	const stepChunk = (delta: number) => {
		if (chunks.length === 0) return;
		setChunkIdx((prev) => Math.max(0, Math.min(prev + delta, chunks.length - 1)));
	};

	const handleWheel = (e: React.WheelEvent) => {
		const now = Date.now();
		if (now - lastWheelRef.current < 220) return;
		if (Math.abs(e.deltaY) < 8) return;
		lastWheelRef.current = now;
		stepChunk(e.deltaY > 0 ? 1 : -1);
	};

	const stateText = privacyActive
		? "Blocked (Privacy)"
		: hoverPaused
			? "Hover paused"
			: playing
				? "Playing"
				: "Paused";

	return (
		<div
			className="additions-body"
			data-testid="feature-prompter-C"
			onMouseEnter={() => {
				if (playing) setHoverPaused(true);
			}}
			onMouseLeave={() => setHoverPaused(false)}
		>
			<div className="additions-focus-nav">
				<button
					type="button"
					{...noFocus}
					className="additions-back-btn"
					onClick={() => {
						setPlaying(false);
						onBack();
					}}
				>
					<ArrowLeft size={12} />
					<span>Back</span>
				</button>
				<span className="additions-state-tag additions-tabular">
					{chunks.length > 0 ? `${chunkIdx + 1}/${chunks.length} · ` : ""}
					{stateText}
				</span>
			</div>

			<div
				className="additions-spotlight additions-prompter-region"
				onWheel={handleWheel}
			>
				<p className="additions-prompter-copy" data-testid="prompter-text-C">
					{privacyActive
						? "[Prompter script hidden during presentation]"
						: activeChunk || "No script loaded. Paste or load a .txt/.md file in Settings → Notch → Additions."}
				</p>

				<div className="additions-commit-bar">
					<div className="shelf-additions-pills">
						<button
							type="button"
							{...noFocus}
							className="shelf-inline-pill"
							disabled={chunkIdx === 0 || chunks.length === 0}
							onClick={() => stepChunk(-1)}
						>
							Prev
						</button>
						<button
							type="button"
							{...noFocus}
							className="shelf-inline-pill"
							data-testid="prompter-next-C"
							disabled={chunkIdx >= chunks.length - 1 || chunks.length === 0}
							onClick={() => stepChunk(1)}
						>
							Next
						</button>
					</div>

					<div className="shelf-additions-pills">
						<button
							type="button"
							{...noFocus}
							className="shelf-inline-pill"
							aria-label="Slower WPM"
							disabled={wpm <= MIN_WPM}
							onClick={() => setWpm((v) => Math.max(MIN_WPM, v - 20))}
						>
							<Minus size={11} />
						</button>
						<span className="additions-muted additions-tabular">{wpm} wpm</span>
						<button
							type="button"
							{...noFocus}
							className="shelf-inline-pill"
							aria-label="Faster WPM"
							disabled={wpm >= MAX_WPM}
							onClick={() => setWpm((v) => Math.min(MAX_WPM, v + 20))}
						>
							<Plus size={11} />
						</button>
					</div>
				</div>
			</div>

			<button
				type="button"
				{...noFocus}
				className="additions-btn additions-btn-primary additions-btn-full"
				data-testid="prompter-play-C"
				disabled={privacyActive || chunks.length === 0}
				onClick={() => setPlaying((prev) => !prev)}
			>
				{playing ? <Pause size={13} /> : <Play size={13} />}
				<span>{playing ? "Pause Prompter" : "Play Prompter"}</span>
			</button>
		</div>
	);
}
