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

use crate::error::{Error, Result};
use crate::hotkey::Modifier;
use crate::output::clipboard::{Shortcut, ShortcutKey};

/// Time the compositor gets to notice a new device before its first key.
const SETTLE_TIME: Duration = Duration::from_millis(300);

/// Pause after each key event.
const EVENT_GAP: Duration = Duration::from_millis(5);

/// Key codes are positions on the keyboard, not characters. These are the
/// positions on a US layout; on another layout a letter may differ.
const CHARACTERS: [(char, Key); 36] = [
    ('a', Key::KEY_A),
    ('b', Key::KEY_B),
    ('c', Key::KEY_C),
    ('d', Key::KEY_D),
    ('e', Key::KEY_E),
    ('f', Key::KEY_F),
    ('g', Key::KEY_G),
    ('h', Key::KEY_H),
    ('i', Key::KEY_I),
    ('j', Key::KEY_J),
    ('k', Key::KEY_K),
    ('l', Key::KEY_L),
    ('m', Key::KEY_M),
    ('n', Key::KEY_N),
    ('o', Key::KEY_O),
    ('p', Key::KEY_P),
    ('q', Key::KEY_Q),
    ('r', Key::KEY_R),
    ('s', Key::KEY_S),
    ('t', Key::KEY_T),
    ('u', Key::KEY_U),
    ('v', Key::KEY_V),
    ('w', Key::KEY_W),
    ('x', Key::KEY_X),
    ('y', Key::KEY_Y),
    ('z', Key::KEY_Z),
    ('0', Key::KEY_0),
    ('1', Key::KEY_1),
    ('2', Key::KEY_2),
    ('3', Key::KEY_3),
    ('4', Key::KEY_4),
    ('5', Key::KEY_5),
    ('6', Key::KEY_6),
    ('7', Key::KEY_7),
    ('8', Key::KEY_8),
    ('9', Key::KEY_9),
];

struct VirtualKeyboard {
    device: VirtualDevice,
    created: Instant,
}

/// Kept for the lifetime of the process, so the compositor knows the device.
static KEYBOARD: Mutex<Option<VirtualKeyboard>> = Mutex::new(None);

/// Whether shortcuts can be pressed. Creates the keyboard if there is none yet.
pub fn is_ready() -> bool {
    match keyboard() {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("No virtual keyboard: {e}");
            false
        }
    }
}

/// Press and release `shortcut`.
pub fn press(shortcut: &Shortcut) -> Result<()> {
    let events = key_events(shortcut)
        .ok_or_else(|| Error::Platform("the shortcut has no key code".to_string()))?;
    let mut keyboard = keyboard()?;
    let Some(keyboard) = keyboard.as_mut() else {
        return Err(Error::Platform("no virtual keyboard".to_string()));
    };
    sleep(SETTLE_TIME.saturating_sub(keyboard.created.elapsed()));
    send(&events, |key, is_down| {
        let event = InputEvent::new(EventType::KEY, key.code(), i32::from(is_down));
        let sent = keyboard.device.emit(&[event]);
        sleep(EVENT_GAP);
        sent
    })
    .map_err(|e| Error::Platform(format!("key press on the virtual keyboard failed: {e}")))
}

/// The keyboard, created if there is none yet.
fn keyboard() -> Result<MutexGuard<'static, Option<VirtualKeyboard>>> {
    let mut keyboard = KEYBOARD.lock().unwrap_or_else(PoisonError::into_inner);
    if keyboard.is_none() {
        let device =
            create().map_err(|e| Error::Platform(format!("cannot use /dev/uinput: {e}")))?;
        *keyboard = Some(VirtualKeyboard {
            device,
            created: Instant::now(),
        });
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
    .chain(CHARACTERS.map(|(_, key)| key))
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

/// The keys to press (`true`) and release (`false`), in order.
fn key_events(shortcut: &Shortcut) -> Option<Vec<(Key, bool)>> {
    let key = match shortcut.key {
        ShortcutKey::Char(c) => CHARACTERS.iter().find(|(name, _)| *name == c)?.1,
        ShortcutKey::Insert => Key::KEY_INSERT,
    };
    let keys = shortcut.modifiers.iter().map(|m| modifier_key(*m));
    let keys: Vec<Key> = keys.chain([key]).collect();
    let down = keys.iter().map(|key| (*key, true));
    let up = keys.iter().rev().map(|key| (*key, false));
    Some(down.chain(up).collect())
}

/// Send the events. After a failure nothing more is pressed, but every key is
/// still released, or it stays held down.
fn send(
    events: &[(Key, bool)],
    mut emit: impl FnMut(Key, bool) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    for &(key, is_down) in events {
        if is_down && result.is_err() {
            continue;
        }
        let sent = emit(key, is_down);
        result = result.and(sent);
    }
    result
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
            assert!(result.is_err());
            assert_eq!(sent[sent.len() - 3..], events[3..]);
            let pressed = sent.iter().filter(|(_, is_down)| *is_down).count();
            assert_eq!(pressed, (failing + 1).min(3));
        }
    }
}
