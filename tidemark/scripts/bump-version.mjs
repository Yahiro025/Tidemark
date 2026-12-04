import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const version = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
	console.error("Usage: node tidemark/scripts/bump-version.mjs <major.minor.patch>");
	process.exit(1);
}

// Repository root: the native crate lives beside `tidemark/`, not inside it.
const root = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");

function updateCargoToml() {
	const path = resolve(root, "tidemark-native/Cargo.toml");
	const content = readFileSync(path, "utf8");
	writeFileSync(path, content.replace(/^version = "[^"]*"/m, `version = "${version}"`));
}

function updateCargoLock() {
	const path = resolve(root, "tidemark-native/Cargo.lock");
	const content = readFileSync(path, "utf8");
	writeFileSync(
		path,
		content.replace(
			/(\[\[package\]\]\r?\nname = "tidemark-native"\r?\nversion = ")[^"]*(")/,
			`$1${version}$2`
		)
	);
}

updateCargoToml();
updateCargoLock();

console.log(`Bumped tidemark-native/Cargo.toml and Cargo.lock to ${version}`);
