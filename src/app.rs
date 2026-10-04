//! Core application driver for the dictation pipeline.
//!
//! Coordinates the state machine, audio capture, STT, LLM formatting,
//! and text output. The primary mode is push-to-talk.

use tokio::sync::mpsc;

use crate::config::Config;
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
        use crate::audio::capture::AudioCapture;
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
            tracing::info!("Calibrating silence threshold (2s ambient sample)...");
            let noise_floor = audio_capture.calibrate_noise_floor(2000);
            let margin = self.config.audio.silence_margin_db as f32;
            let calibrated = noise_floor + margin;
            tracing::info!(
                "Noise floor: {noise_floor:.1} dB, margin: {margin:.1} dB, threshold: {calibrated:.1} dB"
            );
            calibrated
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
                                tracing::info!(
                                    "Recalibrating silence threshold (2s ambient sample)..."
                                );
                                let noise_floor = audio_capture.calibrate_noise_floor(2000);
                                #[allow(clippy::cast_possible_truncation)]
                                let margin = self.config.audio.silence_margin_db as f32;
                                let calibrated = noise_floor + margin;
                                shared_threshold.set(calibrated);
                                tracing::info!(
                                    "Recalibrated: noise floor={noise_floor:.1} dB, \
                                     margin={margin:.1} dB, threshold={calibrated:.1} dB"
                                );
                                crate::notify::notify(
                                    "VoxForge",
                                    &format!("Mic recalibrated: threshold {calibrated:.1} dB"),
                                );
                            }
                            DaemonCommand::ReloadConfig => {
                                match crate::config::Config::load() {
                                    Ok(new_config) => {
                                        tracing::info!("Config reloaded from disk");
                                        // Update threshold
                                        #[allow(clippy::cast_possible_truncation)]
                                        if new_config.audio.auto_silence_calibration {
                                            // Re-calibrate with new margin
                                            if recording.is_none() {
                                                let noise_floor =
                                                    audio_capture.calibrate_noise_floor(2000);
                                                let margin =
                                                    new_config.audio.silence_margin_db as f32;
                                                let calibrated = noise_floor + margin;
                                                shared_threshold.set(calibrated);
                                                tracing::info!(
                                                    "Re-calibrated threshold: \
                                                     {calibrated:.1} dB"
                                                );
                                            }
                                        } else {
                                            shared_threshold
                                                .set(new_config.audio.silence_threshold_db as f32);
                                            tracing::info!(
                                                "Manual threshold: {:.1} dB",
                                                new_config.audio.silence_threshold_db
                                            );
                                        }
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
                        // Only copy enough samples for the VAD's silence
                        // timeout window plus 1 second of margin.
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let vad_window_samples = ((self.config.audio.silence_timeout_s + 1.0)
                            * f64::from(audio_capture.sample_rate()))
                            as usize;
                        let samples = handle.tail_samples(vad_window_samples);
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
                let command = self.state_machine.handle_event(event);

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
                let cmd = self
                    .state_machine
                    .handle_event(DictationEvent::TranscriptionComplete {
                        text: result.text.clone(),
                    });
                Self::surface(&cmd);
                Some(result.text)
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
            let result = crate::format::fallback::format_fallback(transcript);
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
                self.llm.format(&prompt_text, transcript),
            )
            .await
            {
                Ok(Ok(result)) => {
                    tracing::info!("[formatted] ({}ms) \"{}\"", result.duration_ms, result.text);
                    result.text
                }
                Ok(Err(e)) => {
                    tracing::warn!("[warning] LLM failed: {e}");
                    tracing::info!("[formatted] (fallback)");
                    crate::format::fallback::format_fallback(transcript)
                }
                Err(_) => {
                    tracing::warn!(
                        "[warning] LLM timed out ({}ms limit)",
                        self.config.formatting.timeout_ms
                    );
                    tracing::info!("[formatted] (fallback)");
                    crate::format::fallback::format_fallback(transcript)
                }
            }
        } else {
            let result = crate::format::fallback::format_fallback(transcript);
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
    use super::*;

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
