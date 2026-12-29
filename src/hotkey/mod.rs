//! Global hotkey registration and event listening.
//!
//! Uses the [`global_hotkey`] crate to register system-wide keyboard
//! shortcuts and emit [`listener::HotkeyEvent`]s over a channel.

pub mod listener;

/// A modifier key in a shortcut setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Super,
}

impl Modifier {
    /// The modifier a word in a setting stands for, ignoring case.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_lowercase().as_str() {
            "ctrl" | "control" => Some(Self::Ctrl),
            "shift" => Some(Self::Shift),
            "alt" => Some(Self::Alt),
            "super" | "win" | "meta" | "cmd" | "logo" => Some(Self::Super),
            _ => None,
        }
    }
}
