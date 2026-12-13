# modal and form_row

A centered dialog panel over a translucent backdrop, plus the labeled row its
body is usually built out of. Reach for `modal` when a decision has to be made
before anything else can happen — a connection to configure, a change to
confirm. `modal` takes the five things every dialog has and returns a `Modal`;
everything beyond them is an opt-in builder method, so a call that sets none
draws and behaves exactly as it always did. `form_row` returns a `FormRow` the
same way.

Source: [modal.rs](../../crates/rugpui/src/modal.rs).

## Signatures

```rust
pub fn modal<E: IntoElement>(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    width: Pixels,
    body: E,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> Modal

pub fn form_row<E: IntoElement>(
    label: impl Into<SharedString>,
    control: E,
) -> FormRow

pub fn fit_label_width<L: AsRef<str>>(
    labels: impl IntoIterator<Item = L>,
    window: &Window,
    cx: &App,
) -> Pixels
```

| parameter | effect |
| --- | --- |
| `id` | Element id of the backdrop; the panel takes `(id, "panel")`. Unique among siblings. |
| `title` | Text of the 44 px header band. |
| `width` | Fixed panel width. The height is the content's, capped by the window: past that the body scrolls, with the overlay bar. |
| `body` | Anything that is an element; converted with `into_any_element()`. |
| `on_dismiss` | Called when the **backdrop** is clicked — and, with `escape_dismisses`, on `Escape`. Clicks on the panel itself are swallowed. |

### `Modal` options

| method | default | effect |
| --- | --- | --- |
| `footer(element)` | none | The dialog's buttons, at the bottom of the panel and outside the body's scroll area: in a window too short for the dialog the footer keeps its place and only the body scrolls. Without one the buttons would scroll away with the body. |
| `initial_focus(&FocusHandle)` | none | Focuses that control as the dialog first appears — the default button, or Cancel when the default would destroy something. The control tracks the handle: `Button::focus_handle(&h)` or a field's own. |
| `autofocus(bool)` | `false` | Focuses the panel itself as it appears, so `Enter`, `Escape` and `Tab` reach the dialog rather than what was focused behind it. Ignored when `initial_focus` is set. |
| `on_confirm(handler)` | none | `Enter` runs it — on the panel, or in a one-line `TextInput` with no `on_submit`. A focused button, checkbox or open dropdown keeps `Enter` for itself. |
| `escape_dismisses(bool)` | `false` | `Escape` with the focus inside the dialog calls `on_dismiss` (through the guard). Off, the key goes on to the host's own bindings, as before. |
| `backdrop_dismisses(bool)` | `true` | Off, a backdrop click does nothing; the backdrop still dims and occludes. |
| `dismiss_guard(Fn(DismissReason, &mut Window, &mut App) -> bool)` | none | Asked before the backdrop or `Escape` dismisses; `false` keeps the dialog. `DismissReason` is `Backdrop` or `Escape`, so a dirty dialog can ignore a stray click and ask before `Escape` discards. |

When the dialog took the focus (`initial_focus` or `autofocus`), it gives the
focus back to whatever had it before once it goes — at once for a dismissal it
performs itself, and when its state is released for one the host performs —
unless the host has focused something else by then. `FocusReturn::capture` /
`restore` is the same for an overlay that is not a `modal`.

### `FormRow` options

| method | effect |
| --- | --- |
| `label_width(Pixels)` | The label column at that width instead of 96 px. Give every row of a form the same one. |
| `stacked(bool)` | The label on its own line above the control, which then takes the full width. |

`fit_label_width(labels, window, cx)` measures a form's labels with the text
system and answers the widest, held between `FORM_LABEL_WIDTH` (96 px) and
`FORM_LABEL_MAX_WIDTH` (200 px) at the UI scale. A form whose labels are all
short keeps the 96 px column it always had.

```rust
let labels = [ts!("host"), ts!("port"), ts!("timeout")];
let width = rugpui::fit_label_width(&labels, window, cx);
form_row(labels[0].clone(), host).label_width(width)
```

## Keyboard navigation

Tab and Shift+Tab wrap among the enabled controls of the topmost modal.
Background controls are skipped. Form controls take tab index `0` by default,
which preserves render order; explicit indices override it. Existing host
focus actions use the same boundary, and unbound Tab works without a dialog
specific key binding. Editors retain their own indent and outdent bindings.
Closing the modal restores the window's normal tab ring.

## Minimal example

The shell's about dialog is the worked example. It builds a `body`, a `title`
and an `on_dismiss` closure, then hangs the modal off a full-size absolutely
positioned root:

```rust
use rugpui::{Button, ButtonVariant, modal};

let this = cx.entity();
let on_dismiss = {
    let this = this.clone();
    move |_window: &mut Window, cx: &mut App| {
        this.update(cx, |dialog, cx| dialog.dismiss(cx));
    }
};

let body = div().flex().flex_col().gap(px(14.)).child(heading);
let close = div().flex().flex_row().justify_end().child(
    Button::new("about-close", "Close")
        .variant(ButtonVariant::Primary)
        .on_click({
            let this = this.clone();
            move |_, _window, cx| {
                this.update(cx, |dialog, cx| dialog.dismiss(cx));
            }
        }),
);

div()
    .id("about-dialog")
    .absolute()
    .inset_0()
    .size_full()
    .track_focus(&self.focus_handle)
    .on_key_down(cx.listener(Self::on_key_down))
    .child(modal("about-modal", title, px(420.), body, on_dismiss).footer(close))
```

## In a short window

The panel is never taller than the window. When the content does not fit, the
body scrolls between the title and the footer, so the buttons stay in view
however small the window gets.

The body keeps its own height and is scrolled whole. Its root may be
`min_h_0()`, so that a part with a scroll area of its own gives up height
before anything else, only when that part is all the root holds or the rest is
a line or two. gpui measures a scroll area by its direct children, so a root
squeezed below its content cuts off what no longer fits instead of letting the
body scroll to it. The same rule holds inside any scroll area: its direct
children keep their own height (`flex_none()` where a flex parent would
shrink them).

With `form_row` in the body:

```rust
use rugpui::form_row;

div()
    .flex()
    .flex_col()
    .gap(px(12.))
    .child(form_row("Name", self.name_input.clone()))
    .child(form_row("Host", self.host_input.clone()))
```

![A connection dialog over a dimmed backdrop](../screenshots/modal/dialog.png)

*`modal("connect", "New connection", px(420.), body, on_dismiss)` with three
`form_row(..)` fields, a checkbox, and the two buttons in its footer. The backdrop
covers the whole window; the card is centered and 420 px wide.*

## Where it must be rendered

The returned element positions itself absolutely (`inset_0`, `size_full`), so it
must be rendered inside a `relative()` — or itself absolutely positioned —
ancestor that spans the window, typically the root element of the view. It
should be the **last** child of that ancestor so that it paints on top of
everything else.

This is the mistake that costs the most time: an absolutely positioned child is
laid out against its nearest positioned parent, so a modal dropped into some
inner panel will fill that panel rather than the window and the backdrop will
stop at the panel's edge.

## State the host keeps

Whether the dialog is open, and everything inside it.

`modal` has no `open` flag: a closed dialog is one that is not in the tree at
all. The host keeps a `bool` (or an `Option<Entity<..>>` for a dialog that owns
inputs), renders the modal only while it is set, and clears it from
`on_dismiss`. The shell's dialogs go one step further and are whole entities
with their own focus handle, which is what lets them field `Escape`.

```mermaid
flowchart LR
    A["host state: dialog open?"] -->|yes| B["render root.child(modal(..))"]
    A -->|no| C["render nothing"]
    B --> D["backdrop click"]
    D --> E["on_dismiss(window, cx)"]
    E --> F["host clears the flag, cx.notify()"]
    F --> A
```

## Keyboard and mouse

- Clicking the backdrop calls `on_dismiss`. Clicking the panel does not: the
  panel is marked `occlude()`, so presses that land on it never reach the
  backdrop's click handler.
- `Escape` is the dialog's only with `escape_dismisses(true)`, and `Enter` only
  with `on_confirm`. Without them a dialog that should close on `Escape` tracks
  focus itself and wires its own `on_key_down`, the way the shell's about and
  update dialogs do, and the key binding further out keeps working.
- `occlude()` stops mouse events, not `Tab`; the keyboard is confined
  separately — the panel is a tab group with a focus trap, so Tab and
  Shift+Tab wrap among its controls (see [Keyboard navigation](#keyboard-navigation)).

## Sizing

The width is whatever was passed. The height is the content's, capped at the
window's viewport height less 64 px of margin — top and bottom combined — with a
floor of 160 px so that a window shorter than the margin does not cap the panel
at zero and hide it entirely.

The body is a scroll area of its own, with the overlay bar, between the title
and the footer: it is what gives up height once the panel hits that cap. A
`body` needs no scroll area of its own to fit a short window.

## Theme slots

`modal`:

- `overlay` — the translucent backdrop. This slot carries its own alpha.
- `background` — the panel's fill, one level up from the surrounding chrome.
- `border` — the panel's outline and the hairline under the header band.
- `text` — the panel's text color, inherited by the body.

`form_row`:

- `text_muted` — the label column, so the control beside it is what reads.

## Pitfalls

- Render it last, inside a full-window positioned ancestor. See above.
- `on_dismiss` fires on backdrop clicks, and on `Escape` with
  `escape_dismisses`. A Close button or a successful submit is the host's to
  wire, usually to the same method; neither is asked about by the guard.
- The panel's id is derived as `(id, "panel")`, so passing a duplicate `id`
  collides twice over.
- `form_row`'s label column is 96 px unless told otherwise. A longer label
  wraps — mid-word when one word is longer than the column — so a form with
  translated labels measures them with `fit_label_width`, or stacks them.
- A one-line `TextInput` without `on_submit` passes `Enter` on to the dialog;
  give a field its own `on_submit` when `Enter` there should mean something
  else.
