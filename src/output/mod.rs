//! Output delivery layer.
//!
//! Provides the [`TextOutput`] trait and two implementations:
//! - [`typing::TypingOutput`] — simulates keystrokes via enigo.
//! - [`clipboard`] — clipboard-paste fallback for terminal emulators.

pub mod clipboard;
pub mod typing;

use crate::error::Result;
use clipboard::Shortcut;

/// A piece of a dictation, in the order it is delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// Text to type.
    Text(String),
    /// Press the paste shortcut of the focused app.
    Paste,
}

/// Looks up the keys that paste in the app focused now, so it is called right
/// before they are pressed.
pub type PasteKeys<'a> = dyn Fn() -> Shortcut + 'a;

/// Output method for delivering transcribed text to the active application.
pub trait TextOutput: Send + Sync {
    /// Deliver `text` into the currently focused window.
    ///
    /// `app_executable` is the name (or path) of the focused application,
    /// used to decide whether clipboard paste should be preferred over
    /// keystroke simulation. `allow_enter = false` suppresses auto-enter for
    /// this call even when it is enabled in config.
    fn output_text(
        &self,
        text: &str,
        app_executable: &str,
        paste_keys: &PasteKeys,
        allow_enter: bool,
    ) -> Result<()>;

    /// Deliver `segments` in order, then auto-enter once under the same rule.
    /// A step that fails ends the delivery: nothing after it, and no Enter.
    ///
    /// Always types, also in clipboard-preferred apps: pasting the typed parts
    /// would overwrite the clipboard that a [`Segment::Paste`] needs.
    fn output_segments(
        &self,
        segments: &[Segment],
        paste_keys: &PasteKeys,
        allow_enter: bool,
    ) -> Result<()>;

    /// Whether [`TextOutput::output_text`] pastes into this app instead of typing.
    fn prefers_paste(&self, app_executable: &str) -> bool;

    /// Whether a paste shortcut can be pressed.
    fn can_paste(&self) -> bool;

    /// Whether the clipboard holds text that can be pasted.
    fn clipboard_has_text(&self) -> bool;
}
