//! Keystroke-simulation output via [`enigo`] (X11) or `wtype` (Wayland).
//!
//! Types text character-by-character or falls back to clipboard paste for
//! applications listed in `clipboard_apps`.

use super::clipboard::Shortcut;
use super::{PasteKeys, Segment};
use crate::error::{Error, Result};

/// Delivers text by simulating keyboard input.
pub struct TypingOutput {
    keystroke_delay_ms: u64,
    auto_enter: bool,
    auto_enter_delay_ms: u64,
    clipboard_apps: Vec<String>,
}

impl TypingOutput {
    pub fn new(
        keystroke_delay_ms: u64,
        auto_enter: bool,
        auto_enter_delay_ms: u64,
        clipboard_apps: Vec<String>,
    ) -> Self {
        Self {
            keystroke_delay_ms,
            auto_enter,
            auto_enter_delay_ms,
            clipboard_apps: clipboard_apps
                .into_iter()
                .map(|s| s.to_lowercase())
                .collect(),
        }
    }

    /// Returns `true` when `app_executable` matches one of the configured
    /// clipboard-preferred applications (case-insensitive substring match).
    fn should_use_clipboard(&self, app_executable: &str) -> bool {
        let lower = app_executable.to_lowercase();
        self.clipboard_apps
            .iter()
            .any(|app| lower.contains(app.as_str()))
    }

    fn type_text(&self, text: &str) -> Result<()> {
        if crate::platform::is_wayland() {
            type_wayland(text, self.keystroke_delay_ms)
        } else {
            type_x11(text, self.keystroke_delay_ms)
        }
    }

    /// Deliver `segments`, with `press` for the keys of each paste.
    fn deliver(
        &self,
        segments: &[Segment],
        paste_keys: &PasteKeys,
        enter: bool,
        press: impl Fn(&Shortcut) -> Result<()>,
    ) -> Result<()> {
        perform_steps(segments, enter, |step| match step {
            Step::Type(text) => self.type_text(text),
            Step::Paste => press(&paste_keys()),
            Step::Enter => self.auto_enter(),
        })
    }

    /// Press Enter unless Escape is pressed within the configured delay.
    fn auto_enter(&self) -> Result<()> {
        if self.auto_enter_delay_ms > 0 && wait_for_escape(self.auto_enter_delay_ms) {
            tracing::info!("Auto-enter cancelled by Escape");
            return Ok(());
        }
        send_enter()
    }
}

impl super::TextOutput for TypingOutput {
    fn output_text(
        &self,
        text: &str,
        app_executable: &str,
        paste_keys: &PasteKeys,
        allow_enter: bool,
    ) -> Result<()> {
        if self.should_use_clipboard(app_executable) {
            return super::clipboard::paste_text(text, paste_keys);
        }

        self.type_text(text)?;
        if self.auto_enter && allow_enter {
            enter_after_text(self.auto_enter());
        }
        Ok(())
    }

    fn output_segments(
        &self,
        segments: &[Segment],
        paste_keys: &PasteKeys,
        allow_enter: bool,
    ) -> Result<()> {
        let enter = self.auto_enter && allow_enter;
        self.deliver(segments, paste_keys, enter, Shortcut::press)
    }

    fn prefers_paste(&self, app_executable: &str) -> bool {
        self.should_use_clipboard(app_executable)
    }

    fn can_paste(&self) -> bool {
        super::clipboard::can_press()
    }

    fn clipboard_has_text(&self) -> bool {
        super::clipboard::has_text()
    }
}

/// One action of a delivery made of segments.
#[derive(Debug, PartialEq, Eq)]
enum Step<'a> {
    Type(&'a str),
    Paste,
    Enter,
}

/// The actions for `segments`: Enter comes once, last, and never on its own.
fn steps(segments: &[Segment], enter: bool) -> Vec<Step<'_>> {
    let mut steps: Vec<Step> = segments
        .iter()
        .map(|segment| match segment {
            Segment::Text(text) => Step::Type(text),
            Segment::Paste => Step::Paste,
        })
        .collect();
    if enter && !steps.is_empty() {
        steps.push(Step::Enter);
    }
    steps
}

/// Perform the steps in order and stop at the first that fails, so that Enter
/// never follows an incomplete text.
fn perform_steps<'a>(
    segments: &'a [Segment],
    enter: bool,
    perform: impl FnMut(Step<'a>) -> Result<()>,
) -> Result<()> {
    steps(segments, enter).into_iter().try_for_each(perform)
}

/// The text is in the app by now: an error here would deliver it again.
fn enter_after_text(entered: Result<()>) {
    if let Err(e) = entered {
        tracing::warn!("The text was typed, but Enter could not be pressed: {e}");
    }
}

/// Send a Return keypress.
fn send_enter() -> Result<()> {
    if crate::platform::is_wayland() {
        let status = std::process::Command::new("wtype")
            .args(["-k", "Return"])
            .status()
            .map_err(|e| Error::Output(format!("Failed to run wtype: {e}")))?;
        if !status.success() {
            return Err(Error::Output("wtype -k Return failed".to_string()));
        }
    } else {
        use enigo::{Enigo, Key, Keyboard, Settings};
        let mut enigo = Enigo::new(&Settings::default())
            .map_err(|e| Error::Output(format!("Failed to create enigo instance: {e}")))?;
        enigo
            .key(Key::Return, enigo::Direction::Click)
            .map_err(|e| Error::Output(format!("Enter keypress failed: {e}")))?;
    }
    Ok(())
}

/// Wait for `duration_ms` while listening for Escape via evdev.
/// Returns `true` if Escape was pressed, `false` if the timeout expired.
#[cfg(target_os = "linux")]
fn wait_for_escape(duration_ms: u64) -> bool {
    use evdev::{Device, InputEventKind, Key};
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_millis(duration_ms);

    // Find keyboard devices
    let devices: Vec<_> = evdev::enumerate().collect();
    if devices.is_empty() {
        tracing::warn!("No evdev devices found — skipping Escape detection");
        std::thread::sleep(Duration::from_millis(duration_ms));
        return false;
    }

    let keyboards: Vec<Device> = devices
        .into_iter()
        .filter_map(|(_, dev)| {
            if dev
                .supported_keys()
                .is_some_and(|keys| keys.contains(Key::KEY_ESC))
            {
                Some(dev)
            } else {
                None
            }
        })
        .collect();

    if keyboards.is_empty() {
        tracing::warn!("No keyboard devices found — skipping Escape detection");
        std::thread::sleep(Duration::from_millis(duration_ms));
        return false;
    }

    // Set all keyboards to non-blocking via fcntl
    let mut keyboards: Vec<Device> = keyboards
        .into_iter()
        .inspect(|dev| {
            let fd = dev.as_raw_fd();
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        })
        .collect();

    // Poll for Escape key press
    while Instant::now() < deadline {
        for dev in &mut keyboards {
            if let Ok(events) = dev.fetch_events() {
                for event in events {
                    if matches!(event.kind(), InputEventKind::Key(Key::KEY_ESC))
                        && event.value() == 1
                    {
                        return true;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    false
}

#[cfg(not(target_os = "linux"))]
fn wait_for_escape(duration_ms: u64) -> bool {
    std::thread::sleep(std::time::Duration::from_millis(duration_ms));
    false
}

/// Type text using `wtype` on Wayland.
fn type_wayland(text: &str, delay_ms: u64) -> Result<()> {
    let status = std::process::Command::new("wtype")
        .args(wtype_args(text, delay_ms))
        .status()
        .map_err(|e| Error::Output(format!("Failed to run wtype: {e}")))?;

    if !status.success() {
        return Err(Error::Output(
            "wtype failed — is it installed? (sudo apt install wtype)".to_string(),
        ));
    }

    Ok(())
}

/// `--` comes before the text, or `wtype` reads a text like "-5" as an option.
fn wtype_args(text: &str, delay_ms: u64) -> Vec<String> {
    let mut args = Vec::new();
    if delay_ms > 0 {
        args.extend(["-d".to_string(), delay_ms.to_string()]);
    }
    args.extend(["--".to_string(), text.to_string()]);
    args
}

/// Type text using enigo on X11.
fn type_x11(text: &str, delay_ms: u64) -> Result<()> {
    use enigo::{Enigo, Keyboard, Settings};

    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| Error::Output(format!("Failed to create enigo instance: {e}")))?;

    if delay_ms == 0 {
        enigo
            .text(text)
            .map_err(|e| Error::Output(format!("Typing failed: {e}")))?;
    } else {
        for ch in text.chars() {
            enigo
                .text(&ch.to_string())
                .map_err(|e| Error::Output(format!("Typing char '{ch}' failed: {e}")))?;
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::TextOutput;

    #[test]
    fn text_starting_with_a_dash_is_not_an_option() {
        assert_eq!(wtype_args("--release", 0), ["--", "--release"]);
        assert_eq!(wtype_args("-5 degrees", 3), ["-d", "3", "--", "-5 degrees"]);
    }

    #[test]
    fn a_failed_step_ends_the_delivery_without_enter() {
        let segments = [
            Segment::Text("a ".to_string()),
            Segment::Paste,
            Segment::Text(" b".to_string()),
        ];
        let all = [Step::Type("a "), Step::Paste, Step::Type(" b"), Step::Enter];
        for failing in 0..all.len() {
            let mut performed = Vec::new();
            let result = perform_steps(&segments, true, |step| {
                performed.push(step);
                if performed.len() > failing {
                    return Err(Error::Output("stub failure".to_string()));
                }
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(performed, all[..=failing]);
        }
    }

    /// Only pastes, and no Enter: nothing is typed by this test.
    #[test]
    fn each_paste_presses_the_keys_looked_up_for_it() {
        use std::cell::RefCell;

        let expected = ["ctrl+v", "ctrl+shift+v", "shift+insert"]
            .map(|keys| Shortcut::parse(keys).expect("usable"));
        let focused = RefCell::new(expected.iter().cloned());
        let look_up = || focused.borrow_mut().next().expect("one look-up per paste");
        let pressed = RefCell::new(Vec::new());
        let output = TypingOutput::new(0, false, 0, Vec::new());
        output
            .deliver(
                &[Segment::Paste, Segment::Paste, Segment::Paste],
                &look_up,
                false,
                |keys| {
                    pressed.borrow_mut().push(keys.clone());
                    Ok(())
                },
            )
            .expect("delivered");
        assert_eq!(*pressed.borrow(), expected);
    }

    #[test]
    fn enter_comes_once_after_the_last_segment() {
        let segments = [
            Segment::Text("a ".to_string()),
            Segment::Paste,
            Segment::Text(" b".to_string()),
            Segment::Paste,
        ];
        let without_enter = [Step::Type("a "), Step::Paste, Step::Type(" b"), Step::Paste];
        assert_eq!(steps(&segments, false), without_enter);
        let with_enter = steps(&segments, true);
        assert_eq!(with_enter[..4], without_enter);
        assert_eq!(with_enter[4..], [Step::Enter]);
        assert_eq!(steps(&[], true), []);
    }

    #[test]
    fn should_use_clipboard_matches_case_insensitive() {
        let output = TypingOutput::new(
            5,
            true,
            2000,
            vec!["kitty".to_string(), "Alacritty".to_string()],
        );

        assert!(output.should_use_clipboard("kitty"));
        assert!(output.should_use_clipboard("Kitty"));
        assert!(output.should_use_clipboard("/usr/bin/kitty"));
        assert!(output.should_use_clipboard("alacritty"));
        assert!(output.should_use_clipboard("ALACRITTY"));
    }

    #[test]
    fn should_use_clipboard_rejects_non_matching() {
        let output = TypingOutput::new(
            5,
            true,
            2000,
            vec!["kitty".to_string(), "alacritty".to_string()],
        );

        assert!(!output.should_use_clipboard("firefox"));
        assert!(!output.should_use_clipboard("code"));
        assert!(!output.should_use_clipboard(""));
    }

    /// Detection must not move these to the clipboard path, which has no Enter.
    #[test]
    fn ghostty_and_cosmic_terminal_are_typed_into_by_default() {
        let apps = crate::config::OutputConfig::default().clipboard_apps;
        let output = TypingOutput::new(5, true, 2000, apps);
        for app in ["com.mitchellh.ghostty", "com.system76.CosmicTerm"] {
            assert!(!output.prefers_paste(app), "{app}");
            assert!(!output.prefers_paste(&app.to_lowercase()), "{app}");
        }
    }

    #[test]
    fn should_use_clipboard_empty_list() {
        let output = TypingOutput::new(0, true, 2000, vec![]);
        assert!(!output.should_use_clipboard("kitty"));
    }

    #[test]
    fn should_use_clipboard_empty_app() {
        let output = TypingOutput::new(5, true, 2000, vec!["kitty".to_string()]);
        assert!(!output.should_use_clipboard(""));
    }
}
