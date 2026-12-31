//! Key bindings whose chord is put together at run time.

use gpui::{Action, KeyBinding};

/// [`KeyBinding::new`] for a chord that is not a literal, such as one that
/// starts with the platform's own command key.
///
/// gpui takes a `'static` chord there, and its other constructor also runs the
/// chord through the keyboard layout, which would change what a binding answers
/// to on Windows. The chord is therefore kept for the life of the process: bind
/// at startup, not in something that runs again and again.
///
/// # Panics
///
/// Like `KeyBinding::new`, when `chord` or `context` does not parse.
pub fn key_binding(chord: &str, action: impl Action, context: Option<&str>) -> KeyBinding {
    KeyBinding::new(String::leak(chord.to_owned()), action, context)
}
