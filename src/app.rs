//! Core application driver for the dictation pipeline.
//!
//! Coordinates the state machine, audio capture, STT, LLM formatting,
//! and text output. The primary mode is push-to-talk.

use tokio::sync::mpsc;

use crate::audio::capture::AudioCapture;
use crate::audio::vad::Calibration;
use crate::config::{AudioConfig, Config};
use crate::context::WindowDetector;
use crate::corrections::CorrectionLog;
use crate::error::Result;
use crate::format::prompt::{self, FormattingMode};
use crate::hotkey::listener::HotkeyEvent;
use crate::output::TextOutput;
use crate::output::typing::TypingOutput;
use crate::providers::llm::LlmProvider;
use crate::providers::stt::SttProvider;
use crate::state::{DictationCommand, DictationEvent, DictationState, DictationStateMachine};
use crate::ui::tray::{TrayHandle, TrayState};

/// Commands sent to the daemon from IPC or the tray (not hotkey events).
#[derive(Debug)]
pub enum DaemonCommand {
    /// Re-sample ambient noise and update the silence threshold.
    Recalibrate,
    /// Reload config from disk and apply changes.
    ReloadConfig,
}

/// How long to sample ambient noise when calibrating.
const CALIBRATION_MS: u64 = 2000;

/// Measure ambient noise and derive the silence threshold from it.
#[allow(clippy::cast_possible_truncation)]
async fn calibrate(capture: &AudioCapture, audio: &AudioConfig) -> Calibration {
    tracing::info!("Calibrating silence threshold ({CALIBRATION_MS}ms ambient sample)...");
    let margin = audio.silence_margin_db as f32;
    let max = audio.silence_threshold_max_db as f32;
    let calibration = Calibration::new(
        capture.calibrate_noise_floor(CALIBRATION_MS).await,
        margin,
        max,
    );
    let threshold = calibration.threshold_db;
    if let Some(floor) = calibration.noise_floor_db {
        tracing::info!(
            "Noise floor: {floor:.1} dB, margin: {margin:.1} dB, threshold: {threshold:.1} dB"
        );
    } else {
        tracing::warn!("No audio from the microphone: threshold set to {threshold:.1} dB");
    }
    if calibration.capped {
        tracing::warn!(
            "Room is loud: threshold limited to {max:.1} dB, recordings may need the hotkey to stop"
        );
    }
    calibration
}

/// Threshold after a config reload when the room is not measured again: the
/// manual value, or the `current` one limited to the new maximum.
#[allow(clippy::cast_possible_truncation)]
fn unmeasured_threshold(audio: &AudioConfig, current: f32) -> f32 {
    if audio.auto_silence_calibration {
        current.min(audio.silence_threshold_max_db as f32)
    } else {
        audio.silence_threshold_db as f32
    }
}

/// Notification text after a recalibration requested by the user.
fn recalibrated_message(calibration: &Calibration) -> String {
    if calibration.noise_floor_db.is_none() {
        return format!(
            "No audio from the microphone. Check that it is connected and not muted. \
             Threshold: {:.1} dB",
            calibration.threshold_db
        );
    }
    let mut message = format!(
        "Mic recalibrated: threshold {:.1} dB",
        calibration.threshold_db
    );
    if calibration.capped {
        message.push_str(". The room is loud, so you may need the hotkey to stop recording.");
    }
    message
}

/// Samples the VAD needs: its silence timeout plus 1 second of margin.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn vad_window_samples(audio: &AudioConfig, sample_rate: u32) -> usize {
    ((audio.silence_timeout_s + 1.0) * f64::from(sample_rate)) as usize
}

/// Why `event` ends a recording, for the log; `None` if it does not.
fn stop_reason(event: &DictationEvent) -> Option<&'static str> {
    match event {
        DictationEvent::HotkeyReleased | DictationEvent::HotkeyToggle => Some("hotkey"),
        DictationEvent::SilenceTimeout => Some("silence"),
        DictationEvent::MaxDurationReached => Some("max length"),
        DictationEvent::CancelPressed => Some("cancel"),
        _ => None,
    }
}

/// Core application that runs the dictation pipeline.
pub struct App {
    config: Config,
    stt: Box<dyn SttProvider>,
    llm: Box<dyn LlmProvider>,
    window_detector: Box<dyn WindowDetector>,
    output: TypingOutput,
    correction_log: CorrectionLog,
    state_machine: DictationStateMachine,
    tray: Option<TrayHandle>,
    /// Set by the toggle press that started the current dictation.
    skip_enter: bool,
}

impl App {
    pub fn new(
        config: Config,
        stt: Box<dyn SttProvider>,
        llm: Box<dyn LlmProvider>,
        window_detector: Box<dyn WindowDetector>,
        output: TypingOutput,
        correction_log: CorrectionLog,
        tray: Option<TrayHandle>,
    ) -> Self {
        Self {
            config,
            stt,
            llm,
            window_detector,
            output,
            correction_log,
            state_machine: DictationStateMachine::new(),
            tray,
            skip_enter: false,
        }
    }

    async fn set_tray_state(&self, state: TrayState) {
        if let Some(ref tray) = self.tray {
            tray.set_state(state).await;
        }
    }

    /// Show the user-facing side effect of a state-machine command issued
    /// mid-pipeline (e.g. "No speech detected", transcription errors).
    fn surface(command: &DictationCommand) {
        match command {
            DictationCommand::Notify { message } => crate::notify::notify("VoxForge", message),
            DictationCommand::HandleError { message } => {
                tracing::error!("Error: {message}");
                crate::notify::notify_error(message);
            }
            _ => {}
        }
    }

    /// Run the daemon loop -- listens for hotkey events and processes dictation.
    #[allow(clippy::too_many_lines)]
    pub async fn run_daemon(
        &mut self,
        mut hotkey_rx: mpsc::UnboundedReceiver<HotkeyEvent>,
        mut daemon_cmd_rx: mpsc::UnboundedReceiver<DaemonCommand>,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        use crate::audio::vad::{SharedThreshold, VoiceActivityDetector};
        use crate::config::HotkeyMode;

        let device_name = if self.config.audio.input_device.is_empty() {
            None
        } else {
            Some(self.config.audio.input_device.as_str())
        };
        let audio_capture = AudioCapture::new(device_name, self.config.audio.pre_roll_ms)?;

        // Determine silence threshold: auto-calibrate or use config value
        #[allow(clippy::cast_possible_truncation)]
        let silence_threshold_db = if self.config.audio.auto_silence_calibration {
            calibrate(&audio_capture, &self.config.audio)
                .await
                .threshold_db
        } else {
            self.config.audio.silence_threshold_db as f32
        };

        let shared_threshold = SharedThreshold::new(silence_threshold_db);

        #[allow(clippy::cast_possible_truncation)]
        let mut vad = VoiceActivityDetector::new(
            shared_threshold.clone(),
            self.config.audio.silence_timeout_s as f32,
            audio_capture.sample_rate(),
        );

        let is_push_to_talk = self.config.hotkey.mode == HotkeyMode::PushToTalk;
        crate::notify::notify_ready();

        tracing::info!(
            "Daemon running. Mode: {}. Press hotkey to dictate.",
            if is_push_to_talk {
                "push-to-talk"
            } else {
                "toggle"
            }
        );

        let mut recording: Option<(crate::audio::capture::RecordingHandle, std::time::Instant)> =
            None;

        loop {
            // Check shutdown signal
            if *shutdown_rx.borrow() {
                tracing::info!("Shutdown signal received, exiting daemon loop");
                break;
            }

            // Process hotkey events with a timeout so we can poll VAD
            let event = match tokio::time::timeout(
                std::time::Duration::from_millis(100),
                hotkey_rx.recv(),
            )
            .await
            {
                Ok(Some(hotkey_event)) => {
                    let dictation_event = match hotkey_event {
                        HotkeyEvent::TogglePressed { no_enter } => {
                            // Only the press that starts a dictation decides
                            // auto-enter; a manual stop press doesn't change it.
                            if *self.state_machine.state() == DictationState::Idle {
                                self.skip_enter = no_enter;
                            }
                            if is_push_to_talk {
                                DictationEvent::HotkeyPressed
                            } else {
                                DictationEvent::HotkeyToggle
                            }
                        }
                        HotkeyEvent::ToggleReleased => {
                            if is_push_to_talk {
                                DictationEvent::HotkeyReleased
                            } else {
                                continue; // Ignore release in toggle mode
                            }
                        }
                        HotkeyEvent::CancelPressed => DictationEvent::CancelPressed,
                    };
                    Some(dictation_event)
                }
                Ok(None) => break, // Channel closed
                Err(_) => {
                    // Timeout -- process daemon commands
                    while let Ok(cmd) = daemon_cmd_rx.try_recv() {
                        match cmd {
                            DaemonCommand::Recalibrate => {
                                if recording.is_some() {
                                    tracing::warn!("Cannot recalibrate during active recording");
                                    continue;
                                }
                                let calibration =
                                    calibrate(&audio_capture, &self.config.audio).await;
                                shared_threshold.set(calibration.threshold_db);
                                crate::notify::notify(
                                    "VoxForge",
                                    &recalibrated_message(&calibration),
                                );
                            }
                            DaemonCommand::ReloadConfig => {
                                match crate::config::Config::load() {
                                    Ok(new_config) => {
                                        tracing::info!("Config reloaded from disk");
                                        let threshold_db =
                                            if new_config.audio.auto_silence_calibration
                                                && recording.is_none()
                                            {
                                                // Re-calibrate with new margin and maximum
                                                calibrate(&audio_capture, &new_config.audio)
                                                    .await
                                                    .threshold_db
                                            } else {
                                                unmeasured_threshold(
                                                    &new_config.audio,
                                                    shared_threshold.get(),
                                                )
                                            };
                                        shared_threshold.set(threshold_db);
                                        tracing::info!("Silence threshold: {threshold_db:.1} dB");
                                        // Rebuild VAD if silence timeout changed
                                        #[allow(clippy::cast_possible_truncation)]
                                        if (new_config.audio.silence_timeout_s
                                            - self.config.audio.silence_timeout_s)
                                            .abs()
                                            > f64::EPSILON
                                        {
                                            vad = VoiceActivityDetector::new(
                                                shared_threshold.clone(),
                                                new_config.audio.silence_timeout_s as f32,
                                                audio_capture.sample_rate(),
                                            );
                                            tracing::info!(
                                                "VAD rebuilt with silence timeout: \
                                                 {:.1}s",
                                                new_config.audio.silence_timeout_s
                                            );
                                        }
                                        self.config = new_config;
                                    }
                                    Err(e) => {
                                        tracing::error!("Failed to reload config: {e}");
                                    }
                                }
                            }
                        }
                    }

                    // Check VAD if currently recording
                    if let Some((handle, start)) = &recording {
                        let samples = handle.tail_samples(vad_window_samples(
                            &self.config.audio,
                            audio_capture.sample_rate(),
                        ));
                        let elapsed = start.elapsed();
                        let vad_result = vad.analyze(&samples, elapsed);

                        // Log VAD state every ~1 second (every 10th poll)
                        let poll_count = elapsed.as_millis() / 100;
                        if poll_count.is_multiple_of(10) {
                            tracing::debug!(
                                "VAD: current={:.1}dB, peak={:.1}dB, silence={:?}, should_stop={}, samples={}",
                                vad_result.current_db,
                                vad_result.peak_db,
                                vad_result.silence_duration,
                                vad_result.should_stop,
                                samples.len(),
                            );
                        }

                        if vad_result.should_stop {
                            Some(DictationEvent::SilenceTimeout)
                        } else if elapsed
                            >= std::time::Duration::from_secs(self.config.audio.max_recording_s)
                        {
                            Some(DictationEvent::MaxDurationReached)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };

            if let Some(event) = event {
                let reason = stop_reason(&event);
                let command = self.state_machine.handle_event(event);

                // The command tells a real stop from an ignored event or a start.
                if matches!(
                    command,
                    DictationCommand::StopRecording | DictationCommand::Notify { .. }
                ) && let (Some(reason), Some((handle, start))) = (reason, &recording)
                {
                    let elapsed = start.elapsed();
                    let samples = handle.tail_samples(vad_window_samples(
                        &self.config.audio,
                        audio_capture.sample_rate(),
                    ));
                    let vad_result = vad.analyze(&samples, elapsed);
                    tracing::info!(
                        "[recording] Stop reason: {reason}, elapsed: {:.1}s, \
                         threshold: {:.1} dB, level: {:.1} dB, silence: {:.1}s",
                        elapsed.as_secs_f32(),
                        shared_threshold.get(),
                        vad_result.current_db,
                        vad_result.silence_duration.as_secs_f32(),
                    );
                }

                match command {
                    DictationCommand::StartRecording => {
                        self.set_tray_state(TrayState::Recording).await;
                        crate::notify::notify_recording();
                        tracing::info!("[recording] Started...");
                        match audio_capture.start_recording() {
                            Ok(handle) => {
                                recording = Some((handle, std::time::Instant::now()));
                            }
                            Err(e) => {
                                tracing::error!("[error] Audio capture failed: {e}");
                                crate::notify::notify_error(&e.to_string());
                                self.state_machine
                                    .handle_event(DictationEvent::ErrorOccurred {
                                        message: e.to_string(),
                                    });
                                self.set_tray_state(TrayState::Idle).await;
                            }
                        }
                    }
                    DictationCommand::StopRecording => {
                        self.set_tray_state(TrayState::Processing).await;
                        crate::notify::notify_processing();
                        if let Some((handle, _start)) = recording.take() {
                            let sample_count = handle.sample_count();
                            match handle.stop() {
                                Ok(buffer) => {
                                    // Show audio stats
                                    let peak_db = buffer.peak_db();
                                    println!(
                                        "[recording] Stopped. {}ms, {} samples, peak: {peak_db:.1} dB",
                                        buffer.duration_ms, sample_count,
                                    );

                                    if peak_db <= -90.0 {
                                        println!(
                                            "[warning] Audio appears silent — check your mic/device config"
                                        );
                                    }

                                    if buffer.duration_ms < self.config.audio.min_recording_ms {
                                        println!(
                                            "[skipped] Recording too short ({}ms < {}ms minimum)",
                                            buffer.duration_ms, self.config.audio.min_recording_ms
                                        );
                                        let cmd = self
                                            .state_machine
                                            .handle_event(DictationEvent::RecordingTooShort);
                                        Self::surface(&cmd);
                                    } else {
                                        // Process: transcribe -> format -> output
                                        self.process_audio(buffer).await;
                                    }
                                }
                                Err(e) => {
                                    crate::notify::notify_error(&e.to_string());
                                    self.state_machine.handle_event(
                                        DictationEvent::ErrorOccurred {
                                            message: e.to_string(),
                                        },
                                    );
                                }
                            }
                        }
                        // Every path above (empty transcript, too short, STT
                        // error, output done) ends back at Idle.
                        self.set_tray_state(TrayState::Idle).await;
                    }
                    DictationCommand::Notify { message } => {
                        // Sent on cancel: release the microphone and discard the audio.
                        if let Some((handle, _)) = recording.take()
                            && let Err(e) = handle.stop()
                        {
                            tracing::warn!("Failed to stop cancelled recording: {e}");
                        }
                        self.set_tray_state(TrayState::Idle).await;
                        crate::notify::notify("VoxForge", &message);
                    }
                    DictationCommand::HandleError { message } => {
                        tracing::error!("Error: {message}");
                        crate::notify::notify_error(&message);
                    }
                    DictationCommand::None => {}
                }
            }
        }

        Ok(())
    }

    /// Process audio through the STT -> LLM -> output pipeline.
    async fn process_audio(&mut self, buffer: crate::audio::capture::AudioBuffer) {
        // Step 1: Transcribe
        let Some(transcript) = self.transcribe(&buffer).await else {
            return;
        };

        if transcript.trim().is_empty() {
            tracing::debug!("[skipped] Empty transcription");
            return;
        }

        // Step 2: Detect context and resolve formatting mode
        let context = self
            .window_detector
            .active_window()
            .unwrap_or_else(|_| crate::context::AppContext::unknown());

        let mode = prompt::resolve_mode(
            &self.config.formatting.default_mode,
            &self.config.formatting.auto_rules,
            &context.app_name,
            &context.window_title,
            &context.executable,
        );

        println!(
            "[formatting] Mode: {mode:?}, app: {}, sending to LLM...",
            context.app_name
        );

        // Step 3: Format
        let formatted = self.format_transcript(&transcript, &mode, &context).await;

        self.state_machine
            .handle_event(DictationEvent::FormattingComplete {
                text: formatted.clone(),
            });

        // Step 4: Output
        self.output_text(&formatted, &context.executable, !self.skip_enter)
            .await;

        // Log the dictation for corrections
        let _ = self
            .correction_log
            .log_dictation(&transcript, &formatted, &context.app_name);
    }

    async fn transcribe(&mut self, buffer: &crate::audio::capture::AudioBuffer) -> Option<String> {
        println!(
            "[transcribing] Sending {}ms of audio to {}...",
            buffer.duration_ms,
            self.stt.display_name()
        );
        match self
            .stt
            .transcribe(&buffer.samples, buffer.sample_rate)
            .await
        {
            Ok(result) => {
                println!(
                    "[transcribed] ({}ms) \"{}\"",
                    result.duration_ms, result.text
                );
                let text = crate::dictionary::apply_terms(
                    &result.text,
                    &self.config.dictionary.custom_terms,
                );
                if text != result.text {
                    println!("[dictionary] \"{text}\"");
                }
                let cmd = self
                    .state_machine
                    .handle_event(DictationEvent::TranscriptionComplete { text: text.clone() });
                Self::surface(&cmd);
                Some(text)
            }
            Err(e) => {
                let cmd = self
                    .state_machine
                    .handle_event(DictationEvent::ErrorOccurred {
                        message: format!("Transcription failed: {e}"),
                    });
                Self::surface(&cmd);
                None
            }
        }
    }

    async fn format_transcript(
        &self,
        transcript: &str,
        mode: &FormattingMode,
        context: &crate::context::AppContext,
    ) -> String {
        if *mode == FormattingMode::Raw {
            let result = crate::format::fallback::format_fallback(
                transcript,
                &self.config.dictionary.custom_terms,
            );
            tracing::info!("[formatted] (fallback) \"{result}\"");
            return result;
        }

        let corrections_str = self
            .correction_log
            .format_for_prompt(self.config.corrections.max_examples)
            .unwrap_or_default();

        let system_prompt = prompt::build_system_prompt(
            mode,
            &context.app_name,
            &context.window_title,
            &self.config.dictionary.custom_terms,
            &corrections_str,
        );

        if let Some(prompt_text) = system_prompt {
            match tokio::time::timeout(
                std::time::Duration::from_millis(self.config.formatting.timeout_ms),
                self.llm
                    .format(&prompt_text, &prompt::wrap_transcript(transcript)),
            )
            .await
            {
                Ok(Ok(result)) => {
                    let text = prompt::strip_transcript_tags(&result.text);
                    tracing::info!("[formatted] ({}ms) \"{text}\"", result.duration_ms);
                    text.to_string()
                }
                Ok(Err(e)) => {
                    tracing::warn!("[warning] LLM failed: {e}");
                    tracing::info!("[formatted] (fallback)");
                    crate::format::fallback::format_fallback(
                        transcript,
                        &self.config.dictionary.custom_terms,
                    )
                }
                Err(_) => {
                    tracing::warn!(
                        "[warning] LLM timed out ({}ms limit)",
                        self.config.formatting.timeout_ms
                    );
                    tracing::info!("[formatted] (fallback)");
                    crate::format::fallback::format_fallback(
                        transcript,
                        &self.config.dictionary.custom_terms,
                    )
                }
            }
        } else {
            let result = crate::format::fallback::format_fallback(
                transcript,
                &self.config.dictionary.custom_terms,
            );
            tracing::info!("[formatted] (fallback) \"{result}\"");
            result
        }
    }

    async fn output_text(&mut self, formatted: &str, executable: &str, allow_enter: bool) {
        tracing::info!("[typing] Outputting text...");
        match self.output.output_text(formatted, executable, allow_enter) {
            Ok(()) => {
                tracing::info!("[done] Output complete");
            }
            Err(e) => {
                tracing::warn!("[warning] Typing failed ({e}), trying clipboard...");
                if let Err(e2) = crate::output::clipboard::paste_text(formatted) {
                    tracing::error!("[error] Clipboard also failed: {e2}");
                    crate::notify::notify_error("Output failed");
                } else {
                    tracing::info!("[done] Pasted via clipboard");
                }
            }
        }

        self.state_machine
            .handle_event(DictationEvent::OutputComplete);
        self.set_tray_state(TrayState::Idle).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::providers::llm::FormattingResult;
    use crate::providers::stt::{ModelInfo, ProviderHealth, TranscriptionResult};

    #[test]
    fn stop_reason_names_only_events_that_end_a_recording() {
        assert_eq!(stop_reason(&DictationEvent::HotkeyReleased), Some("hotkey"));
        assert_eq!(stop_reason(&DictationEvent::HotkeyToggle), Some("hotkey"));
        assert_eq!(
            stop_reason(&DictationEvent::SilenceTimeout),
            Some("silence")
        );
        assert_eq!(
            stop_reason(&DictationEvent::MaxDurationReached),
            Some("max length")
        );
        assert_eq!(stop_reason(&DictationEvent::CancelPressed), Some("cancel"));
        assert_eq!(stop_reason(&DictationEvent::HotkeyPressed), None);
    }

    #[test]
    fn recalibrated_message_mentions_loud_room_only_when_capped() {
        let quiet = recalibrated_message(&Calibration::new(Some(-64.5), 10.0, -48.0));
        assert_eq!(quiet, "Mic recalibrated: threshold -54.5 dB");

        let loud = recalibrated_message(&Calibration::new(Some(-44.4), 10.0, -48.0));
        assert!(loud.contains("-48.0 dB"));
        assert!(loud.contains("room is loud"));
        assert!(loud.contains("hotkey"));
    }

    #[test]
    fn recalibrated_message_reports_a_microphone_without_audio() {
        let message = recalibrated_message(&Calibration::new(None, 10.0, -48.0));
        assert!(message.contains("No audio from the microphone"));
        assert!(message.contains("-48.0 dB"));
        assert!(!message.contains("loud"));
    }

    #[test]
    fn reload_during_a_recording_limits_the_threshold_to_the_new_maximum() {
        let mut audio = AudioConfig {
            auto_silence_calibration: true,
            silence_threshold_max_db: -48.0,
            silence_threshold_db: -35.0,
            ..AudioConfig::default()
        };
        assert!((unmeasured_threshold(&audio, -30.0) - (-48.0)).abs() < f32::EPSILON);
        assert!((unmeasured_threshold(&audio, -54.5) - (-54.5)).abs() < f32::EPSILON);

        audio.auto_silence_calibration = false;
        assert!((unmeasured_threshold(&audio, -54.5) - (-35.0)).abs() < f32::EPSILON);
    }

    /// Speech engine that always hears `0`.
    struct StubStt(&'static str);

    #[async_trait::async_trait]
    impl SttProvider for StubStt {
        async fn transcribe(&self, _audio: &[f32], _rate: u32) -> Result<TranscriptionResult> {
            Ok(TranscriptionResult {
                text: self.0.to_string(),
                language_detected: None,
                duration_ms: 0,
                audio_duration_ms: 0,
            })
        }
        fn display_name(&self) -> &'static str {
            "stub"
        }
        fn is_local(&self) -> bool {
            true
        }
        fn requires_api_key(&self) -> bool {
            false
        }
        async fn health_check(&self) -> Result<ProviderHealth> {
            Ok(ProviderHealth {
                ready: true,
                message: String::new(),
            })
        }
        fn available_models(&self) -> Vec<ModelInfo> {
            Vec::new()
        }
    }

    /// LLM that records what it was sent and echoes it, or fails.
    struct StubLlm {
        sent: Arc<Mutex<Vec<String>>>,
        fails: bool,
    }

    #[async_trait::async_trait]
    impl LlmProvider for StubLlm {
        async fn format(&self, _prompt: &str, transcript: &str) -> Result<FormattingResult> {
            self.sent
                .lock()
                .expect("not poisoned")
                .push(transcript.to_string());
            if self.fails {
                return Err(crate::error::Error::Dictionary("stub failure".to_string()));
            }
            Ok(FormattingResult {
                text: transcript.to_string(),
                duration_ms: 0,
                tokens_used: None,
                cost_estimate: None,
            })
        }
        fn display_name(&self) -> &'static str {
            "stub"
        }
        fn is_local(&self) -> bool {
            true
        }
        fn requires_api_key(&self) -> bool {
            false
        }
        async fn health_check(&self) -> Result<ProviderHealth> {
            Ok(ProviderHealth {
                ready: true,
                message: String::new(),
            })
        }
        fn available_models(&self) -> Vec<ModelInfo> {
            Vec::new()
        }
    }

    /// An app with `ddev` in its word list, and what its LLM is sent.
    fn stub_app(heard: &'static str, llm_fails: bool) -> (App, Arc<Mutex<Vec<String>>>) {
        let mut config = Config::default();
        config.dictionary.custom_terms = vec!["ddev".to_string()];
        let sent = Arc::new(Mutex::new(Vec::new()));
        let llm = StubLlm {
            sent: Arc::clone(&sent),
            fails: llm_fails,
        };
        let app = App::new(
            config,
            Box::new(StubStt(heard)),
            Box::new(llm),
            Box::new(crate::context::FallbackDetector),
            TypingOutput::new(0, false, 0, Vec::new()),
            CorrectionLog::new(std::path::PathBuf::from("/nonexistent/corrections.jsonl")),
            None,
        );
        (app, sent)
    }

    #[tokio::test]
    async fn transcribe_applies_the_word_list() {
        let (mut app, _) = stub_app("restart D dev now", false);
        let audio = crate::audio::capture::AudioBuffer {
            samples: Vec::new(),
            sample_rate: 16_000,
            duration_ms: 0,
        };
        let text = app.transcribe(&audio).await;
        assert_eq!(text.as_deref(), Some("restart ddev now"));
    }

    #[tokio::test]
    async fn format_transcript_wraps_the_request_and_unwraps_the_reply() {
        let (app, sent) = stub_app("", false);
        let context = crate::context::AppContext::unknown();
        let text = app
            .format_transcript("Should I restart it?", &FormattingMode::Standard, &context)
            .await;
        assert_eq!(text, "Should I restart it?");
        assert_eq!(
            *sent.lock().expect("not poisoned"),
            ["<transcript>\nShould I restart it?\n</transcript>"]
        );
    }

    #[tokio::test]
    async fn fallback_paths_keep_a_leading_term_lowercase() {
        let (app, _) = stub_app("", true);
        let context = crate::context::AppContext::unknown();
        for mode in [FormattingMode::Raw, FormattingMode::Standard] {
            let text = app.format_transcript("ddev restart", &mode, &context).await;
            assert_eq!(text, "ddev restart.", "{mode:?}");
        }
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn app_constructs_with_defaults() {
        // Verify App::new compiles and the state machine starts idle.
        // We use a minimal FallbackDetector and dummy providers.
        use crate::context::FallbackDetector;

        // We cannot easily construct real providers without API keys,
        // so this test just validates the struct layout and constructor.
        let _: fn(
            Config,
            Box<dyn SttProvider>,
            Box<dyn LlmProvider>,
            Box<dyn WindowDetector>,
            TypingOutput,
            CorrectionLog,
            Option<TrayHandle>,
        ) -> App = App::new;

        // Verify FallbackDetector satisfies WindowDetector
        let detector: Box<dyn WindowDetector> = Box::new(FallbackDetector);
        let ctx = detector.active_window().expect("fallback never fails");
        assert_eq!(ctx.app_name, "unknown");
    }
}
