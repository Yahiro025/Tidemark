import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import path from "node:path";
import { QUOTA_AGENT_IDS } from "./index";

function readGoItemAll(): string[] {
	const goPath = path.resolve(import.meta.dir, "../../../../quota/quota.go");
	const src = readFileSync(goPath, "utf8");
	const constants = new Map<string, string>();
	for (const match of src.matchAll(/\b(Item[A-Za-z0-9_]+)\s*=\s*"([^"]+)"/g)) {
		constants.set(match[1], match[2]);
	}
	const itemAllMatch = src.match(/var\s+ItemAll\s*=\s*\[[^\]]*\]string\{([^}]+)\}/);
	if (!itemAllMatch) {
		throw new Error(`Could not locate var ItemAll in ${goPath}`);
	}
	return itemAllMatch[1]
		.split(",")
		.map((token) => token.trim())
		.filter(Boolean)
		.map((token) => {
			if (token.startsWith('"') && token.endsWith('"')) {
				return token.slice(1, -1);
			}
			const resolved = constants.get(token);
			if (!resolved) {
				throw new Error(`Unresolved ItemAll token ${token} in ${goPath}`);
			}
			return resolved;
		});
}

describe("Go and Bloom quota roster parity", () => {
	test("QUOTA_AGENT_IDS matches quota/quota.go ItemAll in exact IDs and order", () => {
		const goIds = readGoItemAll();
		try {
			expect(QUOTA_AGENT_IDS).toEqual(goIds);
		} catch (err) {
			throw new Error(
				`Agent roster mismatch between quota/quota.go (ItemAll) and bloom/src/quota/marks/index.tsx (NAMES / QUOTA_AGENT_IDS). Keep both rosters identical.\n${String(err)}`
			);
		}
	});
});
