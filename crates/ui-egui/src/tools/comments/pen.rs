//! The pen: how a freehand stroke (Draw, the freehand highlighter) is taken from a stylus, a
//! finger or a mouse, with the choices of Preferences ▸ Stylus ([`PenSettings`]).
//!
//! Every sample the platform reports is kept, not one per frame. The stroke goes through them
//! exactly unless the user asks for smoothing, which is a 1€ filter (Casiez, Roussel and Vogel,
//! CHI 2012): a low-pass filter whose cut-off rises with the pen's speed, so it steadies a pen
//! held nearly still and lets a quick one through at once. It is causal: a point once drawn
//! never moves, as later samples come or when the pen lifts. With pressure on, each point keeps
//! a width (a multiple of the tool's) from how hard the pen pressed there; the saved drawing
//! keeps them (`Shape::PressureInk`). Points ahead of the pen ([`PenTrack::predicted`]) hide a
//! frame of latency while drawing and are never saved.

use egui::Pos2;
use pdfcraft_engine::annot_text::{MAX_INK_WIDTH_FACTOR as MAX_W, MIN_INK_WIDTH_FACTOR as MIN_W};
use serde_json::{Value, json};

/// How much the pen is steadied as it is sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Smoothing {
    /// The stroke goes through every sample the pen reports.
    Off,
    Light,
    Medium,
    Strong,
}

/// How the pen's pressure maps to a width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressureCurve {
    /// A light touch already draws wide.
    Soft,
    Linear,
    /// It takes a firm press to draw wide.
    Firm,
}

/// How far ahead of the pen the stroke is drawn while it moves, to hide the screen's latency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prediction {
    Off,
    Short,
    Long,
}

/// How exactly a finished stroke is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fidelity {
    /// Every point kept.
    Exact,
    /// Only points that lie within a fiftieth of a point of the line through their neighbours
    /// are dropped: no visible change.
    Fine,
    /// Points within 0.15 pt dropped: smaller files.
    Compact,
}

macro_rules! keyed {
    ($ty:ty, $($v:ident => $key:literal, $label:literal);+ $(;)?) => {
        impl $ty {
            pub const ALL: &'static [Self] = &[$(Self::$v),+];
            pub fn label(self) -> &'static str {
                match self { $(Self::$v => $label),+ }
            }
            fn key(self) -> &'static str {
                match self { $(Self::$v => $key),+ }
            }
            fn from_key(key: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.key() == key)
            }
        }
    };
}

keyed!(Smoothing, Off => "off", "None"; Light => "light", "Light"; Medium => "medium", "Medium"; Strong => "strong", "Strong");
keyed!(PressureCurve, Soft => "soft", "Soft"; Linear => "linear", "Linear"; Firm => "firm", "Firm");
keyed!(Prediction, Off => "off", "Off"; Short => "short", "Short"; Long => "long", "Long");
keyed!(Fidelity, Exact => "exact", "Exact"; Fine => "fine", "Fine"; Compact => "compact", "Compact");

impl Smoothing {
    /// The 1€ filter's minimum cut-off (Hz) and speed coefficient (per screen point a second).
    fn filter(self) -> Option<(f64, f64)> {
        match self {
            Self::Off => None,
            Self::Light => Some((12.0, 0.02)),
            Self::Medium => Some((5.0, 0.01)),
            Self::Strong => Some((1.8, 0.005)),
        }
    }
}

impl PressureCurve {
    fn apply(self, p: f64) -> f64 {
        match self {
            Self::Soft => p.powf(0.6),
            Self::Linear => p,
            Self::Firm => p.powf(1.7),
        }
    }
}

impl Prediction {
    /// How far ahead, in seconds of the pen's motion.
    fn secs(self) -> f64 {
        match self {
            Self::Off => 0.0,
            Self::Short => 0.012,
            Self::Long => 0.024,
        }
    }
}

impl Fidelity {
    /// How far (points) a dropped point may lie from the line that replaces it.
    fn tolerance(self) -> f64 {
        match self {
            Self::Exact => 0.0,
            Self::Fine => 0.02,
            Self::Compact => 0.15,
        }
    }
}

/// Shortest and longest the pen rests before its stroke snaps to a shape, in seconds.
pub const SNAP_HOLD_RANGE: (f64, f64) = (0.3, 2.0);

/// The stylus preferences (Preferences ▸ Stylus). The defaults are the precise pen: nothing
/// smoothed, width from pressure, a short prediction, and strokes saved as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct PenSettings {
    pub smoothing: Smoothing,
    /// The pen's width follows its pressure (Draw).
    pub pressure: bool,
    /// The freehand highlighter's width follows the pressure too.
    pub highlighter_pressure: bool,
    pub curve: PressureCurve,
    /// How much the width varies with pressure: 0 none, 1 from almost nothing to twice the
    /// tool's width. The tool's width is drawn at half pressure.
    pub range: f64,
    /// With a pen or mouse that reports no pressure, a quick stroke draws thinner, as ink does.
    pub simulate: bool,
    /// Strokes start and end thin, as a brush does.
    pub taper: bool,
    pub prediction: Prediction,
    pub fidelity: Fidelity,
    /// A stroke held still at its end becomes the shape it looks like.
    pub snap_shapes: bool,
    /// How long it is held, in seconds ([`SNAP_HOLD_RANGE`]).
    pub snap_hold: f64,
    /// The system delivers every stylus sample at once, not gathered once a frame (Android).
    pub low_latency: bool,
}

impl Default for PenSettings {
    fn default() -> Self {
        Self {
            smoothing: Smoothing::Off,
            pressure: true,
            highlighter_pressure: false,
            curve: PressureCurve::Linear,
            range: 0.6,
            simulate: false,
            taper: false,
            prediction: Prediction::Short,
            fidelity: Fidelity::Fine,
            snap_shapes: true,
            snap_hold: 0.5,
            low_latency: true,
        }
    }
}

impl PenSettings {
    /// The settings as saved with the app's preferences.
    pub fn to_json(&self) -> Value {
        json!({
            "smoothing": self.smoothing.key(),
            "pressure": self.pressure,
            "highlighter_pressure": self.highlighter_pressure,
            "curve": self.curve.key(),
            "range": self.range,
            "simulate": self.simulate,
            "taper": self.taper,
            "prediction": self.prediction.key(),
            "fidelity": self.fidelity.key(),
            "snap_shapes": self.snap_shapes,
            "snap_hold": self.snap_hold,
            "low_latency": self.low_latency,
        })
    }

    /// Settings read back from `v`. Settings are untrusted: a missing or unusable entry keeps
    /// its default, and numbers are held to their ranges.
    pub fn from_json(v: &Value) -> Self {
        let d = Self::default();
        let flag = |k: &str, or: bool| v[k].as_bool().unwrap_or(or);
        let num = |k: &str, or: f64, lo: f64, hi: f64| v[k].as_f64().filter(|x| x.is_finite()).map_or(or, |x| x.clamp(lo, hi));
        Self {
            smoothing: v["smoothing"].as_str().and_then(Smoothing::from_key).unwrap_or(d.smoothing),
            pressure: flag("pressure", d.pressure),
            highlighter_pressure: flag("highlighter_pressure", d.highlighter_pressure),
            curve: v["curve"].as_str().and_then(PressureCurve::from_key).unwrap_or(d.curve),
            range: num("range", d.range, 0.0, 1.0),
            simulate: flag("simulate", d.simulate),
            taper: flag("taper", d.taper),
            prediction: v["prediction"].as_str().and_then(Prediction::from_key).unwrap_or(d.prediction),
            fidelity: v["fidelity"].as_str().and_then(Fidelity::from_key).unwrap_or(d.fidelity),
            snap_shapes: flag("snap_shapes", d.snap_shapes),
            snap_hold: num("snap_hold", d.snap_hold, SNAP_HOLD_RANGE.0, SNAP_HOLD_RANGE.1),
            low_latency: flag("low_latency", d.low_latency),
        }
    }

    /// Whether strokes of the freehand highlighter (`highlight`) or the pen vary in width.
    pub fn varies(&self, highlight: bool) -> bool {
        if highlight { self.highlighter_pressure } else { self.pressure || self.simulate || self.taper }
    }

    /// The width, as a multiple of the tool's, at pressure `p` (0–1, after the curve).
    pub fn factor(&self, p: f64) -> f64 {
        let c = self.curve.apply(p.clamp(0.0, 1.0));
        (1.0 + self.range.clamp(0.0, 1.0) * (2.0 * c - 1.0)).clamp(MIN_W, MAX_W)
    }
}

/// One sample of the pointer on screen and the pressure it reported (0–1), if any.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PenSample {
    pub pos: Pos2,
    pub pressure: Option<f32>,
}

/// The shortest step (screen points) between two kept points: closer samples add nothing.
pub(crate) const MIN_STEP: f32 = 0.2;
/// The longest stretch (screen points) a taper thins over.
const TAPER_LEN: f64 = 14.0;
/// The farthest ahead (screen points) a prediction reaches.
const MAX_AHEAD: f32 = 24.0;
/// A pen slower than this (screen points a second) is not predicted: it is about to stop.
const MIN_PREDICT_SPEED: f32 = 40.0;
/// How many recent samples the prediction and the speed look at.
const RECENT: usize = 8;

/// The 1€ filter on a point: positions on screen, times in seconds.
#[derive(Clone, Debug, Default, PartialEq)]
struct OneEuro {
    /// The last sample's time and the filtered point.
    last: Option<(f64, [f64; 2])>,
    /// The filtered speed (screen points a second).
    speed: f64,
}

impl OneEuro {
    /// The smoothing factor of a low-pass filter with cut-off `hz` over a step of `dt` seconds.
    fn alpha(hz: f64, dt: f64) -> f64 {
        let tau = 1.0 / (2.0 * std::f64::consts::PI * hz.max(1e-3));
        1.0 / (1.0 + tau / dt)
    }

    fn step(&mut self, t: f64, p: [f64; 2], (min_cutoff, beta): (f64, f64)) -> [f64; 2] {
        let Some((t0, x0)) = self.last else {
            self.last = Some((t, p));
            return p;
        };
        // Two samples at one time (a stall): treat them as a fast sampler's neighbours.
        let dt = if t > t0 { t - t0 } else { 1.0 / 240.0 };
        let raw_speed = (p[0] - x0[0]).hypot(p[1] - x0[1]) / dt;
        self.speed += Self::alpha(1.0, dt) * (raw_speed - self.speed);
        let a = Self::alpha(min_cutoff + beta * self.speed, dt);
        let x = [x0[0] + a * (p[0] - x0[0]), x0[1] + a * (p[1] - x0[1])];
        self.last = Some((t, x));
        x
    }
}

/// One freehand stroke being drawn: the pen's filter, the width of each point so far, and the
/// points predicted ahead of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PenTrack {
    filter: OneEuro,
    /// The time the samples so far reach (the last frame's).
    t: f64,
    /// The width of each point of the stroke, as a multiple of the tool's (one per point of
    /// the gesture's points).
    pub widths: Vec<f64>,
    /// The pressure, steadied.
    pressure: Option<f64>,
    /// Some sample reported a pressure: the pen has one (no width from speed then).
    has_pressure: bool,
    /// The width from speed, steadied.
    speed_width: Option<f64>,
    /// The latest samples after the filter, on screen, with their times.
    recent: Vec<(f64, Pos2)>,
    /// How far the pen has travelled, in screen points (for the start taper).
    travelled: f64,
    /// Points ahead of the pen, in user space: drawn, never kept.
    pub predicted: Vec<[f64; 2]>,
}

impl PenTrack {
    /// A stroke begun at time `now`.
    pub fn new(now: f64) -> Self {
        Self { t: now, ..Self::default() }
    }

    /// Takes the samples of a frame that ends at `now`, spread evenly over the time since the
    /// last one (the platform gives a frame's samples together). Returns each one as it is
    /// drawn: its place on screen (filtered as the settings say) and its width.
    pub fn feed(&mut self, samples: &[PenSample], now: f64, s: &PenSettings, varies: bool) -> Vec<(Pos2, f64)> {
        let t0 = self.t;
        let span = if now > t0 { now - t0 } else { samples.len() as f64 / 240.0 };
        let count = samples.len().max(1) as f64;
        let out = samples
            .iter()
            .enumerate()
            .filter(|(_, x)| x.pos.is_finite())
            .map(|(i, x)| {
                let t = t0 + span * (i as f64 + 1.0) / count;
                self.sample(t, *x, s, varies)
            })
            .collect();
        self.t = t0 + span;
        out
    }

    fn sample(&mut self, t: f64, x: PenSample, s: &PenSettings, varies: bool) -> (Pos2, f64) {
        let raw = [f64::from(x.pos.x), f64::from(x.pos.y)];
        let p = match s.smoothing.filter() {
            Some(params) => self.filter.step(t, raw, params),
            None => raw,
        };
        let pos = egui::pos2(p[0] as f32, p[1] as f32);
        if let Some(&(_, last)) = self.recent.last() {
            self.travelled += f64::from(last.distance(pos));
        }
        self.recent.push((t, pos));
        if self.recent.len() > RECENT {
            self.recent.remove(0);
        }
        (pos, if varies { self.width(x.pressure, s) } else { 1.0 })
    }

    /// The pen's speed over its recent samples, in screen points a second.
    fn speed(&self) -> f32 {
        match (self.recent.first(), self.recent.last()) {
            (Some(&(t0, p0)), Some(&(t1, p1))) if t1 > t0 => (p1.distance(p0) as f64 / (t1 - t0)) as f32,
            _ => 0.0,
        }
    }

    /// The width of the point the pen is at, from its pressure (or speed) and the taper.
    fn width(&mut self, pressure: Option<f32>, s: &PenSettings) -> f64 {
        // A pen that has reported pressure keeps its last through a sample without one.
        let pressure = pressure.map(f64::from).filter(|p| p.is_finite()).or(self.pressure);
        let mut f = match pressure {
            Some(p) if s.pressure => {
                self.has_pressure = true;
                // Pressure readings are noisy: steadied a little, as the stroke goes.
                let p = p.clamp(0.0, 1.0);
                let steady = self.pressure.map_or(p, |q| q + 0.5 * (p - q));
                self.pressure = Some(steady);
                s.factor(steady)
            }
            _ if s.simulate && !self.has_pressure => {
                // Slow is half pressure, as fast as handwriting goes a light touch.
                let slow = 1.0 - (f64::from(self.speed()) / 1500.0).min(1.0);
                let target = s.factor(0.15 + 0.35 * slow);
                let steady = self.speed_width.map_or(target, |w| w + 0.3 * (target - w));
                self.speed_width = Some(steady);
                steady
            }
            _ => 1.0,
        };
        if s.taper {
            f *= 0.2 + 0.8 * (self.travelled / TAPER_LEN).min(1.0);
        }
        f.clamp(MIN_W, MAX_W)
    }

    /// Where the pen will be (on screen) in the settings' prediction time, from its recent
    /// motion: nothing while it is slow or just started.
    pub fn ahead(&self, s: &PenSettings) -> Vec<Pos2> {
        let horizon = s.prediction.secs();
        let (Some(&(t1, p1)), true) = (self.recent.last(), horizon > 0.0 && self.recent.len() >= 3) else { return Vec::new() };
        // The velocity over the last few samples, at least 8 ms of them when there are.
        let Some(&(t0, p0)) = self.recent.iter().rev().find(|(t, _)| t1 - t >= 0.008).or(self.recent.first()) else { return Vec::new() };
        if t1 <= t0 {
            return Vec::new();
        }
        let v = (p1 - p0) / (t1 - t0) as f32;
        if v.length() < MIN_PREDICT_SPEED {
            return Vec::new();
        }
        let mut step = v * horizon as f32;
        if step.length() > MAX_AHEAD {
            step = step.normalized() * MAX_AHEAD;
        }
        vec![p1 + step * 0.5, p1 + step]
    }
}

/// A finished freehand stroke as it is saved: the stroke as drawn (`points` in user space and
/// one width each), with the end taper when chosen, without the points the fidelity setting
/// lets go (a width that changes keeps its point: an edge would move), and at most
/// `max_points`. `half_width` is half the tool's width in points. The widths come back only
/// when they vary; points that aren't numbers are dropped.
pub(crate) fn finish(
    points: &[[f64; 2]],
    widths: &[f64],
    s: &PenSettings,
    varies: bool,
    half_width: f64,
    max_points: usize,
) -> (Vec<[f64; 2]>, Option<Vec<f64>>) {
    let mut pts: Vec<([f64; 2], f64)> = points
        .iter()
        .enumerate()
        .filter(|(_, p)| p[0].is_finite() && p[1].is_finite())
        .map(|(i, p)| (*p, widths.get(i).copied().filter(|w| w.is_finite()).unwrap_or(1.0)))
        .collect();
    if varies && s.taper && pts.len() >= 2 {
        // The end thins as the start did, over the last stretch.
        let mut back = 0.0;
        let len = TAPER_LEN.min(stroke_length(&pts) / 3.0).max(1e-6);
        for i in (0..pts.len()).rev() {
            if i + 1 < pts.len() {
                back += (pts[i].0[0] - pts[i + 1].0[0]).hypot(pts[i].0[1] - pts[i + 1].0[1]);
            }
            if back >= len {
                break;
            }
            if let Some(p) = pts.get_mut(i) {
                p.1 *= 0.2 + 0.8 * (back / len);
            }
        }
    }
    let scale = if varies && half_width.is_finite() { half_width.max(0.0) } else { 0.0 };
    let keep = simplify(&pts, s.fidelity.tolerance(), scale);
    let mut kept: Vec<([f64; 2], f64)> = keep.into_iter().filter_map(|i| pts.get(i).copied()).collect();
    if kept.len() > max_points && max_points >= 2 {
        let step = kept.len().div_ceil(max_points - 1);
        let last = kept.last().copied();
        kept = kept.into_iter().step_by(step).collect();
        if let Some(last) = last
            && kept.last() != Some(&last)
        {
            kept.push(last);
        }
    }
    let varying = varies && kept.iter().any(|(_, w)| (w - 1.0).abs() > 0.02);
    let (points, widths): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
    (points, varying.then_some(widths))
}

fn stroke_length(pts: &[([f64; 2], f64)]) -> f64 {
    pts.windows(2).map(|w| (w[1].0[0] - w[0].0[0]).hypot(w[1].0[1] - w[0].0[1])).sum()
}

/// Ramer–Douglas–Peucker on points with a width: the indices of the points of `pts` to keep so
/// that none dropped lies more than `eps` from the line between the kept ones around it, the
/// width counted as a third coordinate times `width_scale` (how far an edge moves with it).
/// The first and last are always kept; `eps` 0 keeps every point. A stack, not recursion.
fn simplify(pts: &[([f64; 2], f64)], eps: f64, width_scale: f64) -> Vec<usize> {
    let n = pts.len();
    if n < 3 || eps.is_nan() || eps <= 0.0 {
        return (0..n).collect();
    }
    let at = |i: usize| pts.get(i).map_or([0.0; 3], |(p, w)| [p[0], p[1], w * width_scale]);
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (pa, pb) = (at(a), at(b));
        let d: [f64; 3] = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let len2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        let mut far = (0.0, a);
        for i in a + 1..b {
            let p = at(i);
            let v = [p[0] - pa[0], p[1] - pa[1], p[2] - pa[2]];
            let t = if len2 > 0.0 { ((v[0] * d[0] + v[1] * d[1] + v[2] * d[2]) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let e = [v[0] - t * d[0], v[1] - t * d[1], v[2] - t * d[2]];
            let dist = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
            if dist > far.0 {
                far = (dist, i);
            }
        }
        if far.0 > eps {
            keep[far.1] = true;
            stack.push((a, far.1));
            stack.push((far.1, b));
        }
    }
    keep.iter().enumerate().filter_map(|(i, k)| k.then_some(i)).collect()
}

#[cfg(test)]
mod tests;
