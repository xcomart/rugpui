//! The drop shadow around a client-decorated window.
//!
//! A shadow primitive is rasterized over the whole rectangle it is cast by and
//! the band around it, and the shader looks at the clip only afterwards. Cut
//! to the outside of a window by its clip alone, one shadow came to some forty
//! window-sized passes on every frame: nothing to a desktop graphics card, and
//! most of the frame on a Raspberry Pi.
//!
//! So only the band is painted. Along a straight edge the shadow changes in one
//! direction alone, and a line of pixels is one flat quad. Around a corner it
//! is still the shadow primitive, cast by a rectangle just large enough that
//! its far edges cannot be told from the window's. The few pixels between the
//! rounded corner and the square one are painted one by one.

use gpui::{Bounds, BoxShadow, ContentMask, Corners, Hsla, Pixels, Window, fill, point, px};

use super::rounded_clip::corner_insets;
use super::{SHADOW_BAND, WINDOW_CORNER_RADIUS};

/// Standard deviations after which the shadow's tail is not worth a pixel: the
/// distance the shader itself stops at.
const REACH: f32 = 3.;

/// Paints `shadow` outside a rounded `frame`, and nothing inside it: a
/// translucent window must not have its own shadow showing through.
pub(super) fn paint_frame_shadow(frame: Bounds<Pixels>, shadow: &BoxShadow, window: &mut Window) {
    let scale = window.scale_factor();
    let layout = Layout::new(frame, shadow, scale);
    let to_pixels = |rect: Rect| {
        Bounds::from_corners(
            point(px(rect.left / scale), px(rect.top / scale)),
            point(px(rect.right / scale), px(rect.bottom / scale)),
        )
    };
    let shade = |alpha: f32| Hsla {
        a: shadow.color.a * alpha,
        ..shadow.color
    };

    // One layer, because nothing in it overlaps: the scene need not work out a
    // drawing order for each line.
    window.paint_layer(to_pixels(layout.outer), |window| {
        for (line, alpha) in layout.edge_lines() {
            window.paint_quad(fill(to_pixels(line), shade(alpha)));
        }
        for (pixel, alpha) in layout.notch_pixels() {
            window.paint_quad(fill(to_pixels(pixel), shade(alpha)));
        }
        for (region, caster) in layout.corner_regions() {
            let mask = ContentMask {
                bounds: to_pixels(region),
            };
            window.with_content_mask(Some(mask), |window| {
                window.paint_drop_shadows(
                    to_pixels(caster),
                    Corners::all(px(WINDOW_CORNER_RADIUS)),
                    &[BoxShadow {
                        // Already part of where the caster is.
                        offset: point(px(0.), px(0.)),
                        spread_radius: px(0.),
                        ..shadow.clone()
                    }],
                );
            });
        }
    });
}

/// A rectangle in device pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

/// Where each piece of the shadow goes, in device pixels.
struct Layout {
    /// The window's visible edge.
    frame: Rect,
    /// The outer edge of the band.
    outer: Rect,
    /// The rectangle the shadow is cast by: the frame, moved by the offset.
    caster: Rect,
    /// The part of the frame between the corners, where the shadow of an edge
    /// is the same all along it.
    straight: Rect,
    /// How much of the caster one corner needs to look like the whole.
    corner_caster: f32,
    radius: f32,
    sigma: f32,
}

impl Layout {
    fn new(frame: Bounds<Pixels>, shadow: &BoxShadow, scale: f32) -> Self {
        let device = |value: Pixels| f32::from(value) * scale;
        let snapped = Rect::new(
            device(frame.left()).round(),
            device(frame.top()).round(),
            device(frame.right()).round(),
            device(frame.bottom()).round(),
        );
        let band = (SHADOW_BAND * scale).ceil();
        // Whole pixels, as the shadow primitive itself is placed.
        let caster = Rect::new(
            (snapped.left + device(shadow.offset.x)).floor(),
            (snapped.top + device(shadow.offset.y)).floor(),
            (snapped.right + device(shadow.offset.x)).ceil(),
            (snapped.bottom + device(shadow.offset.y)).ceil(),
        );
        let radius = WINDOW_CORNER_RADIUS * scale;
        let sigma = device(shadow.blur_radius);
        let corner = (radius + REACH * sigma).ceil();

        // A window too small for four whole corners has them meet halfway.
        let between = |from: f32, to: f32, start: f32, end: f32| {
            let middle = ((from + to) / 2.).round();
            (
                (start + corner).clamp(from, middle),
                (end - corner).clamp(middle, to),
            )
        };
        let (left, right) = between(snapped.left, snapped.right, caster.left, caster.right);
        let (top, bottom) = between(snapped.top, snapped.bottom, caster.top, caster.bottom);
        Self {
            outer: Rect::new(
                snapped.left - band,
                snapped.top - band,
                snapped.right + band,
                snapped.bottom + band,
            ),
            straight: Rect::new(left, top, right, bottom),
            corner_caster: 2. * corner,
            frame: snapped,
            caster,
            radius,
            sigma,
        }
    }

    /// How dark the shadow is at a point, from 0 to 1: the shadow shader's own
    /// approximation, so that a line meets the corner beside it without a seam.
    fn alpha(&self, x: f32, y: f32) -> f32 {
        let half_width = (self.caster.right - self.caster.left) / 2.;
        let half_height = (self.caster.bottom - self.caster.top) / 2.;
        let x = x - (self.caster.left + half_width);
        let y = y - (self.caster.top + half_height);
        let sigma = self.sigma;
        if sigma <= 0. {
            return 0.;
        }

        let erf = |v: f32| {
            let a = v.abs();
            let r = 1. + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
            v.signum() * (1. - 1. / (r * r * r * r))
        };
        let across = |y: f32| {
            let delta = (half_height - self.radius - y.abs()).min(0.);
            let curved = half_width - self.radius
                + (self.radius * self.radius - delta * delta).max(0.).sqrt();
            let step = 0.5f32.sqrt() / sigma;
            0.5 * (erf((x + curved) * step) - erf((x - curved) * step))
        };
        let gaussian = |v: f32| {
            (-(v * v) / (2. * sigma * sigma)).exp() / ((2. * std::f32::consts::PI).sqrt() * sigma)
        };

        let start = (-REACH * sigma).clamp(y - half_height, y + half_height);
        let end = (REACH * sigma).clamp(y - half_height, y + half_height);
        let step = (end - start) / 4.;
        (0..4)
            .map(|sample| {
                let v = start + step * (sample as f32 + 0.5);
                across(y - v) * gaussian(v) * step
            })
            .sum()
    }

    /// The lines of pixels along the four straight edges.
    fn edge_lines(&self) -> Vec<(Rect, f32)> {
        let Self {
            frame,
            outer,
            straight,
            ..
        } = *self;
        let center_x = (straight.left + straight.right) / 2.;
        let center_y = (straight.top + straight.bottom) / 2.;
        let steps = |from: f32, to: f32| (from as i32..to as i32).map(|step| step as f32);

        let mut lines = Vec::new();
        for y in steps(outer.top, frame.top).chain(steps(frame.bottom, outer.bottom)) {
            lines.push((
                Rect::new(straight.left, y, straight.right, y + 1.),
                self.alpha(center_x, y + 0.5),
            ));
        }
        for x in steps(outer.left, frame.left).chain(steps(frame.right, outer.right)) {
            lines.push((
                Rect::new(x, straight.top, x + 1., straight.bottom),
                self.alpha(x + 0.5, center_y),
            ));
        }
        lines.retain(|(line, alpha)| !line.is_empty() && *alpha > 0.);
        lines
    }

    /// The pixels a rounded corner leaves uncovered inside the frame's square one.
    fn notch_pixels(&self) -> Vec<(Rect, f32)> {
        let frame = self.frame;
        let mut pixels = Vec::new();
        for (row, inset) in corner_insets(
            frame.right - frame.left,
            frame.bottom - frame.top,
            self.radius,
        )
        .into_iter()
        .enumerate()
        {
            for column in 0..inset {
                let (row, column) = (row as f32, column as f32);
                for x in [frame.left + column, frame.right - column - 1.] {
                    for y in [frame.top + row, frame.bottom - row - 1.] {
                        pixels.push((
                            Rect::new(x, y, x + 1., y + 1.),
                            self.alpha(x + 0.5, y + 0.5),
                        ));
                    }
                }
            }
        }
        pixels
    }

    /// The parts of the band around each corner, and the rectangle that casts
    /// the same shadow there as the whole window does.
    fn corner_regions(&self) -> Vec<(Rect, Rect)> {
        let Self {
            frame,
            outer,
            caster,
            straight,
            ..
        } = *self;
        let width = self.corner_caster.min(caster.right - caster.left);
        let height = self.corner_caster.min(caster.bottom - caster.top);
        let columns = [
            (
                (outer.left, straight.left),
                (outer.left, frame.left),
                caster.left,
            ),
            (
                (straight.right, outer.right),
                (frame.right, outer.right),
                caster.right - width,
            ),
        ];
        let rows = [
            (
                (outer.top, frame.top),
                (frame.top, straight.top),
                caster.top,
            ),
            (
                (frame.bottom, outer.bottom),
                (straight.bottom, frame.bottom),
                caster.bottom - height,
            ),
        ];

        let mut regions = Vec::new();
        for (across, beside, x) in columns {
            for (above, along, y) in rows {
                let cast_by = Rect::new(x, y, x + width, y + height);
                for region in [
                    Rect::new(across.0, above.0, across.1, above.1),
                    Rect::new(beside.0, along.0, beside.1, along.1),
                ] {
                    if !region.is_empty() {
                        regions.push((region, cast_by));
                    }
                }
            }
        }
        regions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, Tiling, VisualTestContext, div, prelude::*, size};
    use std::ops::Deref;

    fn shadow() -> BoxShadow {
        super::super::window_shadow(true)
    }

    /// Counts how often each pixel is painted by `rects`.
    struct Coverage {
        width: usize,
        counts: Vec<u8>,
    }

    impl Coverage {
        fn new(width: usize, height: usize) -> Self {
            Self {
                width,
                counts: vec![0; width * height],
            }
        }

        fn add(&mut self, rect: Rect) {
            for y in rect.top as usize..rect.bottom as usize {
                for x in rect.left as usize..rect.right as usize {
                    self.counts[y * self.width + x] += 1;
                }
            }
        }

        fn at(&self, x: usize, y: usize) -> u8 {
            self.counts[y * self.width + x]
        }
    }

    /// Whether the center of a pixel is inside a rounded rectangle.
    fn inside(frame: Rect, radius: f32, x: usize, y: usize) -> bool {
        let radius = radius
            .min((frame.right - frame.left) / 2.)
            .min((frame.bottom - frame.top) / 2.);
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let from_x = (frame.left + radius - x).max(x - frame.right + radius);
        let from_y = (frame.top + radius - y).max(y - frame.bottom + radius);
        if from_x <= 0. || from_y <= 0. {
            return from_x <= radius && from_y <= radius;
        }
        from_x.hypot(from_y) <= radius
    }

    #[test]
    fn the_pieces_cover_the_outside_once_and_the_inside_never() {
        for scale in [1., 1.25, 1.5, 2.] {
            for (width, height) in [(3., 3.), (12., 40.), (90., 120.), (300., 200.)] {
                let frame = Bounds::new(
                    point(px(SHADOW_BAND), px(SHADOW_BAND)),
                    size(px(width), px(height)),
                );
                let layout = Layout::new(frame, &shadow(), scale);
                let mut coverage =
                    Coverage::new(layout.outer.right as usize, layout.outer.bottom as usize);
                for (line, _) in layout.edge_lines() {
                    coverage.add(line);
                }
                for (pixel, _) in layout.notch_pixels() {
                    coverage.add(pixel);
                }
                for (region, _) in layout.corner_regions() {
                    coverage.add(region);
                }
                for y in layout.outer.top as usize..layout.outer.bottom as usize {
                    for x in layout.outer.left as usize..layout.outer.right as usize {
                        let outside = !inside(layout.frame, layout.radius, x, y);
                        // The far end of the tail is nothing to paint.
                        let faded = layout.alpha(x as f32 + 0.5, y as f32 + 0.5) <= 0.;
                        let painted = coverage.at(x, y);
                        assert!(
                            painted == u8::from(outside) || (painted == 0 && faded),
                            "{width}x{height} at scale {scale}, pixel {x},{y}: {painted}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_corner_casts_the_shadow_of_the_whole_window() {
        for scale in [1., 1.25, 2.] {
            let frame = Bounds::new(
                point(px(SHADOW_BAND), px(SHADOW_BAND)),
                size(px(500.), px(400.)),
            );
            let layout = Layout::new(frame, &shadow(), scale);
            for (region, cast_by) in layout.corner_regions() {
                let part = Layout {
                    caster: cast_by,
                    ..Layout::new(frame, &shadow(), scale)
                };
                for (x, y) in [
                    (region.left + 0.5, region.top + 0.5),
                    (region.right - 0.5, region.top + 0.5),
                    (region.left + 0.5, region.bottom - 0.5),
                    (region.right - 0.5, region.bottom - 0.5),
                ] {
                    let difference = (layout.alpha(x, y) - part.alpha(x, y)).abs();
                    assert!(difference < 1. / 255., "{difference} at {x},{y}");
                }
            }
            // And where a corner ends, the edge beside it takes over unseen.
            let straight = layout.straight;
            let y = layout.frame.top - 0.5;
            let seam = layout.alpha(straight.left + 0.5, y);
            let middle = layout.alpha((straight.left + straight.right) / 2., y);
            assert!((seam - middle).abs() < 1. / 255.);
        }
    }

    struct Frame {
        active: bool,
    }

    impl Render for Frame {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            super::super::render_client_frame(
                div().size_full(),
                Tiling::default(),
                gpui::transparent_black(),
                self.active,
            )
        }
    }

    #[gpui::test]
    fn the_painted_shadow_reaches_every_edge_and_stays_cheap(cx: &mut TestAppContext) {
        for active in [false, true] {
            let band = 2. * SHADOW_BAND;
            let window = cx.open_window(size(px(1000. + band), px(700. + band)), |_, _| Frame {
                active,
            });
            let cx = &mut VisualTestContext::from_window(*window.deref(), cx);
            cx.run_until_parked();
            cx.update(|window, _| {
                let scale = window.scale_factor();
                let (quads, shadows) = (window.painted_quads(), window.painted_shadows());
                for (x, y) in [
                    // Off each edge, off a corner, and in its rounded notch.
                    (500., SHADOW_BAND - 8.),
                    (500., SHADOW_BAND + 708.),
                    (SHADOW_BAND - 8., 350.),
                    (SHADOW_BAND + 1008., 350.),
                    (SHADOW_BAND - 8., SHADOW_BAND - 8.),
                    (SHADOW_BAND + 0.75, SHADOW_BAND + 0.75),
                ] {
                    let sample = point(px(x), px(y)).scale(scale);
                    let painted = quads.iter().filter(|q| q.bounds.contains(&sample)).count()
                        + shadows
                            .iter()
                            .filter(|s| s.content_mask.bounds.contains(&sample))
                            .count();
                    assert_eq!(painted, 1, "at {x},{y} (active={active})");
                }

                // What the GPU has to walk over, against the window it surrounds.
                let area =
                    |bounds: Bounds<gpui::ScaledPixels>| bounds.size.width.0 * bounds.size.height.0;
                let walked: f32 = quads.iter().map(|q| area(q.bounds)).sum::<f32>()
                    + shadows
                        .iter()
                        .map(|s| area(s.bounds.dilate(s.blur_radius * 3.)))
                        .sum::<f32>();
                assert!(
                    walked < 1000. * 700. * scale * scale,
                    "the shadow costs more than the window: {walked}"
                );
            });
        }
    }
}
