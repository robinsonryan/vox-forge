//! Vox Forge -- Desktop application.
//!
//! Entry point and wiring layer. Parses CLI args, loads config,
//! initializes logging, dispatches all CLI commands, and starts
//! the daemon when requested.

#![warn(clippy::pedantic)]

mod app;
mod audio;
mod cli;
mod config;
mod context;
mod corrections;
mod dictionary;
mod error;
mod format;
mod hotkey;
mod ipc;
mod notify;
mod output;
mod platform;
mod providers;
mod sidecar;
mod state;
mod ui;
mod voice_commands;

use anyhow::Result;
use clap::Parser;
use tracing::info;

use cli::{
    AuthAction, Command, ConfigAction, CorrectionAction, DictAction, ModelAction, ProviderAction,
    TestAction,
};

#[tokio::main]
async fn main() -> Result<()> {
    let cli = cli::Cli::parse();

    // Initialize tracing
    let log_level = match cli.verbose {
        0 => "info",
        1 => "debug",
        _ => "trace",
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| log_level.into()),
        )
        .init();

    // Load platform info
    let platform = platform::current_platform();

    // Ensure default config exists
    config::Config::ensure_default()?;

    // Load config
    let mut config = config::Config::load()?;

    match cli.command {
        Some(Command::Daemon { background: _ }) | None => {
            run_daemon(config, platform).await?;
        }
        Some(Command::Tray) => {
            // For now, start daemon. Tray UI will be added later.
            info!("Tray mode -- starting daemon");
            run_daemon(config, platform).await?;
        }
        Some(Command::Settings { tab: _ }) => {
            ui::app::SettingsApp::run(config)
                .map_err(|e| anyhow::anyhow!("Settings window error: {e}"))?;
        }
        Some(Command::Toggle { no_enter }) => {
            send_ipc_command(platform.as_ref(), ipc::IpcCommand::Toggle { no_enter }).await?;
        }
        Some(Command::Cancel) => {
            send_ipc_command(platform.as_ref(), ipc::IpcCommand::Cancel).await?;
        }
        Some(Command::Stop) => {
            send_ipc_command(platform.as_ref(), ipc::IpcCommand::Stop).await?;
        }
        Some(Command::Status) => {
            check_daemon_status(platform.as_ref()).await;
        }
        Some(Command::Recalibrate) => {
            send_ipc_command(platform.as_ref(), ipc::IpcCommand::Recalibrate).await?;
        }
        Some(Command::ReloadConfig) => {
            send_ipc_command(platform.as_ref(), ipc::IpcCommand::ReloadConfig).await?;
        }
        Some(Command::Dictate { mode, timeout: _ }) => {
            info!("One-shot dictate mode: {mode}");
            println!("One-shot dictation not yet implemented. Use 'voxforge daemon' instead.");
        }
        Some(Command::Config { action }) => {
            handle_config_action(action, &config)?;
        }
        Some(Command::Dict { action }) => {
            handle_dict_action(action, &mut config)?;
        }
        Some(Command::Correct {
            original,
            corrected,
        }) => {
            let log = corrections::CorrectionLog::new(platform.corrections_path());
            log.add_correction(&original, &corrected)?;
            println!("Correction logged.");
        }
        Some(Command::Corrections { action }) => {
            handle_corrections_action(&action, platform.as_ref())?;
        }
        Some(Command::Commands) => {
            print_commands(&config.voice_commands, &platform.data_dir());
        }
        Some(Command::Model { action }) => {
            handle_model_action(action, platform.as_ref())?;
        }
        Some(Command::Devices) => {
            handle_devices()?;
        }
        Some(Command::Test { action }) => {
            handle_test_action(action, &config)?;
        }
        Some(Command::Provider { action }) => {
            handle_provider_action(action, &config);
        }
        Some(Command::Auth { action }) => {
            handle_auth_action(action, &mut config)?;
        }
    }

    Ok(())
}

// ─── Daemon ─────────────────────────────────────────────────────────

#[allow(clippy::too_many_lines)]
async fn run_daemon(config: config::Config, platform: Box<dyn platform::Platform>) -> Result<()> {
    // Prevent multiple daemon instances
    let _lock = platform.daemon_lock()?;

    // Report permission issues
    let mut issues = platform.check_permissions();
    if platform.is_wayland() {
        // Creates the keyboard early, so the compositor knows it before the first paste
        issues.extend(platform::virtual_keyboard::access_issue());
    }
    for issue in &issues {
        tracing::warn!("{}: {}", issue.component, issue.message);
        if let Some(ref cmd) = issue.fix_command {
            tracing::warn!("  Fix: {cmd}");
        }
    }

    // Start vLLM sidecar if needed for the selected STT provider
    let (venv_path, endpoint) = match config.transcription.provider.as_str() {
        "cohere_transcribe" => (
            config.transcription.cohere_transcribe.venv_path.clone(),
            config.transcription.cohere_transcribe.endpoint.clone(),
        ),
        "voxtral" => (
            config.transcription.voxtral.venv_path.clone(),
            config.transcription.voxtral.endpoint.clone(),
        ),
        _ => (String::new(), String::new()),
    };

    let mut vllm_sidecar: Option<sidecar::VllmSidecar> = None;
    if let Some(sidecar_config) = sidecar::sidecar_config_for_provider(
        &config.transcription.provider,
        std::path::PathBuf::from(&venv_path),
        &endpoint,
    ) {
        info!(
            "Starting vLLM sidecar for {} provider",
            config.transcription.provider
        );
        match sidecar::VllmSidecar::spawn(&sidecar_config).await {
            Ok(s) => {
                info!("vLLM sidecar ready at {}", s.endpoint);
                vllm_sidecar = Some(s);
            }
            Err(e) => {
                tracing::error!("Failed to start vLLM sidecar: {e}");
                tracing::error!("Start vLLM manually or switch to a different STT provider");
                return Err(e);
            }
        }
    }

    // Create providers
    let stt = providers::registry::create_stt_provider(&config, platform.models_dir())?;
    let llm = providers::registry::create_llm_provider(&config)?;

    info!("STT: {}, LLM: {}", stt.display_name(), llm.display_name());

    // Create other components
    let window_detector = context::create_window_detector();
    let output = output::typing::TypingOutput::new(
        config.output.keystroke_delay_ms,
        config.output.auto_enter,
        config.output.auto_enter_delay_ms,
        config.output.clipboard_apps.clone(),
    );
    let correction_log = corrections::CorrectionLog::new(platform.corrections_path());

    // Set up hotkey listener (skip entirely on Wayland where X11 grab causes fatal abort)
    let (hotkey_tx, hotkey_rx) = tokio::sync::mpsc::unbounded_channel();
    let is_wayland = platform.is_wayland();

    if is_wayland {
        tracing::warn!("Wayland detected -- global hotkeys not available");
        tracing::warn!("Use 'voxforge toggle' / 'voxforge cancel' via IPC instead");
        tracing::warn!("Bind a compositor shortcut to 'voxforge toggle' for keyboard control");
    } else {
        match hotkey::listener::HotkeyListener::new(&config.hotkey.toggle, &config.hotkey.cancel) {
            Ok(listener) => {
                listener.listen(hotkey_tx.clone());
                info!("Global hotkeys registered");
            }
            Err(e) => {
                tracing::warn!("Global hotkeys unavailable: {e}");
                tracing::warn!("Use 'voxforge toggle' / 'voxforge cancel' via IPC instead");
            }
        }
    }

    // Shutdown signal: watch channel shared with tray, IPC, and signal handler
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

    // Daemon command channel for recalibrate / reload-config
    let (daemon_cmd_tx, daemon_cmd_rx) = tokio::sync::mpsc::unbounded_channel();

    let tray_handle = spawn_tray(
        hotkey_tx.clone(),
        shutdown_tx.clone(),
        daemon_cmd_tx.clone(),
    )
    .await;
    spawn_ipc(
        platform.as_ref(),
        hotkey_tx.clone(),
        shutdown_tx.clone(),
        daemon_cmd_tx,
    );

    // Graceful SIGTERM/SIGINT handling
    {
        let shutdown_tx = shutdown_tx.clone();
        tokio::spawn(async move {
            if let Ok(()) = tokio::signal::ctrl_c().await {
                info!("Received SIGINT, shutting down...");
                let _ = shutdown_tx.send(true);
            }
        });
    }

    let commands = voice_commands::list::CommandList::spawn(
        config.voice_commands.clone(),
        voice_commands::list::ListPaths::new(&platform.data_dir()),
    );

    // Create and run the app
    let mut app = app::App::new(
        config,
        stt,
        llm,
        window_detector,
        Box::new(output),
        correction_log,
        commands,
        tray_handle,
    );
    app.run_daemon(hotkey_rx, daemon_cmd_rx, shutdown_rx)
        .await?;

    // Shut down the vLLM sidecar if we started one.
    if let Some(ref mut sc) = vllm_sidecar {
        sc.shutdown().await;
    }

    info!("Daemon shut down cleanly");
    Ok(())
}

// ─── Voice commands ──────────────────────────────────────────────────

/// Print the names the daemon knows. The SSH host's are from its last refresh.
fn print_commands(config: &config::VoiceCommandsConfig, data_dir: &std::path::Path) {
    let paths = voice_commands::list::ListPaths::new(data_dir);
    for command in voice_commands::list::known_commands(config, &paths) {
        println!("/{:<30} {}", command.name, command.source);
    }
}

// ─── Daemon subsystem helpers ────────────────────────────────────────

async fn spawn_tray(
    hotkey_tx: tokio::sync::mpsc::UnboundedSender<hotkey::listener::HotkeyEvent>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    daemon_cmd_tx: tokio::sync::mpsc::UnboundedSender<app::DaemonCommand>,
) -> Option<ui::tray::TrayHandle> {
    match ui::tray::spawn_tray().await {
        Ok((mut tray_rx, tray_handle)) => {
            info!("System tray icon created");

            tokio::spawn(async move {
                while let Some(action) = tray_rx.recv().await {
                    match action {
                        ui::tray::TrayAction::ToggleRecording => {
                            let _ = hotkey_tx.send(hotkey::listener::HotkeyEvent::TogglePressed {
                                no_enter: false,
                            });
                        }
                        ui::tray::TrayAction::Recalibrate => {
                            let _ = daemon_cmd_tx.send(app::DaemonCommand::Recalibrate);
                        }
                        ui::tray::TrayAction::OpenSettings => {
                            let exe = std::env::current_exe().unwrap_or_default();
                            tracing::info!("Opening settings via: {}", exe.display());
                            match std::process::Command::new(&exe).arg("settings").spawn() {
                                Ok(child) => {
                                    tracing::info!("Settings process spawned: pid {}", child.id());
                                }
                                Err(e) => {
                                    tracing::error!("Failed to open settings: {e}");
                                }
                            }
                        }
                        ui::tray::TrayAction::Quit => {
                            info!("Quit requested from tray");
                            let _ = shutdown_tx.send(true);
                            return;
                        }
                    }
                }
            });

            Some(tray_handle)
        }
        Err(e) => {
            tracing::warn!("System tray unavailable: {e}");
            None
        }
    }
}

#[allow(unused_variables)]
fn spawn_ipc(
    platform: &dyn platform::Platform,
    hotkey_tx: tokio::sync::mpsc::UnboundedSender<hotkey::listener::HotkeyEvent>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    daemon_cmd_tx: tokio::sync::mpsc::UnboundedSender<app::DaemonCommand>,
) {
    #[cfg(unix)]
    {
        let ipc_socket = platform.ipc_socket_path();
        let (ipc_tx, mut ipc_rx) = tokio::sync::mpsc::unbounded_channel();
        let ipc_server = ipc::IpcServer::new(ipc_socket);

        tokio::spawn(async move {
            if let Err(e) = ipc_server.listen(ipc_tx).await {
                tracing::error!("IPC server error: {e}");
            }
        });

        tokio::spawn(async move {
            while let Some(cmd) = ipc_rx.recv().await {
                match cmd {
                    ipc::IpcCommand::Toggle { no_enter } => {
                        let _ = hotkey_tx
                            .send(hotkey::listener::HotkeyEvent::TogglePressed { no_enter });
                    }
                    ipc::IpcCommand::Cancel => {
                        let _ = hotkey_tx.send(hotkey::listener::HotkeyEvent::CancelPressed);
                    }
                    ipc::IpcCommand::Stop => {
                        info!("Stop requested via IPC");
                        let _ = shutdown_tx.send(true);
                        return;
                    }
                    ipc::IpcCommand::Status => {}
                    ipc::IpcCommand::Recalibrate => {
                        let _ = daemon_cmd_tx.send(app::DaemonCommand::Recalibrate);
                    }
                    ipc::IpcCommand::ReloadConfig => {
                        let _ = daemon_cmd_tx.send(app::DaemonCommand::ReloadConfig);
                    }
                }
            }
        });
    }
}

// ─── IPC helpers ────────────────────────────────────────────────────

#[allow(unused_variables)]
async fn send_ipc_command(
    platform: &dyn platform::Platform,
    command: ipc::IpcCommand,
) -> Result<()> {
    #[cfg(unix)]
    {
        let socket = platform.ipc_socket_path();
        let response = ipc::send_command(&socket, command).await?;
        println!("{}", response.message);
    }
    #[cfg(not(unix))]
    {
        println!("IPC is not yet supported on this platform.");
    }
    Ok(())
}

#[allow(unused_variables)]
async fn check_daemon_status(platform: &dyn platform::Platform) {
    #[cfg(unix)]
    {
        let socket = platform.ipc_socket_path();
        match ipc::send_command(&socket, ipc::IpcCommand::Status).await {
            Ok(response) => println!("Daemon status: {}", response.message),
            Err(_) => println!("Daemon is not running"),
        }
    }
    #[cfg(not(unix))]
    {
        println!("IPC is not yet supported on this platform.");
    }
}

// ─── Config ─────────────────────────────────────────────────────────

fn handle_config_action(action: ConfigAction, config: &config::Config) -> Result<()> {
    match action {
        ConfigAction::Show => {
            let toml_str = toml::to_string_pretty(config)?;
            println!("{toml_str}");
        }
        ConfigAction::Edit => {
            let path = config::Config::default_path();
            let editor = std::env::var("EDITOR").unwrap_or_else(|_| "nano".to_string());
            std::process::Command::new(editor).arg(&path).status()?;
        }
        ConfigAction::Path => {
            println!("{}", config::Config::default_path().display());
        }
        ConfigAction::Set { key, value } => {
            info!("Setting {key} = {value}");
            println!("Config set not yet implemented. Edit the config file directly.");
        }
        ConfigAction::Init => {
            config::Config::ensure_default()?;
            println!(
                "Config initialized at {}",
                config::Config::default_path().display()
            );
        }
    }
    Ok(())
}

// ─── Dictionary ─────────────────────────────────────────────────────

fn handle_dict_action(action: DictAction, config: &mut config::Config) -> Result<()> {
    match action {
        DictAction::List => {
            let terms = dictionary::list_terms(config);
            if terms.is_empty() {
                println!("No custom terms configured.");
            } else {
                for term in terms {
                    println!("  {term}");
                }
                println!("{} terms total.", terms.len());
            }
        }
        DictAction::Add { term } => {
            dictionary::add_term(config, &term)?;
            config.save()?;
            println!("Added: {term}");
        }
        DictAction::Remove { term } => {
            dictionary::remove_term(config, &term)?;
            config.save()?;
            println!("Removed: {term}");
        }
        DictAction::Import { file } => {
            let added = dictionary::import_from_file(config, &file)?;
            config.save()?;
            println!("Added {added} terms.");
        }
    }
    Ok(())
}

// ─── Corrections ────────────────────────────────────────────────────

fn handle_corrections_action(
    action: &CorrectionAction,
    platform: &dyn platform::Platform,
) -> Result<()> {
    let log = corrections::CorrectionLog::new(platform.corrections_path());
    match *action {
        CorrectionAction::List => {
            let entries = log.list_recent(10)?;
            if entries.is_empty() {
                println!("No corrections logged.");
            } else {
                for entry in &entries {
                    println!("[{}] {} -> {}", entry.ts, entry.raw, entry.formatted);
                    if let Some(ref correction) = entry.correction {
                        println!("  Corrected to: {correction}");
                    }
                }
            }
        }
        CorrectionAction::Clear => {
            log.clear()?;
            println!("Corrections cleared.");
        }
    }
    Ok(())
}

// ─── Models ─────────────────────────────────────────────────────────

fn handle_model_action(action: ModelAction, platform: &dyn platform::Platform) -> Result<()> {
    match action {
        ModelAction::Download { model } => {
            println!("Model download not yet implemented: {model}");
            println!("Models directory: {}", platform.models_dir().display());
        }
        ModelAction::List => {
            let dir = platform.models_dir();
            let models = if dir.exists() {
                list_models(&dir)?
            } else {
                Vec::new()
            };
            if models.is_empty() {
                println!("No models downloaded yet. Directory: {}", dir.display());
            }
            for line in models {
                println!("  {line}");
            }
        }
        ModelAction::Info { model } => {
            println!("Model info for: {model}");
        }
    }
    Ok(())
}

/// Describe each model in `dir`, sorted by name: single-file models
/// (`*.bin`, e.g. Whisper) and model directories (e.g. Parakeet), each with
/// its size in MB. A directory's size is the sum of the files directly in it.
fn list_models(dir: &std::path::Path) -> std::io::Result<Vec<String>> {
    let mut models = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let meta = entry.metadata()?;
        if meta.is_dir() {
            let mut bytes = 0;
            for file in std::fs::read_dir(entry.path())? {
                let file_meta = file?.metadata()?;
                if file_meta.is_file() {
                    bytes += file_meta.len();
                }
            }
            models.push(format!("{name}/ ({}MB)", bytes / (1024 * 1024)));
        } else if std::path::Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bin"))
        {
            models.push(format!("{name} ({}MB)", meta.len() / (1024 * 1024)));
        }
    }
    models.sort();
    Ok(models)
}

// ─── Devices ────────────────────────────────────────────────────────

fn handle_devices() -> Result<()> {
    let devices = audio::capture::AudioCapture::list_devices()?;
    if devices.is_empty() {
        println!("No audio input devices found.");
    } else {
        for dev in &devices {
            let marker = if dev.is_default { " (default)" } else { "" };
            println!("  {}{marker}", dev.name);
        }
    }
    Ok(())
}

// ─── Test / Diagnostics ─────────────────────────────────────────────

fn handle_test_action(action: TestAction, config: &config::Config) -> Result<()> {
    match action {
        TestAction::Mic => {
            let device_name = if config.audio.input_device.is_empty() {
                None
            } else {
                Some(config.audio.input_device.as_str())
            };
            println!(
                "Recording 3 seconds of audio (device: {})...",
                device_name.unwrap_or("default")
            );
            let capture = audio::capture::AudioCapture::new(device_name, 0)?;
            let handle = capture.start_recording()?;
            std::thread::sleep(std::time::Duration::from_secs(3));
            let buffer = handle.stop()?;
            println!(
                "Recorded {}ms of audio ({} samples)",
                buffer.duration_ms,
                buffer.samples.len()
            );

            // Show peak level
            let peak_db = buffer.peak_db();
            println!("Peak level: {peak_db:.1} dB");
        }
        TestAction::Hotkey => {
            println!("Press your hotkey... (Ctrl+C to exit)");
            println!("Hotkey test requires running the daemon. Use: voxforge daemon -v");
        }
        TestAction::Type => {
            let type_output = output::typing::TypingOutput::new(5, false, 0, vec![]);
            output::TextOutput::output_text(
                &type_output,
                "Hello from VoxForge!",
                "",
                &output::clipboard::Shortcut::default,
                true,
            )?;
            println!("Typed: Hello from VoxForge!");
        }
        TestAction::Context => {
            let detector = context::create_window_detector();
            detector.wait_until_ready(std::time::Duration::from_secs(3));
            let ctx = detector.active_window()?;
            println!("App:    {}", ctx.app_name);
            println!("Title:  {}", ctx.window_title);
            println!("Exec:   {}", ctx.executable);
        }
        TestAction::Format { text } => {
            let fallback =
                format::fallback::format_fallback(&text, &config.dictionary.custom_terms);
            println!("Input:    {text}");
            println!("Fallback: {fallback}");
        }
    }
    Ok(())
}

// ─── Provider ───────────────────────────────────────────────────────

fn handle_provider_action(action: ProviderAction, config: &config::Config) {
    match action {
        ProviderAction::List => {
            println!("STT provider: {}", config.transcription.provider);
            println!("LLM provider: {}", config.formatting.provider);
        }
        ProviderAction::SetStt { provider } => {
            println!("Set STT provider to: {provider}");
            println!("Not yet implemented. Edit config.toml directly.");
        }
        ProviderAction::SetLlm { provider } => {
            println!("Set LLM provider to: {provider}");
            println!("Not yet implemented. Edit config.toml directly.");
        }
        ProviderAction::Test { provider: _ } => {
            println!("Testing providers...");
            // TODO: health_check on configured providers
        }
    }
}

// ─── Auth ───────────────────────────────────────────────────────────

fn handle_auth_action(action: AuthAction, config: &mut config::Config) -> Result<()> {
    match action {
        AuthAction::Set { provider, key } => {
            let key = if let Some(k) = key {
                k
            } else {
                eprint!("Enter API key for {provider}: ");
                let mut input = String::new();
                std::io::stdin()
                    .read_line(&mut input)
                    .map_err(|e| anyhow::anyhow!("Failed to read key: {e}"))?;
                input.trim().to_string()
            };
            match provider.as_str() {
                "anthropic" => {
                    config.formatting.anthropic.api_key = key;
                    config.save()?;
                    println!("Anthropic API key saved.");
                }
                "openai" => {
                    config.formatting.openai.api_key = key.clone();
                    config.transcription.openai_whisper.api_key = key;
                    config.save()?;
                    println!("OpenAI API key saved.");
                }
                _ => println!("Unknown provider: {provider}. Use 'anthropic' or 'openai'."),
            }
        }
        AuthAction::Verify { provider: _ } => {
            if config.has_anthropic_key() {
                println!("Anthropic: key configured");
            } else {
                println!("Anthropic: no key");
            }
            if config.has_openai_key() {
                println!("OpenAI: key configured");
            } else {
                println!("OpenAI: no key");
            }
        }
        AuthAction::Clear { provider } => match provider.as_str() {
            "anthropic" => {
                config.formatting.anthropic.api_key.clear();
                config.save()?;
                println!("Anthropic API key cleared.");
            }
            "openai" => {
                config.formatting.openai.api_key.clear();
                config.transcription.openai_whisper.api_key.clear();
                config.save()?;
                println!("OpenAI API key cleared.");
            }
            _ => println!("Unknown provider: {provider}"),
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_models_includes_bin_files_and_model_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("ggml-base.en.bin"),
            vec![0_u8; 2 * 1024 * 1024],
        )
        .expect("write bin");
        std::fs::write(dir.path().join("notes.txt"), b"ignored").expect("write txt");
        let model_dir = dir.path().join("parakeet-tdt-0.6b-v3-int8");
        std::fs::create_dir(&model_dir).expect("create model dir");
        std::fs::write(model_dir.join("encoder.onnx"), vec![0_u8; 3 * 1024 * 1024])
            .expect("write onnx");

        let models = list_models(dir.path()).expect("list models");
        assert_eq!(
            models,
            vec![
                "ggml-base.en.bin (2MB)".to_string(),
                "parakeet-tdt-0.6b-v3-int8/ (3MB)".to_string(),
            ]
        );
    }

    #[test]
    fn list_models_empty_dir_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            list_models(dir.path()).expect("list models"),
            Vec::<String>::new()
        );
    }
}
