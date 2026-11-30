import { useState } from "react";
import { ArrowLeft, Bell, Check, ChevronRight } from "lucide-react";
import { AgentMark, agentName } from "../../quota/marks";
import type { QuotaAgent } from "../../quota/protocol";
import type { QuotaWatchEntry } from "../additionsTypes";

/** Returns true when a fresh reading has all restricting windows strictly below 100%. */
export function isAgentQuotaReady(agent: QuotaAgent): boolean {
	if (agent.state !== "ok") return false;
	const windows = agent.windows ?? [];
	if (windows.length > 0) {
		if (!windows.every((w) => w.used < 100)) return false;
	} else if (typeof agent.used !== "number" || agent.used >= 100) {
		return false;
	}
	if (typeof agent.used === "number" && agent.used >= 100) return false;
	return true;
}

export function evaluateQuotaWatches(
	current: Record<string, QuotaWatchEntry>,
	readings: QuotaAgent[],
	nowMs: number
): { next: Record<string, QuotaWatchEntry>; newlyReadyIds: string[] } {
	let changed = false;
	const next: Record<string, QuotaWatchEntry> = { ...current };
	const newlyReadyIds: string[] = [];

	for (const [id, entry] of Object.entries(current)) {
		if (entry.status !== "armed") continue;
		const reading = readings.find((r) => r.id === id);
		if (!reading) continue;
		if (isAgentQuotaReady(reading)) {
			next[id] = { status: "ready", triggeredAt: nowMs };
			newlyReadyIds.push(id);
			changed = true;
		}
	}
	return { next: changed ? next : current, newlyReadyIds };
}

interface QuotaWatchSectionProps {
	agent: QuotaAgent;
	entry?: QuotaWatchEntry;
	privacyActive: boolean;
	onArm: (agentId: string) => void;
	onDisarm: (agentId: string) => void;
}

const noFocus = {
	tabIndex: -1 as const,
	onMouseDown: (e: React.MouseEvent) => e.preventDefault()
};

function watchLabel(status: QuotaWatchEntry["status"]): string {
	switch (status) {
		case "armed":
			return "Watching for < 100%";
		case "ready":
			return "Ready (Disarmed)";
		default:
			return "Off";
	}
}

export function QuotaWatchSection({
	agent,
	entry,
	privacyActive,
	onArm,
	onDisarm
}: QuotaWatchSectionProps) {
	const [inFocusStage, setInFocusStage] = useState(false);
	const status = entry?.status ?? "idle";
	const displayName = privacyActive ? "Agent" : agentName(agent.id);
	const windowSummary = privacyActive
		? "Restricting windows hidden"
		: (agent.windows?.length ?? 0) > 0
			? agent.windows!.map((w) => `${w.label}: ${Math.round(w.used)}%`).join(" · ")
			: typeof agent.used === "number"
				? `Used: ${Math.round(agent.used)}%`
				: "No active usage percentage yet";

	if (!inFocusStage) {
		return (
			<div style={{ marginTop: 6 }} data-testid="feature-quota-watch-C">
				<button
					type="button"
					{...noFocus}
					className="additions-flat-row"
					style={{ padding: "6px 8px" }}
					onClick={() => setInFocusStage(true)}
				>
					{status === "ready" ? <Check size={13} /> : <Bell size={13} />}
					<span className="additions-row-text">
						<span className="additions-row-title">Quota-Ready Watch</span>
						<span className="additions-row-sub" data-testid="quota-watch-status-C">
							{watchLabel(status)}
						</span>
					</span>
					<ChevronRight size={13} />
				</button>
			</div>
		);
	}

	return (
		<div className="additions-body" style={{ marginTop: 6 }} data-testid="feature-quota-watch-C">
			<div className="additions-focus-nav">
				<button
					type="button"
					{...noFocus}
					className="additions-back-btn"
					onClick={() => setInFocusStage(false)}
				>
					<ArrowLeft size={12} />
					<span>Back</span>
				</button>
				<span className="additions-state-tag" data-testid="quota-watch-status-C">
					{watchLabel(status)}
				</span>
			</div>

			<div className="additions-spotlight">
				<div style={{ display: "flex", alignItems: "center", gap: 9 }}>
					<span
						style={{
							width: 24,
							height: 24,
							display: "inline-flex",
							alignItems: "center",
							justifyContent: "center"
						}}
					>
						{privacyActive ? "•" : <AgentMark id={agent.id} />}
					</span>
					<div className="additions-row-text">
						<span className="additions-preview-title">{displayName} Ready Watch</span>
						<span className="additions-row-sub">
							Alerts once &amp; disarms when all restricting windows &lt; 100% on a fresh reading
						</span>
					</div>
				</div>
				<div className="additions-muted additions-tabular">{windowSummary}</div>
			</div>

			<button
				type="button"
				{...noFocus}
				className="additions-btn additions-btn-primary additions-btn-full"
				data-testid="quota-watch-arm-C"
				onClick={() => (status === "armed" ? onDisarm(agent.id) : onArm(agent.id))}
			>
				{status === "ready" ? (
					<>
						<Check size={13} />
						<span>Ready (Disarmed) · Re-arm</span>
					</>
				) : status === "armed" ? (
					"Disarm Watch"
				) : (
					"Arm Watch"
				)}
			</button>
		</div>
	);
}
