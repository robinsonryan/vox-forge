//! Audio capture using cpal.
//!
//! Platform-agnostic audio recording. cpal handles the backend
//! selection (ALSA/PipeWire on Linux, WASAPI on Windows).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::error::{Error, Result};

/// Information about an audio input device.
#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub name: String,
    pub is_default: bool,
}

/// Shared state between the always-on audio stream and the capture API.
struct CaptureState {
    /// Circular buffer holding the most recent pre-roll samples.
    pre_roll: VecDeque<f32>,
    /// Maximum number of samples to keep in the pre-roll buffer.
    pre_roll_capacity: usize,
    /// Recording buffer — samples are appended here while recording.
    recording_buf: Vec<f32>,
    /// Whether we are currently recording.
    is_recording: bool,
    /// Ambient sample being collected; `None` unless calibrating.
    calibration: Option<CalibrationSample>,
}

/// Ambient audio collected for calibration, up to `target` samples.
struct CalibrationSample {
    samples: Vec<f32>,
    target: usize,
}

impl CaptureState {
    /// Feed samples captured while not recording.
    fn push_idle(&mut self, data: &[f32]) {
        for &sample in data {
            if self.pre_roll.len() >= self.pre_roll_capacity {
                self.pre_roll.pop_front();
            }
            self.pre_roll.push_back(sample);
        }
        if let Some(cal) = &mut self.calibration {
            let wanted = cal.target.saturating_sub(cal.samples.len());
            cal.samples
                .extend_from_slice(&data[..wanted.min(data.len())]);
        }
    }

    fn begin_calibration(&mut self, target: usize) {
        self.calibration = Some(CalibrationSample {
            samples: Vec::with_capacity(target),
            target,
        });
    }

    /// Stop collecting and return the calibration sample.
    fn end_calibration(&mut self) -> Vec<f32> {
        self.calibration
            .take()
            .map(|cal| cal.samples)
            .unwrap_or_default()
    }
}

/// Percentile of window levels taken as the noise floor. Low, so keypresses
/// or a few words during the sample do not raise it.
const NOISE_FLOOR_PERCENTILE: usize = 20;

/// Noise floor of `samples` in dB, or `None` if there is too little audio.
///
/// All-zero windows are left out: they come from a stream that is still
/// starting or a muted microphone, not from the room.
fn noise_floor_db(samples: &[f32], sample_rate: u32) -> Option<f32> {
    let window_size = (sample_rate as usize * 50) / 1000;
    let mut window_dbs: Vec<f32> = samples
        .chunks(window_size)
        .filter(|chunk| chunk.len() >= window_size / 2)
        .map(super::vad::compute_rms)
        .filter(|&rms| rms > 0.0)
        .map(super::amplitude_to_db)
        .collect();
    window_dbs.sort_by(f32::total_cmp);

    let last = window_dbs.len().checked_sub(1)?;
    Some(window_dbs[last * NOISE_FLOOR_PERCENTILE / 100])
}

/// Audio capture manager with always-on pre-roll buffer.
///
/// Starts a background audio stream on creation that continuously fills a
/// circular pre-roll buffer. When `start_recording()` is called, the pre-roll
/// samples are prepended to the recording so speech that started just before
/// the hotkey press is captured.
pub struct AudioCapture {
    _stream: cpal::Stream,
    state: Arc<Mutex<CaptureState>>,
    recording_flag: Arc<AtomicBool>,
    native_sample_rate: u32,
    target_sample_rate: u32,
}

impl AudioCapture {
    /// Create a new `AudioCapture` with the specified device (or default).
    ///
    /// Immediately starts a background audio stream that feeds the pre-roll
    /// buffer. `pre_roll_ms` controls how many milliseconds of audio are
    /// kept for prepending when recording starts.
    pub fn new(device_name: Option<&str>, pre_roll_ms: u64) -> Result<Self> {
        let host = cpal::default_host();

        let device = if let Some(name) = device_name {
            host.input_devices()
                .map_err(|e| Error::Audio(format!("Failed to enumerate devices: {e}")))?
                .find(|d| d.name().is_ok_and(|n| n == name))
                .ok_or_else(|| Error::Audio(format!("Audio device '{name}' not found")))?
        } else {
            host.default_input_device()
                .ok_or_else(|| Error::Audio("No default input device found".to_string()))?
        };

        let config = device
            .default_input_config()
            .map_err(|e| Error::Audio(format!("No supported input config: {e}")))?;

        let native_sample_rate = config.sample_rate().0;
        let target_sample_rate = 16_000u32;

        // Pre-roll capacity in native-rate samples
        #[allow(clippy::cast_possible_truncation)]
        let pre_roll_capacity = (u64::from(native_sample_rate) * pre_roll_ms / 1000) as usize;

        let state = Arc::new(Mutex::new(CaptureState {
            pre_roll: VecDeque::with_capacity(pre_roll_capacity),
            pre_roll_capacity,
            recording_buf: Vec::new(),
            is_recording: false,
            calibration: None,
        }));

        let recording_flag = Arc::new(AtomicBool::new(false));

        // Build the always-on background stream
        let state_clone = Arc::clone(&state);
        let flag_clone = Arc::clone(&recording_flag);

        let stream_config = cpal::StreamConfig {
            channels: 1,
            sample_rate: cpal::SampleRate(native_sample_rate),
            buffer_size: cpal::BufferSize::Default,
        };

        let err_fn = |err: cpal::StreamError| {
            tracing::error!("Audio stream error: {err}");
        };

        let stream = device
            .build_input_stream(
                &stream_config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    if flag_clone.load(Ordering::Relaxed) {
                        // Recording mode: append to recording buffer
                        if let Ok(mut s) = state_clone.lock() {
                            s.recording_buf.extend_from_slice(data);
                        }
                    } else {
                        // Idle mode: feed pre-roll (and calibration, if running)
                        if let Ok(mut s) = state_clone.lock() {
                            s.push_idle(data);
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| Error::Audio(format!("Failed to build input stream: {e}")))?;

        stream
            .play()
            .map_err(|e| Error::Audio(format!("Failed to start stream: {e}")))?;

        tracing::info!(
            "Audio capture started (pre-roll: {pre_roll_ms}ms, {pre_roll_capacity} samples)"
        );

        Ok(Self {
            _stream: stream,
            state,
            recording_flag,
            native_sample_rate,
            target_sample_rate,
        })
    }

    /// Measure the ambient noise floor in dB over the next `duration_ms`;
    /// `None` if the microphone delivered no audio.
    ///
    /// Waits without blocking the async runtime while the stream callback
    /// collects the sample; the pre-roll buffer keeps filling as normal.
    pub async fn calibrate_noise_floor(&self, duration_ms: u64) -> Option<f32> {
        #[allow(clippy::cast_possible_truncation)]
        let sample_count = (u64::from(self.native_sample_rate) * duration_ms / 1000) as usize;
        if let Ok(mut s) = self.state.lock() {
            s.begin_calibration(sample_count);
        }

        tokio::time::sleep(std::time::Duration::from_millis(duration_ms)).await;

        let samples = self
            .state
            .lock()
            .map(|mut s| s.end_calibration())
            .unwrap_or_default();

        noise_floor_db(&samples, self.native_sample_rate)
    }

    /// List available audio input devices.
    pub fn list_devices() -> Result<Vec<AudioDevice>> {
        let host = cpal::default_host();
        let default_name = host.default_input_device().and_then(|d| d.name().ok());

        let mut devices = Vec::new();
        for device in host
            .input_devices()
            .map_err(|e| Error::Audio(format!("Failed to enumerate devices: {e}")))?
        {
            if let Ok(name) = device.name() {
                let is_default = default_name.as_deref() == Some(&name);
                devices.push(AudioDevice { name, is_default });
            }
        }
        Ok(devices)
    }

    /// Start recording. Drains the pre-roll buffer and begins capturing.
    /// Returns a handle to stop recording and retrieve the audio.
    pub fn start_recording(&self) -> Result<RecordingHandle> {
        let mut state = self
            .state
            .lock()
            .map_err(|e| Error::Audio(format!("Failed to lock capture state: {e}")))?;

        // Drain pre-roll into the recording buffer
        state.recording_buf.clear();
        let pre_roll: Vec<f32> = state.pre_roll.drain(..).collect();
        let pre_roll_samples = pre_roll.len();
        state.recording_buf.extend(pre_roll);
        state.is_recording = true;
        drop(state);

        // Set the atomic flag so the stream callback switches to recording mode
        self.recording_flag.store(true, Ordering::Relaxed);

        tracing::debug!("Recording started with {pre_roll_samples} pre-roll samples");

        Ok(RecordingHandle {
            state: Arc::clone(&self.state),
            recording_flag: Arc::clone(&self.recording_flag),
            native_sample_rate: self.native_sample_rate,
            target_sample_rate: self.target_sample_rate,
        })
    }

    /// The native sample rate of the selected device.
    pub fn sample_rate(&self) -> u32 {
        self.native_sample_rate
    }
}

/// Handle to an in-progress recording.
pub struct RecordingHandle {
    state: Arc<Mutex<CaptureState>>,
    recording_flag: Arc<AtomicBool>,
    native_sample_rate: u32,
    target_sample_rate: u32,
}

impl RecordingHandle {
    /// Get a snapshot of the most recent samples for VAD processing.
    ///
    /// Only copies the last `max_samples` samples instead of the entire buffer,
    /// avoiding O(n) clones on every poll for long recordings.
    pub fn tail_samples(&self, max_samples: usize) -> Vec<f32> {
        self.state
            .lock()
            .map(|s| {
                let buf = &s.recording_buf;
                let start = buf.len().saturating_sub(max_samples);
                buf[start..].to_vec()
            })
            .unwrap_or_default()
    }

    /// Stop recording and return the audio buffer resampled to 16 kHz.
    pub fn stop(self) -> Result<AudioBuffer> {
        // Switch back to pre-roll mode
        self.recording_flag.store(false, Ordering::Relaxed);

        // Lock guarantees any in-progress callback has finished writing.
        let mut state = self
            .state
            .lock()
            .map_err(|e| Error::Audio(format!("Failed to get audio buffer: {e}")))?;

        state.is_recording = false;
        let samples = std::mem::take(&mut state.recording_buf);
        drop(state);

        let samples = if self.native_sample_rate == self.target_sample_rate {
            samples
        } else {
            resample(&samples, self.native_sample_rate, self.target_sample_rate)
        };

        let duration_ms = (samples.len() as u64 * 1000) / u64::from(self.target_sample_rate);

        Ok(AudioBuffer {
            samples,
            sample_rate: self.target_sample_rate,
            duration_ms,
        })
    }

    /// The number of samples recorded so far.
    pub fn sample_count(&self) -> usize {
        self.state.lock().map_or(0, |s| s.recording_buf.len())
    }
}

/// Recorded audio buffer ready for transcription.
pub struct AudioBuffer {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub duration_ms: u64,
}

impl AudioBuffer {
    /// Peak amplitude across all samples.
    pub fn peak_amplitude(&self) -> f32 {
        self.samples.iter().map(|s| s.abs()).fold(0.0_f32, f32::max)
    }

    /// Peak amplitude in decibels.
    pub fn peak_db(&self) -> f32 {
        super::amplitude_to_db(self.peak_amplitude())
    }

    /// Encode as WAV bytes (16-bit PCM mono) for cloud API upload.
    pub fn to_wav_bytes(&self) -> Result<Vec<u8>> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };

        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = hound::WavWriter::new(&mut cursor, spec)
                .map_err(|e| Error::Audio(format!("WAV encoding error: {e}")))?;
            for &sample in &self.samples {
                #[allow(clippy::cast_possible_truncation)]
                let s = (sample * 32_767.0).clamp(-32_768.0, 32_767.0) as i16;
                writer
                    .write_sample(s)
                    .map_err(|e| Error::Audio(format!("WAV sample write error: {e}")))?;
            }
            writer
                .finalize()
                .map_err(|e| Error::Audio(format!("WAV finalize error: {e}")))?;
        }
        Ok(cursor.into_inner())
    }
}

/// Linear interpolation resampling from `from_rate` to `to_rate`.
#[allow(clippy::cast_precision_loss)]
fn resample(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || samples.is_empty() {
        return samples.to_vec();
    }

    let ratio = f64::from(from_rate) / f64::from(to_rate);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let output_len = (samples.len() as f64 / ratio) as usize;
    let mut output = Vec::with_capacity(output_len);

    for i in 0..output_len {
        let src_idx = i as f64 * ratio;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let idx = src_idx as usize;
        #[allow(clippy::cast_possible_truncation)]
        let frac = (src_idx - idx as f64) as f32;

        let sample = if idx + 1 < samples.len() {
            samples[idx] * (1.0 - frac) + samples[idx + 1] * frac
        } else if idx < samples.len() {
            samples[idx]
        } else {
            0.0
        };
        output.push(sample);
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── noise floor calibration tests ──────────────────────────────

    const RATE: u32 = 16_000;

    /// `ms` of a constant signal whose RMS level is `db`.
    fn level(db: f32, ms: usize) -> Vec<f32> {
        vec![10.0_f32.powf(db / 20.0); RATE as usize * ms / 1000]
    }

    fn capture_state(pre_roll_capacity: usize) -> CaptureState {
        CaptureState {
            pre_roll: VecDeque::new(),
            pre_roll_capacity,
            recording_buf: Vec::new(),
            is_recording: false,
            calibration: None,
        }
    }

    #[test]
    fn noise_floor_ignores_loud_bursts() {
        // 900 ms is under half of the 2 s sample; 1400 ms would defeat a median.
        for burst_ms in [900, 1400] {
            let mut samples = level(-64.5, 300);
            samples.extend(level(-20.0, burst_ms));
            samples.extend(level(-64.5, 1700 - burst_ms));
            let floor = noise_floor_db(&samples, RATE).expect("enough audio");
            assert!(
                (floor - (-64.5)).abs() < 0.1,
                "{burst_ms} ms burst raised the floor to {floor}"
            );
        }
    }

    #[test]
    fn noise_floor_needs_audio() {
        assert_eq!(noise_floor_db(&[], RATE), None);
        assert_eq!(noise_floor_db(&level(-60.0, 10), RATE), None);
    }

    #[test]
    fn noise_floor_leaves_out_digital_silence() {
        // A stream that delivers zeros until the device is running.
        for zeros_ms in [400, 1500] {
            let mut samples = vec![0.0; RATE as usize * zeros_ms / 1000];
            samples.extend(level(-64.5, 2000 - zeros_ms));
            let floor = noise_floor_db(&samples, RATE).expect("enough audio");
            assert!(
                (floor - (-64.5)).abs() < 0.1,
                "{zeros_ms} ms of zeros lowered the floor to {floor}"
            );
        }
    }

    #[test]
    fn noise_floor_of_a_muted_microphone_is_none() {
        assert_eq!(noise_floor_db(&vec![0.0; RATE as usize * 2], RATE), None);
    }

    #[test]
    fn calibration_collects_full_duration_while_pre_roll_keeps_filling() {
        let mut state = capture_state(level(0.0, 500).len());
        state.begin_calibration(level(0.0, 2000).len());

        // The first 1.5 s falls outside what the 500 ms pre-roll can hold.
        for chunk in level(-60.0, 1500).chunks(512) {
            state.push_idle(chunk);
        }
        for chunk in level(-30.0, 500).chunks(512) {
            state.push_idle(chunk);
        }

        assert_eq!(state.pre_roll.len(), level(0.0, 500).len());
        let samples = state.end_calibration();
        assert_eq!(samples.len(), level(0.0, 2000).len());
        assert!((samples[0] - level(-60.0, 1)[0]).abs() < f32::EPSILON);
    }

    #[test]
    fn calibration_is_bounded_and_off_after_it_ends() {
        let mut state = capture_state(10);
        state.begin_calibration(100);
        state.push_idle(&[0.1; 250]);
        assert_eq!(state.end_calibration().len(), 100);

        state.push_idle(&[0.1; 250]);
        assert!(state.calibration.is_none());
        assert_eq!(state.end_calibration(), Vec::<f32>::new());
    }

    // ── resample tests ─────────────────────────────────────────────

    #[test]
    fn resample_same_rate_returns_identical() {
        let input = vec![0.1, 0.2, 0.3, 0.4];
        let output = resample(&input, 16000, 16000);
        assert_eq!(input, output);
    }

    #[test]
    fn resample_empty_input() {
        let output = resample(&[], 48000, 16000);
        assert_eq!(output, Vec::<f32>::new());
    }

    #[test]
    fn resample_downsample_48k_to_16k() {
        // 48 samples at 48 kHz = 1 ms -> should produce ~16 samples at 16 kHz
        let input: Vec<f32> = (0..48_u16).map(|i| f32::from(i) / 48.0).collect();
        let output = resample(&input, 48000, 16000);
        assert_eq!(output.len(), 16);
        // First sample should be 0.0
        assert!((output[0] - 0.0).abs() < 1e-5);
        // Values should be monotonically increasing
        for w in output.windows(2) {
            assert!(w[1] >= w[0], "Expected monotonic increase");
        }
    }

    #[test]
    fn resample_upsample_16k_to_48k() {
        let input: Vec<f32> = (0..16_u16).map(|i| f32::from(i) / 16.0).collect();
        let output = resample(&input, 16000, 48000);
        assert_eq!(output.len(), 48);
        // First sample preserved
        assert!((output[0] - 0.0).abs() < 1e-5);
        // Should be monotonically increasing
        for w in output.windows(2) {
            assert!(w[1] >= w[0], "Expected monotonic increase");
        }
    }

    #[test]
    fn resample_preserves_constant_signal() {
        let input = vec![0.5_f32; 480];
        let output = resample(&input, 48000, 16000);
        for s in &output {
            assert!(
                (s - 0.5).abs() < 1e-5,
                "Constant signal should be preserved"
            );
        }
    }

    // ── AudioBuffer WAV encoding tests ─────────────────────────────

    #[test]
    fn wav_bytes_starts_with_riff_header() {
        let buf = AudioBuffer {
            samples: vec![0.0; 160],
            sample_rate: 16000,
            duration_ms: 10,
        };
        let wav = buf.to_wav_bytes().expect("WAV encoding should succeed");
        assert!(wav.len() > 44, "WAV should have header + data");
        assert_eq!(&wav[..4], b"RIFF", "Should start with RIFF header");
        assert_eq!(&wav[8..12], b"WAVE", "Should contain WAVE format");
    }

    #[test]
    fn wav_bytes_roundtrip_via_hound() {
        let samples = vec![0.0, 0.5, -0.5, 1.0, -1.0];
        let buf = AudioBuffer {
            samples: samples.clone(),
            sample_rate: 16000,
            duration_ms: 0,
        };
        let wav = buf.to_wav_bytes().expect("WAV encoding should succeed");

        // Read back with hound
        let cursor = std::io::Cursor::new(wav);
        let mut reader = hound::WavReader::new(cursor).expect("WAV should be valid");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.sample_rate, 16000);
        assert_eq!(spec.bits_per_sample, 16);

        let decoded: Vec<i16> = reader.samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(decoded.len(), samples.len());
        // Check that values round-trip reasonably (within 16-bit quantization)
        for (orig, &decoded_s) in samples.iter().zip(&decoded) {
            #[allow(clippy::cast_possible_truncation)]
            let expected = (orig * 32_767.0).clamp(-32_768.0, 32_767.0) as i16;
            assert_eq!(decoded_s, expected);
        }
    }

    #[test]
    fn wav_bytes_empty_buffer() {
        let buf = AudioBuffer {
            samples: vec![],
            sample_rate: 16000,
            duration_ms: 0,
        };
        let wav = buf.to_wav_bytes().expect("Empty WAV should still succeed");
        // Just a header, no sample data
        assert_ne!(wav, Vec::<u8>::new());
        assert_eq!(&wav[..4], b"RIFF");
    }

    #[test]
    fn wav_bytes_clamps_out_of_range() {
        // Samples exceeding [-1, 1] should be clamped
        let buf = AudioBuffer {
            samples: vec![2.0, -2.0],
            sample_rate: 16000,
            duration_ms: 0,
        };
        let wav = buf
            .to_wav_bytes()
            .expect("Should not error on out-of-range");
        let cursor = std::io::Cursor::new(wav);
        let mut reader = hound::WavReader::new(cursor).unwrap();
        let decoded: Vec<i16> = reader.samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(decoded[0], 32_767); // clamped positive
        assert_eq!(decoded[1], -32_768); // clamped negative
    }
}
