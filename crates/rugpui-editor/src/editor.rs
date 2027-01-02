//! The editor entity: the state, the commands, and the platform input handler.
//!
//! # Offsets, and the one place they are not bytes
//!
//! Every offset stored in an [`EditorView`] is a **byte offset** into the
//! buffer. The lexer returns byte spans, `ropey` indexes by byte, and a caret
//! kept in bytes needs no translation to be compared against either — so the
//! only conversions in this file are at its edges.
//!
//! The edge that matters is [`EntityInputHandler`]. Every platform text input
//! protocol — NSTextInputClient on macOS, IMM/TSF on Windows, the input methods
//! on X11 and Wayland — counts in **UTF-16 code units**, because all three
//! grew up around UTF-16 string types. So the trait's ranges are UTF-16 and the
//! view's are bytes, and `offset_to_utf16` / `offset_from_utf16` sit at every
//! crossing. Getting this wrong is not a rendering glitch: a Hangul syllable is
//! three bytes and one UTF-16 unit, so an off-by-one here puts the caret inside
//! a character, and the next slice panics or the composition overwrites the
//! wrong text. The single-line field in `rugpui` converts by walking the
//! string; this one cannot, and [`crate::buffer`] explains what it does
//! instead.
//!
//! # No `DisplayMap`
//!
//! `rugpui`'s [`TextInput`] keeps a `DisplayMap` between "the bytes stored"
//! and "the bytes drawn", because a password field draws a bullet per grapheme
//! and the caret still has to land on the right character of the real content.
//! **This editor has no such map and needs none**: a code editor renders every
//! byte of the buffer verbatim, so the two spaces are the same space. Masking is
//! the only thing that ever made them differ, and a SQL buffer is never masked.
//! What replaces the map is the line index — the renderer's coordinates are
//! `(line, byte column)` rather than `(byte offset)` — and that translation
//! lives in [`crate::buffer`], where it is exact rather than a lookup table.
//!
//! # Composition
//!
//! The IME contract is the one `TextInput` implements, extended to a buffer
//! with lines in it:
//!
//! * [`EditorView::replace_and_mark_text_in_range`] replaces a range and marks
//!   what it put there. The mark is the underlined run the renderer draws, and
//!   the range it replaces defaults to the existing mark — that is what makes
//!   `ㅎ`, `하`, `한` overwrite each other instead of accumulating.
//! * [`EditorView::replace_text_in_range`] commits, clearing the mark.
//! * [`EditorView::unmark_text`] also commits, but keeps the marked text as it
//!   stands: it is what macOS's `unmarkText` and the X11 and Wayland backends
//!   send when a click ends a composition. The text stays in the buffer, so
//!   the history has to record it too, or every offset an older undo step
//!   holds is off by the length of the syllable. Any edit, undo or redo that
//!   lands while a composition is running ends it the same way first.
//! * [`EditorView::marked_text_range`] answers in UTF-16, because the platform
//!   uses it to place the candidate window.
//!
//! One deliberate departure from `TextInput`. gpui's own input example — which
//! `TextInput` follows byte for byte — maps the new selection with
//! `new_range.start + range.start .. new_range.end + range.end`, adding a
//! *different* base to each end. That is only harmless while the replaced range
//! is empty, which is the case for a field that has never been composed in
//! before; on Windows, where `WM_IME_COMPOSITION` sends a caret position inside
//! a composition that is replacing itself, it produces a selection stretching
//! across the syllable rather than a caret inside it. Here the new selection is
//! resolved against the *inserted text*, which is what the protocol says it is,
//! and `range.start` is the only base.

use std::ops::Range;
use std::sync::Arc;

use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, Context, DragMoveEvent, Entity, EntityId, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, Font, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, SharedString, UTF16Selection, Window,
    actions, div, point, prelude::*, px,
};
use rugpui::scrollbar::{
    DraggedThumb, Scrollbar, ScrollbarAxis, ScrollbarState, hide_later, hide_now,
};
use rugpui::{Checkbox, EditorTheme, InputMenuLabels, TextInput, editor_theme, key_binding, theme};

use crate::buffer::Buffer;
use crate::element::{DrawnLine, EditorElement};
use crate::find::FindState;
use crate::highlight::{Highlighter, SyntaxCache};
use crate::history::{self, Edit, EditKind, History, HistoryLimits, SelectionState};
use crate::syntax::{self, StatementSpan};
use crate::tabs::{self, DEFAULT_TAB_WIDTH};
use crate::wrap::WrapMap;

actions!(
    rugpui_editor,
    [
        /// Delete the grapheme before the caret, or the selection.
        Backspace,
        /// Delete the grapheme after the caret, or the selection.
        Delete,
        /// Delete to the start of the word before the caret.
        DeleteWordLeft,
        /// Delete to the end of the word after the caret.
        DeleteWordRight,
        /// Move the caret one grapheme left.
        Left,
        /// Move the caret one grapheme right.
        Right,
        /// Move the caret one line up.
        Up,
        /// Move the caret one line down.
        Down,
        /// Move the caret to the start of the previous word.
        WordLeft,
        /// Move the caret to the end of the next word.
        WordRight,
        /// Extend the selection one grapheme left.
        SelectLeft,
        /// Extend the selection one grapheme right.
        SelectRight,
        /// Extend the selection one line up.
        SelectUp,
        /// Extend the selection one line down.
        SelectDown,
        /// Extend the selection to the start of the previous word.
        SelectWordLeft,
        /// Extend the selection to the end of the next word.
        SelectWordRight,
        /// Move the caret to the first non-blank of the line, then to column 0.
        LineStart,
        /// Move the caret to the end of the line.
        LineEnd,
        /// Extend the selection to the start of the line.
        SelectLineStart,
        /// Extend the selection to the end of the line.
        SelectLineEnd,
        /// Move the caret to the start of the buffer.
        DocumentStart,
        /// Move the caret to the end of the buffer.
        DocumentEnd,
        /// Extend the selection to the start of the buffer.
        SelectDocumentStart,
        /// Extend the selection to the end of the buffer.
        SelectDocumentEnd,
        /// Move the caret one screenful up.
        PageUp,
        /// Move the caret one screenful down.
        PageDown,
        /// Extend the selection one screenful up.
        SelectPageUp,
        /// Extend the selection one screenful down.
        SelectPageDown,
        /// Select the whole buffer.
        SelectAll,
        /// Insert a line break, carrying the current line's indent.
        Newline,
        /// Indent the selected lines, or insert one indent.
        Indent,
        /// Remove one indent from the selected lines.
        Outdent,
        /// Comment or uncomment the selected lines.
        ToggleComment,
        /// Copy the selection.
        Copy,
        /// Copy the selection and delete it.
        Cut,
        /// Insert the clipboard contents.
        Paste,
        /// Take back the last change.
        Undo,
        /// Put back the last change taken back.
        Redo,
        /// Open the find bar.
        Find,
        /// Open the find bar with the replace row showing.
        Replace,
        /// Go to the next match.
        FindNext,
        /// Go to the previous match.
        FindPrev,
        /// Replace the current match and go to the next.
        ReplaceNext,
        /// Replace every match.
        ReplaceAll,
        /// Close the find bar and return to the buffer.
        CloseFind,
        /// Execute the statement the caret is in.
        RunStatement,
        /// Execute the whole buffer.
        RunAll,
        /// Execute the selection.
        RunSelection,
        /// Open the macOS emoji / character palette.
        ShowCharacterPalette,
    ]
);

/// Key context the editor surface binds its keys to.
pub const KEY_CONTEXT: &str = "Editor";

/// Key context the find bar binds its keys to.
pub const FIND_KEY_CONTEXT: &str = "EditorFind";

/// One level of indentation, and what `Tab` inserts.
///
/// Spaces rather than a tab character: a script that is going to be pasted into
/// a ticket, a migration file and three other people's editors is better off
/// not depending on anyone's tab width.
const INDENT: &str = "    ";

/// What the editor tells its host about.
///
/// The editor never runs anything itself — it has no connection and no notion
/// of one. The three `Run` variants are requests, and the span in them is a
/// byte range into the text [`EditorView::text`] returns.
//
// TODO(M3, late): a `CompletionRequested { offset }` variant belongs here once
// the schema index exists to answer it. The popup is out of scope for this
// milestone; the hook is one variant and one emit site in `replace_text_in_range`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorEvent {
    /// The buffer changed.
    Changed,
    /// The caret or the selection moved.
    SelectionChanged,
    /// Execute one statement: the one the caret is in, or the one whose run
    /// button in the gutter was pressed ([`EditorView::set_run_buttons`]).
    RunStatement {
        /// Where that statement is, exactly as [`syntax::statement_at`] cuts
        /// it: `sql_range` is what to send, `range` is what to highlight.
        span: StatementSpan,
    },
    /// Execute the selected text.
    RunSelection {
        /// The selected byte range.
        span: Range<usize>,
    },
    /// Execute every statement in the buffer.
    RunAll,
    /// A key the host asked to be given instead of acted on.
    ///
    /// Emitted only while [`EditorView::set_intercept`] is on, which is how a
    /// completion popup drives itself from keys the editor would otherwise
    /// claim: `Up` and `Down` move the caret, `Enter` breaks the line and
    /// `Tab` indents, so a popup outside this crate could never see them — a
    /// key binding is matched on the innermost node of the dispatch path, and
    /// nothing the host wraps the editor in is inner to the editor's own
    /// surface. While the flag is on the five keys below are handed over
    /// untouched; while it is off nothing changes at all.
    Intercepted(NavKey),
    /// The user right clicked, and wants the editor's menu.
    ///
    /// The editor detects the press, takes the focus and says where it was; the
    /// host draws the menu, because this layer holds no strings (architecture
    /// document, §7.8). Every command such a menu offers is already an action
    /// on the editor — `Copy`, `Cut`, `Paste`, `Undo`, `Redo`, `SelectAll`,
    /// `ToggleComment`, `Find`, `RunStatement`, `RunAll`, `RunSelection` — so
    /// the host dispatches them into [`KEY_CONTEXT`] rather than calling
    /// anything new, and grays them out with [`EditorView::has_selection`],
    /// [`EditorView::can_undo`], [`EditorView::can_redo`] and
    /// [`EditorView::is_read_only`].
    ContextMenu {
        /// Where the pointer was, in **window** coordinates, which is what the
        /// menu anchors to.
        position: Point<Pixels>,
    },
}

/// A wheel or scrollbar drag moved one axis of an editor.
///
/// Subscribe separately from buffer events when linking two views. Applying
/// this with [`EditorView::set_scroll_progress`] does not emit another event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorScrollEvent {
    /// The axis that moved.
    pub axis: ScrollbarAxis,
    /// Position within the scrollable range, from zero to one.
    pub progress: f32,
}

/// One of the keys a host may ask for with [`EditorView::set_intercept`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    /// The up arrow.
    Up,
    /// The down arrow.
    Down,
    /// Return.
    Enter,
    /// Tab.
    Tab,
    /// Escape, when the find bar is not the one it belongs to.
    Escape,
}

/// What a gutter mark says about the line it sits on.
///
/// The verdict comes from outside — this crate has never heard of the template
/// engine — so the editor only holds the marks and paints them; see
/// [`EditorView::set_marks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkKind {
    /// Something that parses but looks wrong: an unknown field.
    Warning,
    /// Something that does not parse at all.
    Error,
}

/// The run buttons the gutter draws beside the first line of each statement,
/// for a host that runs statements. See [`EditorView::set_run_buttons`].
///
/// The editor holds no strings, so the tooltip is the host's: a function
/// rather than a string, asked each time a tooltip opens, so that a language
/// switched while the editor is open is the language the next tooltip is in.
#[derive(Clone)]
pub struct RunButtons {
    /// The icon, as a path the application's asset source serves.
    pub(crate) icon: SharedString,
    /// What a button's tooltip says.
    pub(crate) tooltip: Rc<dyn Fn(&App) -> SharedString>,
}

impl RunButtons {
    /// Run buttons wearing [`rugpui::PLAY`], whose tooltip says what
    /// `tooltip` answers.
    pub fn new(tooltip: impl Fn(&App) -> SharedString + 'static) -> Self {
        Self {
            icon: rugpui::PLAY.into(),
            tooltip: Rc::new(tooltip),
        }
    }

    /// Draws them with the host's own `icon` instead, so that they match the
    /// run button of its toolbar.
    #[must_use]
    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = icon.into();
        self
    }
}

impl std::fmt::Debug for RunButtons {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunButtons")
            .field("icon", &self.icon)
            .finish_non_exhaustive()
    }
}

/// How much a drag selects at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Granularity {
    /// One grapheme, after a single click.
    Character,
    /// A whole word, after a double click.
    Word,
    /// A whole line, after a triple click.
    Line,
}

/// What the element measured last time it drew, so that the view can answer
/// questions about pixels.
///
/// Written by [`crate::element::EditorElement`] at the end of every paint and
/// read by hit testing, by [`EditorView::bounds_for_range`] and by the
/// scrollbars, which is the same one-frame trail every scrolling surface in the
/// app lives with.
#[derive(Default)]
pub(crate) struct Layout {
    /// The editor's box in window coordinates.
    pub bounds: Option<Bounds<Pixels>>,
    /// Width of the line-number gutter.
    pub gutter: Pixels,
    /// Height of one line.
    pub line_height: Pixels,
    /// The lines drawn last frame, as `(line index, drawn line)`.
    ///
    /// Shaped into a [`gpui::WrappedLine`] whether or not anything is wrapped:
    /// with word wrap off the element shapes with no wrap width and every line
    /// comes back as one row, which is the same object with an empty list of
    /// breaks in it. Two types here would be two code paths everywhere a caret
    /// is placed.
    pub lines: Vec<(usize, DrawnLine)>,
    /// The widest line seen so far, for the horizontal scroll extent.
    pub content_width: Pixels,
}

impl Layout {
    /// The drawn line for `line`, if it was on screen last frame.
    pub(crate) fn drawn(&self, line: usize) -> Option<&DrawnLine> {
        self.lines
            .iter()
            .find_map(|(at, drawn)| (*at == line).then_some(drawn))
    }

    /// How many whole rows fit in the text area.
    fn visible_lines(&self) -> usize {
        let Some(bounds) = self.bounds else {
            return 1;
        };
        if self.line_height <= px(0.) {
            return 1;
        }
        ((bounds.size.height / self.line_height) as usize).max(1)
    }
}

/// A multi-line code editor, as a gpui entity.
///
/// ```ignore
/// let editor = cx.new(|cx| {
///     EditorView::new(cx).highlighter(Arc::new(SqlHighlighter))
/// });
/// cx.subscribe(&editor, |_, _, event: &EditorEvent, _| match event {
///     EditorEvent::RunStatement { span } => { /* send it */ }
///     _ => {}
/// })
/// .detach();
/// ```
pub struct EditorView {
    /// Scopes drag payloads to this editor even when several share a window.
    id: EntityId,
    focus_handle: FocusHandle,
    buffer: Buffer,
    syntax: SyntaxCache,
    history: History,
    /// The selected byte range, `start <= end`. A caret is an empty one.
    selected_range: Range<usize>,
    /// Whether the caret is at `selected_range.start`.
    selection_reversed: bool,
    /// The composing run, in bytes, while an IME has one open.
    marked_range: Option<Range<usize>>,
    /// The column a vertical move aims for, in cells, so that walking down
    /// past a short line and back up returns to where it started.
    goal_column: Option<usize>,
    read_only: bool,
    is_selecting: bool,
    /// What a drag extends by, decided by the click count that started it.
    granularity: Granularity,
    /// The range the current drag started from, which a word or line drag
    /// never shrinks past.
    drag_anchor: Range<usize>,
    /// Scroll offset in pixels: `x` right, `y` down, both non-negative.
    scroll: Point<Pixels>,
    pub(crate) layout: Layout,
    /// Where each line breaks, when word wrap is on. Written by the element,
    /// which is the only thing here that can shape a line, and read by
    /// everything that counts in rows.
    pub(crate) wrap: WrapMap,
    find: FindState,
    find_query: Entity<TextInput>,
    find_replacement: Entity<TextInput>,
    vertical_bar: ScrollbarState,
    horizontal_bar: ScrollbarState,
    /// Gutter marks, at most one per line, sorted by line.
    marks: Vec<(usize, MarkKind)>,
    /// Whether the five keys of [`NavKey`] are handed to the host.
    intercept: bool,
    /// The palette this one editor draws in, when the host has pushed one.
    ///
    /// `None` — the default — reads [`rugpui::editor_theme`] instead, which is
    /// the application-wide choice and what nearly every editor wants. An
    /// override is for a host whose *documents* carry a palette of their own:
    /// a terminal session with a color scheme attached, a diff view that
    /// wants both sides in the same colors whatever the app is set to.
    palette: Option<EditorTheme>,
    /// The font this one editor is shaped and drawn in, when the host has
    /// pushed one.
    ///
    /// `None` — the default — takes the window's text style and line height,
    /// which is what an editor embedded in an ordinary layout wants. See
    /// [`EditorView::set_font`].
    font: Option<FontOverride>,
    /// How many columns apart the tab stops are. See [`EditorView::set_tab_width`].
    tab_width: usize,
    /// The gutter's run buttons, when the host runs statements. See
    /// [`EditorView::set_run_buttons`].
    run_buttons: Option<RunButtons>,
}

/// A font pushed into one editor, in place of the window's text style.
///
/// The line height is carried rather than derived, because the ratio a host
/// wants between a font size and a row is the host's: a terminal-shaped editor
/// wants its terminal's ratio, and a code editor beside a form wants the
/// window's. See [`EditorView::set_font`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FontOverride {
    /// The family and its weight, style and features.
    pub(crate) font: Font,
    /// The size the text is shaped at.
    pub(crate) size: Pixels,
    /// The distance between one row and the next.
    pub(crate) line_height: Pixels,
}

/// Registers the key bindings every [`EditorView`] relies on.
///
/// Call once during application start-up, after `rugpui::init`. Everything
/// is scoped to the `Editor` and `EditorFind` key contexts, so none of it
/// escapes into the rest of the window.
pub fn init(cx: &mut App) {
    let (modifier, word) = if cfg!(target_os = "macos") {
        ("cmd", "alt")
    } else {
        ("ctrl", "ctrl")
    };
    let editor = Some(KEY_CONTEXT);
    let find = Some(FIND_KEY_CONTEXT);

    let mut bindings = vec![
        KeyBinding::new("backspace", Backspace, editor),
        // With `Shift` still held from a capital, the key has to keep deleting:
        // left unbound, it reached the editor only by whatever the platform
        // made of the stray `\b` — on Windows nothing at all while a completion
        // popup was open over the buffer.
        KeyBinding::new("shift-backspace", Backspace, editor),
        KeyBinding::new("delete", Delete, editor),
        key_binding(&format!("{word}-backspace"), DeleteWordLeft, editor),
        key_binding(&format!("{word}-delete"), DeleteWordRight, editor),
        KeyBinding::new("left", Left, editor),
        KeyBinding::new("right", Right, editor),
        KeyBinding::new("up", Up, editor),
        KeyBinding::new("down", Down, editor),
        KeyBinding::new("shift-left", SelectLeft, editor),
        KeyBinding::new("shift-right", SelectRight, editor),
        KeyBinding::new("shift-up", SelectUp, editor),
        KeyBinding::new("shift-down", SelectDown, editor),
        key_binding(&format!("{word}-left"), WordLeft, editor),
        key_binding(&format!("{word}-right"), WordRight, editor),
        key_binding(&format!("{word}-shift-left"), SelectWordLeft, editor),
        key_binding(&format!("{word}-shift-right"), SelectWordRight, editor),
        KeyBinding::new("home", LineStart, editor),
        KeyBinding::new("end", LineEnd, editor),
        KeyBinding::new("shift-home", SelectLineStart, editor),
        KeyBinding::new("shift-end", SelectLineEnd, editor),
        key_binding(&format!("{modifier}-home"), DocumentStart, editor),
        key_binding(&format!("{modifier}-end"), DocumentEnd, editor),
        key_binding(
            &format!("{modifier}-shift-home"),
            SelectDocumentStart,
            editor,
        ),
        key_binding(&format!("{modifier}-shift-end"), SelectDocumentEnd, editor),
        KeyBinding::new("pageup", PageUp, editor),
        KeyBinding::new("pagedown", PageDown, editor),
        KeyBinding::new("shift-pageup", SelectPageUp, editor),
        KeyBinding::new("shift-pagedown", SelectPageDown, editor),
        KeyBinding::new("enter", Newline, editor),
        KeyBinding::new("tab", Indent, editor),
        KeyBinding::new("shift-tab", Outdent, editor),
        key_binding(&format!("{modifier}-/"), ToggleComment, editor),
        key_binding(&format!("{modifier}-a"), SelectAll, editor),
        key_binding(&format!("{modifier}-c"), Copy, editor),
        key_binding(&format!("{modifier}-x"), Cut, editor),
        key_binding(&format!("{modifier}-v"), Paste, editor),
        key_binding(&format!("{modifier}-z"), Undo, editor),
        key_binding(&format!("{modifier}-shift-z"), Redo, editor),
        key_binding(&format!("{modifier}-y"), Redo, editor),
        key_binding(&format!("{modifier}-enter"), RunStatement, editor),
        key_binding(&format!("{modifier}-shift-enter"), RunAll, editor),
        key_binding(&format!("{modifier}-alt-enter"), RunSelection, editor),
        // The find bar is opened from the buffer and driven from inside
        // itself, so these two are bound in both contexts.
        key_binding(&format!("{modifier}-f"), Find, editor),
        key_binding(&format!("{modifier}-h"), Replace, editor),
        key_binding(&format!("{modifier}-f"), Find, find),
        key_binding(&format!("{modifier}-h"), Replace, find),
        KeyBinding::new("f3", FindNext, editor),
        KeyBinding::new("shift-f3", FindPrev, editor),
        KeyBinding::new("f3", FindNext, find),
        KeyBinding::new("shift-f3", FindPrev, find),
        KeyBinding::new("escape", CloseFind, find),
        KeyBinding::new("escape", CloseFind, editor),
        key_binding(&format!("{modifier}-alt-enter"), ReplaceAll, find),
    ];

    if cfg!(target_os = "macos") {
        bindings.push(KeyBinding::new(
            "ctrl-cmd-space",
            ShowCharacterPalette,
            editor,
        ));
        // Find Next and Find Previous are `Cmd+G` and `Cmd+Shift+G` in every
        // Mac application with a find bar, and a Mac keyboard has no F3 that
        // does not first want `fn` held down. Beside F3 rather than instead of
        // it, so a keyboard that does have one keeps working, and in both
        // contexts for the same reason the F3 pair is: the bar is driven from
        // inside itself.
        bindings.extend([
            KeyBinding::new("cmd-g", FindNext, editor),
            KeyBinding::new("cmd-shift-g", FindPrev, editor),
            KeyBinding::new("cmd-g", FindNext, find),
            KeyBinding::new("cmd-shift-g", FindPrev, find),
        ]);
    }

    cx.bind_keys(bindings);
}

impl EditorView {
    /// An empty editor with no highlighter.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let buffer = Buffer::new("");
        let syntax = SyntaxCache::new(&buffer, None);
        Self {
            id: cx.entity_id(),
            focus_handle: cx.focus_handle(),
            buffer,
            syntax,
            history: History::new(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            goal_column: None,
            read_only: false,
            is_selecting: false,
            granularity: Granularity::Character,
            drag_anchor: 0..0,
            scroll: point(px(0.), px(0.)),
            layout: Layout::default(),
            wrap: WrapMap::new(),
            find: FindState::default(),
            find_query: cx.new(TextInput::new),
            find_replacement: cx.new(TextInput::new),
            vertical_bar: ScrollbarState::new(),
            horizontal_bar: ScrollbarState::new(),
            marks: Vec::new(),
            intercept: false,
            palette: None,
            font: None,
            tab_width: DEFAULT_TAB_WIDTH,
            run_buttons: None,
        }
    }

    /// Sets the highlighter, which decides what every color in the buffer is.
    pub fn highlighter(mut self, highlighter: Arc<dyn Highlighter>) -> Self {
        self.syntax.set_highlighter(Some(highlighter), &self.buffer);
        self
    }

    /// Draws a run button beside the first line of each statement. See
    /// [`EditorView::set_run_buttons`].
    #[must_use]
    pub fn run_buttons(mut self, buttons: RunButtons) -> Self {
        self.run_buttons = Some(buttons);
        self
    }

    /// Makes the editor refuse every change.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Breaks long lines at the width of the text area.
    ///
    /// Off by default, which is what a SQL pane wants: a statement is read
    /// against its own indentation and a line that moves as the pane is resized
    /// is harder to read, not easier. On, nothing scrolls sideways and no line
    /// ever leaves the viewport to the right — which is what a pane showing
    /// somebody else's log, or a document with no line structure to lose, wants
    /// instead. See [`EditorView::set_word_wrap`].
    pub fn word_wrap(mut self, wrap: bool) -> Self {
        self.wrap.set_on(wrap);
        self
    }

    /// Changes the highlighter and re-lexes the buffer.
    ///
    /// [`None`] is a plain-text document: no colors, no comment toggle, and
    /// no statement concept at all — plain text has no `;`-terminated
    /// statements to highlight or run.
    pub fn set_highlighter(
        &mut self,
        highlighter: Option<Arc<dyn Highlighter>>,
        cx: &mut Context<Self>,
    ) {
        self.syntax.set_highlighter(highlighter, &self.buffer);
        cx.notify();
    }

    /// The highlighter in force, if there is one.
    pub fn current_highlighter(&self) -> Option<&Arc<dyn Highlighter>> {
        self.syntax.highlighter()
    }

    /// Draws this one editor in `palette` from the next frame on.
    ///
    /// `None` puts it back on [`rugpui::editor_theme`], the application-wide
    /// palette, which is where it starts and where nearly every editor should
    /// stay: an override exists for a host whose *document* carries colors of
    /// its own — a terminal session with a scheme attached, say — and not as a
    /// way to style one pane differently from another for its own sake.
    ///
    /// Cheap to call on every frame, which is how such a host keeps up with a
    /// scheme that can change under it: an unchanged palette repaints nothing.
    pub fn set_palette(&mut self, palette: Option<EditorTheme>, cx: &mut Context<Self>) {
        if self.palette == palette {
            return;
        }
        self.palette = palette;
        cx.notify();
    }

    /// The palette this editor draws in: its own, or the application's.
    ///
    /// A clone rather than a borrow, because the application-wide answer is
    /// itself a clone out of a gpui global and there is nothing to borrow from.
    pub fn palette(&self, cx: &App) -> EditorTheme {
        self.palette.clone().unwrap_or_else(|| editor_theme(cx))
    }

    /// Shapes and draws the text surface in `font` at `size`, with `line_height`
    /// between one row and the next, from the next frame on.
    ///
    /// Until a host calls this the editor takes the window's text style and
    /// line height, which is what an editor laid out among ordinary widgets
    /// wants. A host that owns the font — one whose editor has to match a
    /// terminal beside it, or whose font is a setting of its own — pushes it in
    /// here instead, and [`EditorView::clear_font`] hands the question back to
    /// the window.
    ///
    /// The row pitch is a parameter rather than a ratio applied to `size`,
    /// because the ratio is the host's to choose and there is no answer this
    /// crate could pick that would be right for both a code pane and a
    /// terminal-shaped one.
    ///
    /// Cheap to call on every frame, on the same terms as
    /// [`EditorView::set_palette`]: an unchanged font repaints nothing.
    pub fn set_font(
        &mut self,
        font: Font,
        size: Pixels,
        line_height: Pixels,
        cx: &mut Context<Self>,
    ) {
        let pushed = FontOverride {
            font,
            size,
            line_height,
        };
        if self.font.as_ref() == Some(&pushed) {
            return;
        }
        self.font = Some(pushed);
        cx.notify();
    }

    /// Puts the editor back on the window's text style and line height.
    pub fn clear_font(&mut self, cx: &mut Context<Self>) {
        if self.font.is_none() {
            return;
        }
        self.font = None;
        cx.notify();
    }

    /// The font pushed in by the host, if there is one.
    pub(crate) fn font_override(&self) -> Option<&FontOverride> {
        self.font.as_ref()
    }

    /// The text the find and replace fields show while they are empty.
    ///
    /// Empty by default, since this crate holds no strings a translator could
    /// reach: the find bar is drawn out of `rugpui`'s own widgets and the words
    /// on it belong to the host, exactly as [`rugpui::TextInput`]'s own
    /// placeholder does. Callable again whenever the application's language
    /// changes, since the fields outlive the locale they were built under.
    pub fn find_labels(
        &mut self,
        find: impl Into<SharedString>,
        replace: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let (find, replace) = (find.into(), replace.into());
        self.find_query
            .update(cx, |input, cx| input.set_placeholder(find, cx));
        self.find_replacement
            .update(cx, |input, cx| input.set_placeholder(replace, cx));
        cx.notify();
    }

    /// Gives the find and replace fields a right-click menu of the four
    /// clipboard commands.
    ///
    /// `labels` is asked for its wording every time a menu is opened rather
    /// than once here, so an application that changes language while a window
    /// is open shows the new words on the next click. A find bar that is never
    /// given one has no menu, which is the default and the same rule
    /// [`rugpui::TextInput::context_menu`] follows.
    pub fn input_menu(
        &mut self,
        labels: impl Fn(&App) -> InputMenuLabels + 'static,
        cx: &mut Context<Self>,
    ) {
        let labels: Rc<dyn Fn(&App) -> InputMenuLabels> = Rc::new(labels);
        for input in [&self.find_query, &self.find_replacement] {
            let labels = labels.clone();
            input.update(cx, |input, cx| {
                input.set_context_menu(move |cx| labels(cx), cx);
            });
        }
        cx.notify();
    }

    /// The find bar's two fields.
    ///
    /// For the tests that check what [`EditorView::find_labels`] and
    /// [`EditorView::input_menu`] pushed in actually arrived; the fields
    /// themselves are the editor's own and no host has any business holding
    /// one.
    #[cfg(test)]
    pub(crate) fn find_inputs(&self) -> (Entity<TextInput>, Entity<TextInput>) {
        (self.find_query.clone(), self.find_replacement.clone())
    }

    /// Makes the editor refuse every change, or stop refusing them.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.read_only = read_only;
        cx.notify();
    }

    /// Whether the editor is refusing changes.
    pub const fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Breaks long lines at the width of the text area, or stops breaking them.
    ///
    /// A wrapped line takes as many *rows* as it needs, and rows are what the
    /// editor then counts in: `Up` and `Down` step one row rather than one
    /// line, `Home` and `End` go to the ends of the row the caret is on, a page
    /// is a screenful of rows, and the horizontal scrollbar goes away because
    /// there is nothing left to scroll to.
    ///
    /// Turning it on measures every line once, at the next frame; after that an
    /// edit re-measures the lines it touched and no others.
    pub fn set_word_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        if self.wrap.is_on() == wrap {
            return;
        }
        self.wrap.set_on(wrap);
        // Nothing is off to the right any more, and the widest line seen so far
        // is no longer what the horizontal extent is made of.
        self.scroll.x = px(0.);
        self.layout.content_width = px(0.);
        // The buffer is a different number of rows tall than it was a moment
        // ago, and a scroll offset from the old one can be past the end of the
        // new one.
        self.scroll.y = self.scroll.y.clamp(px(0.), self.scrollable().y);
        cx.notify();
    }

    /// Whether long lines are broken at the width of the text area.
    ///
    /// Named for the `is_` convention the other flags here follow, because the
    /// builder form above already has the plain name.
    pub const fn is_word_wrap(&self) -> bool {
        self.wrap.is_on()
    }

    /// Draws a tab as reaching the next stop of every `width` columns.
    ///
    /// [`DEFAULT_TAB_WIDTH`] until a host says otherwise, and held to
    /// `1..=`[`tabs::MAX_TAB_WIDTH`]. Only the drawing changes: the buffer keeps
    /// its tabs, a caret still steps over one in one press, and a save writes
    /// them back as they were. What follows the width is everything measured
    /// against the drawn text — where a click lands, where a row breaks, and
    /// which column `Up` and `Down` aim for.
    pub fn set_tab_width(&mut self, width: usize, cx: &mut Context<Self>) {
        let width = tabs::clamp_width(width);
        if self.tab_width == width {
            return;
        }
        self.tab_width = width;
        // Every line with a tab in it is a different width, and breaks
        // somewhere else.
        self.wrap.invalidate();
        self.layout.content_width = px(0.);
        self.goal_column = None;
        cx.notify();
    }

    /// How many columns apart the tab stops are.
    pub const fn tab_width(&self) -> usize {
        self.tab_width
    }

    /// The whole buffer, as a `String`.
    pub fn text(&self) -> String {
        self.buffer.text()
    }

    /// Replaces the whole buffer, clearing the history and the dirty flag.
    ///
    /// This is "a file was opened", not "something was pasted": undo does not
    /// cross it, and the editor is clean afterwards.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer = Buffer::new(text);
        self.syntax.reset(&self.buffer);
        self.wrap.invalidate();
        self.history.clear();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_column = None;
        self.scroll = point(px(0.), px(0.));
        if self.find.open {
            self.refresh_matches(cx);
        } else {
            self.find.matches.clear();
        }
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    /// Whether the buffer differs from what it was when it was set or last
    /// marked clean.
    ///
    /// A question about where the history stands rather than about whether
    /// anything was typed since: undoing back to the saved text reads clean
    /// again, and undoing or redoing away from it reads dirty. A running IME
    /// composition counts as a change — its preview is in the buffer — until
    /// it is recorded or canceled. See [`History::mark_clean`].
    pub fn is_dirty(&self) -> bool {
        self.history.in_composition() || !self.history.is_clean()
    }

    /// Caps how much undo history the editor keeps, by steps and by bytes of
    /// text; the oldest steps are dropped first. [`HistoryLimits::DEFAULT`]
    /// unless changed, and a lower limit applies at once to what is already
    /// kept. Undoing everything after a drop lands on the oldest state still
    /// kept, which a save older than that can no longer be — so the editor
    /// reads dirty there.
    pub fn set_history_limits(&mut self, limits: HistoryLimits) {
        self.history.set_limits(limits);
    }

    /// Marks the buffer clean, for a host that has just saved it.
    ///
    /// The point it marks is a point in the history, so undo and redo can
    /// come back to it; typing on after it starts a new undo step rather than
    /// joining the one the save landed in.
    pub fn mark_clean(&mut self, cx: &mut Context<Self>) {
        self.history.mark_clean();
        cx.notify();
    }

    // --- run buttons --------------------------------------------------------

    /// Draws a run button in the gutter beside the first line of each
    /// statement, to the right of its line number, or takes them away with
    /// [`None`].
    ///
    /// Pressing one emits [`EditorEvent::RunStatement`] for that statement —
    /// the event the [`RunStatement`] action emits for the statement under
    /// the caret, so the host runs it down the same path, its confirmations
    /// and its refusals included. The caret stays where it was. A line where
    /// two statements start gets one button, for the first of them.
    ///
    /// Only drawn while the highlighter's language has statements
    /// ([`Highlighter::statements`]); the statements are the ones
    /// [`syntax::statement_at`] cuts.
    pub fn set_run_buttons(&mut self, buttons: Option<RunButtons>, cx: &mut Context<Self>) {
        self.run_buttons = buttons;
        cx.notify();
    }

    /// The run buttons the gutter draws, when it draws any.
    pub(crate) fn run_buttons_in_force(&self) -> Option<&RunButtons> {
        let statements = self
            .syntax
            .highlighter()
            .is_some_and(|highlighter| highlighter.statements());
        self.run_buttons.as_ref().filter(|_| statements)
    }

    /// Whether the gutter draws run buttons.
    pub fn has_run_buttons(&self) -> bool {
        self.run_buttons_in_force().is_some()
    }

    /// The statements whose first line is one of `lines`, as `(line,
    /// statement)` and at most one per line: what the gutter puts a run
    /// button beside.
    pub fn statement_heads(&self, lines: Range<usize>) -> Vec<(usize, StatementSpan)> {
        if lines.is_empty() || self.syntax.highlighter().is_none_or(|h| !h.statements()) {
            return Vec::new();
        }
        let last = (lines.end - 1).min(self.buffer.line_count().saturating_sub(1));
        let start = self.buffer.line_start(lines.start.min(last));
        let end = self.buffer.line_start(last) + self.buffer.line_text(last).len();
        let mut heads: Vec<(usize, StatementSpan)> = Vec::new();
        for span in syntax::statements_starting_in(&self.buffer, &self.syntax, start..end) {
            let line = self.buffer.line_of(span.start);
            if heads.last().is_none_or(|(previous, _)| *previous != line) {
                heads.push((line, span));
            }
        }
        heads
    }

    /// What a run button does: take the focus, as a click in the editor
    /// would, and ask the host to run `span`.
    pub(crate) fn press_run_button(
        &mut self,
        span: StatementSpan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        cx.emit(EditorEvent::RunStatement { span });
    }

    // --- gutter marks -------------------------------------------------------

    /// Replaces the gutter marks.
    ///
    /// One mark per line at most: a line that is both an error and a warning
    /// wears the error, because the parse failure is what has to be fixed
    /// first. Lines past the end of the buffer are kept rather than dropped —
    /// a diagnostic arrives from a background task, and the buffer it was
    /// computed against may already have been shortened — and simply never
    /// drawn.
    pub fn set_marks(&mut self, marks: Vec<(usize, MarkKind)>, cx: &mut Context<Self>) {
        let mut marks = marks;
        marks.sort_by(|left, right| left.0.cmp(&right.0).then(right.1.cmp(&left.1)));
        marks.dedup_by_key(|(line, _)| *line);
        self.marks = marks;
        cx.notify();
    }

    /// The gutter marks in force, sorted by line.
    pub fn marks(&self) -> &[(usize, MarkKind)] {
        &self.marks
    }

    /// The mark on `line`, if it has one.
    pub(crate) fn mark_on(&self, line: usize) -> Option<MarkKind> {
        self.marks
            .binary_search_by_key(&line, |(at, _)| *at)
            .ok()
            .map(|index| self.marks[index].1)
    }

    // --- key interception ---------------------------------------------------

    /// Hands `Up`, `Down`, `Enter`, `Tab` and `Escape` to the host as
    /// [`EditorEvent::Intercepted`] instead of acting on them.
    ///
    /// For a completion popup, and for nothing else: those five keys are bound
    /// on the editor's own key context, which is the innermost node of the
    /// dispatch path while the buffer has the keyboard, so no element the host
    /// wraps around the editor can take them first.
    pub fn set_intercept(&mut self, intercept: bool) {
        self.intercept = intercept;
    }

    /// Whether the five keys are being handed over.
    pub const fn intercepts(&self) -> bool {
        self.intercept
    }

    /// Emits `key` when the host asked for it, and says so.
    fn intercepted(&mut self, key: NavKey, cx: &mut Context<Self>) -> bool {
        if !self.intercept {
            return false;
        }
        cx.emit(EditorEvent::Intercepted(key));
        true
    }

    /// The selected byte range. Empty when there is only a caret.
    pub fn selection(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// Whether anything is selected, as opposed to there being only a caret.
    ///
    /// What tells a host menu whether "copy", "cut" and "run selection" are
    /// worth offering.
    pub fn has_selection(&self) -> bool {
        !self.selected_range.is_empty()
    }

    /// Whether there is a change to take back.
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Whether there is a change to put back.
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// The caret's byte offset.
    pub fn caret(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// The caret's place in the document the way a person counts it: the line
    /// and the column, both from one.
    ///
    /// The column is counted in *graphemes*, not bytes, which is the only
    /// count that answers "how far along the line is the caret" — the same
    /// measure a vertical move aims for, so the number in a status bar agrees
    /// with where <kbd>↑</kbd> puts the caret. A byte column would say 7 in the
    /// middle of a Korean word and 3 for the same place in an English one.
    ///
    /// One-based here rather than at the caller, because there is only one
    /// reason to ask — to show it — and every caller would add the same one.
    /// [`EditorEvent::SelectionChanged`] is what tells a host to ask again.
    pub fn caret_position(&self) -> (usize, usize) {
        let caret = self.caret();
        (
            self.buffer.line_of(caret) + 1,
            self.buffer.grapheme_column(caret) + 1,
        )
    }

    /// How many lines the buffer holds.
    ///
    /// A buffer ending in a newline counts the empty line after it, which is
    /// the line the caret can be put on and so the line a reader counts.
    pub fn line_count(&self) -> usize {
        self.buffer.line_count()
    }

    /// Moves the caret to `offset`, collapsing the selection.
    pub fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = self.clamp(offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.after_move(cx);
    }

    /// Selects `range`, leaving the caret at its end.
    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let start = self.clamp(range.start);
        let end = self.clamp(range.end);
        self.selected_range = start.min(end)..start.max(end);
        self.selection_reversed = false;
        self.after_move(cx);
    }

    // --- internals -----------------------------------------------------------

    /// `offset`, brought inside the buffer and onto a character boundary.
    fn clamp(&self, offset: usize) -> usize {
        let offset = offset.min(self.buffer.len());
        let rope = self.buffer.rope();
        rope.char_to_byte(rope.byte_to_char(offset))
    }

    /// The current selection, in the form the history keeps.
    fn selection_state(&self) -> SelectionState {
        SelectionState {
            range: self.selected_range.clone(),
            reversed: self.selection_reversed,
        }
    }

    /// Restores a selection the history handed back.
    fn set_selection_state(&mut self, state: &SelectionState) {
        self.selected_range = self.clamp(state.range.start)..self.clamp(state.range.end);
        self.selection_reversed = state.reversed;
    }

    /// What every caret movement ends with: the undo group closes, the goal
    /// column is forgotten and the caret is brought on screen.
    fn after_move(&mut self, cx: &mut Context<Self>) {
        self.history.break_group();
        self.goal_column = None;
        self.scroll_to_caret();
        cx.emit(EditorEvent::SelectionChanged);
        cx.notify();
    }

    /// Extends the selection to `offset`, keeping the anchor where it is.
    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = self.clamp(offset);
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.history.break_group();
        self.scroll_to_caret();
        cx.emit(EditorEvent::SelectionChanged);
        cx.notify();
    }

    /// Applies a replacement to the buffer and the syntax cache, and nothing
    /// else: no history, no selection, no notification.
    ///
    /// The one place the buffer is mutated. Everything above it is arranged so
    /// that this is called with a range that is already clamped and already on
    /// character boundaries.
    fn splice(&mut self, range: Range<usize>, text: &str) {
        let first = self.buffer.line_of(range.start);
        let removed = self.buffer.line_of(range.end) - first;
        let added = text.bytes().filter(|byte| *byte == b'\n').count();
        self.buffer.replace(range, text);
        self.syntax.edited(&self.buffer, first, removed, added);
        self.wrap.edited(first, removed, added);
    }

    /// Replaces `range` with `text`, records it, and leaves the caret after it.
    fn edit(&mut self, range: Range<usize>, text: &str, kind: EditKind, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        self.finish_composition();
        let range = self.clamp(range.start)..self.clamp(range.end);
        let before = self.selection_state();
        let removed = self.buffer.slice(range.clone());
        self.splice(range.clone(), text);

        let caret = range.start + text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_column = None;

        self.history.push(
            Edit {
                start: range.start,
                removed,
                inserted: text.to_owned(),
            },
            kind,
            before,
            self.selection_state(),
        );
        self.changed(cx);
    }

    /// What every buffer change ends with.
    ///
    /// The matches are byte ranges into the text they were found in, so a
    /// change re-runs the search rather than leave them pointing at whatever
    /// moved under them — a stale range is a wrong replacement at best and a
    /// slice off the end of the buffer at worst. The search is the same full
    /// scan a change of query costs, paid only while there are matches to keep
    /// or a bar to show them in.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.find.open || !self.find.matches.is_empty() {
            self.refresh_matches(cx);
        }
        self.scroll_to_caret();
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    /// Applies several edits as one undo step.
    ///
    /// `edits` are applied in the order given and each one's offsets have to be
    /// valid at the moment it is applied; building them from the bottom of the
    /// buffer upwards is what makes that true without any bookkeeping.
    fn transact(&mut self, edits: Vec<Edit>, after: Range<usize>, cx: &mut Context<Self>) {
        self.transact_selecting(
            edits,
            SelectionState {
                range: after,
                reversed: false,
            },
            cx,
        );
    }

    /// [`Self::transact`], leaving the selection `after` describes, caret end
    /// and all.
    fn transact_selecting(
        &mut self,
        edits: Vec<Edit>,
        after: SelectionState,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || edits.is_empty() {
            return;
        }
        self.finish_composition();
        let before = self.selection_state();
        for edit in &edits {
            self.splice(edit.old_range(), &edit.inserted);
        }
        self.selected_range = self.clamp(after.range.start)..self.clamp(after.range.end);
        self.selection_reversed = after.reversed && !self.selected_range.is_empty();
        self.marked_range = None;
        self.goal_column = None;
        self.history
            .push_transaction(edits, before, self.selection_state());
        self.changed(cx);
    }

    /// Ends a running IME composition with the marked text as it stands.
    ///
    /// The preview is already in the buffer, so ending a composition any way
    /// but the platform's commit — [`EntityInputHandler::unmark_text`], or an
    /// edit, undo or redo arriving in the middle of one — has to record it, or
    /// the buffer and the history disagree by the length of the syllable and
    /// the next undo splices at the wrong offsets.
    fn finish_composition(&mut self) {
        let marked = self.marked_range.take();
        if !self.history.in_composition() {
            return;
        }
        let inserted = marked
            .map(|range| {
                self.buffer
                    .slice(self.clamp(range.start)..self.clamp(range.end))
            })
            .unwrap_or_default();
        self.history
            .end_composition(inserted, self.selection_state());
    }

    /// Deletes the selection, or `fallback` when there is none.
    fn delete_with(&mut self, fallback: Range<usize>, kind: EditKind, cx: &mut Context<Self>) {
        let range = if self.selected_range.is_empty() {
            fallback
        } else {
            self.selected_range.clone()
        };
        if range.start == range.end {
            return;
        }
        self.edit(range, "", kind, cx);
    }

    // --- scrolling -----------------------------------------------------------

    /// The scroll offset, in pixels.
    pub(crate) const fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll
    }

    /// Position within one axis's scrollable range, from zero to one.
    pub fn scroll_progress(&self, axis: ScrollbarAxis) -> f32 {
        let limit = self.scrollable();
        let (offset, extent) = match axis {
            ScrollbarAxis::Vertical => (self.scroll.y, limit.y),
            ScrollbarAxis::Horizontal => (self.scroll.x, limit.x),
        };
        if extent <= px(0.) {
            0.
        } else {
            (f32::from(offset) / f32::from(extent)).clamp(0., 1.)
        }
    }

    /// Scrolls a linked view without moving its caret or emitting a scroll event.
    pub fn set_scroll_progress(
        &mut self,
        axis: ScrollbarAxis,
        progress: f32,
        cx: &mut Context<Self>,
    ) {
        if !progress.is_finite() {
            return;
        }
        let limit = self.scrollable();
        let (offset, extent) = match axis {
            ScrollbarAxis::Vertical => (&mut self.scroll.y, limit.y),
            ScrollbarAxis::Horizontal => (&mut self.scroll.x, limit.x),
        };
        let next = extent * progress.clamp(0., 1.);
        if *offset != next {
            *offset = next;
            self.wake_bars(cx);
            cx.notify();
        }
    }

    fn emit_scroll_changes(&self, before: Point<Pixels>, cx: &mut Context<Self>) {
        for (axis, changed) in [
            (ScrollbarAxis::Vertical, before.y != self.scroll.y),
            (ScrollbarAxis::Horizontal, before.x != self.scroll.x),
        ] {
            if changed {
                cx.emit(EditorScrollEvent {
                    axis,
                    progress: self.scroll_progress(axis),
                });
            }
        }
    }

    /// How far the content extends past the viewport, in pixels, per axis.
    fn scrollable(&self) -> Point<Pixels> {
        let Some(bounds) = self.layout.bounds else {
            return point(px(0.), px(0.));
        };
        let height = self.layout.line_height * (self.total_rows() as f32);
        // Nothing is off to the right of a wrapped buffer, by construction, so
        // there is no horizontal range at all — which is also what takes the
        // horizontal scrollbar down, since it renders only when there is one.
        let horizontal = if self.wrap.is_on() {
            px(0.)
        } else {
            (self.layout.content_width + self.layout.gutter + px(32.) - bounds.size.width)
                .max(px(0.))
        };
        point(horizontal, (height - bounds.size.height).max(px(0.)))
    }

    /// Sets the scroll offset, clamped to the content.
    fn scroll_by(&mut self, delta: Point<Pixels>) {
        let limit = self.scrollable();
        self.scroll = point(
            (self.scroll.x + delta.x).clamp(px(0.), limit.x),
            (self.scroll.y + delta.y).clamp(px(0.), limit.y),
        );
    }

    /// Brings the caret into view, moving as little as possible.
    fn scroll_to_caret(&mut self) {
        let Some(bounds) = self.layout.bounds else {
            return;
        };
        let line_height = self.layout.line_height;
        if line_height <= px(0.) {
            return;
        }
        let top = line_height * (self.row_of(self.caret()) as f32);
        let bottom = top + line_height;
        if top < self.scroll.y {
            self.scroll.y = top;
        } else if bottom > self.scroll.y + bounds.size.height {
            self.scroll.y = bottom - bounds.size.height;
        }
        self.scroll.y = self.scroll.y.clamp(px(0.), self.scrollable().y);

        if self.wrap.is_on() {
            return;
        }
        // Horizontally, only when the caret's column is already shaped: at
        // startup nothing is, and guessing would jump the view.
        if let Some(drawn) = self.layout.drawn(self.buffer.line_of(self.caret())) {
            let (_, column) = self.buffer.point_of(self.caret());
            let x = drawn.x_for(column);
            let width = bounds.size.width - self.layout.gutter;
            if x < self.scroll.x {
                self.scroll.x = x;
            } else if x > self.scroll.x + width - px(8.) {
                self.scroll.x = x - width + px(8.);
            }
            self.scroll.x = self.scroll.x.clamp(px(0.), self.scrollable().x);
        }
    }

    // --- rows ----------------------------------------------------------------

    /// How many rows the whole buffer takes.
    ///
    /// The same as the line count with word wrap off, and the scroll extent
    /// either way.
    fn total_rows(&self) -> usize {
        self.wrap.total_rows(self.buffer.line_count())
    }

    /// The line `offset` is on, and which of that line's rows it is on.
    fn line_row_of(&self, offset: usize) -> (usize, usize) {
        let (line, column) = self.buffer.point_of(offset);
        (line, self.wrap.row_of_column(line, column))
    }

    /// The row `offset` is on, counting from the top of the buffer.
    pub(crate) fn row_of(&self, offset: usize) -> usize {
        let (line, sub) = self.line_row_of(offset);
        self.wrap.first_row(line) + sub
    }

    /// The byte range row `sub` of `line` covers.
    pub(crate) fn row_span(&self, line: usize, sub: usize) -> Range<usize> {
        let start = self.buffer.line_start(line);
        let range = self
            .wrap
            .row_range(line, sub, self.buffer.line_end(line) - start);
        start + range.start..start + range.end
    }

    /// Where a caret goes when it is sent to the end of row `sub` of `line`.
    ///
    /// The end of the line for the last row of it. For a row that was broken,
    /// the last character *on* the row — the space the break was taken at
    /// belongs to the row above it, and a caret parked past it would be drawn
    /// at the head of the row below, which is not where `End` was asked to put
    /// it.
    fn row_end(&self, line: usize, sub: usize) -> usize {
        let span = self.row_span(line, sub);
        if span.end >= self.buffer.line_end(line) {
            return span.end;
        }
        let text = self.buffer.slice(span.clone());
        span.start + text.trim_end_matches([' ', '\t']).len()
    }

    /// The column `offset` is drawn at on its line: every character by the
    /// cells it takes, a tab to the next tab stop. See [`crate::tabs`].
    fn line_column(&self, offset: usize) -> usize {
        let start = self.buffer.line_start(self.buffer.line_of(offset));
        tabs::columns_after(&self.buffer.slice(start..offset), 0, self.tab_width)
    }

    /// The number of columns between the start of `offset`'s row and
    /// `offset` — the column a vertical move aims for.
    fn row_column(&self, offset: usize) -> usize {
        let (line, sub) = self.line_row_of(offset);
        self.line_column(offset) - self.line_column(self.row_span(line, sub).start)
    }

    /// The offset `column` columns into row `sub` of `line`, clamped to the
    /// end of it.
    ///
    /// A column that falls inside a character wider than one — a tab, a Hangul
    /// syllable — goes to whichever side of it is nearer, ties to the far side.
    fn row_offset_at(&self, line: usize, sub: usize, column: usize) -> usize {
        let span = self.row_span(line, sub);
        let mut at = span.start;
        let mut reached = self.line_column(at);
        let target = reached + column;
        while at < span.end && reached < target {
            let next = self.buffer.next_grapheme(at).min(span.end);
            let after = tabs::columns_after(&self.buffer.slice(at..next), reached, self.tab_width);
            if after > target && target - reached < after - target {
                return at;
            }
            at = next;
            reached = after;
        }
        at.min(span.end)
    }

    // --- hit testing ---------------------------------------------------------

    /// The byte offset under `position`, in window coordinates.
    pub(crate) fn offset_for_position(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.layout.bounds else {
            return 0;
        };
        let line_height = self.layout.line_height;
        if line_height <= px(0.) {
            return 0;
        }
        let relative_y = position.y - bounds.top() + self.scroll.y;
        let row = if relative_y < px(0.) {
            0
        } else {
            ((relative_y / line_height) as usize).min(self.total_rows() - 1)
        };
        let (line, sub) = self.wrap.row_at(row);
        let line = line.min(self.buffer.line_count() - 1);
        let sub = sub.min(self.wrap.rows_in(line) - 1);
        let span = self.row_span(line, sub);
        let x = position.x - bounds.left() - self.layout.gutter + self.scroll.x;
        match self.layout.drawn(line) {
            // Off the left edge is the head of the row, never a negative index
            // into it.
            Some(drawn) if x > px(0.) => {
                let start = self.buffer.line_start(line);
                let index = start + drawn.column_for_x(x + drawn.row_x(sub, span.start - start));
                index.clamp(span.start, self.row_end(line, sub))
            }
            Some(_) | None => span.start,
        }
    }

    // --- commands ------------------------------------------------------------

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let to = self.buffer.prev_grapheme(self.caret());
            self.move_to(to, cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let to = self.buffer.next_grapheme(self.caret());
            self.move_to(to, cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.prev_grapheme(self.caret());
        self.select_to(to, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.next_grapheme(self.caret());
        self.select_to(to, cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.prev_word(self.caret());
        self.move_to(to, cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.next_word(self.caret());
        self.move_to(to, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.prev_word(self.caret());
        self.select_to(to, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.buffer.next_word(self.caret());
        self.select_to(to, cx);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.intercepted(NavKey::Up, cx) {
            return;
        }
        self.move_vertically(-1, false, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.intercepted(NavKey::Down, cx) {
            return;
        }
        self.move_vertically(1, false, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(1, true, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        let page = self.layout.visible_lines() as isize;
        self.move_vertically(-page, false, cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        let page = self.layout.visible_lines() as isize;
        self.move_vertically(page, false, cx);
    }

    fn select_page_up(&mut self, _: &SelectPageUp, _: &mut Window, cx: &mut Context<Self>) {
        let page = self.layout.visible_lines() as isize;
        self.move_vertically(-page, true, cx);
    }

    fn select_page_down(&mut self, _: &SelectPageDown, _: &mut Window, cx: &mut Context<Self>) {
        let page = self.layout.visible_lines() as isize;
        self.move_vertically(page, true, cx);
    }

    /// Moves the caret `rows` rows, keeping the goal column.
    ///
    /// A row is a line while nothing is wrapped, and one of the rows a wrapped
    /// line was broken into once something is: `Down` inside a long line walks
    /// through it rather than over it.
    ///
    /// The column is counted in cells from the head of the row rather than in
    /// pixels — a character by the cells a monospaced font draws it across, a
    /// tab to the next tab stop. In a proportional font that is not where the
    /// caret looked to be; in the monospaced font a code editor is read in, it
    /// is exactly where it looked to be, and it is the only definition that
    /// survives being asked in a headless test.
    fn move_vertically(&mut self, rows: isize, extend: bool, cx: &mut Context<Self>) {
        let caret = self.caret();
        let column = self.goal_column.unwrap_or_else(|| self.row_column(caret));
        let row = self.row_of(caret) as isize;
        let target = (row + rows).clamp(0, self.total_rows() as isize - 1) as usize;
        let (line, sub) = self.wrap.row_at(target);
        // Clamped, because the map can be a frame behind the buffer: a line
        // past the end of it, or a row past the end of that line, is the row
        // nearest to what was asked for.
        let line = line.min(self.buffer.line_count() - 1);
        let offset = self.row_offset_at(line, sub.min(self.wrap.rows_in(line) - 1), column);

        if extend {
            self.select_to(offset, cx);
        } else {
            let offset = self.clamp(offset);
            self.selected_range = offset..offset;
            self.selection_reversed = false;
            self.history.break_group();
            self.scroll_to_caret();
            cx.emit(EditorEvent::SelectionChanged);
            cx.notify();
        }
        // Set after the move, because both branches above clear it.
        self.goal_column = Some(column);
    }

    fn line_start(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.smart_line_start();
        self.move_to(to, cx);
    }

    fn line_end(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let (line, sub) = self.line_row_of(self.caret());
        let to = self.row_end(line, sub);
        self.move_to(to, cx);
    }

    fn select_line_start(&mut self, _: &SelectLineStart, _: &mut Window, cx: &mut Context<Self>) {
        let to = self.smart_line_start();
        self.select_to(to, cx);
    }

    fn select_line_end(&mut self, _: &SelectLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let (line, sub) = self.line_row_of(self.caret());
        let to = self.row_end(line, sub);
        self.select_to(to, cx);
    }

    /// The first non-blank of the caret's line, or its head when the caret is
    /// already there.
    ///
    /// On a row a wrap put there, the head of that row instead: there is no
    /// indentation partway down a broken line to be clever about.
    fn smart_line_start(&self) -> usize {
        let (line, sub) = self.line_row_of(self.caret());
        if sub > 0 {
            return self.row_span(line, sub).start;
        }
        let start = self.buffer.line_start(line);
        let text = self.buffer.line_text(line);
        let indent = text.len() - text.trim_start_matches([' ', '\t']).len();
        if self.caret() == start + indent {
            start
        } else {
            start + indent
        }
    }

    fn document_start(&mut self, _: &DocumentStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn document_end(&mut self, _: &DocumentEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.len(), cx);
    }

    fn select_document_start(
        &mut self,
        _: &SelectDocumentStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, cx);
    }

    fn select_document_end(
        &mut self,
        _: &SelectDocumentEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.buffer.len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.buffer.len();
        self.selection_reversed = false;
        self.after_move(cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let caret = self.caret();
        let from = self.buffer.prev_grapheme(caret);
        self.delete_with(from..caret, EditKind::DeleteBack, cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let caret = self.caret();
        let to = self.buffer.next_grapheme(caret);
        self.delete_with(caret..to, EditKind::DeleteForward, cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let caret = self.caret();
        let from = self.buffer.prev_word(caret);
        self.delete_with(from..caret, EditKind::Other, cx);
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let caret = self.caret();
        let to = self.buffer.next_word(caret);
        self.delete_with(caret..to, EditKind::Other, cx);
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if self.intercepted(NavKey::Enter, cx) {
            return;
        }
        // Auto-indent: the new line starts with whatever the current one starts
        // with, so a `select` list stays lined up without anyone pressing
        // space.
        let line = self.buffer.line_of(self.selected_range.start);
        let text = self.buffer.line_text(line);
        let indent: String = text
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();
        let mut inserted = String::with_capacity(indent.len() + 1);
        inserted.push('\n');
        inserted.push_str(&indent);
        let range = self.selected_range.clone();
        self.edit(range, &inserted, EditKind::Typing, cx);
    }

    fn indent(&mut self, _: &Indent, _: &mut Window, cx: &mut Context<Self>) {
        if self.intercepted(NavKey::Tab, cx) {
            return;
        }
        let (first, last) = syntax::line_span(&self.buffer, &self.selected_range);
        if first == last && self.selected_range.is_empty() {
            // A caret on one line: `Tab` is a character, not a command.
            let range = self.selected_range.clone();
            self.edit(range, INDENT, EditKind::Other, cx);
            return;
        }

        // Bottom upwards, so that every edit's offsets are the ones the buffer
        // has when it is applied.
        let mut edits = Vec::new();
        for line in (first..=last).rev() {
            let at = self.buffer.line_start(line);
            edits.push(Edit {
                start: at,
                removed: String::new(),
                inserted: INDENT.to_owned(),
            });
        }
        let grown = INDENT.len() * (last - first + 1);
        let after = self.selected_range.start + INDENT.len()..self.selected_range.end + grown;
        self.transact(edits, after, cx);
    }

    fn outdent(&mut self, _: &Outdent, _: &mut Window, cx: &mut Context<Self>) {
        let (first, last) = syntax::line_span(&self.buffer, &self.selected_range);
        let mut edits = Vec::new();
        let mut removed_before_start = 0;
        let mut removed_total = 0;
        for line in (first..=last).rev() {
            let start = self.buffer.line_start(line);
            let text = self.buffer.line_text(line);
            let width = outdent_width(&text);
            if width == 0 {
                continue;
            }
            edits.push(Edit {
                start,
                removed: text[..width].to_owned(),
                inserted: String::new(),
            });
            removed_total += width;
            if start < self.selected_range.start {
                removed_before_start = width;
            }
        }
        let start = self
            .selected_range
            .start
            .saturating_sub(removed_before_start);
        let after = start
            ..self
                .selected_range
                .end
                .saturating_sub(removed_total)
                .max(start);
        self.transact(edits, after, cx);
    }

    fn toggle_comment(&mut self, _: &ToggleComment, _: &mut Window, cx: &mut Context<Self>) {
        // A language with no line comment -- the template language is one --
        // has nothing for this command to write, and it does nothing rather
        // than guessing at the output language's comment.
        let Some(prefix) = self.syntax.line_comment() else {
            return;
        };
        let (first, last) = syntax::line_span(&self.buffer, &self.selected_range);

        let lines: Vec<(usize, String)> = (first..=last)
            .map(|line| (line, self.buffer.line_text(line).into_owned()))
            .filter(|(_, text)| !text.trim().is_empty())
            .collect();
        if lines.is_empty() {
            return;
        }

        // Uncomment only when every line is already commented; otherwise the
        // press comments the block, which is what a mixed selection means.
        let all_commented = lines
            .iter()
            .all(|(_, text)| text.trim_start().starts_with(prefix));
        let column = lines
            .iter()
            .map(|(_, text)| text.len() - text.trim_start().len())
            .min()
            .unwrap_or(0);

        let mut edits = Vec::new();
        for (line, text) in lines.iter().rev() {
            let start = self.buffer.line_start(*line);
            if all_commented {
                let indent = text.len() - text.trim_start().len();
                let mut width = prefix.len();
                // Take the space back too, if this is a comment we wrote.
                if text[indent + width..].starts_with(' ') {
                    width += 1;
                }
                edits.push(Edit {
                    start: start + indent,
                    removed: text[indent..indent + width].to_owned(),
                    inserted: String::new(),
                });
            } else {
                edits.push(Edit {
                    start: start + column,
                    removed: String::new(),
                    inserted: format!("{prefix} "),
                });
            }
        }
        // The selection keeps its lines and the caret its character: both ends
        // move by the prefixes that went in or came out before them. The
        // lower edge of a selection stays put at a prefix put in right where
        // it is, so that a selection of whole lines is still whole lines.
        let range = self.selected_range.clone();
        let selecting = !range.is_empty();
        let after = SelectionState {
            range: history::carry_offset(range.start, &edits, selecting)
                ..history::carry_offset(range.end, &edits, false),
            reversed: self.selection_reversed,
        };
        self.transact_selecting(edits, after, cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            return;
        }
        let text = self.buffer.slice(self.selected_range.clone());
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            return;
        }
        let text = self.buffer.slice(self.selected_range.clone());
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let range = self.selected_range.clone();
        self.edit(range, "", EditKind::Other, cx);
    }

    /// Inserts the clipboard contents at the caret, replacing any selection.
    ///
    /// Read asynchronously rather than synchronously: the clipboard belongs to
    /// whichever application last wrote to it, and on Wayland asking that
    /// application for the bytes is a round trip that can stall for as long as
    /// the owner takes to answer. Awaiting it leaves the editor scrolling and
    /// typing while the answer is on its way.
    ///
    /// The selection is read once the text is in hand, not before, so a caret
    /// the user moved during the wait is the one the paste lands on.
    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let read = cx.read_from_clipboard_async();
        cx.spawn(async move |this, cx| {
            let text = match read.await {
                Ok(item) => item.and_then(|item| item.text()),
                Err(error) => {
                    log::warn!("clipboard read failed: {error}");
                    return;
                }
            };
            let Some(text) = text else {
                return;
            };
            // An editor closed while the read was in flight simply drops the
            // paste.
            this.update(cx, |this, cx| {
                // Line breaks are kept: this is a code editor, and a pasted
                // script is the whole point of one.
                let range = this.selected_range.clone();
                this.edit(range, &text, EditKind::Other, cx);
            })
            .ok();
        })
        .detach();
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        self.finish_composition();
        let Some(transaction) = self.history.pop_undo() else {
            return;
        };
        for edit in transaction.edits.iter().rev() {
            self.splice(edit.new_range(), &edit.removed);
        }
        self.set_selection_state(&transaction.before);
        self.marked_range = None;
        self.history.finish_undo(transaction);
        self.changed(cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        self.finish_composition();
        let Some(transaction) = self.history.pop_redo() else {
            return;
        };
        for edit in &transaction.edits {
            self.splice(edit.old_range(), &edit.inserted);
        }
        self.set_selection_state(&transaction.after);
        self.marked_range = None;
        self.history.finish_redo(transaction);
        self.changed(cx);
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    // --- running -------------------------------------------------------------

    fn run_statement(&mut self, _: &RunStatement, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(span) = self.statement_at_caret() {
            cx.emit(EditorEvent::RunStatement { span });
        }
    }

    fn run_all(&mut self, _: &RunAll, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(EditorEvent::RunAll);
    }

    fn run_selection(&mut self, _: &RunSelection, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.run_statement(&RunStatement, window, cx);
        } else {
            cx.emit(EditorEvent::RunSelection {
                span: self.selected_range.clone(),
            });
        }
    }

    /// The statement the caret is in.
    ///
    /// `None` when the buffer has no highlighter, or the highlighter's
    /// language is not `;`-terminated statements ([`Highlighter::statements`])
    /// — a Java template's semicolons are not SQL statements, and highlighting
    /// or running "the statement" there would be nonsense. Gating here, rather
    /// than at each caller, is what keeps both the caret-statement paint in
    /// `element.rs` and [`Self::run_statement`]'s `RunStatement` event off for
    /// every editor but the SQL one.
    ///
    /// Otherwise, the same answer [`syntax::statement_at`] gives for the whole
    /// buffer; [`crate::syntax`] is where the windowing that makes it
    /// affordable lives.
    pub fn statement_at_caret(&self) -> Option<StatementSpan> {
        if !self.syntax.highlighter()?.statements() {
            return None;
        }
        syntax::statement_at(&self.buffer, &self.syntax, self.caret())
    }

    // --- what a completion popup needs --------------------------------------
    //
    // The popup itself is the app's: it needs the variable palette,
    // which needs the model, which this crate has never heard of. What the
    // popup needs *from here* is four questions and two commands, and they are
    // below rather than in the app because every one of them is about byte
    // offsets in a rope, and handing those out is how the offsets stop being
    // this crate's invariant.

    /// The word the caret stands at the end of — the prefix a completion list
    /// filters on.
    ///
    /// Empty, at the caret, when the character before the caret is not part of
    /// a word: that is a request for the unfiltered list rather than no
    /// request. A `$`, a `{` and a `.` count as word characters here, because
    /// half a written `${item.` is exactly the moment a template's completion
    /// is worth offering and stopping the prefix at the brace would throw the
    /// context away.
    pub fn word_before_caret(&self) -> Range<usize> {
        let caret = self.caret();
        let line = self.buffer.line_of(caret);
        let start = self.buffer.line_start(line);
        let text = self.buffer.line_text(line);
        let bytes = text.as_bytes();
        let mut from = (caret - start).min(bytes.len());
        while from > 0 && is_completion_char(bytes[from - 1]) {
            from -= 1;
        }
        start + from..caret
    }

    /// The whole word the caret is inside, the part after it included.
    ///
    /// What to replace when a completion is accepted in the middle of a word
    /// rather than at the end of one.
    pub fn word_at_caret(&self) -> Range<usize> {
        self.buffer.word_at(self.caret())
    }

    /// The text of `range`, clamped to the buffer.
    pub fn text_in(&self, range: Range<usize>) -> String {
        self.buffer
            .slice(self.clamp(range.start)..self.clamp(range.end))
    }

    /// What is written on the caret's line, up to the caret.
    ///
    /// The context a completion source decides *what* to offer from: inside a
    /// `${`, after a `.`, or in the text between statements.
    pub fn line_before_caret(&self) -> String {
        let caret = self.caret();
        let line = self.buffer.line_of(caret);
        let start = self.buffer.line_start(line);
        self.buffer.slice(start..caret)
    }

    /// Inserts `text` at the caret, replacing the selection if there is one.
    ///
    /// One undo step, and the caret lands past what was inserted — which is
    /// what makes `${` `}` insertion from a variable palette leave the caret
    /// where the next keystroke belongs.
    pub fn insert_at_caret(&mut self, text: &str, cx: &mut Context<Self>) {
        let range = self.selected_range.clone();
        self.edit(range, text, EditKind::Other, cx);
    }

    /// Replaces `range` with `text`, leaving the caret past it.
    ///
    /// How a completion is accepted: the range is the prefix
    /// [`EditorView::word_before_caret`] answered with.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.edit(range, text, EditKind::Other, cx);
    }

    /// Where the caret is in window coordinates, for anchoring a popup under
    /// it.
    ///
    /// [`None`] before the first frame, and whenever the caret's line is not on
    /// screen — a popup has nothing to point at in either case.
    pub fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        let bounds = self.layout.bounds?;
        let caret = self.caret();
        let (line, column) = self.buffer.point_of(caret);
        let drawn = self.layout.drawn(line)?;
        let sub = self.wrap.row_of_column(line, column);
        let row_start = self.row_span(line, sub).start - self.buffer.line_start(line);
        let x = bounds.left() + self.layout.gutter - self.scroll.x + drawn.x_for(column)
            - drawn.row_x(sub, row_start);
        let top =
            bounds.top() + self.layout.line_height * (self.row_of(caret) as f32) - self.scroll.y;
        Some(Bounds::from_corners(
            point(x, top),
            point(x, top + self.layout.line_height),
        ))
    }

    // --- find ----------------------------------------------------------------

    fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        self.show_find(false, window, cx);
    }

    fn open_replace(&mut self, _: &Replace, window: &mut Window, cx: &mut Context<Self>) {
        self.show_find(true, window, cx);
    }

    /// Opens the bar, seeding it with the selection when there is one.
    fn show_find(&mut self, replacing: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = true;
        self.find.replacing = replacing;
        if !self.selected_range.is_empty() {
            let seed = self.buffer.slice(self.selected_range.clone());
            if !seed.contains('\n') {
                self.find_query
                    .update(cx, |input, cx| input.set_content(seed, cx));
            }
        }
        self.refresh_matches(cx);
        let handle = self.find_query.read(cx).focus_handle(cx);
        handle.focus(window, cx);
        cx.notify();
    }

    fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find.open {
            // The find bar is what `Escape` belongs to while it is open; with
            // it shut the key is the host's — a completion popup's first, if it
            // asked for one, and otherwise whatever is listening above the
            // editor.
            if self.intercepted(NavKey::Escape, cx) {
                return;
            }
            cx.propagate();
            return;
        }
        self.find.open = false;
        self.find.matches.clear();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.find.advance() {
            self.select_range(range, cx);
        }
    }

    fn find_prev(&mut self, _: &FindPrev, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.find.retreat() {
            self.select_range(range, cx);
        }
    }

    fn replace_next(&mut self, _: &ReplaceNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(range) = self.find.current() else {
            return;
        };
        if !self.is_valid_range(&range) {
            // Every change re-runs the search, so this is a guard rather than
            // a path: a match that no longer fits the buffer is found again
            // instead of replaced.
            self.refresh_matches(cx);
            cx.notify();
            return;
        }
        let replacement = self.find_replacement.read(cx).content().to_owned();
        // The edit re-runs the search from the caret it leaves after the
        // replacement, which makes the current match the next one along.
        self.edit(range, &replacement, EditKind::Other, cx);
        if let Some(next) = self.find.current() {
            self.select_range(next, cx);
        }
    }

    fn replace_all(&mut self, _: &ReplaceAll, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.find.matches.is_empty() {
            return;
        }
        let replacement = self.find_replacement.read(cx).content().to_owned();
        // Bottom upwards, so that no edit disturbs the offsets of the next.
        // A match that does not fit the buffer is skipped rather than sliced:
        // every change re-runs the search, so there should be none, and a
        // panic is a poor way to find out there was.
        let edits: Vec<Edit> = self
            .find
            .matches
            .iter()
            .rev()
            .filter(|range| self.is_valid_range(range))
            .map(|range| Edit {
                start: range.start,
                removed: self.buffer.slice(range.clone()),
                inserted: replacement.clone(),
            })
            .collect();
        let caret = self.caret();
        // The transaction's change re-runs the search over the result.
        self.transact(edits, caret..caret, cx);
    }

    /// Whether `range` lies inside the buffer with both ends on character
    /// boundaries, which is what [`Buffer::slice`] needs not to panic.
    fn is_valid_range(&self, range: &Range<usize>) -> bool {
        range.start <= range.end
            && range.end <= self.buffer.len()
            && self.clamp(range.start) == range.start
            && self.clamp(range.end) == range.end
    }

    /// Puts `query` into the find bar and re-runs the search.
    ///
    /// For a host that starts a search of its own — "find this table in the
    /// script" from the explorer, say — and for tests.
    pub fn set_find_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.find_query
            .update(cx, |input, cx| input.set_content(query.to_owned(), cx));
        self.refresh_matches(cx);
        cx.notify();
    }

    /// Puts `text` into the replace field.
    pub fn set_find_replacement(&mut self, text: &str, cx: &mut Context<Self>) {
        self.find_replacement
            .update(cx, |input, cx| input.set_content(text.to_owned(), cx));
        cx.notify();
    }

    /// Sets whether the search distinguishes case, and re-runs it.
    pub fn set_find_case_sensitive(&mut self, case_sensitive: bool, cx: &mut Context<Self>) {
        self.find.case_sensitive = case_sensitive;
        self.refresh_matches(cx);
        cx.notify();
    }

    /// Every match of the current query, in order.
    pub fn matches(&self) -> &[Range<usize>] {
        &self.find.matches
    }

    /// Re-runs the search over the buffer, from whatever the query field says.
    fn refresh_matches(&mut self, cx: &mut Context<Self>) {
        let query = self.find_query.read(cx).content().to_owned();
        let text = self.buffer.text();
        self.find.search(&text, &query, self.caret());
    }

    /// Keeps the matches in step with the query field, which has no change
    /// callback of its own.
    ///
    /// Called from `render`, where a stale highlight would be visible one frame
    /// later; comparing against the query the matches were found with is what
    /// keeps it from re-scanning on every frame.
    fn sync_matches(&mut self, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        let query = self.find_query.read(cx).content().to_owned();
        if query == self.find.query {
            return;
        }
        let text = self.buffer.text();
        self.find.search(&text, &query, self.caret());
    }

    /// What the renderer paints a highlight behind.
    pub(crate) fn find_matches(&self, visible: Range<usize>) -> &[Range<usize>] {
        self.find.matches_in(visible)
    }

    /// Which match is the current one.
    pub(crate) fn current_match(&self) -> Option<Range<usize>> {
        self.find.current()
    }

    // --- mouse ---------------------------------------------------------------

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        let offset = self.offset_for_position(event.position);
        self.is_selecting = true;
        self.granularity = match event.click_count {
            0 | 1 => Granularity::Character,
            2 => Granularity::Word,
            _ => Granularity::Line,
        };

        match self.granularity {
            Granularity::Character => {
                if event.modifiers.shift {
                    self.select_to(offset, cx);
                } else {
                    self.drag_anchor = offset..offset;
                    self.move_to(offset, cx);
                }
            }
            Granularity::Word => {
                self.drag_anchor = self.buffer.word_at(offset);
                let anchor = self.drag_anchor.clone();
                self.select_range(anchor, cx);
            }
            Granularity::Line => {
                let line = self.buffer.line_of(offset);
                let end = if line + 1 < self.buffer.line_count() {
                    self.buffer.line_start(line + 1)
                } else {
                    self.buffer.len()
                };
                self.drag_anchor = self.buffer.line_start(line)..end;
                let anchor = self.drag_anchor.clone();
                self.select_range(anchor, cx);
            }
        }
    }

    /// A right click: take the focus, say where it was, and touch nothing else.
    ///
    /// The caret and the selection stay exactly where they are, which is what
    /// every editor does and the reason is the main use of the gesture: the
    /// menu is nearly always raised *over* a selection in order to copy, cut or
    /// run it, and a press that collapsed the selection first would leave every
    /// one of those items either grayed out or acting on nothing. §7.8's "a
    /// right click moves the selection" is about lists — a tree row, a grid
    /// cell — where the press names one thing; here it would destroy the
    /// argument the menu is about.
    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.focus_handle.focus(window, cx);
        cx.emit(EditorEvent::ContextMenu {
            position: event.position,
        });
    }

    pub(crate) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.is_selecting = false;
        }
        if !self.is_selecting {
            return;
        }
        let offset = self.offset_for_position(event.position);
        match self.granularity {
            Granularity::Character => self.select_to(offset, cx),
            Granularity::Word => {
                let word = self.buffer.word_at(offset);
                let range =
                    self.drag_anchor.start.min(word.start)..self.drag_anchor.end.max(word.end);
                self.select_range(range, cx);
            }
            Granularity::Line => {
                let line = self.buffer.line_of(offset);
                let start = self.buffer.line_start(line);
                let end = if line + 1 < self.buffer.line_count() {
                    self.buffer.line_start(line + 1)
                } else {
                    self.buffer.len()
                };
                let range = self.drag_anchor.start.min(start)..self.drag_anchor.end.max(end);
                self.select_range(range, cx);
            }
        }
    }

    pub(crate) fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(self.layout.line_height);
        let before = self.scroll;
        self.scroll_by(point(-delta.x, -delta.y));
        // A form the editor sits in would scroll along otherwise. An editor
        // with nowhere left to go leaves the wheel to it.
        if self.scroll != before {
            cx.stop_propagation();
        }
        self.emit_scroll_changes(before, cx);
        self.wake_bars(cx);
        cx.notify();
    }

    // --- scrollbars ----------------------------------------------------------

    /// Notices the surface has moved and arms the fade-out, exactly as every
    /// other scrolling surface in the app does it.
    fn wake_bars(&mut self, cx: &mut Context<Self>) {
        let limit = self.scrollable();
        let progress = |scrolled: Pixels, limit: Pixels| {
            if limit <= px(0.) {
                0.
            } else {
                f32::from(scrolled) / f32::from(limit)
            }
        };
        if let Some(epoch) = self.vertical_bar.moved(progress(self.scroll.y, limit.y)) {
            hide_later(epoch, cx, |editor: &mut Self| {
                Some(&mut editor.vertical_bar)
            });
        }
        if let Some(epoch) = self.horizontal_bar.moved(progress(self.scroll.x, limit.x)) {
            hide_later(epoch, cx, |editor: &mut Self| {
                Some(&mut editor.horizontal_bar)
            });
        }
    }

    /// One of the two overlay bars as it stands this frame.
    ///
    /// `pub(crate)` for the regression test that holds the thumb to the scroll
    /// position; the app itself never reads a bar from outside.
    pub(crate) fn scrollbar(&self, axis: ScrollbarAxis) -> Option<Scrollbar> {
        let bounds = self.layout.bounds?;
        let limit = self.scrollable();
        let (visible, scrollable, scrolled, state) = match axis {
            ScrollbarAxis::Vertical => (
                bounds.size.height,
                limit.y,
                self.scroll.y,
                &self.vertical_bar,
            ),
            ScrollbarAxis::Horizontal => (
                bounds.size.width,
                limit.x,
                self.scroll.x,
                &self.horizontal_bar,
            ),
        };
        if scrollable <= px(0.) {
            return None;
        }
        Some(
            Scrollbar::new(
                (
                    match axis {
                        ScrollbarAxis::Vertical => "editor-v-bar",
                        ScrollbarAxis::Horizontal => "editor-h-bar",
                    },
                    self.id,
                ),
                axis,
                bounds,
                f32::from(visible),
                f32::from(scrollable),
                // The raw distance, not the fraction of the range: the bar
                // divides by `scrollable` itself, and handing it a value that
                // was already divided once pinned the thumb to the top however
                // far the surface had scrolled.
                f32::from(scrolled),
            )
            .fade(state.fade()),
        )
    }

    /// The state of whichever bar rides `axis`.
    fn bar_mut(&mut self, axis: ScrollbarAxis) -> &mut ScrollbarState {
        match axis {
            ScrollbarAxis::Vertical => &mut self.vertical_bar,
            ScrollbarAxis::Horizontal => &mut self.horizontal_bar,
        }
    }

    /// Puts a bar up while the pointer rests on the edge it rides, and starts
    /// it going the moment the pointer leaves.
    fn hover_bar(&mut self, axis: ScrollbarAxis, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.bar_mut(axis).hover_enter() {
                cx.notify();
            }
            return;
        }

        if let Some(epoch) = self.bar_mut(axis).hover_leave() {
            hide_now(self, epoch, cx, move |editor: &mut Self| {
                Some(editor.bar_mut(axis))
            });
        }
    }

    /// Lets go of a thumb and starts the clock that takes the bar down.
    fn release_thumb(&mut self, cx: &mut Context<Self>) {
        for (axis, released) in [
            (ScrollbarAxis::Vertical, self.vertical_bar.release()),
            (ScrollbarAxis::Horizontal, self.horizontal_bar.release()),
        ] {
            let Some(epoch) = released else {
                continue;
            };
            hide_later(epoch, cx, move |editor: &mut Self| {
                Some(editor.bar_mut(axis))
            });
        }
        cx.notify();
    }

    /// Moves the surface to where a dragged thumb says it should be.
    fn on_thumb_drag(&mut self, event: &DragMoveEvent<DraggedThumb>, cx: &mut Context<Self>) {
        let before = self.scroll;
        for axis in [ScrollbarAxis::Vertical, ScrollbarAxis::Horizontal] {
            let Some(bar) = self.scrollbar(axis) else {
                continue;
            };
            let Some(progress) = bar.dragged(event, cx) else {
                continue;
            };
            let limit = self.scrollable();
            match axis {
                ScrollbarAxis::Vertical => {
                    self.vertical_bar.hold();
                    self.scroll.y = limit.y * progress.clamp(0., 1.);
                }
                ScrollbarAxis::Horizontal => {
                    self.horizontal_bar.hold();
                    self.scroll.x = limit.x * progress.clamp(0., 1.);
                }
            }
            cx.notify();
        }
        self.emit_scroll_changes(before, cx);
    }

    // --- what the element reads ---------------------------------------------

    /// The buffer, for the renderer.
    pub(crate) const fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    /// The syntax cache, for the renderer.
    pub(crate) const fn syntax(&self) -> &SyntaxCache {
        &self.syntax
    }

    /// The composing run, in bytes, for the underline the renderer draws.
    pub(crate) fn marked(&self) -> Option<Range<usize>> {
        self.marked_range.clone()
    }

    /// The bracket under the caret and its partner, if both exist.
    pub(crate) fn brackets(&self) -> Option<(usize, usize)> {
        syntax::bracket_pair(&self.buffer, &self.syntax, self.caret())
    }

    /// Whether the editor has the keyboard.
    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    /// The focus handle the element hands to `window.handle_input`.
    pub(crate) fn input_focus(&self) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// How many leading bytes one press of `shift-tab` takes off a line.
fn outdent_width(text: &str) -> usize {
    if text.starts_with('\t') {
        return 1;
    }
    text.bytes()
        .take(INDENT.len())
        .take_while(|byte| *byte == b' ')
        .count()
}

impl EventEmitter<EditorEvent> for EditorView {}
impl EventEmitter<EditorScrollEvent> for EditorView {}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(&range_utf16);
        actual_range.replace(self.buffer.range_to_utf16(&range));
        Some(self.buffer.slice(range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.buffer.range_to_utf16(range))
    }

    /// Ends the composition, keeping the marked text.
    ///
    /// Not a cancel: macOS's `unmarkText` and the X11 and Wayland backends,
    /// which send this when a click interrupts a composition, all leave the
    /// preview in the document as committed text. So it is committed here too,
    /// and recorded.
    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.finish_composition();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        // The same precedence the platform protocol specifies and `TextInput`
        // implements: an explicit range wins, then the composing run, then the
        // selection.
        let range = range_utf16
            .as_ref()
            .map(|range| self.buffer.range_from_utf16(range))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let range = self.clamp(range.start)..self.clamp(range.end);

        if self.history.in_composition() {
            // Committing a composition: the buffer already holds the last
            // preview, and the history records the whole syllable as one edit.
            self.splice(range.clone(), new_text);
            let caret = range.start + new_text.len();
            self.selected_range = caret..caret;
            self.selection_reversed = false;
            self.marked_range = None;
            self.goal_column = None;
            self.history
                .end_composition(new_text.to_owned(), self.selection_state());
            self.changed(cx);
            return;
        }

        // An ordinary keystroke. One grapheme at a time is what the platform
        // sends, so this is where a run of typing gets grouped.
        let kind = if new_text.chars().count() == 1 && range.is_empty() {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        self.edit(range, new_text, kind, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range| self.buffer.range_from_utf16(range))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let range = self.clamp(range.start)..self.clamp(range.end);

        if !self.history.in_composition() {
            let displaced = self.buffer.slice(range.clone());
            let before = self.selection_state();
            self.history
                .begin_composition(range.start, displaced, before);
        }

        self.splice(range.clone(), new_text);

        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(range.start..range.start + new_text.len())
        };

        // The new selection is relative to the text just inserted -- see the
        // module documentation for why this is not what gpui's own example
        // does, and what that costs on Windows.
        self.selected_range = match new_selected_range_utf16 {
            Some(relative) => {
                let start = range.start + utf16_to_byte(new_text, relative.start);
                let end = range.start + utf16_to_byte(new_text, relative.end);
                start.min(end)..start.max(end)
            }
            None => {
                let caret = range.start + new_text.len();
                caret..caret
            }
        };
        self.selection_reversed = false;
        self.goal_column = None;

        if new_text.is_empty() {
            // An empty preview ends the composition with nothing inserted. Over
            // an empty range that records nothing; over a selection the
            // selection is gone from the buffer, so it has to be gone in the
            // history as well.
            self.history
                .end_composition(String::new(), self.selection_state());
        }
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.buffer.range_from_utf16(&range_utf16);
        let (line, column) = self.buffer.point_of(range.start);
        let drawn = self.layout.drawn(line)?;
        let (end_line, end_column) = self.buffer.point_of(range.end);
        let row = self.row_of(range.start);
        let sub = self.wrap.row_of_column(line, column);
        let row_start = self.row_span(line, sub).start - self.buffer.line_start(line);
        let head = element_bounds.left() + self.layout.gutter
            - self.scroll.x
            - drawn.row_x(sub, row_start);

        let left = head + drawn.x_for(column);
        // Off the end of the row the composition started on, the box the
        // platform is given stops at the right edge: the candidate window wants
        // one rectangle, and a composition that wrapped has more than one.
        let right = if end_line == line && self.row_of(range.end) == row {
            head + drawn.x_for(end_column)
        } else {
            element_bounds.right()
        };
        let top = element_bounds.top() + self.layout.line_height * (row as f32) - self.scroll.y;
        Some(Bounds::from_corners(
            point(left, top),
            point(right, top + self.layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.offset_to_utf16(self.offset_for_position(point)))
    }
}

/// The byte offset `offset_utf16` code units into `text`.
///
/// A local walk over the inserted text, which is one syllable long, rather than
/// a buffer index: the offsets an IME sends with a preview are relative to the
/// preview.
fn utf16_to_byte(text: &str, offset_utf16: usize) -> usize {
    let mut utf16 = 0;
    for (at, ch) in text.char_indices() {
        if utf16 >= offset_utf16 {
            return at;
        }
        utf16 += ch.len_utf16();
    }
    text.len()
}

impl Render for EditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_matches(cx);
        let theme = theme(cx);
        let palette = self.palette(cx);
        let read_only = self.read_only;

        let surface = div()
            .id("editor-surface")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .flex_grow_1()
            .size_full()
            .overflow_hidden()
            // Opaque even over a translucent window, unlike the result grid and
            // the ERD canvases: code is read a character at a time and a desktop
            // showing through behind it is exactly the wrong place for contrast to
            // go. Safe to paint unconditionally because it is *opaque* — the alpha
            // saturation that stops two tinted fills from stacking (see
            // `app_settings::window_tint`) is not a hazard for a fill that means
            // to hide what is under it.
            .bg(palette.background)
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::line_start))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::select_line_start))
            .on_action(cx.listener(Self::select_line_end))
            .on_action(cx.listener(Self::document_start))
            .on_action(cx.listener(Self::document_end))
            .on_action(cx.listener(Self::select_document_start))
            .on_action(cx.listener(Self::select_document_end))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::select_page_up))
            .on_action(cx.listener(Self::select_page_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::run_statement))
            .on_action(cx.listener(Self::run_all))
            .on_action(cx.listener(Self::run_selection))
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::open_replace))
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_prev))
            .on_action(cx.listener(Self::close_find))
            .when(!read_only, |this| {
                this.on_action(cx.listener(Self::backspace))
                    .on_action(cx.listener(Self::delete))
                    .on_action(cx.listener(Self::delete_word_left))
                    .on_action(cx.listener(Self::delete_word_right))
                    .on_action(cx.listener(Self::newline))
                    .on_action(cx.listener(Self::indent))
                    .on_action(cx.listener(Self::outdent))
                    .on_action(cx.listener(Self::toggle_comment))
                    .on_action(cx.listener(Self::cut))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo))
                    // Bound on the surface as well as on the bar, so that a
                    // host driving the search itself does not have to open the
                    // bar to use them.
                    .on_action(cx.listener(Self::replace_next))
                    .on_action(cx.listener(Self::replace_all))
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_drag_move::<DraggedThumb>(cx.listener(
                |editor, event: &DragMoveEvent<DraggedThumb>, _window, cx| {
                    editor.on_thumb_drag(event, cx);
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseUpEvent, _window, cx| editor.release_thumb(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseUpEvent, _window, cx| editor.release_thumb(cx)),
            )
            .child(EditorElement::new(cx.entity()))
            .children(self.scrollbar(ScrollbarAxis::Vertical).and_then(|bar| {
                bar.on_hover(cx.listener(|editor, hovered: &bool, _window, cx| {
                    editor.hover_bar(ScrollbarAxis::Vertical, *hovered, cx);
                }))
                .render(&theme)
            }))
            .children(self.scrollbar(ScrollbarAxis::Horizontal).and_then(|bar| {
                bar.on_hover(cx.listener(|editor, hovered: &bool, _window, cx| {
                    editor.hover_bar(ScrollbarAxis::Horizontal, *hovered, cx);
                }))
                .render(&theme)
            }));

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(surface)
            .when(self.find.open, |this| this.child(self.render_find_bar(cx)))
    }
}

impl EditorView {
    /// The find bar, which is an ordinary row of widgets and not part of the
    /// text surface at all.
    fn render_find_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme(cx);
        let total = self.find.matches.len();
        let position = if total == 0 {
            "0/0".to_owned()
        } else {
            format!("{}/{total}", self.find.current + 1)
        };
        let case_sensitive = self.find.case_sensitive;
        let replacing = self.find.replacing;
        let query = self.find_query.clone();
        let replacement = self.find_replacement.clone();

        div()
            .key_context(FIND_KEY_CONTEXT)
            .flex()
            .flex_col()
            .gap(px(4.))
            .w_full()
            .p(px(6.))
            .bg(theme.surface)
            .border_t_1()
            .border_color(theme.border)
            .text_size(rugpui::TextSize::Body.size(cx))
            .text_color(theme.text)
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_prev))
            .on_action(cx.listener(Self::close_find))
            .on_action(cx.listener(Self::replace_next))
            .on_action(cx.listener(Self::replace_all))
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::open_replace))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_grow_1().child(query))
                    .child(div().flex_none().min_w(px(56.)).child(position))
                    .child(
                        Checkbox::new("editor-find-case", "Aa")
                            .checked(case_sensitive)
                            .on_toggle({
                                let editor = cx.entity();
                                move |checked, _window, cx| {
                                    editor.update(cx, |editor, cx| {
                                        editor.find.case_sensitive = checked;
                                        editor.refresh_matches(cx);
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            )
            .when(replacing, |this| {
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(div().flex_grow_1().child(replacement)),
                )
            })
    }
}

/// Whether a byte may be part of a completion prefix.
///
/// Word characters plus the three the template language builds a reference out
/// of, so that `${item.na` is one prefix rather than three.
const fn is_completion_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | b'{' | b'.' | b'\x80'..=b'\xff')
}
