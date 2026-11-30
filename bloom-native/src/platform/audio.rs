//! WASAPI loopback capture and the FFT that turns it into visualizer bars.
//!
//! Three pieces, one job:
//!
//! - [`SpectrumAnalyzer`] is pure math: a Hann window, one `rustfft` pass, and
//!   a fixed logarithmic bar map from 60 Hz to 16 kHz.
//! - [`AudioCoalescer`] bounds how often capture callbacks may dirty the notch.
//!   A capture delivers roughly 240 packets a second; the visualizer may paint
//!   at most one `Notify::Audio` frame per 60 Hz interval.
//! - [`start_loopback_capture`] owns the Win32 loopback thread. Every failure
//!   on the way to a render endpoint is silence, never a panic.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;
use smallvec::SmallVec;

use crate::notify::{Notify, NotifyBus, Spectrum};

/// The audible band the bars cover. Below 60 Hz a bar needs more than a
/// second of audio to resolve, and above 16 kHz there is rarely signal.
pub const SPECTRUM_MIN_HZ: f32 = 60.0;
pub const SPECTRUM_MAX_HZ: f32 = 16_000.0;
/// The notch never draws more than 64 bars, which is the `Spectrum` capacity.
pub const MAX_BARS: usize = 64;

const FFT_MIN_SIZE: usize = 256;
const FFT_MAX_SIZE: usize = 8_192;
/// A level under this is inaudible and is reported as exact zero, so silence
/// paints a flat row instead of a low fuzzy one.
const SILENCE_FLOOR: f32 = 1e-6;
/// `AUDCLNT_BUFFERFLAGS_SILENT` from audioclient.h. The packet carries no valid
/// samples when it is set, so the capture publishes a flat frame instead.
const BUFFER_SILENT: u32 = 0x2;

/// Turns one block of mono samples into visualizer bars.
pub struct SpectrumAnalyzer;

impl SpectrumAnalyzer {
    /// One level per bar, in `0.0..=1.0`.
    ///
    /// `bar_count` is capped at [`MAX_BARS`]. A length the FFT cannot resolve,
    /// an unsupported sample rate, or digital silence returns zeros: the caller
    /// never has to special-case a missing visualizer.
    pub fn compute_bins(
        samples: &[f32],
        sample_rate: u32,
        bar_count: usize,
    ) -> SmallVec<[f32; 64]> {
        let bars = bar_count.min(MAX_BARS);
        let mut bins: SmallVec<[f32; 64]> = SmallVec::from_elem(0.0, bars);
        if bars == 0 || samples.is_empty() || sample_rate == 0 {
            return bins;
        }

        let size = samples
            .len()
            .next_power_of_two()
            .clamp(FFT_MIN_SIZE, FFT_MAX_SIZE);

        // Hann window: without it a steady tone smears into neighbouring bands
        // and the bar map no longer says which frequency is loud.
        let mut buffer: Vec<Complex<f32>> = Vec::with_capacity(size);
        let mut window_sum = 0.0f32;
        for index in 0..size {
            let window = hann(size, index);
            window_sum += window;
            let sample = samples.get(index).copied().unwrap_or(0.0);
            buffer.push(Complex::new(sample * window, 0.0));
        }
        if !window_sum.is_finite() || window_sum <= 0.0 {
            return bins;
        }

        let mut planner = FftPlanner::<f32>::new();
        planner.plan_fft_forward(size).process(&mut buffer);

        let nyquist = sample_rate as f32 / 2.0;
        let max_hz = SPECTRUM_MAX_HZ.min(nyquist);
        if max_hz <= SPECTRUM_MIN_HZ {
            return bins;
        }
        let bin_hz = sample_rate as f32 / size as f32;
        let usable = size / 2;

        for (bar, level) in bins.iter_mut().enumerate() {
            let lo_hz = edge_hz(bar, bars, max_hz);
            let hi_hz = edge_hz(bar + 1, bars, max_hz);
            // Bin 0 is DC; a bar may not start before the first real bin.
            let lo_bin = ((lo_hz / bin_hz).floor() as usize).clamp(1, usable - 1);
            let hi_bin = ((hi_hz / bin_hz).ceil() as usize).clamp(lo_bin + 1, usable);
            let peak = buffer[lo_bin..hi_bin]
                .iter()
                .fold(0.0f32, |peak, value| peak.max(value.norm()));
            // Normalized by the window sum, a full-scale sine reads about 1.0
            // at any sample rate, so the same tone fills the same bar height.
            let amplitude = 2.0 * peak / window_sum;
            *level = if !amplitude.is_finite() || amplitude < SILENCE_FLOOR {
                0.0
            } else {
                amplitude.clamp(0.0, 1.0)
            };
        }
        bins
    }

    /// The bar a frequency belongs to, for the 44.1/48 kHz mapping these bars
    /// use. The capture never needs this; tests and diagnostics do.
    pub fn bar_index_for(freq_hz: f32, bar_count: usize) -> usize {
        let bars = bar_count.clamp(1, MAX_BARS);
        if freq_hz.is_nan() || freq_hz <= 0.0 {
            return 0;
        }
        let span = (SPECTRUM_MAX_HZ / SPECTRUM_MIN_HZ).ln();
        let fraction = ((freq_hz / SPECTRUM_MIN_HZ).ln() / span).clamp(0.0, 1.0);
        // A frequency at or past the top edge belongs to the last bar.
        ((fraction * bars as f32) as usize).min(bars - 1)
    }
}

/// Where a bar starts, on the logarithmic axis.
fn edge_hz(edge: usize, bars: usize, max_hz: f32) -> f32 {
    let ratio = max_hz / SPECTRUM_MIN_HZ;
    SPECTRUM_MIN_HZ * ratio.powf(edge as f32 / bars as f32)
}

/// Periodic-symmetric Hann window. `size` is at least 256 here.
fn hann(size: usize, index: usize) -> f32 {
    if size <= 1 {
        return 1.0;
    }
    let phase = std::f32::consts::TAU * index as f32 / (size - 1) as f32;
    0.5 - 0.5 * phase.cos()
}

/// Wraps the notify bus so a capture callback cannot paint more than once per
/// 60 Hz frame. `NotifyBus` already replaces the pending value per key; this
/// adds the frame counter the audio path needs to prove the bound.
#[derive(Debug, Default)]
pub struct AudioCoalescer {
    bus: NotifyBus,
    audio_frames: u64,
}

impl AudioCoalescer {
    pub fn new() -> Self {
        Self::default()
    }

    /// One capture callback. Called at capture rate; posting replaces the
    /// pending frame, so a backlog can never form.
    pub fn publish(&mut self, bins: SmallVec<[f32; 64]>) {
        self.bus.post(Notify::Audio(Box::new(Spectrum { bins })));
    }

    /// Drains at most one frame per [`crate::notify::FRAME_INTERVAL`].
    pub fn take_frame(&mut self, now: Instant) -> Vec<Notify> {
        let frame = self.bus.take_frame(now);
        if frame
            .iter()
            .any(|notify| matches!(notify, Notify::Audio(_)))
        {
            self.audio_frames = self.audio_frames.saturating_add(1);
        }
        frame
    }

    /// Audio frames actually emitted, for the render-rate probe.
    pub fn audio_frames(&self) -> u64 {
        self.audio_frames
    }

    pub fn pending_len(&self) -> usize {
        self.bus.pending_len()
    }
}

/// Receives one spectrum per capture batch. Runs on the audio thread, so it
/// must not block: the app posts to the notify bus and returns.
pub type AudioSink = Box<dyn Fn(SmallVec<[f32; 64]>) + Send + 'static>;

/// A running loopback capture. Dropping it stops the thread.
pub struct LoopbackCapture {
    stop: Arc<AtomicBool>,
}

impl LoopbackCapture {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts loopback capture on its own thread. A machine with no render endpoint
/// (or a denied audio service) gets a handle that stops immediately and a
/// silent visualizer; nothing here may panic the UI.
pub fn start_loopback_capture(sink: AudioSink) -> LoopbackCapture {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let spawned = std::thread::Builder::new()
        .name("bloom-audio-loopback".to_owned())
        .spawn(move || capture_loop(&sink, &thread_stop));
    if spawned.is_err() {
        // No thread means no visualizer; the notch keeps working silently.
        stop.store(true, Ordering::Release);
    }
    LoopbackCapture { stop }
}

fn capture_loop(sink: &AudioSink, stop: &AtomicBool) {
    if init_com().is_err() {
        return;
    }
    if let Some(mut session) = open_loopback() {
        session.run(sink, stop);
    }
    // Paired with the successful init above; COM is per thread.
    unsafe { windows::Win32::System::Com::CoUninitialize() };
}

fn init_com() -> windows::core::Result<()> {
    unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        )
        // S_FALSE (already initialized on this thread) is not an error.
        .ok()
    }
}

/// One open loopback session. Fields are plain copies of the mix format, so the
/// `WAVEFORMATEX` the client owns is freed as soon as `Initialize` returns.
struct LoopbackSession {
    client: windows::Win32::Media::Audio::IAudioClient,
    capture: windows::Win32::Media::Audio::IAudioCaptureClient,
    channels: usize,
    sample_rate: u32,
    format: SampleFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleFormat {
    Float32,
    Pcm16,
}

impl LoopbackSession {
    fn run(&mut self, sink: &AudioSink, stop: &AtomicBool) {
        let mut mono: Vec<f32> = Vec::with_capacity(FFT_MAX_SIZE);
        while !stop.load(Ordering::Acquire) {
            let Ok(mut packet) = self.packet_size() else {
                return;
            };
            if packet == 0 {
                // WASAPI pushes every ~10 ms; polling faster only burns CPU.
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            while packet > 0 {
                if stop.load(Ordering::Acquire) {
                    let _ = unsafe { self.client.Stop() };
                    return;
                }
                let Ok((data, frames, flags)) = (unsafe { self.next_packet() }) else {
                    return;
                };
                mono.clear();
                let silent = flags & BUFFER_SILENT != 0;
                if !silent {
                    self.push_mono(data, frames, &mut mono);
                }
                if unsafe { self.capture.ReleaseBuffer(frames) }.is_err() {
                    return;
                }
                if !mono.is_empty() || silent {
                    sink(SpectrumAnalyzer::compute_bins(
                        &mono,
                        self.sample_rate,
                        MAX_BARS,
                    ));
                }
                match self.packet_size() {
                    Ok(next) => packet = next,
                    Err(_) => return,
                }
            }
        }
        // Dropping the handle without stopping leaves the client running.
        let _ = unsafe { self.client.Stop() };
    }

    fn packet_size(&self) -> windows::core::Result<u32> {
        unsafe { self.capture.GetNextPacketSize() }
    }

    /// Borrows the next packet's samples. The caller must `ReleaseBuffer`.
    unsafe fn next_packet(&self) -> windows::core::Result<(*const u8, u32, u32)> {
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut frames = 0u32;
        let mut flags = 0u32;
        self.capture
            .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
        Ok((data, frames, flags))
    }

    /// Folds the interleaved channels to mono, bounded to one FFT block.
    fn push_mono(&self, data: *const u8, frames: u32, mono: &mut Vec<f32>) {
        if data.is_null() || frames == 0 {
            return;
        }
        let channels = self.channels.max(1);
        let take = (frames as usize).min(FFT_MAX_SIZE / channels);
        let total = take * channels;
        let scale = 1.0 / channels as f32;
        match self.format {
            SampleFormat::Float32 => {
                let samples = unsafe { std::slice::from_raw_parts(data as *const f32, total) };
                for frame in samples.chunks_exact(channels) {
                    let sum: f32 = frame.iter().copied().sum();
                    mono.push((sum * scale).clamp(-1.0, 1.0));
                }
            }
            SampleFormat::Pcm16 => {
                let samples = unsafe { std::slice::from_raw_parts(data as *const i16, total) };
                for frame in samples.chunks_exact(channels) {
                    let sum: f32 = frame
                        .iter()
                        .map(|sample| *sample as f32 / i16::MAX as f32)
                        .sum();
                    mono.push((sum * scale).clamp(-1.0, 1.0));
                }
            }
        }
    }
}

/// Opens the default render endpoint in loopback mode. Any missing endpoint,
/// unsupported format, or denied service is `None`, which the thread reads as
/// "stay silent".
fn open_loopback() -> Option<LoopbackSession> {
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let client = activate_audio_client(&device)?;
        // Shared mode only accepts the endpoint's own mix format.
        let raw = client.GetMixFormat().ok()?;
        let format = classify(raw);
        let channels = usize::from((*raw).nChannels.max(1));
        let sample_rate = (*raw).nSamplesPerSec;
        let initialized = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            0,
            0,
            raw,
            None,
        );
        CoTaskMemFree(Some(raw as *const _));
        initialized.ok()?;
        let format = format?;
        let capture: IAudioCaptureClient = client.GetService().ok()?;
        client.Start().ok()?;
        Some(LoopbackSession {
            client,
            capture,
            channels,
            sample_rate,
            format,
        })
    }
}

/// `IMMDevice::Activate` for an `IAudioClient`.
///
/// windows 0.62 gates the typed method behind the
/// `Win32_System_Com_StructuredStorage` and `Win32_System_Variant` features,
/// which this crate does not enable, and the brief keeps `Cargo.toml` out of
/// scope. The COM method itself is always vtable slot 3, so this calls that
/// slot directly with the two documented arguments the typed wrapper would
/// pass: the requested IID and a null activation parameter.
unsafe fn activate_audio_client(
    device: &windows::Win32::Media::Audio::IMMDevice,
) -> Option<windows::Win32::Media::Audio::IAudioClient> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::IAudioClient;

    let raw = activate_raw(device, &IAudioClient::IID)?;
    Some(Interface::from_raw(raw))
}

/// Slot-3 `Activate` for any interface on the endpoint. Shared by the loopback
/// client and the volume control, which both need the same bypass.
unsafe fn activate_raw(
    device: &windows::Win32::Media::Audio::IMMDevice,
    iid: &windows::core::GUID,
) -> Option<*mut core::ffi::c_void> {
    use windows::core::Interface;
    use windows::Win32::System::Com::CLSCTX_ALL;

    type ActivateFn = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const windows::core::GUID,
        windows::Win32::System::Com::CLSCTX,
        *const core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows::core::HRESULT;

    let raw = Interface::as_raw(device);
    if raw.is_null() {
        return None;
    }
    // Slots 0..=2 are QueryInterface, AddRef, and Release; Activate is slot 3.
    let vtable = *(raw as *const *const ActivateFn);
    if vtable.is_null() {
        return None;
    }
    let activate: ActivateFn = *vtable.add(3);
    let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
    let result = activate(raw, iid, CLSCTX_ALL, std::ptr::null(), &mut out);
    if result.is_err() || out.is_null() {
        return None;
    }
    Some(out)
}

/// A COM apartment owned by one reading, so a call from the UI thread never
/// leaves the thread initialised as a side effect.
pub(crate) struct ComScope {
    owned: bool,
}

impl ComScope {
    pub(crate) fn enter() -> Self {
        // A thread that GPUI or OLE already initialised reports S_FALSE, which
        // still needs the matching `CoUninitialize`.
        let owned = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        }
        .is_ok();
        Self { owned }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.owned {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// Master volume of the default render endpoint as `(percent, muted)`.
///
/// The HUD trigger supplies the key press; this supplies the value, so the
/// overlay never shows the percent it had before another app changed it. `None`
/// on a machine with no render endpoint.
pub fn read_master_volume() -> Option<(u8, bool)> {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    let _com = ComScope::enter();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let raw = activate_raw(&device, &IAudioEndpointVolume::IID)?;
        use windows::core::Interface;
        let volume: IAudioEndpointVolume = Interface::from_raw(raw);
        let level = volume.GetMasterVolumeLevelScalar().ok()?;
        let muted = volume
            .GetMute()
            .map(|muted| muted.as_bool())
            .unwrap_or(false);
        let percent = (level.clamp(0.0, 1.0) * 100.0).round() as u8;
        Some((percent, muted))
    }
}

/// Only the two formats worth converting are accepted; anything else is
/// silence rather than a wrong-looking visualizer.
unsafe fn classify(
    format: *const windows::Win32::Media::Audio::WAVEFORMATEX,
) -> Option<SampleFormat> {
    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    let header = &*format;
    let bits = header.wBitsPerSample;
    match header.wFormatTag {
        WAVE_FORMAT_IEEE_FLOAT if bits == 32 => Some(SampleFormat::Float32),
        WAVE_FORMAT_PCM if bits == 16 => Some(SampleFormat::Pcm16),
        // An extensible header wraps the same sub-formats; the bit depth is
        // enough to tell float from PCM for the two supported widths.
        WAVE_FORMAT_EXTENSIBLE if bits == 32 => Some(SampleFormat::Float32),
        WAVE_FORMAT_EXTENSIBLE if bits == 16 => Some(SampleFormat::Pcm16),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::FRAME_INTERVAL;

    fn sine(mix_hz: &[f32], sample_rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|index| {
                let t = index as f32 / sample_rate as f32;
                mix_hz
                    .iter()
                    .map(|hz| (std::f32::consts::TAU * hz * t).sin())
                    .sum::<f32>()
                    / mix_hz.len() as f32
            })
            .collect()
    }

    fn peak_bar(bins: &[f32]) -> usize {
        let mut peak = 0usize;
        for (index, level) in bins.iter().enumerate() {
            if *level > bins[peak] {
                peak = index;
            }
        }
        peak
    }

    #[test]
    fn fft_bins_map_44100_and_48000() {
        const BARS: usize = 32;
        const FRAMES: usize = 8_192;
        let expected_low = SpectrumAnalyzer::bar_index_for(440.0, BARS);
        let expected_high = SpectrumAnalyzer::bar_index_for(4_000.0, BARS);
        assert_ne!(
            expected_low, expected_high,
            "440 Hz and 4 kHz must land in different bars"
        );

        for sample_rate in [44_100u32, 48_000u32] {
            // A lone 440 Hz tone peaks in the bass bar, at both rates.
            let low = SpectrumAnalyzer::compute_bins(
                &sine(&[440.0], sample_rate, FRAMES),
                sample_rate,
                BARS,
            );
            assert_eq!(low.len(), BARS);
            assert_eq!(
                peak_bar(&low),
                expected_low,
                "440 Hz at {sample_rate} Hz must peak in bar {expected_low}"
            );
            assert!(
                low[expected_low] > 0.5,
                "a full-scale tone must read near full height, got {}",
                low[expected_low]
            );

            // A lone 4 kHz tone peaks in its own, higher bar.
            let high = SpectrumAnalyzer::compute_bins(
                &sine(&[4_000.0], sample_rate, FRAMES),
                sample_rate,
                BARS,
            );
            assert_eq!(
                peak_bar(&high),
                expected_high,
                "4 kHz at {sample_rate} Hz must peak in bar {expected_high}"
            );

            // Both tones together: each bar still leads its own band.
            let mixed = SpectrumAnalyzer::compute_bins(
                &sine(&[440.0, 4_000.0], sample_rate, FRAMES),
                sample_rate,
                BARS,
            );
            assert!(
                mixed[expected_low] > mixed[expected_low - 1]
                    && mixed[expected_low] > mixed[expected_low + 1],
                "440 Hz must still be the local peak at {sample_rate} Hz"
            );
            assert!(
                mixed[expected_high] > mixed[expected_high - 1]
                    && mixed[expected_high] > mixed[expected_high + 1],
                "4 kHz must still be the local peak at {sample_rate} Hz"
            );
        }

        // Silence is exact zero, never a low fuzzy row.
        let silence = SpectrumAnalyzer::compute_bins(&vec![0.0; FRAMES], 48_000, BARS);
        assert!(silence.iter().all(|level| *level == 0.0));
        // Degenerate inputs stay quiet instead of panicking.
        assert!(SpectrumAnalyzer::compute_bins(&[], 48_000, BARS)
            .iter()
            .all(|level| *level == 0.0));
        assert!(SpectrumAnalyzer::compute_bins(&[0.5; 64], 0, BARS)
            .iter()
            .all(|level| *level == 0.0));
        assert!(SpectrumAnalyzer::compute_bins(&[0.5; 64], 48_000, 0).is_empty());
        // Every level stays inside the painted range.
        let levels = SpectrumAnalyzer::compute_bins(
            &sine(&[120.0, 1_000.0, 9_000.0], 48_000, FRAMES),
            48_000,
            MAX_BARS,
        );
        assert_eq!(levels.len(), MAX_BARS);
        assert!(levels.iter().all(|level| (0.0..=1.0).contains(level)));
    }

    #[test]
    fn audio_notify_coalesces_to_one_per_frame() {
        let t0 = Instant::now();
        let mut coalescer = AudioCoalescer::new();
        let bins = |value: f32| SmallVec::from_slice(&[value, value, value, value]);

        // The first frame arms the shared 60 Hz deadline.
        coalescer.publish(bins(0.05));
        let first = coalescer.take_frame(t0);
        assert_eq!(first.len(), 1, "one publish paints one frame");
        assert_eq!(coalescer.audio_frames(), 1);

        // 240 capture callbacks inside one frame window (4.17 ms apart) must
        // never paint, and must leave exactly one pending value: the newest.
        let mut latest = 0.0f32;
        for index in 1..=240u32 {
            latest = index as f32 / 240.0;
            coalescer.publish(bins(latest));
            let early = coalescer.take_frame(t0 + Duration::from_millis(1));
            assert!(
                early.is_empty(),
                "callback {index} painted inside the frame window"
            );
        }
        assert_eq!(coalescer.pending_len(), 1, "240 updates keep one value");
        assert_eq!(coalescer.audio_frames(), 1, "no frame was emitted early");

        let frame = coalescer.take_frame(t0 + FRAME_INTERVAL);
        assert_eq!(
            frame.len(),
            1,
            "240 updates coalesce into exactly one frame"
        );
        let Notify::Audio(spectrum) = &frame[0] else {
            panic!("the coalesced frame must be an audio spectrum");
        };
        assert_eq!(spectrum.bins.as_slice(), bins(latest).as_slice());
        assert_eq!(coalescer.audio_frames(), 2);
        assert!(coalescer.take_frame(t0 + FRAME_INTERVAL * 2).is_empty());

        // A whole second of callbacks can never exceed 60 painted frames.
        let mut coalescer = AudioCoalescer::new();
        let mut painted = 0usize;
        for step in 0..240u32 {
            let now = t0 + Duration::from_micros(u64::from(step) * 4_167);
            coalescer.publish(bins(step as f32));
            painted += coalescer
                .take_frame(now)
                .iter()
                .filter(|notify| matches!(notify, Notify::Audio(_)))
                .count();
        }
        assert!(
            painted <= 60,
            "a second of capture painted {painted} frames, above the 60 Hz bound"
        );
    }
}
