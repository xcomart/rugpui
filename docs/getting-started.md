# Getting started

From an empty crate to a window with a rugpui widget in it. The worked version
of everything below is [`rugpui-gallery`](../crates/rugpui-gallery/src/main.rs),
which is a workspace member precisely so that CI keeps it compiling — if a
snippet here has gone stale, the gallery has not.

## The dependency block

rugpui is taken from git at a revision, and the gpui it is written against from
crates.io at an exact version, with rugpui's patched copies laid over it. The
full `[patch.crates-io]` table is in the [README](../README.md#using-it); copy it
from there rather than from here, because it is the part that has to be exact.

The invariant it exists for: **the `rev` of the patch entries and the `rev` of
the `rugpui` dependencies must be the same string.** Cargo reads the patch table
of your workspace alone, not the one in rugpui's, so a missing entry builds the
widgets against the published gpui, which has none of the patches they call. And
a git dependency is identified by URL *and* revision, so entries at two
revisions pair the widgets of one with the gpui of another.

Which crates you actually need:

| crate | when |
|---|---|
| [`rugpui`](../crates/rugpui) | always — the widgets and both palettes |
| [`rugpui-grid`](../crates/rugpui-grid) | a table over rows you supply through a `GridSource`; see [grid.md](./grid.md) |
| [`rugpui-editor`](../crates/rugpui-editor) | a code editor; see [editor.md](./editor.md) |
| [`rugpui-shell`](../crates/rugpui-shell) | a window with its own title bar, an updater, dialogs; see [shell.md](./shell.md) |
| `gpui` | always — you name element types and `Context` yourself |
| `gpui_platform` | **binary crate only** — it is what picks and starts a backend |

`gpui_platform` is the one dependency no library in this workspace names: it is
a hundred lines of `cfg`-directed re-exports over `gpui_platform_linux`,
`gpui_platform_macos` and `gpui_platform_windows`, and it is what puts three of
the four patch entries to use.
Take it with the features a backend needs — `font-kit`, and on Linux `wayland`
and `x11`, which are what
[`rugpui-gallery`](../crates/rugpui-gallery/Cargo.toml) resolves through the
workspace table.

## `main`

```rust
fn main() {
    let app = gpui_platform::application().with_assets(Icons);
    app.run(move |cx: &mut App| {
        rugpui::init(cx);
        rugpui_grid::init(cx);
        rugpui_editor::init(cx);

        set_theme(Theme::dark(), cx);
        set_editor_theme(EditorTheme::one_dark(), cx);

        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1180.), px(1020.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("my app".into()),
                    ..Default::default()
                }),
                app_id: Some("my-app".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Main::new(window, cx)),
        );
        // The window opens in a turn of its own, and dropping the task before
        // it has cancels it.
        cx.spawn(async move |cx| {
            opening.await.expect("failed to open the window");
            cx.update(|cx| cx.activate(true));
        })
        .detach();
    });
}
```

### `with_assets`

Every widget that draws an icon is *handed a path* and resolves it through
gpui's [`svg`](https://docs.rs/gpui) element, which asks the `AssetSource` the
application was built with. gpui's default source answers every path with
`None`, so without one of your own the icon paints as nothing at all — no
error, no placeholder, an empty box where a folder should be. That covers the
tree's row icons, a `TabItem::mark`, and the glyphs `WindowControls` draws.

It also covers four icons that are *this crate's* rather than yours: the
disclosure chevrons a `TreeView`, a `Collapsible` and every dropdown draw with,
`rugpui::CARET_RIGHT` and `rugpui::CARET_DOWN`, `rugpui::icons::MENU`, the
hamburger a `MenuButton` draws when it is given no icon or glyph of its own,
and `rugpui::EXPAND`, the mark on a grid field's expand button.
Their bytes are in `rugpui::ICONS`, and a source that does not answer for them
leaves trees with a column of blanks, dropdowns with no chevron and that menu
trigger empty; `rugpui::init` says so once in
the log rather than leaving it to be found by squinting. So the source is your
own table *and* that one, searched in order:

```rust
const ICONS: &[(&str, &[u8])] = &[
    ("icons/folder.svg", include_bytes!("../assets/icons/folder.svg")),
    ("icons/file.svg", include_bytes!("../assets/icons/file.svg")),
];

/// Every table the source answers out of, searched in order.
const TABLES: &[&[(&str, &[u8])]] = &[rugpui::ICONS, ICONS];

fn table() -> impl Iterator<Item = (&'static str, &'static [u8])> {
    TABLES.iter().copied().flatten().copied()
}

struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(table()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(table()
            .map(|(name, _)| name)
            .filter(|name| name.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}
```

The gallery's source is worth copying verbatim; like this one it embeds the
files with `include_bytes!` so the binary carries them, and it chains a third
table for the shell's caption glyphs. `rugpui-shell` ships that chaining as
[`IconSet`](./shell.md#icons), which is the same thing with the boilerplate
already written. The paths in `rugpui::ICONS` carry a `rugpui/` segment, so a
`caret-down.svg` of your own keeps its place.

An SVG reaching gpui is painted as a monochrome sprite: only the alpha channel
survives and the element's `text_color` supplies the color, so the fills
written in the file never appear on screen. Draw your icons as solid shapes and
let the theme color them — [`Theme::icon`](./theming.md) is the slot meant for
exactly this.

### The init order

`rugpui::init` first, because it is what installs both registries and both
default palettes; the other two only register key bindings, and neither has a
palette of its own. Then set the palettes you actually want *over* the defaults
`rugpui::init` just installed — `init` sets `Theme::dark()` and
`EditorTheme::default()` so that a view rendered before your settings have been
read still has colors to draw with, rather than panicking on a missing global.

```mermaid
sequenceDiagram
    participant main
    participant gpui as gpui App
    participant rugpui
    participant window as Window

    main->>gpui: gpui_platform::application().with_assets(Icons)
    main->>gpui: app.run(|cx| …)
    gpui-->>main: &mut App
    main->>rugpui: rugpui::init(cx)
    rugpui->>gpui: ThemeRegistry / EditorThemeRegistry globals
    rugpui->>gpui: Theme::dark(), EditorTheme::default(), window tint 1.0
    rugpui->>gpui: TextInput, dropdown, list, tab-bar and tree key bindings
    main->>rugpui: rugpui_grid::init(cx)
    main->>rugpui: rugpui_editor::init(cx)
    main->>rugpui: theme_store::reload(&dirs, cx)
    main->>rugpui: set_theme / set_editor_theme
    main->>gpui: cx.open_window(WindowOptions, |window, cx| cx.new(…))
    gpui->>window: first render — theme(cx) already answers
    main->>gpui: cx.activate(true)
```

`cx.activate(true)` is what brings the application to the front; without it the
window opens behind whatever the user was looking at on some platforms.

If you let users drop theme files into a directory, `rugpui::theme_store::reload`
belongs between the three `init`s and the two `set_*` calls — see
[theming.md](./theming.md).

## The first view

A rugpui view is an ordinary gpui `Render` impl. Two habits carry through
everything:

```rust
impl Render for Main {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme(cx);
        let this = cx.entity();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.background)
            .text_color(palette.text)
            .text_size(px(13.))
            .child(
                Button::new("connect", "Connect").on_click(move |_event, _window, cx| {
                    this.update(cx, |view, cx| {
                        view.connected = true;
                        cx.notify();
                    });
                }),
            )
    }
}
```

`theme(cx)` at the top of `render`, once, and every color from the value it
returns. It clones the global rather than borrowing it, which is what lets you
keep using `cx` mutably while styling elements. Never hardcode a color: the
point of a palette is that `set_theme` restyles the whole window.

`let this = cx.entity();` is the other half. The small widgets are stateless —
they draw what you tell them and hand a value back through a callback — so the
callback needs a handle to the view that owns the state. Clone `this` into each
closure that needs it (`let this = this.clone();` inside the builder), call
`this.update(cx, …)`, mutate, and `cx.notify()` so the frame is redrawn. The
gallery's `Gallery` struct is the whole pattern in one place: `tab`, `checked`,
`segment`, `switch_on`, `amount`, `choice`, `select_open`, `menu_open` are all
fields the widgets do not keep for themselves.

Where a callback is the widget's only argument you can also use `cx.listener`,
which is gpui's shorthand for the same thing; the gallery uses it for the
scrollbar's `on_drag_move`.

## Entities and stateless elements

Two kinds of widget live here, and knowing which is which tells you where state
goes.

**Entities** — built once with `cx.new(...)`, stored in a field, and
`.clone()`d into the tree on every render. They hold their own state and they
emit events you subscribe to:

| widget | crate | holds |
|---|---|---|
| [`TextInput`](./widgets/text-input.md) | `rugpui` | the text, the caret, the selection, the IME state |
| [`TreeView`](./widgets/tree.md) | `rugpui` | which nodes are expanded, which row is selected |
| [`ListView`](./widgets/list.md) | `rugpui` | which row is selected, the scroll position |
| [`GridView`](./grid.md) | `rugpui-grid` | the scroll position, the cell selection, the edit in progress |
| [`EditorView`](./editor.md) | `rugpui-editor` | the rope, the history, the syntax cache |

```rust
let input = cx.new(|cx| TextInput::new(cx).placeholder("host:port"));
```

**Everything else** is rebuilt from scratch on every render: `Button`,
`Checkbox`, `Switch`, `Segmented`, `Slider`, `ProgressBar`, `Spinner`,
`TabBar`, `MenuButton`, `Select`, `SchemeSelect`, `EditorThemePicker`,
`Scrollbar`, `WindowControls`, and the tooltip and modal helpers. They are
values, not entities: `Select::new("driver").open(self.select_open)` draws an
open list because *you* said the list is open, and the `on_open_change`
callback is how it asks you to change your mind. If you forget to keep the
flag, the dropdown never opens — this is the single most common mistake, and
each widget page under [`docs/widgets/`](./widgets/) says exactly what state its
widget expects the host to keep.

## The monospace family

`"monospace"` is a *fontconfig* alias. It resolves to a real face on Linux and
nowhere else, so an editor styled `.font_family("monospace")` renders in a
proportional font on macOS and Windows. The gallery asks the text system which
families are actually installed and takes the first candidate that is:

```rust
fn monospace(cx: &App) -> SharedString {
    const CANDIDATES: &[&str] = &[
        "SF Mono",
        "Menlo",
        "Cascadia Mono",
        "Consolas",
        "DejaVu Sans Mono",
    ];
    let installed = cx.text_system().all_font_names();
    CANDIDATES
        .iter()
        .find_map(|candidate| {
            installed
                .iter()
                .find(|name| name.eq_ignore_ascii_case(candidate))
                .cloned()
        })
        .map_or_else(|| SharedString::new_static("monospace"), SharedString::from)
}
```

Resolve it once — the gallery does it in `Gallery::new` and keeps the result in
a field — and set it on the container that holds the editor, not on the editor
itself. If you take `rugpui-shell`, `rugpui_shell::monospace_family(cx)` is the
same search done once per process and cached; see [shell.md](./shell.md).

## The gallery as a reference

```sh
cargo run -p rugpui-gallery -- --theme dark
```

`--theme` takes any of `dark`, `light`, `solarized-dark`, `solarized-light`,
`gruvbox-dark`, `dracula`, `catppuccin-frappe`, `catppuccin-macchiato`,
`catppuccin-mocha` and `catppuccin-latte`, and picks the matching editor palette
with it. The
window shows every widget in an interesting state — a ticked checkbox, an
unfolded section, a tree with two levels expanded, a grid with a range selected, an
editor with a gutter mark on line 9 — so it doubles as a visual index. Its
[`data.rs`](../crates/rugpui-gallery/src/data.rs) holds real `TreeSource` and
`GridSource` implementations, which are the shortest correct examples of both
traits anywhere in the repository.

## Building and testing

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The first build compiles gpui from source and takes a while.

The gallery is the only thing here that opens a window, so it is the only thing
that needs the libraries a backend links. On a Debian-like Linux:
`libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libwayland-dev` and
`libfontconfig1-dev`.

The tests need neither a window nor a display server: they run on gpui's
headless test platform, which the crates pull in as a dev-dependency only —
[`crates/rugpui/Cargo.toml`](../crates/rugpui/Cargo.toml) has

```toml
[dev-dependencies]
gpui = { workspace = true, features = ["test-support"] }
```

so the library itself links gpui without it. That is what lets the behavior
which only exists once an element tree has been laid out and hit-tested —
hover-revealed controls, which of two stacked hitboxes answers a press — be
tested in CI on a machine with no display at all. Do the same in your own crate
if you want to test a view that embeds these widgets.

## Where next

- [theming.md](./theming.md) — the two palettes, the file format, the store
- [widgets/](./widgets/) — one page per widget, with the state each expects you to keep
- [grid.md](./grid.md) — `GridSource`, `GridEvent`, selection and copy
- [editor.md](./editor.md) — the rope, highlighters, the language registry
- [shell.md](./shell.md) — title bar, updater, dialogs, panes, settings forms
- [../README.md](../README.md) — the patch table, the vendored gpui, and why
