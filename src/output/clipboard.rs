//! Clipboard-paste output delivery.
//!
//! On Wayland: uses `wl-copy` to set clipboard and `wtype` to simulate Ctrl+V.
//! On X11: uses arboard + enigo.
//!
//! Also presses the paste shortcut for "slash paste", which leaves the
//! clipboard alone.

use std::time::Duration;

use crate::error::{Error, Result};
use crate::hotkey::Modifier;

/// Paste `text` via the system clipboard and a simulated Ctrl+V keystroke.
pub fn paste_text(text: &str) -> Result<()> {
    if crate::platform::is_wayland() {
        paste_wayland(text)
    } else {
        paste_x11(text)
    }
}

/// Wayland paste using `wl-copy` + `wtype`.
fn paste_wayland(text: &str) -> Result<()> {
    // Save current clipboard (best-effort)
    let saved = std::process::Command::new("wl-paste")
        .arg("--no-newline")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string());

    // Set clipboard via wl-copy
    let mut child = std::process::Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| Error::Output(format!("Failed to run wl-copy: {e}")))?;

    if let Some(stdin) = child.stdin.as_mut() {
        use std::io::Write;
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| Error::Output(format!("Failed to write to wl-copy: {e}")))?;
    }

    child
        .wait()
        .map_err(|e| Error::Output(format!("wl-copy failed: {e}")))?;

    // Brief delay to let clipboard settle
    std::thread::sleep(Duration::from_millis(50));

    // Simulate Ctrl+V using wtype
    let status = std::process::Command::new("wtype")
        .args(["-M", "ctrl", "-P", "v", "-m", "ctrl", "-p", "v"])
        .status()
        .map_err(|e| Error::Output(format!("Failed to run wtype: {e}")))?;

    if !status.success() {
        return Err(Error::Output("wtype paste simulation failed".to_string()));
    }

    // Delay for the target application to process the paste
    std::thread::sleep(Duration::from_millis(100));

    // Restore original clipboard (best-effort)
    if let Some(original) = saved {
        let mut child = std::process::Command::new("wl-copy")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .ok();
        if let Some(ref mut c) = child {
            if let Some(stdin) = c.stdin.as_mut() {
                use std::io::Write;
                let _ = stdin.write_all(original.as_bytes());
            }
            let _ = c.wait();
        }
    }

    Ok(())
}

/// X11 paste using arboard + enigo.
fn paste_x11(text: &str) -> Result<()> {
    use arboard::Clipboard;
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};

    let mut clipboard =
        Clipboard::new().map_err(|e| Error::Output(format!("Failed to access clipboard: {e}")))?;

    let saved = clipboard.get_text().ok();

    clipboard
        .set_text(text)
        .map_err(|e| Error::Output(format!("Failed to set clipboard text: {e}")))?;

    std::thread::sleep(Duration::from_millis(50));

    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| Error::Output(format!("Failed to create enigo: {e}")))?;

    enigo
        .key(Key::Control, Direction::Press)
        .map_err(|e| Error::Output(format!("Ctrl press failed: {e}")))?;
    enigo
        .key(Key::Unicode('v'), Direction::Click)
        .map_err(|e| Error::Output(format!("V click failed: {e}")))?;
    enigo
        .key(Key::Control, Direction::Release)
        .map_err(|e| Error::Output(format!("Ctrl release failed: {e}")))?;

    std::thread::sleep(Duration::from_millis(100));

    if let Some(original) = saved {
        let _ = clipboard.set_text(&original);
    }

    Ok(())
}

/// The keys that paste in the focused app.
#[derive(Debug, PartialEq, Eq)]
pub struct Shortcut {
    modifiers: Vec<Modifier>,
    key: ShortcutKey,
}

#[derive(Debug, PartialEq, Eq)]
enum ShortcutKey {
    Char(char),
    Insert,
}

/// `ctrl+shift+v`, which pastes in terminals and most apps.
impl Default for Shortcut {
    fn default() -> Self {
        Self {
            modifiers: vec![Modifier::Ctrl, Modifier::Shift],
            key: ShortcutKey::Char('v'),
        }
    }
}

impl Shortcut {
    /// Parse a shortcut like `ctrl+shift+v` or `shift+insert`. The last part is
    /// a letter, a digit or `insert`, and there must be a modifier.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.to_lowercase();
        let (modifiers, key) = text.rsplit_once('+')?;
        let modifiers = modifiers
            .split('+')
            .map(|name| Modifier::from_name(name.trim()))
            .collect::<Option<Vec<_>>>()?;
        let mut chars = key.trim().chars();
        let key = match (chars.next()?, chars.next()) {
            (c, None) if c.is_ascii_alphanumeric() => ShortcutKey::Char(c),
            _ if key.trim() == "insert" => ShortcutKey::Insert,
            _ => return None,
        };
        Some(Self { modifiers, key })
    }

    /// Press the shortcut and give the app time to paste.
    pub fn press(&self) -> Result<()> {
        if crate::platform::is_wayland() {
            let status = std::process::Command::new("wtype")
                .args(self.wtype_args())
                .status()
                .map_err(|e| Error::Output(format!("Failed to run wtype: {e}")))?;
            if !status.success() {
                return Err(Error::Output("wtype paste shortcut failed".to_string()));
            }
        } else {
            self.press_x11()?;
        }
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    }

    fn wtype_args(&self) -> Vec<String> {
        let key = match self.key {
            ShortcutKey::Char(c) => c.to_string(),
            ShortcutKey::Insert => "Insert".to_string(),
        };
        let names = self.modifiers.iter().map(|modifier| match modifier {
            Modifier::Ctrl => "ctrl",
            Modifier::Shift => "shift",
            Modifier::Alt => "alt",
            Modifier::Super => "logo",
        });
        let hold = names.clone().flat_map(|name| ["-M", name]);
        let release = names.rev().flat_map(|name| ["-m", name]);
        hold.chain(["-k", key.as_str()])
            .chain(release)
            .map(String::from)
            .collect()
    }

    fn press_x11(&self) -> Result<()> {
        use enigo::{Direction, Enigo, Key, Keyboard, Settings};

        let mut enigo = Enigo::new(&Settings::default())
            .map_err(|e| Error::Output(format!("Failed to create enigo: {e}")))?;
        let modifiers = self.modifiers.iter().map(|modifier| match modifier {
            Modifier::Ctrl => Key::Control,
            Modifier::Shift => Key::Shift,
            Modifier::Alt => Key::Alt,
            Modifier::Super => Key::Meta,
        });
        let key = match self.key {
            ShortcutKey::Char(c) => Key::Unicode(c),
            ShortcutKey::Insert => Key::Insert,
        };

        let mut result = Ok(());
        for modifier in modifiers.clone() {
            result = result.and_then(|()| enigo.key(modifier, Direction::Press));
        }
        result = result.and_then(|()| enigo.key(key, Direction::Click));
        // Release every modifier even after a failure, or it stays held down.
        for modifier in modifiers.rev() {
            let released = enigo.key(modifier, Direction::Release);
            result = result.and(released);
        }
        result.map_err(|e| Error::Output(format!("Paste shortcut failed: {e}")))
    }
}

/// Whether the clipboard holds text. On Wayland only the offered types are
/// listed; X11 has no such query here, so the text is fetched and dropped.
pub fn has_text() -> bool {
    if !crate::platform::is_wayland() {
        return arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.get_text())
            .is_ok_and(|text| !text.is_empty());
    }
    match std::process::Command::new("wl-paste")
        .arg("--list-types")
        .output()
    {
        // An empty clipboard is reported as a failure.
        Ok(output) => {
            output.status.success() && offers_text(&String::from_utf8_lossy(&output.stdout))
        }
        Err(e) => {
            tracing::warn!("Failed to run wl-paste: {e}");
            false
        }
    }
}

/// Whether a list of clipboard types, one per line, includes plain text.
fn offers_text(types: &str) -> bool {
    types.lines().map(str::trim).any(|name| {
        name.starts_with("text/plain") || matches!(name, "UTF8_STRING" | "STRING" | "TEXT")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_becomes_key_presses() {
        let args = |text| Shortcut::parse(text).expect("valid").wtype_args().join(" ");
        assert_eq!(
            args("ctrl+shift+v"),
            "-M ctrl -M shift -k v -m shift -m ctrl"
        );
        assert_eq!(args("Shift + Insert"), "-M shift -k Insert -m shift");
        assert_eq!(args("Super+V"), "-M logo -k v -m logo");
    }

    #[test]
    fn the_default_shortcut_is_the_default_setting() {
        let setting = crate::config::VoiceCommandsConfig::default().paste_shortcut;
        assert_eq!(Shortcut::parse(&setting), Some(Shortcut::default()));
    }

    #[test]
    fn both_shortcut_settings_accept_the_same_modifier_words() {
        for name in [
            "ctrl", "Control", "shift", "alt", "super", "win", "Meta", "cmd", "logo",
        ] {
            let setting = format!("{name}+v");
            assert!(Shortcut::parse(&setting).is_some(), "{setting}");
            assert!(
                crate::hotkey::listener::parse_hotkey(&setting).is_ok(),
                "{setting}"
            );
        }
    }

    #[test]
    fn unusable_shortcuts_are_refused() {
        for text in ["", "v", "ctrl+", "+v", "ctrl+shift", "hyper+v", "ctrl+é"] {
            assert_eq!(Shortcut::parse(text), None, "{text}");
        }
    }

    #[test]
    fn clipboard_text_is_recognised_by_type() {
        assert!(offers_text("text/html\ntext/plain;charset=utf-8\n"));
        assert!(offers_text("UTF8_STRING\n"));
        assert!(!offers_text(""));
        assert!(!offers_text("image/png\ntext/html\n"));
    }
}
