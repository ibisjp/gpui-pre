// Added by ibis inc. for ibisOffice (2026-11-29, issue #323): the one record of the graphics memory the platform layers take and give back.
// Modified by ibis inc. for ibisOffice (2026-12-05, GitHub issue #324 R12): `fail_offscreen_textures`, a test's switch that makes the renderers refuse the textures of offscreen passes.
// Modified by ibis inc. for ibisOffice (2026-12-07, GitHub issue #401 H2): `made` and `destroyed`, the count of the GPU buffers and textures a renderer makes and destroys by its label, so a test sees one that is let go without `destroy()` (the browser's WebGPU keeps those until its garbage collection).
// Modified by ibis inc. for ibisOffice (2026-12-03): `#[allow(deprecated)]` on the two `fetch_update` uses (the newest toolchain renames it to `try_update`; the stable one has only the old name).
//! A record of the graphics memory the application holds, by kind: the platform layers (the sprite atlases, the offscreen passes, the vertex buffers, the
//! back buffer) say what they take with [`lease`] and give it back by dropping the [`Lease`]. This module only counts; the policy (the limit, what to drop
//! first, the grey box) is the application's: it reads [`total`] and [`bytes_of`] and frees what it holds when the total is over its limit.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// What a block of graphics memory is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The regions of the tiles in a sprite atlas texture (glyphs, small images, paths).
    Atlas,
    // Modified by ibis inc. (2026-11-29, issue #323 A01): a picture too big for the atlas has a texture of its own, recorded apart from the atlas's tiles.
    /// A texture of its own for one picture (a picture wider or taller than the atlas takes), its bytes.
    Dedicated,
    /// An offscreen pass (the slide show's retained pictures, effects).
    Offscreen,
    /// A vertex or index buffer.
    Mesh,
    /// The swap chain's back buffer and its depth buffers.
    BackBuffer,
    /// The pictures an application keeps made (the Office document pictures of `ibis-office-render`), counted by it with [`adjust`].
    Picture,
}

const KINDS: usize = 6;
static BYTES: [AtomicUsize; KINDS] = [AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)];

static MAX_TEXTURE: AtomicU32 = AtomicU32::new(0);

static OFFSCREEN_TEXTURES_FAIL: AtomicBool = AtomicBool::new(false);

/// Whether a renderer is to fail to make the texture of an offscreen pass as if the device had refused it (see [`fail_offscreen_textures`]); always false without the
/// feature `fault-injection`.
pub fn offscreen_textures_fail() -> bool {
    cfg!(feature = "fault-injection") && OFFSCREEN_TEXTURES_FAIL.load(Ordering::Relaxed)
}

/// Makes the renderers fail to make the texture of every new offscreen pass (a device out of memory, a texture over its largest size), or not: for the tests of the
/// fallback, which then see the window paint its offscreens in place. Only with the feature `fault-injection`; no product build has it.
#[cfg(feature = "fault-injection")]
pub fn fail_offscreen_textures(fails: bool) {
    OFFSCREEN_TEXTURES_FAIL.store(fails, Ordering::Relaxed);
}

/// The biggest texture the graphics device takes, in pixels along a side: the platform layer says it when it has made its device (0 until then).
#[allow(deprecated)] // `fetch_update` is `try_update` on the newest toolchain; stable has only the old name.
pub fn set_max_texture_size(side: u32) {
    let _ = MAX_TEXTURE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| Some(if old == 0 { side } else { old.min(side) }));
}

/// The biggest texture the device takes, if a platform layer has said (the smallest it said, when there are several windows or devices).
pub fn max_texture_size() -> Option<u32> {
    match MAX_TEXTURE.load(Ordering::Relaxed) {
        0 => None,
        side => Some(side),
    }
}

// Modified by ibis inc. (2026-11-29, issue #323 X103): what the system says about its graphics memory, for the application to size its limit by, and the driver's own count of what it has
// given out (to check this module's count against; Metal's `currentAllocatedSize`).
static BUDGET: AtomicUsize = AtomicUsize::new(0);
static DRIVER_PROBE: std::sync::OnceLock<fn() -> usize> = std::sync::OnceLock::new();

/// The graphics memory the system recommends an application stay within, in bytes (Metal: `recommendedMaxWorkingSetSize`), said by the platform layer; `None` until then.
pub fn set_budget(bytes: usize) {
    BUDGET.store(bytes, Ordering::Relaxed);
}

/// The budget the system recommends, if a platform layer said.
pub fn budget() -> Option<usize> {
    match BUDGET.load(Ordering::Relaxed) {
        0 => None,
        bytes => Some(bytes),
    }
}

/// The platform layer gives a function that asks the driver how much graphics memory it has allocated now (the first one given is kept).
pub fn set_driver_probe(probe: fn() -> usize) {
    let _ = DRIVER_PROBE.set(probe);
}

/// What the driver says it has allocated now, if a platform layer gave a way to ask.
pub fn driver_allocated() -> Option<usize> {
    DRIVER_PROBE.get().map(|probe| probe())
}

static LOW_MEMORY: AtomicBool = AtomicBool::new(false);
static WARNINGS: AtomicU64 = AtomicU64::new(0);

/// The system warns that the memory is low (iOS `didReceiveMemoryWarning`, Android `onLowMemory` / `onTrimMemory`): the application drops what it can at its
/// next frame (it asks with [`take_low_memory_warning`]).
pub fn warn_low_memory() {
    LOW_MEMORY.store(true, Ordering::Relaxed);
    WARNINGS.fetch_add(1, Ordering::Relaxed);
}

/// How many warnings were given in all (modified by ibis inc., ibisOffice #323: `take_low_memory_warning` hands a warning to one asker only; a part that cannot take
/// it there, because another does, remembers the number it has heeded and asks whether it has grown).
pub fn low_memory_warnings() -> u64 {
    WARNINGS.load(Ordering::Relaxed)
}

/// Whether a warning was given since the last call (and forgets it).
pub fn take_low_memory_warning() -> bool {
    LOW_MEMORY.swap(false, Ordering::Relaxed)
}

/// The bytes held for `kind` now.
pub fn bytes_of(kind: Kind) -> usize {
    BYTES[kind as usize].load(Ordering::Relaxed)
}

/// The bytes held for all kinds now.
pub fn total() -> usize {
    BYTES.iter().map(|b| b.load(Ordering::Relaxed)).sum()
}

/// Adds `delta` (negative to give back) to what is held for `kind`, for an owner that counts for itself instead of holding a [`Lease`].
#[allow(deprecated)] // As `set_max_texture_size`.
pub fn adjust(kind: Kind, delta: isize) {
    if delta >= 0 {
        BYTES[kind as usize].fetch_add(delta as usize, Ordering::Relaxed);
    } else {
        let _ = BYTES[kind as usize].fetch_update(Ordering::Relaxed, Ordering::Relaxed, |t| Some(t.saturating_sub(delta.unsigned_abs())));
    }
}

/// Records `bytes` of `kind` as held, until the returned lease is dropped.
pub fn lease(kind: Kind, bytes: usize) -> Lease {
    BYTES[kind as usize].fetch_add(bytes, Ordering::Relaxed);
    Lease { kind, bytes }
}

/// A block of graphics memory recorded as held; dropping it records it as given back.
#[derive(Debug)]
pub struct Lease {
    kind: Kind,
    bytes: usize,
}

impl Lease {
    /// The bytes this lease records.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        BYTES[self.kind as usize].fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

// Modified by ibis inc. (2026-12-07, GitHub issue #401 H2): the GPU objects a renderer makes and destroys, by its label.
static OBJECTS: std::sync::Mutex<Vec<(&'static str, ObjectCount)>> = std::sync::Mutex::new(Vec::new());

/// How many GPU objects of one label a renderer made and destroyed, and their bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectCount {
    /// How many were made.
    pub made: u64,
    /// Their bytes.
    pub made_bytes: u64,
    /// How many were destroyed.
    pub destroyed: u64,
    /// Their bytes.
    pub destroyed_bytes: u64,
}

fn count_object(label: &'static str, change: impl FnOnce(&mut ObjectCount)) {
    let mut objects = OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    match objects.iter_mut().find(|(l, _)| *l == label) {
        Some((_, count)) => change(count),
        None => {
            let mut count = ObjectCount::default();
            change(&mut count);
            objects.push((label, count));
        }
    }
}

/// A renderer made a GPU buffer or texture of `bytes` under `label`.
pub fn made(label: &'static str, bytes: u64) {
    count_object(label, |c| {
        c.made += 1;
        c.made_bytes += bytes;
    });
}

/// A renderer destroyed (`destroy()`) a GPU buffer or texture of `bytes` under `label`.
pub fn destroyed(label: &'static str, bytes: u64) {
    count_object(label, |c| {
        c.destroyed += 1;
        c.destroyed_bytes += bytes;
    });
}

/// The GPU objects made and destroyed so far, by label.
pub fn objects() -> Vec<(&'static str, ObjectCount)> {
    OBJECTS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_counts_until_it_is_dropped() {
        let before = bytes_of(Kind::Mesh);
        let a = lease(Kind::Mesh, 100);
        let b = lease(Kind::Mesh, 50);
        assert_eq!(bytes_of(Kind::Mesh), before + 150);
        drop(a);
        assert_eq!(bytes_of(Kind::Mesh), before + 50);
        drop(b);
        assert_eq!(bytes_of(Kind::Mesh), before);
    }
}
