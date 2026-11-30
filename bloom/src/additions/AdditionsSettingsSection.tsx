import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { Bell, Camera, EyeOff, Layers, Play, ShieldAlert } from "lucide-react";
import { SettingRow } from "../settings/SettingRow";
import type { AdditionsSettingsController } from "./additionsTypes";
import "./Additions.css";

interface AdditionsSettingsSectionProps {
	controller: AdditionsSettingsController;
}

export function AdditionsSettingsSection({ controller }: AdditionsSettingsSectionProps) {
	const { values, toggleBool } = controller;
	const [prompterText, setPrompterText] = useState("");

	useEffect(() => {
		invoke<string>("get_prompter_notes")
			.then(setPrompterText)
			.catch(() => {});
	}, []);

	const loadPrompterFromDisk = async () => {
		try {
			const selected = await open({
				multiple: false,
				title: "Load script (.txt or .md)",
				filters: [{ name: "Scripts", extensions: ["txt", "md"] }]
			});
			if (typeof selected === "string") {
				const loaded = await invoke<string>("load_prompter_file", { path: selected });
				setPrompterText(loaded);
			}
		} catch (err) {
			console.error("Failed loading script file:", err);
		}
	};

	return (
		<>
			<div className="setting-group-label">Additions (All Optional)</div>
			<div className="setting-group">
				<SettingRow
					icon={Bell}
					label="Quota-Ready Watch"
					desc="Notify once when an agent drops below 100% on a fresh check"
				>
					<label className="toggle-switch">
						<input
							type="checkbox"
							checked={values.quotaWatchEnabled}
							onChange={() => toggleBool("quotaWatchEnabled")}
						/>
						<span className="slider"></span>
					</label>
				</SettingRow>

				<SettingRow
					icon={Layers}
					label="Batch Shelf"
					desc="Select 2+ shelf files to group into a stack (preserves 10-item cap)"
				>
					<label className="toggle-switch">
						<input
							type="checkbox"
							checked={values.shelfBatchEnabled}
							onChange={() => toggleBool("shelfBatchEnabled")}
						/>
						<span className="slider"></span>
					</label>
				</SettingRow>

				<SettingRow
					icon={EyeOff}
					label="Presentation Privacy"
					desc="Quick 1-click toggle to redact sessions, quotas, shelf, and meetings"
				>
					<label className="toggle-switch">
						<input
							type="checkbox"
							checked={values.presentationEnabled}
							onChange={() => toggleBool("presentationEnabled")}
						/>
						<span className="slider"></span>
					</label>
				</SettingRow>

				<SettingRow
					icon={ShieldAlert}
					label="Exclude from Screen Capture"
					desc="Apply Windows capture exclusion while Presentation Privacy is active"
				>
					<label className="toggle-switch">
						<input
							type="checkbox"
							checked={values.wdaCaptureExclusion}
							onChange={() => toggleBool("wdaCaptureExclusion")}
						/>
						<span className="slider"></span>
					</label>
				</SettingRow>

				<SettingRow
					icon={Camera}
					label="Camera Quick Check"
					desc="On-demand mirrored framing check (immediately stops hardware on exit)"
				>
					<label className="toggle-switch">
						<input
							type="checkbox"
							checked={values.cameraEnabled}
							onChange={() => toggleBool("cameraEnabled")}
						/>
						<span className="slider"></span>
					</label>
				</SettingRow>

				<SettingRow
					icon={Play}
					label="Ephemeral Prompter"
					desc="Paused chunked plaintext teleprompter"
					divider={values.prompterEnabled}
				>
					<label className="toggle-switch">
						<input
							type="checkbox"
							checked={values.prompterEnabled}
							onChange={() => toggleBool("prompterEnabled")}
						/>
						<span className="slider"></span>
					</label>
				</SettingRow>

				{values.prompterEnabled && (
					<div className="settings-prompter-box">
						<div className="settings-path-controls" style={{ justifyContent: "space-between" }}>
							<span className="setting-desc">Ephemeral Script (in memory only, cleared on exit)</span>
							<div className="settings-path-controls">
								<button type="button" className="settings-action-btn" onClick={loadPrompterFromDisk}>
									Load .txt/.md
								</button>
								<button
									type="button"
									className="settings-action-btn"
									onClick={() => {
										setPrompterText("");
										invoke("clear_prompter_notes").catch(() => {});
									}}
								>
									Clear
								</button>
							</div>
						</div>
						<textarea
							className="settings-prompter-textarea"
							placeholder="Type or paste talking points separated by blank lines..."
							value={prompterText}
							onChange={(e) => {
								const next = e.target.value;
								setPrompterText(next);
								invoke("set_prompter_notes", { text: next }).catch(() => {});
							}}
						/>
					</div>
				)}
			</div>
		</>
	);
}
