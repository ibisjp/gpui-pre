// Modified by ibis inc. for ibisOffice (2026-12-07, K0119 T23b): the outlines pictures are cut to are kept by the window by handle (`ShapeCache`, the ones used longest ago let go past its room), and each frame's table (`ShapeTable`) is made of the outlines its sprites name when the scene is finished (`PolychromeSprite::shape_handle`, the word that was `color_pad`).
// Modified by ibis inc. for ibisOffice (2026-12-06): `ColorTransform::transparency`, a transparency after the transform of any kind (the sprite's opacity), and `with_opacity` for every kind.
// Modified by ibis inc. for ibisOffice (2026-09-29): a `Path` keeps the outline it was tessellated from (`Path::outline`).
// Modified by ibis inc. for ibisOffice (2026-10-18): added `SceneSnapshot`, `Scene::snapshot_bounds`, and `Scene::replay_scaled`.
// Modified by ibis inc. for ibisOffice (2026-10-21): added `OutlineDash` and `OutlineStroke::dash` (a stroked outline keeps its dash pattern for a PDF).
// Modified by ibis inc. for ibisOffice (2026-11-23): `OffscreenReadback` (the pixels of an offscreen pass, read back without blocking).
// Modified by ibis inc. for ibisOffice (2026-11-08): offscreen passes (`Scene::begin_offscreen`) and `TexturedQuad`, a texture drawn with a 3D transform.
// Modified by ibis inc. for ibisOffice (2026-12-04): a sprite with a transformation that is moved (an offscreen pass, a replayed cached paint) has the matrix take the offset back (`M * offset`), so a sheared or turned glyph keeps its place (#89 ライト スピード).
// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, Bounds, ContentMask, Corners, DevicePixels, Edges, Hsla,
    Pixels, Point, Radians, ScaledPixels, Size, Transform3D, bounds_tree::BoundsTree, point,
};
use std::sync::Arc;
use std::{
    fmt::Debug,
    iter::Peekable,
    ops::{Add, Range, Sub},
    slice,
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
    pub shadows: Vec<Shadow>,
    pub quads: Vec<Quad>,
    pub paths: Vec<Path<ScaledPixels>>,
    pub underlines: Vec<Underline>,
    pub monochrome_sprites: Vec<MonochromeSprite>,
    pub subpixel_sprites: Vec<SubpixelSprite>,
    pub polychrome_sprites: Vec<PolychromeSprite>,
    /// The outlines pictures are cut to, shared with the window's other scenes (see [`ShapeTable`]).
    pub shape_table: std::sync::Arc<ShapeTable>,
    pub surfaces: Vec<PaintSurface>,
    /// Textures drawn with a 3D transform (see [`TexturedQuad`]).
    pub textured_quads: Vec<TexturedQuad>,
    /// Textures drawn on a triangle mesh with a 3D transform (see [`TexturedMesh`]).
    pub textured_meshes: Vec<TexturedMesh>,
    /// Passes drawn to textures before the scene itself, in the order they were painted (see [`OffscreenPass`]).
    pub offscreens: Vec<OffscreenPass>,
    /// Offscreen textures from the previous frame to keep without repainting (see [`Window::retain_offscreen`]).
    pub retained_offscreens: Vec<OffscreenId>,
    current_offscreen: Option<(usize, Point<ScaledPixels>)>,
}

#[expect(missing_docs)]
impl Scene {
    pub fn clear(&mut self) {
        self.textured_quads.clear();
        self.textured_meshes.clear();
        self.offscreens.clear();
        self.retained_offscreens.clear();
        self.current_offscreen = None;
        self.paint_operations.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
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
        if let Some((index, origin)) = self.current_offscreen {
            let moved = Bounds {
                origin: point(bounds.origin.x - origin.x, bounds.origin.y - origin.y),
                size: bounds.size,
            };
            self.offscreens[index].scene.push_layer(moved);
            self.paint_operations
                .push(PaintOperation::StartLayer(bounds));
            return;
        }
        let order = self.primitive_bounds.insert(bounds);
        self.layer_stack.push(order);
        self.paint_operations
            .push(PaintOperation::StartLayer(bounds));
    }

    pub fn pop_layer(&mut self) {
        if let Some((index, _)) = self.current_offscreen {
            self.offscreens[index].scene.pop_layer();
            self.paint_operations.push(PaintOperation::EndLayer);
            return;
        }
        self.layer_stack.pop();
        self.paint_operations.push(PaintOperation::EndLayer);
    }

    /// Starts painting into an offscreen texture of `size` device pixels: until [`Scene::end_offscreen`], primitives
    /// (given in window coordinates) are drawn to the texture, with `origin` (device pixels of the window) at its top
    /// left. A pass with the same `id` painted earlier in this frame is replaced. Passes do not nest.
    pub fn begin_offscreen(
        &mut self,
        id: OffscreenId,
        size: Size<DevicePixels>,
        origin: Point<ScaledPixels>,
    ) {
        debug_assert!(self.current_offscreen.is_none(), "offscreen passes do not nest");
        self.paint_operations
            .push(PaintOperation::StartOffscreen { id, size, origin });
        if self.current_offscreen.is_some() {
            return;
        }
        let index = match self.offscreens.iter().position(|pass| pass.id == id) {
            Some(index) => {
                self.offscreens[index].size = size;
                self.offscreens[index].scene.clear();
                index
            }
            None => {
                self.offscreens.push(OffscreenPass {
                    id,
                    size,
                    scene: Scene { shape_table: self.shape_table.clone(), ..Scene::default() },
                    readback: None,
                });
                self.offscreens.len() - 1
            }
        };
        self.current_offscreen = Some((index, origin));
    }

    /// Keeps the offscreen texture `id` from the previous frame without repainting it.
    pub fn retain_offscreen(&mut self, id: OffscreenId) {
        if !self.retained_offscreens.contains(&id) {
            self.retained_offscreens.push(id);
        }
    }

    /// Asks for the pixels of the offscreen pass `id` painted in this scene (see [`OffscreenReadback`]); with no such pass, a readback with no picture.
    pub fn request_offscreen_readback(&mut self, id: OffscreenId) -> OffscreenReadback {
        match self.offscreens.iter_mut().find(|pass| pass.id == id) {
            Some(pass) => {
                let (sender, readback) = OffscreenReadback::channel();
                pass.readback = Some(sender);
                readback
            }
            None => OffscreenReadback::unavailable(),
        }
    }

    /// Whether painting goes to an offscreen pass now.
    pub fn in_offscreen(&self) -> bool {
        self.current_offscreen.is_some()
    }

    pub fn end_offscreen(&mut self) {
        self.paint_operations.push(PaintOperation::EndOffscreen);
        self.current_offscreen = None;
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let mut primitive = primitive.into();
        let clipped_bounds = primitive
            .bounds()
            .intersect(&primitive.content_mask().bounds);

        if clipped_bounds.is_empty() {
            return;
        }

        if let Some((index, origin)) = self.current_offscreen {
            // The pass has its own coordinates (its origin at the texture's top left); the scene keeps the
            // operation as given so that a replay of it moves it the same way.
            if let Some(moved) = primitive.moved_by(-origin.x.0, -origin.y.0) {
                self.offscreens[index].scene.insert_primitive(moved);
            }
            self.paint_operations
                .push(PaintOperation::Primitive(primitive));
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
            Primitive::TexturedQuad(quad) => {
                quad.order = order;
                self.textured_quads.push(*quad);
            }
            Primitive::TexturedMesh(mesh) => {
                mesh.order = order;
                self.textured_meshes.push(mesh.clone());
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
                PaintOperation::StartOffscreen { id, size, origin } => {
                    self.begin_offscreen(*id, *size, *origin)
                }
                PaintOperation::EndOffscreen => self.end_offscreen(),
            }
        }
    }

    /// Capture primitives from `paint_operations[range]` into a [`SceneSnapshot`].
    pub fn snapshot_range(&self, range: Range<usize>) -> SceneSnapshot {
        let mut primitives = Vec::new();
        for operation in &self.paint_operations[range] {
            if let PaintOperation::Primitive(primitive) = operation {
                primitives.push(primitive.clone());
            }
        }
        SceneSnapshot {
            primitives: Arc::new(primitives),
        }
    }

    /// Replay a [`SceneSnapshot`] translated by `offset` device pixels, scaled in alpha by `opacity`, and clipped to `clip`.
    pub fn replay_offset(
        &mut self,
        snapshot: &SceneSnapshot,
        offset: (f32, f32),
        opacity: f32,
        clip: Bounds<ScaledPixels>,
    ) {
        if clip.is_empty() || opacity <= 0.0 {
            return;
        }
        for primitive in snapshot.primitives.iter() {
            if let Some(mut moved) = primitive.transform_around(Point::default(), 1.0, offset, clip) {
                if opacity < 1.0 {
                    moved.apply_opacity(opacity);
                }
                self.insert_primitive(moved);
            }
        }
    }

    /// Capture primitives from this scene whose clipped bounds intersect `region`.
    ///
    /// Added in ibisOffice's fork of gpui-pre 0.3.6.
    pub fn snapshot_bounds(&self, region: Bounds<ScaledPixels>) -> SceneSnapshot {
        let mut primitives = Vec::new();
        for operation in &self.paint_operations {
            if let PaintOperation::Primitive(primitive) = operation {
                let clipped = primitive
                    .bounds()
                    .intersect(&primitive.content_mask().bounds);
                if !clipped.is_empty() && clipped.intersects(&region) {
                    primitives.push(primitive.clone());
                }
            }
        }
        SceneSnapshot {
            primitives: Arc::new(primitives),
        }
    }

    /// Replay a [`SceneSnapshot`] scaled around `origin` by `scale`, clipped to `clip`.
    ///
    /// Added in ibisOffice's fork of gpui-pre 0.3.6.
    pub fn replay_scaled(
        &mut self,
        snapshot: &SceneSnapshot,
        origin: Point<ScaledPixels>,
        scale: f32,
        clip: Bounds<ScaledPixels>,
    ) {
        if scale <= 0.0 || clip.is_empty() {
            return;
        }
        for primitive in snapshot.primitives.iter() {
            if let Some(scaled) = primitive.scale_around(origin, scale, clip) {
                self.insert_primitive(scaled);
            }
        }
    }

    pub fn finish(&mut self) {
        self.sort_primitives();
        // The frame's table of outlines, for its sprites and its passes' (modified by ibis inc., K0119 T23b).
        let mut handles = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for sprite in self.polychrome_sprites.iter().chain(self.offscreens.iter().flat_map(|pass| pass.scene.polychrome_sprites.iter())) {
            if sprite.shape_handle != 0 && seen.insert(sprite.shape_handle) {
                handles.push(sprite.shape_handle);
            }
        }
        let ranges = if handles.is_empty() { Default::default() } else { self.shape_table.pack(&handles) };
        let sprites = self.polychrome_sprites.iter_mut().chain(self.offscreens.iter_mut().flat_map(|pass| pass.scene.polychrome_sprites.iter_mut()));
        for sprite in sprites {
            (sprite.shape_start, sprite.shape_count) = ranges.get(&sprite.shape_handle).copied().unwrap_or((0, 0));
        }
    }

    fn sort_primitives(&mut self) {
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
        self.textured_quads.sort_by_key(|quad| quad.order);
        self.textured_meshes.sort_by_key(|mesh| mesh.order);
        for pass in &mut self.offscreens {
            pass.scene.sort_primitives();
        }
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
            textured_meshes_start: 0,
            textured_meshes_iter: self.textured_meshes.iter().peekable(),
            textured_quads_start: 0,
            textured_quads_iter: self.textured_quads.iter().peekable(),
        }
    }
}

/// A reusable snapshot of GPU primitives captured from a rendered [`Scene`].
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Default)]
pub struct SceneSnapshot {
    primitives: Arc<Vec<Primitive>>,
}

impl SceneSnapshot {
    /// Returns true if no primitives were captured in this snapshot.
    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }

    /// Number of primitives in this snapshot.
    pub fn len(&self) -> usize {
        self.primitives.len()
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
    TexturedQuad,
    TexturedMesh,
}

pub(crate) enum PaintOperation {
    Primitive(Primitive),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
    StartOffscreen {
        id: OffscreenId,
        size: Size<DevicePixels>,
        origin: Point<ScaledPixels>,
    },
    EndOffscreen,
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
    TexturedQuad(TexturedQuad),
    TexturedMesh(TexturedMesh),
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
            Primitive::TexturedQuad(quad) => &quad.screen_bounds,
            Primitive::TexturedMesh(mesh) => &mesh.screen_bounds,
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
            Primitive::TexturedQuad(quad) => &quad.content_mask,
            Primitive::TexturedMesh(mesh) => &mesh.content_mask,
        }
    }

    pub fn scale_around(
        &self,
        origin: Point<ScaledPixels>,
        scale: f32,
        clip: Bounds<ScaledPixels>,
    ) -> Option<Primitive> {
        self.transform_around(origin, scale, (0., 0.), clip)
    }

    /// Multiplies the alpha / opacity of this primitive by `opacity` (in 0..=1).
    pub fn apply_opacity(&mut self, opacity: f32) {
        let opacity = opacity.clamp(0.0, 1.0);
        match self {
            Primitive::Shadow(s) => s.color = s.color.opacity(opacity),
            Primitive::Quad(q) => {
                q.background = q.background.opacity(opacity);
                q.border_color = q.border_color.opacity(opacity);
            }
            Primitive::Path(p) => p.color = p.color.opacity(opacity),
            Primitive::Underline(u) => u.color = u.color.opacity(opacity),
            Primitive::MonochromeSprite(s) => s.color = s.color.opacity(opacity),
            Primitive::SubpixelSprite(s) => s.color = s.color.opacity(opacity),
            Primitive::PolychromeSprite(s) => s.opacity *= opacity,
            Primitive::Surface(_) => {}
            Primitive::TexturedQuad(q) => q.opacity *= opacity,
            Primitive::TexturedMesh(m) => m.opacity *= opacity,
        }
    }

    /// The primitive moved by (dx, dy) device pixels (for the coordinates of an offscreen pass).
    ///
    /// Added in ibisOffice's fork of gpui-pre 0.3.6.
    pub fn moved_by(&self, dx: f32, dy: f32) -> Option<Primitive> {
        let everywhere = Bounds {
            origin: point(ScaledPixels(-1.0e7), ScaledPixels(-1.0e7)),
            size: Size {
                width: ScaledPixels(2.0e7),
                height: ScaledPixels(2.0e7),
            },
        };
        self.transform_around(point(ScaledPixels(0.), ScaledPixels(0.)), 1., (dx, dy), everywhere)
    }

    fn transform_around(
        &self,
        origin: Point<ScaledPixels>,
        scale: f32,
        offset: (f32, f32),
        clip: Bounds<ScaledPixels>,
    ) -> Option<Primitive> {
        let scale_pt = |p: Point<ScaledPixels>| -> Point<ScaledPixels> {
            Point::new(
                ScaledPixels(origin.x.0 + (p.x.0 - origin.x.0) * scale + offset.0),
                ScaledPixels(origin.y.0 + (p.y.0 - origin.y.0) * scale + offset.1),
            )
        };
        let scale_sz = |s: Size<ScaledPixels>| -> Size<ScaledPixels> {
            Size::new(
                ScaledPixels(s.width.0 * scale),
                ScaledPixels(s.height.0 * scale),
            )
        };
        let scale_bounds = |b: Bounds<ScaledPixels>| -> Bounds<ScaledPixels> {
            Bounds {
                origin: scale_pt(b.origin),
                size: scale_sz(b.size),
            }
        };
        let scale_mask = |m: &ContentMask<ScaledPixels>| -> ContentMask<ScaledPixels> {
            ContentMask {
                bounds: scale_bounds(m.bounds).intersect(&clip),
            }
        };
        let scale_corners = |c: Corners<ScaledPixels>| -> Corners<ScaledPixels> {
            Corners {
                top_left: ScaledPixels(c.top_left.0 * scale),
                top_right: ScaledPixels(c.top_right.0 * scale),
                bottom_right: ScaledPixels(c.bottom_right.0 * scale),
                bottom_left: ScaledPixels(c.bottom_left.0 * scale),
            }
        };
        let scale_edges = |e: Edges<ScaledPixels>| -> Edges<ScaledPixels> {
            Edges {
                top: ScaledPixels(e.top.0 * scale),
                right: ScaledPixels(e.right.0 * scale),
                bottom: ScaledPixels(e.bottom.0 * scale),
                left: ScaledPixels(e.left.0 * scale),
            }
        };
        let scale_transform = |tm: TransformationMatrix| -> TransformationMatrix {
            if tm == TransformationMatrix::unit() {
                return tm;
            }
            let r = tm.rotation_scale;
            let t = tm.translation;
            let ox = origin.x.0;
            let oy = origin.y.0;
            let rx = r[0][0] * ox + r[0][1] * oy;
            let ry = r[1][0] * ox + r[1][1] * oy;
            // The vertices of the sprite are at absolute device positions that the matrix then moves, so moving the sprite by `offset` has the matrix
            // take the offset back as it takes it (`M * offset`): a shear or a turn is not carried over to the new place by the translation alone.
            let (mx, my) = (r[0][0] * offset.0 + r[0][1] * offset.1, r[1][0] * offset.0 + r[1][1] * offset.1);
            TransformationMatrix {
                rotation_scale: r,
                translation: [
                    ox - rx + scale * (t[0] - ox + rx) + offset.0 - mx,
                    oy - ry + scale * (t[1] - oy + ry) + offset.1 - my,
                ],
            }
        };

        let out = match self {
            Primitive::Shadow(s) => {
                let content_mask = scale_mask(&s.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::Shadow(Shadow {
                    order: 0,
                    blur_radius: ScaledPixels(s.blur_radius.0 * scale),
                    bounds: scale_bounds(s.bounds),
                    corner_radii: scale_corners(s.corner_radii),
                    content_mask,
                    color: s.color,
                    element_bounds: scale_bounds(s.element_bounds),
                    element_corner_radii: scale_corners(s.element_corner_radii),
                    inset: s.inset,
                    pad: s.pad,
                })
            }
            Primitive::Quad(q) => {
                let content_mask = scale_mask(&q.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::Quad(Quad {
                    order: 0,
                    border_style: q.border_style,
                    bounds: scale_bounds(q.bounds),
                    content_mask,
                    background: q.background,
                    border_color: q.border_color,
                    corner_radii: scale_corners(q.corner_radii),
                    border_widths: scale_edges(q.border_widths),
                })
            }
            Primitive::Path(p) => {
                let content_mask = scale_mask(&p.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::Path(Path {
                    id: p.id,
                    order: 0,
                    bounds: scale_bounds(p.bounds),
                    content_mask: content_mask.clone(),
                    vertices: p
                        .vertices
                        .iter()
                        .map(|v| PathVertex {
                            xy_position: scale_pt(v.xy_position),
                            st_position: v.st_position,
                            content_mask: scale_mask(&v.content_mask),
                        })
                        .collect(),
                    color: p.color,
                    start: scale_pt(p.start),
                    current: scale_pt(p.current),
                    contour_count: p.contour_count,
                    outline: p.outline.clone(),
                })
            }
            Primitive::Underline(u) => {
                let content_mask = scale_mask(&u.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::Underline(Underline {
                    order: 0,
                    pad: u.pad,
                    bounds: scale_bounds(u.bounds),
                    content_mask,
                    color: u.color,
                    thickness: ScaledPixels((u.thickness.0 * scale).max(1.0)),
                    wavy: u.wavy,
                })
            }
            Primitive::MonochromeSprite(s) => {
                let content_mask = scale_mask(&s.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::MonochromeSprite(MonochromeSprite {
                    order: 0,
                    pad: s.pad,
                    bounds: scale_bounds(s.bounds),
                    content_mask,
                    color: s.color,
                    tile: s.tile,
                    transformation: scale_transform(s.transformation),
                    turned_clip: if s.turned_clip.is_none() {
                        s.turned_clip
                    } else {
                        let c = scale_pt(Point::new(ScaledPixels(s.turned_clip.center[0]), ScaledPixels(s.turned_clip.center[1])));
                        TurnedClip { center: [c.x.0, c.y.0], half_size: [s.turned_clip.half_size[0] * scale, s.turned_clip.half_size[1] * scale], ..s.turned_clip }
                    },
                })
            }
            Primitive::SubpixelSprite(s) => {
                let content_mask = scale_mask(&s.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::SubpixelSprite(SubpixelSprite {
                    order: 0,
                    pad: s.pad,
                    bounds: scale_bounds(s.bounds),
                    content_mask,
                    color: s.color,
                    tile: s.tile,
                    transformation: scale_transform(s.transformation),
                    turned_clip: TurnedClip::NONE,
                })
            }
            Primitive::PolychromeSprite(s) => {
                let content_mask = scale_mask(&s.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::PolychromeSprite(PolychromeSprite {
                    order: 0,
                    flip: s.flip,
                    rotation: s.rotation,
                    rotation_pad: 0,
                    uv_left: s.uv_left,
                    uv_top: s.uv_top,
                    uv_width: s.uv_width,
                    uv_height: s.uv_height,
                    color_kind: s.color_kind,
                    color_params: s.color_params,
                    shape_handle: s.shape_handle,
                    shape_start: 0,
                    shape_count: 0,
                    soft_shift: s.soft_shift * scale,
                    soft_sigma: s.soft_sigma * scale,
                    grayscale: s.grayscale,
                    opacity: s.opacity,
                    bounds: scale_bounds(s.bounds),
                    content_mask,
                    corner_radii: scale_corners(s.corner_radii),
                    tile: s.tile,
                })
            }
            Primitive::Surface(s) => {
                let content_mask = scale_mask(&s.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                Primitive::Surface(PaintSurface {
                    order: 0,
                    bounds: scale_bounds(s.bounds),
                    content_mask,
                    #[cfg(target_os = "macos")]
                    image_buffer: s.image_buffer.clone(),
                })
            }
            Primitive::TexturedQuad(q) => {
                let content_mask = scale_mask(&q.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                // The whole picture is moved and scaled on the screen: A(p) = origin + (p - origin) * scale + offset
                // is applied after the quad's own transform.
                let on_screen = Transform3D::translate(-origin.x.0, -origin.y.0, 0.)
                    .then(Transform3D::scale(scale, scale, 1.))
                    .then(Transform3D::translate(origin.x.0 + offset.0, origin.y.0 + offset.1, 0.));
                Primitive::TexturedQuad(TexturedQuad {
                    order: 0,
                    texture: q.texture,
                    opacity: q.opacity,
                    flags: q.flags,
                    shade: q.shade,
                    pad: [0; 3],
                    bounds: q.bounds,
                    content_mask,
                    uv: q.uv,
                    transform: Transform3D { m: q.transform }.then(on_screen).m,
                    screen_bounds: scale_bounds(q.screen_bounds),
                })
            }
            Primitive::TexturedMesh(m) => {
                let content_mask = scale_mask(&m.content_mask);
                if content_mask.bounds.is_empty() {
                    return None;
                }
                let on_screen = Transform3D::translate(-origin.x.0, -origin.y.0, 0.)
                    .then(Transform3D::scale(scale, scale, 1.))
                    .then(Transform3D::translate(origin.x.0 + offset.0, origin.y.0 + offset.1, 0.));
                Primitive::TexturedMesh(TexturedMesh {
                    order: 0,
                    texture: m.texture,
                    opacity: m.opacity,
                    flags: m.flags,
                    shade: m.shade,
                    content_mask,
                    transform: Transform3D { m: m.transform }.then(on_screen).m,
                    screen_bounds: scale_bounds(m.screen_bounds),
                    vertices: m.vertices.clone(),
                    indices: m.indices.clone(),
                })
            }
        };
        Some(out)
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
    textured_meshes_start: usize,
    textured_meshes_iter: Peekable<slice::Iter<'a, TexturedMesh>>,
    textured_quads_start: usize,
    textured_quads_iter: Peekable<slice::Iter<'a, TexturedQuad>>,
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
            (
                self.textured_quads_iter.peek().map(|s| s.order),
                PrimitiveKind::TexturedQuad,
            ),
            (
                self.textured_meshes_iter.peek().map(|s| s.order),
                PrimitiveKind::TexturedMesh,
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
            PrimitiveKind::TexturedMesh => {
                let start = self.textured_meshes_start;
                let mut end = start + 1;
                self.textured_meshes_iter.next();
                while self
                    .textured_meshes_iter
                    .next_if(|mesh| (mesh.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    end += 1;
                }
                self.textured_meshes_start = end;
                Some(PrimitiveBatch::TexturedMeshes(start..end))
            }
            PrimitiveKind::TexturedQuad => {
                let start = self.textured_quads_start;
                let mut end = start + 1;
                self.textured_quads_iter.next();
                while self
                    .textured_quads_iter
                    .next_if(|quad| (quad.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    end += 1;
                }
                self.textured_quads_start = end;
                Some(PrimitiveBatch::TexturedQuads(start..end))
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
    TexturedQuads(Range<usize>),
    TexturedMeshes(Range<usize>),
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
            Self::TexturedQuads(range) => format!("textured quads ({})", range.len()),
            Self::TexturedMeshes(range) => format!("textured meshes ({})", range.len()),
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

/// A turned rectangle what is painted is cut to, besides the content mask (which is upright): its middle, half its width and height, and the cosine and sine of its
/// clockwise turn. A turned text box's text is cut at the box's own edges (#365: text out of a box turned 45° was seen in the corners of the upright box round it).
/// `half_size` below zero is no cut ([`TurnedClip::NONE`]).
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Copy, Clone, Debug, PartialEq)]
#[repr(C)]
pub struct TurnedClip {
    /// The rectangle's middle.
    pub center: [f32; 2],
    /// Half its width and half its height (below zero: no cut).
    pub half_size: [f32; 2],
    /// The cosine and the sine of its clockwise turn.
    pub turn: [f32; 2],
    /// Unused (the struct is two `Bounds` to the shaders).
    pub pad: [f32; 2],
}

impl TurnedClip {
    /// No cut.
    pub const NONE: Self = Self { center: [0.0, 0.0], half_size: [-1.0, -1.0], turn: [1.0, 0.0], pad: [0.0, 0.0] };

    /// The rectangle of `width` x `height` with its middle at `center`, turned `radians` clockwise.
    pub fn new(center: [f32; 2], width: f32, height: f32, radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self { center, half_size: [width.max(0.0) / 2.0, height.max(0.0) / 2.0], turn: [cos, sin], pad: [0.0, 0.0] }
    }

    /// Whether this cuts at all.
    pub fn is_none(&self) -> bool {
        self.half_size[0] < 0.0 || self.half_size[1] < 0.0
    }

    /// The same rectangle, its middle and sides multiplied by `factor` (pixels to scaled pixels).
    pub fn scale(self, factor: f32) -> Self {
        if self.is_none() {
            return self;
        }
        Self { center: [self.center[0] * factor, self.center[1] * factor], half_size: [self.half_size[0] * factor, self.half_size[1] * factor], ..self }
    }

    /// Whether `(x, y)` is inside (always, for no cut).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        if self.is_none() {
            return true;
        }
        let (dx, dy) = (x - self.center[0], y - self.center[1]);
        let (cos, sin) = (self.turn[0], self.turn[1]);
        let (u, v) = (cos * dx + sin * dy, -sin * dx + cos * dy);
        u.abs() <= self.half_size[0] && v.abs() <= self.half_size[1]
    }
}

impl Default for TurnedClip {
    fn default() -> Self {
        Self::NONE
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
    /// The turned rectangle the sprite is cut to (scaled pixels; added in ibisOffice's fork: #365).
    pub turned_clip: TurnedClip,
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
    /// Always [`TurnedClip::NONE`] (a glyph cut to a turned rectangle is a monochrome one): the field keeps the layout the monochrome sprite's, which the
    /// shaders share (added in ibisOffice's fork: #365).
    pub turned_clip: TurnedClip,
}

impl From<SubpixelSprite> for Primitive {
    fn from(sprite: SubpixelSprite) -> Self {
        Primitive::SubpixelSprite(sprite)
    }
}

/// A color transform the GPU puts on every pixel of a picture: a kind and its coefficients (added in ibisOffice's fork, K0119 stage 3).
///
/// The shaders of the three renderers switch on `kind` in one function (`apply_color_transform`); a new transform is a new kind there and
/// its coefficients in `params`, nothing else changes.
///
/// * kind 0: none.
/// * kind 3: a CMYK press's look (`cmyk`): `params[0]` black generation, `params[1]` ink limit, `params[2..5]` the paper, `params[5]` the lightest black.
/// * kind 2: an opacity from the color. `params[0..3]` weights the red, green and blue, `params[3]` is added; the sum, kept between 0 and 1, multiplies the alpha (the
///   colors are left as they are, as the sprite's own opacity leaves them); `params[4]` is a transparency after it: the alpha is multiplied by 1 - `params[4]` too (0, none,
///   with_opacity no longer sets it, a transparency after a transform of any kind being `transparency`: ibisOffice #365, modified by ibis inc.). A transparent color and an opacity are of
///   this kind (K0119).
/// * kind 1: a matrix. `params[0..9]` is a 3 x 3 matrix (rows), `params[9..12]` the offset, both on the color (red, green, blue in 0..1; the
///   alpha is kept): out = clamp(M * rgb + offset, 0, 1). The picture's colors are straight (not multiplied by its alpha: the pipelines of the three
///   renderers blend with the source's alpha, and the wgpu shader multiplies where its target wants premultiplied colors), so the offset is not scaled by the alpha.
///   Gray, a duotone, sepia, an inversion are all of this kind.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct ColorTransform {
    /// 0: none; 1: a matrix (see above); 2: an opacity from the color; 3: CMYK; 4: a color changed into another; 5: a matrix with an opacity from the source color (the first 12
    /// coefficients are the matrix's, the last 4 the opacity's); others are for later. (Sixteen coefficients since kind 5, ibisOffice K0119: the sprite record is 4 words longer.)
    pub kind: u32,
    /// The coefficients of `kind`.
    pub params: [f32; 16],
    /// A transparency after the transform, whatever its kind (0 none, 1 clear): the picture's alpha is multiplied by 1 - `transparency` after the transform, as the sprite's own opacity
    /// multiplies it (`Window::paint_image_soft` puts it into the sprite's opacity, and into the opacity of the paint record a PDF is made from). So a picture's transparency goes with any
    /// color effect in one pass: a color made transparent, a matrix and a transparency together (ibisOffice #365; modified by ibis inc.).
    pub transparency: f32,
}

impl ColorTransform {
    /// A color matrix (rows) and an offset.
    pub fn matrix(m: [[f32; 3]; 3], offset: [f32; 3]) -> Self {
        let mut params = [0.0; 16];
        for (r, row) in m.iter().enumerate() {
            params[r * 3..r * 3 + 3].copy_from_slice(row);
        }
        params[9..12].copy_from_slice(&offset);
        Self { kind: 1, params, transparency: 0.0 }
    }

    /// A color made transparent: the pixel's opacity falls the nearer its color is to `clear` (red, green, blue in 0..1), by the sum over the channels of
    /// `slope` times the way it is away from it, in the direction of the farther end of the channel (as the SVG filter this replaces: `slope` 85).
    pub fn transparent_color(clear: [f32; 3], slope: f32) -> Self {
        let mut params = [0.0; 16];
        for c in 0..3 {
            // A channel at or above one half counts away from it downward, below it upward.
            let sign = if clear[c] >= 128.0 / 255.0 { -1.0 } else { 1.0 };
            params[c] = sign * slope;
            params[3] -= sign * slope * clear[c];
        }
        Self { kind: 2, params, transparency: 0.0 }
    }

    /// Every pixel's opacity multiplied by `opacity` (0 to 1).
    pub fn opacity(opacity: f32) -> Self {
        let mut params = [0.0; 16];
        params[3] = opacity;
        Self { kind: 2, params, transparency: 0.0 }
    }

    /// The transform whose pixels are then made `opacity` (0 to 1) as opaque again (`transparency`): one transform for a color effect of any kind and an opacity (ibisOffice #365).
    pub fn with_opacity(self, opacity: f32) -> Self {
        let mut out = self;
        out.transparency = 1.0 - (1.0 - self.transparency.clamp(0.0, 1.0)) * opacity.clamp(0.0, 1.0);
        out
    }

    /// What the transform leaves of the alpha after it (`1 - transparency`, between 0 and 1): the factor of the sprite's opacity.
    pub fn opacity_after(&self) -> f32 {
        1.0 - self.transparency.clamp(0.0, 1.0)
    }

    /// A CMYK press's look of the colors (K0124): each color is split into cyan, magenta, yellow and black (the black is `black_generation` of the gray part: 0 to 1), the
    /// inks are kept to `ink_limit` in all (0 to 4, as a share: 3.0 is 300 %), and the colors are made again as the inks on `paper` (red, green, blue in 0..1) with a full
    /// black no darker than `black_level` (0 to 1). A formula, not a profile (kind 3 of the shaders).
    pub fn cmyk(black_generation: f32, ink_limit: f32, paper: [f32; 3], black_level: f32) -> Self {
        let mut params = [0.0; 16];
        params[0] = black_generation;
        params[1] = ink_limit;
        params[2..5].copy_from_slice(&paper);
        params[5] = black_level;
        Self { kind: 3, params, transparency: 0.0 }
    }

    /// A matrix (as `matrix`) and, in the same pass, an opacity from the color the pixel had before the matrix (kind 5; ibisOffice K0119): the weighted sum `weights` of red, green and blue and
    /// `constant`, kept between 0 and 1, multiplies the alpha. A color made transparent (`transparent_color`) or an opacity (`opacity`) together with the matrices of a picture's effects.
    pub fn matrix_with_opacity(m: [[f32; 3]; 3], offset: [f32; 3], weights: [f32; 3], constant: f32) -> Self {
        let mut t = Self::matrix(m, offset);
        t.kind = 5;
        t.params[12..15].copy_from_slice(&weights);
        t.params[15] = constant;
        t
    }

    /// A color changed into another (kind 4; ibisOffice K0119, PowerPoint's "change color": `a:clrChange`): the nearer a pixel's color is to `from` (red, green, blue in 0..1), the more of
    /// `to` it takes. `mask` is the sum over the channels of how far the channel is from `from`'s, times `scale` (`255 / 4`: four levels away is as far as a channel counts), kept to 1; the
    /// pixel is `to` with its alpha times `1 - mask` laid under the pixel with its alpha times `mask` (the same as the SVG filter this replaces, so that the picture does not change).
    pub fn color_change(from: [f32; 3], to: [f32; 3], scale: f32) -> Self {
        let mut params = [0.0; 16];
        params[0..3].copy_from_slice(&from);
        params[3..6].copy_from_slice(&to);
        params[6] = scale;
        Self { kind: 4, params, transparency: 0.0 }
    }

    /// The transformed color of one pixel (red, green, blue, alpha in 0..1, the colors not multiplied by the alpha): the reference of the shaders' `apply_color_transform`
    /// (the shaders and this give the same within 1/255), used where the pixels are made on the CPU (the PDF export).
    pub fn apply_unit(&self, rgba: [f32; 4]) -> [f32; 4] {
        let p = &self.params;
        let [r, g, b, a] = rgba;
        match self.kind {
            1 => {
                // A matrix and an offset on the straight colors, kept between 0 and 1; the alpha is kept.
                let out = [
                    p[0] * r + p[1] * g + p[2] * b + p[9],
                    p[3] * r + p[4] * g + p[5] * b + p[10],
                    p[6] * r + p[7] * g + p[8] * b + p[11],
                ];
                [out[0].clamp(0.0, 1.0), out[1].clamp(0.0, 1.0), out[2].clamp(0.0, 1.0), a]
            }
            2 => {
                // An opacity from the color: the alpha is multiplied, the colors are as they are.
                let m = (p[0] * r + p[1] * g + p[2] * b + p[3]).clamp(0.0, 1.0) * (1.0 - p[4]);
                [r, g, b, a * m]
            }
            3 => {
                let (c, m, y) = (1.0 - r, 1.0 - g, 1.0 - b);
                let k = p[0].clamp(0.0, 1.0) * c.min(m).min(y);
                let d = (1.0 - k).max(1e-6);
                let (mut c, mut m, mut y, mut k) = ((c - k) / d, (m - k) / d, (y - k) / d, k);
                let total = c + m + y + k;
                if total > p[1] && total > 1e-6 {
                    let f = (p[1] / total).max(0.0);
                    (c, m, y, k) = (c * f, m * f, y * f, k * f);
                }
                let ink = |v: f32| (1.0 - v) * (1.0 - k);
                let lift = p[5].clamp(0.0, 1.0);
                let out = |paper: f32, v: f32| lift + (1.0 - lift) * paper * ink(v);
                [out(p[2], c), out(p[3], m), out(p[4], y), a]
            }
            5 => {
                let out = [
                    p[0] * r + p[1] * g + p[2] * b + p[9],
                    p[3] * r + p[4] * g + p[5] * b + p[10],
                    p[6] * r + p[7] * g + p[8] * b + p[11],
                ];
                let m = (p[12] * r + p[13] * g + p[14] * b + p[15]).clamp(0.0, 1.0);
                [out[0].clamp(0.0, 1.0), out[1].clamp(0.0, 1.0), out[2].clamp(0.0, 1.0), a * m]
            }
            4 => {
                let d = |c: f32, f: f32| ((c - f).abs() * p[6]).min(1.0);
                let m = (d(r, p[0]) + d(g, p[1]) + d(b, p[2])).min(1.0);
                let (swap_a, keep_a) = (a * (1.0 - m), a * m);
                let out_a = swap_a + keep_a * (1.0 - swap_a);
                if out_a <= 0.0 {
                    return [0.0, 0.0, 0.0, 0.0];
                }
                let mix = |to: f32, c: f32| (to * swap_a + c * keep_a * (1.0 - swap_a)) / out_a;
                [mix(p[3], r).clamp(0.0, 1.0), mix(p[4], g).clamp(0.0, 1.0), mix(p[5], b).clamp(0.0, 1.0), out_a]
            }
            _ => rgba,
        }
    }

    /// `apply_unit` on RGBA bytes (the colors not multiplied by the alpha).
    pub fn apply_rgba(&self, rgba: &mut [u8]) {
        if self.kind == 0 {
            return;
        }
        for pixel in rgba.chunks_exact_mut(4) {
            let unit = |v: u8| f32::from(v) / 255.0;
            let out = self.apply_unit([unit(pixel[0]), unit(pixel[1]), unit(pixel[2]), unit(pixel[3])]);
            for (to, v) in pixel.iter_mut().zip(out) {
                *to = (v * 255.0).round() as u8;
            }
        }
    }

    /// The luminance (Rec. 709) as gray.
    pub fn grayscale() -> Self {
        let w = [0.2126, 0.7152, 0.0722];
        Self::matrix([w, w, w], [0.0; 3])
    }

    /// The luminance mapped from `dark` (black) to `light` (white), each (red, green, blue) in 0..1: a duotone.
    pub fn duotone(dark: [f32; 3], light: [f32; 3]) -> Self {
        let w = [0.2126, 0.7152, 0.0722];
        let row = |c: usize| {
            let d = light[c] - dark[c];
            [w[0] * d, w[1] * d, w[2] * d]
        };
        Self::matrix([row(0), row(1), row(2)], dark)
    }
}

/// A closed outline that a picture can be cut to: contours of points in 0..1 of the shape's frame, each closed by the last point being joined to the first (added in
/// ibisOffice's fork, K0119 B). A contour inside another is a hole (the inside is by the even-odd rule).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeOutline {
    /// The contours.
    pub contours: Vec<Vec<[f32; 2]>>,
}

impl ShapeOutline {
    /// How many points the outline has in the table (each contour's first point is repeated at its end).
    pub fn point_count(&self) -> usize {
        self.contours.iter().filter(|c| c.len() >= 3).map(|c| c.len() + 1).sum()
    }

    fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for contour in &self.contours {
            contour.len().hash(&mut hasher);
            for p in contour {
                p[0].to_bits().hash(&mut hasher);
                p[1].to_bits().hash(&mut hasher);
            }
        }
        hasher.finish()
    }
}


/// The cells of the grid over an outline's frame (per side): a pixel looks only at the edges near its cell.
pub const SHAPE_GRID: usize = 16;

/// The distance from the segment `a` to `b` to the rectangle (x0, y0) to (x1, y1) (0 when they meet).
fn segment_rect_distance(a: [f32; 2], b: [f32; 2], rect: [f32; 4]) -> f32 {
    let [x0, y0, x1, y1] = rect;
    // The segment meets the rectangle: an end inside it, or a crossing of one of its sides.
    let inside = |p: [f32; 2]| p[0] >= x0 && p[0] <= x1 && p[1] >= y0 && p[1] <= y1;
    let point_segment = |p: [f32; 2], s: [f32; 2], e: [f32; 2]| {
        let (dx, dy) = (e[0] - s[0], e[1] - s[1]);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 1e-20 { (((p[0] - s[0]) * dx + (p[1] - s[1]) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let (qx, qy) = (s[0] + t * dx - p[0], s[1] + t * dy - p[1]);
        (qx * qx + qy * qy).sqrt()
    };
    let cross = |p: [f32; 2], q: [f32; 2], r: [f32; 2], s: [f32; 2]| {
        let o = |u: [f32; 2], v: [f32; 2], w: [f32; 2]| (v[0] - u[0]) * (w[1] - u[1]) - (v[1] - u[1]) * (w[0] - u[0]);
        (o(p, q, r) > 0.0) != (o(p, q, s) > 0.0) && (o(r, s, p) > 0.0) != (o(r, s, q) > 0.0)
    };
    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
    if inside(a) || inside(b) {
        return 0.0;
    }
    for i in 0..4 {
        if cross(a, b, corners[i], corners[(i + 1) % 4]) {
            return 0.0;
        }
    }
    let mut d = f32::MAX;
    for corner in corners {
        d = d.min(point_segment(corner, a, b));
    }
    for p in [a, b] {
        // The nearest point of the rectangle to the end.
        let q = [p[0].clamp(x0, x1), p[1].clamp(y0, y1)];
        d = d.min(((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt());
    }
    d
}

/// The table's points for an outline: a header (the number of points, the grid's side), the points (x, y, 1 on the first of a contour, 0; each contour closed by its first
/// point repeated), the grid's cells (where its edges are in the list of edges, how many, 1 if the middle of the cell's left side is inside the outline by the even-odd
/// rule, 0), and the list of edges (the index of an edge's first point): the cell's edges are those within one cell's width of it. A pixel then needs only its cell's edges:
/// the nearest one for the distance, and the ones that the way from the cell's left side to the pixel crosses for the inside.
fn build_shape(outline: &ShapeOutline) -> Vec<[f32; 4]> {
    let mut points: Vec<[f32; 4]> = Vec::new();
    for contour in outline.contours.iter().filter(|c| c.len() >= 3) {
        for (i, p) in contour.iter().chain(std::iter::once(&contour[0])).enumerate() {
            points.push([p[0], p[1], if i == 0 { 1.0 } else { 0.0 }, 0.0]);
        }
    }
    let edges: Vec<usize> = (0..points.len().saturating_sub(1)).filter(|k| points[k + 1][2] < 0.5).collect();
    let g = SHAPE_GRID;
    let step = 1.0 / g as f32;
    let mut cells: Vec<[f32; 4]> = Vec::with_capacity(g * g);
    let mut indices: Vec<[f32; 4]> = Vec::new();
    for iy in 0..g {
        for ix in 0..g {
            let rect = [ix as f32 * step, iy as f32 * step, (ix + 1) as f32 * step, (iy + 1) as f32 * step];
            let first = indices.len();
            for &k in &edges {
                if segment_rect_distance([points[k][0], points[k][1]], [points[k + 1][0], points[k + 1][1]], rect) <= step {
                    indices.push([k as f32, 0.0, 0.0, 0.0]);
                }
            }
            // The middle of the cell is inside when a ray to the left crosses an odd number of edges (the place the renderers count the crossings of the way to a pixel from; the middle of the cell's left side
            // was on the edge of a rectangle's first column, where which way the edge runs decided: modified by ibis inc., ibisOffice softedge).
            let (cx, cy) = ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
            let mut odd = false;
            for &k in &edges {
                let (a, b) = (points[k], points[k + 1]);
                if (a[1] <= cy) != (b[1] <= cy) {
                    let x = a[0] + (cy - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                    if x < cx {
                        odd = !odd;
                    }
                }
            }
            cells.push([first as f32, (indices.len() - first) as f32, if odd { 1.0 } else { 0.0 }, 0.0]);
        }
    }
    let mut out = Vec::with_capacity(1 + points.len() + cells.len() + indices.len());
    out.push([points.len() as f32, g as f32, 0.0, 0.0]);
    out.extend(points);
    out.extend(cells);
    out.extend(indices);
    out
}

/// The most points one frame's table holds (the outlines of the pictures drawn in it); the outlines past it are not given (their pictures are then not cut).
pub const SHAPE_TABLE_MAX_POINTS: usize = 1 << 16;

/// The most points of the outlines a window keeps built for the frames to come; past it, the ones used longest ago are let go (built again when asked again).
pub const SHAPE_CACHE_MAX_POINTS: usize = 1 << 20;

/// The outlines pictures are cut to, built (`build_shape`) and kept for a window by a handle that is never given again (a sprite carries it: `PolychromeSprite::shape_handle`).
/// Each frame's table (`ShapeTable`) is made of the outlines its sprites name (modified by ibis inc., K0119 T23b: the window's one table kept every outline it was given and was full
/// after some 60 different shapes, 65,536 points; a picture given a new outline after that was not cut).
#[derive(Default)]
pub struct ShapeCache {
    inner: std::sync::Mutex<ShapeCacheInner>,
}

#[derive(Default)]
struct ShapeCacheInner {
    /// The handle of an outline, by its key.
    handles: std::collections::HashMap<u64, u32>,
    /// The built points of a handle, its key, and the number of the frame that used it last.
    built: std::collections::HashMap<u32, (u64, std::sync::Arc<Vec<[f32; 4]>>, u64)>,
    points: usize,
    last_handle: u32,
    frame: u64,
}

impl ShapeCache {
    /// The handle of `outline`, built and kept if it is not; 0 when it has no contour of three points or is larger than a frame's table.
    pub fn insert(&self, outline: &ShapeOutline) -> u32 {
        if outline.point_count() == 0 {
            return 0;
        }
        let key = outline.key();
        let mut inner = self.inner.lock().unwrap();
        if let Some(handle) = inner.handles.get(&key).copied() {
            return handle;
        }
        let built = build_shape(outline);
        if built.len() > SHAPE_TABLE_MAX_POINTS {
            return 0;
        }
        inner.last_handle = inner.last_handle.wrapping_add(1).max(1);
        let handle = inner.last_handle;
        inner.points += built.len();
        let frame = inner.frame;
        inner.built.insert(handle, (key, std::sync::Arc::new(built), frame));
        inner.handles.insert(key, handle);
        inner.forget_old();
        handle
    }

    /// One frame's table of the outlines of `handles` (in that order, each once), and where each is in it; an outline let go, or past the table's room, is not in it.
    fn table(&self, handles: &[u32]) -> (Vec<[f32; 4]>, std::collections::HashMap<u32, (u32, u32)>) {
        let mut inner = self.inner.lock().unwrap();
        inner.frame += 1;
        let frame = inner.frame;
        let mut points = Vec::new();
        let mut ranges = std::collections::HashMap::new();
        for handle in handles {
            let Some(entry) = inner.built.get_mut(handle) else { continue };
            entry.2 = frame;
            if points.len() + entry.1.len() > SHAPE_TABLE_MAX_POINTS {
                continue;
            }
            ranges.insert(*handle, (points.len() as u32, entry.1.len() as u32));
            points.extend_from_slice(&entry.1);
        }
        (points, ranges)
    }
}

impl ShapeCacheInner {
    /// Past `SHAPE_CACHE_MAX_POINTS`, the outlines used longest ago are let go (not those of the frame being made).
    fn forget_old(&mut self) {
        if self.points <= SHAPE_CACHE_MAX_POINTS {
            return;
        }
        let mut by_age: Vec<(u64, u32)> = self.built.iter().filter(|(_, e)| e.2 < self.frame).map(|(h, e)| (e.2, *h)).collect();
        by_age.sort_unstable();
        for (_, handle) in by_age {
            if self.points <= SHAPE_CACHE_MAX_POINTS {
                break;
            }
            if let Some((key, built, _)) = self.built.remove(&handle) {
                self.points -= built.len();
                self.handles.remove(&key);
            }
        }
    }
}

/// The outlines the pictures of a frame are cut to, as the renderers read them: a point is (x, y, 1 on the first point of a contour else 0, 0). Made when the frame's scene
/// is finished (`Scene::finish`) from the outlines its sprites and those of its offscreen passes name (their `shape_start` and `shape_count` are then set), so a sprite
/// replayed from an earlier frame (a cached paint) is given its outline again. The scene's offscreen passes share their scene's table (the renderers bind it once a frame).
/// Modified by ibis inc. (K0119 T23b): it was the window's one table of every outline given.
#[derive(Default)]
pub struct ShapeTable {
    cache: std::sync::Arc<ShapeCache>,
    packed: std::sync::Mutex<(u64, std::sync::Arc<Vec<[f32; 4]>>)>,
}

impl ShapeTable {
    /// A frame's table made from the window's `cache`.
    pub fn new(cache: std::sync::Arc<ShapeCache>) -> Self {
        Self { cache, packed: Default::default() }
    }

    /// The points and a number that changes when they do (the renderers upload them when it changed): the same outlines give the same number, in either of a window's frames.
    pub fn points(&self) -> (u64, std::sync::Arc<Vec<[f32; 4]>>) {
        self.packed.lock().unwrap().clone()
    }

    /// Make the table of the outlines `handles` name; where each is in it.
    fn pack(&self, handles: &[u32]) -> std::collections::HashMap<u32, (u32, u32)> {
        use std::hash::{Hash, Hasher};
        let (points, ranges) = self.cache.table(handles);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for handle in handles {
            (handle, ranges.get(handle)).hash(&mut hasher);
        }
        // (Never 0 or u64::MAX: the renderers' "nothing uploaded yet".)
        let version = hasher.finish().clamp(1, u64::MAX - 1);
        let mut packed = self.packed.lock().unwrap();
        if packed.0 != version {
            *packed = (version, std::sync::Arc::new(points));
        }
        ranges
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PolychromeSprite {
    pub order: DrawOrder,
    /// Bit 0: the picture is mirrored left-right, bit 1: top-bottom (before the rotation), bit 2: it is cut to the ellipse inscribed in `bounds` (K0119).
    /// Added in ibisOffice's fork (K0119); this word was padding.
    pub flip: u32,
    pub grayscale: PaddedBool32,
    pub opacity: f32,
    /// Clockwise rotation of the sprite about the center of `bounds`, in radians (K0119).
    pub rotation: f32,
    pub rotation_pad: u32,
    /// The part of the tile that is drawn, in 0..1 of the tile: left, top, width, height (K0119 stage 2; the tile is whole, not cut).
    pub uv_left: f32,
    pub uv_top: f32,
    pub uv_width: f32,
    pub uv_height: f32,
    /// The kind of color transform put on the sample (`ColorTransform::kind`: 0 none) and its coefficients (K0119 stage 3).
    pub color_kind: u32,
    pub color_params: [f32; 16],
    /// The outline the picture is cut to, as the window's `ShapeCache` names it (0: none); the scene's table gives `shape_start` and `shape_count` from it when it is finished.
    /// Padding to the renderers (this word was `color_pad`: modified by ibis inc., K0119 T23b).
    pub shape_handle: u32,
    /// The outline a picture is cut to: where its points start in the shape table (`Scene::shape_table`) and how many there are; 0 points: none (K0119 B).
    pub shape_start: u32,
    pub shape_count: u32,
    /// A soft edge (K0119): where the opacity is half, and the spread of the rise, inside the edge, in pixels (0, 0: none): opacity = Phi((depth - soft_shift) / soft_sigma).
    pub soft_shift: f32,
    pub soft_sigma: f32,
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
    #[cfg(target_os = "macos")]
    pub image_buffer: core_video::pixel_buffer::CVPixelBuffer,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

/// The name of an offscreen texture (see `Window::paint_offscreen`), chosen by the caller.
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct OffscreenId(pub u32);

/// A pass drawn to a texture before the scene it belongs to is drawn. Its primitives are in the texture's own
/// coordinates (device pixels, the origin at its top left).
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[allow(missing_docs)]
pub struct OffscreenPass {
    pub id: OffscreenId,
    pub size: Size<DevicePixels>,
    pub scene: Scene,
    /// Asked for with [`Window::read_back_offscreen`]: the renderer gives the pass's pixels to it once it has drawn them.
    pub readback: Option<OffscreenReadbackSender>,
}

/// The pixels of an offscreen pass, read back from the texture: straight (not premultiplied) RGBA, 8 bits each, row by row from the top left,
/// `width * height * 4` bytes.
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Debug)]
pub struct OffscreenPixels {
    /// Width in device pixels.
    pub width: u32,
    /// Height in device pixels.
    pub height: u32,
    /// The pixels as R, G, B, A.
    pub rgba: Vec<u8>,
}

#[derive(Default)]
struct ReadbackState {
    claimed: bool,
    result: Option<Option<OffscreenPixels>>,
    waker: Option<std::task::Waker>,
}

/// The pixels of an offscreen pass, to come (see [`Window::read_back_offscreen`]): a future that is ready with the picture when the renderer has
/// drawn the pass and the graphics device has copied it (`None` when the pass was not drawn, or the renderer cannot read it back). It does not
/// block: in the browser the copy finishes on a later turn of its event loop.
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
pub struct OffscreenReadback {
    shared: std::sync::Arc<std::sync::Mutex<ReadbackState>>,
}

/// The renderer's end of an [`OffscreenReadback`].
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone)]
pub struct OffscreenReadbackSender {
    shared: std::sync::Arc<std::sync::Mutex<ReadbackState>>,
}

impl OffscreenReadback {
    /// A readback and the end that completes it.
    pub fn channel() -> (OffscreenReadbackSender, OffscreenReadback) {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(ReadbackState::default()));
        (OffscreenReadbackSender { shared: shared.clone() }, OffscreenReadback { shared })
    }

    /// A readback that is over already, with no picture.
    pub fn unavailable() -> OffscreenReadback {
        let (sender, readback) = Self::channel();
        sender.complete(None);
        readback
    }
}

impl OffscreenReadbackSender {
    /// Takes the job of reading the pass back: true for the first caller only (a scene drawn again does not copy again).
    pub fn claim(&self) -> bool {
        let mut state = self.shared.lock().unwrap();
        !std::mem::replace(&mut state.claimed, true)
    }

    /// Whether the pixels (or the lack of them) have been given.
    pub fn is_complete(&self) -> bool {
        self.shared.lock().unwrap().result.is_some()
    }

    /// Gives the pixels, or `None` when there are none, and wakes whoever waits.
    pub fn complete(&self, pixels: Option<OffscreenPixels>) {
        let waker = {
            let mut state = self.shared.lock().unwrap();
            if state.result.is_some() {
                return;
            }
            state.claimed = true;
            state.result = Some(pixels);
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl std::future::Future for OffscreenReadback {
    type Output = Option<OffscreenPixels>;

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        let mut state = self.shared.lock().unwrap();
        match state.result.take() {
            Some(result) => std::task::Poll::Ready(result),
            None => {
                state.waker = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        }
    }
}

/// An offscreen texture drawn as a rectangle that a 4x4 transform places in 3D, with an opacity.
///
/// The rectangle `bounds` (on the plane z = 0, in device pixels) is mapped by `transform` to homogeneous screen
/// coordinates (x, y, z, w), in device pixels of the window: the screen position is (x / w, y / w), and the texture is
/// interpolated with perspective. A part of the rectangle at or behind the eye (w <= 0) is cut away. Drawn like the
/// other primitives in the order of painting, so a scene of several quads is drawn back to front by the caller.
///
/// This struct is read by the GPU as it is (144 bytes, then `screen_bounds`).
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
#[allow(missing_docs)]
pub struct TexturedQuad {
    pub order: DrawOrder,
    pub texture: OffscreenId,
    pub opacity: f32,
    /// Bit 0 ([`TexturedQuad::CULL_BACK`]): do not draw the face that turns its back to the viewer.
    pub flags: u32,
    /// A multiplier of the colors (not the alpha): 1 leaves them, less darkens (a face turned away from the light).
    pub shade: f32,
    #[doc(hidden)]
    pub pad: [u32; 3],
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    /// The part of the texture drawn: (left, top, width, height) in 0..1 of the texture.
    pub uv: [f32; 4],
    /// Column-major.
    pub transform: [f32; 16],
    /// The box that holds the drawn quad on the screen (to place it in the order of drawing).
    pub screen_bounds: Bounds<ScaledPixels>,
}

impl TexturedQuad {
    /// Do not draw the face that turns its back to the viewer.
    pub const CULL_BACK: u32 = 1;
}

/// A vertex of a [`TexturedMesh`]: a point (x, y, z) in device pixels of the mesh's plane space (the same space the mesh's transform
/// takes, as for [`TexturedQuad::bounds`]) and the point of the texture (u, v in 0..1) drawn there. 32 bytes, read by the GPU as it is.
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
#[allow(missing_docs)]
pub struct MeshVertex {
    pub position: [f32; 3],
    /// The vertex's shade (1: as the mesh's `shade` says): it multiplies the colors at this corner and is interpolated across the triangle (K0119-era #88: smooth cloth).
    pub shade: f32,
    pub uv: [f32; 2],
    pub pad1: [f32; 2],
}

impl MeshVertex {
    /// A vertex at `position` showing the texture's point `uv`.
    pub fn new(position: [f32; 3], uv: [f32; 2]) -> Self {
        Self { position, shade: 1.0, uv, pad1: [0.; 2] }
    }

    /// The same vertex with its own shade (it multiplies the mesh's, and is interpolated across the triangle).
    pub fn with_shade(mut self, shade: f32) -> Self {
        self.shade = shade;
        self
    }
}

/// An offscreen texture drawn on a triangle mesh (curved or folded surfaces: a page curling, a cloth), the mesh placed in 3D by
/// `transform` as for [`TexturedQuad`]. The triangles are `indices` (three per triangle, clockwise on the screen is the front (the corners top left, top right, bottom left of a quad are)),
/// the front face being the one drawn when `flags` has [`TexturedQuad::CULL_BACK`].
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Debug)]
#[allow(missing_docs)]
pub struct TexturedMesh {
    pub order: DrawOrder,
    pub texture: OffscreenId,
    pub opacity: f32,
    pub flags: u32,
    pub shade: f32,
    pub content_mask: ContentMask<ScaledPixels>,
    pub transform: [f32; 16],
    pub screen_bounds: Bounds<ScaledPixels>,
    pub vertices: Arc<Vec<MeshVertex>>,
    pub indices: Arc<Vec<u32>>,
}

impl From<TexturedMesh> for Primitive {
    fn from(mesh: TexturedMesh) -> Self {
        Primitive::TexturedMesh(mesh)
    }
}

impl From<TexturedQuad> for Primitive {
    fn from(quad: TexturedQuad) -> Self {
        Primitive::TexturedQuad(quad)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[expect(missing_docs)]
pub struct PathId(pub usize);

/// A step of a [`PathOutline`].
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutlineVerb {
    /// Start a new contour at the point.
    MoveTo(Point<Pixels>),
    /// A straight line to the point.
    LineTo(Point<Pixels>),
    /// A quadratic curve through the control point to the point.
    QuadTo(Point<Pixels>, Point<Pixels>),
    /// A cubic curve through the two control points to the point.
    CubicTo(Point<Pixels>, Point<Pixels>, Point<Pixels>),
    /// Close the contour.
    Close,
}

/// How a [`PathOutline`] is stroked.
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutlineStroke {
    /// The width of the line.
    pub width: Pixels,
    /// Round ends (else butt ends).
    pub round_caps: bool,
    /// Round joins (else miter joins).
    pub round_joins: bool,
    /// The dashes the line is drawn in (a PDF's `d` operator); `None` for a whole line. The outline's contours are then
    /// the line itself, not cut into dashes (the tessellated path, for the screen, is).
    pub dash: Option<OutlineDash>,
}

/// The most lengths an [`OutlineDash`] holds (a dash-dot-dot pattern has six).
pub const MAX_OUTLINE_DASH: usize = 6;

/// The dashes of a stroked outline: the lengths of the dashes and the gaps in turn (so an even number of them), and
/// how far into the pattern the line starts.
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OutlineDash {
    /// The lengths, in pixels, the first `len` of them.
    pub array: [f32; MAX_OUTLINE_DASH],
    /// How many of `array` are there.
    pub len: usize,
    /// Where in the pattern, in pixels, the line starts.
    pub phase: f32,
}

impl OutlineDash {
    /// The lengths of the dashes and the gaps in turn.
    pub fn pattern(&self) -> &[f32] {
        &self.array[..self.len.min(MAX_OUTLINE_DASH)]
    }
}

/// The outline a [`Path`] built by a [`crate::PathBuilder`] was tessellated
/// from, filled or stroked, for drawing it as vector graphics (in a PDF).
///
/// Added in ibisOffice's fork of gpui-pre 0.3.6.
#[derive(Clone, Debug, PartialEq)]
pub struct PathOutline {
    /// The contours.
    pub verbs: Vec<OutlineVerb>,
    /// `None` for a filled outline.
    pub stroke: Option<OutlineStroke>,
}

impl PathOutline {
    /// The outline moved by `by`.
    pub fn translated(&self, by: Point<Pixels>) -> Self {
        let m = |p: Point<Pixels>| p + by;
        let verbs = self
            .verbs
            .iter()
            .map(|v| match *v {
                OutlineVerb::MoveTo(p) => OutlineVerb::MoveTo(m(p)),
                OutlineVerb::LineTo(p) => OutlineVerb::LineTo(m(p)),
                OutlineVerb::QuadTo(c, p) => OutlineVerb::QuadTo(m(c), m(p)),
                OutlineVerb::CubicTo(c1, c2, p) => OutlineVerb::CubicTo(m(c1), m(c2), m(p)),
                OutlineVerb::Close => OutlineVerb::Close,
            })
            .collect();
        Self { verbs, stroke: self.stroke }
    }
}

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
    /// The outline the path was tessellated from, when built by a
    /// [`crate::PathBuilder`] (added in ibisOffice's fork).
    pub outline: Option<Arc<PathOutline>>,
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
            outline: None,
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
            outline: self.outline.clone(),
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
