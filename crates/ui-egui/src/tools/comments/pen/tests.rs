use super::*;

fn s(x: f32, y: f32) -> PenSample {
    PenSample { pos: egui::pos2(x, y), pressure: None }
}

fn pressed(x: f32, y: f32, p: f32) -> PenSample {
    PenSample { pos: egui::pos2(x, y), pressure: Some(p) }
}

#[test]
fn with_smoothing_off_every_sample_is_the_stroke() {
    let pen = PenSettings::default();
    assert_eq!(pen.smoothing, Smoothing::Off, "the precise pen is the default");
    let mut track = PenTrack::new(0.0);
    let samples: Vec<PenSample> = (0..8).map(|i| s(10.0 + i as f32 * 1.3, 20.0 + (i % 2) as f32 * 0.4)).collect();
    let drawn = track.feed(&samples, 1.0 / 60.0, &pen, false);
    assert_eq!(drawn.len(), 8, "all of a frame's samples, not one per frame");
    for (d, x) in drawn.iter().zip(&samples) {
        assert_eq!(d.0, x.pos);
        assert_eq!(d.1, 1.0);
    }
}

#[test]
fn smoothing_never_moves_a_point_already_drawn() {
    let pen = PenSettings { smoothing: Smoothing::Strong, ..PenSettings::default() };
    let samples: Vec<PenSample> = (0..40).map(|i| s(i as f32 * 2.0, (i as f32 * 0.7).sin() * 5.0)).collect();
    // Fed all at once, or a frame at a time: the same points come out.
    let mut once = PenTrack::new(0.0);
    let all = once.feed(&samples, 40.0 / 240.0, &pen, false);
    let mut framed = PenTrack::new(0.0);
    let mut pieces = Vec::new();
    for (k, chunk) in samples.chunks(4).enumerate() {
        pieces.extend(framed.feed(chunk, (k as f64 + 1.0) * 4.0 / 240.0, &pen, false));
    }
    assert_eq!(all.len(), pieces.len());
    for (a, b) in all.iter().zip(&pieces) {
        assert!(a.0.distance(b.0) < 1e-3, "{a:?} {b:?}");
    }
}

#[test]
fn smoothing_steadies_a_shaky_pen_and_follows_a_quick_one() {
    let pen = PenSettings { smoothing: Smoothing::Medium, ..PenSettings::default() };
    // Held still with a tremor of ±1 point at 240 Hz.
    let mut track = PenTrack::new(0.0);
    let shaky: Vec<PenSample> = (0..120).map(|i| s(100.0 + if i % 2 == 0 { 1.0 } else { -1.0 }, 50.0)).collect();
    let drawn = track.feed(&shaky, 0.5, &pen, false);
    let spread = drawn[60..].iter().map(|d| d.0.x).fold(f32::MIN, f32::max) - drawn[60..].iter().map(|d| d.0.x).fold(f32::MAX, f32::min);
    assert!(spread < 1.0, "the tremor is steadied: {spread}");
    // A quick stroke (1200 points a second) stays within 8 ms of the pen.
    let mut track = PenTrack::new(0.0);
    let quick: Vec<PenSample> = (0..60).map(|i| s(i as f32 * 5.0, 0.0)).collect();
    let drawn = track.feed(&quick, 0.25, &pen, false);
    let lag = quick.last().map(|q| q.pos.x).unwrap_or_default() - drawn.last().map(|d| d.0.x).unwrap_or_default();
    assert!(lag < 1200.0 * 0.008, "a quick pen is followed: {lag} points behind");
    // Off is no smoothing at all.
    let mut track = PenTrack::new(0.0);
    let raw = track.feed(&shaky, 0.5, &PenSettings::default(), false);
    assert_eq!(raw.iter().map(|d| d.0).collect::<Vec<_>>(), shaky.iter().map(|x| x.pos).collect::<Vec<_>>());
}

#[test]
fn pressure_sets_the_width() {
    let pen = PenSettings::default();
    assert!((pen.factor(0.5) - 1.0).abs() < 1e-9, "half pressure is the tool's width");
    assert!(pen.factor(1.0) > 1.5 && pen.factor(0.0) < 0.5, "{} {}", pen.factor(1.0), pen.factor(0.0));
    let none = PenSettings { range: 0.0, ..pen.clone() };
    assert_eq!(none.factor(0.0), 1.0);
    assert_eq!(none.factor(1.0), 1.0);
    // A soft curve widens a light touch more than a firm one does.
    let soft = PenSettings { curve: PressureCurve::Soft, ..pen.clone() };
    let firm = PenSettings { curve: PressureCurve::Firm, ..pen.clone() };
    assert!(soft.factor(0.3) > pen.factor(0.3) && pen.factor(0.3) > firm.factor(0.3));
    // Out-of-range readings are held to 0–1, and widths to the appearance's limits.
    assert_eq!(pen.factor(7.0), pen.factor(1.0));
    let full = PenSettings { range: 1.0, ..pen.clone() };
    assert!(full.factor(0.0) >= MIN_W);
    // Pressing harder draws wider; with pressure off, one width.
    let mut track = PenTrack::new(0.0);
    let drawn = track.feed(&[pressed(0.0, 0.0, 0.1), pressed(4.0, 0.0, 0.9), pressed(8.0, 0.0, 0.9)], 0.1, &pen, true);
    assert!(drawn[2].1 > drawn[0].1, "{drawn:?}");
    let mut track = PenTrack::new(0.0);
    let off = PenSettings { pressure: false, ..pen };
    let flat = track.feed(&[pressed(0.0, 0.0, 0.1), pressed(4.0, 0.0, 0.9)], 0.1, &off, off.varies(false));
    assert!(flat.iter().all(|d| d.1 == 1.0), "{flat:?}");
}

/// A sample without a pressure reading in the middle of a pressure stroke (Android sends some)
/// keeps the pen's last pressure: the width doesn't drop to the default at every such sample.
#[test]
fn a_sample_without_pressure_keeps_the_pens_last() {
    let pen = PenSettings::default();
    let mut track = PenTrack::new(0.0);
    let drawn = track.feed(&[pressed(0.0, 0.0, 0.9), s(4.0, 0.0), pressed(8.0, 0.0, 0.9), s(12.0, 0.0)], 0.1, &pen, true);
    let w: Vec<f64> = drawn.iter().map(|d| d.1).collect();
    assert!(w.windows(2).all(|p| (p[1] - p[0]).abs() < 1e-9), "{w:?}");
    assert!(w[0] > 1.4);
}

#[test]
fn without_pressure_speed_can_set_the_width() {
    let pen = PenSettings { simulate: true, ..PenSettings::default() };
    let mut slow = PenTrack::new(0.0);
    let slow_w = slow.feed(&(0..30).map(|i| s(i as f32 * 0.5, 0.0)).collect::<Vec<_>>(), 0.125, &pen, true);
    let mut quick = PenTrack::new(0.0);
    let quick_w = quick.feed(&(0..30).map(|i| s(i as f32 * 10.0, 0.0)).collect::<Vec<_>>(), 0.125, &pen, true);
    let last = |v: &[(Pos2, f64)]| v.last().map_or(0.0, |d| d.1);
    assert!(last(&quick_w) < last(&slow_w), "quick {} slow {}", last(&quick_w), last(&slow_w));
}

#[test]
fn prediction_reaches_ahead_of_a_moving_pen_only() {
    let pen = PenSettings::default();
    assert_eq!(pen.prediction, Prediction::Short);
    let mut track = PenTrack::new(0.0);
    track.feed(&(0..8).map(|i| s(i as f32 * 4.0, 10.0)).collect::<Vec<_>>(), 8.0 / 240.0, &pen, false);
    let ahead = track.ahead(&pen);
    let last = ahead.last().copied().unwrap_or(Pos2::ZERO);
    assert!(last.x > 28.0 && (last.y - 10.0).abs() < 1e-3, "ahead along the motion: {ahead:?}");
    assert!(last.x - 28.0 <= MAX_AHEAD + 1e-3);
    // A pen at rest, or prediction off: nothing ahead.
    let mut still = PenTrack::new(0.0);
    still.feed(&(0..8).map(|_| s(5.0, 5.0)).collect::<Vec<_>>(), 8.0 / 240.0, &pen, false);
    assert!(still.ahead(&pen).is_empty());
    assert!(track.ahead(&PenSettings { prediction: Prediction::Off, ..pen }).is_empty());
}

#[test]
fn a_saved_stroke_keeps_the_points_where_its_width_changes() {
    let pen = PenSettings::default();
    // A straight line whose width swells in the middle: the line alone would need only its
    // ends, but the swell's points stay, or its edge would move.
    let pts: Vec<[f64; 2]> = (0..21).map(|i| [f64::from(i), 0.0]).collect();
    let widths: Vec<f64> = (0..21).map(|i| if (8..13).contains(&i) { 1.6 } else { 1.0 }).collect();
    let (kept, w) = finish(&pts, &widths, &pen, true, 2.0, 8000);
    let w = w.unwrap_or_default();
    assert_eq!(kept.len(), w.len());
    assert!(kept.len() > 2 && w.contains(&1.6), "{kept:?} {w:?}");
    // One width all along: a plain drawing.
    let (_, none) = finish(&pts, &[1.0; 21], &pen, true, 2.0, 8000);
    assert_eq!(none, None);
    // The taper thins both ends.
    let taper = PenSettings { taper: true, fidelity: Fidelity::Exact, ..pen };
    let (_, tw) = finish(&pts, &[1.0; 21], &taper, true, 2.0, 8000);
    let tw = tw.unwrap_or_default();
    assert!(tw.last().is_some_and(|w| *w < 0.5) && tw.get(10).is_some_and(|w| *w > 0.99), "{tw:?}");
}

#[test]
fn settings_survive_a_round_trip_and_hostile_values_are_held() {
    let custom = PenSettings {
        smoothing: Smoothing::Light,
        pressure: false,
        highlighter_pressure: true,
        curve: PressureCurve::Firm,
        range: 0.25,
        simulate: true,
        taper: true,
        prediction: Prediction::Long,
        fidelity: Fidelity::Compact,
        snap_shapes: false,
        snap_hold: 1.2,
        low_latency: false,
    };
    assert_eq!(PenSettings::from_json(&custom.to_json()), custom);
    let hostile = json!({ "smoothing": "sideways", "range": 1e9, "snap_hold": -3, "pressure": "yes", "fidelity": 7 });
    let read = PenSettings::from_json(&hostile);
    let d = PenSettings::default();
    assert_eq!(read.smoothing, d.smoothing);
    assert_eq!(read.range, 1.0);
    assert_eq!(read.snap_hold, SNAP_HOLD_RANGE.0);
    assert_eq!(read.pressure, d.pressure);
    assert_eq!(read.fidelity, d.fidelity);
    assert_eq!(PenSettings::from_json(&json!(null)), d);
}

#[test]
fn samples_that_are_not_numbers_are_dropped() {
    let mut track = PenTrack::new(0.0);
    let drawn = track.feed(&[s(f32::NAN, 0.0), s(1.0, 1.0)], 0.1, &PenSettings::default(), true);
    assert_eq!(drawn.len(), 1);
    assert!(drawn[0].1.is_finite());
}
