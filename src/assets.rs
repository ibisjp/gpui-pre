// Modified by ibis inc. for ibisOffice (2026-12-06): `RenderImage::new_streamed` and `PixelBytes::Owned` (an animation whose frames are made one at a time when they are shown).
// Modified by ibis inc. for ibisOffice (2026-11-30, #323): `RenderImage::new_placeholder` (the grey box of a picture that did not fit the memory).
use crate::{DevicePixels, Pixels, Result, SharedString, Size, size};
use smallvec::SmallVec;

// Modified by ibis inc. for ibisOffice (2026-11-29): `RenderImage::new_releasable` / `pixels` / `release_pixels`: the decoded pixels can be let go once they are in
// the sprite atlas and read again from the compressed bytes when the atlas needs them (issue #323).
use image::{Delay, Frame};
use std::{
    borrow::Cow,
    fmt,
    hash::Hash,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

/// A source of assets for this app to use.
pub trait AssetSource: 'static + Send + Sync {
    /// Load the given asset from the source path.
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>>;

    /// List the assets at the given path.
    fn list(&self, path: &str) -> Result<Vec<SharedString>>;
}

impl AssetSource for () {
    fn load(&self, _path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(None)
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

/// A unique identifier for the image cache
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ImageId(pub usize);

#[derive(PartialEq, Eq, Hash, Clone)]
#[expect(missing_docs)]
pub struct RenderImageParams {
    pub image_id: ImageId,
    pub frame_index: usize,
}

/// The bytes of decoded pixels that the images hold in memory now (modified by ibis inc., ibisOffice #323 C05): a picture's decoded frames count from when it is made and
/// stop counting when they are let go (`release_pixels`) or the image is dropped. What an application should keep low: the compressed bytes are what a picture keeps.
static CPU_PIXEL_BYTES: AtomicUsize = AtomicUsize::new(0);

/// How many bytes of decoded pixels the images hold in memory now (see `CPU_PIXEL_BYTES`).
pub fn cpu_pixel_bytes() -> usize {
    CPU_PIXEL_BYTES.load(SeqCst)
}

fn frames_bytes(frames: &[Frame]) -> usize {
    frames.iter().map(|f| f.buffer().as_raw().len()).sum()
}

/// A cached and processed image, in BGRA format
pub struct RenderImage {
    /// The ID associated with this image
    pub id: ImageId,
    /// The scale factor of this image on render.
    pub(crate) scale_factor: f32,
    data: SmallVec<[Frame; 1]>,
    releasable: Option<Releasable>,
    /// The frame of an animation the sprite atlas has now (modified by ibis inc., ibisOffice K0120: only the frame that is shown takes a texture); `usize::MAX` for none.
    shown_frame: AtomicUsize,
    /// Not a picture but the grey box of a picture that did not fit the memory (modified by ibis inc., ibisOffice #323): drawn as a grey box with this label in it.
    placeholder_label: Option<SharedString>,
}

/// The pixels of an image that can be let go and read again (see [`RenderImage::new_releasable`]).
struct Releasable {
    sizes: SmallVec<[(u32, u32); 1]>,
    delays: SmallVec<[Delay; 1]>,
    frames: Mutex<Option<Arc<SmallVec<[Frame; 1]>>>>,
    reload: Arc<dyn Fn() -> Option<SmallVec<[Frame; 1]>> + Send + Sync>,
    /// Modified by ibis inc. (ibisOffice, GIF one frame at a time): when set, the image never holds frames; `pixels(i)` asks this for frame `i` alone.
    stream: Option<Arc<dyn Fn(usize) -> Option<Frame> + Send + Sync>>,
}

/// The bytes of one frame of a [`RenderImage`], as it is now in memory or read again (dereferences to the bytes).
pub enum PixelBytes<'a> {
    /// The image keeps its pixels.
    Borrowed(&'a [u8]),
    /// The pixels of a releasable image: the ones it still holds, or read again.
    Shared(Arc<SmallVec<[Frame; 1]>>, usize),
    /// One frame of a streamed image (`RenderImage::new_streamed`), made for this call alone.
    Owned(Frame),
}

impl std::ops::Deref for PixelBytes<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            PixelBytes::Borrowed(bytes) => bytes,
            PixelBytes::Shared(frames, index) => frames[*index].buffer().as_raw().as_slice(),
            PixelBytes::Owned(frame) => frame.buffer().as_raw().as_slice(),
        }
    }
}

impl PartialEq for RenderImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for RenderImage {}

impl Drop for RenderImage {
    fn drop(&mut self) {
        let mut bytes = frames_bytes(&self.data);
        if let Some(r) = &self.releasable {
            if let Some(held) = r.frames.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                bytes += frames_bytes(held);
            }
        }
        CPU_PIXEL_BYTES.fetch_sub(bytes, SeqCst);
    }
}

impl RenderImage {
    /// Create a new image from the given data.
    pub fn new(data: impl Into<SmallVec<[Frame; 1]>>) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

        Self {
            id: ImageId(NEXT_ID.fetch_add(1, SeqCst)),
            scale_factor: 1.0,
            data: {
                let data: SmallVec<[Frame; 1]> = data.into();
                CPU_PIXEL_BYTES.fetch_add(frames_bytes(&data), SeqCst);
                data
            },
            releasable: None,
            shown_frame: AtomicUsize::new(usize::MAX),
            placeholder_label: None,
        }
    }

    /// The grey box of a picture that did not fit the memory (modified by ibis inc., ibisOffice #323): `Window::paint_image` and its variants draw a grey rectangle over the
    /// bounds and `label` at its middle, when the box is big enough for the label with its margins, in place of a picture. One pixel of grey stands for the texture.
    pub fn new_placeholder(label: SharedString) -> Self {
        let pixel = image::RgbaImage::from_raw(1, 1, vec![200, 200, 200, 255]).expect("one pixel");
        let mut image = Self::new([Frame::new(pixel)]);
        image.placeholder_label = Some(label);
        image
    }

    /// The label, if this is the grey box of a picture that did not fit (`new_placeholder`).
    pub fn placeholder_label(&self) -> Option<&SharedString> {
        self.placeholder_label.as_ref()
    }

    /// Says that `frame` is the frame of this animation that is drawn now and returns the one that was before it, if any (modified by ibis inc., ibisOffice K0120): the caller
    /// takes the frame that is not shown any more out of the sprite atlas, so that an animation has the one texture of the frame it shows and not one for each frame it has played.
    pub fn swap_shown_frame(&self, frame: usize) -> Option<usize> {
        match self.shown_frame.swap(frame, SeqCst) {
            usize::MAX => None,
            before => Some(before),
        }
    }

    /// An image whose decoded pixels can be let go (`release_pixels`) once they are in the sprite atlas, to be read again by `reload` (from the compressed
    /// bytes) when the atlas needs them again (it was dropped from it, or the device was lost). Until then it keeps them.
    pub fn new_releasable(
        data: impl Into<SmallVec<[Frame; 1]>>,
        reload: Arc<dyn Fn() -> Option<SmallVec<[Frame; 1]>> + Send + Sync>,
    ) -> Self {
        let frames: SmallVec<[Frame; 1]> = data.into();
        let mut image = Self::new(SmallVec::new());
        CPU_PIXEL_BYTES.fetch_add(frames_bytes(&frames), SeqCst);
        image.releasable = Some(Releasable {
            sizes: frames.iter().map(|f| f.buffer().dimensions()).collect(),
            delays: frames.iter().map(|f| f.delay()).collect(),
            frames: Mutex::new(Some(Arc::new(frames))),
            reload,
            stream: None,
        });
        image
    }

    /// An animation whose frames are never held together (modified by ibis inc., ibisOffice, GIF one frame at a time): only the sizes and delays are kept, and `load(i)`
    /// makes frame `i` when it is asked for (`pixels`), to go into the sprite atlas and be let go. The caller keeps its decoder behind `load`.
    pub fn new_streamed(
        sizes: SmallVec<[(u32, u32); 1]>,
        delays: SmallVec<[Delay; 1]>,
        load: Arc<dyn Fn(usize) -> Option<Frame> + Send + Sync>,
    ) -> Self {
        let mut image = Self::new(SmallVec::new());
        image.releasable = Some(Releasable {
            sizes,
            delays,
            frames: Mutex::new(None),
            reload: Arc::new(|| None),
            stream: Some(load),
        });
        image
    }

    /// Whether this image lets its pixels go (see `new_releasable`).
    pub fn is_releasable(&self) -> bool {
        self.releasable.is_some()
    }

    /// Lets the decoded pixels go (a releasable image only): the sprite atlas has them. `pixels` reads them again when they are asked for.
    pub fn release_pixels(&self) {
        if let Some(r) = &self.releasable {
            if let Some(held) = r.frames.lock().unwrap_or_else(|e| e.into_inner()).take() {
                CPU_PIXEL_BYTES.fetch_sub(frames_bytes(&held), SeqCst);
            }
        }
    }

    /// Whether the decoded pixels are in memory now (always, for an image that is not releasable).
    pub fn holds_pixels(&self) -> bool {
        self.releasable.as_ref().is_none_or(|r| r.frames.lock().unwrap_or_else(|e| e.into_inner()).is_some())
    }

    /// The bytes of a frame, from memory or (a releasable image whose pixels were let go) read again. Prefer this to `as_bytes`, which has nothing for a releasable
    /// image.
    pub fn pixels(&self, frame_index: usize) -> Option<PixelBytes<'_>> {
        let Some(r) = &self.releasable else {
            return self.as_bytes(frame_index).map(PixelBytes::Borrowed);
        };
        if frame_index >= r.sizes.len() {
            return None;
        }
        if let Some(load) = &r.stream {
            return load(frame_index).map(PixelBytes::Owned);
        }
        let held = r.frames.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let frames = match held {
            Some(frames) => frames,
            None => Arc::new((r.reload)().filter(|f| f.len() == r.sizes.len())?),
        };
        Some(PixelBytes::Shared(frames, frame_index))
    }

    /// Convert this image into a byte slice.
    ///
    /// A releasable image keeps none here (its pixels may have been let go): use [`RenderImage::pixels`].
    pub fn as_bytes(&self, frame_index: usize) -> Option<&[u8]> {
        self.data
            .get(frame_index)
            .map(|frame| frame.buffer().as_raw().as_slice())
    }

    /// Get the size of this image, in pixels.
    pub fn size(&self, frame_index: usize) -> Size<DevicePixels> {
        if let Some(r) = &self.releasable {
            return r.sizes.get(frame_index).map(|&(w, h)| size(w.into(), h.into())).unwrap_or_default();
        }
        self.data
            .get(frame_index)
            .map(|frame| {
                let (width, height) = frame.buffer().dimensions();
                size(width.into(), height.into())
            })
            .unwrap_or_default()
    }

    /// Get the size of this image, in pixels for display, adjusted for the scale factor.
    pub(crate) fn render_size(&self, frame_index: usize) -> Size<Pixels> {
        self.size(frame_index)
            .map(|v| (v.0 as f32 / self.scale_factor).into())
    }

    /// Get the delay of this frame from the previous
    pub fn delay(&self, frame_index: usize) -> Delay {
        if let Some(r) = &self.releasable {
            return r.delays.get(frame_index).copied().unwrap_or(Delay::from_numer_denom_ms(100, 1));
        }
        self.data
            .get(frame_index)
            .map(|frame| frame.delay())
            .unwrap_or(Delay::from_numer_denom_ms(100, 1))
    }

    /// Get the number of frames for this image.
    pub fn frame_count(&self) -> usize {
        if let Some(r) = &self.releasable {
            return r.sizes.len();
        }
        self.data.len()
    }
}

impl fmt::Debug for RenderImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageData")
            .field("id", &self.id)
            .field("size", &self.releasable.as_ref().and_then(|r| r.sizes.first().copied()).or_else(|| self.data.first().map(|f| f.buffer().dimensions())))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smallvec::SmallVec;

    #[test]
    fn empty_render_image_does_not_panic() {
        let image = RenderImage::new(SmallVec::new());
        assert_eq!(image.frame_count(), 0);
        assert_eq!(image.size(0), Size::default());
        assert_eq!(image.as_bytes(0), None);
        assert_eq!(image.render_size(0), Size::default());
        assert_eq!(image.delay(0), Delay::from_numer_denom_ms(100, 1));
        let _ = format!("{image:?}");
    }
}
