//! Headless tests for the editor as a whole: the entity, its input handler and
//! its element, driven through a real gpui window.
//!
//! The unit tests of the pieces live beside them — the rope in
//! [`crate::buffer`], the syntax cache in [`crate::highlight`], the grouping
//! rule in [`crate::history`], the matcher in [`crate::find`], the windowing in
//! [`crate::syntax`]. What is here is everything that only exists once there is
//! a focused element and a platform input handler attached to it, which is the
//! whole of the IME story and the whole of the virtualization story.

use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;

use crate::editor::{EditorEvent, EditorView, MarkKind, NavKey};
use crate::highlight::Highlighter;
use crate::sql_syntax::SqlHighlighter;
use gpui::{
    Context, Entity, EntityInputHandler, Focusable, IntoElement, Pixels, Render, TestAppContext,
    VisualTestContext, Window, div, font, prelude::*, px,
};
use rugpui::EditorTheme;

/// A view that does nothing but hold the editor, as a pane would.
struct Harness {
    editor: Entity<EditorView>,
}

impl Render for Harness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone())
    }
}

/// Forces a redraw and waits for it.
///
/// The test platform draws on the effect cycle, so a frame is a refresh plus a
/// turn of the executor; the tests that count shaping work need one to have
/// happened.
fn draw(cx: &mut VisualTestContext) {
    cx.refresh().expect("the window is open");
    cx.run_until_parked();
}

/// The editor under test and what it announced.
struct Handles {
    editor: Entity<EditorView>,
    events: Rc<RefCell<Vec<EditorEvent>>>,
}

impl Handles {
    /// Reads something off the editor.
    fn read<R>(&self, cx: &mut VisualTestContext, f: impl FnOnce(&EditorView) -> R) -> R {
        cx.update(|_, cx| f(self.editor.read(cx)))
    }

    /// Mutates the editor.
    fn update<R>(
        &self,
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut EditorView, &mut Context<EditorView>) -> R,
    ) -> R {
        cx.update(|_, cx| self.editor.update(cx, f))
    }

    /// Mutates the editor with a window in hand, which the input handler needs.
    fn with_window<R>(
        &self,
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut EditorView, &mut Window, &mut Context<EditorView>) -> R,
    ) -> R {
        cx.update(|window, cx| self.editor.update(cx, |editor, cx| f(editor, window, cx)))
    }

    /// The buffer's text.
    fn text(&self, cx: &mut VisualTestContext) -> String {
        self.read(cx, EditorView::text)
    }

    /// The caret's byte offset.
    fn caret(&self, cx: &mut VisualTestContext) -> usize {
        self.read(cx, EditorView::caret)
    }

    /// The events emitted so far, draining them.
    fn drain_events(&self) -> Vec<EditorEvent> {
        self.events.borrow_mut().drain(..).collect()
    }
}

/// Opens a window holding an editor over `text`, focused.
fn open(text: &str, cx: &mut TestAppContext) -> (Handles, VisualTestContext) {
    // SQL, because most of what the tests below cover is about strings,
    // comments and semicolons, and a highlighter that has all three is what
    // makes those tests say anything. A plain-text editor -- what
    // `EditorView::new` makes on its own -- has one below.
    open_with_highlighter(text, Some(Arc::new(SqlHighlighter)), cx)
}

/// Opens a window holding an editor over `text` under a given highlighter
/// (`None` for plain text), focused.
fn open_with_highlighter(
    text: &str,
    highlighter: Option<Arc<dyn Highlighter>>,
    cx: &mut TestAppContext,
) -> (Handles, VisualTestContext) {
    cx.update(rugpui::init);
    cx.update(crate::init);

    let events: Rc<RefCell<Vec<EditorEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let text = text.to_owned();
    let window = cx.add_window({
        let events = events.clone();
        move |_, cx| {
            let editor = cx.new(|cx| {
                let mut editor = EditorView::new(cx);
                if let Some(highlighter) = highlighter {
                    editor = editor.highlighter(highlighter);
                }
                editor.set_text(&text, cx);
                editor.mark_clean(cx);
                editor
            });
            cx.subscribe(
                &editor,
                move |_: &mut Harness, _, event: &EditorEvent, _| {
                    events.borrow_mut().push(event.clone());
                },
            )
            .detach();
            Harness { editor }
        }
    });
    let editor = window
        .update(cx, |harness, _, _| harness.editor.clone())
        .expect("the window is open");

    let mut cx = VisualTestContext::from_window(*window.deref(), cx);
    cx.update(|window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    cx.run_until_parked();

    (Handles { editor, events }, cx)
}

// --- editing -----------------------------------------------------------------

#[gpui::test]
fn typing_inserts_at_the_caret(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    cx.simulate_input("select 1");
    assert_eq!(editor.text(&mut cx), "select 1");
    assert_eq!(editor.caret(&mut cx), 8);
    assert!(editor.read(&mut cx, |editor| editor.is_dirty()));
}

#[gpui::test]
fn enter_carries_the_indent_of_the_line_above(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("    select 1", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(12, cx));
    cx.simulate_keystrokes("enter");
    cx.simulate_input("from t");
    assert_eq!(editor.text(&mut cx), "    select 1\n    from t");
}

#[gpui::test]
fn backspace_and_delete_step_by_grapheme(cx: &mut TestAppContext) {
    // A Hangul syllable is three bytes, a joined emoji eleven; one press takes
    // one of each, not one byte of either.
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let (editor, mut cx) = open(&format!("한{family}글"), cx);
    editor.update(&mut cx, |editor, cx| {
        let end = editor.text().len();
        editor.move_to(end, cx);
    });

    cx.simulate_keystrokes("backspace");
    assert_eq!(editor.text(&mut cx), format!("한{family}"));
    cx.simulate_keystrokes("backspace");
    assert_eq!(editor.text(&mut cx), "한");

    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));
    cx.simulate_keystrokes("delete");
    assert_eq!(editor.text(&mut cx), "");
}

/// `Shift` held from typing a capital still lets the key delete, with a host
/// intercepting the navigation keys as much as without.
#[gpui::test]
fn shift_backspace_deletes_like_backspace(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("SELect", cx);
    editor.update(&mut cx, |editor, cx| {
        let end = editor.text().len();
        editor.move_to(end, cx);
    });
    cx.simulate_keystrokes("shift-backspace");
    assert_eq!(editor.text(&mut cx), "SELec");

    editor.update(&mut cx, |editor, _cx| editor.set_intercept(true));
    cx.simulate_keystrokes("shift-backspace backspace");
    assert_eq!(editor.text(&mut cx), "SEL");
}

#[gpui::test]
fn the_arrows_move_by_grapheme_not_by_byte(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("한글", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));
    cx.simulate_keystrokes("right");
    assert_eq!(editor.caret(&mut cx), 3);
    cx.simulate_keystrokes("right");
    assert_eq!(editor.caret(&mut cx), 6);
    cx.simulate_keystrokes("left");
    assert_eq!(editor.caret(&mut cx), 3);
}

#[gpui::test]
fn up_and_down_keep_the_goal_column(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("aaaaaaaa\nbb\ncccccccc", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(6, cx));

    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), 11, "clamped to the short line");
    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), 18, "and back out to column six");
    cx.simulate_keystrokes("up up");
    assert_eq!(editor.caret(&mut cx), 6);
}

#[gpui::test]
fn shift_arrows_extend_the_selection(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));
    cx.simulate_keystrokes("shift-right shift-right shift-right");
    assert_eq!(editor.read(&mut cx, EditorView::selection), 0..3);

    // Typing over a selection replaces it.
    cx.simulate_input("X");
    assert_eq!(editor.text(&mut cx), "Xect 1");
}

#[gpui::test]
fn select_all_then_typing_replaces_the_buffer(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;\nselect 2;", cx);
    cx.simulate_keystrokes("cmd-a ctrl-a");
    cx.simulate_input("x");
    assert_eq!(editor.text(&mut cx), "x");
}

#[gpui::test]
fn cut_copy_and_paste_go_through_the_clipboard(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;\nselect 2;", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..9, cx));
    cx.simulate_keystrokes("cmd-x ctrl-x");
    assert_eq!(editor.text(&mut cx), "\nselect 2;");

    editor.update(&mut cx, |editor, cx| {
        let end = editor.text().len();
        editor.move_to(end, cx);
    });
    cx.simulate_keystrokes("cmd-v ctrl-v");
    assert_eq!(editor.text(&mut cx), "\nselect 2;select 1;");
}

#[gpui::test]
fn a_paste_keeps_its_line_breaks(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("a\nb", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..3, cx));
    cx.simulate_keystrokes("cmd-c ctrl-c");
    editor.update(&mut cx, |editor, cx| editor.move_to(3, cx));
    cx.simulate_keystrokes("cmd-v ctrl-v");
    assert_eq!(editor.text(&mut cx), "a\nba\nb");
}

#[gpui::test]
fn tab_indents_a_block_and_shift_tab_takes_it_back(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1\nfrom t\nwhere x", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..20, cx));

    cx.simulate_keystrokes("tab");
    assert_eq!(
        editor.text(&mut cx),
        "    select 1\n    from t\n    where x"
    );
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(editor.text(&mut cx), "select 1\nfrom t\nwhere x");
}

#[gpui::test]
fn tab_on_a_caret_is_an_indent_not_a_command(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("ab", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(1, cx));
    cx.simulate_keystrokes("tab");
    assert_eq!(editor.text(&mut cx), "a    b");
}

#[gpui::test]
fn the_comment_toggle_takes_the_whole_selection(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1\n  from t\n\nwhere x", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..17, cx));

    cx.simulate_keystrokes("cmd-/ ctrl-/");
    assert_eq!(editor.text(&mut cx), "-- select 1\n--   from t\n\nwhere x");

    editor.update(&mut cx, |editor, cx| editor.select_range(0..23, cx));
    cx.simulate_keystrokes("cmd-/ ctrl-/");
    assert_eq!(editor.text(&mut cx), "select 1\n  from t\n\nwhere x");
}

/// Presses the comment toggle, whichever platform's chord it is bound to.
fn toggle_comment(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("cmd-/ ctrl-/");
}

/// The selection and whether the caret is at its start.
fn selection(editor: &Handles, cx: &mut VisualTestContext) -> (std::ops::Range<usize>, bool) {
    editor.read(cx, |editor| {
        let range = editor.selection();
        let reversed = !range.is_empty() && editor.caret() == range.start;
        (range, reversed)
    })
}

#[gpui::test]
fn the_comment_toggle_keeps_the_caret_beside_its_character(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1\nfrom t", cx);

    // In the middle of a word: three bytes went in before it.
    editor.update(&mut cx, |editor, cx| editor.move_to(3, cx));
    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "-- select 1\nfrom t");
    assert_eq!(selection(&editor, &mut cx), (6..6, false));
    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "select 1\nfrom t");
    assert_eq!(selection(&editor, &mut cx), (3..3, false));

    // At the head of the line the prefix goes in before the caret, not after.
    editor.update(&mut cx, |editor, cx| editor.move_to(9, cx));
    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "select 1\n-- from t");
    assert_eq!(selection(&editor, &mut cx), (12..12, false));
    toggle_comment(&mut cx);
    assert_eq!(selection(&editor, &mut cx), (9..9, false));

    // At the end of the line.
    editor.update(&mut cx, |editor, cx| editor.move_to(8, cx));
    toggle_comment(&mut cx);
    assert_eq!(selection(&editor, &mut cx), (11..11, false));
}

#[gpui::test]
fn the_comment_toggle_keeps_a_selection_that_starts_and_ends_mid_line(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1\n  from t\nwhere x", cx);
    // `sel|ect 1` to `  fr|om t`.
    editor.update(&mut cx, |editor, cx| editor.select_range(3..13, cx));

    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "-- select 1\n--   from t\nwhere x");
    assert_eq!(selection(&editor, &mut cx), (6..19, false));
    assert_eq!(&editor.text(&mut cx)[6..19], "ect 1\n--   fr");

    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "select 1\n  from t\nwhere x");
    assert_eq!(selection(&editor, &mut cx), (3..13, false));
}

#[gpui::test]
fn the_comment_toggle_keeps_whole_lines_whole(cx: &mut TestAppContext) {
    // From the head of the first line to the head of the line after the last,
    // with a blank line in between that takes no prefix.
    let (editor, mut cx) = open("select 1\n\n  from t\nwhere x", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..19, cx));

    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "-- select 1\n\n--   from t\nwhere x");
    assert_eq!(
        selection(&editor, &mut cx),
        (0..25, false),
        "the prefix of the first line is selected with the rest of it"
    );

    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "select 1\n\n  from t\nwhere x");
    assert_eq!(selection(&editor, &mut cx), (0..19, false));
}

#[gpui::test]
fn the_comment_toggle_keeps_a_backwards_selection_backwards(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1\n  from t\nwhere x", cx);
    // The anchor at `  fr|om t`, the caret dragged up to `sele|ct 1`.
    editor.update(&mut cx, |editor, cx| editor.move_to(13, cx));
    cx.simulate_keystrokes("shift-up");
    assert_eq!(selection(&editor, &mut cx), (4..13, true));

    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "-- select 1\n--   from t\nwhere x");
    assert_eq!(selection(&editor, &mut cx), (7..19, true));
    assert_eq!(editor.caret(&mut cx), 7, "still beside the `c` of `select`");

    // Extending it moves the caret, not the anchor.
    cx.simulate_keystrokes("shift-left");
    assert_eq!(selection(&editor, &mut cx), (6..19, true));
    cx.simulate_keystrokes("shift-right");

    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "select 1\n  from t\nwhere x");
    assert_eq!(selection(&editor, &mut cx), (4..13, true));
}

#[gpui::test]
fn the_comment_toggle_takes_either_prefix_off_an_indented_line(cx: &mut TestAppContext) {
    // One comment without its space, one with; both four bytes into the line.
    let (editor, mut cx) = open("  --select 1\n  -- from t", cx);
    // `  --|select 1` to `  -- fr|om t`.
    editor.update(&mut cx, |editor, cx| editor.select_range(4..20, cx));

    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "  select 1\n  from t");
    assert_eq!(selection(&editor, &mut cx), (2..15, false));
    assert_eq!(&editor.text(&mut cx)[2..15], "select 1\n  fr");

    // Back in at the indent, which the selection starts at: the prefix goes
    // inside it.
    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "  -- select 1\n  -- from t");
    assert_eq!(selection(&editor, &mut cx), (2..21, false));
    assert_eq!(&editor.text(&mut cx)[2..21], "-- select 1\n  -- fr");
}

#[gpui::test]
fn the_comment_toggle_leaves_a_caret_in_the_indent_alone(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("    select 1", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(6, cx));
    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "    -- select 1");
    assert_eq!(selection(&editor, &mut cx), (9..9, false));

    // A caret between the dashes lands where the comment was.
    editor.update(&mut cx, |editor, cx| editor.move_to(5, cx));
    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "    select 1");
    assert_eq!(selection(&editor, &mut cx), (4..4, false));

    // Inside the indent, before where the prefix goes.
    editor.update(&mut cx, |editor, cx| editor.move_to(2, cx));
    toggle_comment(&mut cx);
    assert_eq!(editor.text(&mut cx), "    -- select 1");
    assert_eq!(selection(&editor, &mut cx), (2..2, false));
}

#[gpui::test]
fn undoing_a_comment_toggle_puts_the_selection_back(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1\n  from t", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(13, cx));
    cx.simulate_keystrokes("shift-up");
    toggle_comment(&mut cx);
    assert_eq!(selection(&editor, &mut cx), (7..19, true));

    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "select 1\n  from t");
    assert_eq!(selection(&editor, &mut cx), (4..13, true));

    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert_eq!(editor.text(&mut cx), "-- select 1\n--   from t");
    assert_eq!(selection(&editor, &mut cx), (7..19, true));
}

#[gpui::test]
fn a_read_only_editor_refuses_every_change(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1", cx);
    editor.update(&mut cx, |editor, cx| editor.set_read_only(true, cx));

    cx.simulate_input("x");
    cx.simulate_keystrokes("backspace enter tab");
    assert_eq!(editor.text(&mut cx), "select 1");
    assert!(!editor.read(&mut cx, |editor| editor.is_dirty()));

    // Moving about still works, which is what makes it readable.
    cx.simulate_keystrokes("right right");
    assert_eq!(editor.caret(&mut cx), 2);
}

// --- undo and redo -----------------------------------------------------------

#[gpui::test]
fn a_run_of_typing_undoes_in_one_press(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    cx.simulate_input("select");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "");
    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert_eq!(editor.text(&mut cx), "select");
}

#[gpui::test]
fn a_caret_move_is_an_undo_boundary(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    cx.simulate_input("sel");
    cx.simulate_keystrokes("left right");
    cx.simulate_input("ect");
    assert_eq!(editor.text(&mut cx), "select");

    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "sel");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "");
}

#[gpui::test]
fn a_paste_is_its_own_undo_step(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("pasted", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..6, cx));
    cx.simulate_keystrokes("cmd-c ctrl-c");
    editor.update(&mut cx, |editor, cx| editor.move_to(6, cx));

    cx.simulate_input("ab");
    cx.simulate_keystrokes("cmd-v ctrl-v");
    cx.simulate_input("cd");
    assert_eq!(editor.text(&mut cx), "pastedabpastedcd");

    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "pastedabpasted");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "pastedab");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "pasted");
}

#[gpui::test]
fn undoing_a_block_indent_takes_every_line_back(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("a\nb\nc", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..5, cx));
    cx.simulate_keystrokes("tab");
    assert_eq!(editor.text(&mut cx), "    a\n    b\n    c");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "a\nb\nc");
    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert_eq!(editor.text(&mut cx), "    a\n    b\n    c");
}

#[gpui::test]
fn undo_puts_the_caret_back_where_the_typing_started(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select  from t", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(7, cx));
    cx.simulate_input("x");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.caret(&mut cx), 7);
}

#[gpui::test]
fn undoing_back_to_the_saved_text_reads_clean(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(8, cx));
    cx.simulate_input("x");
    editor.update(&mut cx, |editor, cx| editor.mark_clean(cx));
    assert!(!editor.read(&mut cx, EditorView::is_dirty));

    // Typing straight on after the save is a step of its own, so one press
    // lands exactly on what was saved rather than before it.
    cx.simulate_input("y");
    assert!(editor.read(&mut cx, EditorView::is_dirty));
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "select 1x");
    assert!(
        !editor.read(&mut cx, EditorView::is_dirty),
        "back on the save"
    );

    // Away from it in either direction is dirty, and back again clean.
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "select 1");
    assert!(
        editor.read(&mut cx, EditorView::is_dirty),
        "before the save"
    );
    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert!(!editor.read(&mut cx, EditorView::is_dirty));
    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert_eq!(editor.text(&mut cx), "select 1xy");
    assert!(editor.read(&mut cx, EditorView::is_dirty), "past the save");
}

#[gpui::test]
fn undoing_every_edit_after_opening_reads_clean(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1", cx);
    cx.simulate_input("x");
    assert!(editor.read(&mut cx, EditorView::is_dirty));
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "select 1");
    assert!(!editor.read(&mut cx, EditorView::is_dirty));
}

#[gpui::test]
fn a_save_that_was_undone_and_replaced_is_never_clean_again(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    cx.simulate_input("a");
    editor.update(&mut cx, |editor, cx| editor.mark_clean(cx));
    cx.simulate_keystrokes("cmd-z ctrl-z");
    // A new edit drops the redo stack, and the saved state was on it.
    cx.simulate_input("b");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "");
    assert!(editor.read(&mut cx, EditorView::is_dirty));
    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert_eq!(editor.text(&mut cx), "b");
    assert!(editor.read(&mut cx, EditorView::is_dirty));
}

#[gpui::test]
fn the_history_limit_drops_the_oldest_steps(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    editor.update(&mut cx, |editor, _| {
        editor.set_history_limits(crate::HistoryLimits::new(1, usize::MAX));
    });
    cx.simulate_input("sel");
    cx.simulate_keystrokes("left right");
    cx.simulate_input("ect");

    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "sel");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "sel", "the first step was dropped");
    assert!(
        editor.read(&mut cx, EditorView::is_dirty),
        "the opened text is out of undo's reach"
    );
}

// --- the IME -----------------------------------------------------------------

/// Runs one composition step, the way a platform IME does.
fn compose(editor: &Handles, cx: &mut VisualTestContext, preview: &str) {
    editor.with_window(cx, |editor, window, cx| {
        editor.replace_and_mark_text_in_range(None, preview, None, window, cx);
    });
}

/// Commits a composition.
fn commit(editor: &Handles, cx: &mut VisualTestContext, text: &str) {
    editor.with_window(cx, |editor, window, cx| {
        editor.replace_text_in_range(None, text, window, cx);
    });
}

/// The marked range, in UTF-16 code units.
fn marked(editor: &Handles, cx: &mut VisualTestContext) -> Option<std::ops::Range<usize>> {
    editor.with_window(cx, |editor, window, cx| {
        editor.marked_text_range(window, cx)
    })
}

#[gpui::test]
fn a_hangul_syllable_composes_in_place(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);

    // ㅎ -> 하 -> 한: three previews of the same syllable, each replacing the
    // last, then the commit.
    compose(&editor, &mut cx, "ㅎ");
    assert_eq!(editor.text(&mut cx), "ㅎ");
    assert_eq!(marked(&editor, &mut cx), Some(0..1));
    assert_eq!(editor.caret(&mut cx), 3, "in bytes, past the syllable");

    compose(&editor, &mut cx, "하");
    assert_eq!(editor.text(&mut cx), "하", "the preview replaced itself");
    assert_eq!(marked(&editor, &mut cx), Some(0..1));

    compose(&editor, &mut cx, "한");
    assert_eq!(editor.text(&mut cx), "한");
    assert_eq!(marked(&editor, &mut cx), Some(0..1));

    commit(&editor, &mut cx, "한");
    assert_eq!(editor.text(&mut cx), "한");
    assert_eq!(marked(&editor, &mut cx), None);
    assert_eq!(editor.caret(&mut cx), 3);
}

#[gpui::test]
fn a_composition_after_text_starts_where_the_caret_is(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select ", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(7, cx));

    compose(&editor, &mut cx, "ㅎ");
    // Seven ASCII bytes are seven UTF-16 units; the syllable is one.
    assert_eq!(marked(&editor, &mut cx), Some(7..8));
    compose(&editor, &mut cx, "한");
    commit(&editor, &mut cx, "한");
    assert_eq!(editor.text(&mut cx), "select 한");
    assert_eq!(editor.caret(&mut cx), 10);
}

#[gpui::test]
fn a_composition_past_the_basic_plane_counts_surrogates(cx: &mut TestAppContext) {
    // Four bytes, two UTF-16 units: an offset conversion that counted
    // characters would put the mark in the wrong place from here on.
    let (editor, mut cx) = open("\u{1f600}", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(4, cx));

    compose(&editor, &mut cx, "한");
    assert_eq!(marked(&editor, &mut cx), Some(2..3));
    commit(&editor, &mut cx, "한");
    assert_eq!(editor.text(&mut cx), "\u{1f600}한");
}

#[gpui::test]
fn a_whole_composition_is_one_undo_step(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    compose(&editor, &mut cx, "ㅎ");
    compose(&editor, &mut cx, "하");
    compose(&editor, &mut cx, "한");
    commit(&editor, &mut cx, "한");
    compose(&editor, &mut cx, "ㄱ");
    compose(&editor, &mut cx, "글");
    commit(&editor, &mut cx, "글");
    assert_eq!(editor.text(&mut cx), "한글");

    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "한", "one syllable, not one jamo");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "");
}

#[gpui::test]
fn a_composition_over_a_selection_replaces_it(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select xx", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(7..9, cx));

    compose(&editor, &mut cx, "ㅎ");
    assert_eq!(editor.text(&mut cx), "select ㅎ");
    commit(&editor, &mut cx, "한");
    assert_eq!(editor.text(&mut cx), "select 한");

    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "select xx");
}

#[gpui::test]
fn an_empty_preview_cancels_the_composition(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("ab", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(2, cx));

    compose(&editor, &mut cx, "ㅎ");
    assert_eq!(editor.text(&mut cx), "abㅎ");
    compose(&editor, &mut cx, "");
    assert_eq!(editor.text(&mut cx), "ab");
    assert_eq!(marked(&editor, &mut cx), None);
    assert_eq!(editor.caret(&mut cx), 2);
}

#[gpui::test]
fn a_caret_inside_a_preview_is_a_caret_and_not_a_selection(cx: &mut TestAppContext) {
    // This is the case gpui's own example gets wrong: a preview replacing a
    // preview, with a caret position inside it, as Windows sends.
    let (editor, mut cx) = open("select ", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(7, cx));

    compose(&editor, &mut cx, "ㅎ");
    editor.with_window(&mut cx, |editor, window, cx| {
        editor.replace_and_mark_text_in_range(None, "한", Some(1..1), window, cx);
    });
    assert_eq!(
        editor.read(&mut cx, EditorView::selection),
        10..10,
        "past the syllable, not across it"
    );
}

/// Ends a composition the way a click does on macOS, X11 and Wayland.
fn unmark(editor: &Handles, cx: &mut VisualTestContext) {
    editor.with_window(cx, |editor, window, cx| editor.unmark_text(window, cx));
}

#[gpui::test]
fn unmarking_keeps_the_preview_and_records_it(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    cx.simulate_input("abc");
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));

    compose(&editor, &mut cx, "ㅎ");
    compose(&editor, &mut cx, "한");
    unmark(&editor, &mut cx);
    assert_eq!(editor.text(&mut cx), "한abc", "the preview stays");
    assert_eq!(marked(&editor, &mut cx), None);

    // Had the syllable gone unrecorded, undoing the typing would take the
    // first three bytes -- the syllable -- instead of "abc".
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "abc");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "");
    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert_eq!(editor.text(&mut cx), "abc");
    cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    assert_eq!(editor.text(&mut cx), "한abc");
}

#[gpui::test]
fn an_edit_in_the_middle_of_a_composition_ends_it_first(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    cx.simulate_input("ab");
    compose(&editor, &mut cx, "ㅎ");
    // A command rather than an IME call, while the preview is up.
    cx.simulate_keystrokes("enter");
    cx.simulate_input("c");
    assert_eq!(editor.text(&mut cx), "abㅎ\nc");

    // A composition left running would have recorded the "c" as the commit of
    // the syllable, at the syllable's offset, and undoing it would cut a
    // character in half.
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "abㅎ\n");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "abㅎ");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "ab");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "");
    for _ in 0..4 {
        cx.simulate_keystrokes("cmd-shift-z ctrl-shift-z");
    }
    assert_eq!(editor.text(&mut cx), "abㅎ\nc");
}

#[gpui::test]
fn an_empty_preview_over_a_selection_can_be_undone(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select xx", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(7..9, cx));

    compose(&editor, &mut cx, "ㅎ");
    compose(&editor, &mut cx, "");
    assert_eq!(editor.text(&mut cx), "select ");

    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "select xx");
}

#[gpui::test]
fn the_selection_is_reported_in_utf16(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("한글 sql", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(0..7, cx));

    let reported = editor.with_window(&mut cx, |editor, window, cx| {
        editor.selected_text_range(false, window, cx)
    });
    // Two syllables and a space: three units, not seven bytes.
    assert_eq!(reported.expect("a selection").range, 0..3);
}

#[gpui::test]
fn text_for_range_answers_in_utf16_too(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("한글", cx);
    let mut actual = None;
    let text = editor.with_window(&mut cx, |editor, window, cx| {
        editor.text_for_range(1..2, &mut actual, window, cx)
    });
    assert_eq!(text.as_deref(), Some("글"));
    assert_eq!(actual, Some(1..2));
}

// --- syntax ------------------------------------------------------------------

#[gpui::test]
fn a_block_comment_opened_mid_buffer_propagates_downwards(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;\nselect 2;\nselect 3;\n", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));

    let inside = |editor: &EditorView, line: usize| !editor.syntax().end_state(line).is_start();
    assert!(editor.read(&mut cx, |editor| !inside(editor, 1)));

    cx.simulate_input("/*");
    assert!(editor.read(&mut cx, |editor| inside(editor, 0)));
    assert!(editor.read(&mut cx, |editor| inside(editor, 2)));

    cx.simulate_input("*/");
    assert!(editor.read(&mut cx, |editor| !inside(editor, 0)));
    assert!(editor.read(&mut cx, |editor| !inside(editor, 2)));
}

#[gpui::test]
fn the_highlighter_can_be_changed_under_the_buffer(cx: &mut TestAppContext) {
    use crate::highlight::Token;
    use crate::lang::java::JavaHighlighter;

    let (editor, mut cx) = open("class ${a}", cx);
    let first = |editor: &EditorView| {
        editor
            .syntax()
            .spans(editor.buffer(), 0)
            .first()
            .map(|span| (span.range.clone(), span.token))
    };

    // To SQL that line opens with an identifier; to Java it opens with a
    // keyword.
    assert_eq!(
        editor.read(&mut cx, first),
        Some((0..5, Token::Identifier)),
        "`class` is nothing in particular to the SQL highlighter"
    );
    assert_eq!(
        editor.read(&mut cx, |editor| editor.syntax().line_comment()),
        Some("--")
    );

    editor.update(&mut cx, |editor, cx| {
        editor.set_highlighter(Some(Arc::new(JavaHighlighter)), cx);
    });
    assert_eq!(editor.read(&mut cx, first), Some((0..5, Token::Keyword)));
    assert_eq!(
        editor.read(&mut cx, |editor| editor.syntax().line_comment()),
        Some("//"),
        "the comment toggle now writes Java's comment"
    );

    // And off again: no highlighter is a plain text document.
    editor.update(&mut cx, |editor, cx| editor.set_highlighter(None, cx));
    assert_eq!(editor.read(&mut cx, first), None);
    assert!(editor.read(&mut cx, |editor| editor.current_highlighter().is_none()));
}

// --- what a completion popup reads ------------------------------------------

#[gpui::test]
fn a_plain_text_editor_has_no_colors_and_no_comment_toggle(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;\n", cx);
    editor.update(&mut cx, |editor, cx| editor.set_highlighter(None, cx));
    editor.update(&mut cx, |editor, cx| {
        editor.select_range(0..9, cx);
    });
    cx.dispatch_action(crate::editor::ToggleComment);
    assert_eq!(
        editor.read(&mut cx, EditorView::text),
        "select 1;\n",
        "nothing to write a comment with, so nothing is written"
    );
    assert!(editor.read(&mut cx, |editor| {
        editor.syntax().spans(editor.buffer(), 0).is_empty()
    }));
}

#[gpui::test]
fn the_prefix_before_the_caret_is_what_a_completion_filters_on(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("class ${item.na", cx);
    let caret = "class ${item.na".len();
    editor.update(&mut cx, |editor, cx| editor.move_to(caret, cx));

    // The `${` and the `.` are part of the prefix: they are the context that
    // says a field name is what belongs here.
    let prefix = editor.read(&mut cx, EditorView::word_before_caret);
    assert_eq!(prefix, 6..caret);
    assert_eq!(
        editor.read(&mut cx, |editor| editor.text_in(prefix.clone())),
        "${item.na"
    );
    assert_eq!(
        editor.read(&mut cx, EditorView::line_before_caret),
        "class ${item.na"
    );

    // Accepting a completion replaces the prefix and leaves the caret past it.
    editor.update(&mut cx, |editor, cx| {
        editor.replace_range(prefix.clone(), "${item.name}", cx);
    });
    assert_eq!(editor.read(&mut cx, EditorView::text), "class ${item.name}");
    assert_eq!(editor.read(&mut cx, EditorView::caret), 18);
    // And one press of undo takes the whole of it back.
    cx.dispatch_action(crate::editor::Undo);
    assert_eq!(editor.read(&mut cx, EditorView::text), "class ${item.na");
}

#[gpui::test]
fn an_insertion_at_the_caret_replaces_the_selection(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("a bb c", cx);
    editor.update(&mut cx, |editor, cx| editor.select_range(2..4, cx));
    editor.update(&mut cx, |editor, cx| editor.insert_at_caret("${name}", cx));
    assert_eq!(editor.read(&mut cx, EditorView::text), "a ${name} c");
    assert_eq!(editor.read(&mut cx, EditorView::caret), 9);

    // With no word behind it the prefix is empty at the caret, which is a
    // request for the unfiltered list rather than no request at all.
    editor.update(&mut cx, |editor, cx| editor.move_to(2, cx));
    assert_eq!(editor.read(&mut cx, EditorView::word_before_caret), 2..2);
    // The word *at* the caret is the whole of it, the part after included.
    editor.update(&mut cx, |editor, cx| editor.move_to(4, cx));
    assert_eq!(editor.read(&mut cx, EditorView::word_at_caret), 4..8);
}

// --- running -----------------------------------------------------------------

#[gpui::test]
fn run_statement_emits_the_span_statement_at_would_cut(cx: &mut TestAppContext) {
    let script = "select 1;\n\nselect 2;\n";
    let (editor, mut cx) = open(script, cx);

    // The caret inside the first, just past its semicolon, on the blank line
    // after it, inside the second, and at its end: the last three are where
    // "which statement" is a judgment call rather than a lookup.
    for (offset, expected) in [
        (3, "select 1"),
        (9, "select 1"),
        (10, "select 1"),
        (12, "select 2"),
        (19, "select 2"),
    ] {
        editor.update(&mut cx, |editor, cx| editor.move_to(offset, cx));
        editor.drain_events();
        cx.dispatch_action(crate::editor::RunStatement);
        cx.run_until_parked();

        let emitted = editor
            .drain_events()
            .into_iter()
            .find_map(|event| match event {
                EditorEvent::RunStatement { span } => Some(span),
                _ => None,
            })
            .expect("a statement was emitted");
        assert_eq!(emitted.sql(script), expected, "at {offset}");
        assert_eq!(
            Some(emitted),
            editor.read(&mut cx, EditorView::statement_at_caret),
            "the event carries what the query answers"
        );
    }
}

/// SQL colors, and statements cut the way a language with bodies cuts them:
/// here, crudely, a statement is a paragraph — the blank line between two is
/// what ends one, and the semicolons inside it end nothing.
struct ParagraphHighlighter;

impl Highlighter for ParagraphHighlighter {
    fn line(
        &self,
        text: &str,
        state: crate::highlight::LineState,
    ) -> (Vec<crate::highlight::Span>, crate::highlight::LineState) {
        SqlHighlighter.line(text, state)
    }

    fn statements(&self) -> bool {
        true
    }

    fn split_statements(&self, text: &str) -> Option<Vec<crate::StatementSpan>> {
        let mut spans = Vec::new();
        let mut at = 0;
        for paragraph in text.split("\n\n") {
            let lead = paragraph.len() - paragraph.trim_start().len();
            let body = paragraph.trim();
            if !body.is_empty() {
                let start = at + lead;
                let end = start + body.len();
                let sql_end = start + body.trim_end_matches(';').len();
                spans.push(crate::StatementSpan {
                    start,
                    end,
                    sql_end,
                });
            }
            at += paragraph.len() + 2;
        }
        Some(spans)
    }
}

#[gpui::test]
fn a_highlighter_that_cuts_statements_itself_is_the_one_asked(cx: &mut TestAppContext) {
    let script = "begin\n  update t set a = 1;\n  commit;\nend;\n\nselect 1;\n";
    let (editor, mut cx) = open_with_highlighter(script, Some(Arc::new(ParagraphHighlighter)), cx);

    for offset in [0, 12, 30, 40] {
        editor.update(&mut cx, |editor, cx| editor.move_to(offset, cx));
        let span = editor
            .read(&mut cx, EditorView::statement_at_caret)
            .expect("a statement");
        assert_eq!(
            span.sql(script),
            "begin\n  update t set a = 1;\n  commit;\nend",
            "at {offset}: the semicolons inside the block end nothing"
        );
    }
    editor.update(&mut cx, |editor, cx| editor.move_to(script.len() - 2, cx));
    editor.drain_events();
    cx.dispatch_action(crate::editor::RunStatement);
    cx.run_until_parked();
    let ran = editor
        .drain_events()
        .into_iter()
        .find_map(|event| match event {
            EditorEvent::RunStatement { span } => Some(span.sql(script).to_owned()),
            _ => None,
        });
    assert_eq!(ran.as_deref(), Some("select 1"));

    // Asked once for all of that, and once more after an edit.
    let calls = |editor: &Handles, cx: &mut VisualTestContext| {
        editor.read(cx, |editor| editor.syntax().split_calls())
    };
    draw(&mut cx);
    assert_eq!(calls(&editor, &mut cx), 1);
    editor.with_window(&mut cx, |editor, window, cx| {
        editor.move_to(0, cx);
        editor.replace_text_in_range(None, "-- ", window, cx);
    });
    draw(&mut cx);
    draw(&mut cx);
    assert_eq!(calls(&editor, &mut cx), 2);
}

#[gpui::test]
fn a_long_document_keeps_the_windowed_rule(cx: &mut TestAppContext) {
    let mut script = long_script(crate::syntax::MAX_SPLIT / 16);
    script.insert_str(0, "begin\n  a;\nend;\n\n");
    assert!(script.len() > crate::syntax::MAX_SPLIT);
    let (editor, mut cx) = open_with_highlighter(&script, Some(Arc::new(ParagraphHighlighter)), cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(2, cx));
    let span = editor
        .read(&mut cx, EditorView::statement_at_caret)
        .expect("a statement");
    assert_eq!(
        span.sql(&script),
        "begin\n  a",
        "the semicolon rule answered"
    );
    assert_eq!(
        editor.read(&mut cx, |editor| editor.syntax().split_calls()),
        0
    );
}

/// Where the run button beside line `line` is, in window coordinates, as the
/// last frame laid it out.
fn run_button_at(editor: &Handles, cx: &mut VisualTestContext, line: usize) -> gpui::Point<Pixels> {
    cx.update(|_, cx| {
        let editor = editor.editor.read(cx);
        let layout = &editor.layout;
        let bounds = layout.bounds.expect("drawn");
        let top = bounds.top() + layout.line_height * (editor.wrap.first_row(line) as f32)
            - editor.scroll_offset().y;
        gpui::point(
            bounds.left() + layout.gutter - px(4.) - layout.line_height / 2.,
            top + layout.line_height / 2.,
        )
    })
}

/// Presses the left button at `position` and lets it go.
fn click(cx: &mut VisualTestContext, position: gpui::Point<Pixels>) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_run_button_runs_the_statement_it_sits_beside(cx: &mut TestAppContext) {
    let script = "select 1; select 2;\n-- the third\nselect\n  3;\n\nselect 4\n";
    let (editor, mut cx) = open(script, cx);
    draw(&mut cx);
    let plain_gutter = editor.read(&mut cx, |editor| editor.layout.gutter);

    editor.update(&mut cx, |editor, cx| {
        editor.set_run_buttons(Some(crate::RunButtons::new(|_| "Run".into())), cx);
    });
    draw(&mut cx);
    assert!(editor.read(&mut cx, EditorView::has_run_buttons));
    assert!(
        editor.read(&mut cx, |editor| editor.layout.gutter) > plain_gutter,
        "the buttons get a column of their own"
    );

    // One button per line a statement starts on: the first of the two on
    // line 0, the comment that opens the third, the fourth.
    let heads: Vec<_> = editor
        .read(&mut cx, |editor| editor.statement_heads(0..6))
        .into_iter()
        .map(|(line, span)| (line, span.sql(script).to_owned()))
        .collect();
    assert_eq!(
        heads,
        [
            (0, "select 1".to_owned()),
            (1, "-- the third\nselect\n  3".to_owned()),
            (5, "select 4".to_owned()),
        ]
    );

    editor.update(&mut cx, |editor, cx| editor.move_to(3, cx));
    editor.drain_events();
    let position = run_button_at(&editor, &mut cx, 1);
    click(&mut cx, position);
    let ran: Vec<_> = editor
        .drain_events()
        .into_iter()
        .filter_map(|event| match event {
            EditorEvent::RunStatement { span } => Some(span.sql(script).to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(ran, ["-- the third\nselect\n  3"]);
    assert_eq!(editor.caret(&mut cx), 3, "the caret stays where it was");

    // Taken away, the column goes with them, and the press is an ordinary
    // click in the gutter again.
    editor.update(&mut cx, |editor, cx| editor.set_run_buttons(None, cx));
    draw(&mut cx);
    assert_eq!(
        editor.read(&mut cx, |editor| editor.layout.gutter),
        plain_gutter
    );
}

#[gpui::test]
fn run_buttons_are_only_for_a_language_with_statements(cx: &mut TestAppContext) {
    let (editor, mut cx) = open_with_highlighter("int a = 1;\n", None, cx);
    editor.update(&mut cx, |editor, cx| {
        editor.set_run_buttons(Some(crate::RunButtons::new(|_| "Run".into())), cx);
    });
    assert!(!editor.read(&mut cx, EditorView::has_run_buttons));
    assert!(
        editor
            .read(&mut cx, |editor| editor.statement_heads(0..1))
            .is_empty()
    );
}

#[gpui::test]
fn the_statement_under_the_caret_changes_at_a_semicolon(cx: &mut TestAppContext) {
    let script = "select 1;\nselect 2;\n";
    let (editor, mut cx) = open(script, cx);

    let sql = |editor: &Handles, cx: &mut VisualTestContext, at: usize| {
        editor.update(cx, |editor, cx| editor.move_to(at, cx));
        editor
            .read(cx, EditorView::statement_at_caret)
            .map(|span| span.sql(script).to_owned())
    };
    assert_eq!(sql(&editor, &mut cx, 3).as_deref(), Some("select 1"));
    assert_eq!(sql(&editor, &mut cx, 9).as_deref(), Some("select 1"));
    assert_eq!(sql(&editor, &mut cx, 13).as_deref(), Some("select 2"));
}

#[gpui::test]
fn statement_at_caret_is_only_for_a_highlighter_that_says_so(cx: &mut TestAppContext) {
    // Two semicolons a Java template would use for two unrelated statements
    // that are not SQL and should not be highlighted or run as one.
    let script = "int a = 1;\nint b = 2;\n";

    let (sql, mut sql_cx) = open_with_highlighter(script, Some(Arc::new(SqlHighlighter)), cx);
    sql.update(&mut sql_cx, |editor, cx| editor.move_to(3, cx));
    assert!(
        sql.read(&mut sql_cx, EditorView::statement_at_caret)
            .is_some(),
        "a highlighter whose `statements()` is true gets a statement"
    );

    let (java, mut java_cx) = open_with_highlighter(
        script,
        Some(Arc::new(crate::lang::java::JavaHighlighter)),
        cx,
    );
    java.update(&mut java_cx, |editor, cx| editor.move_to(3, cx));
    assert_eq!(
        java.read(&mut java_cx, EditorView::statement_at_caret),
        None,
        "a highlighter whose `statements()` is false (the default) gets none"
    );

    let (plain, mut plain_cx) = open_with_highlighter(script, None, cx);
    plain.update(&mut plain_cx, |editor, cx| editor.move_to(3, cx));
    assert_eq!(
        plain.read(&mut plain_cx, EditorView::statement_at_caret),
        None,
        "no highlighter at all gets none"
    );
}

#[gpui::test]
fn run_selection_falls_back_to_the_statement(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;\nselect 2;", cx);

    editor.update(&mut cx, |editor, cx| editor.select_range(0..8, cx));
    editor.drain_events();
    cx.dispatch_action(crate::editor::RunSelection);
    cx.run_until_parked();
    assert!(
        editor
            .drain_events()
            .contains(&EditorEvent::RunSelection { span: 0..8 })
    );

    editor.update(&mut cx, |editor, cx| editor.move_to(3, cx));
    editor.drain_events();
    cx.dispatch_action(crate::editor::RunSelection);
    cx.run_until_parked();
    assert!(
        editor
            .drain_events()
            .iter()
            .any(|event| matches!(event, EditorEvent::RunStatement { .. })),
        "an empty selection means the statement under the caret"
    );
}

// --- find --------------------------------------------------------------------

#[gpui::test]
fn find_is_case_insensitive_until_it_is_not(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("Select select SELECT", cx);
    editor.update(&mut cx, |editor, cx| editor.set_find_query("select", cx));
    assert_eq!(editor.read(&mut cx, |editor| editor.matches().len()), 3);

    editor.update(&mut cx, |editor, cx| {
        editor.set_find_case_sensitive(true, cx);
    });
    assert_eq!(
        editor.read(&mut cx, |editor| editor.matches().to_vec()),
        vec![7..13]
    );
}

#[gpui::test]
fn f3_walks_the_matches_and_wraps(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("aa bb aa bb aa", cx);
    editor.update(&mut cx, |editor, cx| {
        editor.move_to(0, cx);
        editor.set_find_query("aa", cx);
    });

    cx.dispatch_action(crate::editor::FindNext);
    assert_eq!(editor.read(&mut cx, EditorView::selection), 6..8);
    cx.dispatch_action(crate::editor::FindNext);
    assert_eq!(editor.read(&mut cx, EditorView::selection), 12..14);
    cx.dispatch_action(crate::editor::FindNext);
    assert_eq!(editor.read(&mut cx, EditorView::selection), 0..2);
    cx.dispatch_action(crate::editor::FindPrev);
    assert_eq!(editor.read(&mut cx, EditorView::selection), 12..14);
}

#[gpui::test]
fn replacing_one_corrects_the_offsets_of_the_rest(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("aa bb aa bb aa", cx);
    editor.update(&mut cx, |editor, cx| {
        editor.move_to(0, cx);
        editor.set_find_query("aa", cx);
        editor.set_find_replacement("xxxxx", cx);
    });

    cx.dispatch_action(crate::editor::ReplaceNext);
    assert_eq!(editor.text(&mut cx), "xxxxx bb aa bb aa");
    // The two matches left have to have moved by three bytes each.
    assert_eq!(
        editor.read(&mut cx, |editor| editor.matches().to_vec()),
        vec![9..11, 15..17]
    );
}

#[gpui::test]
fn replace_all_rewrites_every_match_in_one_undo_step(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("aa bb aa bb aa", cx);
    editor.update(&mut cx, |editor, cx| {
        editor.set_find_query("aa", cx);
        editor.set_find_replacement("z", cx);
    });

    cx.dispatch_action(crate::editor::ReplaceAll);
    assert_eq!(editor.text(&mut cx), "z bb z bb z");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "aa bb aa bb aa");
}

#[gpui::test]
fn replace_all_after_a_deletion_replaces_only_what_is_left(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("aa bb aa bb aa", cx);
    editor.update(&mut cx, |editor, cx| {
        editor.set_find_query("aa", cx);
        editor.set_find_replacement("z", cx);
    });
    assert_eq!(editor.read(&mut cx, |editor| editor.matches().len()), 3);

    // The last two matches now lie past the end of the buffer.
    editor.update(&mut cx, |editor, cx| editor.select_range(6..14, cx));
    cx.simulate_keystrokes("backspace");
    assert_eq!(editor.text(&mut cx), "aa bb ");
    assert_eq!(
        editor.read(&mut cx, |editor| editor.matches().to_vec()),
        vec![0..2]
    );

    cx.dispatch_action(crate::editor::ReplaceAll);
    assert_eq!(editor.text(&mut cx), "z bb ");
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "aa bb ");
}

#[gpui::test]
fn replace_next_after_an_edit_replaces_the_match_that_moved(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("aa bb aa", cx);
    editor.update(&mut cx, |editor, cx| {
        editor.move_to(0, cx);
        editor.set_find_query("aa", cx);
        editor.set_find_replacement("z", cx);
    });

    // Typing in front of the first match moves both matches along by three.
    cx.simulate_input("한");
    assert_eq!(editor.text(&mut cx), "한aa bb aa");
    assert_eq!(
        editor.read(&mut cx, |editor| editor.matches().to_vec()),
        vec![3..5, 9..11]
    );

    cx.dispatch_action(crate::editor::ReplaceNext);
    assert_eq!(editor.text(&mut cx), "한z bb aa");
    assert_eq!(editor.read(&mut cx, EditorView::selection), 8..10);
}

// --- virtualization and cost -------------------------------------------------

/// A script of `lines` statements, one per line.
fn long_script(lines: usize) -> String {
    let mut text = String::with_capacity(lines * 20);
    for line in 0..lines {
        text.push_str("select ");
        text.push_str(&line.to_string());
        text.push_str(" from t;\n");
    }
    text
}

#[gpui::test]
fn drawing_a_hundred_thousand_lines_styles_only_the_visible_ones(cx: &mut TestAppContext) {
    let (editor, mut cx) = open(&long_script(100_000), cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));
    draw(&mut cx);

    let before = editor.read(&mut cx, |editor| editor.syntax().lex_calls());
    draw(&mut cx);
    let per_frame = editor.read(&mut cx, |editor| editor.syntax().lex_calls()) - before;

    // One call per visible line, plus the bounded windows the statement
    // highlight and the bracket scan cost. A frame that touched the buffer
    // would be a hundred thousand.
    assert!(
        per_frame > 0 && per_frame < 200,
        "one frame lexed {per_frame} lines of a hundred thousand"
    );
}

/// Regression: the bar was handed the scrolled *fraction* where its geometry
/// expects the scrolled *distance* in the same unit as the range, so the thumb
/// sat pinned to the top of the track however far the surface had scrolled. The
/// slip started here and traveled out with every port of the editor.
#[gpui::test]
fn the_thumb_follows_the_scroll(cx: &mut TestAppContext) {
    use gpui::px;
    use rugpui::scrollbar::ScrollbarAxis;

    let (editor, mut cx) = open(&long_script(1_000), cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));
    draw(&mut cx);

    let thumb = |editor: &EditorView| {
        editor
            .scrollbar(ScrollbarAxis::Vertical)
            .and_then(|bar| bar.thumb())
    };
    let at_top = editor
        .read(&mut cx, thumb)
        .expect("a thousand lines outgrow the viewport");
    assert_eq!(at_top.start, px(0.), "an unscrolled thumb sat off the top");

    // Landing the caret on the last line scrolls the surface to its end, and
    // the thumb has to arrive there with it: at the far end of its track, not
    // a fraction-of-a-pixel below the top.
    editor.update(&mut cx, |editor, cx| {
        let end = editor.text().len();
        editor.move_to(end, cx);
    });
    draw(&mut cx);

    let at_bottom = editor
        .read(&mut cx, thumb)
        .expect("the surface still outgrows the viewport");
    assert!(
        at_bottom.start > at_top.start + px(10.),
        "the thumb barely moved for a scroll to the end: {:?}",
        at_bottom.start
    );
}

/// A wheel over an editor inside a scrolling form is the editor's until the
/// editor runs out, and only then the form's: never both at once.
#[gpui::test]
fn the_wheel_scrolls_an_editor_before_the_form_around_it(cx: &mut TestAppContext) {
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, ScrollHandle, point};
    use rugpui::scrollbar::ScrollbarAxis;

    struct Form {
        editor: Entity<EditorView>,
        scroll: ScrollHandle,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("form")
                .size_full()
                .track_scroll(&self.scroll)
                .overflow_y_scroll()
                .child(div().h(px(200.)).w_full().child(self.editor.clone()))
                .child(div().h(px(5000.)))
        }
    }

    cx.update(rugpui::init);
    cx.update(crate::init);
    let form = ScrollHandle::new();
    let window = cx.add_window({
        let scroll = form.clone();
        move |_, cx| Form {
            editor: cx.new(|cx| {
                let mut editor = EditorView::new(cx);
                editor.set_text(&long_script(100), cx);
                editor
            }),
            scroll,
        }
    });
    let editor = window
        .update(cx, |form, _, _| form.editor.clone())
        .expect("the window is open");
    let mut cx = VisualTestContext::from_window(*window.deref(), cx);
    draw(&mut cx);
    let progress = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| editor.read(cx).scroll_progress(ScrollbarAxis::Vertical))
    };
    let turn = |cx: &mut VisualTestContext, lines: f32| {
        let position = point(px(100.), px(100.));
        cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., lines)),
            ..Default::default()
        });
        cx.run_until_parked();
    };

    turn(&mut cx, -3.);
    let moved = progress(&mut cx);
    assert!(moved > 0. && moved < 1., "the editor is at {moved}");
    assert_eq!(form.offset().y, px(0.), "the form moved with the editor");

    turn(&mut cx, -1_000.);
    assert_eq!(progress(&mut cx), 1.);
    assert_eq!(form.offset().y, px(0.), "the form moved with the editor");

    turn(&mut cx, -3.);
    assert!(
        form.offset().y < px(0.),
        "an editor at its end kept the wheel"
    );
}

#[gpui::test]
fn wheel_scrolls_report_progress_and_linked_updates_do_not_echo(cx: &mut TestAppContext) {
    use crate::EditorScrollEvent;
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, TouchPhase, point};
    use rugpui::scrollbar::ScrollbarAxis;

    let (editor, mut cx) = open(&long_script(1_000), cx);
    let events = Rc::new(RefCell::new(Vec::new()));
    let observed = events.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&editor.editor, move |_, event: &EditorScrollEvent, _| {
            observed.borrow_mut().push(*event);
        })
    });
    let position = editor.read(&mut cx, |editor| editor.layout.bounds.unwrap().center());
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Lines(point(0., -3.)),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    });
    cx.run_until_parked();
    let progress = editor.read(&mut cx, |editor| {
        editor.scroll_progress(ScrollbarAxis::Vertical)
    });
    assert!(progress > 0. && progress < 1.);
    assert_eq!(
        *events.borrow(),
        vec![EditorScrollEvent {
            axis: ScrollbarAxis::Vertical,
            progress
        }]
    );

    let selection = editor.read(&mut cx, EditorView::selection);
    editor.update(&mut cx, |editor, cx| {
        editor.set_scroll_progress(ScrollbarAxis::Vertical, 2., cx);
        editor.set_scroll_progress(ScrollbarAxis::Vertical, f32::NAN, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        editor.read(&mut cx, |editor| editor
            .scroll_progress(ScrollbarAxis::Vertical)),
        1.
    );
    assert_eq!(
        events.borrow().len(),
        1,
        "a linked update echoed a scroll event"
    );
    assert_eq!(editor.read(&mut cx, EditorView::selection), selection);
    assert!(!editor.read(&mut cx, EditorView::is_dirty));
}

#[gpui::test]
fn dragging_a_thumb_only_scrolls_its_own_editor(cx: &mut TestAppContext) {
    use crate::EditorScrollEvent;
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point};
    use rugpui::scrollbar::ScrollbarAxis;

    struct SplitHarness {
        editors: [Entity<EditorView>; 2],
    }
    impl Render for SplitHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().children(
                self.editors
                    .iter()
                    .map(|editor| div().flex_1().min_w_0().h_full().child(editor.clone())),
            )
        }
    }
    cx.update(rugpui::init);
    cx.update(crate::init);
    let window = cx.add_window(|_, cx| SplitHarness {
        editors: std::array::from_fn(|_| {
            cx.new(|cx| {
                let mut editor = EditorView::new(cx);
                editor.set_text(&long_script(1_000), cx);
                editor
            })
        }),
    });
    let editors = window
        .update(cx, |view, _, _| view.editors.clone())
        .unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    draw(&mut cx);
    let events = Rc::new(RefCell::new(Vec::new()));
    let observed = events.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&editors[0], move |_, event: &EditorScrollEvent, _| {
            observed.borrow_mut().push(*event);
        })
    });
    let (start, end) = cx.update(|_, cx| {
        let bounds = editors[0].read(cx).layout.bounds.unwrap();
        (
            point(bounds.right() - px(3.), bounds.top() + px(5.)),
            point(bounds.right() - px(3.), bounds.center().y),
        )
    });
    cx.simulate_mouse_move(start, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_event(MouseDownEvent {
        position: start,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_mouse_move(
        start + point(px(0.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_event(MouseUpEvent {
        position: end,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let progress = editors[0].read(cx).scroll_progress(ScrollbarAxis::Vertical);
        assert!(progress > 0.1);
        assert_eq!(
            events.borrow().last(),
            Some(&EditorScrollEvent {
                axis: ScrollbarAxis::Vertical,
                progress,
            })
        );
        assert_eq!(
            editors[1].read(cx).scroll_progress(ScrollbarAxis::Vertical),
            0.
        );
    });
}

#[gpui::test]
fn one_keystroke_in_a_hundred_thousand_lines_relexes_a_constant_number(cx: &mut TestAppContext) {
    let (editor, mut cx) = open(&long_script(100_000), cx);
    editor.update(&mut cx, |editor, cx| {
        let at = editor.buffer().line_start(50_000) + 7;
        editor.move_to(at, cx);
    });
    draw(&mut cx);

    // Two runs of different lengths with the same surroundings, so that the
    // frame the harness draws around them cancels out and what is left is the
    // marginal cost of one keystroke.
    let mut count = |presses: usize| {
        let before = editor.read(&mut cx, |editor| editor.syntax().lex_calls());
        editor.with_window(&mut cx, |editor, window, cx| {
            for _ in 0..presses {
                editor.replace_text_in_range(None, "x", window, cx);
            }
        });
        editor.read(&mut cx, |editor| editor.syntax().lex_calls()) - before
    };
    let short = count(100);
    let long = count(1_000);
    let per_keystroke = (long - short) / 900;

    assert!(
        per_keystroke <= 3,
        "one keystroke re-lexed {per_keystroke} lines of a hundred thousand"
    );
}

/// A wall-clock benchmark, and so not part of the ordinary run: a loaded CI
/// machine can stall any 500 keystrokes past the bound without anything being
/// wrong. The deterministic half of the same promise — that one keystroke
/// re-lexes a constant number of lines however long the buffer — is held by
/// [`one_keystroke_in_a_hundred_thousand_lines_relexes_a_constant_number`]
/// above; run this one with `--ignored` to time the rest of the edit path.
#[gpui::test]
#[ignore = "wall-clock benchmark; run with --ignored"]
fn typing_in_a_hundred_thousand_lines_stays_quick(cx: &mut TestAppContext) {
    let (editor, mut cx) = open(&long_script(100_000), cx);
    editor.update(&mut cx, |editor, cx| {
        let at = editor.buffer().line_start(50_000) + 7;
        editor.move_to(at, cx);
    });

    let started = std::time::Instant::now();
    editor.with_window(&mut cx, |editor, window, cx| {
        for _ in 0..500 {
            editor.replace_text_in_range(None, "x", window, cx);
        }
    });
    let each = started.elapsed() / 500;

    // Generous by two orders of magnitude against what it measures, because
    // this runs on whatever machine CI has; what it is really holding down is
    // that nothing on the edit path is linear in the buffer.
    assert!(
        each < std::time::Duration::from_millis(1),
        "a keystroke took {each:?}"
    );
}

#[gpui::test]
fn setting_the_text_clears_the_history_and_the_dirty_flag(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1", cx);
    cx.simulate_input("x");
    assert!(editor.read(&mut cx, |editor| editor.is_dirty()));

    editor.update(&mut cx, |editor, cx| editor.set_text("select 2", cx));
    assert!(!editor.read(&mut cx, |editor| editor.is_dirty()));
    cx.simulate_keystrokes("cmd-z ctrl-z");
    assert_eq!(editor.text(&mut cx), "select 2", "undo does not cross it");
}

// --- the mouse ---------------------------------------------------------------

#[gpui::test]
fn a_double_click_selects_a_word_and_a_triple_click_a_line(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Point, px};

    let (editor, mut cx) = open("select count from t\nsecond line", cx);
    draw(&mut cx);

    let line_height = editor.read(&mut cx, |editor| editor.layout.line_height);
    let gutter = editor.read(&mut cx, |editor| editor.layout.gutter);
    let position = Point {
        // Somewhere inside `count`, which starts at column seven.
        x: gutter + px(70.),
        y: line_height / 2.,
    };
    let click = |cx: &mut VisualTestContext, count: usize| {
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: count,
        });
        cx.run_until_parked();
    };

    click(&mut cx, 2);
    let word = editor.read(&mut cx, EditorView::selection);
    assert!(!word.is_empty(), "a double click selects something");
    assert!(
        word.start >= 7 && word.end <= 19,
        "and it is on the first line: {word:?}"
    );

    click(&mut cx, 3);
    assert_eq!(
        editor.read(&mut cx, EditorView::selection),
        0..20,
        "a triple click takes the whole line"
    );
}

/// A right click asks the host for a menu and leaves the selection alone —
/// which is the whole point, since the menu is usually raised over a selection
/// in order to copy or run it.
#[gpui::test]
fn a_right_click_asks_for_a_menu_without_moving_the_caret(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Point, px};

    let (editor, mut cx) = open("select count from t\nsecond line", cx);
    draw(&mut cx);

    editor.update(&mut cx, |editor, cx| editor.select_range(7..12, cx));
    assert!(editor.read(&mut cx, EditorView::has_selection));
    editor.drain_events();

    // On the second line, well outside the selection.
    let line_height = editor.read(&mut cx, |editor| editor.layout.line_height);
    let gutter = editor.read(&mut cx, |editor| editor.layout.gutter);
    let position = Point {
        x: gutter + px(30.),
        y: line_height * 1.5,
    };
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Right,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Right,
        click_count: 1,
    });
    cx.run_until_parked();

    assert_eq!(
        editor.drain_events(),
        vec![EditorEvent::ContextMenu { position }],
        "the press was not reported in window coordinates"
    );
    assert_eq!(
        editor.read(&mut cx, EditorView::selection),
        7..12,
        "a right click moved the selection"
    );
    assert!(
        editor.with_window(&mut cx, |editor, window, _| editor.is_focused(window)),
        "a right click did not take the focus"
    );
}

#[gpui::test]
fn the_gutter_marks_keep_one_verdict_per_line(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("one\ntwo\nthree\n", cx);

    editor.update(&mut cx, |editor, cx| {
        editor.set_marks(
            vec![
                (2, MarkKind::Warning),
                (0, MarkKind::Warning),
                // The same line twice, and the error is the one that has to be
                // fixed first, so it is the one that survives.
                (0, MarkKind::Error),
                // Past the end of the buffer: kept rather than dropped, because
                // a diagnostic computed on a background task may describe a
                // buffer that has since been shortened.
                (9, MarkKind::Error),
            ],
            cx,
        );
    });

    assert_eq!(
        editor.read(&mut cx, |editor| editor.marks().to_vec()),
        vec![
            (0, MarkKind::Error),
            (2, MarkKind::Warning),
            (9, MarkKind::Error)
        ]
    );
    assert_eq!(
        editor.read(&mut cx, |editor| editor.mark_on(0)),
        Some(MarkKind::Error)
    );
    assert_eq!(editor.read(&mut cx, |editor| editor.mark_on(1)), None);

    // The marks are drawn, which is the half a unit test cannot see; what it
    // can see is that drawing them does not panic over the line past the end.
    draw(&mut cx);
}

#[gpui::test]
fn an_intercepted_key_is_handed_over_instead_of_acted_on(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("one\ntwo\n", cx);
    editor.update(&mut cx, |editor, cx| {
        editor.move_to(0, cx);
    });
    editor.drain_events();

    // Off: the five keys are the editor's own.
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(editor.caret(&mut cx), 4, "the caret did not move a line");
    assert!(
        !editor
            .drain_events()
            .iter()
            .any(|event| matches!(event, EditorEvent::Intercepted(_))),
        "a key was handed over with no popup asking for it"
    );

    // On: the host gets them, and the buffer is left alone.
    editor.update(&mut cx, |editor, _cx| editor.set_intercept(true));
    let before = editor.text(&mut cx);
    cx.simulate_keystrokes("down up enter tab escape");
    cx.run_until_parked();
    assert_eq!(
        editor.drain_events(),
        vec![
            EditorEvent::Intercepted(NavKey::Down),
            EditorEvent::Intercepted(NavKey::Up),
            EditorEvent::Intercepted(NavKey::Enter),
            EditorEvent::Intercepted(NavKey::Tab),
            EditorEvent::Intercepted(NavKey::Escape),
        ]
    );
    assert_eq!(editor.text(&mut cx), before, "an intercepted key edited");
    assert_eq!(
        editor.caret(&mut cx),
        4,
        "an intercepted key moved the caret"
    );

    // The find bar still owns Escape while it is open, popup or no popup.
    // Both chords, as every shortcut in this file sends them: each platform
    // acts on the one it binds and lets the other fall through.
    cx.simulate_keystrokes("cmd-f ctrl-f");
    cx.run_until_parked();
    editor.drain_events();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        !editor
            .drain_events()
            .iter()
            .any(|event| matches!(event, EditorEvent::Intercepted(_))),
        "the find bar's Escape was taken by the popup"
    );
}

// --- where the caret is ------------------------------------------------------

#[gpui::test]
fn the_caret_reports_its_place_the_way_a_reader_counts(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("one\ntwo\nthree\n", cx);

    // The very start of the document is line one, column one — not the zero the
    // buffer counts in, which is the whole reason these accessors exist.
    assert_eq!(editor.read(&mut cx, EditorView::caret_position), (1, 1));
    // Four lines: a document ending in a newline has an empty last one, and the
    // caret can be put on it.
    assert_eq!(editor.read(&mut cx, EditorView::line_count), 4);

    // Onto the third line, two graphemes in.
    editor.update(&mut cx, |editor, cx| editor.move_to(10, cx));
    assert_eq!(editor.read(&mut cx, EditorView::caret_position), (3, 3));

    // And the end of the buffer, which is the empty line after the last break.
    editor.update(&mut cx, |editor, cx| {
        let end = editor.text().len();
        editor.move_to(end, cx);
    });
    assert_eq!(editor.read(&mut cx, EditorView::caret_position), (4, 1));
}

#[gpui::test]
fn the_column_counts_graphemes_and_not_bytes(cx: &mut TestAppContext) {
    // Three Hangul syllables of three bytes each, and a family emoji written as
    // three four-byte people joined by two zero-width joiners.
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let (editor, mut cx) = open(&format!("한국어{family}x"), cx);
    editor.update(&mut cx, |editor, cx| {
        let end = editor.text().len();
        editor.move_to(end, cx);
    });

    // Twenty-eight bytes in, and five things a reader would count: three
    // syllables, one family, one `x`. A byte column would say 29.
    assert_eq!(editor.caret(&mut cx), 28);
    assert_eq!(editor.read(&mut cx, EditorView::caret_position), (1, 6));
}

#[gpui::test]
fn an_empty_buffer_is_one_line_with_the_caret_at_its_head(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("", cx);
    assert_eq!(editor.read(&mut cx, EditorView::line_count), 1);
    assert_eq!(editor.read(&mut cx, EditorView::caret_position), (1, 1));
}

#[gpui::test]
fn a_caret_move_is_announced_so_a_host_can_follow_it(cx: &mut TestAppContext) {
    // What a status bar's line number rides on: the editor draws the caret
    // itself, so nothing else would repaint if the move were kept quiet.
    let (editor, mut cx) = open("one\ntwo\n", cx);
    editor.drain_events();

    cx.simulate_keystrokes("down");
    assert_eq!(editor.read(&mut cx, EditorView::caret_position), (2, 1));
    assert!(
        editor
            .drain_events()
            .contains(&EditorEvent::SelectionChanged)
    );
}

// --- the palette -------------------------------------------------------------

#[gpui::test]
fn a_pushed_palette_is_what_the_editor_draws_in(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;", cx);
    cx.update(|_, cx| rugpui::set_editor_theme(EditorTheme::one_light(), cx));
    draw(&mut cx);
    assert_eq!(
        cx.update(|_, cx| editor.editor.read(cx).palette(cx)),
        EditorTheme::one_light(),
        "with nothing pushed in, the application's palette is the answer"
    );

    editor.update(&mut cx, |editor, cx| {
        editor.set_palette(Some(EditorTheme::dracula()), cx);
    });
    draw(&mut cx);
    assert_eq!(
        cx.update(|_, cx| editor.editor.read(cx).palette(cx)),
        EditorTheme::dracula()
    );

    // The application-wide palette moving under an override changes nothing.
    cx.update(|_, cx| rugpui::set_editor_theme(EditorTheme::gruvbox_dark(), cx));
    draw(&mut cx);
    assert_eq!(
        cx.update(|_, cx| editor.editor.read(cx).palette(cx)),
        EditorTheme::dracula()
    );

    // And handing the question back picks the application's up again.
    editor.update(&mut cx, |editor, cx| editor.set_palette(None, cx));
    draw(&mut cx);
    assert_eq!(
        cx.update(|_, cx| editor.editor.read(cx).palette(cx)),
        EditorTheme::gruvbox_dark()
    );
}

#[gpui::test]
fn pushing_the_same_palette_again_repaints_nothing(cx: &mut TestAppContext) {
    // The host is free to push its palette in on every frame, which is how it
    // keeps up with a scheme that can change under it.
    let (editor, mut cx) = open("select 1;", cx);
    editor.update(&mut cx, |editor, cx| {
        editor.set_palette(Some(EditorTheme::dracula()), cx);
    });
    draw(&mut cx);

    let notified = Rc::new(RefCell::new(0_usize));
    let observation = cx.update(|_, cx| {
        let seen = notified.clone();
        cx.observe(&editor.editor, move |_, _| *seen.borrow_mut() += 1)
    });
    editor.update(&mut cx, |editor, cx| {
        editor.set_palette(Some(EditorTheme::dracula()), cx);
    });
    cx.run_until_parked();
    assert_eq!(
        *notified.borrow(),
        0,
        "an unchanged palette asked for a frame"
    );

    // And the other half of the same claim, so that the silence above is the
    // guard doing its work rather than the observation never firing at all.
    editor.update(&mut cx, |editor, cx| {
        editor.set_palette(Some(EditorTheme::one_light()), cx);
    });
    cx.run_until_parked();
    drop(observation);
    assert!(
        *notified.borrow() > 0,
        "a changed palette asked for no frame"
    );
}

// --- the font ----------------------------------------------------------------

/// The row pitch the tests push in with a size, which is a host's choice and
/// not this crate's — see [`EditorView::set_font`].
const TEST_LINE_HEIGHT_RATIO: f32 = 1.3;

/// The width line zero was last shaped at, and the row pitch it was drawn at.
fn shaped_geometry(editor: &Handles, cx: &mut VisualTestContext) -> (Pixels, Pixels) {
    editor.read(cx, |editor| {
        let width = editor
            .layout
            .lines
            .iter()
            .find_map(|(line, drawn)| (*line == 0).then_some(drawn.shaped.width()))
            .expect("the first line was drawn");
        (width, editor.layout.line_height)
    })
}

/// Pushes `size` in, with the row pitch a host would derive from it.
fn push_font(editor: &Handles, cx: &mut VisualTestContext, size: f32) {
    editor.update(cx, |editor, cx| {
        editor.set_font(
            font("Consolas"),
            px(size),
            px(size * TEST_LINE_HEIGHT_RATIO),
            cx,
        );
    });
}

/// A host that owns the font — one whose editor has to match a terminal beside
/// it — pushes it in, so what has to hold is that doing so reaches the
/// measuring rather than only the drawing.
#[gpui::test]
fn the_injected_font_size_reaches_the_shaping_and_the_row_pitch(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 22", cx);

    push_font(&editor, &mut cx, 10.);
    draw(&mut cx);
    let (narrow, short) = shaped_geometry(&editor, &mut cx);

    push_font(&editor, &mut cx, 20.);
    draw(&mut cx);
    let (wide, tall) = shaped_geometry(&editor, &mut cx);

    // Both, and by the same factor: the glyphs and the rows they sit on are
    // derived from the one size, so a caret placed against the shaped text
    // lands on the glyph it points at instead of beside it.
    assert!(
        wide > narrow * 1.9,
        "the text did not grow: {narrow:?} -> {wide:?}"
    );
    assert!(
        tall > short * 1.9,
        "the rows did not grow: {short:?} -> {tall:?}"
    );

    // And handing the question back to the window undoes it.
    editor.update(&mut cx, |editor, cx| editor.clear_font(cx));
    draw(&mut cx);
    assert_ne!(shaped_geometry(&editor, &mut cx), (wide, tall));
}

/// Hit testing reads the shaped lines of the last frame, so a click has to
/// follow the injected size without anything else being told about it.
#[gpui::test]
fn a_click_lands_on_the_column_the_injected_size_puts_under_it(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Point};

    let (editor, mut cx) = open("select 22", cx);
    push_font(&editor, &mut cx, 20.);
    draw(&mut cx);

    // The headless text system advances every character by six tenths of the
    // font size, which is what makes the column arithmetic here exact.
    let advance = px(12.);
    let gutter = editor.read(&mut cx, |editor| editor.layout.gutter);
    let line_height = editor.read(&mut cx, |editor| editor.layout.line_height);
    let position = Point {
        // Just past the middle of the fourth character, so the nearest boundary
        // is unambiguous.
        x: gutter + advance * 3.2,
        y: line_height / 2.,
    };
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
    });
    cx.run_until_parked();

    assert_eq!(editor.caret(&mut cx), 3, "the click missed its column");
}

/// The host pushes the font every frame, exactly as it pushes the palette, so
/// an unchanged one has to cost nothing.
#[gpui::test]
fn pushing_the_same_font_again_repaints_nothing(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 22", cx);
    push_font(&editor, &mut cx, 20.);
    draw(&mut cx);
    let before = shaped_geometry(&editor, &mut cx);

    let notified = Rc::new(RefCell::new(0_usize));
    let observation = cx.update(|_, cx| {
        let seen = notified.clone();
        cx.observe(&editor.editor, move |_, _| *seen.borrow_mut() += 1)
    });
    push_font(&editor, &mut cx, 20.);
    cx.run_until_parked();

    assert_eq!(*notified.borrow(), 0, "an unchanged font asked for a frame");
    assert_eq!(
        shaped_geometry(&editor, &mut cx),
        before,
        "an unchanged font reshaped the text"
    );

    // And the other half of the same claim, so that the silence above is the
    // guard doing its work rather than the observation never firing at all.
    push_font(&editor, &mut cx, 21.);
    cx.run_until_parked();
    drop(observation);
    assert!(*notified.borrow() > 0, "a changed font asked for no frame");
}

// --- what the find bar is called ---------------------------------------------

#[gpui::test]
fn the_find_bar_shows_the_words_the_host_gave_it(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;", cx);

    // Nothing by default: this crate holds no strings a translator could reach.
    let (query, replacement) = editor.read(&mut cx, EditorView::find_inputs);
    let placeholders = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            (
                query.read(cx).current_placeholder().to_string(),
                replacement.read(cx).current_placeholder().to_string(),
            )
        })
    };
    assert_eq!(placeholders(&mut cx), (String::new(), String::new()));

    editor.update(&mut cx, |editor, cx| {
        editor.find_labels("찾기", "바꾸기", cx);
    });
    cx.simulate_keystrokes("cmd-h ctrl-h");
    draw(&mut cx);
    assert_eq!(
        placeholders(&mut cx),
        ("찾기".to_owned(), "바꾸기".to_owned())
    );

    // Callable again, because the fields outlive the locale they were built
    // under.
    editor.update(&mut cx, |editor, cx| {
        editor.find_labels("Find", "Replace", cx);
    });
    assert_eq!(
        placeholders(&mut cx),
        ("Find".to_owned(), "Replace".to_owned())
    );
}

#[gpui::test]
fn an_edit_menu_reaches_both_of_the_find_bar_s_fields(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1;", cx);
    let (query, replacement) = editor.read(&mut cx, EditorView::find_inputs);

    let notified = Rc::new(RefCell::new(0_usize));
    let observations = cx.update(|_, cx| {
        [&query, &replacement].map(|input| {
            let seen = notified.clone();
            cx.observe(input, move |_, _| *seen.borrow_mut() += 1)
        })
    });
    editor.update(&mut cx, |editor, cx| {
        editor.input_menu(
            |_cx| rugpui::InputMenuLabels {
                cut: "잘라내기".into(),
                copy: "복사".into(),
                paste: "붙여넣기".into(),
                select_all: "모두 선택".into(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    drop(observations);
    assert_eq!(*notified.borrow(), 2, "the menu did not reach both fields");

    // And the bar still draws with one attached.
    cx.simulate_keystrokes("cmd-h ctrl-h");
    draw(&mut cx);
}

// --- word wrap ---------------------------------------------------------------

/// A line long enough to break several times in the 1920 px test window, and
/// the two-line buffer it sits at the top of.
fn wrapped(cx: &mut TestAppContext) -> (Handles, VisualTestContext, String) {
    let long = format!("select {}from orders", "column_name, ".repeat(40));
    let text = format!("{long}\nsecond line");
    let (editor, mut cx) = open(&text, cx);
    draw(&mut cx);
    editor.update(&mut cx, |editor, cx| editor.set_word_wrap(true, cx));
    draw(&mut cx);
    (editor, cx, long)
}

/// Where the first line breaks, as byte offsets, once it has been measured.
fn breaks(editor: &Handles, cx: &mut VisualTestContext) -> Vec<usize> {
    editor.read(cx, |editor| {
        editor
            .wrap
            .breaks(0)
            .iter()
            .map(|at| *at as usize)
            .collect()
    })
}

#[gpui::test]
fn word_wrap_is_off_until_it_is_asked_for(cx: &mut TestAppContext) {
    let (editor, mut cx) = open("select 1", cx);
    assert!(!editor.read(&mut cx, EditorView::is_word_wrap));
    editor.update(&mut cx, |editor, cx| editor.set_word_wrap(true, cx));
    assert!(editor.read(&mut cx, EditorView::is_word_wrap));
}

#[gpui::test]
fn a_long_line_takes_as_many_rows_as_it_needs(cx: &mut TestAppContext) {
    let (editor, mut cx, _) = wrapped(cx);
    let breaks = breaks(&editor, &mut cx);
    assert!(
        breaks.len() >= 2,
        "the line broke {} times in a 1920 px window",
        breaks.len()
    );
    editor.read(&mut cx, |editor| {
        assert_eq!(editor.wrap.rows_in(0), breaks.len() + 1);
        assert_eq!(editor.wrap.rows_in(1), 1, "the short line is one row");
        assert_eq!(editor.wrap.total_rows(2), breaks.len() + 2);
        assert_eq!(editor.wrap.first_row(1), breaks.len() + 1);
    });
}

#[gpui::test]
fn a_break_falls_on_a_word_boundary(cx: &mut TestAppContext) {
    let (editor, mut cx, long) = wrapped(cx);
    for at in breaks(&editor, &mut cx) {
        assert_eq!(
            &long[at - 1..at],
            " ",
            "the row that begins at {at} began mid-word"
        );
    }
}

#[gpui::test]
fn down_walks_the_rows_of_a_wrapped_line(cx: &mut TestAppContext) {
    let (editor, mut cx, _) = wrapped(cx);
    let breaks = breaks(&editor, &mut cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));

    // Down from the head of the line lands on the head of its second row,
    // rather than on the line below it.
    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), breaks[0]);
    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), breaks[1]);
    cx.simulate_keystrokes("up up");
    assert_eq!(editor.caret(&mut cx), 0);

    // And the goal column is the column of the row, not of the line.
    editor.update(&mut cx, |editor, cx| editor.move_to(4, cx));
    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), breaks[0] + 4);
}

#[gpui::test]
fn down_off_the_last_row_reaches_the_next_line(cx: &mut TestAppContext) {
    let (editor, mut cx, long) = wrapped(cx);
    let rows = breaks(&editor, &mut cx).len() + 1;
    editor.update(&mut cx, |editor, cx| editor.move_to(0, cx));
    cx.simulate_keystrokes(&"down ".repeat(rows));
    assert_eq!(
        editor.caret(&mut cx),
        long.len() + 1,
        "the head of the second line"
    );
}

#[gpui::test]
fn home_and_end_are_the_ends_of_the_row(cx: &mut TestAppContext) {
    let (editor, mut cx, long) = wrapped(cx);
    let breaks = breaks(&editor, &mut cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(breaks[0] + 4, cx));

    cx.simulate_keystrokes("home");
    assert_eq!(editor.caret(&mut cx), breaks[0], "the head of the row");
    cx.simulate_keystrokes("end");
    let end = editor.caret(&mut cx);
    assert!(
        end > breaks[0] && end < breaks[1],
        "the end of the row, at {end}"
    );
    assert!(
        !long[..end].ends_with(' '),
        "the space the break was taken at is not where End goes"
    );

    // The last row still ends where the line does.
    editor.update(&mut cx, |editor, cx| {
        editor.move_to(*breaks.last().expect("a break") + 2, cx);
    });
    cx.simulate_keystrokes("end");
    assert_eq!(editor.caret(&mut cx), long.len());
}

#[gpui::test]
fn a_page_is_a_screenful_of_rows(cx: &mut TestAppContext) {
    // Long enough that a page of rows lands inside the buffer rather than at
    // the end of it.
    let long = format!("select {}from orders\n", "column_name, ".repeat(40));
    let (editor, mut cx) = open(&long.repeat(60), cx);
    draw(&mut cx);
    editor.update(&mut cx, |editor, cx| {
        editor.set_word_wrap(true, cx);
        editor.move_to(0, cx);
    });
    draw(&mut cx);

    cx.simulate_keystrokes("pagedown");
    let caret = editor.caret(&mut cx);
    let rows = editor.read(&mut cx, |editor| editor.wrap.rows_in(0));
    let (line, row) = editor.read(&mut cx, |editor| {
        (editor.buffer().line_of(caret), editor.row_of(caret))
    });
    // A page is a screenful of rows, so it lands partway down a line rather
    // than on one: with every line three rows tall, a page of rows is not a
    // whole number of lines.
    assert!(caret > 0 && row > 0, "a page down went nowhere");
    assert!(
        row > rows && row < 60 * rows,
        "a page down of {row} rows went nowhere or overshot"
    );
    assert!(line < 60);
    assert_eq!(
        editor.read(&mut cx, |editor| {
            let (line, sub) = (line, row - editor.wrap.first_row(line));
            editor.row_span(line, sub).start
        }),
        caret,
        "the caret kept its goal column of zero, so it is at the head of a row"
    );

    cx.simulate_keystrokes("pageup");
    assert_eq!(editor.caret(&mut cx), 0, "and back to the top");
}

#[gpui::test]
fn wrapping_takes_the_horizontal_scroll_away(cx: &mut TestAppContext) {
    use rugpui::scrollbar::ScrollbarAxis;

    let (editor, mut cx) = open(
        &format!("select {}from orders", "column_name, ".repeat(40)),
        cx,
    );
    draw(&mut cx);
    // Unwrapped, the line runs off to the right and there is a bar for it.
    editor.update(&mut cx, |editor, cx| {
        editor.move_to(editor.buffer().len(), cx);
        cx.notify();
    });
    draw(&mut cx);
    assert!(
        editor.read(&mut cx, |editor| editor.scroll_offset().x) > px(0.),
        "the caret at the end of a long line scrolled the view sideways"
    );
    assert!(editor.read(&mut cx, |editor| {
        editor.scrollbar(ScrollbarAxis::Horizontal).is_some()
    }));

    editor.update(&mut cx, |editor, cx| editor.set_word_wrap(true, cx));
    draw(&mut cx);
    assert_eq!(
        editor.read(&mut cx, |editor| editor.scroll_offset().x),
        px(0.)
    );
    assert!(
        editor.read(&mut cx, |editor| editor
            .scrollbar(ScrollbarAxis::Horizontal)
            .is_none()),
        "a wrapped buffer has nothing to scroll to sideways"
    );
}

#[gpui::test]
fn a_click_lands_on_the_row_it_was_aimed_at(cx: &mut TestAppContext) {
    use gpui::Point;

    let (editor, mut cx, _) = wrapped(cx);
    let breaks = breaks(&editor, &mut cx);
    let (line_height, gutter) = editor.read(&mut cx, |editor| {
        (editor.layout.line_height, editor.layout.gutter)
    });

    // The head of the second row of the first line.
    let at = editor.read(&mut cx, |editor| {
        editor.offset_for_position(Point {
            x: gutter + px(1.),
            y: line_height * 1.5,
        })
    });
    assert_eq!(at, breaks[0]);

    // And past the right edge of it, which is the end of that row and not the
    // end of the line.
    let at = editor.read(&mut cx, |editor| {
        editor.offset_for_position(Point {
            x: px(4000.),
            y: line_height * 1.5,
        })
    });
    assert!(
        at > breaks[0] && at < breaks[1],
        "clicked off the row: {at}"
    );
}

#[gpui::test]
fn editing_re_measures_the_line_it_touched_and_no_others(cx: &mut TestAppContext) {
    let (editor, mut cx) = open(&long_script(10_000), cx);
    editor.update(&mut cx, |editor, cx| {
        editor.set_word_wrap(true, cx);
        editor.move_to(editor.buffer().line_start(5_000) + 7, cx);
    });
    draw(&mut cx);

    // The first pass measures the whole buffer, once.
    let measured = editor.read(&mut cx, |editor| editor.wrap.measures());
    assert!(
        measured >= 10_000,
        "turning wrapping on measured {measured} of ten thousand lines"
    );
    draw(&mut cx);
    assert_eq!(
        editor.read(&mut cx, |editor| editor.wrap.measures()),
        measured,
        "an idle frame measured a line again"
    );

    cx.simulate_input("x");
    draw(&mut cx);
    assert_eq!(
        editor.read(&mut cx, |editor| editor.wrap.measures()) - measured,
        1,
        "a keystroke re-measured more than the line it was typed on"
    );

    // A newline is two: the line it split and the one it made.
    cx.simulate_keystrokes("enter");
    draw(&mut cx);
    assert_eq!(
        editor.read(&mut cx, |editor| editor.wrap.measures()) - measured,
        3
    );
}

#[gpui::test]
fn turning_wrapping_off_puts_the_lines_back(cx: &mut TestAppContext) {
    let (editor, mut cx, long) = wrapped(cx);
    editor.update(&mut cx, |editor, cx| editor.set_word_wrap(false, cx));
    draw(&mut cx);

    editor.read(&mut cx, |editor| {
        assert_eq!(editor.wrap.rows_in(0), 1);
        assert_eq!(editor.wrap.total_rows(2), 2);
    });
    // And every key is back to counting lines.
    editor.update(&mut cx, |editor, cx| editor.move_to(4, cx));
    cx.simulate_keystrokes("end");
    assert_eq!(editor.caret(&mut cx), long.len());
    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), long.len() + 1 + 11);
}

/// Everything the caret can be sent through, over a buffer whose lines all
/// wrap, to hold down that no row arithmetic can be handed a row that is not
/// there.
#[gpui::test]
fn a_wrapped_buffer_survives_being_driven_about(cx: &mut TestAppContext) {
    let long = format!("select {}from orders\n", "column_name, ".repeat(40));
    let (editor, mut cx) = open(&long.repeat(8), cx);
    draw(&mut cx);
    editor.update(&mut cx, |editor, cx| editor.set_word_wrap(true, cx));
    draw(&mut cx);

    cx.simulate_keystrokes(
        "down down end shift-down shift-end home up pagedown pageup ctrl-end cmd-end",
    );
    cx.simulate_input("x");
    cx.simulate_keystrokes("enter backspace cmd-z ctrl-z");
    draw(&mut cx);

    let caret = editor.caret(&mut cx);
    editor.read(&mut cx, |editor| {
        assert!(caret <= editor.buffer().len());
        assert_eq!(editor.scroll_offset().x, px(0.));
        assert!(editor.row_of(caret) < editor.wrap.total_rows(editor.line_count()));
        assert!(editor.caret_bounds().is_some() || editor.row_of(caret) > 40);
    });
}

#[gpui::test]
fn selection_tracks_outside_the_editor_and_stops_after_release(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};
    let (editor, mut cx) = open("select count from t", cx);
    draw(&mut cx);
    let position = editor.read(&mut cx, |editor| {
        point(
            editor.layout.gutter + px(1.),
            editor.layout.line_height / 2.,
        )
    });
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseExitEvent {
        position,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    let outside = point(px(2000.), position.y);
    cx.simulate_event(MouseMoveEvent {
        position: outside,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    assert_eq!(editor.read(&mut cx, EditorView::selection), 0..19);
    cx.simulate_event(MouseMoveEvent {
        position: point(px(-100.), position.y),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    assert_eq!(editor.read(&mut cx, EditorView::selection), 0..0);
    cx.simulate_event(MouseUpEvent {
        position: outside,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
    });
    cx.simulate_event(MouseMoveEvent {
        position: outside,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    assert_eq!(editor.read(&mut cx, EditorView::selection), 0..0);
}

// --- tabs --------------------------------------------------------------------

/// Opens `text` in the pushed 20 px font, drawn, and answers the advance of one
/// character in it.
///
/// The headless text system advances every character by six tenths of the
/// font size, a tab included, which is what makes the column arithmetic below
/// exact — and what made a tab one column wide before it was expanded.
fn open_tabbed(text: &str, cx: &mut TestAppContext) -> (Handles, VisualTestContext, Pixels) {
    let (editor, mut cx) = open_with_highlighter(text, None, cx);
    push_font(&editor, &mut cx, 20.);
    draw(&mut cx);
    (editor, cx, px(12.))
}

/// The x of byte `column` of `line`, as it was drawn last frame.
fn x_of(editor: &Handles, cx: &mut VisualTestContext, line: usize, column: usize) -> Pixels {
    editor.read(cx, |editor| {
        editor
            .layout
            .drawn(line)
            .expect("the line was drawn")
            .x_for(column)
    })
}

/// Clicks at `x` past the gutter on the first line.
fn click_at(editor: &Handles, cx: &mut VisualTestContext, x: Pixels) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Point};

    let (gutter, line_height) = editor.read(cx, |editor| {
        (editor.layout.gutter, editor.layout.line_height)
    });
    let position = Point {
        x: gutter + x,
        y: line_height / 2.,
    };
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_tab_is_drawn_to_the_next_tab_stop(cx: &mut TestAppContext) {
    let (editor, mut cx, advance) = open_tabbed("\tx\nab\ty\nabcd\tz", cx);
    assert_eq!(editor.read(&mut cx, EditorView::tab_width), 4);

    // Four columns from the head of the line, two after "ab", and a whole stop
    // after "abcd", which is already on one.
    assert_eq!(x_of(&editor, &mut cx, 0, 1), advance * 4.);
    assert_eq!(x_of(&editor, &mut cx, 1, 3), advance * 4.);
    assert_eq!(x_of(&editor, &mut cx, 2, 5), advance * 8.);
    // And the character after the tab is one column further on.
    assert_eq!(x_of(&editor, &mut cx, 0, 2), advance * 5.);
}

#[gpui::test]
fn the_tab_width_moves_the_stops_and_leaves_the_text_alone(cx: &mut TestAppContext) {
    let text = "ab\tx";
    let (editor, mut cx, advance) = open_tabbed(text, cx);

    editor.update(&mut cx, |editor, cx| editor.set_tab_width(8, cx));
    draw(&mut cx);
    assert_eq!(x_of(&editor, &mut cx, 0, 3), advance * 8.);

    editor.update(&mut cx, |editor, cx| editor.set_tab_width(2, cx));
    draw(&mut cx);
    assert_eq!(x_of(&editor, &mut cx, 0, 3), advance * 4.);

    // Nothing an editor can be handed is wider than the widest stop, or
    // narrower than one column.
    editor.update(&mut cx, |editor, cx| editor.set_tab_width(0, cx));
    assert_eq!(editor.read(&mut cx, EditorView::tab_width), 1);
    editor.update(&mut cx, |editor, cx| editor.set_tab_width(1000, cx));
    assert_eq!(
        editor.read(&mut cx, EditorView::tab_width),
        crate::MAX_TAB_WIDTH
    );

    assert_eq!(editor.text(&mut cx), text, "the tab is still a tab");
    assert!(!editor.read(&mut cx, EditorView::is_dirty));
}

#[gpui::test]
fn a_click_on_a_tab_lands_on_its_nearer_side(cx: &mut TestAppContext) {
    let (editor, mut cx, advance) = open_tabbed("\tx", cx);

    click_at(&editor, &mut cx, advance * 1.2);
    assert_eq!(
        editor.caret(&mut cx),
        0,
        "the first column is nearer the head"
    );
    click_at(&editor, &mut cx, advance * 3.2);
    assert_eq!(editor.caret(&mut cx), 1, "the third is nearer the end");
    click_at(&editor, &mut cx, advance * 4.8);
    assert_eq!(editor.caret(&mut cx), 2, "past the x after it");
}

#[gpui::test]
fn the_caret_after_a_tab_is_drawn_past_it(cx: &mut TestAppContext) {
    let (editor, mut cx, advance) = open_tabbed("\tx", cx);
    editor.update(&mut cx, |editor, cx| editor.move_to(1, cx));
    draw(&mut cx);

    let (left, gutter) = editor.read(&mut cx, |editor| {
        (
            editor.layout.bounds.expect("drawn").left(),
            editor.layout.gutter,
        )
    });
    let caret = editor
        .read(&mut cx, EditorView::caret_bounds)
        .expect("the caret's line is on screen");
    assert_eq!(caret.left(), left + gutter + advance * 4.);
}

#[gpui::test]
fn up_and_down_aim_for_the_column_a_tab_reaches(cx: &mut TestAppContext) {
    let (editor, mut cx, _) = open_tabbed("\tx\n    y\nab\n\tz", cx);

    // After the tab is column four, which is after the four spaces below it.
    editor.update(&mut cx, |editor, cx| editor.move_to(1, cx));
    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), 7);
    cx.simulate_keystrokes("up");
    assert_eq!(editor.caret(&mut cx), 1);

    // Column two is halfway through the tab under it, and a tie goes past it.
    editor.update(&mut cx, |editor, cx| editor.move_to(11, cx));
    cx.simulate_keystrokes("down");
    assert_eq!(editor.caret(&mut cx), 13);
}

#[gpui::test]
fn a_tabbed_line_wraps_at_the_width_its_tabs_are_drawn(cx: &mut TestAppContext) {
    let long = "ab\t".repeat(300);
    let (editor, mut cx) = open_with_highlighter(&long, None, cx);
    draw(&mut cx);
    editor.update(&mut cx, |editor, cx| editor.set_word_wrap(true, cx));
    draw(&mut cx);

    let narrow = breaks(&editor, &mut cx);
    assert!(narrow.len() >= 2, "the line broke {} times", narrow.len());
    for at in &narrow {
        assert_eq!(
            &long[at - 1..*at],
            "\t",
            "the row that begins at {at} did not begin after a tab"
        );
    }

    // Twice the stop is twice the width, and the map is measured again for it.
    editor.update(&mut cx, |editor, cx| editor.set_tab_width(8, cx));
    draw(&mut cx);
    let wide = breaks(&editor, &mut cx);
    assert!(
        wide.len() > narrow.len() * 3 / 2,
        "{} rows at a stop of eight, {} at four",
        wide.len() + 1,
        narrow.len() + 1
    );
}

/// A line of nothing but indentation has nowhere to break but inside it, and
/// the shaper then breaks partway through a tab's spaces. The tab stays on the
/// row it starts on, and the row after it is still measured from where it is
/// drawn.
#[gpui::test]
fn a_break_inside_a_tab_keeps_the_tab_on_its_first_row(cx: &mut TestAppContext) {
    let long = format!("{}x", "\t".repeat(300));
    let (editor, mut cx) = open_with_highlighter(&long, None, cx);
    draw(&mut cx);
    editor.update(&mut cx, |editor, cx| editor.set_word_wrap(true, cx));
    draw(&mut cx);

    let breaks = breaks(&editor, &mut cx);
    assert!(breaks.len() >= 2, "the line broke {} times", breaks.len());
    assert!(
        breaks.windows(2).all(|pair| pair[0] < pair[1]),
        "{breaks:?}"
    );
    let (left, gutter, line_height) = editor.read(&mut cx, |editor| {
        (
            editor.layout.bounds.expect("drawn").left(),
            editor.layout.gutter,
            editor.layout.line_height,
        )
    });
    // Where the caret at the head of each row is drawn, from the left of the
    // text area.
    let mut leads = Vec::new();
    for at in &breaks {
        editor.update(&mut cx, |editor, cx| editor.move_to(*at, cx));
        draw(&mut cx);
        let caret = editor
            .read(&mut cx, EditorView::caret_bounds)
            .expect("the caret's line is on screen");
        leads.push(caret.left() - left - gutter);
    }
    assert!(
        leads.iter().all(|lead| *lead > px(-0.5)),
        "a caret was drawn left of its row: {leads:?}"
    );
    // At least one break fell partway through a tab, and the rest of that
    // tab's spaces are drawn at the head of the row ahead of the caret.
    assert!(
        leads.iter().any(|lead| *lead > px(1.)),
        "no break fell inside a tab: {breaks:?}"
    );

    // The head of the second row is the row's first offset, whatever is drawn
    // there.
    let at = editor.read(&mut cx, |editor| {
        editor.offset_for_position(gpui::Point {
            x: left + gutter + px(1.),
            y: line_height * 1.5,
        })
    });
    assert_eq!(at, breaks[0]);
}
