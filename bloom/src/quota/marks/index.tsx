// Brand marks for the quota rings, mirroring internal/marks/marks.go.
// Every mark is bare artwork: no tile, no plate, no border. Claude, ChatGPT,
// Copilot, Devin, Grok and OpenCode are vector paths in markpaths.ts; Kiro, Open
// Design, Antigravity, Command Code and Qoder ship as PNGs beside this file.
// Sources and licences are in ATTRIBUTION.md.

import type { JSX } from "react";
import {
	markChatGPT,
	markClaude,
	markCopilot,
	markDevin,
	markGrok,
	markOpenCodeInner,
	markOpenCodeOuter
} from "./markpaths";

const kiroUrl = new URL("./kiro.png", import.meta.url).href;
const openDesignUrl = new URL("./opendesign.png", import.meta.url).href;
const antigravityUrl = new URL("./antigravity.png", import.meta.url).href;
const commandCodeUrl = new URL("./commandcode.png", import.meta.url).href;
const qoderUrl = new URL("./qoder.png", import.meta.url).href;

const NAMES: Record<string, string> = {
	claude: "Claude",
	kiro: "Kiro",
	codex: "Codex",
	opendesign: "Open Design",
	copilot: "Copilot",
	devin: "Devin",
	antigravity: "Antigravity",
	grokbot: "Grok Bot",
	commandcode: "Command Code",
	qoder: "Qoder",
	opencode: "OpenCode"
};

// The hover card's meter identifies the agent; it is not a health band. Each accent
// is the mark's own ink, so a card and its mark never disagree.
const BRAND_COLORS: Record<string, string> = {
	claude: "#D97757",
	kiro: "#9046FF",
	codex: "#F2F4F7",
	opendesign: "#F2F4F7",
	copilot: "#F2F4F7",
	devin: "#A8A3AE",
	antigravity: "#3186FF",
	grokbot: "#F2F4F7",
	commandcode: "#A8A3AE",
	qoder: "#F2F4F7",
	opencode: "#F2F4F7"
};

// agentColor is the identity accent for cards that need one: the mark's own
// brand colour, never the usage threshold.
export function agentColor(id: string): string {
	return BRAND_COLORS[id] ?? "#35e8ff";
}

// Every agent the notch can name, in presentation order. The quota settings
// list reads this, so a new mark here also gets a visibility toggle.
export const QUOTA_AGENT_IDS: string[] = Object.keys(NAMES);

// quota.ItemShort: the name beside a quota on the notch.
export function agentName(id: string): string {
	return NAMES[id] ?? id;
}

// The initial shown when an agent has no mark, matching marks.Initials.
export function initials(id: string): string {
	return id ? id[0].toLocaleUpperCase("en-US") : "?";
}

interface MarkSpec {
	// Inset of the glyph inside the 24-unit box, matching the Go `pad` fraction.
	pad: number;
	// The art's own viewBox. PNG marks furnish their own crop box.
	box?: string;
	// Ink for monochrome paths. Chromatic marks carry their colour.
	ink?: string;
	// PNG marks draw their embedded artwork instead of a path.
	image?: string;
	// Monochrome PNG marks receive CSS dark-ink filtering on light surfaces.
	mono?: boolean;
}

const SPECS: Record<string, MarkSpec> = {
	claude: { pad: 0.1, box: "0 0 248 248", ink: "#D97757" },
	kiro: { pad: 0.11, box: "0 0 256 256", image: kiroUrl },
	// The quota readers still report "codex"; OpenAI's blossom replaces the old mark.
	codex: { pad: 0.09, box: "0 0 180 180", ink: "var(--quota-mark-ink, #18181b)" },
	opendesign: { pad: 0.13, box: "28 28 200 200", image: openDesignUrl, mono: true },
	copilot: { pad: 0.11, box: "0 0 24 24", ink: "var(--quota-mark-ink, #18181b)" },
	devin: { pad: 0.12, box: "70 50.12 286.54 326.04", ink: "var(--quota-mark-muted-ink, #52525b)" },
	antigravity: { pad: 0.12, box: "46 44 162 162", image: antigravityUrl },
	grokbot: { pad: 0.13, box: "56 56 400 400", ink: "var(--quota-mark-ink, #18181b)" },
	commandcode: { pad: 0.12, box: "52 52 152 152", image: commandCodeUrl, mono: true },
	qoder: { pad: 0.12, box: "38 38 180 180", image: qoderUrl, mono: true },
	opencode: { pad: 0.14, box: "128 96 256 320", ink: "var(--quota-mark-ink, #18181b)" }
};

const PATHS: Record<string, string> = {
	claude: markClaude,
	codex: markChatGPT,
	copilot: markCopilot,
	devin: markDevin,
	grokbot: markGrok
};

const glyph = (id: string, box: number): JSX.Element => {
	const at = (24 - box) / 2;
	const spec = SPECS[id];
	if (spec.image) {
		return (
			<svg x={at} y={at} width={box} height={box} viewBox={spec.box ?? "0 0 256 256"}>
				<image
					href={spec.image}
					x="0"
					y="0"
					width="256"
					height="256"
					style={spec.mono ? { filter: "var(--quota-mark-mono-filter, brightness(0) opacity(0.92))" } : undefined}
				/>
			</svg>
		);
	}
	if (id === "opencode") {
		return (
			<svg x={at} y={at} width={box} height={box} viewBox={spec.box}>
				<path d={markOpenCodeInner} fill="var(--quota-mark-inner-ink, #9A9AA0)" />
				<path d={markOpenCodeOuter} fill={spec.ink} fillRule="evenodd" clipRule="evenodd" />
			</svg>
		);
	}
	return (
		<svg x={at} y={at} width={box} height={box} viewBox={spec.box}>
			<path d={PATHS[id]} fill={spec.ink} />
		</svg>
	);
};

// The bare agent mark: no tile, no plate, no border. It is 24 units square and
// scales to whatever size its parent gives it.
export function AgentMark({ id }: { id: string }): JSX.Element {
	const spec = SPECS[id];
	const box = 24 * (1 - 2 * (spec?.pad ?? 0.1));
	return (
		<svg
			viewBox="0 0 24 24"
			width="100%"
			height="100%"
			aria-label={agentName(id)}
			role="img"
		>
			{spec ? (
				glyph(id, box)
			) : (
				<text
					x="12"
					y="16.5"
					textAnchor="middle"
					fontSize="12"
					fill="#D4D8E0"
				>
					{initials(id)}
				</text>
			)}
		</svg>
	);
}
