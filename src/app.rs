//! Core application driver for the dictation pipeline.
//!
//! Coordinates the state machine, audio capture, STT, LLM formatting,
//! and text output. The primary mode is push-to-talk.

use tokio::sync::mpsc;

use crate::audio::capture::AudioCapture;
use crate::audio::vad::Calibration;
use crate::config::{AudioConfig, Config, VoiceCommandsConfig};
use crate::context::{AppContext, WindowDetector};
use crate::corrections::CorrectionLog;
use crate::error::{Error, Result};
use crate::format::prompt::{self, FormattingMode};
use crate::hotkey::listener::HotkeyEvent;
use crate::output::clipboard::{NO_KEYBOARD, Shortcut};
use crate::output::{Segment, TextOutput};
use crate::providers::llm::LlmProvider;
use crate::providers::stt::SttProvider;
use crate::state::{DictationCommand, DictationEvent, DictationState, DictationStateMachine};
use crate::ui::tray::{TrayHandle, TrayState};
use crate::voice_commands::list::CommandList;
use crate::voice_commands::{self, Spoken};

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
    if calibration.room_is_loud {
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
    if calibration.room_is_loud {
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

/// The shortcuts that paste in terminals and in other apps. An unusable setting
/// is reported now, not when a dictation needs it, and the default is used.
#[derive(Debug, PartialEq, Eq)]
struct PasteShortcuts {
    terminal: Shortcut,
    app: Shortcut,
}

impl PasteShortcuts {
    fn from_config(config: &VoiceCommandsConfig) -> Self {
        let defaults = VoiceCommandsConfig::default();
        let parse = |name: &str, setting: &str, default: &str| {
            Shortcut::parse(setting).unwrap_or_else(|| {
                let warning = format!(
                    "voice_commands.{name} \"{setting}\" cannot be used. \
                     VoxForge presses {default} instead."
                );
                tracing::warn!("[warning] {warning}");
                crate::notify::notify("VoxForge", &warning);
                Shortcut::parse(default).unwrap_or_default()
            })
        };
        Self {
            terminal: parse(
                "paste_shortcut",
                &config.paste_shortcut,
                &defaults.paste_shortcut,
            ),
            app: parse(
                "app_paste_shortcut",
                &config.app_paste_shortcut,
                &defaults.app_paste_shortcut,
            ),
        }
    }
}

/// Notification text when a slash command or paste was not delivered in full.
fn undelivered_message(error: &Error, is_logged: bool) -> String {
    let place = if is_logged {
        "Its text is in the corrections file: run \"voxforge corrections list\"."
    } else {
        "Its text could not be saved to the corrections file either."
    };
    format!("The dictation was not fully typed. {place} ({error})")
}

/// The text of an error without its "Output error:" label.
fn reason(error: Error) -> String {
    match error {
        Error::Output(message) | Error::Platform(message) => message,
        other => other.to_string(),
    }
}

/// Core application that runs the dictation pipeline.
pub struct App {
    config: Config,
    stt: Box<dyn SttProvider>,
    llm: Box<dyn LlmProvider>,
    window_detector: Box<dyn WindowDetector>,
    output: Box<dyn TextOutput>,
    correction_log: CorrectionLog,
    commands: CommandList,
    /// From `config.voice_commands`.
    paste_shortcuts: PasteShortcuts,
    state_machine: DictationStateMachine,
    tray: Option<TrayHandle>,
    /// Set by the toggle press that started the current dictation.
    skip_enter: bool,
    /// Whether the user knows that text is typed where it should be pasted.
    told_typed_instead: bool,
}

/// How a dictation with a slash command or a clipboard spot is delivered.
#[derive(Debug, PartialEq, Eq)]
struct Delivery {
    segments: Vec<Segment>,
    allow_enter: bool,
    /// What the user has to know, one notification each.
    notices: Vec<String>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: Config,
        stt: Box<dyn SttProvider>,
        llm: Box<dyn LlmProvider>,
        window_detector: Box<dyn WindowDetector>,
        output: Box<dyn TextOutput>,
        correction_log: CorrectionLog,
        commands: CommandList,
        tray: Option<TrayHandle>,
    ) -> Self {
        Self {
            paste_shortcuts: PasteShortcuts::from_config(&config.voice_commands),
            config,
            stt,
            llm,
            window_detector,
            output,
            correction_log,
            commands,
            state_machine: DictationStateMachine::new(),
            tray,
            skip_enter: false,
            told_typed_instead: false,
        }
    }

    /// Use a configuration reloaded from disk.
    fn apply_config(&mut self, config: Config) {
        self.paste_shortcuts = PasteShortcuts::from_config(&config.voice_commands);
        self.commands.refresh(&config.voice_commands);
        self.config = config;
    }

    fn focused_app(&self) -> AppContext {
        self.window_detector
            .active_window()
            .unwrap_or_else(|_| AppContext::unknown())
    }

    /// The keys that paste in the app focused now.
    fn paste_keys(&self) -> Shortcut {
        let app = self.focused_app();
        if app.is_known() && !self.config.voice_commands.is_terminal(&app.app_name) {
            self.paste_shortcuts.app.clone()
        } else {
            self.paste_shortcuts.terminal.clone()
        }
    }

    /// The formatting mode for `app`. The title of a terminal does not count: the
    /// shell or a program sets it, so it can hold any word.
    fn formatting_mode(&self, app: &AppContext) -> FormattingMode {
        let title = if self.config.voice_commands.is_terminal(&app.app_name) {
            ""
        } else {
            &app.window_title
        };
        prompt::resolve_mode(
            &self.config.formatting.default_mode,
            &self.config.formatting.auto_rules,
            &app.app_name,
            title,
            &app.executable,
        )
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
                                        self.apply_config(new_config);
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
        let context = self.focused_app();

        let mode = self.formatting_mode(&context);

        println!(
            "[formatting] Mode: {mode:?}, app: {}, sending to LLM...",
            context.app_name
        );

        // Step 3: Format
        let spoken = if self.config.voice_commands.enabled {
            voice_commands::parse(&transcript, &self.commands.current())
        } else {
            Spoken::ordinary(transcript.clone())
        };
        let formatted = self.format_spoken(&spoken, &mode, &context).await;

        self.state_machine
            .handle_event(DictationEvent::FormattingComplete {
                text: formatted.clone(),
            });

        // Step 4: Output
        let delivered = if spoken.is_ordinary() {
            self.output_text(&formatted, &context.executable, !self.skip_enter)
                .await;
            Ok(())
        } else {
            let delivery = self.delivery(&spoken, &formatted);
            self.deliver(&delivery).await
        };

        // Log the dictation for corrections
        let logged = self
            .correction_log
            .log_dictation(&transcript, &formatted, &context.app_name);
        if let Err(e) = delivered {
            crate::notify::notify_error(&undelivered_message(&e, logged.is_ok()));
        }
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

    /// Clean up what was said and put the slash command, if any, in front. The
    /// command name itself is never sent to the LLM.
    async fn format_spoken(
        &self,
        spoken: &Spoken,
        mode: &FormattingMode,
        context: &crate::context::AppContext,
    ) -> String {
        let terms = &self.config.dictionary.custom_terms;
        let text = match spoken.text_as_heard(terms) {
            Some(text) => text,
            None => self.format_transcript(&spoken.text, mode, context).await,
        };
        spoken.line(&text)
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
            &self.config.dictionary.custom_terms,
            &corrections_str,
        );

        let fallback = || {
            crate::format::fallback::format_fallback(
                transcript,
                &self.config.dictionary.custom_terms,
            )
        };

        if let Some(prompt_text) = system_prompt {
            let prompt_text = prompt::with_paste_rule(prompt_text, transcript);
            let prompt_text = prompt::with_command_rule(prompt_text, transcript);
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
                    if voice_commands::keeps_spoken_parts(transcript, text) {
                        return text.to_string();
                    }
                    tracing::warn!("[warning] LLM changed the clipboard spots or commands");
                }
                Ok(Err(e)) => tracing::warn!("[warning] LLM failed: {e}"),
                Err(_) => tracing::warn!(
                    "[warning] LLM timed out ({}ms limit)",
                    self.config.formatting.timeout_ms
                ),
            }
            tracing::info!("[formatted] (fallback)");
            fallback()
        } else {
            let result = fallback();
            tracing::info!("[formatted] (fallback) \"{result}\"");
            result
        }
    }

    /// Decide what to type and paste for `line`, and whether Enter may follow.
    fn delivery(&self, spoken: &Spoken, line: &str) -> Delivery {
        let mut delivery = Delivery {
            segments: voice_commands::segments(line),
            allow_enter: !self.skip_enter,
            notices: Vec::new(),
        };
        if let Some(command) = &spoken.command
            && !command.is_clear
        {
            delivery.allow_enter = false;
            delivery.notices.push(format!(
                "Slash command not recognised. Typed /{} without pressing Enter.",
                command.name
            ));
        }
        if delivery.segments.contains(&Segment::Paste) {
            let problem = if !self.output.can_paste() {
                NO_KEYBOARD
            } else if !self.output.clipboard_has_text() {
                "Nothing to paste: there is no text on the clipboard."
            } else {
                return delivery;
            };
            delivery.allow_enter = false;
            delivery.segments = voice_commands::without_pastes(&delivery.segments);
            delivery
                .notices
                .push(format!("{problem} Enter was not pressed."));
        }
        delivery
    }

    /// Type and paste. There is no clipboard fallback for a failure: it would
    /// replace what the user meant to paste.
    async fn deliver(&mut self, delivery: &Delivery) -> Result<()> {
        tracing::info!("[typing] Outputting slash command or paste...");
        for notice in &delivery.notices {
            tracing::warn!("[warning] {notice}");
            crate::notify::notify("VoxForge", notice);
        }
        let result = self.output.output_segments(
            &delivery.segments,
            &|| self.paste_keys(),
            delivery.allow_enter,
        );
        match &result {
            Ok(()) => tracing::info!("[done] Output complete"),
            Err(e) => tracing::error!("[error] Output failed: {e}"),
        }
        self.finish_output().await;
        result
    }

    async fn output_text(&mut self, formatted: &str, executable: &str, allow_enter: bool) {
        tracing::info!("[typing] Outputting text...");
        let result = if self.output.prefers_paste(executable) {
            self.paste_or_type(formatted, executable, allow_enter)
        } else {
            self.type_or_paste(formatted, executable, allow_enter)
        };
        match result {
            Ok(()) => tracing::info!("[done] Output complete"),
            Err(message) => {
                tracing::error!("[error] {message}");
                crate::notify::notify_error(&message);
            }
        }

        self.finish_output().await;
    }

    /// Paste, or type when that fails. The error is what to tell the user.
    fn paste_or_type(
        &mut self,
        text: &str,
        executable: &str,
        allow_enter: bool,
    ) -> std::result::Result<(), String> {
        let problem = if self.output.can_paste() {
            match self
                .output
                .output_text(text, executable, &|| self.paste_keys(), allow_enter)
            {
                Ok(()) => return Ok(()),
                Err(e) => format!("Pasting failed: {}.", reason(e)),
            }
        } else {
            NO_KEYBOARD.to_string()
        };
        tracing::warn!("[warning] {problem} Typing instead.");

        // Pasted text runs nothing in a terminal, but a typed line break or
        // Enter does.
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        self.output
            .output_segments(&[Segment::Text(line)], &|| self.paste_keys(), false)
            .map_err(|e| format!("The text could not be typed: {}. {problem}", reason(e)))?;
        if !self.told_typed_instead {
            self.told_typed_instead = true;
            crate::notify::notify(
                "VoxForge",
                &format!("The text was typed instead of pasted. {problem}"),
            );
        }
        Ok(())
    }

    /// Type, or paste when that fails. The error is what to tell the user.
    fn type_or_paste(
        &self,
        text: &str,
        executable: &str,
        allow_enter: bool,
    ) -> std::result::Result<(), String> {
        let paste_keys = || self.paste_keys();
        let Err(e) = self
            .output
            .output_text(text, executable, &paste_keys, allow_enter)
        else {
            return Ok(());
        };
        tracing::warn!("[warning] Typing failed ({e}), trying clipboard...");
        let problem = format!("The text could not be typed: {}.", reason(e));
        if !self.output.can_paste() {
            return Err(format!("{problem} {NO_KEYBOARD}"));
        }
        crate::output::clipboard::paste_text(text, &paste_keys)
            .map_err(|e| format!("{problem} Pasting failed too: {}.", reason(e)))
    }

    async fn finish_output(&mut self) {
        self.state_machine
            .handle_event(DictationEvent::OutputComplete);
        self.set_tray_state(TrayState::Idle).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::output::PasteKeys;
    use crate::providers::llm::FormattingResult;
    use crate::providers::stt::{ModelInfo, ProviderHealth, TranscriptionResult};
    use crate::voice_commands::list::{KnownCommand, Source};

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

    /// LLM that drops every clipboard marker and inline command.
    struct MarkerEater;

    #[async_trait::async_trait]
    impl LlmProvider for MarkerEater {
        async fn format(&self, prompt: &str, transcript: &str) -> Result<FormattingResult> {
            assert_eq!(
                prompt.contains("PASTED TEXT: [[PASTE]]"),
                transcript.contains("[[PASTE]]")
            );
            assert_eq!(
                prompt.contains("SLASH COMMANDS: "),
                transcript.contains("/details")
            );
            let text = transcript
                .replace("[[PASTE]]", "")
                .replacen("/details", "", 1);
            Ok(FormattingResult {
                text: format!("LLM {text}"),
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

    /// The segments, and whether Enter was allowed.
    type Delivered = (Vec<Segment>, bool);

    /// The step at which [`StubOutput`] fails.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum StubFailure {
        /// The ordinary path, before anything is delivered.
        Paste,
        /// Every delivery, after it is recorded.
        Delivery,
    }

    /// Output that records deliveries, with or without text on the clipboard.
    #[derive(Clone, Default)]
    struct StubOutput {
        delivered: Arc<Mutex<Vec<Delivered>>>,
        has_text: bool,
        cannot_paste: bool,
        prefers_paste: bool,
        failure: Option<StubFailure>,
        /// The keys pressed for each paste.
        pressed: Arc<Mutex<Vec<Shortcut>>>,
    }

    impl TextOutput for StubOutput {
        fn output_text(
            &self,
            text: &str,
            _app: &str,
            paste_keys: &PasteKeys,
            allow_enter: bool,
        ) -> Result<()> {
            if self.failure == Some(StubFailure::Paste) {
                return Err(Error::Output("stub paste failure".to_string()));
            }
            if self.prefers_paste {
                self.pressed
                    .lock()
                    .expect("not poisoned")
                    .push(paste_keys());
            }
            // Marked, so a test can tell the ordinary path from segments.
            self.output_segments(
                &[Segment::Text(format!("ordinary: {text}"))],
                paste_keys,
                allow_enter,
            )
        }
        fn output_segments(
            &self,
            segments: &[Segment],
            paste_keys: &PasteKeys,
            enter: bool,
        ) -> Result<()> {
            for _ in segments.iter().filter(|part| **part == Segment::Paste) {
                self.pressed
                    .lock()
                    .expect("not poisoned")
                    .push(paste_keys());
            }
            self.delivered
                .lock()
                .expect("not poisoned")
                .push((segments.to_vec(), enter));
            if self.failure == Some(StubFailure::Delivery) {
                return Err(Error::Output("stub failure".to_string()));
            }
            Ok(())
        }
        fn prefers_paste(&self, _app: &str) -> bool {
            self.prefers_paste
        }
        fn can_paste(&self) -> bool {
            !self.cannot_paste
        }
        fn clipboard_has_text(&self) -> bool {
            self.has_text
        }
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
            Box::new(StubOutput {
                has_text: true,
                ..StubOutput::default()
            }),
            CorrectionLog::new(std::path::PathBuf::from("/nonexistent/corrections.jsonl")),
            CommandList::fixed(
                ["details", "spec"]
                    .map(|name| KnownCommand {
                        name: name.to_string(),
                        source: Source::BuiltIn,
                    })
                    .to_vec(),
            ),
            None,
        );
        (app, sent)
    }

    const NO_AUDIO: crate::audio::capture::AudioBuffer = crate::audio::capture::AudioBuffer {
        samples: Vec::new(),
        sample_rate: 16_000,
        duration_ms: 0,
    };

    fn text(text: &str) -> Segment {
        Segment::Text(text.to_string())
    }

    /// The typed line and the delivery for a transcript, without delivering it.
    async fn delivery_of(app: &App, heard: &str) -> (String, Delivery) {
        let spoken = voice_commands::parse(heard, &app.commands.current());
        let context = crate::context::AppContext::unknown();
        let line = app
            .format_spoken(&spoken, &FormattingMode::Standard, &context)
            .await;
        let delivery = app.delivery(&spoken, &line);
        (line, delivery)
    }

    #[tokio::test]
    async fn the_command_name_is_never_sent_to_the_llm() {
        let (app, sent) = stub_app("", false);
        let (line, delivery) = delivery_of(&app, "Slash details High.").await;
        assert_eq!(line, "/details high");
        assert_eq!(delivery.segments, [text("/details high")]);
        assert!(delivery.allow_enter);
        assert_eq!(delivery.notices, Vec::<String>::new());
        assert!(sent.lock().expect("not poisoned").is_empty());

        let (line, _) = delivery_of(&app, "Slash spec the new calendar feature.").await;
        assert_eq!(line, "/spec the new calendar feature.");
        assert_eq!(
            *sent.lock().expect("not poisoned"),
            ["<transcript>\nthe new calendar feature.\n</transcript>"]
        );
    }

    #[tokio::test]
    async fn an_unclear_command_is_typed_without_enter() {
        let (app, _) = stub_app("", false);
        let (_, delivery) = delivery_of(&app, "Slash zebra now.").await;
        assert_eq!(delivery.segments, [text("/zebra now")]);
        assert!(!delivery.allow_enter);
        assert!(delivery.notices[0].contains("not recognised"));
    }

    #[tokio::test]
    async fn no_enter_toggle_applies_to_commands() {
        let (mut app, _) = stub_app("", false);
        app.skip_enter = true;
        let (_, delivery) = delivery_of(&app, "Slash details.").await;
        assert!(!delivery.allow_enter);
        assert_eq!(delivery.notices, Vec::<String>::new());
    }

    #[tokio::test]
    async fn text_of_markers_alone_never_reaches_the_llm() {
        let (app, sent) = stub_app("", false);
        for heard in [
            "Slash paste.",
            "slash paste, slash paste",
            "slash details slash paste slash paste slash paste slash paste",
        ] {
            let (_, delivery) = delivery_of(&app, heard).await;
            assert!(delivery.segments.contains(&Segment::Paste), "{heard}");
            assert!(delivery.allow_enter);
        }
        assert!(sent.lock().expect("not poisoned").is_empty());
    }

    #[tokio::test]
    async fn a_lost_marker_uses_the_local_cleanup() {
        let (mut app, _) = stub_app("", false);
        app.llm = Box::new(MarkerEater);
        let heard = "um here's the error, slash paste, what does it mean?";
        let (line, delivery) = delivery_of(&app, heard).await;
        assert_eq!(line, "Here's the error, [[PASTE]], what does it mean?");
        assert_eq!(
            delivery.segments,
            [
                text("Here's the error, "),
                Segment::Paste,
                text(" what does it mean?")
            ]
        );
    }

    #[tokio::test]
    async fn a_lost_inline_command_uses_the_local_cleanup() {
        let (mut app, _) = stub_app("", false);
        app.llm = Box::new(MarkerEater);
        for (heard, expected) in [
            ("um try a slash details.", "Try a /details."),
            // One of the two is lost.
            (
                "try slash details or slash details, okay?",
                "Try /details or /details, okay?",
            ),
        ] {
            let (line, delivery) = delivery_of(&app, heard).await;
            assert_eq!(line, expected);
            assert!(delivery.allow_enter);
        }
    }

    /// LLM that always answers `0`.
    struct FixedReply(&'static str);

    #[async_trait::async_trait]
    impl LlmProvider for FixedReply {
        async fn format(&self, _prompt: &str, _transcript: &str) -> Result<FormattingResult> {
            Ok(FormattingResult {
                text: self.0.to_string(),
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

    #[tokio::test]
    async fn a_spoken_path_keeps_its_cleanup() {
        let commands = ["config", "agents"].map(|name| KnownCommand {
            name: name.to_string(),
            source: Source::BuiltIn,
        });
        for (heard, reply) in [
            (
                "open src slash config slash app dot rs",
                "Open src/config/app.rs",
            ),
            (
                "look at dot claude slash agents slash reviewer dot md",
                "Look at .claude/agents/reviewer.md",
            ),
            // Marked as a command, and joined by the LLM.
            (
                "open the src slash config folder",
                "Open the src/config folder",
            ),
        ] {
            let (mut app, sent) = stub_app("", false);
            app.commands = CommandList::fixed(commands.to_vec());
            if heard.contains(" dot ") {
                delivery_of(&app, heard).await;
                assert_eq!(
                    *sent.lock().expect("not poisoned"),
                    [format!("<transcript>\n{heard}\n</transcript>")]
                );
            }
            app.llm = Box::new(FixedReply(reply));
            let (line, _) = delivery_of(&app, heard).await;
            assert_eq!(line, reply);
        }
    }

    #[tokio::test]
    async fn a_paste_without_a_keyboard_is_left_out_without_enter() {
        let (mut app, _) = stub_app("", false);
        app.output = Box::new(StubOutput {
            has_text: true,
            cannot_paste: true,
            ..StubOutput::default()
        });
        let (_, delivery) = delivery_of(&app, "slash details slash paste").await;
        assert_eq!(delivery.segments, [text("/details")]);
        assert!(!delivery.allow_enter);
        assert_eq!(delivery.notices.len(), 1);
        assert!(delivery.notices[0].contains("/dev/uinput"));

        let (_, delivery) = delivery_of(&app, "slash details").await;
        assert!(delivery.allow_enter);
        assert_eq!(delivery.notices, Vec::<String>::new());
    }

    #[tokio::test]
    async fn text_that_cannot_be_pasted_is_typed_and_reported_once() {
        let (mut app, _) = stub_app("First line.\nSecond line.", false);
        let output = StubOutput {
            cannot_paste: true,
            prefers_paste: true,
            ..StubOutput::default()
        };
        app.output = Box::new(output.clone());
        crate::notify::tests::take_sent();
        app.process_audio(NO_AUDIO).await;
        app.process_audio(NO_AUDIO).await;

        // No line break and no Enter: either would run the text in a terminal.
        let typed = (vec![text("First line. Second line.")], false);
        assert_eq!(
            *output.delivered.lock().expect("not poisoned"),
            [typed.clone(), typed]
        );
        let sent = crate::notify::tests::take_sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("typed instead of pasted"), "{sent:?}");
        assert!(sent[0].contains("/dev/uinput"), "{sent:?}");
        assert!(!sent[0].contains("rror"), "{sent:?}");
        assert_eq!(*app.state_machine.state(), DictationState::Idle);
    }

    #[tokio::test]
    async fn an_app_that_prefers_paste_gets_a_paste_when_it_works() {
        let (mut app, _) = stub_app("One.\nTwo.", false);
        let output = StubOutput {
            prefers_paste: true,
            ..StubOutput::default()
        };
        app.output = Box::new(output.clone());
        crate::notify::tests::take_sent();
        app.process_audio(NO_AUDIO).await;
        assert_eq!(
            *output.delivered.lock().expect("not poisoned"),
            [(vec![text("ordinary: One.\nTwo.")], true)]
        );
        assert_eq!(crate::notify::tests::take_sent(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_paste_that_fails_is_typed_once_with_the_reason() {
        let (mut app, _) = stub_app("One.\nTwo.", false);
        let output = StubOutput {
            prefers_paste: true,
            failure: Some(StubFailure::Paste),
            ..StubOutput::default()
        };
        app.output = Box::new(output.clone());
        crate::notify::tests::take_sent();
        app.process_audio(NO_AUDIO).await;
        assert_eq!(
            *output.delivered.lock().expect("not poisoned"),
            [(vec![text("One. Two.")], false)]
        );
        let sent = crate::notify::tests::take_sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("stub paste failure"), "{sent:?}");
    }

    #[tokio::test]
    async fn text_that_cannot_be_delivered_is_reported_once_with_the_first_reason() {
        for prefers_paste in [false, true] {
            let (mut app, _) = stub_app("Hello.", false);
            app.output = Box::new(StubOutput {
                cannot_paste: true,
                prefers_paste,
                failure: Some(StubFailure::Delivery),
                ..StubOutput::default()
            });
            crate::notify::tests::take_sent();
            app.process_audio(NO_AUDIO).await;
            let sent = crate::notify::tests::take_sent();
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert!(sent[0].contains("stub failure"), "{sent:?}");
            assert!(sent[0].contains("/dev/uinput"), "{sent:?}");
            assert_eq!(sent[0].matches("rror").count(), 1, "{sent:?}");
            assert!(sent[0].contains("could not be typed"), "{sent:?}");
        }
    }

    #[tokio::test]
    async fn an_empty_clipboard_leaves_the_spot_out_without_enter() {
        let (mut app, _) = stub_app("", false);
        app.output = Box::new(StubOutput::default());
        let (_, delivery) = delivery_of(&app, "slash details slash paste").await;
        assert_eq!(delivery.segments, [text("/details")]);
        assert!(!delivery.allow_enter);
        assert!(delivery.notices[0].contains("clipboard"));
    }

    #[tokio::test]
    async fn dictations_are_delivered_and_logged_with_the_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("corrections.jsonl");
        for (heard, enabled, segments, logged) in [
            (
                "Slash details slash paste.",
                true,
                vec![text("/details "), Segment::Paste],
                "/details [[PASTE]]",
            ),
            (
                "We need to slash the price.",
                true,
                vec![text("ordinary: We need to slash the price.")],
                "We need to slash the price.",
            ),
            (
                "Look:\ntry a slash details.",
                true,
                vec![text("ordinary: Look:\ntry a /details.")],
                "Look:\ntry a /details.",
            ),
            (
                "Slash details slash paste.",
                false,
                vec![text("ordinary: Slash details slash paste.")],
                "Slash details slash paste.",
            ),
        ] {
            let (mut app, _) = stub_app(heard, false);
            let output = StubOutput {
                has_text: true,
                ..StubOutput::default()
            };
            app.output = Box::new(output.clone());
            app.config.voice_commands.enabled = enabled;
            app.correction_log = CorrectionLog::new(log.clone());
            app.process_audio(NO_AUDIO).await;
            assert_eq!(
                *output.delivered.lock().expect("not poisoned"),
                [(segments, true)]
            );
            let entries = app.correction_log.list_recent(1).expect("logged");
            assert_eq!(entries[0].formatted, logged);
        }
    }

    /// A typed line break is Enter, so only ordinary dictation may have one.
    #[tokio::test]
    async fn line_breaks_are_typed_only_in_ordinary_dictation() {
        for (heard, segments) in [
            (
                "Look: slash paste\n\n1. Explain it.\n2. Fix it.",
                vec![
                    text("Look: "),
                    Segment::Paste,
                    text(" 1. Explain it. 2. Fix it."),
                ],
            ),
            (
                "1. Explain it.\n2. Fix it.",
                vec![text("ordinary: 1. Explain it.\n2. Fix it.")],
            ),
        ] {
            let (mut app, _) = stub_app(heard, false);
            let output = StubOutput {
                has_text: true,
                ..StubOutput::default()
            };
            app.output = Box::new(output.clone());
            app.skip_enter = true;
            app.process_audio(NO_AUDIO).await;
            assert_eq!(
                *output.delivered.lock().expect("not poisoned"),
                [(segments, false)]
            );
        }
    }

    #[tokio::test]
    async fn a_failed_delivery_says_where_the_text_is() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (log, expected) in [
            (
                dir.path().join("corrections.jsonl"),
                "run \"voxforge corrections list\"",
            ),
            // A folder, so nothing can be written there.
            (dir.path().to_path_buf(), "could not be saved"),
        ] {
            let (mut app, _) = stub_app("Slash details slash paste.", false);
            let output = StubOutput {
                has_text: true,
                failure: Some(StubFailure::Delivery),
                ..StubOutput::default()
            };
            app.output = Box::new(output.clone());
            app.correction_log = CorrectionLog::new(log.clone());
            crate::notify::tests::take_sent();
            app.process_audio(NO_AUDIO).await;

            let sent = crate::notify::tests::take_sent();
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert!(sent[0].contains("not fully typed"), "{sent:?}");
            assert!(sent[0].contains(expected), "{sent:?}");
            assert_eq!(output.delivered.lock().expect("not poisoned").len(), 1);
            assert_eq!(*app.state_machine.state(), DictationState::Idle);
            if log.is_file() {
                let entries = app.correction_log.list_recent(1).expect("logged");
                assert_eq!(entries[0].formatted, "/details [[PASTE]]");
            }
        }
    }

    #[tokio::test]
    async fn an_unusable_paste_shortcut_is_reported_on_reload_and_replaced() {
        let (mut app, _) = stub_app("", false);
        let both_defaults = ["ctrl+shift+v", "ctrl+v"];
        for (terminal, other, used, reported) in [
            (
                "ctrl-shift-v",
                "ctrl+v",
                both_defaults,
                vec!["voice_commands.paste_shortcut \"ctrl-shift-v\" cannot"],
            ),
            (
                "shift+insert",
                "super+v",
                ["shift+insert", "super+v"],
                vec![],
            ),
            (
                "ctrl+shift+v",
                "hyper+v",
                both_defaults,
                vec!["voice_commands.app_paste_shortcut \"hyper+v\" cannot"],
            ),
            (
                "hyper+v",
                "v",
                both_defaults,
                vec![
                    "voice_commands.paste_shortcut \"hyper+v\" cannot",
                    "voice_commands.app_paste_shortcut \"v\" cannot",
                ],
            ),
        ] {
            let mut config = Config::default();
            config.voice_commands.paste_shortcut = terminal.to_string();
            config.voice_commands.app_paste_shortcut = other.to_string();
            crate::notify::tests::take_sent();
            app.apply_config(config);
            let shortcuts = &app.paste_shortcuts;
            assert_eq!(
                [&shortcuts.terminal, &shortcuts.app].map(Clone::clone),
                used.map(|keys| Shortcut::parse(keys).expect("usable"))
            );
            let sent = crate::notify::tests::take_sent();
            assert_eq!(sent.len(), reported.len(), "{sent:?}");
            for (notice, setting) in sent.iter().zip(reported) {
                assert!(notice.contains(setting), "{notice}");
            }
        }
    }

    /// A detector that reports each app in turn, then the last one for good.
    struct FocusSequence(Mutex<Vec<&'static str>>);

    impl WindowDetector for FocusSequence {
        fn active_window(&self) -> Result<AppContext> {
            let mut apps = self.0.lock().expect("not poisoned");
            let app = if apps.len() > 1 {
                apps.remove(0)
            } else {
                apps[0]
            };
            Ok(AppContext {
                app_name: app.to_string(),
                window_title: "Private title".to_string(),
                executable: app.to_lowercase(),
            })
        }
    }

    const GHOSTTY: &str = "com.mitchellh.ghostty";
    const EDITOR: &str = "com.system76.CosmicEdit";

    fn keys(text: &str) -> Shortcut {
        Shortcut::parse(text).expect("usable")
    }

    #[test]
    fn each_app_gets_its_own_paste_keys() {
        let (mut app, _) = stub_app("", false);
        assert_eq!(app.paste_keys(), keys("ctrl+shift+v"));
        for (focused, expected) in [
            (GHOSTTY, "ctrl+shift+v"),
            ("com.system76.CosmicTerm", "ctrl+shift+v"),
            ("unknown", "ctrl+shift+v"),
            ("", "ctrl+shift+v"),
            (EDITOR, "ctrl+v"),
            ("google-chrome", "ctrl+v"),
        ] {
            app.window_detector = Box::new(FocusSequence(Mutex::new(vec![focused])));
            assert_eq!(app.paste_keys(), keys(expected), "{focused}");
        }
    }

    #[test]
    fn the_title_of_a_terminal_does_not_pick_the_formatting_mode() {
        let (app, _) = stub_app("", false);
        let mode = |app_id: &str, title: &str| {
            app.formatting_mode(&AppContext {
                app_name: app_id.to_string(),
                window_title: title.to_string(),
                executable: app_id.to_lowercase(),
            })
        };
        for (title, elsewhere) in [
            ("✳ Fix the mail import", FormattingMode::Email),
            ("✳ Review teams rota", FormattingMode::Chat),
            ("✳ Signal handling in the daemon", FormattingMode::Chat),
            ("✳ Authorized keys cleanup", FormattingMode::Code),
            ("~/dev/voxforge: nvim src/app.rs", FormattingMode::Code),
            ("ryan@little-lenovo: ~", FormattingMode::Standard),
        ] {
            for terminal in [GHOSTTY, "com.system76.CosmicTerm"] {
                assert_eq!(mode(terminal, title), FormattingMode::Standard, "{title}");
            }
            // The app id of a terminal still counts.
            assert_eq!(mode("kitty", title), FormattingMode::Code, "{title}");
            assert_eq!(mode("google-chrome", title), elsewhere, "{title}");
        }
        assert_eq!(
            mode("google-chrome", "Inbox - Gmail - Google Chrome"),
            FormattingMode::Email
        );
    }

    /// The keys follow the focus; the text and Enter do not.
    #[tokio::test]
    async fn the_app_is_looked_up_again_for_each_paste() {
        let (mut app, _) = stub_app("Slash details slash paste and slash paste.", false);
        let output = StubOutput {
            has_text: true,
            ..StubOutput::default()
        };
        app.output = Box::new(output.clone());
        app.window_detector = Box::new(FocusSequence(Mutex::new(vec![GHOSTTY, EDITOR, GHOSTTY])));
        app.process_audio(NO_AUDIO).await;
        assert_eq!(
            *output.pressed.lock().expect("not poisoned"),
            [keys("ctrl+v"), keys("ctrl+shift+v")]
        );
        let delivered = output.delivered.lock().expect("not poisoned");
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].0[0], text("/details "));
        assert!(delivered[0].1);
    }

    #[tokio::test]
    async fn text_for_a_clipboard_app_is_pasted_with_the_keys_of_the_app() {
        for (focused, expected) in [("kitty", "ctrl+shift+v"), (EDITOR, "ctrl+v")] {
            let (mut app, _) = stub_app("Hello.", false);
            let output = StubOutput {
                prefers_paste: true,
                ..StubOutput::default()
            };
            app.output = Box::new(output.clone());
            app.window_detector = Box::new(FocusSequence(Mutex::new(vec![focused])));
            app.process_audio(NO_AUDIO).await;
            assert_eq!(
                *output.pressed.lock().expect("not poisoned"),
                [keys(expected)]
            );
        }
    }

    /// LLM that records the system prompt.
    struct PromptRecorder(Arc<Mutex<Vec<String>>>);

    #[async_trait::async_trait]
    impl LlmProvider for PromptRecorder {
        async fn format(&self, prompt: &str, transcript: &str) -> Result<FormattingResult> {
            let mut sent = self.0.lock().expect("not poisoned");
            sent.push(format!("{prompt}{transcript}"));
            Ok(FormattingResult {
                text: "Hello.".to_string(),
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

    #[tokio::test]
    async fn the_window_title_never_reaches_the_llm() {
        for mode in ["auto", "standard", "code", "email", "chat"] {
            let (mut app, _) = stub_app("hello there", false);
            let sent = Arc::new(Mutex::new(Vec::new()));
            app.llm = Box::new(PromptRecorder(Arc::clone(&sent)));
            app.window_detector = Box::new(FocusSequence(Mutex::new(vec![EDITOR])));
            app.config.formatting.default_mode = mode.to_string();
            app.process_audio(NO_AUDIO).await;
            let sent = sent.lock().expect("not poisoned");
            assert_eq!(sent.len(), 1, "{mode}");
            assert!(sent[0].contains(EDITOR), "{mode}");
            assert!(!sent[0].contains("Private title"), "{mode}");
        }
    }

    #[tokio::test]
    async fn transcribe_applies_the_word_list() {
        let (mut app, _) = stub_app("restart D dev now", false);
        let text = app.transcribe(&NO_AUDIO).await;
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
            Box<dyn TextOutput>,
            CorrectionLog,
            CommandList,
            Option<TrayHandle>,
        ) -> App = App::new;

        // Verify FallbackDetector satisfies WindowDetector
        let detector: Box<dyn WindowDetector> = Box::new(FallbackDetector);
        let ctx = detector.active_window().expect("fallback never fails");
        assert_eq!(ctx.app_name, "unknown");
    }
}
