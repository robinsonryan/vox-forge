//! Presses shortcuts through a kernel virtual keyboard (`/dev/uinput`).
//!
//! For Wayland, where compositors may ignore the modifiers of a client's
//! virtual keyboard: COSMIC turned the ctrl+shift+v of `wtype` into a "v".

use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
use evdev::{AttributeSet, EventType, InputEvent, Key};

use super::PermissionIssue;
use crate::error::{Error, Result};
use crate::hotkey::Modifier;
use crate::output::clipboard::{NO_KEYBOARD, Shortcut, ShortcutKey};

/// Time the compositor gets to notice a new device before its first key.
const SETTLE_TIME: Duration = Duration::from_millis(300);

/// Pause after each key event.
const EVENT_GAP: Duration = Duration::from_millis(5);

struct VirtualKeyboard {
    device: VirtualDevice,
    created: Instant,
}

/// Kept for the lifetime of the process, so the compositor knows the device.
static KEYBOARD: Mutex<Option<VirtualKeyboard>> = Mutex::new(None);

/// Whether shortcuts can be pressed. Creates the keyboard if there is none yet.
pub fn is_ready() -> bool {
    keyboard().is_ok()
}

/// Create the keyboard and report why that failed, if it did.
pub fn access_issue() -> Option<PermissionIssue> {
    access_issue_from(keyboard().map(drop))
}

fn access_issue_from(created: io::Result<()>) -> Option<PermissionIssue> {
    let error = created.err()?;
    Some(PermissionIssue {
        component: "uinput".to_string(),
        message: format!("{error}. {NO_KEYBOARD}"),
        fix_command: None,
    })
}

/// Press and release `shortcut`. An error means the app did not get it: when
/// only a release fails, the app has already acted, so that is logged instead.
pub fn press(shortcut: &Shortcut) -> Result<()> {
    let events = key_events(shortcut)
        .ok_or_else(|| Error::Platform("the shortcut has no key code".to_string()))?;
    let mut keyboard =
        keyboard().map_err(|e| Error::Platform(format!("cannot use /dev/uinput: {e}")))?;
    let Some(active) = keyboard.as_mut() else {
        return Err(Error::Platform("no virtual keyboard".to_string()));
    };
    sleep(SETTLE_TIME.saturating_sub(active.created.elapsed()));
    let sent = send(&events, |key, is_down| {
        let event = InputEvent::new(EventType::KEY, key.code(), i32::from(is_down));
        let sent = active.device.emit(&[event]);
        sleep(EVENT_GAP);
        sent
    });
    if let Err(e) = &sent.released {
        // The kernel releases the keys of a device that goes away. The next
        // press creates a new one.
        tracing::warn!("Releasing a key failed ({e}); replacing the virtual keyboard");
        *keyboard = None;
    }
    sent.pressed
        .map_err(|e| Error::Platform(format!("key press on the virtual keyboard failed: {e}")))
}

/// The keyboard, created if there is none yet.
fn keyboard() -> io::Result<MutexGuard<'static, Option<VirtualKeyboard>>> {
    let mut keyboard = KEYBOARD.lock().unwrap_or_else(PoisonError::into_inner);
    if keyboard.is_none() {
        *keyboard = Some(VirtualKeyboard {
            device: create()?,
            created: Instant::now(),
        });
        tracing::info!("Virtual keyboard for paste shortcuts created");
    }
    Ok(keyboard)
}

fn create() -> io::Result<VirtualDevice> {
    VirtualDeviceBuilder::new()?
        .name("VoxForge virtual keyboard")
        .with_keys(&registered_keys())?
        .build()
}

/// Every key a shortcut can have. Escape is not one of them, so the auto-enter
/// Escape watcher skips this device.
fn registered_keys() -> AttributeSet<Key> {
    [
        Modifier::Ctrl,
        Modifier::Shift,
        Modifier::Alt,
        Modifier::Super,
    ]
    .map(modifier_key)
    .into_iter()
    .chain(('a'..='z').chain('0'..='9').filter_map(character_key))
    .chain([Key::KEY_INSERT])
    .collect()
}

fn modifier_key(modifier: Modifier) -> Key {
    match modifier {
        Modifier::Ctrl => Key::KEY_LEFTCTRL,
        Modifier::Shift => Key::KEY_LEFTSHIFT,
        Modifier::Alt => Key::KEY_LEFTALT,
        Modifier::Super => Key::KEY_LEFTMETA,
    }
}

/// The key of a letter or digit. Key codes are positions on the keyboard, not
/// characters: these are the positions on a US layout, and on another layout a
/// letter may differ.
fn character_key(c: char) -> Option<Key> {
    format!("KEY_{}", c.to_ascii_uppercase()).parse().ok()
}

/// The keys to press (`true`) and release (`false`), in order.
fn key_events(shortcut: &Shortcut) -> Option<Vec<(Key, bool)>> {
    let key = match shortcut.key {
        ShortcutKey::Char(c) => character_key(c)?,
        ShortcutKey::Insert => Key::KEY_INSERT,
    };
    let keys = shortcut.modifiers.iter().map(|m| modifier_key(*m));
    let keys: Vec<Key> = keys.chain([key]).collect();
    let down = keys.iter().map(|key| (*key, true));
    let up = keys.iter().rev().map(|key| (*key, false));
    Some(down.chain(up).collect())
}

/// The first failure of each kind while sending a shortcut.
struct Sent {
    pressed: io::Result<()>,
    released: io::Result<()>,
}

/// Send the events. After a failure nothing more is pressed, but every key is
/// still released, or it stays held down.
fn send(events: &[(Key, bool)], mut emit: impl FnMut(Key, bool) -> io::Result<()>) -> Sent {
    let mut sent = Sent {
        pressed: Ok(()),
        released: Ok(()),
    };
    for &(key, is_down) in events {
        if !is_down {
            sent.released = sent.released.and(emit(key, false));
        } else if sent.pressed.is_ok() {
            sent.pressed = emit(key, true);
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(shortcut: &str) -> Vec<(Key, bool)> {
        key_events(&Shortcut::parse(shortcut).expect("valid")).expect("has key codes")
    }

    #[test]
    fn shortcut_becomes_key_events() {
        assert_eq!(
            events("ctrl+shift+v"),
            [
                (Key::KEY_LEFTCTRL, true),
                (Key::KEY_LEFTSHIFT, true),
                (Key::KEY_V, true),
                (Key::KEY_V, false),
                (Key::KEY_LEFTSHIFT, false),
                (Key::KEY_LEFTCTRL, false),
            ]
        );
        assert_eq!(
            events("Shift + Insert"),
            [
                (Key::KEY_LEFTSHIFT, true),
                (Key::KEY_INSERT, true),
                (Key::KEY_INSERT, false),
                (Key::KEY_LEFTSHIFT, false),
            ]
        );
    }

    #[test]
    fn every_key_of_a_shortcut_is_registered_and_escape_is_not() {
        let registered = registered_keys();
        for key in ('a'..='z').chain('0'..='9').map(String::from) {
            for (code, _) in events(&format!("ctrl+shift+alt+super+{key}")) {
                assert!(registered.contains(code), "{key}: {code:?}");
            }
        }
        assert!(registered.contains(Key::KEY_INSERT));
        assert!(!registered.contains(Key::KEY_ESC));
    }

    #[test]
    fn missing_access_is_reported_with_the_real_reason_and_the_readme_section() {
        let refused = io::Error::from_raw_os_error(13);
        let issue = access_issue_from(Err(refused)).expect("an issue");
        assert!(issue.message.contains("Permission denied"), "{issue:?}");
        assert!(
            issue.message.contains("\"Pasting on Wayland\""),
            "{issue:?}"
        );
        assert!(include_str!("../../README.md").contains("\n### Pasting on Wayland\n"));
        assert!(access_issue_from(Ok(())).is_none());
    }

    #[test]
    fn all_keys_are_released_after_a_failure() {
        let events = events("ctrl+shift+v");
        for failing in 0..events.len() {
            let mut sent = Vec::new();
            let result = send(&events, |key, is_down| {
                sent.push((key, is_down));
                if sent.len() == failing + 1 {
                    return Err(io::Error::other("stub failure"));
                }
                Ok(())
            });
            // Only a failed press means that the app did not get the shortcut.
            assert_eq!(result.pressed.is_err(), failing < 3);
            assert_eq!(result.released.is_err(), failing >= 3);
            assert_eq!(sent[sent.len() - 3..], events[3..]);
            let pressed = sent.iter().filter(|(_, is_down)| *is_down).count();
            assert_eq!(pressed, (failing + 1).min(3));
        }
    }
}
