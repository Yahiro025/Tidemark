import { Layers } from "lucide-react";

interface ShelfAdditionsBarProps {
	totalUnderlyingRefs: number;
	selectMode: boolean;
	selectedFileCount: number;
	hasAnyStack: boolean;
	batchEnabled: boolean;
	onToggleSelectMode: () => void;
	onCreateStack: () => void;
	onUngroupAll: () => void;
}

const noFocus = {
	tabIndex: -1 as const,
	onMouseDown: (e: React.MouseEvent) => e.preventDefault()
};

export function ShelfAdditionsBar({
	totalUnderlyingRefs,
	selectMode,
	selectedFileCount,
	hasAnyStack,
	batchEnabled,
	onToggleSelectMode,
	onCreateStack,
	onUngroupAll
}: ShelfAdditionsBarProps) {
	if (!batchEnabled) {
		return null;
	}

	return (
		<div className="shelf-additions-bar" data-testid="feature-batch-shelf-A">
			<span className="additions-muted additions-tabular" data-testid="batch-cap-A">
				{totalUnderlyingRefs}/10 files
			</span>
			<div className="shelf-additions-pills">
				{batchEnabled && (
					<button
						type="button"
						{...noFocus}
						className={`shelf-inline-pill${selectMode ? " active" : ""}`}
						data-testid="batch-select-A"
						onClick={onToggleSelectMode}
					>
						{selectMode ? "Done" : "Select"}
					</button>
				)}
				{batchEnabled && selectMode && (
					<button
						type="button"
						{...noFocus}
						className="shelf-inline-pill"
						data-testid="batch-create-A"
						disabled={selectedFileCount < 2}
						onClick={onCreateStack}
					>
						<Layers size={11} />
						<span>Stack ({selectedFileCount})</span>
					</button>
				)}
				{batchEnabled && hasAnyStack && (
					<button
						type="button"
						{...noFocus}
						className="shelf-inline-pill"
						onClick={onUngroupAll}
					>
						Ungroup
					</button>
				)}
			</div>
		</div>
	);
}
