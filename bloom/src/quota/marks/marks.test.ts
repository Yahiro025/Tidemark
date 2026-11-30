import { describe, expect, test } from "bun:test";
import { AgentMark, agentColor, agentName, initials } from "./index";

const IDS = [
	"claude",
	"kiro",
	"codex",
	"opendesign",
	"copilot",
	"devin",
	"antigravity",
	"grokbot",
	"commandcode",
	"qoder",
	"opencode"
];

describe("agentName", () => {
	test("gives the eleven exact names", () => {
		expect(IDS.map(agentName)).toEqual([
			"Claude",
			"Kiro",
			"Codex",
			"Open Design",
			"Copilot",
			"Devin",
			"Antigravity",
			"Grok Bot",
			"Command Code",
			"Qoder",
			"OpenCode"
		]);
	});
});

describe("initials", () => {
	test("capitalises the first letter, matching marks.Initials", () => {
		expect(initials("foo")).toBe("F");
		expect(initials("")).toBe("?");
	});
});

describe("agentColor", () => {
	test("gives agents their identity accents", () => {
		const colors = IDS.map(agentColor);
		// Most marks are bare white glyphs, so they share one accent; only the
		// chromatic brands and the two secondary gray marks differ.
		expect(new Set(colors).size).toBe(5);
		expect(agentColor("claude")).toBe("#D97757");
		expect(agentColor("kiro")).toBe("#9046FF");
		expect(agentColor("codex")).toBe("#F2F4F7");
		expect(agentColor("devin")).toBe("#A8A3AE");
		expect(agentColor("foo")).toBe("#35e8ff");
	});
});

describe("AgentMark", () => {
	test("renders a mark for every agent and falls back for unknown ids", () => {
		for (const id of [...IDS, "foo"]) {
			const el = AgentMark({ id });
			expect(el).toBeTruthy();
			expect(el.props["aria-label"]).toBe(agentName(id));
		}
	});
});
