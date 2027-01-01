//! Minimize / maximize / close buttons for a window that draws its own caption.
//!
//! Only Windows and Linux need these: macOS keeps its native traffic lights
//! even with a transparent title bar, so the caller leaves the strip out there.
//!
//! Which buttons a strip holds, and in which order, is not this module's
//! decision — see [`split`]. A Linux desktop publishes a button layout, and
//! putting the close button on the left is a setting people actually use; the
//! two ends of the title bar therefore each get a strip, either of which may
//! come out empty.
//!
//! The buttons are wired twice over, and deliberately so. Each one marks itself
//! as a [`WindowControlArea`], which is what Windows needs: the hit test then
//! reports the area as a caption button, so the window procedure performs the
//! action natively and — on Windows 11 — the maximize button offers the snap
//! layouts on hover. That path never delivers a click to the app, which is why
//! the `on_click` handlers below exist for everywhere else.
//!
//! What they look like follows the platform too, and [`WindowControlStyle`] holds
//! the two looks: the wide flat cells of Windows, and the round buttons of KDE's
//! Breeze for a Linux desktop.
//!
//! Every button also occludes: the strip sits inside the toolbar's drag area,
//! and without occlusion the drag hitbox would answer the hit test first and
//! the buttons would read as "move the window".

use std::rc::Rc;

use gpui::{
    App, Div, ElementId, Hsla, Pixels, SharedString, Stateful, Svg, Window, WindowButton,
    WindowButtonLayout, WindowControlArea, div, prelude::*, px, rgb, svg,
};

use crate::scale::scaled;
use crate::theme::{Theme, theme};

/// What the caption buttons of a self-drawn title bar look like.
///
/// The glyphs are the caller's (see [`WindowControlIcons`]) and each look wants
/// its own: `rugpui_shell::window_control_icons` hands out the set that goes with
/// [`WindowControlStyle::native`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowControlStyle {
    /// The caption buttons of Windows: wide cells as tall as the title bar,
    /// filled edge to edge under the pointer, the close button in red.
    Windows,
    /// The decoration buttons of KDE's Breeze: small round ones, where the disc
    /// behind the glyph only shows under the pointer, in the color the glyph had,
    /// and the glyph turns to the color of the title bar.
    Breeze,
}

impl WindowControlStyle {
    /// The look of the platform this was built for, which is what a strip draws
    /// unless it is told otherwise.
    pub const fn native() -> Self {
        if cfg!(any(target_os = "linux", target_os = "freebsd")) {
            Self::Breeze
        } else {
            Self::Windows
        }
    }
}

/// Width of one button, matching the caption buttons Windows draws.
const BUTTON_WIDTH: f32 = 46.;

/// Edge length of the glyph inside a button.
///
/// Half a toolbar icon: a caption glyph is meant to read as a hairline mark
/// rather than as a control of its own. It is the smallest thing the app draws,
/// which is why the four assets carry a heavier stroke than the rest of the set
/// (they are supplied by the caller; see [`WindowControlIcons`]) and why their
/// resting tint is
/// [`Theme::icon`](crate::theme::Theme#structfield.icon) rather than the muted
/// text of the label beside them.
const GLYPH_SIZE: f32 = 12.;

/// Hover fill of the close button.
///
/// One of the few hardcoded colors in the widget layer, with Breeze's three
/// below, and they have to be: this exact red is what Windows paints under a
/// close button, so a themed shade would read as a different control.
const CLOSE_HOVER: u32 = 0xE81123;

/// Glyph color on the hovered close button, over [`CLOSE_HOVER`].
const CLOSE_HOVER_GLYPH: u32 = 0xFFFFFF;

/// Diameter of a Breeze button's disc, and the edge of the box its glyph is
/// drawn in: the mark's own margin is part of the glyph.
const BREEZE_DISC: f32 = 18.;

/// Width of a Breeze button with its share of the gap to the next one. All of it
/// takes the pointer, so there is no dead strip between two buttons.
const BREEZE_BUTTON: f32 = 24.;

/// Room past the outermost Breeze buttons, which leaves the disc of the last one
/// as far from the side of the window as from the top of a title bar 36 px tall.
/// It belongs to that button: in a maximized window the pointer thrown into the
/// corner still closes it.
const BREEZE_EDGE: f32 = 6.;

/// Disc of the hovered close button in the active window: Breeze lightens the
/// red of the color scheme there, and this is its default scheme's.
const BREEZE_CLOSE_ACTIVE: u32 = 0xFF98A2;

/// Disc of the hovered close button in an inactive window.
const BREEZE_CLOSE_INACTIVE: u32 = 0xDA4453;

/// Disc of the close button while it is held down.
const BREEZE_CLOSE_PRESSED: u32 = 0x6D222A;

/// How much of the glyph's color is in the disc of a button held down; the rest
/// is the title bar's.
const BREEZE_PRESSED_INK: f32 = 0.3;

/// Style group of the minimize button, so hovering it recolors the glyph.
///
/// One name per button rather than one shared name: a `group_hover` resolves
/// against the nearest ancestor carrying the name, and these three are
/// siblings, so each answers to its own.
const MINIMIZE_GROUP: &str = "window-control-minimize";

/// Style group of the maximize button. See [`MINIMIZE_GROUP`].
const MAXIMIZE_GROUP: &str = "window-control-maximize";

/// Style group of the close button. See [`MINIMIZE_GROUP`].
const CLOSE_GROUP: &str = "window-control-close";

/// Asset paths of the four glyphs [`WindowControls`] draws.
///
/// Passed in rather than named here, the way [`crate::TabBar`] takes its
/// dropdown icon: the widget layer carries no assets of its own. They go with a
/// [`WindowControlStyle`]: the Windows look paints them 12 px large, edge to
/// edge, and the Breeze look 18 px large, as large as the disc behind them, so
/// that set keeps a margin around the mark.
#[derive(Debug, Clone)]
pub struct WindowControlIcons {
    /// Minimize.
    pub minimize: SharedString,
    /// Maximize, drawn while the window is not maximized.
    pub maximize: SharedString,
    /// Restore, drawn while the window is maximized.
    pub restore: SharedString,
    /// Close.
    pub close: SharedString,
}

/// Splits a desktop's button layout into the two strips a title bar draws.
///
/// `layout` is what the platform reports — GNOME's `button-layout` gsetting or
/// the KDE equivalent on Linux, and `None` everywhere else, which is also what
/// a Linux desktop that publishes nothing comes back as. `None` means the
/// familiar minimize / maximize / close on the right, which is what this
/// application drew before it asked at all.
///
/// `supported` is the *window's* answer rather than the desktop's, and the two
/// disagree often enough to matter: a compositor may offer no minimize while
/// the layout still names one. A button the window cannot perform is dropped
/// wherever it appears. Close is never dropped — no platform reports it as
/// unsupported, and a caption without a way to close the window would be a
/// trap.
pub fn split(
    layout: Option<WindowButtonLayout>,
    supported: gpui::WindowControls,
) -> (Vec<WindowButton>, Vec<WindowButton>) {
    let keep = |side: &[Option<WindowButton>]| -> Vec<WindowButton> {
        side.iter()
            .flatten()
            .copied()
            .filter(|button| match button {
                WindowButton::Minimize => supported.minimize,
                WindowButton::Maximize => supported.maximize,
                WindowButton::Close => true,
            })
            .collect()
    };

    match layout {
        Some(layout) => (keep(&layout.left), keep(&layout.right)),
        None => (
            Vec::new(),
            keep(&[
                Some(WindowButton::Minimize),
                Some(WindowButton::Maximize),
                Some(WindowButton::Close),
            ]),
        ),
    }
}

/// Callback fired by the close button in place of removing the window.
type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// The caption buttons of a self-drawn title bar.
///
/// Stateless like every other widget here: it reads the window's own maximized
/// state to pick between the maximize and restore glyphs, and draws exactly the
/// buttons it is handed, in the order it is handed them — [`split`] has already
/// decided both.
#[derive(IntoElement)]
pub struct WindowControls {
    id: ElementId,
    icons: WindowControlIcons,
    buttons: Vec<WindowButton>,
    style: WindowControlStyle,
    active: Option<bool>,
    on_close: Option<CloseHandler>,
}

impl WindowControls {
    /// Creates the button strip.
    ///
    /// `id` must be unique among the siblings of the strip, and — because a
    /// title bar can carry a strip at each end — among the strips themselves.
    pub fn new(
        id: impl Into<ElementId>,
        icons: WindowControlIcons,
        buttons: Vec<WindowButton>,
    ) -> Self {
        Self {
            id: id.into(),
            icons,
            buttons,
            style: WindowControlStyle::native(),
            active: None,
            on_close: None,
        }
    }

    /// Draws the strip in `style` rather than in the platform's own.
    pub fn style(mut self, style: WindowControlStyle) -> Self {
        self.style = style;
        self
    }

    /// Runs `handler` when the close button is clicked, instead of closing the
    /// window.
    ///
    /// The hook a close guard hangs off: without one the button removes the
    /// window at once, which throws away whatever it holds. The handler
    /// decides, and removes the window itself when the answer is yes —
    /// `rugpui_shell::request_close` is that handler, and the strips
    /// `rugpui_shell::window_control_strips` builds carry it. On Windows the
    /// button's press goes to the window procedure rather than here, which
    /// sends it through the platform's own close and so through the same
    /// guard, by way of `on_window_should_close`.
    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    /// Uses the window's active state to tint the caption glyphs.
    ///
    /// When unset, the strip keeps its usual theme icon color. A custom
    /// Linux title bar sets it so an inactive window can quieten its glyphs.
    pub fn with_active(mut self, active: bool) -> Self {
        self.active = Some(active);
        self
    }
}

/// A caption glyph, sized and tinted.
fn glyph(path: SharedString, color: Hsla, size: Pixels) -> Svg {
    svg().size(size).flex_none().path(path).text_color(color)
}

/// What a [`WindowControlStyle`] draws one button from.
struct Button {
    /// The frame all looks share, with nothing in it yet.
    frame: Stateful<Div>,
    /// The style group of that frame, which carries a hover to what is inside.
    group: &'static str,
    /// The glyph.
    icon: SharedString,
    /// Color of the glyph at rest.
    ink: Hsla,
    /// Whether this is the close button, which every look sets apart.
    closes: bool,
}

/// One button the way Windows draws it. See [`WindowControlStyle::Windows`].
fn windows_button(button: Button, theme: &Theme, cx: &App) -> Stateful<Div> {
    let Button {
        frame,
        group,
        icon,
        ink,
        closes,
    } = button;
    let (fill, hovered_ink) = if closes {
        (rgb(CLOSE_HOVER).into(), rgb(CLOSE_HOVER_GLYPH).into())
    } else {
        (theme.surface_hover, theme.text)
    };
    // The strip these sit in grows with the interface, so the buttons and their
    // glyphs do too.
    frame
        .w(scaled(BUTTON_WIDTH, cx))
        .cursor_pointer()
        .hover(move |style| style.bg(fill))
        .child(
            glyph(icon, ink, scaled(GLYPH_SIZE, cx))
                .group_hover(group, move |style| style.text_color(hovered_ink)),
        )
}

/// One button the way Breeze draws it, in a window that is or is not `active`.
/// See [`WindowControlStyle::Breeze`].
fn breeze_button(button: Button, active: bool, theme: &Theme, cx: &App) -> Stateful<Div> {
    let Button {
        frame,
        group,
        icon,
        ink,
        closes,
    } = button;
    let paper = theme.surface;
    let (hovered, pressed) = if closes {
        let hovered = if active {
            BREEZE_CLOSE_ACTIVE
        } else {
            BREEZE_CLOSE_INACTIVE
        };
        (rgb(hovered).into(), rgb(BREEZE_CLOSE_PRESSED).into())
    } else {
        (ink, paper.blend(ink.opacity(BREEZE_PRESSED_INK)))
    };
    let disc = scaled(BREEZE_DISC, cx);
    frame
        .w(scaled(BREEZE_BUTTON, cx))
        // The strip's hairline takes a pixel off the bottom. One off the top as
        // well centers the disc in the title bar, and on whole pixels.
        .pt(px(1.))
        .child(
            div()
                .id("disc")
                .flex_none()
                .size(disc)
                .rounded_full()
                .group_hover(group, move |style| style.bg(hovered))
                .group_active(group, move |style| style.bg(pressed))
                .child(
                    glyph(icon, ink, disc).group_hover(group, move |style| style.text_color(paper)),
                ),
        )
}

impl RenderOnce for WindowControls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        let maximized = window.is_maximized();
        let Self {
            id,
            icons,
            buttons,
            style,
            active,
            on_close,
        } = self;
        let ink = match active {
            Some(true) => theme.text,
            Some(false) => theme.text_muted,
            None => theme.icon,
        };

        let last = buttons.len().saturating_sub(1);
        let buttons: Vec<_> = buttons
            .into_iter()
            .enumerate()
            .map(|(index, button)| {
                let (group, area, icon) = match button {
                    WindowButton::Minimize => (
                        MINIMIZE_GROUP,
                        WindowControlArea::Min,
                        icons.minimize.clone(),
                    ),
                    WindowButton::Maximize if maximized => (
                        MAXIMIZE_GROUP,
                        WindowControlArea::Max,
                        icons.restore.clone(),
                    ),
                    WindowButton::Maximize => (
                        MAXIMIZE_GROUP,
                        WindowControlArea::Max,
                        icons.maximize.clone(),
                    ),
                    WindowButton::Close => {
                        (CLOSE_GROUP, WindowControlArea::Close, icons.close.clone())
                    }
                };
                // The frame shared by all three: the group that lets the hover
                // reach the glyph, and the area the platform hit test reads.
                let frame = div()
                    .id(ElementId::from((id.clone(), button.id())))
                    .group(group)
                    .occlude()
                    .window_control_area(area)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .h_full();
                let drawn = Button {
                    frame,
                    group,
                    icon,
                    ink,
                    closes: button == WindowButton::Close,
                };
                let drawn = match style {
                    WindowControlStyle::Windows => windows_button(drawn, &theme, cx),
                    WindowControlStyle::Breeze => {
                        let edge = scaled(BREEZE_EDGE, cx);
                        let width = scaled(BREEZE_BUTTON, cx);
                        let ends = [index == 0, index == last];
                        let room = ends.iter().filter(|end| **end).count() as f32;
                        breeze_button(drawn, active != Some(false), &theme, cx)
                            .w(width + edge * room)
                            .when(ends[0], |cell| cell.pl(edge))
                            .when(ends[1], |cell| cell.pr(edge))
                    }
                };
                // Never reached on Windows, where the hit test hands the press
                // to the window procedure before the app sees a click.
                match button {
                    WindowButton::Minimize => {
                        drawn.on_click(|_, window, _cx| window.minimize_window())
                    }
                    WindowButton::Maximize => drawn.on_click(|_, window, _cx| window.zoom_window()),
                    WindowButton::Close => {
                        let on_close = on_close.clone();
                        drawn.on_click(move |_, window, cx| match &on_close {
                            Some(handler) => handler(window, cx),
                            None => window.remove_window(),
                        })
                    }
                }
            })
            .collect();

        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .h_full()
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.border)
            .children(buttons)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Entity, Modifiers, Render, TestAppContext, VisualTestContext, point};

    use super::*;

    /// A window that can do everything, which is [`gpui::WindowControls`]'s own
    /// default and what both platforms that draw their own caption report.
    fn all() -> gpui::WindowControls {
        gpui::WindowControls::default()
    }

    /// A layout built the way a desktop's `button-layout` string parses into
    /// one, without going through the parser: `WindowButtonLayout::parse` is
    /// compiled on Linux alone, and these rules hold on every platform.
    fn layout(left: &[WindowButton], right: &[WindowButton]) -> WindowButtonLayout {
        let side = |buttons: &[WindowButton]| {
            let mut slots = [None; gpui::MAX_BUTTONS_PER_SIDE];
            for (slot, button) in slots.iter_mut().zip(buttons) {
                *slot = Some(*button);
            }
            slots
        };
        WindowButtonLayout {
            left: side(left),
            right: side(right),
        }
    }

    #[test]
    fn no_layout_is_the_familiar_strip_on_the_right() {
        let (left, right) = split(None, all());
        assert!(left.is_empty());
        assert_eq!(
            right,
            [
                WindowButton::Minimize,
                WindowButton::Maximize,
                WindowButton::Close
            ]
        );
    }

    #[test]
    fn a_layout_is_followed_side_by_side_and_in_order() {
        // GNOME's other common setting, `"close,minimize,maximize:"`:
        // everything on the left, close first.
        let all_left = layout(
            &[
                WindowButton::Close,
                WindowButton::Minimize,
                WindowButton::Maximize,
            ],
            &[],
        );
        let (left, right) = split(Some(all_left), all());
        assert_eq!(
            left,
            [
                WindowButton::Close,
                WindowButton::Minimize,
                WindowButton::Maximize
            ]
        );
        assert!(right.is_empty());

        // A split layout keeps each button on the side that named it.
        let both = layout(&[WindowButton::Close], &[WindowButton::Maximize]);
        let (left, right) = split(Some(both), all());
        assert_eq!(left, [WindowButton::Close]);
        assert_eq!(right, [WindowButton::Maximize]);
    }

    #[test]
    fn a_button_the_window_cannot_perform_is_dropped() {
        // A compositor offering neither, under a desktop that asks for both:
        // the window's answer wins, and close survives regardless.
        let supported = gpui::WindowControls {
            maximize: false,
            minimize: false,
            ..all()
        };

        let asked = layout(
            &[WindowButton::Minimize],
            &[WindowButton::Maximize, WindowButton::Close],
        );
        let (left, right) = split(Some(asked), supported);
        assert!(left.is_empty());
        assert_eq!(right, [WindowButton::Close]);

        // The fallback strip is filtered by the same rule.
        let (left, right) = split(None, supported);
        assert!(left.is_empty());
        assert_eq!(right, [WindowButton::Close]);
    }

    #[test]
    fn only_a_linux_desktop_gets_the_round_buttons() {
        let linux = cfg!(any(target_os = "linux", target_os = "freebsd"));
        assert_eq!(
            WindowControlStyle::native() == WindowControlStyle::Breeze,
            linux
        );
    }

    /// A title bar holding one strip of all three buttons against its right end.
    struct Harness {
        style: WindowControlStyle,
        closed: usize,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let harness = cx.entity();
            let icons = WindowControlIcons {
                minimize: "minimize.svg".into(),
                maximize: "maximize.svg".into(),
                restore: "restore.svg".into(),
                close: "close.svg".into(),
            };
            let buttons = vec![
                WindowButton::Minimize,
                WindowButton::Maximize,
                WindowButton::Close,
            ];
            div().flex().flex_row().w(px(400.)).h(px(36.)).child(
                div()
                    .debug_selector(|| "strip".into())
                    .h_full()
                    .ml_auto()
                    .child(
                        WindowControls::new("strip", icons, buttons)
                            .style(self.style)
                            .on_close(move |_, cx| {
                                harness.update(cx, |harness, _| harness.closed += 1);
                            }),
                    ),
            )
        }
    }

    /// Opens the harness and returns it with the width of its strip.
    fn open(
        cx: &mut TestAppContext,
        style: WindowControlStyle,
    ) -> (Entity<Harness>, f32, &mut VisualTestContext) {
        cx.update(crate::init);
        let (harness, cx) = cx.add_window_view(|_, _| Harness { style, closed: 0 });
        let strip = cx.debug_bounds("strip").expect("the strip was drawn");
        assert_eq!(strip.right(), px(400.));
        (harness, strip.size.width.into(), cx)
    }

    #[gpui::test]
    fn the_windows_strip_keeps_its_wide_cells(cx: &mut TestAppContext) {
        let (_, width, _) = open(cx, WindowControlStyle::Windows);
        assert_eq!(width, 3. * BUTTON_WIDTH);
    }

    /// The corner of a maximized window is where the pointer ends up when it is
    /// thrown at the close button.
    #[gpui::test]
    fn the_round_close_button_reaches_the_corner(cx: &mut TestAppContext) {
        let (harness, width, cx) = open(cx, WindowControlStyle::Breeze);
        assert_eq!(width, 3. * BREEZE_BUTTON + 2. * BREEZE_EDGE);

        cx.simulate_click(point(px(399.), px(1.)), Modifiers::none());
        assert_eq!(harness.read_with(cx, |harness, _| harness.closed), 1);
        // And the gap to the button beside it is not dead either.
        let first = 400. - BREEZE_EDGE - BREEZE_BUTTON;
        cx.simulate_click(point(px(first + 1.), px(18.)), Modifiers::none());
        assert_eq!(harness.read_with(cx, |harness, _| harness.closed), 2);
    }

    #[test]
    fn a_desktop_that_asks_for_no_buttons_gets_none() {
        let (left, right) = split(Some(layout(&[], &[])), all());
        assert!(left.is_empty());
        assert!(right.is_empty());
    }
}
