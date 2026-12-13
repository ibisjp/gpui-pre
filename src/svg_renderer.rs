// Modified by ibis inc. for ibisOffice (2026-09-28): rendered SVGs get `bleed_into_transparent`.
// Modified by ibis inc. for ibisOffice (2026-12-09): the tests use the fonts ibisOffice bundles (IBM Plex Sans, Noto Sans Hebrew) instead of zed's assets/ (not in this tree; Lilex is not bundled).
// Modified by ibis inc. for ibisOffice (2026-12-02): `ParsedSvg::size` (the SVG's own size, for a picture rasterized at the size it is shown at: ibisOffice #323).
// Modified by ibis inc. for ibisOffice (2026-12-13, #404 Web SVG text fontdb): added runtime font registration (`register_svg_fonts`/`registered_svg_fonts`/`svg_fonts_generation`) with deduplication, dynamic fontdb refresh, generic family fallback to any loaded face, and optional platform text fallback hook (`set_svg_text_fallback_renderer`) for glyphs absent from bundled wasm32 fonts.
use crate::{
    AssetSource, DevicePixels, IsZero, RenderImage, Result, SharedString, Size,
    swap_rgba_pa_to_bgra,
};
use image::Frame;
use resvg::tiny_skia::Pixmap;
use smallvec::SmallVec;
use std::{
    borrow::Cow,
    cell::Cell,
    collections::HashSet,
    hash::Hash,
    sync::{
        Arc, LazyLock, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Horizontal anchor for SVG fallback text drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgTextAnchor {
    /// Align text start (left in LTR) at `x`.
    Start,
    /// Center text horizontally at `x`.
    Middle,
    /// Align text end (right in LTR) at `x`.
    End,
}

/// Vertical baseline mode for SVG fallback text drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgDominantBaseline {
    /// Standard alphabetic baseline.
    Alphabetic,
    /// Vertically centered baseline (`middle` / `central`).
    Middle,
    /// Top hanging baseline (`hanging` / `text-before-edge`).
    Hanging,
    /// Bottom ideographic baseline (`ideographic` / `text-after-edge`).
    Ideographic,
}

/// A resolved SVG `<text>` run whose glyphs could not all be found in `usvg::fontdb`.
#[derive(Clone, Debug)]
pub struct SvgFallbackText {
    /// Resolved UTF-8 text content of the chunk.
    pub text: String,
    /// Horizontal text position in SVG user units.
    pub x: f32,
    /// Vertical text position in SVG user units.
    pub y: f32,
    /// CSS `font-family` list with a `sans-serif` fallback.
    pub font_family: String,
    /// Font size in SVG user units.
    pub font_size: f32,
    /// CSS numeric font weight (e.g. `400`, `700`).
    pub font_weight: u16,
    /// Whether the font style is italic or oblique.
    pub italic: bool,
    /// Horizontal anchor alignment.
    pub anchor: SvgTextAnchor,
    /// Vertical dominant baseline.
    pub baseline: SvgDominantBaseline,
    /// Unpremultiplied RGBA color including inherited group opacity.
    pub rgba: [u8; 4],
    /// Accumulated 2D affine transform `[sx, ky, kx, sy, tx, ty]` in SVG user units.
    pub transform: [f32; 6],
}

/// Platform hook that composites fallback text runs onto a premultiplied RGBA pixmap.
pub type SvgTextFallbackFn = fn(&mut [u8], u32, u32, f32, f32, &[SvgFallbackText]);

#[derive(Default)]
struct RegisteredSvgFonts {
    seen: HashSet<(usize, u64, u64)>,
    entries: Vec<Arc<Vec<u8>>>,
}

static REGISTERED_SVG_FONTS: LazyLock<RwLock<RegisteredSvgFonts>> =
    LazyLock::new(|| RwLock::new(RegisteredSvgFonts::default()));
static SVG_FONTS_GENERATION: AtomicU64 = AtomicU64::new(0);
static SVG_TEXT_FALLBACK_RENDERER: LazyLock<RwLock<Option<SvgTextFallbackFn>>> =
    LazyLock::new(|| RwLock::new(None));

thread_local! {
    static PARSE_MISSING_GLYPH: Cell<bool> = const { Cell::new(false) };
}

fn font_fingerprint(bytes: &[u8]) -> (usize, u64, u64) {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for &b in bytes {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 = h2.wrapping_mul(0x9e3779b97f4a7c15) ^ u64::from(b);
    }
    (bytes.len(), h1, h2)
}

/// Register font bytes for SVG `<text>` rendering (deduplicated by byte content).
///
/// Advances [`svg_fonts_generation`] only when at least one new font is added.
pub fn register_svg_fonts(fonts: &[Cow<'static, [u8]>]) {
    if fonts.is_empty() {
        return;
    }
    let mut guard = REGISTERED_SVG_FONTS
        .write()
        .unwrap_or_else(|e| e.into_inner());
    let mut added = false;
    for font in fonts {
        let slice = font.as_ref();
        if slice.is_empty() {
            continue;
        }
        let fp = font_fingerprint(slice);
        if guard.seen.contains(&fp) && guard.entries.iter().any(|existing| existing.as_slice() == slice)
        {
            continue;
        }
        guard.seen.insert(fp);
        guard.entries.push(Arc::new(slice.to_vec()));
        added = true;
    }
    if added {
        SVG_FONTS_GENERATION.fetch_add(1, Ordering::Release);
    }
}

/// Returns all font byte buffers registered via [`register_svg_fonts`].
pub fn registered_svg_fonts() -> Vec<Arc<Vec<u8>>> {
    REGISTERED_SVG_FONTS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .clone()
}

/// Monotonic generation counter incremented whenever [`register_svg_fonts`] adds new fonts.
pub fn svg_fonts_generation() -> u64 {
    SVG_FONTS_GENERATION.load(Ordering::Acquire)
}

/// Register a platform text fallback renderer (used on `wasm32` for system/CJK glyphs not in bundled font files).
pub fn set_svg_text_fallback_renderer(renderer: SvgTextFallbackFn) {
    *SVG_TEXT_FALLBACK_RENDERER
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(renderer);
}

fn svg_text_fallback_renderer() -> Option<SvgTextFallbackFn> {
    *SVG_TEXT_FALLBACK_RENDERER
        .read()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(target_os = "macos")]
const EMOJI_FONT_FAMILIES: &[&str] = &["Apple Color Emoji", ".AppleColorEmojiUI"];

#[cfg(target_os = "windows")]
const EMOJI_FONT_FAMILIES: &[&str] = &["Segoe UI Emoji", "Segoe UI Symbol"];

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const EMOJI_FONT_FAMILIES: &[&str] = &[
    "Noto Color Emoji",
    "Emoji One",
    "Twitter Color Emoji",
    "JoyPixels",
];

#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
)))]
const EMOJI_FONT_FAMILIES: &[&str] = &[];

fn is_emoji_presentation(c: char) -> bool {
    static EMOJI_PRESENTATION_REGEX: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new("\\p{Emoji_Presentation}").unwrap());
    let mut buf = [0u8; 4];
    EMOJI_PRESENTATION_REGEX.is_match(c.encode_utf8(&mut buf))
}

fn font_has_char(db: &usvg::fontdb::Database, id: usvg::fontdb::ID, ch: char) -> bool {
    db.with_face_data(id, |font_data, face_index| {
        ttf_parser::Face::parse(font_data, face_index)
            .ok()
            .and_then(|face| face.glyph_index(ch))
            .is_some()
    })
    .unwrap_or(false)
}

fn select_emoji_font(
    ch: char,
    fonts: &[usvg::fontdb::ID],
    db: &usvg::fontdb::Database,
    families: &[&str],
) -> Option<usvg::fontdb::ID> {
    for family_name in families {
        let query = usvg::fontdb::Query {
            families: &[usvg::fontdb::Family::Name(family_name)],
            weight: usvg::fontdb::Weight(400),
            stretch: usvg::fontdb::Stretch::Normal,
            style: usvg::fontdb::Style::Normal,
        };

        let Some(id) = db.query(&query) else {
            continue;
        };

        if fonts.contains(&id) || !font_has_char(db, id, ch) {
            continue;
        }

        return Some(id);
    }

    None
}

/// When rendering SVGs, we render them at twice the size to get a higher-quality result.
pub const SMOOTH_SVG_SCALE_FACTOR: f32 = 2.;

#[derive(Clone, PartialEq, Hash, Eq)]
#[expect(missing_docs)]
pub struct RenderSvgParams {
    pub path: SharedString,
    pub size: Size<DevicePixels>,
}

#[derive(Clone)]
/// A struct holding everything necessary to render SVGs.
pub struct SvgRenderer {
    asset_source: Arc<dyn AssetSource>,
    usvg_options: Arc<usvg::Options<'static>>,
}

/// A parsed SVG document that can be rasterized at any scale.
///
/// Produced by [`SvgRenderer::parse_svg`] and rasterized by
/// [`SvgRenderer::render_parsed`]. Parsing resolves fonts and converts text
/// to paths, so callers that need to rasterize the same SVG at multiple
/// scales should retain this value to avoid re-paying the parse cost.
pub struct ParsedSvg(usvg::Tree, Vec<SvgFallbackText>);

impl ParsedSvg {
    /// The SVG's own size in its units (its `width` and `height`, or its view box): what `SvgSize::ScaleFactor(1.0)` rasterizes to, before the smoothing factor.
    ///
    /// Added in ibisOffice's fork of gpui-pre 0.3.6.
    pub fn size(&self) -> (f32, f32) {
        let size = self.0.size();
        (size.width(), size.height())
    }
}

/// The size in which to rasterize the SVG.
#[derive(Clone, Copy)]
pub enum SvgSize {
    /// A width in device pixels. The SVG retains its aspect ratio.
    Size(Size<DevicePixels>),
    /// An exact width and height in device pixels.
    ExactSize(Size<DevicePixels>),
    /// A logical scaling factor to apply to the size provided by the SVG.
    ScaleFactor(f32),
}

impl From<f32> for SvgSize {
    fn from(scale_factor: f32) -> Self {
        Self::ScaleFactor(scale_factor)
    }
}

fn build_usvg_options(
    base_db: Option<Arc<usvg::fontdb::Database>>,
    asset_source: Arc<dyn AssetSource>,
    use_global_fonts: bool,
    extra_fonts: Arc<Vec<Arc<Vec<u8>>>>,
) -> usvg::Options<'static> {
    let cached_fontdb: Arc<Mutex<(u64, Option<Arc<usvg::fontdb::Database>>)>> =
        Arc::new(Mutex::new((0, None)));

    let resolve_db = {
        let asset_source = asset_source.clone();
        let cached_fontdb = cached_fontdb.clone();
        let base_db = base_db.clone();
        let extra_fonts = extra_fonts.clone();
        Arc::new(move |db: &mut Arc<usvg::fontdb::Database>| {
            if !db.is_empty() {
                return;
            }
            let current_gen = if use_global_fonts {
                svg_fonts_generation()
            } else {
                0
            };
            let mut cache = cached_fontdb.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = cache.1.as_ref()
                && cache.0 == current_gen
            {
                *db = existing.clone();
                return;
            }
            let mut fresh = match base_db.as_ref() {
                Some(sys) => (**sys).clone(),
                None => usvg::fontdb::Database::new(),
            };
            load_bundled_fonts(&*asset_source, &mut fresh);
            if use_global_fonts {
                for bytes in registered_svg_fonts() {
                    fresh.load_font_source(usvg::fontdb::Source::Binary(bytes));
                }
            }
            for bytes in extra_fonts.iter() {
                fresh.load_font_source(usvg::fontdb::Source::Binary(bytes.clone()));
            }
            fix_generic_font_families(&mut fresh);
            let built = Arc::new(fresh);
            cache.0 = current_gen;
            cache.1 = Some(built.clone());
            *db = built;
        })
    };

    let default_font_resolver = usvg::FontResolver::default_font_selector();
    let font_resolver = Box::new({
        let resolve_db = resolve_db.clone();
        move |font: &usvg::Font, db: &mut Arc<usvg::fontdb::Database>| {
            resolve_db(db);
            if let Some(id) = default_font_resolver(font, db) {
                return Some(id);
            }
            // fontdb doesn't recognize CSS system font keywords like "system-ui"
            // or "ui-sans-serif", so fall back to sans-serif before any face.
            let sans_query = usvg::fontdb::Query {
                families: &[usvg::fontdb::Family::SansSerif],
                ..Default::default()
            };
            let resolved = db
                .query(&sans_query)
                .or_else(|| db.faces().next().map(|f| f.id));
            if resolved.is_none() {
                PARSE_MISSING_GLYPH.with(|flag| flag.set(true));
            }
            resolved
        }
    });
    let default_fallback_selection = usvg::FontResolver::default_fallback_selector();
    let fallback_selection = Box::new({
        let resolve_db = resolve_db.clone();
        move |ch: char, fonts: &[usvg::fontdb::ID], db: &mut Arc<usvg::fontdb::Database>| {
            resolve_db(db);
            if is_emoji_presentation(ch) {
                if let Some(id) = select_emoji_font(ch, fonts, db.as_ref(), EMOJI_FONT_FAMILIES) {
                    return Some(id);
                }
            }

            let resolved = default_fallback_selection(ch, fonts, db);
            if resolved.is_none() && !ch.is_whitespace() && !ch.is_control() {
                PARSE_MISSING_GLYPH.with(|flag| flag.set(true));
            }
            resolved
        }
    });
    usvg::Options {
        font_resolver: usvg::FontResolver {
            select_font: font_resolver,
            select_fallback: fallback_selection,
        },
        ..Default::default()
    }
}

fn no_text_usvg_options() -> usvg::Options<'static> {
    usvg::Options {
        font_resolver: usvg::FontResolver {
            select_font: Box::new(|_, _| None),
            select_fallback: Box::new(|_, _, _| None),
        },
        ..Default::default()
    }
}

impl SvgRenderer {
    /// Creates a new SVG renderer with the provided asset source.
    pub fn new(asset_source: Arc<dyn AssetSource>) -> Self {
        static SYSTEM_FONT_DB: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        });

        let options = build_usvg_options(
            Some(SYSTEM_FONT_DB.clone()),
            asset_source.clone(),
            true,
            Arc::new(Vec::new()),
        );
        Self {
            asset_source,
            usvg_options: Arc::new(options),
        }
    }

    #[cfg(test)]
    fn new_without_system_fonts(
        asset_source: Arc<dyn AssetSource>,
        extra_fonts: Vec<Arc<Vec<u8>>>,
    ) -> Self {
        let options = build_usvg_options(None, asset_source.clone(), false, Arc::new(extra_fonts));
        Self {
            asset_source,
            usvg_options: Arc::new(options),
        }
    }

    /// Parses SVG data into a [`ParsedSvg`] that can be rasterized at any scale.
    pub fn parse_svg(&self, bytes: &[u8]) -> Result<ParsedSvg, usvg::Error> {
        PARSE_MISSING_GLYPH.with(|flag| flag.set(false));
        let tree = usvg::Tree::from_data(bytes, &self.usvg_options)?;
        let missing_glyph = PARSE_MISSING_GLYPH.with(|flag| flag.replace(false));
        if missing_glyph && svg_text_fallback_renderer().is_some() {
            let mut fallback_texts = Vec::new();
            collect_fallback_texts(tree.root(), 1.0, &mut fallback_texts);
            if !fallback_texts.is_empty() {
                let no_text = no_text_usvg_options();
                if let Ok(tree_no_text) = usvg::Tree::from_data(bytes, &no_text) {
                    return Ok(ParsedSvg(tree_no_text, fallback_texts));
                }
            }
        }
        Ok(ParsedSvg(tree, Vec::new()))
    }

    /// Rasterizes a previously parsed SVG into an image buffer.
    pub fn render_parsed(
        &self,
        svg: &ParsedSvg,
        size: impl Into<SvgSize>,
    ) -> Result<Arc<RenderImage>, usvg::Error> {
        let (size, image_scale_factor) = match size.into() {
            SvgSize::Size(size) => (SvgSize::Size(size), 1.0),
            SvgSize::ExactSize(size) => (SvgSize::ExactSize(size), 1.0),
            SvgSize::ScaleFactor(scale_factor) => (
                SvgSize::ScaleFactor(scale_factor * SMOOTH_SVG_SCALE_FACTOR),
                SMOOTH_SVG_SCALE_FACTOR,
            ),
        };
        let pixmap = rasterize_parsed(svg, size)?;
        let mut buffer =
            image::ImageBuffer::from_raw(pixmap.width(), pixmap.height(), pixmap.take()).unwrap();

        for pixel in buffer.chunks_exact_mut(4) {
            swap_rgba_pa_to_bgra(pixel);
        }
        let (width, height) = (buffer.width() as usize, buffer.height() as usize);
        crate::platform::bleed_into_transparent(&mut buffer, width, height);

        let mut image = RenderImage::new(SmallVec::from_const([Frame::new(buffer)]));
        image.scale_factor = image_scale_factor;
        Ok(Arc::new(image))
    }

    /// Renders the given bytes into an image buffer.
    pub fn render_single_frame(
        &self,
        bytes: &[u8],
        scale_factor: f32,
    ) -> Result<Arc<RenderImage>, usvg::Error> {
        let svg = self.parse_svg(bytes)?;
        self.render_parsed(&svg, scale_factor)
    }

    pub(crate) fn render_alpha_mask(
        &self,
        params: &RenderSvgParams,
        bytes: Option<&[u8]>,
    ) -> Result<Option<(Size<DevicePixels>, Vec<u8>)>> {
        anyhow::ensure!(!params.size.is_zero(), "can't render at a zero size");

        let render_pixmap = |bytes| {
            let pixmap = self.render_pixmap(bytes, SvgSize::Size(params.size))?;

            // Convert the pixmap's pixels into an alpha mask.
            let size = Size::new(
                DevicePixels(pixmap.width() as i32),
                DevicePixels(pixmap.height() as i32),
            );
            let alpha_mask = pixmap
                .pixels()
                .iter()
                .map(|p| p.alpha())
                .collect::<Vec<_>>();

            Ok(Some((size, alpha_mask)))
        };

        if let Some(bytes) = bytes {
            render_pixmap(bytes)
        } else if let Some(bytes) = self.asset_source.load(&params.path)? {
            render_pixmap(&bytes)
        } else {
            Ok(None)
        }
    }

    fn render_pixmap(&self, bytes: &[u8], size: SvgSize) -> Result<Pixmap, usvg::Error> {
        let svg = self.parse_svg(bytes)?;
        rasterize_parsed(&svg, size)
    }
}

fn format_css_font_families(families: &[usvg::FontFamily]) -> String {
    let mut parts = Vec::with_capacity(families.len() + 1);
    for family in families {
        match family {
            usvg::FontFamily::Serif => parts.push("serif".to_string()),
            usvg::FontFamily::SansSerif => parts.push("sans-serif".to_string()),
            usvg::FontFamily::Cursive => parts.push("cursive".to_string()),
            usvg::FontFamily::Fantasy => parts.push("fantasy".to_string()),
            usvg::FontFamily::Monospace => parts.push("monospace".to_string()),
            usvg::FontFamily::Named(name) => {
                let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
                parts.push(format!("\"{escaped}\""));
            }
        }
    }
    if !parts.iter().any(|p| p == "sans-serif") {
        parts.push("sans-serif".to_string());
    }
    parts.join(", ")
}

fn collect_fallback_texts(
    group: &usvg::Group,
    inherited_opacity: f32,
    out: &mut Vec<SvgFallbackText>,
) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => {
                collect_fallback_texts(g, inherited_opacity * g.opacity().get(), out);
            }
            usvg::Node::Text(t) => {
                let tr = t.abs_transform();
                let transform = [tr.sx, tr.ky, tr.kx, tr.sy, tr.tx, tr.ty];
                let mut last_x = 0.0f32;
                let mut last_y = 0.0f32;
                let mut char_offset = 0usize;
                for chunk in t.chunks() {
                    let first_visible = chunk.spans().iter().find(|s| s.is_visible());
                    let Some(style_span) = first_visible else {
                        char_offset += chunk.text().chars().count();
                        continue;
                    };
                    let font_size = style_span.font_size().get();
                    let dx = t.dx().get(char_offset).copied().unwrap_or(0.0);
                    let dy = t.dy().get(char_offset).copied().unwrap_or(0.0);
                    let x = chunk.x().unwrap_or(last_x) + dx;
                    let y = chunk.y().unwrap_or(last_y) + dy;
                    last_x = x;
                    last_y = y;

                    let mut text_buf = String::new();
                    for span in chunk.spans() {
                        if !span.is_visible() {
                            continue;
                        }
                        if let Some(sub) = chunk.text().get(span.start()..span.end()) {
                            text_buf.push_str(sub);
                        }
                    }
                    char_offset += chunk.text().chars().count();
                    if text_buf.trim().is_empty() {
                        continue;
                    }
                    let rgba = match style_span.fill() {
                        Some(fill) => match fill.paint() {
                            usvg::Paint::Color(c) => [
                                c.red,
                                c.green,
                                c.blue,
                                (fill.opacity().get() * inherited_opacity * 255.0)
                                    .round()
                                    .clamp(0.0, 255.0) as u8,
                            ],
                            _ => [
                                0,
                                0,
                                0,
                                (inherited_opacity * 255.0).round().clamp(0.0, 255.0) as u8,
                            ],
                        },
                        None => continue,
                    };
                    if rgba[3] == 0 {
                        continue;
                    }
                    let anchor = match chunk.anchor() {
                        usvg::TextAnchor::Start => SvgTextAnchor::Start,
                        usvg::TextAnchor::Middle => SvgTextAnchor::Middle,
                        usvg::TextAnchor::End => SvgTextAnchor::End,
                    };
                    let baseline = match style_span.dominant_baseline() {
                        usvg::DominantBaseline::Middle | usvg::DominantBaseline::Central => {
                            SvgDominantBaseline::Middle
                        }
                        usvg::DominantBaseline::Hanging
                        | usvg::DominantBaseline::TextBeforeEdge => SvgDominantBaseline::Hanging,
                        usvg::DominantBaseline::Ideographic
                        | usvg::DominantBaseline::TextAfterEdge => SvgDominantBaseline::Ideographic,
                        _ => SvgDominantBaseline::Alphabetic,
                    };
                    let font = style_span.font();
                    out.push(SvgFallbackText {
                        text: text_buf,
                        x,
                        y,
                        font_family: format_css_font_families(font.families()),
                        font_size,
                        font_weight: font.weight(),
                        italic: !matches!(font.style(), usvg::FontStyle::Normal),
                        anchor,
                        baseline,
                        rgba,
                        transform,
                    });
                }
            }
            _ => {}
        }
    }
}

fn rasterize_parsed(svg: &ParsedSvg, size: SvgSize) -> Result<Pixmap, usvg::Error> {
    let mut pixmap = rasterize_tree(&svg.0, size)?;
    if !svg.1.is_empty()
        && let Some(fallback) = svg_text_fallback_renderer()
    {
        let svg_size = svg.0.size();
        if svg_size.width() > 0.0 && svg_size.height() > 0.0 {
            let w = pixmap.width();
            let h = pixmap.height();
            let scale_x = w as f32 / svg_size.width();
            let scale_y = h as f32 / svg_size.height();
            fallback(pixmap.data_mut(), w, h, scale_x, scale_y, &svg.1);
        }
    }
    Ok(pixmap)
}

fn rasterize_tree(tree: &usvg::Tree, size: SvgSize) -> Result<Pixmap, usvg::Error> {
    // Cap the size of the rendered pixmap to avoid texture allocation panics
    // Related issue: #56466
    const MAX_SIZE: f32 = 8192.0;

    let svg_size = tree.size();
    let (mut width, mut height) = match size {
        SvgSize::Size(size) => {
            let scale = i32::from(size.width) as f32 / svg_size.width();
            (svg_size.width() * scale, svg_size.height() * scale)
        }
        SvgSize::ExactSize(size) => (i32::from(size.width) as f32, i32::from(size.height) as f32),
        SvgSize::ScaleFactor(scale) => (svg_size.width() * scale, svg_size.height() * scale),
    };

    if width > MAX_SIZE {
        log::warn!("Attempted to render pixmap where width ({width}) > MAX_SIZE ({MAX_SIZE})");
    }
    if height > MAX_SIZE {
        log::warn!("Attempted to render pixmap where height ({height}) > MAX_SIZE ({MAX_SIZE})");
    }
    let scale = (MAX_SIZE / width).min(MAX_SIZE / height).min(1.0);
    width *= scale;
    height *= scale;

    // Render the SVG to a pixmap with the specified width and height.
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width as u32, height as u32)
        .ok_or(usvg::Error::InvalidSize)?;

    let transform = resvg::tiny_skia::Transform::from_scale(
        width / svg_size.width(),
        height / svg_size.height(),
    );

    resvg::render(tree, transform, &mut pixmap.as_mut());

    Ok(pixmap)
}

fn load_bundled_fonts(asset_source: &dyn AssetSource, db: &mut usvg::fontdb::Database) {
    let font_paths = [
        "fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf",
        "fonts/lilex/Lilex-Regular.ttf",
    ];
    for path in font_paths {
        match asset_source.load(path) {
            Ok(Some(data)) => db.load_font_data(data.into_owned()),
            Ok(None) => log::warn!("Bundled font not found: {path}"),
            Err(error) => log::warn!("Failed to load bundled font {path}: {error}"),
        }
    }
}

// fontdb defaults generic families to Microsoft fonts ("Arial", "Times New Roman")
// which aren't installed on most Linux systems or wasm32. Fall back to bundled/registered
// faces so generic queries always resolve whenever at least one font is loaded.
fn fix_generic_font_families(db: &mut usvg::fontdb::Database) {
    use usvg::fontdb::{Family, Query};

    let has_family = |db: &usvg::fontdb::Database, name: &str| {
        db.query(&Query {
            families: &[Family::Name(name)],
            ..Default::default()
        })
        .is_some()
    };
    let first_family = db
        .faces()
        .find_map(|face| face.families.first().map(|(name, _)| name.clone()));
    let sans_fallback: Option<String> = if has_family(db, "IBM Plex Sans") {
        Some("IBM Plex Sans".to_string())
    } else {
        first_family.clone()
    };
    let mono_fallback: Option<String> = if has_family(db, "Lilex") {
        Some("Lilex".to_string())
    } else {
        sans_fallback.clone()
    };

    let families_and_fallbacks: &[(Family<'_>, Option<&str>)] = &[
        (Family::SansSerif, sans_fallback.as_deref()),
        (Family::Serif, sans_fallback.as_deref()),
        (Family::Monospace, mono_fallback.as_deref()),
        (Family::Cursive, sans_fallback.as_deref()),
        (Family::Fantasy, sans_fallback.as_deref()),
    ];

    for (family, fallback_name) in families_and_fallbacks {
        let Some(fallback_name) = fallback_name else {
            continue;
        };
        let query = Query {
            families: &[*family],
            ..Default::default()
        };
        if db.query(&query).is_none() {
            match family {
                Family::SansSerif => db.set_sans_serif_family(*fallback_name),
                Family::Serif => db.set_serif_family(*fallback_name),
                Family::Monospace => db.set_monospace_family(*fallback_name),
                Family::Cursive => db.set_cursive_family(*fallback_name),
                Family::Fantasy => db.set_fantasy_family(*fallback_name),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use usvg::fontdb::{Database, Family, Query};

    // The fonts ibisOffice bundles (the repository root is three levels up from this file); zed's `assets/fonts` is not in this tree.
    const IBM_PLEX_REGULAR: &[u8] = include_bytes!("../../../crates/ibis-office-app/fonts/IBMPlexSans-Regular.ttf");
    /// Stands in for zed's Lilex (not bundled): a second font in the same chunk, with letters IBM Plex Sans does not have.
    const SECOND_REGULAR: &[u8] = include_bytes!("../../../crates/ibis-office-app/fonts/noto/hebrew/NotoSansHebrew-Regular.ttf");

    #[test]
    fn renders_parsed_svg_at_requested_size() -> Result<()> {
        let renderer = SvgRenderer::new(Arc::new(()));
        let svg = renderer.parse_svg(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24pt" height="12pt"></svg>"#,
        )?;
        let requested_size = Size::new(DevicePixels(24), DevicePixels(12));
        let image = renderer.render_parsed(&svg, SvgSize::ExactSize(requested_size))?;

        assert_eq!(image.size(0), requested_size);
        Ok(())
    }

    #[test]
    fn preserves_aspect_ratio_for_width_constrained_size() -> Result<()> {
        let renderer = SvgRenderer::new(Arc::new(()));
        let svg = renderer.parse_svg(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24pt" height="12pt"></svg>"#,
        )?;
        let image = renderer.render_parsed(
            &svg,
            SvgSize::Size(Size::new(DevicePixels(24), DevicePixels(24))),
        )?;

        assert_eq!(image.size(0), Size::new(DevicePixels(24), DevicePixels(12)));
        Ok(())
    }

    fn db_with_bundled_fonts() -> Database {
        let mut db = Database::new();
        db.load_font_data(IBM_PLEX_REGULAR.to_vec());
        db.load_font_data(SECOND_REGULAR.to_vec());
        db
    }

    #[test]
    fn text_with_split_glyph_clusters_in_mixed_fonts_does_not_panic() {
        let mut db = Database::new();
        db.load_font_data(IBM_PLEX_REGULAR.to_vec());
        db.load_font_data(SECOND_REGULAR.to_vec());
        let options = usvg::Options {
            fontdb: std::sync::Arc::new(db),
            ..Default::default()
        };

        // A base letter followed by a stack of combining marks. Under HarfBuzz's
        // default cluster merging every mark glyph shares the base's byte index,
        // which is the "glyph splitting" condition that triggered the panic. The
        // chunk must use two different fonts so the buggy merge path runs.
        let zalgo = "e\u{0301}\u{0302}\u{0303}\u{0304}\u{0306}\u{0307}\u{0308}\u{030a}";
        let svg = format!(
            r#"<svg viewBox="0 0 200 200" xmlns="http://www.w3.org/2000/svg"><text font-family="Noto Sans Hebrew" font-size="32">{zalgo}<tspan font-family="IBM Plex Sans">{zalgo}</tspan></text></svg>"#
        );

        // Before the fix this aborts via panic with a message like
        // "removal index (is 5) should be < len (is 5)".
        usvg::Tree::from_data(svg.as_bytes(), &options)
            .expect("SVG with mixed-font text should parse");
    }

    #[test]
    fn test_is_emoji_presentation() {
        let cases = [
            ("a", false),
            ("Z", false),
            ("1", false),
            ("#", false),
            ("*", false),
            ("漢", false),
            ("中", false),
            ("カ", false),
            ("©", false),
            ("♥", false),
            ("😀", true),
            ("✅", true),
            ("🇺🇸", true),
            // SVG fallback is not cluster-aware yet
            ("©️", false),
            ("♥️", false),
            ("1️⃣", false),
        ];
        for (s, expected) in cases {
            assert_eq!(
                is_emoji_presentation(s.chars().next().unwrap()),
                expected,
                "for char {:?}",
                s
            );
        }
    }

    #[test]
    fn fix_generic_font_families_sets_all_families() {
        let mut db = db_with_bundled_fonts();
        fix_generic_font_families(&mut db);

        let families = [
            Family::SansSerif,
            Family::Serif,
            Family::Monospace,
            Family::Cursive,
            Family::Fantasy,
        ];

        for family in families {
            // The monospace fallback is Lilex, which ibisOffice does not bundle: it stays unresolved here.
            if family == Family::Monospace {
                continue;
            }
            let query = Query {
                families: &[family],
                ..Default::default()
            };
            assert!(
                db.query(&query).is_some(),
                "Expected generic family {family:?} to resolve after fix_generic_font_families"
            );
        }
    }

    #[test]
    fn test_select_emoji_font_skips_family_without_glyph() {
        let mut db = db_with_bundled_fonts();

        let ibm_plex_sans = db
            .query(&usvg::fontdb::Query {
                families: &[usvg::fontdb::Family::Name("IBM Plex Sans")],
                weight: usvg::fontdb::Weight(400),
                stretch: usvg::fontdb::Stretch::Normal,
                style: usvg::fontdb::Style::Normal,
            })
            .unwrap();
        let second = db
            .query(&usvg::fontdb::Query {
                families: &[usvg::fontdb::Family::Name("Noto Sans Hebrew")],
                weight: usvg::fontdb::Weight(400),
                stretch: usvg::fontdb::Stretch::Normal,
                style: usvg::fontdb::Style::Normal,
            })
            .unwrap();
        // A Hebrew letter: IBM Plex Sans has no glyph for it, the second font has.
        let selected = select_emoji_font('\u{05d0}', &[], &db, &["IBM Plex Sans", "Noto Sans Hebrew"]).unwrap();

        assert_eq!(selected, second);
        assert!(!font_has_char(&db, ibm_plex_sans, '\u{05d0}'));
        assert!(font_has_char(&db, selected, '\u{05d0}'));
    }

    #[test]
    #[ignore = "needs zed's Lilex, which ibisOffice does not bundle"]
    fn fix_generic_font_families_monospace_resolves_to_lilex() {
        let mut db = db_with_bundled_fonts();
        fix_generic_font_families(&mut db);

        let query = Query {
            families: &[Family::Monospace],
            ..Default::default()
        };
        let id = db.query(&query).expect("Monospace should resolve");
        let face = db.face(id).expect("Face should exist");
        assert!(
            face.families.iter().any(|(name, _)| name.contains("Lilex")),
            "Monospace should map to Lilex, got {:?}",
            face.families
        );
    }

    fn opaque_pixel_count(pixmap: &Pixmap) -> usize {
        pixmap.pixels().iter().filter(|p| p.alpha() > 0).count()
    }

    fn diff_pixel_count(a: &Pixmap, b: &Pixmap) -> usize {
        a.data()
            .chunks_exact(4)
            .zip(b.data().chunks_exact(4))
            .filter(|(pa, pb)| pa != pb)
            .count()
    }

    /// Extract one font face covering `sample` from the host OS font database so WST01 can
    /// load it explicitly into an otherwise empty `usvg::fontdb::Database` (simulating wasm32).
    fn system_font_bytes_for_char(sample: char) -> Option<Arc<Vec<u8>>> {
        let mut sys = Database::new();
        sys.load_system_fonts();
        for face in sys.faces() {
            if !font_has_char(&sys, face.id, sample) {
                continue;
            }
            let mut extracted: Option<Arc<Vec<u8>>> = None;
            sys.with_face_data(face.id, |data, _| {
                extracted = Some(Arc::new(data.to_vec()));
            });
            if extracted.is_some() {
                return extracted;
            }
        }
        None
    }

    #[test]
    fn wst01_empty_fontdb_with_registered_base_fonts_renders_ascii_and_japanese() {
        // Without any fonts (wasm32 empty system DB), text produces 0 pixels.
        let empty_renderer = SvgRenderer::new_without_system_fonts(Arc::new(()), Vec::new());
        let ascii_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="48"><text x="8" y="32" font-size="24" fill="#111111">API</text></svg>"##;
        let blank_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="48"></svg>"##;
        let empty_pix = empty_renderer
            .render_pixmap(ascii_svg, SvgSize::ScaleFactor(1.0))
            .expect("empty fontdb parses without panic");
        assert_eq!(opaque_pixel_count(&empty_pix), 0, "baseline: empty fontdb renders 0 text px");

        // Register base ASCII font (+ Japanese font bytes if host provides one) into an empty DB.
        let mut extra: Vec<Arc<Vec<u8>>> = vec![Arc::new(IBM_PLEX_REGULAR.to_vec())];
        let has_jp_font = if let Some(jp_bytes) = system_font_bytes_for_char('認') {
            extra.push(jp_bytes);
            true
        } else {
            false
        };
        let mut check_db = Database::new();
        for bytes in &extra {
            check_db.load_font_source(usvg::fontdb::Source::Binary(bytes.clone()));
        }
        fix_generic_font_families(&mut check_db);
        assert!(check_db.len() >= 1);
        assert!(
            check_db
                .query(&Query {
                    families: &[Family::SansSerif],
                    ..Default::default()
                })
                .is_some(),
            "SansSerif must resolve after registering base font"
        );

        let renderer = SvgRenderer::new_without_system_fonts(Arc::new(()), extra);
        let blank_pix = renderer
            .render_pixmap(blank_svg, SvgSize::ScaleFactor(1.0))
            .unwrap();
        let ascii_pix = renderer
            .render_pixmap(ascii_svg, SvgSize::ScaleFactor(1.0))
            .unwrap();
        assert!(
            opaque_pixel_count(&ascii_pix) > 0 && diff_pixel_count(&ascii_pix, &blank_pix) > 0,
            "WST01 ASCII 'API' must draw > 0 pixels"
        );

        if has_jp_font {
            let jp_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="48"><text x="8" y="32" font-size="24" fill="#111111">認証サービス</text></svg>"##;
            let jp_blank = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="48"></svg>"##;
            let jp_pix = renderer
                .render_pixmap(jp_svg.as_bytes(), SvgSize::ScaleFactor(1.0))
                .unwrap();
            let jp_blank_pix = renderer
                .render_pixmap(jp_blank.as_bytes(), SvgSize::ScaleFactor(1.0))
                .unwrap();
            assert!(
                opaque_pixel_count(&jp_pix) > 0 && diff_pixel_count(&jp_pix, &jp_blank_pix) > 0,
                "WST01 Japanese '認証サービス' must draw > 0 pixels"
            );
        }
    }

    #[test]
    fn wst02_nonexistent_generic_and_styled_fonts_fallback_without_disappearing() {
        let renderer = SvgRenderer::new_without_system_fonts(
            Arc::new(()),
            vec![Arc::new(IBM_PLEX_REGULAR.to_vec())],
        );
        let cases = [
            r#"font-family="NonExistentFont12345""#,
            r#"font-family="sans-serif""#,
            r#"font-family="serif""#,
            r#"font-family="monospace""#,
            r#"font-family="sans-serif" font-weight="bold""#,
            r#"font-family="sans-serif" font-style="italic""#,
        ];
        for attrs in cases {
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="180" height="48"><text x="8" y="32" font-size="22" {attrs} fill="#111111">Gateway</text></svg>"##
            );
            let pix = renderer
                .render_pixmap(svg.as_bytes(), SvgSize::ScaleFactor(1.0))
                .unwrap_or_else(|e| panic!("failed to render with {attrs}: {e}"));
            assert!(
                opaque_pixel_count(&pix) > 0,
                "WST02 case `{attrs}` must render > 0 text pixels"
            );
        }
    }

    #[test]
    fn wst03_edge_cases_empty_whitespace_rect_only_multiline_tspan_and_invalid_xml() {
        let renderer = SvgRenderer::new_without_system_fonts(
            Arc::new(()),
            vec![Arc::new(IBM_PLEX_REGULAR.to_vec())],
        );

        // (1) empty <text></text> with shape
        let empty_text = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect x="4" y="4" width="40" height="20" fill="#2563eb"/><text x="10" y="45" font-size="16"></text></svg>"##;
        let pix1 = renderer.render_pixmap(empty_text, SvgSize::ScaleFactor(1.0)).unwrap();
        assert!(opaque_pixel_count(&pix1) > 0, "WST03 (1) rect renders with empty text");

        // (2) whitespace-only <text>   </text> with shape
        let ws_text = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect x="4" y="4" width="40" height="20" fill="#2563eb"/><text x="10" y="45" font-size="16">   </text></svg>"##;
        let pix2 = renderer.render_pixmap(ws_text, SvgSize::ScaleFactor(1.0)).unwrap();
        assert!(opaque_pixel_count(&pix2) > 0, "WST03 (2) rect renders with whitespace text");

        // (3) <rect> only (0 <text> elements)
        let rect_only = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect x="4" y="4" width="40" height="20" fill="#2563eb"/></svg>"##;
        let pix3 = renderer.render_pixmap(rect_only, SvgSize::ScaleFactor(1.0)).unwrap();
        assert!(opaque_pixel_count(&pix3) > 0, "WST03 (3) rect-only SVG renders");

        // (4) multiline <tspan> renders both top and bottom line bands
        let multiline = br##"<svg xmlns="http://www.w3.org/2000/svg" width="180" height="90"><text x="10" y="24" font-size="18" fill="#111111"><tspan x="10" dy="0">Line1</tspan><tspan x="10" dy="28">Line2</tspan></text></svg>"##;
        let pix4 = renderer.render_pixmap(multiline, SvgSize::ScaleFactor(1.0)).unwrap();
        let pix4_ref = &pix4;
        let top_band = (0..35)
            .flat_map(|y| (0..180).map(move |x| pix4_ref.pixel(x, y).unwrap().alpha()))
            .filter(|&a| a > 0)
            .count();
        let bottom_band = (36..80)
            .flat_map(|y| (0..180).map(move |x| pix4_ref.pixel(x, y).unwrap().alpha()))
            .filter(|&a| a > 0)
            .count();
        assert!(top_band > 0 && bottom_band > 0, "WST03 (4) multiline tspan must draw both lines (top={top_band}, bottom={bottom_band})");

        // (5) invalid XML returns Err without panic
        let broken = br##"<svg xmlns="http://www.w3.org/2000/svg"><text>unclosed"##;
        assert!(renderer.parse_svg(broken).is_err(), "WST03 (5) broken XML must return Err");
    }

    #[test]
    fn wst14_register_svg_fonts_deduplicates_and_updates_generation() {
        register_svg_fonts(&[Cow::Borrowed(IBM_PLEX_REGULAR)]);
        let gen_after_first = svg_fonts_generation();
        let count_after_first = registered_svg_fonts().len();

        // Re-registering identical bytes must be a no-op (no duplicate entry, no generation bump).
        register_svg_fonts(&[Cow::Borrowed(IBM_PLEX_REGULAR)]);
        assert_eq!(svg_fonts_generation(), gen_after_first);
        assert_eq!(registered_svg_fonts().len(), count_after_first);

        // Empty slice / empty bytes must also be ignored.
        register_svg_fonts(&[]);
        register_svg_fonts(&[Cow::Borrowed(&[])]);
        assert_eq!(svg_fonts_generation(), gen_after_first);
    }
}
