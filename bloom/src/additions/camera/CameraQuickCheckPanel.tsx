import { useCallback, useEffect, useRef, useState } from "react";
import { ArrowLeft, Camera } from "lucide-react";

interface CameraQuickCheckPanelProps {
	enabled: boolean;
	isVisible: boolean;
	privacyActive: boolean;
	onBack: () => void;
}

const noFocus = {
	tabIndex: -1 as const,
	onMouseDown: (e: React.MouseEvent) => e.preventDefault()
};

function stopStreamTracks(stream: MediaStream | null): void {
	if (!stream) return;
	for (const track of stream.getTracks()) {
		try {
			track.stop();
		} catch {
			/* ignore already-stopped track */
		}
	}
}

export function CameraQuickCheckPanel({
	enabled,
	isVisible,
	privacyActive,
	onBack
}: CameraQuickCheckPanelProps) {
	const [running, setRunning] = useState(false);
	const [statusMsg, setStatusMsg] = useState<string>("Stopped");
	const [errorMsg, setErrorMsg] = useState<string | null>(null);

	const videoRef = useRef<HTMLVideoElement | null>(null);
	const streamRef = useRef<MediaStream | null>(null);
	const genRef = useRef(0);
	const mountedRef = useRef(true);
	const visibleRef = useRef(isVisible);
	const privacyRef = useRef(privacyActive);

	visibleRef.current = isVisible;
	privacyRef.current = privacyActive;

	const stopCamera = useCallback(() => {
		genRef.current += 1;
		stopStreamTracks(streamRef.current);
		streamRef.current = null;
		if (videoRef.current) {
			videoRef.current.srcObject = null;
		}
		if (mountedRef.current) {
			setRunning(false);
			setStatusMsg("Stopped");
		}
	}, []);

	// Enforce immediate hardware release when panel hides, closes, disables, or privacy enables.
	useEffect(() => {
		if (!enabled || !isVisible || privacyActive) {
			stopCamera();
		}
	}, [enabled, isVisible, privacyActive, stopCamera]);

	useEffect(() => {
		mountedRef.current = true;
		return () => {
			mountedRef.current = false;
			stopStreamTracks(streamRef.current);
			streamRef.current = null;
		};
	}, []);

	const startCamera = async () => {
		if (!enabled || !isVisible || privacyActive) return;
		setErrorMsg(null);
		if (!navigator.mediaDevices?.getUserMedia) {
			setErrorMsg("Camera API unavailable in this WebView.");
			setStatusMsg("Unavailable");
			return;
		}

		const gen = genRef.current + 1;
		genRef.current = gen;
		setStatusMsg("Starting…");

		try {
			const stream = await navigator.mediaDevices.getUserMedia({
				video: { facingMode: "user" },
				audio: false
			});

			// Reject late stream if component unmounted, hid, enabled privacy, or user stopped.
			if (!mountedRef.current || gen !== genRef.current || !visibleRef.current || privacyRef.current) {
				stopStreamTracks(stream);
				return;
			}

			stopStreamTracks(streamRef.current);
			streamRef.current = stream;
			if (videoRef.current) {
				videoRef.current.srcObject = stream;
				videoRef.current.play().catch(() => {});
			}
			setRunning(true);
			setStatusMsg("Live (mirrored)");
		} catch (err) {
			if (!mountedRef.current || gen !== genRef.current) return;
			const msg = err instanceof Error ? err.message : String(err);
			setRunning(false);
			setStatusMsg("Blocked");
			setErrorMsg(msg || "Camera permission denied or no camera detected.");
		}
	};

	return (
		<div className="additions-body" data-testid="feature-camera-check-C">
			<div className="additions-focus-nav">
				<button
					type="button"
					{...noFocus}
					className="additions-back-btn"
					onClick={() => {
						stopCamera();
						onBack();
					}}
				>
					<ArrowLeft size={12} />
					<span>Back</span>
				</button>
				<span className="additions-state-tag">
					{privacyActive ? "Blocked by Privacy" : statusMsg}
				</span>
			</div>

			<div className="additions-spotlight">
				<div className="additions-camera-stage">
					<video
						ref={videoRef}
						autoPlay
						muted
						playsInline
						className="additions-camera-video"
						style={{ display: running && !privacyActive ? "block" : "none" }}
					/>
					{(!running || privacyActive) && (
						<div style={{ textAlign: "center", padding: 12 }}>
							<Camera size={20} style={{ opacity: 0.65, marginBottom: 4 }} />
							<div className="additions-muted">
								{privacyActive
									? "Camera disabled while Presentation Privacy is active."
									: "Click Start Camera Preview for an instant local mirror check."}
							</div>
						</div>
					)}
				</div>
				{errorMsg && <div className="additions-error-line">{errorMsg}</div>}
			</div>

			<button
				type="button"
				{...noFocus}
				className="additions-btn additions-btn-primary additions-btn-full"
				data-testid="camera-toggle-C"
				disabled={privacyActive}
				onClick={running ? stopCamera : startCamera}
			>
				{running ? "Stop Camera Preview" : "Start Camera Preview"}
			</button>
		</div>
	);
}
