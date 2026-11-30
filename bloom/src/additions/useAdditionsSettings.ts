import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useSettingsSync } from "../hooks/useSettingsSync";
import {
	ADDITION_SETTING_KEYS,
	DEFAULT_ADDITIONS_SETTINGS,
	type AdditionsSettings,
	type AdditionsSettingsController,
	type BooleanAdditionKey
} from "./additionsTypes";

const BOOL_KEY_MAP: ReadonlyArray<[BooleanAdditionKey, string]> = [
	["quotaWatchEnabled", ADDITION_SETTING_KEYS.quotaWatchEnabled],
	["shelfBatchEnabled", ADDITION_SETTING_KEYS.shelfBatchEnabled],
	["presentationEnabled", ADDITION_SETTING_KEYS.presentationEnabled],
	["wdaCaptureExclusion", ADDITION_SETTING_KEYS.wdaCaptureExclusion],
	["cameraEnabled", ADDITION_SETTING_KEYS.cameraEnabled],
	["prompterEnabled", ADDITION_SETTING_KEYS.prompterEnabled]
];

const toBool = (raw: unknown): boolean => raw === true || raw === "true";

function safeLocalSet(key: string, value: string): void {
	try {
		localStorage.setItem(key, value);
	} catch {
		/* storage unavailable */
	}
}

export function useAdditionsSettings(): AdditionsSettingsController {
	const [values, setValues] = useState<AdditionsSettings>(DEFAULT_ADDITIONS_SETTINGS);

	useEffect(() => {
		let cancelled = false;
		invoke<Record<string, unknown>>("load_settings")
			.then((data) => {
				if (cancelled || !data || typeof data !== "object") return;
				const next: AdditionsSettings = { ...DEFAULT_ADDITIONS_SETTINGS };
				for (const [prop, storageKey] of BOOL_KEY_MAP) {
					const raw = data[storageKey];
					if (raw !== undefined && raw !== null) {
						next[prop] = toBool(raw);
						safeLocalSet(storageKey, String(next[prop]));
					}
				}
				setValues(next);
			})
			.catch((err) => {
				console.warn("Failed loading additions settings:", err);
			});
		return () => {
			cancelled = true;
		};
	}, []);

	const syncHandlers: Record<string, (value: unknown) => void> = {};
	for (const [prop, storageKey] of BOOL_KEY_MAP) {
		syncHandlers[storageKey] = (val: unknown) => {
			const parsed = toBool(val);
			setValues((prev) => ({ ...prev, [prop]: parsed }));
		};
	}

	useSettingsSync(syncHandlers, [], (removedKey) => {
		for (const [prop, storageKey] of BOOL_KEY_MAP) {
			if (storageKey === removedKey) {
				setValues((prev) => ({ ...prev, [prop]: false }));
				return;
			}
		}
	});

	const toggleBool = useCallback((prop: BooleanAdditionKey) => {
		setValues((prev) => {
			const nextVal = !prev[prop];
			const storageKey = ADDITION_SETTING_KEYS[prop];
			safeLocalSet(storageKey, String(nextVal));
			invoke("save_setting", { key: storageKey, value: String(nextVal) }).catch((err) =>
				console.warn("Failed saving addition setting:", storageKey, err)
			);
			return { ...prev, [prop]: nextVal };
		});
	}, []);

	return { values, toggleBool };
}
