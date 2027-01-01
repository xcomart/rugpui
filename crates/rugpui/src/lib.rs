//! Reusable gpui widgets, and the theme layer they draw with.
//!
//! The crate is a widget kit and nothing more: it knows nothing of the domain
//! any application built on it works in — no connections, no documents, no
//! sessions — and only about colors ([`theme`], [`editor_theme`]), text entry
//! ([`text_input`]), buttons ([`button`]), checkboxes ([`checkbox`]) and
//! switches ([`switch`]), one-of-many strips ([`segmented`]), sliders
//! ([`slider`]) and two-knob range sliders ([`range_slider`]), color pickers
//! ([`color_picker`]), progress bars
//! ([`progress`]) and busy spinners ([`spinner`]),
//! tabs ([`tab_bar`]), fold-away sections ([`collapsible`]), dropdown menus
//! ([`menu`]), one-of-many dropdowns over plain strings ([`select`]) and over
//! palettes ([`scheme_select`]), hover tooltips of a line, a column of parts
//! or content the host draws itself ([`tooltip`]), dialogs
//! ([`modal`]), overlay scroll indicators ([`scrollbar`]), split panes
//! ([`splitter`]) and the grab band a split — or a panel resized by dragging
//! its own edge — is dragged by ([`resize_handle`]),
//! lazily filled trees ([`tree`]), flat lists of host-drawn
//! rows ([`list`]) and the caption buttons of a self-drawn title bar
//! ([`window_controls`]). A widget that would need to understand the host's
//! data to draw itself belongs in the host, not here — the tree and the list
//! included: they know about ids the host invents and rows the host draws, and
//! nothing about what they mean.
//!
//! For the same reason no widget here holds a user-facing string of its own:
//! labels arrive from the host, which is what keeps a localized application
//! localized without this crate having heard of a locale.
//!
//! Two palettes live side by side and are chosen independently: [`theme`] is
//! the chrome, the result grid included, and [`editor_theme`] is the code
//! editor alone — a different file, a different directory and a different set
//! of tokens. [`theme_store`] reads both from directories the host names
//! through [`ThemeDirs`].
//!
//! Form controls participate in keyboard navigation by default, in render order.
//! Use `tab_index` to specify an order; disabled controls are skipped. [`modal`]
//! confines Tab and Shift+Tab to its controls, including when the host supplies
//! its own focus actions.
//!
//! Call [`init`] once during application start-up so the widgets that need key
//! bindings get them.
//!
//! One thing here is not self-contained: the disclosure marks a tree, a
//! collapsible section and a dropdown draw, and a [`menu`] trigger's default
//! hamburger, are svg files, and gpui resolves an svg path through the host's
//! `AssetSource`. Chain [`ICONS`] into yours — see [`icons`] — or those marks
//! paint as nothing at all.

#![warn(missing_docs)]

pub mod button;
pub mod checkbox;
pub mod collapsible;
pub mod color_picker;
pub mod editor_theme;
pub mod editor_theme_picker;
pub mod icons;
pub mod keys;
pub mod list;
pub mod menu;
pub mod modal;
mod overlay;
pub mod progress;
pub mod range_slider;
pub mod resize_handle;
pub mod scale;
pub mod scaled_image;
pub mod scheme_select;
pub mod scroll;
pub mod scrollbar;
pub mod segmented;
pub mod select;
mod select_keyboard;
pub mod slider;
pub mod spinner;
pub mod splitter;
pub mod switch;
pub mod tab_bar;
pub mod text_input;
pub mod theme;
pub mod theme_store;
pub mod tooltip;
pub mod tree;
pub mod view;
pub mod window_controls;

pub use button::{Button, ButtonVariant};
pub use checkbox::Checkbox;
pub use collapsible::Collapsible;
pub use color_picker::{ColorPicker, DraggedColor, Hsv};
pub use editor_theme::{
    CustomEditorTheme, EditorTheme, EditorThemeColors, EditorThemeEntry, EditorThemeFile,
    EditorThemeRegistry, editor_theme, set_editor_theme,
};
pub use editor_theme_picker::{EditorThemePicker, EditorThemeSwatch};
pub use icons::{CARET_DOWN, CARET_RIGHT, CARET_UP, EXPAND, ICONS, PLAY};
pub use keys::key_binding;
pub use list::{ListEvent, ListRowInfo, ListSource, ListView};
pub use menu::{Anchor, ContextMenu, MenuButton, MenuEntry, OpenAppMenu, OpenContextMenu};
pub use modal::{DismissReason, FocusReturn, FormRow, Modal, fit_label_width, form_row, modal};
pub use progress::ProgressBar;
pub use range_slider::{Knob, RangeSlider};
pub use resize_handle::ResizeHandle;
pub use scale::{TextSize, scaled, set_ui_scale, ui_scale};
pub use scaled_image::{ImagePath, image_loads, scaled_image};
pub use scheme_select::{SchemePreview, SchemeSelect, SchemeSwatch};
pub use scroll::SmoothScrollExt;
pub use scrollbar::{
    DraggedThumb, Scrollbar, ScrollbarAxis, ScrollbarExt, ScrollbarState, hide_later, hide_now,
    scroll_to, scrolled,
};
pub use segmented::Segmented;
pub use select::{Select, SelectOption};
pub use slider::{DraggedKnob, Slider, stepped};
pub use spinner::Spinner;
pub use splitter::{DraggedSplit, Splitter, split_share};
pub use switch::Switch;
pub use tab_bar::{DraggedTab, TabBar, TabDropState, TabItem, TabMark, TabStatus};
pub use text_input::{InputMenuLabels, TextInput};
pub use theme::{
    CustomUiTheme, Theme, ThemeColors, ThemeEntry, ThemeFile, ThemeRegistry, parse_hex, set_theme,
    set_window_tint, theme, to_hex, window_tint, window_translucent,
};
pub use theme_store::ThemeDirs;
pub use tooltip::{Tooltip, tooltip_frame, tooltip_label, tooltip_with};
pub use tree::{ChildState, TreeEvent, TreeRow, TreeRowInfo, TreeSource, TreeView};
pub use view::cached_view;
pub use window_controls::{WindowControlIcons, WindowControlStyle, WindowControls};

use gpui::App;

/// Registers everything the widget layer needs before the first window opens.
///
/// Both registries are installed empty and both palettes are set to their
/// defaults, so that a view rendered before [`theme_store::reload`] has read the
/// user's files still has colors to draw with. The window opacity defaults to
/// fully opaque for the same reason: a view drawn before the shell has said what
/// the window looks like still has an answer, and it is the one that paints.
pub fn init(cx: &mut App) {
    select_keyboard::init(cx);
    modal::init(cx);
    menu::init(cx);
    ThemeRegistry::init(cx);
    EditorThemeRegistry::init(cx);
    set_theme(Theme::dark(), cx);
    set_editor_theme(EditorTheme::default(), cx);
    set_window_tint(1.0, cx);
    TextInput::init(cx);
    list::init(cx);
    tab_bar::init(cx);
    tree::init(cx);
    warn_about_missing_icons(cx);
}

/// Says once, in the log, that the disclosure marks will paint as nothing.
///
/// The host's `AssetSource` is the only thing that can answer for
/// [`icons::CARET_DOWN`], and a host that has not chained [`ICONS`] into it
/// gets no error from gpui — a missing asset is drawn as an empty box, which is
/// hard to tell from an arrow column that is merely subtle. One of the two
/// paths stands in for both: they are in the same table or neither is.
fn warn_about_missing_icons(cx: &App) {
    if !matches!(cx.asset_source().load(icons::CARET_DOWN), Ok(Some(_))) {
        log::warn!(
            "rugpui::ICONS is not served by the AssetSource; disclosure arrows will paint as \
             nothing — chain rugpui::ICONS into your AssetSource"
        );
    }
}
