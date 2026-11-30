import { ArrowLeft, Camera, ChevronRight, EyeOff, Play, Settings } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import type { AdditionsSettings, ToolMenuId } from "../additionsTypes";
import { PresentationPrivacyPanel } from "../privacy/PresentationPrivacyPanel";
import { CameraQuickCheckPanel } from "../camera/CameraQuickCheckPanel";
import { PrompterPanel } from "../prompter/PrompterPanel";

interface FlatToolMenuProps {
	settings: AdditionsSettings;
	activeTool: ToolMenuId | null;
	onSelectTool: (tool: ToolMenuId | null) => void;
	onCloseTools: () => void;
	isVisible: boolean;
	privacyActive: boolean;
	wdaApplied: boolean;
	onTogglePrivacy: () => void;
}

const noFocus = {
	tabIndex: -1 as const,
	onMouseDown: (e: React.MouseEvent) => e.preventDefault()
};

const TOOL_TITLES: Record<ToolMenuId, string> = {
	privacy: "Presentation Privacy",
	camera: "Camera Check",
	prompter: "Prompter"
};

export function FlatToolMenu({
	settings,
	activeTool,
	onSelectTool,
	onCloseTools,
	isVisible,
	privacyActive,
	wdaApplied,
	onTogglePrivacy
}: FlatToolMenuProps) {
	if (activeTool) {
		// Camera & Prompter render their own Guided Focus header with Back, so skip outer Back bar for them.
		const ownsFocusHeader = activeTool === "camera" || activeTool === "prompter";
		return (
			<div className="additions-body">
				{!ownsFocusHeader && (
					<div className="additions-focus-nav">
						<button
							type="button"
							{...noFocus}
							className="additions-back-btn"
							onClick={() => onSelectTool(null)}
						>
							<ArrowLeft size={12} />
							<span>Tools</span>
						</button>
						<span className="additions-muted">{TOOL_TITLES[activeTool]}</span>
					</div>
				)}

				{activeTool === "privacy" && settings.presentationEnabled && (
					<PresentationPrivacyPanel
						privacyActive={privacyActive}
						wdaEnabled={settings.wdaCaptureExclusion}
						wdaApplied={wdaApplied}
						onTogglePrivacy={onTogglePrivacy}
					/>
				)}
				{activeTool === "camera" && settings.cameraEnabled && (
					<CameraQuickCheckPanel
						enabled={settings.cameraEnabled}
						isVisible={isVisible}
						privacyActive={privacyActive}
						onBack={() => onSelectTool(null)}
					/>
				)}
				{activeTool === "prompter" && settings.prompterEnabled && (
					<PrompterPanel
						privacyActive={privacyActive}
						isVisible={isVisible}
						onBack={() => onSelectTool(null)}
					/>
				)}
			</div>
		);
	}

	const rows: Array<{ id: ToolMenuId; title: string; sub: string; icon: React.ReactNode }> = [];
	if (settings.presentationEnabled) {
		rows.push({
			id: "privacy",
			title: "Presentation Privacy",
			sub: privacyActive ? "Active · 5 categories hidden" : "Off",
			icon: <EyeOff size={14} />
		});
	}
	if (settings.cameraEnabled) {
		rows.push({
			id: "camera",
			title: "Camera Check",
			sub: privacyActive ? "Blocked while Privacy active" : "Mirrored preview",
			icon: <Camera size={14} />
		});
	}
	if (settings.prompterEnabled) {
		rows.push({
			id: "prompter",
			title: "Prompter",
			sub: privacyActive ? "Blocked while Privacy active" : "Chunked notes (paused)",
			icon: <Play size={14} />
		});
	}

	return (
		<div className="additions-body" data-testid="flat-tools-menu">
			<div className="additions-focus-nav">
				<button type="button" {...noFocus} className="additions-back-btn" onClick={onCloseTools}>
					<ArrowLeft size={12} />
					<span>Back to Quotas</span>
				</button>
				<div style={{ display: "flex", alignItems: "center", gap: 8 }}>
					<span className="additions-muted">Optional Tools</span>
					<button
						type="button"
						{...noFocus}
						className="additions-back-btn"
						aria-label="Open Bloom settings"
						onClick={() => {
							void invoke("open_settings_window").catch(() => {});
						}}
					>
						<Settings size={12} />
						<span>Settings</span>
					</button>
				</div>
			</div>
			<div className="additions-flat-list">
				{rows.map((row) => (
					<button
						key={row.id}
						type="button"
						{...noFocus}
						className="additions-flat-row"
						onClick={() => onSelectTool(row.id)}
					>
						{row.icon}
						<span className="additions-row-text">
							<span className="additions-row-title">{row.title}</span>
							<span className="additions-row-sub">{row.sub}</span>
						</span>
						<ChevronRight size={13} />
					</button>
				))}
			</div>
		</div>
	);
}
