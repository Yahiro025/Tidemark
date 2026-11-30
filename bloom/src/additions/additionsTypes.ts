export const ADDITION_SETTING_KEYS = {
	quotaWatchEnabled: "bloom-quota-watch-enabled",
	shelfBatchEnabled: "bloom-shelf-batch-enabled",
	presentationEnabled: "bloom-presentation-enabled",
	wdaCaptureExclusion: "bloom-wda-capture-exclusion",
	cameraEnabled: "bloom-camera-enabled",
	prompterEnabled: "bloom-prompter-enabled"
} as const;

export interface AdditionsSettings {
	quotaWatchEnabled: boolean;
	shelfBatchEnabled: boolean;
	presentationEnabled: boolean;
	wdaCaptureExclusion: boolean;
	cameraEnabled: boolean;
	prompterEnabled: boolean;
}

export const DEFAULT_ADDITIONS_SETTINGS: AdditionsSettings = {
	quotaWatchEnabled: false,
	shelfBatchEnabled: false,
	presentationEnabled: false,
	wdaCaptureExclusion: false,
	cameraEnabled: false,
	prompterEnabled: false
};

export interface AdditionsSettingsController {
	values: AdditionsSettings;
	toggleBool: (key: BooleanAdditionKey) => void;
}

export type BooleanAdditionKey =
	| "quotaWatchEnabled"
	| "shelfBatchEnabled"
	| "presentationEnabled"
	| "wdaCaptureExclusion"
	| "cameraEnabled"
	| "prompterEnabled";

export type QuotaWatchStatus = "idle" | "armed" | "ready";

export interface QuotaWatchEntry {
	status: QuotaWatchStatus;
	triggeredAt?: number;
}

export interface ShelfStackGroup {
	id: string;
	name: string;
	memberIds: string[];
}

export type ToolMenuId = "privacy" | "camera" | "prompter";

export interface NoticeToast {
	id: string;
	kind: "quota" | "info";
	title: string;
	createdAt: number;
}

export function anyToolsEnabled(v: AdditionsSettings): boolean {
	return v.presentationEnabled || v.cameraEnabled || v.prompterEnabled;
}
