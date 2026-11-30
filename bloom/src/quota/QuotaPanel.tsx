import { useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { AnimatePresence, animate, motion, useMotionValue, useMotionValueEvent, useReducedMotion, useTransform } from "framer-motion";
import { invoke } from "@tauri-apps/api/core";
import { ChevronDown, ChevronRight, Clock, EyeOff, Layers, Maximize2, Minimize2, Pin, RefreshCw, Wrench, X } from "lucide-react";
import { QuotaWatchSection } from "../additions/quota/QuotaWatchSection";
import type { QuotaWatchEntry } from "../additions/additionsTypes";
import "../additions/Additions.css";
import { band, type QuotaAgent, type QuotaResetCreditGrant } from "./protocol";
import { AgentMark, agentName } from "./marks";
import {
	agentRings,
	anyBusy,
	arcMetricRow,
	basis,
	defaultSelection,
	detailRows,
	groupDetailRows,
	type QuotaArcSide,
	type QuotaArcWindow,
	type QuotaMetricRow
} from "./quotaView";
import { useSlidingPad } from "./useSlidingPad";
import Counter from "../components/reactbits/Counter";
import ShinyText from "../components/reactbits/ShinyText";
import SpotlightCard from "../components/reactbits/SpotlightCard";
import "./QuotaSpace.css";

export interface QuotaPanelProps {
	readings: QuotaAgent[];
	selected: string | undefined;
	onSelect: (id: string) => void;
	pinned: boolean;
	onPin: (pinned: boolean) => void;
	// Collapses the whole space into the notch's own row, where the marks live.
	onCompact: () => void;
	onClose: () => void;
	// Replaces the empty state's subline when readings exist but every agent
	// is hidden in settings, so the panel does not claim to be waiting.
	emptyHint?: string;
	/** MyFinder's flat menu presentation; standalone keeps its ring row. */
	menu?: boolean;
	/** MyFinder menu compact chip-grid presentation. */
	compact?: boolean;
	/** Restores the expanded MyFinder menu from compact chip mode. */
	onExpand?: () => void;
	/** MyFinder menu only: root CSS px the window must keep free around the
	 *  content (pill offset below the window top, bottom room, borders). Added
	 *  to the content height when asking the host for a window height. */
	menuReserve?: number;
	/** Panel navigation for integrated mode. */
	onModeChange?: (mode: "quotas" | "music" | "timer") => void;
	/** Whether active media is available for the Music tab. */
	musicAvailable?: boolean;
	quotaWatchEnabled?: boolean;
	quotaWatches?: Record<string, QuotaWatchEntry>;
	onArmQuotaWatch?: (id: string) => void;
	onDisarmQuotaWatch?: (id: string) => void;
	privacyActive?: boolean;
	presentationEnabled?: boolean;
	onTogglePrivacy?: () => void;
	toolsAvailable?: boolean;
	toolsOpen?: boolean;
	onToggleTools?: () => void;
	toolsBody?: ReactNode;
	/** False suppresses the `set_quota_panel_height` reports: a popup the
	 *  host anchors itself (the taskbar strip's panel) must not resize the
	 *  notch window. Default true keeps the standalone notch behavior. */
	reportHeight?: boolean;
}

// Same ring paint as the standalone widget: green below 70, amber from 70,
// red from 90. Thresholds live in `band`; these are only paint.
const BAND_COLOR = {
	green: "#32D74B",
	amber: "#FFD60A",
	red: "#FF453A"
} as const;

// Text colors use CSS variables so light mode reaches >= 4.5:1 contrast
// while dark mode stays byte-identical to the original paint.
const BAND_TEXT_COLOR = {
	green: "var(--usage-normal-text, #32D74B)",
	amber: "var(--usage-warning-text, #FFD60A)",
	red: "var(--usage-critical-text, #FF453A)"
} as const;

// The standalone formats observed/last-good instants as HH:mm local time.
const timeText = (iso: string): string => {
	const d = new Date(iso);
	return Number.isNaN(d.getTime())
		? ""
		: d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
};

// DrawGroups in widget/paint.go lists every window label once, 5h first.
const groupLabels = (a: QuotaAgent): string[] => {
	const labels: string[] = [];
	for (const g of a.groups ?? []) {
		for (const w of g.windows) {
			if (labels.includes(w.label)) continue;
			if (w.label === "5h") labels.unshift(w.label);
			else labels.push(w.label);
		}
	}
	return labels;
};

const groupLabelName = (label: string): string =>
	label === "week" ? "Week" : label === "day" ? "Day" : label;

// Two asymmetric arcs on one circle: the short window owns the narrow upper
// arc and the long window the wide lower arc, matching the notch's ring mark.
// Gaps sit above the horizontal on each side, so the pair never reads as one
// continuous ring. pathLength=100 makes each dash array a plain percentage.
// The gap is a full pathLength, not the remainder: a cycle that sums to 100
// restarts exactly at the endpoint, and Chromium paints that round cap as a
// second dot at the end of the fill.
const RING_CENTER = 14;
const RING_RADIUS = 12;

const ringPoint = (degrees: number, radius = RING_RADIUS) => {
	const radians = (degrees * Math.PI) / 180;
	return {
		x: RING_CENTER + radius * Math.cos(radians),
		y: RING_CENTER + radius * Math.sin(radians)
	};
};

const ringArc = (start: number, sweep: number, radius = RING_RADIUS) => {
	const from = ringPoint(start, radius);
	const to = ringPoint(start + sweep, radius);
	const large = sweep > 180 ? 1 : 0;
	return `M ${from.x.toFixed(2)} ${from.y.toFixed(2)} A ${radius} ${radius} 0 ${large} 1 ${to.x.toFixed(2)} ${to.y.toFixed(2)}`;
};

const RING_UPPER = ringArc(-141, 94);
const RING_LOWER = ringArc(-27, 220);
// Invisible hit strokes sit just off the painted circle and stop short of
// each other. Each one spans its whole track, so a 0% fill keeps the same
// target, and the shortened ends keep the two zones from overlapping.
const RING_UPPER_HIT = ringArc(-140, 90, 13);
const RING_LOWER_HIT = ringArc(-23, 213, 11);

export interface QuotaRingArcHover {
	onEnter: (arc: QuotaArcSide, target: SVGPathElement) => void;
	active?: QuotaArcSide;
	testIdPrefix: string;
}

function Ring({
	short,
	long,
	stale,
	arcHover
}: {
	short: number | undefined;
	long: number | undefined;
	stale?: boolean;
	arcHover?: QuotaRingArcHover;
}) {
	const dim = stale ? 0.55 : undefined;
	const [animated, setAnimated] = useState(false);
	useEffect(() => {
		const raf = requestAnimationFrame(() => {
			setAnimated(true);
		});
		return () => cancelAnimationFrame(raf);
	}, []);
	const animClass = animated ? " qs-ring-animated" : "";
	const fill = (used: number | undefined, d: string, side: string) => {
		if (used === undefined) return null;
		const usedPct = Math.min(Math.max(Math.round(used), 0), 100);
		// Arc length is remaining headroom; the band still grades consumption.
		const leftPct = 100 - usedPct;
		if (leftPct === 0) return null;
		return (
			<path
				d={d}
				pathLength={100}
				className={`qs-ring-fill qs-ring-${side}${animClass}`}
				data-band={band(usedPct)}
				stroke={BAND_COLOR[band(usedPct)]}
				strokeDasharray={`${leftPct} 100`}
				opacity={dim}
			/>
		);
	};
	return (
		<svg
			viewBox="0 0 28 28"
			className="qs-ring-svg"
			aria-hidden="true"
			data-hot={arcHover?.active}
		>
			<path d={RING_UPPER} pathLength={100} className="qs-ring-track" data-arc="upper" />
			<path d={RING_LOWER} pathLength={100} className="qs-ring-track" data-arc="lower" />
			{fill(short, RING_UPPER, "upper")}
			{fill(long, RING_LOWER, "lower")}
			{arcHover && (
				<>
					<path
						d={RING_UPPER_HIT}
						className="qs-ring-hit"
						data-arc="upper"
						data-testid={`${arcHover.testIdPrefix}-upper`}
						onPointerEnter={(event) => arcHover.onEnter("upper", event.currentTarget)}
					/>
					<path
						d={RING_LOWER_HIT}
						className="qs-ring-hit"
						data-arc="lower"
						data-testid={`${arcHover.testIdPrefix}-lower`}
						onPointerEnter={(event) => arcHover.onEnter("lower", event.currentTarget)}
					/>
				</>
			)}
		</svg>
	);
}

// The arc pair with the agent's brand mark centred inside: the same tile
// the quota space draws per agent, reused by the collapsed hover badge. The
// taskbar passes `arcHover` so each arc gets a pointer target; every other
// surface keeps the decorative, pointer-neutral ring.
export function QuotaRingMark({ a, arcHover }: { a: QuotaAgent; arcHover?: QuotaRingArcHover }) {
	const { inner, outer } = agentRings(a);
	return (
		<span className="qs-ring">
			<Ring short={inner} long={outer} stale={a.state === "stale"} arcHover={arcHover} />
			<span className="qs-mark">
				<AgentMark id={a.id} />
			</span>
		</span>
	);
}

// MyFinder's 24px bar has no room for a ring around a legible logo, so there
// the housing itself is the gauge: one black capsule whose outline and tint
// fill left to right with the headline usage. `children` is the agent mark,
// which App.tsx owns because clicking it cycles agents.
export function QuotaChip({ a, children }: { a: QuotaAgent; children: ReactNode }) {
	const used = (a.state === "ok" || a.state === "stale") && typeof a.used === "number" ? Math.round(a.used) : undefined;
	const fill = used === undefined ? undefined : Math.min(Math.max(used, 0), 100);
	return (
		<span
			className="quota-chip"
			data-state={a.state}
			style={
				fill === undefined
					? undefined
					: ({ "--quota-fill": `${fill}%`, "--quota-color": BAND_COLOR[band(fill)] } as CSSProperties)
			}
		>
			{children}
			<span className="quota-chip-value">
				{used === undefined ? (
					"—"
				) : (
					<>
						<span>{used.toLocaleString()}</span>
						<span className="unit">%</span>
					</>
				)}
			</span>
		</span>
	);
}

const switchEase = [0.16, 1, 0.3, 1] as const;
const hoverNumber = new Intl.NumberFormat();
const creditNumber = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2, useGrouping: false });
const hoverExpiry = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

const resetDuration = (label: string): number | undefined => {
	if (/\b(?:session|5h)\b/i.test(label)) return 5 * 60 * 60 * 1000;
	if (/\b(?:week|weekly|7d)\b/i.test(label)) return 7 * 24 * 60 * 60 * 1000;
	// The subscription period is treated as 30 days: the reader reports only
	// the period end, so the pace marker needs an assumed window length.
	if (/\b(?:month|monthly|30d)\b/i.test(label)) return 30 * 24 * 60 * 60 * 1000;
	if (/\b(?:day|daily|24h)\b/i.test(label)) return 24 * 60 * 60 * 1000;
	return undefined;
};

const resetInstant = (agent: QuotaAgent, row: QuotaMetricRow): string | undefined =>
	agent.details?.find(
		(detail) => detail.label === row.label || detail.label.endsWith(` / ${row.label}`)
	)?.resetAt ?? (/^(?:session|5h)$/i.test(row.label) ? agent.reset5h : undefined);

const isFableRow = (row: QuotaMetricRow): boolean =>
	row.label === "Weekly · Fable" && typeof row.used === "number" && Number.isFinite(row.used);

const isCreditBalance = (row: QuotaMetricRow): boolean =>
	(/(?:^|\s)credits remaining$/i.test(row.label) || /^credits$/i.test(row.label)) &&
	/^\d+(?:\.\d+)?$/.test(row.value);

const formatCreditBalance = (value: string): string => {
	const amount = Number(value);
	return amount > 0 && amount < 0.01 ? `<${creditNumber.format(0.01)}` : creditNumber.format(amount);
};

const RESET_GRANT_NAMES: Partial<Record<QuotaResetCreditGrant["kind"], string>> = {
	session: "Session",
	weekly: "Weekly",
	fable: "Fable",
	full: "Full",
	unknown: "Banked"
};

interface DisplayResetGrant extends QuotaResetCreditGrant {
	index: number;
	label: string;
	expiry?: Date;
	verifiedAt?: Date;
}

interface ResetCreditView {
	grants: DisplayResetGrant[];
	/** Present when the count is from a verified past observation. */
	historicalAt?: Date;
	/** Availability is unknown, so no count may be shown. */
	unknown: boolean;
}

// A successful response older than this is history, even if it still says
// `available`: the helper may have stopped before it could report a failure.
const RESET_HISTORY_MS = 5 * 60_000;

const resetCreditView = (agent: QuotaAgent, now: Date): ResetCreditView => {
	const credits = agent.resetCredits;
	if (!credits || (credits.status !== "available" && credits.status !== "stale")) {
		return { grants: [], unknown: false };
	}
	let observedAt: Date | undefined;
	if (credits.observedAt !== undefined) {
		const parsed = typeof credits.observedAt === "string" ? new Date(credits.observedAt) : undefined;
		// Malformed or future observations cannot prove a count now.
		if (!parsed || Number.isNaN(parsed.getTime()) || parsed.getTime() > now.getTime()) {
			return { grants: [], unknown: true };
		}
		observedAt = parsed;
	}
	if (credits.status === "stale" && observedAt === undefined) {
		return { grants: [], unknown: true };
	}
	const eligible = (credits.grants ?? []).flatMap((grant, index) => {
		const label = RESET_GRANT_NAMES[grant.kind];
		const expiry = grant.expiresAt === undefined ? undefined : new Date(grant.expiresAt);
		if (
			!label ||
			!Number.isSafeInteger(grant.count) ||
			grant.count <= 0 ||
			(grant.expiresAt !== undefined &&
				(!expiry || Number.isNaN(expiry.getTime()) || expiry.getTime() <= now.getTime()))
		) {
			return [];
		}
		return [{ ...grant, index, label, expiry }];
	});
	const historicalAt =
		credits.status === "stale" ||
		(observedAt !== undefined && now.getTime() - observedAt.getTime() > RESET_HISTORY_MS)
			? observedAt
			: undefined;
	if (historicalAt === undefined) {
		// Providers that never reported an observation time keep the old rule.
		return observedAt === undefined
			? { grants: agent.state === "ok" ? eligible : [], unknown: false }
			: { grants: eligible, unknown: false };
	}
	return {
		grants: eligible.map((grant) => ({ ...grant, verifiedAt: historicalAt })),
		historicalAt,
		unknown: eligible.length === 0
	};
};

const grantMatchesRow = (grant: DisplayResetGrant, row: QuotaMetricRow): boolean => {
	if (grant.verifiedAt) return false;
	if (typeof row.used !== "number") return false;
	if (grant.kind === "fable") return isFableRow(row);
	if (isFableRow(row)) return false;
	if (grant.kind === "session") return /\b(?:session|5h)\b/i.test(row.label);
	if (grant.kind === "weekly") return /\b(?:week|weekly|7d)\b/i.test(row.label);
	return false;
};

// The reader names a window the way the CLI reports it ("session", "week",
// "month"); the hover card and the arc card both speak in row labels, so one
// mapper keeps the visible label and the card's accessible name in step.
const windowLabel = (label: string): string =>
	/^(?:session|5h)/i.test(label)
		? "5-hour"
		: /^(?:week|weekly|7d)$/i.test(label)
			? "Weekly"
			: /^(?:month|monthly|30d)$/i.test(label)
				? "Monthly"
				: label;

function HoverRow({
	row,
	agent,
	now,
	grant,
	grantDetailsId,
	expandedGrant,
	onToggleGrant,
	startAtActual = false,
	showPace = true
}: {
	row: QuotaMetricRow;
	agent: QuotaAgent;
	now: Date;
	grant?: DisplayResetGrant;
	grantDetailsId: string;
	expandedGrant: number | null;
	onToggleGrant: (index: number) => void;
	/** Start the bar and number at the reading instead of animating up from
	 * zero. The focused arc card is mounted for one known window, so a false
	 * first frame would briefly show the wrong percentage. */
	startAtActual?: boolean;
	/** The focused arc card keeps only the window, its meter and its reset. */
	showPace?: boolean;
}) {
	const used =
		typeof row.used === "number" && Number.isFinite(row.used)
			? Math.min(Math.max(row.used, 0), 100)
			: undefined;
	// The reader names the subscription window "month" like its other
	// windows; the card's row names read as adjectives, so it shows Monthly.
	const label = windowLabel(row.label);
	const left = used === undefined ? undefined : 100 - used;
	const reduce = useReducedMotion();
	const progress = useMotionValue((reduce || startAtActual) && left !== undefined ? left : 0);
	const [shownLeft, setShownLeft] = useState(() => Math.round(progress.get()));
	const leftWidth = useTransform(progress, (value) => `${value}%`);
	useMotionValueEvent(progress, "change", (value) => setShownLeft(Math.round(value)));
	useEffect(() => {
		if (left === undefined) return;
		progress.stop();
		if (reduce) {
			progress.set(left);
			setShownLeft(Math.round(left));
			return;
		}
		if (progress.get() !== left) {
			animate(progress, left, { duration: 0.18, ease: switchEase });
		}
		return () => progress.stop();
	}, [left, progress, reduce]);

	const reset = row.reset?.replace(/^resets\s+(?:in\s+)?/i, "");
	const resetAt = resetInstant(agent, row);
	const resetTime = resetAt ? new Date(resetAt).getTime() : NaN;
	const duration = resetDuration(row.label);
	const expected =
		duration && Number.isFinite(resetTime) && resetTime > now.getTime() && resetTime - now.getTime() <= duration
			? Math.round(Math.min(100, Math.max(0, ((resetTime - now.getTime()) / duration) * 100)))
			: undefined;
	const actual = left === undefined ? undefined : Math.round(left);
	const usedPct = actual === undefined ? undefined : 100 - actual;
	const paceDelta = expected === undefined || actual === undefined ? 0 : actual - expected;
	const paceResult =
		paceDelta === 0
			? "On pace"
			: `${paceDelta > 0 ? "+" : "−"}${Math.abs(paceDelta)} pts ${paceDelta > 0 ? "ahead" : "behind"}`;
	const paceId = useId();
	const grantOpen = grant !== undefined && expandedGrant === grant.index;
	const grantCount = grant ? hoverNumber.format(grant.count) : undefined;
	return (
		<div
			className={`qh-row${used === undefined ? " is-text" : ""}`}
			data-band={used === undefined ? undefined : band(Math.round(used))}
			role="group"
			aria-label={usedPct === undefined ? undefined : `${label}: ${actual}% left, ${usedPct}% used`}
		>
			<span className="qh-label">{label}</span>
			{used !== undefined && (
				<div className="qh-meter-wrap">
					<div className="qh-meter" aria-hidden="true">
						<motion.span className="qh-meter-fill" style={{ width: leftWidth }} />
					</div>
					{showPace && expected !== undefined && actual !== undefined && (
						<button
							type="button"
							className="qh-pace-marker"
							style={{ "--qh-pace": expected } as CSSProperties}
							aria-label={`${row.label} pace: expected ${expected}% left; actual ${actual}% left`}
							aria-describedby={paceId}
						>
							<span id={paceId} className="qh-pace-tooltip" role="tooltip">
								<span>Even pace: <strong>{expected}% left</strong></span>
								<span>Actual: <strong>{actual}% left</strong></span>
								<strong className="qh-pace-result" data-ahead={paceDelta > 0 || undefined}>{paceResult}</strong>
							</span>
						</button>
					)}
				</div>
			)}
			<span className={`qh-val${used === undefined ? " is-text" : ""}`}>
				{used === undefined ? (
					row.value
				) : (
					<>
						<span>{shownLeft}%</span>
						<small> left</small>
					</>
				)}
			</span>
			{used === undefined && reset && <span className="qh-reset">{reset}</span>}
			{used !== undefined && (reset || grant) && (
				<div className="qh-meter-chips">
					{reset && (
						<span className="qh-reset-chip">
							<span>{reset}</span>
							{row.resetClock && (
								<span className="qh-reset-tooltip" role="tooltip">
									<span>Resets</span>
									<strong>{row.resetClock}</strong>
								</span>
							)}
						</span>
					)}
					{grant && grantCount && (
						<button
							type="button"
							className="qh-grant-chip"
							aria-label={`${grant.label} reset ${grantCount}${
								grant.verifiedAt
									? `, last verified ${hoverExpiry.format(grant.verifiedAt)}; current availability unknown`
									: ""
							}`}
							aria-expanded={grantOpen}
							aria-controls={grantDetailsId}
							onClick={(event) => {
								event.stopPropagation();
								onToggleGrant(grant.index);
							}}
						>
							<Layers size={12} aria-hidden="true" />
							<span>{grantCount}</span>
							<span className="qh-grant-tooltip" role="tooltip">
								{grantCount} {grant.label.toLowerCase()} reset{grant.count === 1 ? "" : "s"}.{" "}
								{grant.expiry ? `Expires ${hoverExpiry.format(grant.expiry)}` : "Expiry not reported"}
								{grant.verifiedAt
									? `. Last verified ${hoverExpiry.format(grant.verifiedAt)}; current availability unknown`
									: ""}
							</span>
						</button>
					)}
				</div>
			)}
			{grant && (
				<div id={grantDetailsId} className="qh-grant-detail" hidden={!grantOpen}>
					{grant.expiry ? `Expires ${hoverExpiry.format(grant.expiry)}` : "Expiry not reported"}
					{grant.verifiedAt
						? `. Last verified ${hoverExpiry.format(grant.verifiedAt)}; current availability unknown`
						: ""}
				</div>
			)}
		</div>
	);
}

const noGrantToggle = () => {};

// The taskbar's per-arc card: one known window, the same row the full hover
// card draws, and nothing else. It starts at the actual reading so the first
// frame never claims 0% left, and a pooled arc with an ambiguous reset simply
// drops that chip instead of showing another group's time.
export function QuotaArcCard({ a, arc }: { a: QuotaAgent; arc: QuotaArcWindow }) {
	const [now, setNow] = useState(() => new Date());
	const cardRef = useRef<HTMLDivElement>(null);
	const grantId = useId();
	useEffect(() => {
		const timer = window.setInterval(() => setNow(new Date()), 1000);
		return () => window.clearInterval(timer);
	}, []);
	useLayoutEffect(() => {
		const card = cardRef.current;
		const tooltip = card?.closest<HTMLElement>(".status-tooltip");
		if (!card || !tooltip) return;
		const clamp = () => {
			tooltip.style.marginLeft = "0px";
			tooltip.style.marginTop = "0px";
			const rect = tooltip.getBoundingClientRect();
			const scale = tooltip.offsetWidth ? rect.width / tooltip.offsetWidth : 1;
			const shiftX = Math.max(0, -rect.left) - Math.max(0, rect.right - window.innerWidth);
			const shiftY = Math.max(0, -rect.top) - Math.max(0, rect.bottom - window.innerHeight);
			tooltip.style.marginLeft = `${shiftX / (scale || 1)}px`;
			tooltip.style.marginTop = `${shiftY / (scale || 1)}px`;
			// The reset tip hangs below its chip; keep it inside the card, where
			// the taskbar's native region can still paint it.
			const cardRect = card.getBoundingClientRect();
			const pad = 4 * scale;
			for (const tip of card.querySelectorAll<HTMLElement>(".qh-reset-tooltip")) {
				tip.style.setProperty("--qh-tip-shift-x", "0px");
				tip.style.setProperty("--qh-tip-shift-y", "0px");
				const box = tip.getBoundingClientRect();
				if (!box.width || !box.height) continue;
				let dx = 0;
				if (box.right > cardRect.right - pad) dx = cardRect.right - pad - box.right;
				if (box.left + dx < cardRect.left + pad) dx = cardRect.left + pad - box.left;
				const dy =
					box.bottom > cardRect.bottom - pad
						? Math.max(cardRect.top + pad - box.top, cardRect.bottom - pad - box.bottom)
						: 0;
				tip.style.setProperty("--qh-tip-shift-x", `${dx / (scale || 1)}px`);
				tip.style.setProperty("--qh-tip-shift-y", `${dy / (scale || 1)}px`);
			}
		};
		clamp();
		window.addEventListener("resize", clamp);
		return () => window.removeEventListener("resize", clamp);
	}, [a.id, arc.label]);
	const row = arcMetricRow(arc, now);
	const staleNote = a.state === "stale" ? (a.lastGoodAt ? `Stale · last good ${timeText(a.lastGoodAt)}` : "Stale") : undefined;
	return (
		<div
			ref={cardRef}
			className="qh qh-arc"
			data-testid="quota-arc-card"
			data-window={arc.label}
			role="group"
			aria-label={`${agentName(a.id)} ${windowLabel(arc.label)} usage`}
			onClick={(event) => event.stopPropagation()}
		>
			<div className="qh-layout">
				<div className="qh-title">
					<RefreshCw size={13} aria-hidden="true" />
					<span>Usage</span>
				</div>
				<div className="qh-heading">
					<span className="qh-mark" data-agent={a.id} aria-hidden="true">
						<AgentMark id={a.id} />
					</span>
					<span className="qh-provider">{agentName(a.id)}</span>
				</div>
				<div className="qh-rows" data-stale={a.state === "stale" ? "" : undefined}>
					<HoverRow
						key={`${a.id}-${arc.label}`}
						row={row}
						agent={a}
						now={now}
						grantDetailsId={grantId}
						expandedGrant={null}
						onToggleGrant={noGrantToggle}
						startAtActual
						showPace={false}
					/>
				</div>
				{(staleNote || (a.state === "stale" && a.err)) && (
					<div className="qh-line qh-stale">
						{staleNote}
						{staleNote && a.err ? " — " : ""}
						{a.state === "stale" ? a.err : undefined}
					</div>
				)}
			</div>
		</div>
	);
}

export function QuotaHoverCard({
	a,
	privacyActive = false
}: {
	a: QuotaAgent;
	privacyActive?: boolean;
}) {
	const [now, setNow] = useState(() => new Date());
	const [expandedGrant, setExpandedGrant] = useState<number | null>(null);
	const cardRef = useRef<HTMLDivElement>(null);
	const reduce = useReducedMotion();
	useEffect(() => {
		const timer = window.setInterval(() => setNow(new Date()), 1000);
		return () => window.clearInterval(timer);
	}, []);
	useEffect(() => {
		setExpandedGrant(null);
	}, [a.id]);
	useEffect(() => {
		if (expandedGrant === null) return;
		const dismiss = (event: KeyboardEvent) => {
			if (event.key !== "Escape") return;
			event.preventDefault();
			event.stopPropagation();
			setExpandedGrant(null);
		};
		window.addEventListener("keydown", dismiss, true);
		return () => window.removeEventListener("keydown", dismiss, true);
	}, [expandedGrant]);
	const known = a.state === "ok" || a.state === "stale";
	const allRows = known ? detailRows(a, now, false) : [];
	const resetUnavailable = a.resetCredits?.status === "unavailable";
	const resetUnavailableReason = resetUnavailable ? a.resetCredits?.reason?.trim() : undefined;
	const creditRows = allRows.filter(isCreditBalance);
	const visibleRows = allRows.filter(
		(row) => !isCreditBalance(row) && (row.label !== "Weekly · Fable" || isFableRow(row))
	);
	const metrics = visibleRows.filter((row) => typeof row.used === "number");
	const rows = metrics.length ? metrics : visibleRows.slice(0, 2);
	const fableRow = rows.find(isFableRow);
	const compactRows =
		a.id === "claude" || a.id === "codex"
			? fableRow && !rows.slice(0, 2).includes(fableRow)
				? [...rows.slice(0, 2), fableRow]
				: rows.slice(0, 2)
			: rows;
	const grouped = compactRows.length > 0 ? groupDetailRows(a, compactRows) : undefined;
	const ledger = !grouped && compactRows.some((row) => row.label.length > 22);
	const resetCredits = resetCreditView(a, now);
	const grants = privacyActive ? [] : resetCredits.grants;
	const assignedGrants = new Set<number>();
	const rowGrants = new Map<number, DisplayResetGrant>();
	if (!grouped) {
		compactRows.forEach((row, rowIndex) => {
			const grant = grants.find(
				(candidate) => !assignedGrants.has(candidate.index) && grantMatchesRow(candidate, row)
			);
			if (grant) {
				assignedGrants.add(grant.index);
				rowGrants.set(rowIndex, grant);
			}
		});
	}
	const unassignedGrants = grants.filter((grant) => !assignedGrants.has(grant.index));
	const groupedWidth = grouped
		? Math.max(432, grouped.length * 300 + 64 + (grouped.length - 1) * 16)
		: undefined;
	useLayoutEffect(() => {
		const card = cardRef.current;
		const tooltip = card?.closest<HTMLElement>(".status-tooltip.quota-hover");
		if (!card || !tooltip) return;
		const clamp = () => {
			tooltip.style.marginLeft = "0px";
			const rect = tooltip.getBoundingClientRect();
			const scale = tooltip.offsetWidth ? rect.width / tooltip.offsetWidth : 1;
			const shift = Math.max(0, -rect.left) - Math.max(0, rect.right - window.innerWidth);
			tooltip.style.marginLeft = `${shift / (scale || 1)}px`;
			// Reset tooltips hang below their chip, so the last row's would
			// cross the card edge and the notch window clips it there. Keep
			// every tooltip inside the card box; a single-row card has no room,
			// and the region's 28px pad covers that small overhang.
			const cardRect = card.getBoundingClientRect();
			const pad = 4 * scale;
			for (const tip of card.querySelectorAll<HTMLElement>(".qh-reset-tooltip")) {
				tip.style.setProperty("--qh-tip-shift-x", "0px");
				tip.style.setProperty("--qh-tip-shift-y", "0px");
				const box = tip.getBoundingClientRect();
				if (!box.width || !box.height) continue;
				let dx = 0;
				if (box.right > cardRect.right - pad) dx = cardRect.right - pad - box.right;
				if (box.left + dx < cardRect.left + pad) dx = cardRect.left + pad - box.left;
				const dy =
					box.bottom > cardRect.bottom - pad
						? Math.max(cardRect.top + pad - box.top, cardRect.bottom - pad - box.bottom)
						: 0;
				tip.style.setProperty("--qh-tip-shift-x", `${dx / (scale || 1)}px`);
				tip.style.setProperty("--qh-tip-shift-y", `${dy / (scale || 1)}px`);
			}
		};
		clamp();
		const observer = new ResizeObserver(clamp);
		observer.observe(card);
		for (const tip of card.querySelectorAll<HTMLElement>(".qh-reset-tooltip")) observer.observe(tip);
		window.addEventListener("resize", clamp);
		return () => {
			observer.disconnect();
			window.removeEventListener("resize", clamp);
		};
	}, [a.id, groupedWidth, privacyActive]);
	const transition = reduce ? { duration: 0 } : { duration: 0.22, ease: switchEase };
	const cardId = `quota-hover-card-${a.id}`;
	const toggleGrant = (index: number) =>
		setExpandedGrant((current) => (current === index ? null : index));
	return (
		<div
			ref={cardRef}
			id={cardId}
			className="qh"
			data-provider={privacyActive ? "protected" : a.id}
			data-testid="quota-hover-card"
			role="group"
			aria-label={privacyActive ? "Protected agent" : `${agentName(a.id)} usage limits`}
			style={
				groupedWidth
					? ({ width: `min(${groupedWidth}px, calc(100vw - 24px))` } as CSSProperties)
					: undefined
			}
			onClick={(event) => event.stopPropagation()}
		>
			<AnimatePresence mode="popLayout" initial={false}>
				<motion.div
					className="qh-layout"
					key={a.id}
					initial={reduce ? false : { opacity: 0, y: 6 }}
					animate={{ opacity: 1, y: 0 }}
					exit={reduce ? undefined : { opacity: 0, y: -6 }}
					transition={transition}
				>
					<div className="qh-title">
						<RefreshCw size={13} aria-hidden="true" />
						<span>Usage</span>
					</div>
					<div className="qh-heading">
						<span className="qh-mark" data-agent={privacyActive ? undefined : a.id} aria-hidden="true">
							{privacyActive ? <EyeOff size={24} /> : <AgentMark id={a.id} />}
						</span>
						<span className="qh-provider">
							{privacyActive ? "Protected agent" : agentName(a.id)}
						</span>
					</div>
					{!privacyActive && creditRows.length > 0 && (
						<div className="qh-meta">
							<span className="qh-credits">
								{creditRows.map((row, index) => (
									<span key={`${row.label}-${index}`}>
										{index > 0 && " · "}
										{/^credits$/i.test(row.label) ? "Credits remaining" : row.label}: {formatCreditBalance(row.value)}
									</span>
								))}
							</span>
						</div>
					)}
					{privacyActive && <div className="qh-line">Usage hidden during presentation</div>}
					{!privacyActive && a.state === "waiting" && <div className="qh-line">Checking…</div>}
					{!privacyActive && a.state === "failed" && (
						<div className="qh-line qh-error">{a.err || a.detail || "Unavailable"}</div>
					)}
					{compactRows.length > 0 && !privacyActive && (
						<div
							className={`qh-rows${grouped ? " is-grouped" : ledger ? " is-ledger" : ""}`}
							data-stale={a.state === "stale" ? "" : undefined}
						>
							{grouped
								? grouped.map((group) => (
										<div
											key={group.name}
											className="qh-group"
											role="group"
											aria-label={group.name}
										>
											<div className="qh-group-name">{group.name}</div>
											{group.rows.map((row, index) => (
												<HoverRow
													key={`${row.label}-${index}`}
													row={row}
													agent={a}
													now={now}
													grantDetailsId={`${cardId}-grant-${row.label}-${index}`}
													expandedGrant={expandedGrant}
													onToggleGrant={toggleGrant}
												/>
											))}
										</div>
									))
								: compactRows.map((row, index) => {
										const grant = rowGrants.get(index);
										return (
											<HoverRow
												key={`${row.label}-${index}`}
												row={row}
												agent={a}
												now={now}
												grant={grant}
												grantDetailsId={`${cardId}-grant-${grant?.index ?? index}`}
												expandedGrant={expandedGrant}
												onToggleGrant={toggleGrant}
											/>
										);
									})}
						</div>
					)}
					{!privacyActive && compactRows.length === 0 && (a.state === "ok" || a.state === "stale") && (
						<div className="qh-line">{basis(a)}</div>
					)}
					{!privacyActive && known && resetUnavailable && (
						<div className="qh-line">
							Banked resets unavailable{resetUnavailableReason ? ` — ${resetUnavailableReason}` : ""}
						</div>
					)}
					{!privacyActive && resetCredits.unknown && resetCredits.historicalAt === undefined && (
						<div className="qh-line">Current availability unknown</div>
					)}
					{!privacyActive && resetCredits.historicalAt !== undefined && (
						<div className="qh-line">
							{`${a.observedAt !== undefined && Date.parse(a.observedAt) === resetCredits.historicalAt.getTime() ? "Usage and resets" : "Resets"} last verified ${hoverExpiry.format(resetCredits.historicalAt)} — current availability unknown`}
							{a.resetCredits?.reason?.trim() ? ` — ${a.resetCredits.reason.trim()}` : ""}
						</div>
					)}
					{unassignedGrants.length > 0 && (
						<div
							className="qh-grants"
							role="group"
							aria-label={
								resetCredits.historicalAt === undefined
									? "Available reset credits"
									: "Last verified reset credits"
							}
						>
							{unassignedGrants.map((grant) => {
								const grantOpen = expandedGrant === grant.index;
								const detailId = `${cardId}-grant-${grant.index}`;
								const count = hoverNumber.format(grant.count);
								return (
									<div className="qh-grant-item" key={grant.index}>
										<button
											type="button"
											className="qh-grant-chip"
											aria-label={`${grant.label} reset ${count}${
												grant.verifiedAt
													? `, last verified ${hoverExpiry.format(grant.verifiedAt)}; current availability unknown`
													: ""
											}`}
											aria-expanded={grantOpen}
											aria-controls={detailId}
											onClick={(event) => {
												event.stopPropagation();
												toggleGrant(grant.index);
											}}
										>
											<Layers size={12} aria-hidden="true" />
											<span>{count}</span>
											<span className="qh-grant-tooltip" role="tooltip">
												{count} {grant.label.toLowerCase()} reset{grant.count === 1 ? "" : "s"}.{" "}
												{grant.expiry ? `Expires ${hoverExpiry.format(grant.expiry)}` : "Expiry not reported"}
												{grant.verifiedAt
													? `. Last verified ${hoverExpiry.format(grant.verifiedAt)}; current availability unknown`
													: ""}
											</span>
										</button>
										<div id={detailId} className="qh-grant-detail" hidden={!grantOpen}>
											{grant.expiry ? `Expires ${hoverExpiry.format(grant.expiry)}` : "Expiry not reported"}
											{grant.verifiedAt
												? `. Last verified ${hoverExpiry.format(grant.verifiedAt)}; current availability unknown`
												: ""}
										</div>
									</div>
								);
							})}
						</div>
					)}
					{!privacyActive && a.state === "stale" && a.err && <div className="qh-line qh-stale">{a.err}</div>}
				</motion.div>
			</AnimatePresence>
		</div>
	);
}

// Meters light whole segments, like an instrument's LED bar. Any reading
// above zero lights at least one, so 1% never looks like 0%.
const METER_SEGMENTS = 24;

function Meter({ used, className }: { used: number; className?: string }) {
	const pct = Math.min(Math.max(Math.round(used), 0), 100);
	const lit = pct === 0 ? 0 : Math.max(1, Math.round((pct * METER_SEGMENTS) / 100));
	return (
		<span
			className={`qs-meter${className ? ` ${className}` : ""}`}
			data-band={band(pct)}
			style={{ "--lit": `${(lit / METER_SEGMENTS) * 100}%` } as CSSProperties}
			aria-hidden="true"
		>
			<span />
		</span>
	);
}

// "resets in 5d 13h" reads as a caption over its value in the display.
const splitReset = (reset: string): { caption: string; value: string } =>
	/^resets in /.test(reset)
		? { caption: "Resets in", value: reset.slice("resets in ".length) }
		: { caption: "Resets", value: reset.replace(/^resets /, "") };

// The MyFinder menu ends in a black inset display for the selected agent: the
// one surface where the ring pair returns at full size and the headline
// percent rolls. It is never keyed by agent, so switching agents rolls the
// digits and sweeps the rings from the previous reading instead of replaying
// the intro.
function QuotaDisplay({
	a,
	now,
	clock,
	onRefresh,
	groupsOpen,
	onToggleGroups,
	privacyActive = false,
	quotaWatchEnabled = false,
	quotaWatchEntry,
	onArmQuotaWatch,
	onDisarmQuotaWatch
}: {
	a: QuotaAgent;
	now: Date;
	clock: boolean;
	onRefresh: (id: string) => void;
	groupsOpen: boolean;
	onToggleGroups: () => void;
	privacyActive?: boolean;
	quotaWatchEnabled?: boolean;
	quotaWatchEntry?: QuotaWatchEntry;
	onArmQuotaWatch?: (id: string) => void;
	onDisarmQuotaWatch?: (id: string) => void;
}) {
	const known = a.state === "ok" || a.state === "stale";
	const used = known && typeof a.used === "number" ? Math.round(a.used) : undefined;
	const rows = known ? detailRows(a, now, clock) : [];
	const primary =
		rows.find((row) => row.used === a.used && row.reset) ?? rows.find((row) => row.reset);
	const reset = primary?.reset ? splitReset(primary.reset) : undefined;
	const groups = known && (a.groups?.length ?? 0) > 0;
	const note = a.state === "failed" ? a.err || a.detail : undefined;
	return (
		<SpotlightCard
			className="qs-display"
			theme="dark"
			intensity={0.1}
			spotlightSize={280}
			softness={0.9}
			borderGlow={0.35}
			grain={0}
			flare={false}
			proximity={0}
			data-state={privacyActive ? "protected" : a.state}
			data-testid="quota-detail"
		>
			<div className="qs-display-head">
				<QuotaRingMark a={a} />
				<div className="qs-display-reading">
					<span className="qs-display-name">
						{/* ShinyText parses its colours on a canvas, so they are literal
						    here; the display is black in both themes. It is mounted only
						    while a check runs because its shimmer is a frame loop. */}
						{privacyActive ? (
							"Protected agent"
						) : a.busy ? (
							<ShinyText text={agentName(a.id)} color="#8e8e93" shineColor="#f5f5f7" speed={1.6} />
						) : (
							agentName(a.id)
						)}
						{!privacyActive && a.plan ? <span className="qs-display-plan"> · {a.plan}</span> : null}
					</span>
					{privacyActive ? (
						<span className="qs-display-status">Usage hidden during presentation</span>
					) : used === undefined ? (
						<span className="qs-display-status">
							{a.state === "waiting" ? (
								<ShinyText text="Checking…" color="#8e8e93" shineColor="#f5f5f7" speed={1.6} />
							) : (
								"Unavailable"
							)}
						</span>
					) : (
						<span
							className="qs-display-value"
							data-band={band(Math.min(Math.max(used, 0), 100))}
						>
							<Counter
								value={used}
								fontSize={34}
								fontWeight={600}
								duration={0.8}
								bounce={0.1}
								stagger={0.05}
								fade={0.2}
							/>
							<span className="qs-display-unit">% used</span>
						</span>
					)}
				</div>
				{reset && !privacyActive && (
					<div className="qs-display-reset">
						<span className="qs-display-caption">{reset.caption}</span>
						<span className="qs-display-countdown">{reset.value}</span>
						{primary?.resetClock && (
							<span className="qs-display-caption">{primary.resetClock}</span>
						)}
					</div>
				)}
			</div>
			{rows.length > 0 && !privacyActive && (
				<div className="qs-display-rows">
					{rows.map((row, i) => (
						<div key={i} className="qs-metric-row">
							<span className="qs-metric-label">{row.label}</span>
							{typeof row.used === "number" ? (
								<>
									<Meter used={row.used} />
									<span className="qs-metric-val">{row.value}</span>
								</>
							) : (
								<span className="qs-metric-val qs-metric-text">{row.value}</span>
							)}
							<span className="qs-metric-reset">{row.reset ?? ""}</span>
						</div>
					))}
				</div>
			)}
			{!privacyActive && (note || (a.state === "failed" && a.help)) && (
				<div className="qs-display-note">
					{note && <span className="qs-line qs-error">{note}</span>}
					{a.state === "failed" && a.help && (
						<button
							type="button"
							className="qs-display-action"
							tabIndex={-1}
							onMouseDown={(e) => e.preventDefault()}
							onClick={() => onRefresh(a.id)}
							data-testid="quota-hint"
						>
							<RefreshCw size={11} />
							{a.help}
						</button>
					)}
				</div>
			)}
			{!privacyActive && a.state === "stale" && (a.lastGoodAt || a.err) && (
				<div className="qs-display-note">
					{a.lastGoodAt && <span className="qs-line qs-stale">Last good {timeText(a.lastGoodAt)}</span>}
					{a.err && <span className="qs-line qs-error">{a.err}</span>}
				</div>
			)}
			{groups && !privacyActive && (
				<div className="qs-display-groups">
					<button
						type="button"
						className="qs-ctl"
						tabIndex={-1}
						onMouseDown={(e) => e.preventDefault()}
						onClick={onToggleGroups}
						aria-expanded={groupsOpen}
						data-testid="quota-groups-toggle"
					>
						{(a.groups ?? []).length} model groups
						{groupsOpen ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
					</button>
					{groupsOpen && (
						<div className="qs-groups" data-testid="quota-groups">
							<div
								className="qs-group-row qs-group-head"
								style={{ gridTemplateColumns: `1fr repeat(${groupLabels(a).length}, 48px)` }}
							>
								<span />
								{groupLabels(a).map((label) => (
									<span key={label} className="qs-group-col">
										{groupLabelName(label)}
									</span>
								))}
							</div>
							{(a.groups ?? []).map((g) => (
								<div
									key={g.name}
									className="qs-group-row"
									style={{ gridTemplateColumns: `1fr repeat(${groupLabels(a).length}, 48px)` }}
								>
									<span className="qs-group-name">{g.name}</span>
									{groupLabels(a).map((label) => {
										const w = g.windows.find((x) => x.label === label);
										return (
											<span key={label} className="qs-group-col">
												{w ? `${Math.round(w.used)}%` : "—"}
											</span>
										);
									})}
								</div>
							))}
						</div>
					)}
				</div>
			)}
			{quotaWatchEnabled && onArmQuotaWatch && onDisarmQuotaWatch && (
				<QuotaWatchSection
					agent={a}
					entry={quotaWatchEntry}
					privacyActive={privacyActive}
					onArm={onArmQuotaWatch}
					onDisarm={onDisarmQuotaWatch}
				/>
			)}
		</SpotlightCard>
	);
}

// The whole open view of the standalone Agent Quota widget (widget/seam.go)
// inside Bloom's notch: header, one ring tile per agent, the selected agent's
// detail block, then a footer. Nothing here may take focus — every control is
// a focus-free button, there are no key handlers and no Esc/click-outside.
export function QuotaPanel({
	readings,
	selected,
	onSelect,
	pinned,
	onPin,
	onCompact,
	onClose,
	emptyHint,
	menu = false,
	compact = false,
	onExpand,
	menuReserve = 0,
	onModeChange,
	musicAvailable = true,
	quotaWatchEnabled = false,
	quotaWatches,
	onArmQuotaWatch,
	onDisarmQuotaWatch,
	privacyActive = false,
	presentationEnabled = false,
	onTogglePrivacy,
	toolsAvailable = false,
	toolsOpen = false,
	onToggleTools,
	toolsBody,
	reportHeight = true
}: QuotaPanelProps) {
	const [now, setNow] = useState(() => new Date());
	// In-memory only: countdown is the default; a click on any reset display
	// switches every reset to the wall clock, like the standalone widget.
	const [clock, setClock] = useState(false);
	const [groupsOpen, setGroupsOpen] = useState(false);
	// Menu only: the row under the pointer, so one highlight can glide between rows.
	const [hoverRow, setHoverRow] = useState<string | null>(null);
	const [checkedAt, setCheckedAt] = useState(() => Date.now());
	const rootRef = useRef<HTMLDivElement>(null);
	const ringsRef = useRef<HTMLDivElement>(null);
	const reduceMotion = useReducedMotion();

	useEffect(() => {
		const timer = window.setInterval(() => setNow(new Date()), 1000);
		return () => window.clearInterval(timer);
	}, []);

	useEffect(() => {
		setCheckedAt(Date.now());
	}, [readings]);

	// The panel drives the notch's height while mounted. `.qs` is
	// unconstrained (the scroll cap lives on the wrapping viewport), so the
	// measured height is always the true content height; Rust clamps it to
	// the monitor. devicePixelRatio converts zoomed CSS px to physical px.
	useEffect(() => {
		const el = rootRef.current;
		// A host-anchored popup (reportHeight false) leaves the window's size
		// to the host: no reports on mount, none to reset on unmount.
		if (!el || !reportHeight) return;
		const report = () => {
			// The panel sits below the island's status row, so the window must
			// fit `.qs`'s bottom edge inside `.bloom`, not `.qs`'s own height.
			const pill = el.closest(".bloom");
			// Menu: the content's own height plus what the host keeps around it.
			// Its raw bottom edge would move with the pill's animated translate
			// and omit the pill's offset, so the window came out too short and
			// the panel scrolled.
			const h = menu
				? el.getBoundingClientRect().height + menuReserve
				: pill
					? el.getBoundingClientRect().bottom - pill.getBoundingClientRect().top
					: el.getBoundingClientRect().height;
			invoke("set_quota_panel_height", {
				height: Math.round(h * window.devicePixelRatio)
			}).catch(() => {});
		};
		report();
		const observer = new ResizeObserver(report);
		observer.observe(el);
		return () => {
			observer.disconnect();
			invoke("set_quota_panel_height", { height: 0 }).catch(() => {});
		};
	}, [menu, menuReserve, reportHeight]);

	const selectedId = readings.some((a) => a.id === selected)
		? selected
		: defaultSelection(readings);
	const sel = readings.find((a) => a.id === selectedId);
	const inspected = (hoverRow ? readings.find((a) => a.id === hoverRow) : undefined) ?? sel;
	const busy = anyBusy(readings);

	const pad = useSlidingPad(ringsRef, selectedId, [readings]);

	const selectedIndex = readings.findIndex((a) => a.id === selectedId);
	const selectionRef = useRef<{
		id: string | undefined | null;
		index: number;
		dir: "next" | "prev" | "none";
	}>({ id: selectedId, index: selectedIndex, dir: "none" });

	let slideDirection: "next" | "prev" | "none" = "none";
	if (reduceMotion) {
		slideDirection = "none";
		selectionRef.current = { id: selectedId, index: selectedIndex, dir: "none" };
	} else if (selectedId !== selectionRef.current.id) {
		const prev = selectionRef.current;
		let dir: "next" | "prev" | "none" = "none";
		if (
			prev.id !== undefined &&
			prev.id !== null &&
			selectedId !== undefined &&
			selectedId !== null &&
			selectedIndex !== -1 &&
			prev.index !== -1 &&
			prev.index !== selectedIndex
		) {
			dir = selectedIndex > prev.index ? "next" : "prev";
		}
		selectionRef.current = { id: selectedId, index: selectedIndex, dir };
		slideDirection = dir;
	} else {
		selectionRef.current.index = selectedIndex;
		slideDirection = selectionRef.current.dir;
	}

	const minutesAgo = Math.floor((now.getTime() - checkedAt) / 60000);
	const checkedText = busy
		? "Checking\u2026"
		: minutesAgo < 1
			? "Just checked"
			: minutesAgo < 60
				? `${minutesAgo} min ago`
				: `${Math.floor(minutesAgo / 60)} h ago`;

	// A helper that is down or restarting rejects the invoke; that is a
	// no-op, and the next snapshot repaints anyway.
	const refresh = (id: string | null) => {
		invoke("refresh_quota", { id }).catch(() => {});
	};

	const groupsToggle =
		sel !== undefined &&
		(sel.groups?.length ?? 0) > 0 &&
		(sel.state === "ok" || sel.state === "stale");

	// The countdown/clock toggle shows when any visible row carries a reset.
	const hasReset =
		sel !== undefined &&
		(sel.state === "ok" || sel.state === "stale") &&
		Boolean(sel.reset5h || (sel.details ?? []).some((d) => d.resetAt));

	const inspectedKnown = inspected !== undefined && (inspected.state === "ok" || inspected.state === "stale");
	const inspectedRows = inspectedKnown ? detailRows(inspected, now, clock) : [];
	const inspectedPrimary =
		inspectedRows.find((row) => row.used === inspected?.used && row.reset) ??
		inspectedRows.find((row) => row.reset);
	const inspectedReset = inspectedPrimary?.reset?.replace(/^resets (in )?/, "");
	const inspectedSummary =
		inspectedRows.length > 0
			? inspectedRows
					.slice(0, 2)
					.map((row) => `${row.label} ${row.value.replace(/ used$/i, "")}`)
					.join(" \u00b7 ")
			: inspectedKnown
				? basis(inspected)
				: "";

	return (
		<div
			className={`qs${menu ? " qs-menu" : ""}${menu && compact ? " qs-menu-compact" : ""}`}
			ref={rootRef}
			data-testid="quota-space"
			onClick={(e) => e.stopPropagation()}
		>
			<div className="qs-header">
				{menu && <span className="qs-menu-title">Agent quota</span>}
				{/* The menu's display says "% used" beside its own number. */}
				{!menu && <span className="qs-caption">Used</span>}
				<span className="qs-header-actions">
					{presentationEnabled && onTogglePrivacy && (
						<button
							type="button"
							className={`qs-icon-btn${privacyActive ? " active" : ""}`}
							tabIndex={-1}
							onMouseDown={(e) => e.preventDefault()}
							onClick={onTogglePrivacy}
							aria-label={privacyActive ? "Disable presentation privacy" : "Enable presentation privacy"}
							aria-pressed={privacyActive}
							data-testid="quota-privacy-toggle"
						>
							<EyeOff size={12} />
						</button>
					)}
					{toolsAvailable && onToggleTools && (
						<button
							type="button"
							className={`qs-icon-btn${toolsOpen ? " active" : ""}`}
							tabIndex={-1}
							onMouseDown={(e) => e.preventDefault()}
							onClick={() => onToggleTools()}
							aria-label={toolsOpen ? "Close tools" : "Open tools"}
							aria-pressed={toolsOpen}
							data-testid="quota-tools-toggle"
						>
							<Wrench size={12} />
						</button>
					)}
					{menu ? (
						<button
							type="button"
							className="qs-icon-btn"
							tabIndex={-1}
							onMouseDown={(e) => e.preventDefault()}
							onClick={compact ? (onExpand ?? onCompact) : onCompact}
							aria-label={compact ? "Expand quota space" : "Compact quota space"}
							data-testid={compact ? "quota-expand" : "quota-compact"}
						>
							{compact ? <Maximize2 size={12} /> : <Minimize2 size={12} />}
						</button>
					) : (
						<button
							type="button"
							className="qs-icon-btn"
							tabIndex={-1}
							onMouseDown={(e) => e.preventDefault()}
							onClick={onCompact}
							aria-label="Compact quota space"
							title="Compact"
							data-testid="quota-compact"
						>
							<Minimize2 size={12} />
						</button>
					)}
					<button
						type="button"
						className={`qs-icon-btn${pinned ? " active" : ""}`}
						tabIndex={-1}
						onMouseDown={(e) => e.preventDefault()}
						onClick={() => onPin(!pinned)}
						aria-label={pinned ? "Unpin quota space" : "Pin quota space"}
						title={menu ? undefined : pinned ? "Unpin" : "Pin"}
						aria-pressed={pinned}
						data-testid="quota-pin"
					>
						<Pin size={12} />
					</button>
					<button
						type="button"
						className="qs-icon-btn"
						tabIndex={-1}
						onMouseDown={(e) => e.preventDefault()}
						onClick={onClose}
						aria-label="Close"
						title={menu ? undefined : "Close"}
						data-testid="quota-close"
					>
						<X size={12} />
					</button>
				</span>
			</div>

			{menu && onModeChange && (
				<div className="qs-menu-nav navigation" aria-label="Panels">
					<button
						type="button"
						className="qs-menu-nav-tab"
						tabIndex={-1}
						onMouseDown={(e) => e.preventDefault()}
						aria-pressed="true"
						onClick={() => onModeChange("quotas")}
						data-testid="quota-nav-quotas"
					>
						Quotas
					</button>
					<button
						type="button"
						className="qs-menu-nav-tab"
						tabIndex={-1}
						onMouseDown={(e) => e.preventDefault()}
						aria-pressed="false"
						disabled={musicAvailable === false}
						onClick={() => onModeChange("music")}
						data-testid="quota-nav-music"
					>
						Music
					</button>
					<button
						type="button"
						className="qs-menu-nav-tab"
						tabIndex={-1}
						onMouseDown={(e) => e.preventDefault()}
						aria-pressed="false"
						onClick={() => onModeChange("timer")}
						data-testid="quota-nav-timer"
					>
						Timer
					</button>
				</div>
			)}

			{privacyActive ? (
				<div className="qs-empty" data-testid="presentation-privacy-redacted">
					<span className="qs-empty-title">Quota details hidden</span>
					<span className="qs-empty-sub">Turn off presentation privacy to view them.</span>
				</div>
			) : toolsOpen && toolsBody ? (
				toolsBody
			) : readings.length === 0 ? (
				<div className="qs-empty">
					<span className="qs-empty-title">No agents enabled</span>
					<span className="qs-empty-sub">{emptyHint ?? "Waiting for the quota helper."}</span>
				</div>
			) : (
				<>
					{menu && compact ? (
						<>
							<div className="qs-menu-chips" onMouseLeave={() => setHoverRow(null)}>
								{readings.map((a) => {
									const known = a.state === "ok" || a.state === "stale";
									const pct = known && typeof a.used === "number" ? Math.round(a.used) : undefined;
									return (
										<button
											key={a.id}
											type="button"
											className="qs-chip-btn"
											data-selected={a.id === selectedId}
											data-state={a.state}
											data-band={pct === undefined ? undefined : band(Math.min(Math.max(pct, 0), 100))}
											tabIndex={-1}
											onMouseDown={(e) => e.preventDefault()}
											onClick={() => onSelect(a.id)}
											onMouseEnter={() => setHoverRow(a.id)}
											aria-label={`${agentName(a.id)}, ${pct === undefined ? (a.state === "waiting" ? "Checking" : "Unavailable") : `${pct}% used${a.state === "stale" ? ", last good reading" : ""}`}`}
											aria-pressed={a.id === selectedId}
											data-testid={`quota-cell-${a.id}`}
										>
											<QuotaChip a={a}>
												<span className="qs-chip-mark">
													<AgentMark id={a.id} />
												</span>
											</QuotaChip>
										</button>
									);
								})}
							</div>
							{inspected !== undefined && (
								<div
									className="qs-compact-detail"
									data-state={inspected.state}
									data-testid="quota-compact-detail"
								>
									<span className="qs-compact-identity">
										<span className="qs-compact-name">{agentName(inspected.id)}</span>
										{inspected.plan ? <span className="qs-compact-plan"> &middot; {inspected.plan}</span> : null}
									</span>
									<span className="qs-compact-meta">
										{inspected.state === "waiting" && (
											<span className="qs-compact-status">Checking&hellip;</span>
										)}
										{inspected.state === "failed" && (
											<>
												<span className="qs-compact-error">
													{inspected.err || inspected.detail || "Unavailable"}
												</span>
												{inspected.help && (
													<button
														type="button"
														className="qs-compact-retry"
														tabIndex={-1}
														onMouseDown={(e) => e.preventDefault()}
														onClick={() => refresh(inspected.id)}
														data-testid="quota-hint"
													>
														<RefreshCw size={10} />
														<span>{inspected.help}</span>
													</button>
												)}
											</>
										)}
										{inspectedKnown && (
											<>
												{inspected.state === "stale" && inspected.lastGoodAt ? (
													<span className="qs-compact-stale">Last good {timeText(inspected.lastGoodAt)}</span>
												) : null}
												{inspectedSummary ? <span className="qs-compact-summary">{inspectedSummary}</span> : null}
												{inspectedReset ? <span className="qs-compact-reset">{inspectedReset}</span> : null}
											</>
										)}
									</span>
								</div>
							)}
						</>
					) : menu ? <div className="qs-menu-rows" onMouseLeave={() => setHoverRow(null)}>
						{readings.map((a) => {
							const known = a.state === "ok" || a.state === "stale";
							const pct = known && typeof a.used === "number" ? Math.round(a.used) : undefined;
							const rows = known ? detailRows(a, now, clock) : [];
							const primary = rows.find((row) => row.used === a.used) ?? rows.find((row) => row.reset);
							return <button key={a.id} type="button" className="qs-menu-row"
								data-selected={a.id === selectedId} data-state={a.state}
								data-band={pct === undefined ? undefined : band(Math.min(Math.max(pct, 0), 100))}
								tabIndex={-1} onMouseDown={(e) => e.preventDefault()} onClick={() => onSelect(a.id)}
								onMouseEnter={() => setHoverRow(a.id)}
								aria-label={`${agentName(a.id)}, ${pct === undefined ? a.state === "waiting" ? "Checking" : "Unavailable" : `${pct}% used${a.state === "stale" ? ", last good reading" : ""}`}`}
								aria-pressed={a.id === selectedId} data-testid={`quota-cell-${a.id}`}>
								{/* One shared highlight glides to the hovered row instead of each row fading its own. */}
								{hoverRow === a.id && (
									<motion.span
										layoutId="qs-row-hover"
										className="qs-row-hover"
										aria-hidden="true"
										initial={false}
										transition={reduceMotion ? { duration: 0 } : { type: "spring", stiffness: 620, damping: 46, mass: 0.6 }}
									/>
								)}
								<span className="qs-menu-identity"><span className="qs-menu-mark">{privacyActive ? "•" : <AgentMark id={a.id} />}</span>{agentName(a.id)}</span>
								<span className="qs-menu-reading">{privacyActive ? <span>••</span> : pct === undefined ? <span>{a.state === "waiting" ? "Checking…" : "Unavailable"}</span> : <>
									<Meter used={pct} className="qs-menu-bar" />
									<span>{pct.toLocaleString()}%</span>
								</>}</span>
								<span className="qs-menu-reset">{privacyActive ? "" : (primary?.reset?.replace(/^resets (in )?/, "") ?? "")}</span>
							</button>;
						})}
					</div> : <div className="qs-rings" ref={ringsRef}>
						<div className="qs-pad" {...pad.padProps} />
						{readings.map((a) => {
							const pct = typeof a.used === "number" ? Math.round(a.used) : undefined;
							return (
								<button
									key={a.id}
									type="button"
									className={`qs-cell${a.id === selectedId ? " selected" : ""}`}
									data-selected={a.id === selectedId ? "true" : undefined}
									data-key={a.id}
									tabIndex={-1}
									onMouseDown={(e) => e.preventDefault()}
									onClick={() => onSelect(a.id)}
									aria-label={agentName(a.id)}
									title={agentName(a.id)}
									data-testid={`quota-cell-${a.id}`}
								>
									<span className="qs-cell-top">
										<QuotaRingMark a={a} />
										<span
											className={`qs-pct${pct === undefined ? " empty" : ""}`}
											data-band={pct === undefined ? undefined : band(pct)}
											style={pct === undefined ? undefined : { color: BAND_TEXT_COLOR[band(pct)] }}
										>
											{pct === undefined ? "—" : privacyActive ? "••" : `${pct}%`}
										</span>
									</span>
									<span className="qs-name">{agentName(a.id)}</span>
									<span className="qs-basis">{basis(a)}</span>
								</button>
							);
						})}
					</div>}

					{sel !== undefined && menu && !compact && (
						<QuotaDisplay
							a={sel}
							now={now}
							clock={clock}
							onRefresh={refresh}
							groupsOpen={groupsOpen}
							onToggleGroups={() => setGroupsOpen((v) => !v)}
							privacyActive={privacyActive}
							quotaWatchEnabled={quotaWatchEnabled}
							quotaWatchEntry={quotaWatches?.[sel.id]}
							onArmQuotaWatch={onArmQuotaWatch}
							onDisarmQuotaWatch={onDisarmQuotaWatch}
						/>
					)}
					{sel !== undefined && !menu && (
						<div
							key={sel.id}
							className="qs-detail"
							data-direction={slideDirection}
							data-testid="quota-detail"
						>
							<div className="qs-detail-head">
								<div className="qs-detail-title">
									{agentName(sel.id)}
									{sel.plan ? ` · ${sel.plan}` : ""}
								</div>
							</div>
							{sel.state === "waiting" && <div className="qs-line">Checking usage…</div>}
							{sel.state === "failed" && (
								<>
									<div className="qs-line qs-error">{sel.err || sel.detail || "Unavailable"}</div>
									{sel.help && (
										<div className="qs-controls">
											<button
												type="button"
												className="qs-ctl qs-hint"
												tabIndex={-1}
												onMouseDown={(e) => e.preventDefault()}
												onClick={() => refresh(sel.id)}
												title={menu ? undefined : `Refresh ${agentName(sel.id)}`}
												data-testid="quota-hint"
											>
												{sel.help}
											</button>
										</div>
									)}
								</>
							)}
							{(sel.state === "ok" || sel.state === "stale") && (
								privacyActive ? (
									<div className="qs-line">Usage hidden during presentation</div>
								) : (
								<>
									<div className="qs-metrics">
										{detailRows(sel, now, clock).map((row, i) => (
											<div key={i} className="qs-metric-row">
												<span className="qs-metric-label">{row.label}</span>
												<span className="qs-metric-usage">
													{typeof row.used === "number" && (
														<span className="qs-metric-bar" aria-hidden="true">
															<span
																className="qs-metric-fill"
																style={{
																	width: `${Math.min(Math.max(Math.round(row.used), 0), 100)}%`,
																	backgroundColor: BAND_COLOR[band(Math.round(row.used))]
																}}
															/>
														</span>
													)}
													<span className="qs-metric-val">{row.value}</span>
												</span>
												{row.reset && <span className="qs-metric-reset">{row.reset}</span>}
											</div>
										))}
									</div>
									{groupsToggle && (
										<div className="qs-controls">
											<button
												type="button"
												className="qs-ctl"
												tabIndex={-1}
												onMouseDown={(e) => e.preventDefault()}
												onClick={() => setGroupsOpen((v) => !v)}
												aria-expanded={groupsOpen}
												data-testid="quota-groups-toggle"
											>
												{(sel.groups ?? []).length} model groups
												{groupsOpen ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
											</button>
										</div>
									)}
									{groupsOpen && groupsToggle && (
										<div className="qs-groups" data-testid="quota-groups">
											<div
												className="qs-group-row qs-group-head"
												style={{
													gridTemplateColumns: `1fr repeat(${groupLabels(sel).length}, 48px)`
												}}
											>
												<span />
												{groupLabels(sel).map((label) => (
													<span key={label} className="qs-group-col">
														{groupLabelName(label)}
													</span>
												))}
											</div>
											{(sel.groups ?? []).map((g) => (
												<div
													key={g.name}
													className="qs-group-row"
													style={{
														gridTemplateColumns: `1fr repeat(${groupLabels(sel).length}, 48px)`
													}}
												>
													<span className="qs-group-name">{g.name}</span>
													{groupLabels(sel).map((label) => {
														const w = g.windows.find((x) => x.label === label);
														return (
															<span key={label} className="qs-group-col">
																{w ? `${Math.round(w.used)}%` : "—"}
															</span>
														);
													})}
												</div>
											))}
										</div>
									)}
									{sel.state === "stale" && (
										<>
											{sel.lastGoodAt && (
												<div className="qs-line qs-stale">Last good {timeText(sel.lastGoodAt)}</div>
											)}
											{sel.err && <div className="qs-line qs-error">{sel.err}</div>}
										</>
									)}
								</>
								)
							)}
							{quotaWatchEnabled && onArmQuotaWatch && onDisarmQuotaWatch && (
								<QuotaWatchSection
									agent={sel}
									entry={quotaWatches?.[sel.id]}
									privacyActive={privacyActive}
									onArm={onArmQuotaWatch}
									onDisarm={onDisarmQuotaWatch}
								/>
							)}
						</div>
					)}
					<div className="qs-footer">
						{hasReset && (
							<button
								type="button"
								className="qs-ctl"
								tabIndex={-1}
								onMouseDown={(e) => e.preventDefault()}
								onClick={() => setClock((v) => !v)}
								aria-label="Toggle countdown / clock"
								title={menu ? undefined : "Toggle countdown / clock"}
								data-testid="quota-reset"
							>
								<Clock size={10} />
								<span>{clock ? "Clock" : "Countdown"}</span>
							</button>
						)}
						<button
							type="button"
							className="qs-footer-refresh"
							tabIndex={-1}
							onMouseDown={(e) => e.preventDefault()}
							onClick={() => refresh(null)}
							disabled={busy}
							aria-label={busy ? "Checking…" : "Refresh"}
							data-testid="quota-refresh"
						>
							<RefreshCw size={12} className={busy ? "qs-spin" : undefined} />
							<span>{checkedText}</span>
						</button>
					</div>
				</>
			)}
		</div>
	);
}
