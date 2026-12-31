// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// RULOGMAN PATCH: `BackgroundTag` and `SmallVec` are for cutting clipped fills.
use crate::{
    AtlasTextureId, AtlasTile, Background, BackgroundTag, Bounds, ContentMask, Corners, Edges,
    Hsla, Pixels, Point, Radians, ScaledPixels, Size, bounds_tree::BoundsTree, point,
};
use smallvec::SmallVec;
use std::{
    fmt::Debug,
    iter::Peekable,
    ops::{Add, Range, Sub},
    slice,
    // RULOGMAN PATCH: the content clip regions are shared by `Arc`.
    sync::Arc,
};

#[allow(non_camel_case_types, unused)]
#[expect(missing_docs)]
pub type PathVertex_ScaledPixels = PathVertex<ScaledPixels>;

#[expect(missing_docs)]
pub type DrawOrder = u32;

/// A boolean stored as a `u32` so that GPU-facing structs contain no
/// compiler-inserted padding bytes, which would be undefined behavior to
/// reinterpret as `&[u8]` when writing instance buffers. Guaranteed to be
/// `0` or `1` by construction; shaders read it as a `u32`/`uint`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct PaddedBool32(u32);

impl From<bool> for PaddedBool32 {
    fn from(value: bool) -> Self {
        PaddedBool32(value as u32)
    }
}

#[derive(Default)]
#[expect(missing_docs)]
pub struct Scene {
    pub(crate) paint_operations: Vec<PaintOperation>,
    primitive_bounds: BoundsTree<ScaledPixels>,
    layer_stack: Vec<DrawOrder>,
    // RULOGMAN PATCH: CPU clip regions leave the GPU primitive ABI unchanged.
    pub(crate) clip_regions: Option<Arc<[Bounds<ScaledPixels>]>>,
    pub shadows: Vec<Shadow>,
    pub quads: Vec<Quad>,
    pub paths: Vec<Path<ScaledPixels>>,
    pub underlines: Vec<Underline>,
    pub monochrome_sprites: Vec<MonochromeSprite>,
    pub subpixel_sprites: Vec<SubpixelSprite>,
    pub polychrome_sprites: Vec<PolychromeSprite>,
    pub surfaces: Vec<PaintSurface>,
}

#[expect(missing_docs)]
impl Scene {
    pub fn clear(&mut self) {
        self.paint_operations.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        // RULOGMAN PATCH: content clip regions are per frame.
        self.clip_regions = None;
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.subpixel_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
    }

    pub fn len(&self) -> usize {
        self.paint_operations.len()
    }

    pub fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        let order = self.primitive_bounds.insert(bounds);
        self.layer_stack.push(order);
        self.paint_operations
            .push(PaintOperation::StartLayer(bounds));
    }

    pub fn pop_layer(&mut self) {
        self.layer_stack.pop();
        self.paint_operations.push(PaintOperation::EndLayer);
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        // RULOGMAN PATCH: apply shaped clips before recording cacheable draws.
        let primitive = primitive.into();
        if let Some(regions) = self.clip_regions.clone() {
            let visible = primitive
                .paint_bounds()
                .intersect(&primitive.content_mask().bounds);
            // The first region covers the straight middle of a rounded frame.
            // Almost all primitives take this path without copying or splitting.
            if regions.iter().any(|region| region.intersect(&visible) == visible) {
                self.insert_clipped_primitive(primitive);
                return;
            }
            for bounds in visible_parts(&regions, &visible) {
                let mut part = primitive.clone();
                part.content_mask_mut().bounds = bounds;
                self.insert_clipped_primitive(part);
            }
        } else {
            self.insert_clipped_primitive(primitive);
        }
    }

    fn insert_clipped_primitive(&mut self, mut primitive: Primitive) {
        let clipped_bounds = primitive
            .paint_bounds()
            .intersect(&primitive.content_mask().bounds);

        if clipped_bounds.is_empty() {
            return;
        }

        let order = self
            .layer_stack
            .last()
            .copied()
            .unwrap_or_else(|| self.primitive_bounds.insert(clipped_bounds));
        match &mut primitive {
            Primitive::Shadow(shadow) => {
                shadow.order = order;
                self.shadows.push(*shadow);
            }
            Primitive::Quad(quad) => {
                quad.order = order;
                // RULOGMAN PATCH: see `Quad::trim_to_mask`.
                quad.trim_to_mask();
                self.quads.push(*quad);
            }
            Primitive::Path(path) => {
                path.order = order;
                path.id = PathId(self.paths.len());
                self.paths.push(path.clone());
            }
            Primitive::Underline(underline) => {
                underline.order = order;
                self.underlines.push(*underline);
            }
            Primitive::MonochromeSprite(sprite) => {
                sprite.order = order;
                self.monochrome_sprites.push(*sprite);
            }
            Primitive::SubpixelSprite(sprite) => {
                sprite.order = order;
                self.subpixel_sprites.push(*sprite);
            }
            Primitive::PolychromeSprite(sprite) => {
                sprite.order = order;
                self.polychrome_sprites.push(*sprite);
            }
            Primitive::Surface(surface) => {
                surface.order = order;
                self.surfaces.push(surface.clone());
            }
        }
        self.paint_operations
            .push(PaintOperation::Primitive(primitive));
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::Primitive(primitive) => self.insert_primitive(primitive.clone()),
                PaintOperation::StartLayer(bounds) => self.push_layer(*bounds),
                PaintOperation::EndLayer => self.pop_layer(),
            }
        }
    }

    pub fn finish(&mut self) {
        self.shadows.sort_by_key(|shadow| shadow.order);
        self.quads.sort_by_key(|quad| quad.order);
        self.paths.sort_by_key(|path| path.order);
        self.underlines.sort_by_key(|underline| underline.order);
        self.monochrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.subpixel_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.polychrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.surfaces.sort_by_key(|surface| surface.order);
    }

    #[cfg_attr(
        all(
            any(target_os = "linux", target_os = "freebsd"),
            not(any(feature = "x11", feature = "wayland"))
        ),
        allow(dead_code)
    )]
    pub fn batches(&self) -> impl Iterator<Item = PrimitiveBatch> + '_ {
        BatchIterator {
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            subpixel_sprites_start: 0,
            subpixel_sprites_iter: self.subpixel_sprites.iter().peekable(),
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
            surfaces_start: 0,
            surfaces_iter: self.surfaces.iter().peekable(),
        }
    }
}

/// RULOGMAN PATCH: the parts of `visible` inside the disjoint `regions`, as few
/// rectangles as hold the same pixels.
///
/// Pixels are kept or dropped by their centers, so a part is widened or
/// narrowed to the whole pixels whose centers it contains. That makes the
/// nearly straight rows of a rounded corner equal to the rows beside them, and
/// rows that end up equally wide and touch are joined into one rectangle.
fn visible_parts(
    regions: &[Bounds<ScaledPixels>],
    visible: &Bounds<ScaledPixels>,
) -> SmallVec<[Bounds<ScaledPixels>; 24]> {
    let snap = |edge: ScaledPixels| ScaledPixels((edge.0 - 0.5).ceil());
    let mut parts: SmallVec<[Bounds<ScaledPixels>; 24]> = regions
        .iter()
        .map(|region| region.intersect(visible))
        .filter(|part| !part.is_empty())
        .map(|part| {
            Bounds::from_corners(
                point(snap(part.left()), snap(part.top())),
                point(snap(part.right()), snap(part.bottom())),
            )
        })
        .filter(|part| !part.is_empty())
        .collect();
    parts.sort_by(|a, b| {
        (a.left().0.total_cmp(&b.left().0))
            .then(a.right().0.total_cmp(&b.right().0))
            .then(a.top().0.total_cmp(&b.top().0))
    });
    parts.dedup_by(|next, joined| {
        let continues = next.left() == joined.left()
            && next.right() == joined.right()
            && next.top() == joined.bottom();
        if continues {
            *joined = Bounds::from_corners(joined.origin, next.bottom_right());
        }
        continues
    });
    parts
}

// RULOGMAN PATCH: exercise clipping with real scene primitives and cached draws.
#[cfg(test)]
mod clip_region_tests {
    use super::*;
    use crate::{px, size};

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height))).scale(1.)
    }

    #[test]
    fn clips_and_replays_without_duplicate_blending() {
        let full = bounds(0., 0., 100., 100.);
        let regions: Arc<[_]> = vec![bounds(0., 10., 100., 80.), bounds(10., 0., 80., 10.)].into();
        let mut scene = Scene {
            clip_regions: Some(regions.clone()),
            ..Scene::default()
        };
        scene.insert_primitive(Quad {
            bounds: full,
            content_mask: ContentMask { bounds: full },
            background: crate::hsla(0., 0., 0., 0.5).into(),
            ..Quad::default()
        });
        assert_eq!(scene.quads.len(), 2);
        for region in regions.iter() {
            let covering = scene
                .quads
                .iter()
                .filter(|quad| quad.content_mask.bounds == *region);
            assert_eq!(covering.count(), 1);
        }
        let mut replay = Scene {
            clip_regions: Some(regions),
            ..Scene::default()
        };
        replay.replay(0..scene.len(), &scene);
        assert_eq!(replay.quads.len(), 2);
        assert_eq!(replay.len(), scene.len());
    }

    /// The rows a 10 px rounded frame cuts a 100 px square into, the straight
    /// middle first.
    fn rounded_rows() -> Arc<[Bounds<ScaledPixels>]> {
        let mut rows = vec![bounds(0., 10., 100., 80.)];
        for row in 0..10 {
            let depth = 10. - (row as f32 + 0.5);
            let inset = 10. - (100. - depth * depth).sqrt();
            rows.push(bounds(inset, row as f32, 100. - 2. * inset, 1.));
            rows.push(bounds(inset, 99. - row as f32, 100. - 2. * inset, 1.));
        }
        rows.into()
    }

    /// How many pixels the quads are rasterized over, shown or not.
    fn rasterized(quads: &[Quad]) -> f32 {
        quads
            .iter()
            .map(|quad| quad.bounds.size.width.0 * quad.bounds.size.height.0)
            .sum()
    }

    /// The distances `fs_quad` colors a pixel by, to the outer and the inner
    /// edge of the border nearest to it, and that border's widths.
    fn shaded(quad: &Quad, pixel: Point<ScaledPixels>) -> [f32; 4] {
        let half_width = quad.bounds.size.width.0 / 2.;
        let half_height = quad.bounds.size.height.0 / 2.;
        let x = pixel.x.0 - quad.bounds.origin.x.0 - half_width;
        let y = pixel.y.0 - quad.bounds.origin.y.0 - half_height;
        let radii = &quad.corner_radii;
        let radius = match (x < 0., y < 0.) {
            (true, true) => radii.top_left,
            (true, false) => radii.bottom_left,
            (false, true) => radii.top_right,
            (false, false) => radii.bottom_right,
        }
        .0;
        let widths = &quad.border_widths;
        let border_x = if x < 0. { widths.left } else { widths.right }.0;
        let border_y = if y < 0. { widths.top } else { widths.bottom }.0;
        let (corner_x, corner_y) = (x.abs() - half_width, y.abs() - half_height);
        let (from_x, from_y) = (corner_x + radius, corner_y + radius);
        let outer =
            from_x.max(0.).hypot(from_y.max(0.)) + from_x.min(0.).max(from_y.min(0.)) - radius;
        let inner = (corner_x + border_x).max(corner_y + border_y);
        [outer, inner, border_x, border_y]
    }

    #[test]
    fn trimming_changes_no_pixel_that_shows() {
        let whole = Quad {
            bounds: bounds(3., 5., 60., 40.),
            background: crate::hsla(0., 0., 0., 0.5).into(),
            border_color: crate::hsla(0.3, 1., 0.5, 1.),
            corner_radii: Corners {
                top_left: ScaledPixels(4.),
                top_right: ScaledPixels(9.),
                bottom_right: ScaledPixels(0.),
                bottom_left: ScaledPixels(12.),
            },
            border_widths: Edges {
                top: ScaledPixels(1.),
                right: ScaledPixels(2.),
                bottom: ScaledPixels(3.),
                left: ScaledPixels(0.),
            },
            ..Quad::default()
        };
        for mask in [
            bounds(0., 0., 80., 60.),
            bounds(3., 5., 60., 2.),
            bounds(3., 42., 60., 3.),
            bounds(3., 7., 13., 35.),
            bounds(50., 7., 13., 35.),
            bounds(3., 5., 30., 20.),
            bounds(40., 30., 40., 40.),
            bounds(20., 20., 5., 5.),
        ] {
            let mut trimmed = whole;
            trimmed.content_mask = ContentMask { bounds: mask };
            trimmed.trim_to_mask();
            let visible = whole.bounds.intersect(&mask);
            assert_eq!(trimmed.bounds.intersect(&mask), visible);
            for y in visible.top().0 as i32..visible.bottom().0 as i32 {
                for x in visible.left().0 as i32..visible.right().0 as i32 {
                    let pixel = point(px(x as f32 + 0.5), px(y as f32 + 0.5)).scale(1.);
                    assert_eq!(shaded(&trimmed, pixel), shaded(&whole, pixel), "{x},{y}");
                }
            }
        }
    }

    #[test]
    fn trimming_leaves_what_depends_on_the_whole_quad() {
        let mask = ContentMask {
            bounds: bounds(0., 0., 100., 2.),
        };
        let dashed = Quad {
            bounds: bounds(0., 0., 100., 100.),
            content_mask: mask,
            border_style: BorderStyle::Dashed,
            border_widths: Edges::all(ScaledPixels(1.)),
            ..Quad::default()
        };
        let gradient = Quad {
            bounds: bounds(0., 0., 100., 100.),
            content_mask: mask,
            background: crate::linear_gradient(
                180.,
                crate::linear_color_stop(crate::black(), 0.),
                crate::linear_color_stop(crate::white(), 1.),
            ),
            ..Quad::default()
        };
        for quad in [dashed, gradient] {
            let mut trimmed = quad;
            trimmed.trim_to_mask();
            assert_eq!(trimmed.bounds, quad.bounds);
        }
    }

    #[test]
    fn a_clipped_fill_is_rasterized_little_larger_than_it_shows() {
        let full = bounds(0., 0., 100., 100.);
        let mut scene = Scene {
            clip_regions: Some(rounded_rows()),
            ..Scene::default()
        };
        scene.insert_primitive(Quad {
            bounds: full,
            content_mask: ContentMask { bounds: full },
            background: crate::hsla(0., 0., 0., 0.5).into(),
            ..Quad::default()
        });
        assert!(rasterized(&scene.quads) < 2. * 100. * 100.);
        // Every pixel whose center a row holds is filled exactly once.
        for y in 0..100 {
            for x in 0..100 {
                let center = point(px(x as f32 + 0.5), px(y as f32 + 0.5)).scale(1.);
                let expected = rounded_rows().iter().any(|row| row.contains(&center));
                let painted = scene
                    .quads
                    .iter()
                    .filter(|quad| {
                        quad.bounds.contains(&center) && quad.content_mask.bounds.contains(&center)
                    })
                    .count();
                assert_eq!(painted, usize::from(expected), "at {x},{y}");
            }
        }
    }

    #[test]
    fn rows_a_primitive_does_not_reach_the_ends_of_are_one_part() {
        // A rounded panel clear of the corners, though not of their rows.
        let panel = bounds(20., 2., 60., 96.);
        let mut scene = Scene {
            clip_regions: Some(rounded_rows()),
            ..Scene::default()
        };
        scene.insert_primitive(Quad {
            bounds: panel,
            content_mask: ContentMask { bounds: panel },
            background: crate::hsla(0., 0., 0., 1.).into(),
            corner_radii: Corners::all(ScaledPixels(6.)),
            ..Quad::default()
        });
        assert_eq!(scene.quads.len(), 1);
        assert_eq!(scene.quads[0].bounds, panel);
        assert_eq!(scene.quads[0].content_mask.bounds, panel);
    }

    #[test]
    fn middle_primitives_and_unclipped_drawing_are_not_split() {
        let middle = bounds(0., 10., 100., 80.);
        let mut scene = Scene {
            clip_regions: Some(vec![middle].into()),
            ..Scene::default()
        };
        scene.insert_primitive(Quad {
            bounds: bounds(20., 20., 10., 10.),
            content_mask: ContentMask { bounds: middle },
            ..Quad::default()
        });
        assert_eq!(scene.quads.len(), 1);
        scene.clip_regions = None;
        let outside = bounds(-24., -24., 148., 148.);
        scene.insert_primitive(Quad {
            bounds: outside,
            content_mask: ContentMask { bounds: outside },
            ..Quad::default()
        });
        assert_eq!(scene.quads[1].content_mask.bounds, outside);
        scene.clear();
        assert!(scene.clip_regions.is_none());
        assert!(scene.quads.is_empty());
    }

    #[test]
    fn shadow_clips_keep_the_blur_tail_and_inset_element_on_replay() {
        let element = bounds(24., 24., 100., 100.);
        let full = bounds(0., 0., 148., 148.);
        for inset in [0, 1] {
            let region = if inset == 0 {
                bounds(4., 50., 10., 20.)
            } else {
                bounds(25., 50., 4., 20.)
            };
            let shadow = Shadow {
                order: 0,
                blur_radius: px(10.).scale(1.),
                bounds: if inset == 0 {
                    element
                } else {
                    bounds(40., 40., 68., 68.)
                },
                corner_radii: Corners::all(px(9.).scale(1.)),
                content_mask: ContentMask { bounds: full },
                color: crate::hsla(0., 0., 0., 0.5),
                element_bounds: element,
                element_corner_radii: Corners::all(px(9.).scale(1.)),
                inset,
                pad: 0,
            };
            let mut scene = Scene {
                clip_regions: Some(vec![region].into()),
                ..Scene::default()
            };
            scene.insert_primitive(shadow);
            assert_eq!(scene.shadows.len(), 1);
            assert_eq!(scene.shadows[0].content_mask.bounds, region);
            assert_eq!(scene.shadows[0].bounds, shadow.bounds);
            let mut replay = Scene::default();
            replay.replay(0..scene.len(), &scene);
            assert_eq!(replay.shadows.len(), 1);
            assert_eq!(replay.shadows[0].content_mask.bounds, region);
            assert_eq!(replay.shadows[0].bounds, shadow.bounds);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
pub(crate) enum PrimitiveKind {
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    SubpixelSprite,
    PolychromeSprite,
    Surface,
}

pub(crate) enum PaintOperation {
    Primitive(Primitive),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
}

#[derive(Clone)]
#[expect(missing_docs)]
pub enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(Path<ScaledPixels>),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    SubpixelSprite(SubpixelSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
}

#[expect(missing_docs)]
impl Primitive {
    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::SubpixelSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
        }
    }

    // RULOGMAN PATCH: clip/cull the geometry emitted by the vertex shader,
    // while keeping the original shadow box unchanged for blur calculation.
    fn paint_bounds(&self) -> Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) if shadow.inset != 0 => shadow.element_bounds,
            Primitive::Shadow(shadow) => shadow.bounds.dilate(shadow.blur_radius * 3.),
            _ => *self.bounds(),
        }
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::SubpixelSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
        }
    }

    // RULOGMAN PATCH: each disjoint clip strip reuses the original geometry.
    fn content_mask_mut(&mut self) -> &mut ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &mut shadow.content_mask,
            Primitive::Quad(quad) => &mut quad.content_mask,
            Primitive::Path(path) => &mut path.content_mask,
            Primitive::Underline(underline) => &mut underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &mut sprite.content_mask,
            Primitive::SubpixelSprite(sprite) => &mut sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &mut sprite.content_mask,
            Primitive::Surface(surface) => &mut surface.content_mask,
        }
    }
}

#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
struct BatchIterator<'a> {
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, Path<ScaledPixels>>>,
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    subpixel_sprites_start: usize,
    subpixel_sprites_iter: Peekable<slice::Iter<'a, SubpixelSprite>>,
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch;

    fn next(&mut self) -> Option<Self::Item> {
        let mut orders_and_kinds = [
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.subpixel_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::SubpixelSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
        ];
        orders_and_kinds.sort_by_key(|(order, kind)| (order.unwrap_or(u32::MAX), *kind));

        let first = orders_and_kinds[0];
        let second = orders_and_kinds[1];
        let (batch_kind, max_order_and_kind) = if first.0.is_some() {
            (first.1, (second.0.unwrap_or(u32::MAX), second.1))
        } else {
            return None;
        };

        match batch_kind {
            PrimitiveKind::Shadow => {
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| (shadow.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows(shadows_start..shadows_end))
            }
            PrimitiveKind::Quad => {
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self
                    .quads_iter
                    .next_if(|quad| (quad.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads(quads_start..quads_end))
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self
                    .paths_iter
                    .next_if(|path| (path.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(paths_start..paths_end))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| (underline.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(underlines_start..underlines_end))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::SubpixelSprite => {
                let texture_id = self.subpixel_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.subpixel_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.subpixel_sprites_iter.next();
                while self
                    .subpixel_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.subpixel_sprites_start = sprites_end;
                Some(PrimitiveBatch::SubpixelSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let texture_id = self.polychrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| (surface.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(surfaces_start..surfaces_end))
            }
        }
    }
}

#[derive(Debug)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
#[allow(missing_docs)]
pub enum PrimitiveBatch {
    Shadows(Range<usize>),
    Quads(Range<usize>),
    Paths(Range<usize>),
    Underlines(Range<usize>),
    MonochromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    SubpixelSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    PolychromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    Surfaces(Range<usize>),
}

impl PrimitiveBatch {
    #[expect(missing_docs)]
    pub fn label(&self) -> String {
        match self {
            Self::Shadows(range) => format!("shadows ({})", range.len()),
            Self::Quads(range) => format!("quads ({})", range.len()),
            Self::Paths(range) => format!("paths ({})", range.len()),
            Self::Underlines(range) => format!("underlines ({})", range.len()),
            Self::MonochromeSprites { texture_id, range } => {
                format!(
                    "monochrome sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::SubpixelSprites { texture_id, range } => {
                format!(
                    "subpixel sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::PolychromeSprites { texture_id, range } => {
                format!(
                    "polychrome sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::Surfaces(range) => format!("surfaces ({})", range.len()),
        }
    }
}

#[derive(Default, Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Quad {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: Background,
    pub border_color: Hsla,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
}

impl Quad {
    /// RULOGMAN PATCH: shrinks the quad towards what its content mask lets show.
    ///
    /// The wgpu shaders apply the mask per pixel, after rasterizing the whole
    /// quad: an outline drawn as four masked strips, or a window-sized fill cut
    /// into the rows of a rounded corner, is shaded in full once for each piece.
    ///
    /// The shader measures a pixel from the edges nearest to it, the ones on its
    /// side of the quad's center. So where only one half shows, the opposite edge
    /// can move in until the center is at the end of the mask, and every pixel
    /// that shows is still drawn exactly as it was. Dashes, gradients and
    /// patterns do depend on the whole quad and keep it.
    fn trim_to_mask(&mut self) {
        if self.background.tag != BackgroundTag::Solid
            || (self.border_style != BorderStyle::Solid && self.border_widths != Edges::default())
        {
            return;
        }
        let visible = self.bounds.intersect(&self.content_mask.bounds);
        let (left, top) = (self.bounds.left(), self.bounds.top());
        let (right, bottom) = (self.bounds.right(), self.bounds.bottom());
        let none = ScaledPixels(0.);

        let trimmed_right = visible.right() + (visible.right() - left);
        let trimmed_left = visible.left() - (right - visible.left());
        if trimmed_right < right {
            self.bounds.size.width = trimmed_right - left;
            self.border_widths.right = none;
            self.corner_radii.top_right = none;
            self.corner_radii.bottom_right = none;
        } else if trimmed_left > left {
            self.bounds.origin.x = trimmed_left;
            self.bounds.size.width = right - trimmed_left;
            self.border_widths.left = none;
            self.corner_radii.top_left = none;
            self.corner_radii.bottom_left = none;
        }

        let trimmed_bottom = visible.bottom() + (visible.bottom() - top);
        let trimmed_top = visible.top() - (bottom - visible.top());
        if trimmed_bottom < bottom {
            self.bounds.size.height = trimmed_bottom - top;
            self.border_widths.bottom = none;
            self.corner_radii.bottom_left = none;
            self.corner_radii.bottom_right = none;
        } else if trimmed_top > top {
            self.bounds.origin.y = trimmed_top;
            self.bounds.size.height = bottom - trimmed_top;
            self.border_widths.top = none;
            self.corner_radii.top_left = none;
            self.corner_radii.top_right = none;
        }
    }
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Underline {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub thickness: ScaledPixels,
    pub wavy: PaddedBool32,
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Shadow {
    pub order: DrawOrder,
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub element_bounds: Bounds<ScaledPixels>,
    pub element_corner_radii: Corners<ScaledPixels>,
    /// 0 = drop shadow (rendered outside the element), 1 = inset shadow (rendered inside).
    pub inset: u32,
    pub pad: u32, // align to 8 bytes
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major
    pub rotation_scale: [[f32; 2]; 2],
    /// translation vector
    pub translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub fn unit() -> Self {
        Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [0.0, 0.0],
        }
    }

    /// Move the origin by a given point
    pub fn translate(mut self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [point.x.0, point.y.0],
        })
    }

    /// Clockwise rotation in radians around the origin
    pub fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [
                [angle.0.cos(), -angle.0.sin()],
                [angle.0.sin(), angle.0.cos()],
            ],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin
    pub fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self {
            rotation_scale: [[size.width, 0.0], [0.0, size.height]],
            translation: [0.0, 0.0],
        })
    }

    /// Perform matrix multiplication with another transformation
    /// to produce a new transformation that is the result of
    /// applying both transformations: first, `other`, then `self`.
    #[inline]
    pub fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }

    /// Apply transformation to a point, mainly useful for debugging
    pub fn apply(&self, point: Point<Pixels>) -> Point<Pixels> {
        let input = [point.x.0, point.y.0];
        let mut output = self.translation;
        for (i, output_cell) in output.iter_mut().enumerate() {
            for (k, input_cell) in input.iter().enumerate() {
                *output_cell += self.rotation_scale[i][k] * *input_cell;
            }
        }
        Point::new(output[0].into(), output[1].into())
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct MonochromeSprite {
    pub order: DrawOrder,
    pub pad: u32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct SubpixelSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<SubpixelSprite> for Primitive {
    fn from(sprite: SubpixelSprite) -> Self {
        Primitive::SubpixelSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PolychromeSprite {
    pub order: DrawOrder,
    pub pad: u32,
    pub grayscale: PaddedBool32,
    pub opacity: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub tile: AtlasTile,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[allow(missing_docs)]
pub struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub image_buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[expect(missing_docs)]
pub struct PathId(pub usize);

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
#[expect(missing_docs)]
pub struct Path<P: Clone + Debug + Default + PartialEq> {
    pub id: PathId,
    pub order: DrawOrder,
    pub bounds: Bounds<P>,
    pub content_mask: ContentMask<P>,
    pub vertices: Vec<PathVertex<P>>,
    pub color: Background,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub fn new(start: Point<Pixels>) -> Self {
        Self {
            id: PathId(0),
            order: DrawOrder::default(),
            vertices: Vec::new(),
            start,
            current: start,
            bounds: Bounds {
                origin: start,
                size: Default::default(),
            },
            content_mask: Default::default(),
            color: Default::default(),
            contour_count: 0,
        }
    }

    /// Scale this path by the given factor.
    pub fn scale(&self, factor: f32) -> Path<ScaledPixels> {
        Path {
            id: self.id,
            order: self.order,
            bounds: self.bounds.scale(factor),
            content_mask: self.content_mask.scale(factor),
            vertices: self
                .vertices
                .iter()
                .map(|vertex| vertex.scale(factor))
                .collect(),
            start: self.start.map(|start| start.scale(factor)),
            current: self.current.scale(factor),
            contour_count: self.contour_count,
            color: self.color,
        }
    }

    /// Move the start, current point to the given point.
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        self.start = to;
        self.current = to;
    }

    /// Draw a straight line from the current point to the given point.
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        self.current = to;
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }

        self.push_triangle(
            (self.current, ctrl, to),
            (point(0., 0.), point(0.5, 0.), point(1., 1.)),
        );
        self.current = to;
    }

    /// Push a triangle to the Path.
    pub fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        self.bounds = self
            .bounds
            .union(&Bounds {
                origin: xy.0,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.1,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.2,
                size: Default::default(),
            });

        self.vertices.push(PathVertex {
            xy_position: xy.0,
            st_position: st.0,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.1,
            st_position: st.1,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.2,
            st_position: st.2,
            content_mask: Default::default(),
        });
    }
}

impl<T> Path<T>
where
    T: Clone + Debug + Default + PartialEq + PartialOrd + Add<T, Output = T> + Sub<Output = T>,
{
    #[allow(unused)]
    #[expect(missing_docs)]
    pub fn clipped_bounds(&self) -> Bounds<T> {
        self.bounds.intersect(&self.content_mask.bounds)
    }
}

impl From<Path<ScaledPixels>> for Primitive {
    fn from(path: Path<ScaledPixels>) -> Self {
        Primitive::Path(path)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub xy_position: Point<P>,
    pub st_position: Point<f32>,
    pub content_mask: ContentMask<P>,
}

#[expect(missing_docs)]
impl PathVertex<Pixels> {
    pub fn scale(&self, factor: f32) -> PathVertex<ScaledPixels> {
        PathVertex {
            xy_position: self.xy_position.scale(factor),
            st_position: self.st_position,
            content_mask: self.content_mask.scale(factor),
        }
    }
}
