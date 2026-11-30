export interface PrivacyCategoryPreview {
	key: string;
	visibleExample: string;
	redactedExample: string;
}

export const PRIVACY_CATEGORIES: readonly PrivacyCategoryPreview[] = [
	{
		key: "Agent sessions",
		visibleExample: "Session & repo path",
		redactedExample: "Claude session · [Hidden]"
	},
	{
		key: "Quota values",
		visibleExample: "Usage % & reset",
		redactedExample: "•• · Hidden"
	},
	{
		key: "Shelf items",
		visibleExample: "Filenames & text clips",
		redactedExample: "Hidden file / [Text hidden]"
	},
	{
		key: "Meeting titles",
		visibleExample: "Calendar event title",
		redactedExample: "Upcoming meeting"
	},
	{
		key: "Camera & prompter",
		visibleExample: "Live feed & notes",
		redactedExample: "Stopped immediately"
	}
];

export function redactWorkspacePath(cwd: string | null | undefined, privacyActive: boolean): string {
	if (!cwd) return "No workspace reported";
	if (!privacyActive) return cwd;
	return "[Workspace hidden]";
}

export function redactAgentSessionLabel(sessionId: string, privacyActive: boolean): string {
	if (privacyActive) return "Claude session (hidden)";
	const shortId = sessionId.slice(0, 8);
	return shortId ? `Claude · ${shortId}` : "Claude session";
}

export function redactShelfItemName(name: string, type: "file" | "text", privacyActive: boolean): string {
	if (!privacyActive) return name;
	return type === "text" ? "Hidden text clip" : "Hidden file";
}

export function redactShelfText(text: string, privacyActive: boolean): string {
	if (!privacyActive) return text;
	return "[Text hidden during presentation]";
}

export function redactMeetingTitle(title: string, privacyActive: boolean): string {
	if (!privacyActive) return title;
	return "Upcoming meeting";
}

export function redactClipboardPreview(text: string, privacyActive: boolean): string {
	if (!privacyActive) return text;
	return "[Clipboard preview hidden during presentation]";
}
