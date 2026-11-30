import { describe, expect, test } from "bun:test";
import {
	ADDITION_SETTING_KEYS,
	DEFAULT_ADDITIONS_SETTINGS,
	anyToolsEnabled,
	type NoticeToast,
	type QuotaWatchEntry
} from "./additionsTypes";
import {
	NOTICE_TTL_MS,
	dismissNotice,
	enqueueNotice,
	pruneExpiredNotices
} from "./noticeQueue";
import {
	PRIVACY_CATEGORIES,
	redactAgentSessionLabel,
	redactClipboardPreview,
	redactMeetingTitle,
	redactShelfItemName,
	redactShelfText,
	redactWorkspacePath
} from "./privacy/privacyRedaction";
import {
	evaluateQuotaWatches,
	isAgentQuotaReady
} from "./quota/QuotaWatchSection";
import { splitPrompterChunks } from "./prompter/PrompterPanel";

describe("DEFAULT_ADDITIONS_SETTINGS & anyToolsEnabled", () => {
	test("defaults all 6 boolean toggles to false", () => {
		expect(Object.keys(ADDITION_SETTING_KEYS)).toHaveLength(6);
		expect(DEFAULT_ADDITIONS_SETTINGS).toEqual({
			quotaWatchEnabled: false,
			shelfBatchEnabled: false,
			presentationEnabled: false,
			wdaCaptureExclusion: false,
			cameraEnabled: false,
			prompterEnabled: false
		});
		expect(anyToolsEnabled(DEFAULT_ADDITIONS_SETTINGS)).toBe(false);
	});

	test("anyToolsEnabled stays false for non-menu sub-flags and turns true for any tool menu flag", () => {
		expect(
			anyToolsEnabled({
				...DEFAULT_ADDITIONS_SETTINGS,
				quotaWatchEnabled: true,
				shelfBatchEnabled: true,
				wdaCaptureExclusion: true
			})
		).toBe(false);

		expect(
			anyToolsEnabled({
				...DEFAULT_ADDITIONS_SETTINGS,
				presentationEnabled: true
			})
		).toBe(true);
		expect(
			anyToolsEnabled({
				...DEFAULT_ADDITIONS_SETTINGS,
				prompterEnabled: true
			})
		).toBe(true);
	});
});

describe("noticeQueue", () => {
	const mkNotice = (id: string, createdAt: number): NoticeToast => ({
		id,
		kind: "info",
		title: `Notice ${id}`,
		createdAt
	});

	test("enqueueNotice deduplicates by id, prepends newest, and caps at 2", () => {
		let q: NoticeToast[] = [];
		q = enqueueNotice(q, mkNotice("a", 1000));
		q = enqueueNotice(q, mkNotice("b", 2000));
		expect(q.map((x) => x.id)).toEqual(["b", "a"]);

		// Re-enqueuing "a" moves it to front without duplicating
		q = enqueueNotice(q, mkNotice("a", 2500));
		expect(q.map((x) => x.id)).toEqual(["a", "b"]);

		// Adding a 3rd item drops the oldest beyond cap 2
		q = enqueueNotice(q, mkNotice("c", 3000));
		expect(q.map((x) => x.id)).toEqual(["c", "a"]);
	});

	test("dismissNotice and pruneExpiredNotices remove matching or expired notices", () => {
		const q = [mkNotice("fresh", 5000), mkNotice("stale", 1000)];
		expect(dismissNotice(q, "fresh").map((x) => x.id)).toEqual(["stale"]);
		expect(
			pruneExpiredNotices(q, 1000 + NOTICE_TTL_MS).map((x) => x.id)
		).toEqual(["fresh"]);
	});
});

describe("privacyRedaction", () => {
	test("exposes 5 privacy categories and redacts only when privacyActive is true", () => {
		expect(PRIVACY_CATEGORIES).toHaveLength(5);

		expect(redactWorkspacePath("C:\\repo\\secret", false)).toBe("C:\\repo\\secret");
		expect(redactWorkspacePath("C:\\repo\\secret", true)).toBe("[Workspace hidden]");
		expect(redactWorkspacePath(null, false)).toBe("No workspace reported");

		expect(redactAgentSessionLabel("abcdef123456", false)).toBe("Claude · abcdef12");
		expect(redactAgentSessionLabel("abcdef123456", true)).toBe("Claude session (hidden)");

		expect(redactShelfItemName("invoice.pdf", "file", false)).toBe("invoice.pdf");
		expect(redactShelfItemName("invoice.pdf", "file", true)).toBe("Hidden file");
		expect(redactShelfItemName("token", "text", true)).toBe("Hidden text clip");

		expect(redactShelfText("secret note", false)).toBe("secret note");
		expect(redactShelfText("secret note", true)).toBe("[Text hidden during presentation]");

		expect(redactMeetingTitle("1:1 with Alex", false)).toBe("1:1 with Alex");
		expect(redactMeetingTitle("1:1 with Alex", true)).toBe("Upcoming meeting");

		expect(redactClipboardPreview("https://example.com", false)).toBe("https://example.com");
		expect(redactClipboardPreview("https://example.com", true)).toBe(
			"[Clipboard preview hidden during presentation]"
		);
	});
});

describe("QuotaWatchSection helpers", () => {
	test("isAgentQuotaReady requires state ok and all restricting windows < 100", () => {
		expect(isAgentQuotaReady({ id: "claude", state: "waiting", used: 20 })).toBe(false);
		expect(isAgentQuotaReady({ id: "claude", state: "failed", used: 20 })).toBe(false);
		expect(isAgentQuotaReady({ id: "claude", state: "ok", used: 100 })).toBe(false);
		expect(
			isAgentQuotaReady({
				id: "claude",
				state: "ok",
				used: 80,
				windows: [
					{ label: "5h", used: 80 },
					{ label: "Week", used: 100 }
				]
			})
		).toBe(false);
		expect(
			isAgentQuotaReady({
				id: "claude",
				state: "ok",
				used: 72,
				windows: [
					{ label: "5h", used: 72 },
					{ label: "Week", used: 45 }
				]
			})
		).toBe(true);
	});

	test("evaluateQuotaWatches fires once when armed agent becomes ready and disarms to ready", () => {
		const initial: Record<string, QuotaWatchEntry> = {
			claude: { status: "armed" },
			codex: { status: "armed" }
		};
		const step1 = evaluateQuotaWatches(
			initial,
			[
				{ id: "claude", state: "ok", used: 100, windows: [{ label: "5h", used: 100 }] },
				{ id: "codex", state: "ok", used: 40, windows: [{ label: "5h", used: 40 }] }
			],
			5000
		);
		expect(step1.newlyReadyIds).toEqual(["codex"]);
		expect(step1.next.codex).toEqual({ status: "ready", triggeredAt: 5000 });
		expect(step1.next.claude).toEqual({ status: "armed" });

		// Subsequent evaluation does not re-trigger already-ready codex
		const step2 = evaluateQuotaWatches(
			step1.next,
			[
				{ id: "claude", state: "ok", used: 100, windows: [{ label: "5h", used: 100 }] },
				{ id: "codex", state: "ok", used: 40, windows: [{ label: "5h", used: 40 }] }
			],
			6000
		);
		expect(step2.newlyReadyIds).toEqual([]);
	});
});

describe("splitPrompterChunks", () => {
	test("splits paragraphs, normalizes whitespace, and wraps long blocks near 220 chars", () => {
		expect(splitPrompterChunks("   \r\n  ")).toEqual([]);
		expect(splitPrompterChunks("First paragraph.\r\n\r\nSecond   paragraph.")).toEqual([
			"First paragraph.",
			"Second paragraph."
		]);

		const longBlock = Array.from({ length: 60 }, (_, i) => `word${i}`).join(" ");
		const chunks = splitPrompterChunks(longBlock);
		expect(chunks.length).toBeGreaterThan(1);
		for (const c of chunks) {
			expect(c.length).toBeLessThanOrEqual(220);
		}
	});
});
