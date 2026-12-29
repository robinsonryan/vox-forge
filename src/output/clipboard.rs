//! Clipboard-paste output delivery.
//!
//! On Wayland: uses `wl-copy` to set clipboard and presses the paste shortcut on a
//! kernel virtual keyboard. `wtype` is not used for shortcuts: a compositor that
//! ignores its modifiers types the letter instead.
//! On X11: uses arboard + enigo.
//!
//! Also presses the paste shortcut for "slash paste", which leaves the
//! clipboard alone.

use std::time::Duration;

use crate::error::{Error, Result};
use crate::hotkey::Modifier;
use crate::output::PasteKeys;

/// Paste `text` via the system clipboard and the simulated `paste_keys`.
pub fn paste_text(text: &str, paste_keys: &PasteKeys) -> Result<()> {
    if crate::platform::is_wayland() {
        paste_wayland(text, paste_keys)
    } else {
        paste_x11(text, paste_keys)
    }
}

/// Wayland paste using `wl-copy` and the virtual keyboard.
fn paste_wayland(text: &str, paste_keys: &PasteKeys) -> Result<()> {
    if !can_press() {
        return Err(Error::Output(NO_KEYBOARD.to_string()));
    }

    // Save current clipboard (best-effort)
    let saved = std::process::Command::new("wl-paste")
        .arg("--no-newline")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string());

    paste_over(saved, text, paste_keys, wl_copy, Shortcut::press)
}

/// Set the Wayland clipboard.
fn wl_copy(text: &str) -> Result<()> {
    use std::io::Write;

    let mut child = std::process::Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| Error::Output(format!("Failed to run wl-copy: {e}")))?;

    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| Error::Output(format!("Failed to write to wl-copy: {e}")))?;
    }

    child
        .wait()
        .map_err(|e| Error::Output(format!("wl-copy failed: {e}")))?;
    Ok(())
}

/// X11 paste using arboard + enigo.
fn paste_x11(text: &str, paste_keys: &PasteKeys) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|e| Error::Output(format!("Failed to access clipboard: {e}")))?;
    let saved = clipboard.get_text().ok();
    let copy = |text: &str| {
        clipboard
            .set_text(text)
            .map_err(|e| Error::Output(format!("Failed to set clipboard text: {e}")))
    };
    paste_over(saved, text, paste_keys, copy, Shortcut::press)
}

/// Copy `text`, press the keys of the app focused by then, and copy `saved` again.
fn paste_over(
    saved: Option<String>,
    text: &str,
    paste_keys: &PasteKeys,
    mut copy: impl FnMut(&str) -> Result<()>,
    press: impl FnOnce(&Shortcut) -> Result<()>,
) -> Result<()> {
    copy(text)?;
    // Brief delay to let clipboard settle
    std::thread::sleep(Duration::from_millis(50));
    press(&paste_keys())?;
    // Best-effort: the text is in the app by now.
    if let Some(original) = saved {
        let _ = copy(&original);
    }
    Ok(())
}

/// What to tell the user when [`can_press`] is false.
pub const NO_KEYBOARD: &str =
    "Pasting needs access to /dev/uinput. See \"Pasting on Wayland\" in the README.";

/// Whether a paste shortcut can be pressed: always on X11, and on Wayland only
/// with a virtual keyboard.
pub fn can_press() -> bool {
    !crate::platform::is_wayland() || crate::platform::virtual_keyboard::is_ready()
}

/// The keys that paste in the focused app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: Vec<Modifier>,
    pub key: ShortcutKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutKey {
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
            crate::platform::virtual_keyboard::press(self)?;
        } else {
            self.press_x11()?;
        }
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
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
    fn the_default_shortcut_is_the_default_setting() {
        let setting = crate::config::VoiceCommandsConfig::default().paste_shortcut;
        assert_eq!(Shortcut::parse(&setting), Some(Shortcut::default()));
    }

    #[test]
    fn the_looked_up_keys_are_pressed_while_the_text_is_on_the_clipboard() {
        use std::cell::RefCell;

        for keys in ["ctrl+v", "ctrl+shift+v", "shift+insert"] {
            let keys = Shortcut::parse(keys).expect("usable");
            let steps = RefCell::new(Vec::new());
            let look_up = || {
                steps.borrow_mut().push("look up".to_string());
                keys.clone()
            };
            let copy = |text: &str| {
                steps.borrow_mut().push(format!("copy {text}"));
                Ok(())
            };
            let press = |pressed: &Shortcut| {
                assert_eq!(*pressed, keys);
                steps.borrow_mut().push("press".to_string());
                Ok(())
            };
            paste_over(Some("old".to_string()), "new", &look_up, copy, press).expect("pasted");
            assert_eq!(
                *steps.borrow(),
                ["copy new", "look up", "press", "copy old"]
            );
        }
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
