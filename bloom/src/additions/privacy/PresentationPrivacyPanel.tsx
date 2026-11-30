import { Eye, EyeOff } from "lucide-react";
import { PRIVACY_CATEGORIES } from "./privacyRedaction";

interface PresentationPrivacyPanelProps {
	privacyActive: boolean;
	wdaEnabled: boolean;
	wdaApplied: boolean;
	onTogglePrivacy: () => void;
}

const noFocus = {
	tabIndex: -1 as const,
	onMouseDown: (e: React.MouseEvent) => e.preventDefault()
};

export function PresentationPrivacyPanel({
	privacyActive,
	wdaEnabled,
	wdaApplied,
	onTogglePrivacy
}: PresentationPrivacyPanelProps) {
	return (
		<div className="additions-body" data-testid="feature-presentation-privacy-B">
			<div
				className="additions-spotlight"
				data-testid="privacy-sample-B"
				data-privacy={privacyActive ? "active" : "off"}
			>
				<div className="additions-preview-head">
					<span className="additions-preview-title">Private Categories (5)</span>
					<span className="additions-state-tag">
						{privacyActive ? "Substituted" : "Visible"}
					</span>
				</div>
				<div className="additions-privacy-list">
					{PRIVACY_CATEGORIES.map((cat) => (
						<div key={cat.key} className="additions-privacy-line">
							<span className="additions-muted">{cat.key}</span>
							<span>{privacyActive ? cat.redactedExample : cat.visibleExample}</span>
						</div>
					))}
				</div>
			</div>

			<div className="additions-commit-bar">
				<span className="additions-muted">
					{wdaEnabled
						? wdaApplied
							? "Display capture exclusion active"
							: "Capture exclusion arms when enabled"
						: "Redacts Bloom UI & stops Camera/Prompter"}
				</span>
				<button
					type="button"
					{...noFocus}
					className="additions-btn additions-btn-primary"
					data-testid="privacy-toggle-B"
					aria-pressed={privacyActive}
					onClick={onTogglePrivacy}
				>
					{privacyActive ? <Eye size={13} /> : <EyeOff size={13} />}
					<span>{privacyActive ? "Disable Privacy" : "Enable Privacy"}</span>
				</button>
			</div>
		</div>
	);
}
