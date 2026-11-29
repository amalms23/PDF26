//! The Stylus card's scribble pad: a strip to try the pen settings on before writing on a page.
//! It takes strokes exactly as a page does ([`crate::comments::PenTrack`], the same filter,
//! widths and prediction) and draws them as a page draws them, without touching any document.

use egui::{Pos2, Sense, Stroke, vec2};

use crate::comments::{PenSample, PenSettings, PenTrack, finish_stroke, paint_stroke};
use crate::theme::Tokens;

/// The most strokes the pad keeps: older ones go.
const MAX_PAD_STROKES: usize = 64;
/// The most points a stroke on the pad keeps.
const MAX_PAD_POINTS: usize = 4000;
/// The pad's pen width, in screen points.
const PAD_WIDTH: f32 = 3.0;

/// What is drawn on the pad: finished strokes (points, widths) and the one being drawn.
#[derive(Clone, Default)]
struct Pad {
    strokes: Vec<(Vec<[f64; 2]>, Vec<f64>)>,
    current: Option<(Vec<[f64; 2]>, PenTrack)>,
}

/// The pad, `height` tall across the card, drawing with `pen`. `finger`: the touch on it is a
/// finger, whose pressure readings are no pen's. Returns whether it was cleared.
pub(crate) fn stylus_pad(ui: &mut egui::Ui, t: &Tokens, pen: &PenSettings, finger: bool, height: f32) -> bool {
    let id = egui::Id::unique("pdfcraft_stylus_pad");
    let mut pad: Pad = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, t.field);
    painter.rect_stroke(rect, 6.0, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    let now = ui.input(|i| i.time);
    let mut samples: Vec<PenSample> = ui.input(|i| crate::page_pointer::samples(&i.events));
    if finger {
        for s in &mut samples {
            s.pressure = None;
        }
    }
    let inside = |p: Pos2| rect.clamp(p);
    let varies = pen.varies(false);
    if resp.drag_started()
        && let Some(o) = resp.interact_pointer_pos()
    {
        let mut track = PenTrack::new(now);
        let first = PenSample { pos: inside(o), pressure: samples.first().and_then(|s| s.pressure) };
        let w = track.feed(&[first], now, pen, varies).first().map_or(1.0, |(_, w)| *w);
        track.widths = vec![w];
        pad.current = Some((vec![[f64::from(first.pos.x), f64::from(first.pos.y)]], track));
    }
    if resp.dragged()
        && let Some((points, track)) = pad.current.as_mut()
    {
        if samples.is_empty()
            && let Some(p) = resp.interact_pointer_pos()
        {
            samples.push(PenSample { pos: p, pressure: None });
        }
        let samples: Vec<PenSample> = samples.into_iter().map(|s| PenSample { pos: inside(s.pos), ..s }).collect();
        for (at, w) in track.feed(&samples, now, pen, varies) {
            let far = points.last().is_none_or(|l| Pos2::new(l[0] as f32, l[1] as f32).distance(at) >= crate::comments::MIN_PEN_STEP);
            if far && points.len() < MAX_PAD_POINTS {
                points.push([f64::from(at.x), f64::from(at.y)]);
                track.widths.push(w);
            }
        }
        track.predicted = track.ahead(pen).into_iter().map(inside).map(|q| [f64::from(q.x), f64::from(q.y)]).collect();
    }
    if resp.drag_stopped()
        && let Some((points, track)) = pad.current.take()
    {
        let (points, widths) = finish_stroke(&points, &track.widths, pen, varies, f64::from(PAD_WIDTH) / 2.0, MAX_PAD_POINTS);
        if !points.is_empty() {
            pad.strokes.push((points, widths.unwrap_or_default()));
        }
        if pad.strokes.len() > MAX_PAD_STROKES {
            pad.strokes.remove(0);
        }
    }
    let ink = Stroke::new(PAD_WIDTH, t.text);
    let flat = |p: [f64; 2]| Pos2::new(p[0] as f32, p[1] as f32);
    for (points, widths) in &pad.strokes {
        paint_stroke(&painter, &flat, points, widths, &[], ink);
    }
    if let Some((points, track)) = &pad.current {
        let widths: &[f64] = if varies { &track.widths } else { &[] };
        paint_stroke(&painter, &flat, points, widths, &track.predicted, ink);
    }
    if pad.strokes.is_empty() && pad.current.is_none() {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, tl!("Write here to try the settings"), crate::theme::regular(12.0), t.text_muted);
    }
    let cleared = ui.add(egui::Button::new(tl!("Clear the pad"))).clicked();
    if cleared {
        pad = Pad::default();
    }
    ui.data_mut(|d| d.insert_temp(id, pad));
    cleared
}
