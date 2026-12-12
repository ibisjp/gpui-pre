// Added by ibis inc. (ibisOffice K0065): the scroll feel of UIScrollView (coasting, the pull past an end, the spring back) as pure
// functions, for every platform with a touch screen. Not part of upstream gpui-pre; Apache-2.0.
// Modified by ibis inc. for ibisOffice (2026-12-03): documentation comments on `ScrollMotion::new` and `is_dragging` (no warnings).
// Modified by ibis inc. for ibisOffice (2026-12-03, K0153 item 4): `DECELERATION_PER_MS` is 0.996 (it was 0.9984): a flick of 1000 px/s coasts 249.5 px (it was 624.5); the tests say the new numbers.
// Modified by ibis inc. for ibisOffice (2026-12-13, K0156): single home for every scroll physics constant and formula (rubber band, return spring, deceleration, fling cap, stop speed) shared by `div_bounce`, `gestures`, and `gpui-base::scroll_bounce`.
//! One-axis scrolling that moves as `UIScrollView` does: it follows the finger, stretches past an end with resistance, coasts on
//! release, and springs back (modified by ibis inc., ibisOffice K0065).
//!
//! Everything here is a pure function of the time handed in: no window, no clock, no OS. The numbers are Apple's published ones
//! (nothing was fitted by eye to a recording):
//!
//! * **Deceleration** is `UIScrollView.DecelerationRate.normal`, 0.998 per millisecond (the same as
//!   [`ScrollPhysics::ios`](crate::ScrollPhysics::ios)): `v(t) = v₀ · 0.998ᵗ` with `t` in milliseconds.
//! * **The pull past an end** is the rubber band `f(x) = x·d·c / (d + c·x)` with `c = 0.55` and `d` the length of the visible area along
//!   the axis (height, or width), `x` the distance the finger went past the end. (The formula is the one the ibisOffice request K0065 gave
//!   as Apple's; the page of Apple's own documentation it comes from is not yet checked.)
//! * **The return** is a critically damped spring, `y(t) = (y₀ + (w₀ + ω·y₀)·t)·e^(−ω·t)`, with `ω = 2π / 0.5 s`: the angular frequency of
//!   SwiftUI's `Spring.smooth` (duration 0.5 s, bounce 0, i.e. critical damping), the nearest value Apple publishes. The value
//!   `UIScrollView` itself uses is not published: compare with a device and report a difference rather than add a factor.

use std::time::Duration;

/// Apple's constant of the rubber band (`c` in the module docs).
pub const RUBBER_BAND_COEFFICIENT: f32 = 0.55;
/// The fraction of the speed that is left after each millisecond (modified by ibis inc., 2026-11-30, ibisOffice K0133 item 19: `UIScrollView`'s normal rate is 0.998, which carries a flick
/// of 1000 px/s 499 px; 0.9984 carried it 625 px, about a screen of a phone). Modified by ibis inc. (2026-12-03, ibisOffice K0153 item 4, the user's decision after trying 0.9984 on the phone): 0.996 carries it 249.5 px,
/// about a third of a screen: the flick of a finger is short.
pub const DECELERATION_PER_MS: f32 = 0.996;
/// The speed (pixels per second) a fling is let to have (K0133 item 19). A finger that lets go faster has the content slow down to it within [`FLING_CAP_TIME`], and from there it
/// slows as any fling does. 4000 is half of the recognizer's own ceiling (8000): twice it is the highest a boosted fling reaches.
pub const FLING_V_HIGH: f32 = 4000.;
/// How long the content takes to slow from a faster release down to [`FLING_V_HIGH`] (seconds): quick, so that the hand is not outrun.
pub const FLING_CAP_TIME: f32 = 0.2;
/// A fling that begins while the content moves at this fraction of [`FLING_V_HIGH`] or faster, and is faster than [`FLING_V_HIGH`] itself, is let the faster ceiling (`FlingBoost`).
pub const FLING_BOOST_RATIO: f32 = 0.8;
/// The factor of the ceiling a boosted fling has.
pub const FLING_BOOST_FACTOR: f32 = 2.0;
/// A finger let go faster than the fling's ceiling has its speed cut to this many times the ceiling (batch 2 item 2: 1.2, so 4800 for the ceiling 4000, 9600 for a boosted one).
pub const RELEASE_LIMIT: f32 = 1.2;
/// The return spring's default period in seconds (SwiftUI's `Spring.smooth`, critically damped; K0156).
pub const SPRING_PERIOD: f32 = 0.5;
/// The return spring's angular frequency (radians per second): `2π / SPRING_PERIOD` (SwiftUI's `Spring.smooth`, critically damped).
pub const SPRING_OMEGA: f32 = std::f32::consts::TAU / SPRING_PERIOD;
/// The numbers of the scroll feel that can be changed while the program runs (ibisOffice, 2026-12-01: so that the user can tune the coasting and the bounce on a phone from the settings window;
/// the constants above are the defaults). Process-wide, read at each use; a set value outside `MotionParams::RANGES` is put inside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionParams {
    /// [`RUBBER_BAND_COEFFICIENT`].
    pub rubber_band: f32,
    /// [`DECELERATION_PER_MS`].
    pub deceleration_per_ms: f32,
    /// [`FLING_V_HIGH`].
    pub fling_v_high: f32,
    /// [`FLING_CAP_TIME`].
    pub fling_cap_time: f32,
    /// [`FLING_BOOST_RATIO`].
    pub boost_ratio: f32,
    /// [`FLING_BOOST_FACTOR`].
    pub boost_factor: f32,
    /// The return spring's period in seconds ([`SPRING_OMEGA`] is `2π` over it).
    pub spring_period: f32,
    /// A finger let go faster than the fling's ceiling has its speed cut to this many times the ceiling before the speed falls to the ceiling (ibisOffice batch 2 item 2: a flick far faster than
    /// the ceiling carried the content into an end at a speed that threw it far out and took long to come back): [`RELEASE_LIMIT`].
    pub release_limit: f32,
}

impl MotionParams {
    /// The defaults: the constants.
    pub const DEFAULT: Self = Self {
        rubber_band: RUBBER_BAND_COEFFICIENT,
        deceleration_per_ms: DECELERATION_PER_MS,
        fling_v_high: FLING_V_HIGH,
        fling_cap_time: FLING_CAP_TIME,
        boost_ratio: FLING_BOOST_RATIO,
        boost_factor: FLING_BOOST_FACTOR,
        spring_period: SPRING_PERIOD,
        release_limit: RELEASE_LIMIT,
    };
    /// The least and the most of each field, in the order of the fields.
    pub const RANGES: [(f32, f32); 8] = [(0.1, 1.0), (0.99, 0.9999), (1000., 12000.), (0.05, 1.0), (0.3, 1.0), (1.0, 4.0), (0.1, 1.5), (1.0, 3.0)];

    fn fields(self) -> [f32; 8] {
        [self.rubber_band, self.deceleration_per_ms, self.fling_v_high, self.fling_cap_time, self.boost_ratio, self.boost_factor, self.spring_period, self.release_limit]
    }

    fn from_fields(f: [f32; 8]) -> Self {
        Self { rubber_band: f[0], deceleration_per_ms: f[1], fling_v_high: f[2], fling_cap_time: f[3], boost_ratio: f[4], boost_factor: f[5], spring_period: f[6], release_limit: f[7] }
    }

    /// Each field put inside its range (a number that is not one is the default).
    pub fn clamped(self) -> Self {
        let defaults = Self::DEFAULT.fields();
        let mut f = self.fields();
        for (i, value) in f.iter_mut().enumerate() {
            *value = if value.is_finite() { value.clamp(Self::RANGES[i].0, Self::RANGES[i].1) } else { defaults[i] };
        }
        Self::from_fields(f)
    }
}

static MOTION_PARAMS: [std::sync::atomic::AtomicU32; 8] = {
    const D: [f32; 8] = [RUBBER_BAND_COEFFICIENT, DECELERATION_PER_MS, FLING_V_HIGH, FLING_CAP_TIME, FLING_BOOST_RATIO, FLING_BOOST_FACTOR, SPRING_PERIOD, RELEASE_LIMIT];
    [
        std::sync::atomic::AtomicU32::new(D[0].to_bits()),
        std::sync::atomic::AtomicU32::new(D[1].to_bits()),
        std::sync::atomic::AtomicU32::new(D[2].to_bits()),
        std::sync::atomic::AtomicU32::new(D[3].to_bits()),
        std::sync::atomic::AtomicU32::new(D[4].to_bits()),
        std::sync::atomic::AtomicU32::new(D[5].to_bits()),
        std::sync::atomic::AtomicU32::new(D[6].to_bits()),
        std::sync::atomic::AtomicU32::new(D[7].to_bits()),
    ]
};

/// The numbers the scroll feel has now.
pub fn motion_params() -> MotionParams {
    let mut f = [0.; 8];
    for (i, cell) in MOTION_PARAMS.iter().enumerate() {
        f[i] = f32::from_bits(cell.load(std::sync::atomic::Ordering::Relaxed));
    }
    MotionParams::from_fields(f)
}

/// Change the numbers of the scroll feel (each put inside its range).
pub fn set_motion_params(params: MotionParams) {
    for (cell, value) in MOTION_PARAMS.iter().zip(params.clamped().fields()) {
        cell.store(value.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }
}

/// Below this speed (pixels per second) a coast has stopped (single stop-speed constant shared with `gestures.rs`, K0156 K56-06).
pub const STOP_SPEED: f32 = 10.;
/// Below this distance (pixels) from the end, at this speed or less, `ScrollMotion`'s spring has come to rest.
const REST_DISTANCE: f32 = 0.01;
const REST_SPEED: f32 = 0.5;
/// Rest threshold for incremental bounce stepping (`div_bounce` / `gpui-base::ScrollBounce`, K0156).
pub const BOUNCE_REST_DISTANCE: f32 = 0.1;
/// Rest velocity threshold for incremental bounce stepping (`div_bounce` / `gpui-base::ScrollBounce`, K0156).
pub const BOUNCE_REST_SPEED: f32 = 1.0;

/// Rubber-band displacement for a positive overscroll distance `x`, viewport length `extent`, and tracking coefficient `c`:
/// `f(x) = x·d·c / (d + c·x)`. Always in `[0, extent)`.
pub fn rubber_band_with(x: f32, extent: f32, coefficient: f32) -> f32 {
    if x <= 0. || extent <= 0. || coefficient <= 0. {
        return 0.;
    }
    x * extent * coefficient / (extent + coefficient * x)
}

/// Signed rubber-band displacement for `position` past either end, using `coefficient`.
pub fn rubber_band_signed_with(position: f32, extent: f32, coefficient: f32) -> f32 {
    if position == 0. {
        return 0.;
    }
    position.signum() * rubber_band_with(position.abs(), extent.max(1.), coefficient)
}

/// Signed rubber-band displacement using the current [`motion_params`] (`rubber_band`).
pub fn rubber_band_signed(position: f32, extent: f32) -> f32 {
    rubber_band_signed_with(position, extent, motion_params().rubber_band)
}

/// How far the content shows past the end when the finger has gone `x` past it: `f(x) = x·d·c / (d + c·x)`. It is 0 at 0, grows more slowly
/// the further the finger goes, and is under `d` for any `x`.
pub fn rubber_band(x: f32, extent: f32) -> f32 {
    rubber_band_with(x, extent, motion_params().rubber_band)
}

/// Inverse of [`rubber_band_with`] for a positive shown displacement (`shown < extent`) and tracking coefficient `c`.
pub fn rubber_band_inverse_with(shown: f32, extent: f32, coefficient: f32) -> f32 {
    if shown <= 0. || extent <= 0. || coefficient <= 0. {
        return 0.;
    }
    let shown = shown.min(extent * 0.999_999);
    shown * extent / (coefficient * (extent - shown))
}

/// Signed inverse rubber-band displacement for re-grabbing a stretched/returning end continuously, using `coefficient`.
pub fn rubber_band_inverse_signed_with(offset: f32, extent: f32, coefficient: f32) -> f32 {
    if offset == 0. {
        return 0.;
    }
    offset.signum() * rubber_band_inverse_with(offset.abs(), extent.max(1.), coefficient)
}

/// Signed inverse rubber-band displacement using the current [`motion_params`] (`rubber_band`).
pub fn rubber_band_inverse_signed(offset: f32, extent: f32) -> f32 {
    rubber_band_inverse_signed_with(offset, extent, motion_params().rubber_band)
}

/// The inverse of [`rubber_band`]: how far the finger went for the content to show `shown` past the end (`shown < extent`).
pub fn rubber_band_inverse(shown: f32, extent: f32) -> f32 {
    rubber_band_inverse_with(shown, extent, motion_params().rubber_band)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// Not moving, at `offset`.
    Idle,
    /// A finger holds it: `virtual_offset` is where the content would be if it did not resist (it may be past an end).
    Dragging { virtual_offset: f32 },
    /// Coasting from `from` at `speed` (pixels per second) under `ceiling`, `elapsed` seconds ago.
    Coasting { from: f32, speed: f32, ceiling: f32, elapsed: f32 },
    /// Returning to the end `edge` from `over` (signed: positive past the far end) with `speed` (pixels per second, the same sign
    /// convention), `elapsed` seconds ago.
    Returning { edge: f32, over: f32, speed: f32, elapsed: f32 },
}

/// The scroll position of one axis, with `UIScrollView`'s feel. The offset is how far the content is scrolled: `0` at the start, `max`
/// at the far end (more than `max`, or less than 0, only while stretched).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollMotion {
    offset: f32,
    /// The farthest the content scrolls (content length less the visible length; 0 if it fits).
    max: f32,
    /// The visible length along the axis (`d` of the rubber band).
    extent: f32,
    phase: Phase,
}

impl ScrollMotion {
    /// A motion at rest at `offset` of a content that scrolls up to `max` (a view of `extent`); the offset is kept inside `0..=max`.
    pub fn new(offset: f32, max: f32, extent: f32) -> Self {
        let max = max.max(0.);
        Self { offset: offset.clamp(0., max), max, extent, phase: Phase::Idle }
    }

    /// The position to draw.
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// The farthest scroll and the visible length changed (the content or the window did). A coast or a stretch goes on.
    pub fn set_range(&mut self, max: f32, extent: f32) {
        self.max = max.max(0.);
        self.extent = extent;
        if self.phase == Phase::Idle {
            self.offset = self.offset.clamp(0., self.max);
        }
    }

    /// The offset moved to `offset` by something else than the finger (a scrollbar, a key, "scroll into view"): everything stops.
    pub fn jump_to(&mut self, offset: f32) {
        self.offset = offset.clamp(0., self.max);
        self.phase = Phase::Idle;
    }

    /// A finger is moving, or still: it is moving, coasting, or returning. `tick` has more to do.
    pub fn is_moving(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    /// Whether a finger is dragging the content now.
    pub fn is_dragging(&self) -> bool {
        matches!(self.phase, Phase::Dragging { .. })
    }

    /// Past an end: the amount (signed; positive past the far end), or 0.
    pub fn stretch(&self) -> f32 {
        if self.offset < 0. {
            self.offset
        } else if self.offset > self.max {
            self.offset - self.max
        } else {
            0.
        }
    }

    /// The content follows the finger by `delta` (the change of the offset the finger asks for). Past an end it resists: what shows is
    /// [`rubber_band`] of how far the finger went.
    pub fn drag(&mut self, delta: f32) {
        let mut virtual_offset = match self.phase {
            Phase::Dragging { virtual_offset } => virtual_offset,
            // Caught while coasting or returning: the finger takes it where it shows, with the stretch it has (the finger's distance
            // for a stretch is the inverse of what shows).
            _ => self.virtual_of_shown(),
        };
        virtual_offset += delta;
        self.phase = Phase::Dragging { virtual_offset };
        self.offset = self.shown_of_virtual(virtual_offset);
    }

    fn shown_of_virtual(&self, virtual_offset: f32) -> f32 {
        if virtual_offset < 0. {
            -rubber_band(-virtual_offset, self.extent)
        } else if virtual_offset > self.max {
            self.max + rubber_band(virtual_offset - self.max, self.extent)
        } else {
            virtual_offset
        }
    }

    fn virtual_of_shown(&self) -> f32 {
        if self.offset < 0. {
            -rubber_band_inverse(-self.offset, self.extent)
        } else if self.offset > self.max {
            self.max + rubber_band_inverse(self.offset - self.max, self.extent)
        } else {
            self.offset
        }
    }

    /// The finger lifted at `speed` (pixels per second, the change of the offset per second). Past an end the content springs back with
    /// that speed; inside, it coasts and slows by [`DECELERATION_PER_MS`].
    pub fn release(&mut self, speed: f32) {
        self.release_capped(speed, motion_params().fling_v_high);
    }

    /// The speed of the content now when it coasts (pixels per second, unsigned), else 0: what a finger that catches it finds it moving at.
    pub fn coasting_speed(&self) -> f32 {
        match self.phase {
            Phase::Coasting { from, speed, ceiling, elapsed } => {
                let _ = from;
                capped_coast_at(0., speed, ceiling, elapsed).1.abs()
            }
            _ => 0.,
        }
    }

    /// `release` with the ceiling of the fling (`FlingBoost::ceiling_for_release`).
    pub fn release_capped(&mut self, speed: f32, ceiling: f32) {
        if !matches!(self.phase, Phase::Dragging { .. }) {
            return;
        }
        // The speed the finger had is cut to `RELEASE_LIMIT` times the ceiling (the content that goes into an end, or past it, with a far greater speed threw itself far out and took long to come back).
        let speed = release_speed(speed, ceiling);
        let stretch = self.stretch();
        if stretch != 0. {
            let edge = if stretch < 0. { 0. } else { self.max };
            self.phase = Phase::Returning { edge, over: stretch, speed, elapsed: 0. };
        } else if speed.abs() > STOP_SPEED {
            self.phase = Phase::Coasting { from: self.offset, speed, ceiling, elapsed: 0. };
        } else {
            self.phase = Phase::Idle;
        }
    }

    /// Time passed by `dt`. Returns whether it is still moving.
    pub fn tick(&mut self, dt: Duration) -> bool {
        let dt = dt.as_secs_f32();
        match self.phase {
            Phase::Idle | Phase::Dragging { .. } => {}
            Phase::Coasting { from, speed, ceiling, elapsed } => {
                let elapsed = elapsed + dt;
                let (position, now_speed) = capped_coast_at(from, speed, ceiling, elapsed);
                if position < 0. || position > self.max {
                    // It reached an end: the spring takes it with the speed it had there.
                    let edge = if position < 0. { 0. } else { self.max };
                    let reached = coast_reaching(from, speed, ceiling, edge, elapsed);
                    let (_, edge_speed) = capped_coast_at(from, speed, ceiling, reached);
                    self.phase = Phase::Returning { edge, over: 0., speed: edge_speed, elapsed: 0. };
                    return self.tick_returning(elapsed - reached);
                }
                if now_speed.abs() <= STOP_SPEED {
                    self.offset = position;
                    self.phase = Phase::Idle;
                } else {
                    self.offset = position;
                    self.phase = Phase::Coasting { from, speed, ceiling, elapsed };
                }
            }
            Phase::Returning { .. } => {
                return self.tick_returning(dt);
            }
        }
        self.is_moving()
    }

    fn tick_returning(&mut self, dt: f32) -> bool {
        let Phase::Returning { edge, over, speed, elapsed } = self.phase else { return self.is_moving() };
        let elapsed = elapsed + dt;
        let (y, w) = spring_at(over, speed, elapsed);
        self.offset = edge + y;
        if y.abs() <= REST_DISTANCE && w.abs() <= REST_SPEED {
            self.offset = edge;
            self.phase = Phase::Idle;
        } else {
            self.phase = Phase::Returning { edge, over, speed, elapsed };
        }
        self.is_moving()
    }
}

/// The state of the boost of the ceiling of a fling (K0133 item 19): the content that is still moving at [`FLING_BOOST_RATIO`] of [`FLING_V_HIGH`] or more when a finger comes down,
/// and is then let go faster than [`FLING_V_HIGH`], is let [`FLING_BOOST_FACTOR`] times the ceiling. It lasts while the content is scrolling and goes when it stops (a finger that
/// catches it stops it: the boost is read at the moment of the catch, for that touch). One for each thing that scrolls by a finger.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlingBoost {
    /// The touch now down caught content that was fast enough.
    armed: bool,
    /// The ceiling is the boosted one (a fling that was let go with it has not stopped yet).
    boosted: bool,
}

impl FlingBoost {
    /// A finger came down on content that moves at `moving_speed` (pixels per second; 0 if it was still). It stops it: the boost it had is over, and a new one is armed if it was fast.
    pub fn touch_down(&mut self, moving_speed: f32) {
        let p = motion_params();
        self.armed = moving_speed.abs() >= p.boost_ratio * p.fling_v_high;
        self.boosted = false;
    }

    /// The finger is let go at `speed`: the ceiling this fling has.
    pub fn ceiling_for_release(&mut self, speed: f32) -> f32 {
        let p = motion_params();
        let boost = (self.armed || self.boosted) && speed.abs() > p.fling_v_high;
        self.armed = false;
        self.boosted = boost;
        if boost { p.fling_v_high * p.boost_factor } else { p.fling_v_high }
    }

    /// The content stopped: the boost is over.
    pub fn stopped(&mut self) {
        self.armed = false;
        self.boosted = false;
    }
}

/// Where a fling is after `t` seconds, from `from`, let go at `speed` (pixels per second, signed) under the ceiling `ceiling`
/// with per-millisecond deceleration `decay_per_ms`, and its speed then. Faster than the ceiling, the speed falls to it in a
/// straight line in `motion_params().fling_cap_time`; from there (or from the start, when not faster) it slows by `decay_per_ms`.
pub fn capped_coast_at_with(from: f32, speed: f32, ceiling: f32, t: f32, decay_per_ms: f32) -> (f32, f32) {
    let sign = if speed < 0. { -1. } else { 1. };
    let v0 = release_speed(speed, ceiling).abs();
    if v0 <= ceiling {
        return coast_at_with(from, sign * v0, t, decay_per_ms);
    }
    let cap = motion_params().fling_cap_time;
    if t <= cap {
        let v = v0 + (ceiling - v0) * t / cap;
        let distance = v0 * t + (ceiling - v0) * t * t / (2. * cap);
        return (from + sign * distance, sign * v);
    }
    let first = v0 * cap + (ceiling - v0) * cap / 2.;
    let (rest, v) = coast_at_with(0., ceiling, t - cap, decay_per_ms);
    (from + sign * (first + rest), sign * v.abs())
}

/// Where a fling is after `t` seconds, from `from`, let go at `speed` (pixels per second, signed) under the ceiling `ceiling`, and its speed then. Faster than the ceiling, the speed falls
/// to it in a straight line in [`FLING_CAP_TIME`]; from there (or from the start, when not faster) it slows by [`DECELERATION_PER_MS`].
pub fn capped_coast_at(from: f32, speed: f32, ceiling: f32, t: f32) -> (f32, f32) {
    capped_coast_at_with(from, speed, ceiling, t, motion_params().deceleration_per_ms)
}

/// The speed a fling starts at when the finger let go at `speed` under `ceiling`: the same when it is not faster than the ceiling, else `RELEASE_LIMIT` times the ceiling (whatever faster it was: a
/// speed far above the ceiling threw the content far past an end and took long to come back; ibisOffice batch 2 item 2), keeping its sign.
pub fn release_speed(speed: f32, ceiling: f32) -> f32 {
    if speed.abs() > ceiling { speed.signum() * ceiling * motion_params().release_limit } else { speed }
}

/// How long (seconds) an uncapped exponential fling released at `speed` (pixels per second) coasts under `decay_per_ms`
/// before reaching [`STOP_SPEED`].
pub fn coast_duration_with(speed: f32, decay_per_ms: f32) -> f32 {
    let v = speed.abs();
    if v <= STOP_SPEED {
        return 0.;
    }
    (STOP_SPEED / v).ln() / (decay_per_ms.ln() * 1000.)
}

/// The time (seconds) a fling let go at `speed` under `ceiling` and `decay_per_ms` stops: its speed is under [`STOP_SPEED`].
pub fn capped_coast_duration_with(speed: f32, ceiling: f32, decay_per_ms: f32) -> f32 {
    let v0 = release_speed(speed, ceiling).abs();
    if v0 > ceiling {
        motion_params().fling_cap_time + coast_duration_with(ceiling, decay_per_ms)
    } else {
        coast_duration_with(v0, decay_per_ms)
    }
}

/// The time (seconds) a fling let go at `speed` under `ceiling` stops: its speed is under [`STOP_SPEED`].
pub fn capped_coast_duration(speed: f32, ceiling: f32) -> f32 {
    capped_coast_duration_with(speed, ceiling, motion_params().deceleration_per_ms)
}

/// Distance traveled `t` seconds into a capped fling released at `speed` under `ceiling` and `decay_per_ms`, clamped to the
/// fling's stop duration (K0156: shared with `gestures.rs`).
pub fn capped_coast_distance_with(speed: f32, ceiling: f32, t: f32, decay_per_ms: f32) -> f32 {
    let duration = capped_coast_duration_with(speed, ceiling, decay_per_ms);
    if duration <= 0. {
        return 0.;
    }
    capped_coast_at_with(0., speed, ceiling, t.min(duration), decay_per_ms).0
}

/// Where a coast from `from` at `speed` (pixels per second) is after `t` seconds under `decay_per_ms`, and its speed then:
/// `x = x₀ + v₀·(rᵗ − 1)/ln r`.
pub fn coast_at_with(from: f32, speed: f32, t: f32, decay_per_ms: f32) -> (f32, f32) {
    let k = decay_per_ms.ln() * 1000.;
    let left = (k * t).exp();
    (from + speed * (left - 1.) / k, speed * left)
}

/// Where a coast from `from` at `speed` (pixels per second) is after `t` seconds, and its speed then: `x = x₀ + v₀·(rᵗ − 1)/ln r`.
#[cfg_attr(not(test), allow(dead_code))]
fn coast_at(from: f32, speed: f32, t: f32) -> (f32, f32) {
    coast_at_with(from, speed, t, motion_params().deceleration_per_ms)
}

/// The time (seconds, within `0..=within`) a coast reaches `edge`: the distance is monotonic in time, so bisection finds it.
fn coast_reaching(from: f32, speed: f32, ceiling: f32, edge: f32, within: f32) -> f32 {
    let (mut low, mut high) = (0., within);
    for _ in 0..40 {
        let middle = (low + high) / 2.;
        let (position, _) = capped_coast_at(from, speed, ceiling, middle);
        let past = if speed > 0. { position >= edge } else { position <= edge };
        if past {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// The critically damped spring after `t` seconds for period `period_secs`: the distance from the end and its speed,
/// from distance `y0` at speed `w0`. A non-positive `period_secs` snaps immediately to `(0., 0.)`.
pub fn spring_at_with_period(y0: f32, w0: f32, t: f32, period_secs: f32) -> (f32, f32) {
    if !period_secs.is_finite() || period_secs <= 0. {
        return (0., 0.);
    }
    let omega = std::f32::consts::TAU / period_secs;
    let decay = (-omega * t).exp();
    let b = w0 + omega * y0;
    ((y0 + b * t) * decay, (w0 - omega * b * t) * decay)
}

/// The critically damped spring after `t` seconds using `motion_params().spring_period`.
pub fn spring_at(y0: f32, w0: f32, t: f32) -> (f32, f32) {
    spring_at_with_period(y0, w0, t, motion_params().spring_period)
}

/// Step a critically damped return spring by `seconds` using `period_secs`, snapping to rest below
/// [`BOUNCE_REST_DISTANCE`] / [`BOUNCE_REST_SPEED`]. Returns whether it is still moving.
pub fn spring_step_with_period(position: &mut f32, velocity: &mut f32, seconds: f32, period_secs: f32) -> bool {
    if !period_secs.is_finite() || period_secs <= 0. {
        *position = 0.;
        *velocity = 0.;
        return false;
    }
    let (next_pos, next_vel) = spring_at_with_period(*position, *velocity, seconds, period_secs);
    *position = next_pos;
    *velocity = next_vel;
    if position.abs() < BOUNCE_REST_DISTANCE && velocity.abs() < BOUNCE_REST_SPEED {
        *position = 0.;
        *velocity = 0.;
        false
    } else {
        true
    }
}

/// Step a critically damped return spring by `seconds` using `motion_params().spring_period`.
pub fn spring_step(position: &mut f32, velocity: &mut f32, seconds: f32) -> bool {
    spring_step_with_period(position, velocity, seconds, motion_params().spring_period)
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: f32 = 800.;

    #[test]
    fn rubber_band_values() {
        assert_eq!(rubber_band(0., D), 0.);
        // x = d: d·d·c / (d + c·d) = d · c/(1 + c).
        let at_extent = rubber_band(D, D);
        assert!((at_extent - D * 0.55 / 1.55).abs() < 1e-3, "{at_extent}");
        // It never reaches d, and it grows slower and slower.
        assert!(rubber_band(1e6, D) < D);
        assert!(rubber_band(1e6, D) > 0.99 * D);
        let (a, b, c) = (rubber_band(100., D), rubber_band(200., D), rubber_band(300., D));
        assert!(b - a > c - b && c - b > 0.);
        // Near 0 it follows the finger by `c`.
        assert!((rubber_band(1., D) - 0.55).abs() < 1e-2);
    }

    #[test]
    fn rubber_band_inverse_undoes_it() {
        for x in [0.5, 10., 123., 800., 5000.] {
            let back = rubber_band_inverse(rubber_band(x, D), D);
            assert!((back - x).abs() / x < 1e-3, "{x} -> {back}");
        }
    }

    #[test]
    fn coast_slows_by_the_rate_per_millisecond() {
        // After 1 ms the speed is DECELERATION_PER_MS of it; the distance in the first second is v₀·(r¹⁰⁰⁰ − 1)/ln r¹⁰⁰⁰.
        let (_, speed) = coast_at(0., 1000., 0.001);
        assert!((speed - 1000. * DECELERATION_PER_MS).abs() < 0.01, "{speed}");
        let (position, _) = coast_at(0., 1000., 1.);
        let k = DECELERATION_PER_MS.ln() * 1000.;
        let expected = 1000. * ((k).exp() - 1.) / k;
        assert!((position - expected).abs() < 0.01);
        // The total distance of a fling is v₀ / (−ln r per ms · 1000) = 249.5 px for v₀ = 1000 (K0153 item 4: it was 624.5 at 0.9984, K0133 item 19).
        let (far, _) = coast_at(0., 1000., 60.);
        assert!((far - 1000. / -k).abs() < 0.5 && (far - 249.5).abs() < 1.0, "{far}");
    }

    #[test]
    fn a_short_flick_carries_about_a_third_of_a_screen() {
        // T-19-06 (K0153 item 4: it was 0.8 H to 1.2 H at 0.9984): 1000 px/s, a body of 600 to 800 pt: 0.3 H to 0.45 H.
        let (far, _) = coast_at(0., 1000., 60.);
        for height in [600., 626., 700., 800.] {
            assert!(far >= 0.3 * height - 1. && far <= 0.45 * height + 1., "{far} for a body of {height}");
        }
    }

    #[test]
    fn a_fling_over_the_ceiling_falls_to_it_in_the_cap_time_and_then_slows_as_any_does() {
        // T-19-09: let go at 12000 (or 6000) under V_HIGH: the speed falls in a straight line and never rises, reaching V_HIGH at FLING_CAP_TIME.
        for release in [12000., 8000., 6000.] {
            let mut last = f32::MAX;
            for step in 0..=20 {
                let t = step as f32 * FLING_CAP_TIME / 20.;
                let (_, v) = capped_coast_at(0., release, FLING_V_HIGH, t);
                assert!(v <= last + 0.01, "the speed does not rise: {last} -> {v} at {t}");
                last = v;
            }
            let (_, at_cap) = capped_coast_at(0., release, FLING_V_HIGH, FLING_CAP_TIME);
            assert!((at_cap - FLING_V_HIGH).abs() <= 0.05 * FLING_V_HIGH, "{release}: {at_cap} at the cap time");
            let (_, soon) = capped_coast_at(0., release, FLING_V_HIGH, FLING_CAP_TIME + 0.1);
            assert!(soon < at_cap && soon > 0.5 * at_cap, "then it slows as a fling at V_HIGH does ({soon})");
            // The distance is continuous and grows.
            let (a, _) = capped_coast_at(0., release, FLING_V_HIGH, FLING_CAP_TIME - 0.001);
            let (b, _) = capped_coast_at(0., release, FLING_V_HIGH, FLING_CAP_TIME + 0.001);
            assert!(b > a && b - a < 0.01 * FLING_V_HIGH, "{a} -> {b}");
        }
        // T-19-10: not over the ceiling: the plain coast.
        for release in [0.99 * FLING_V_HIGH, 0.5 * FLING_V_HIGH, 1000.] {
            for t in [0.05, 0.2, 1.0] {
                assert_eq!(capped_coast_at(0., release, FLING_V_HIGH, t), coast_at(0., release, t), "{release} at {t}");
            }
        }
        // The other way (a fling upward) is the mirror.
        let (up, v) = capped_coast_at(0., -12000., FLING_V_HIGH, 0.1);
        let (down, w) = capped_coast_at(0., 12000., FLING_V_HIGH, 0.1);
        assert!(up == -down && v == -w);
    }

    #[test]
    fn the_boost_is_armed_by_a_catch_at_eighty_percent_and_lasts_until_the_content_stops() {
        let mut boost = FlingBoost::default();
        // T-19-11b: caught at 0.79 V_HIGH: no boost; at 0.80 V_HIGH: boost.
        boost.touch_down(0.79 * FLING_V_HIGH);
        assert_eq!(boost.ceiling_for_release(12000.), FLING_V_HIGH);
        boost.touch_down(FLING_BOOST_RATIO * FLING_V_HIGH);
        assert_eq!(boost.ceiling_for_release(12000.), FLING_V_HIGH * FLING_BOOST_FACTOR);
        // T-19-11c: a boost is for a fling over V_HIGH only; one that is not does not use it up... and a third fling is not four times.
        boost.touch_down(FLING_V_HIGH);
        assert_eq!(boost.ceiling_for_release(FLING_V_HIGH * 0.9), FLING_V_HIGH, "not over V_HIGH: no boost");
        boost.touch_down(FLING_V_HIGH);
        assert_eq!(boost.ceiling_for_release(15000.), FLING_V_HIGH * FLING_BOOST_FACTOR);
        boost.touch_down(FLING_V_HIGH * 1.5);
        assert_eq!(boost.ceiling_for_release(15000.), FLING_V_HIGH * FLING_BOOST_FACTOR, "T-19-11c: again, 2x and not 4x");
        // T-19-11d/e: stopped (by the content or by a finger that catches it slow): gone.
        boost.stopped();
        boost.touch_down(0.);
        assert_eq!(boost.ceiling_for_release(12000.), FLING_V_HIGH);
        boost.touch_down(FLING_V_HIGH);
        boost.touch_down(0.5 * FLING_V_HIGH);
        assert_eq!(boost.ceiling_for_release(12000.), FLING_V_HIGH, "T-19-11e: a finger that caught it slow stopped it");
    }

    #[test]
    fn the_ceiling_is_in_the_design_range() {
        // T-19: 2000 <= V_HIGH <= 8000, and a boost stays under the recognizer's own ceiling (8000).
        assert!((2000.0..=8000.0).contains(&FLING_V_HIGH));
        assert!(FLING_V_HIGH * FLING_BOOST_FACTOR <= 8000.0);
    }

    #[test]
    fn a_motion_let_go_fast_is_held_to_the_ceiling_and_stops() {
        let mut motion = ScrollMotion::new(0., 1_000_000., D);
        motion.drag(10.);
        motion.release_capped(12000., FLING_V_HIGH);
        let mut last = 0.;
        let mut t = 0.0;
        while motion.tick(Duration::from_millis(16)) && t < 30. {
            t += 0.016;
            assert!(motion.offset() >= last);
            last = motion.offset();
        }
        assert!(!motion.is_moving() && last > 10.);
        // Faster than 8000 px/s does not carry further than the ceiling's fling: 12000 and 6000 have the same ceiling, so differ only in the first moments.
        let mut a = ScrollMotion::new(0., 1_000_000., D);
        a.drag(10.);
        a.release_capped(12000., FLING_V_HIGH);
        let mut b = ScrollMotion::new(0., 1_000_000., D);
        b.drag(10.);
        b.release_capped(6000., FLING_V_HIGH);
        for _ in 0..300 {
            a.tick(Duration::from_millis(16));
            b.tick(Duration::from_millis(16));
        }
        assert!((a.offset() - b.offset()).abs() < 0.2 * a.offset(), "{} {}", a.offset(), b.offset());
    }

    #[test]
    fn coast_stops_inside_the_range() {
        let mut motion = ScrollMotion::new(0., 100_000., D);
        motion.drag(10.);
        motion.release(1000.);
        let mut ticks = 0;
        while motion.tick(Duration::from_millis(16)) {
            ticks += 1;
            assert!(ticks < 2000, "it stops");
        }
        // It stops when the speed is down to STOP_SPEED (10 px/s), which leaves 10 / k px of the 249.5 px unspent.
        let k = -DECELERATION_PER_MS.ln() * 1000.;
        assert!((motion.offset() - (10. + 1000. / k - STOP_SPEED / k)).abs() < 1., "{}", motion.offset());
    }

    #[test]
    fn drag_past_the_end_resists_and_returns_without_overshoot() {
        let mut motion = ScrollMotion::new(0., 1000., D);
        motion.drag(-200.); // 200 px past the start
        assert!((motion.offset() + rubber_band(200., D)).abs() < 1e-3);
        assert!(motion.stretch() < 0.);
        motion.release(0.);
        let mut last = motion.offset();
        let mut ticks = 0;
        while motion.tick(Duration::from_millis(8)) {
            // Critical damping: it only comes back, never crosses the end.
            assert!(motion.offset() >= last - 1e-4 && motion.offset() <= 1e-4, "{} then {}", last, motion.offset());
            last = motion.offset();
            ticks += 1;
            assert!(ticks < 2000);
        }
        assert_eq!(motion.offset(), 0.);
    }

    #[test]
    fn a_fling_into_the_end_springs_with_its_speed() {
        let mut motion = ScrollMotion::new(0., 100., D);
        motion.drag(50.);
        motion.release(3000.); // far more than the 50 px left
        let mut peak = 0f32;
        let mut ticks = 0;
        while motion.tick(Duration::from_millis(8)) {
            peak = peak.max(motion.offset());
            ticks += 1;
            assert!(ticks < 4000);
        }
        assert!(peak > 100., "it went past the end ({peak})");
        assert_eq!(motion.offset(), 100.);
    }

    #[test]
    fn a_finger_catches_a_coast() {
        let mut motion = ScrollMotion::new(0., 100_000., D);
        motion.drag(10.);
        motion.release(2000.);
        motion.tick(Duration::from_millis(100));
        let held = motion.offset();
        motion.drag(5.);
        assert!(motion.is_dragging());
        assert!((motion.offset() - (held + 5.)).abs() < 1e-3);
    }
}
