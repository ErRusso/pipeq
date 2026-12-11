//! Drawing of the response graph and the mapping between pixels and values.

use crate::config::{Band, Kind};
use crate::curve::response;
use crate::spectrum::band_freq;
use gtk::cairo::{Context, FontSlant, FontWeight};

pub const MIN_FREQ: f64 = 20.0;
pub const MAX_FREQ: f64 = 20000.0;
pub const RANGE_DB: f64 = 18.0;
pub const HANDLE_RADIUS: f64 = 10.0;

const LEFT: f64 = 34.0;
const RIGHT: f64 = 14.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 22.0;
const ACCENT: (f64, f64, f64) = (0.21, 0.52, 0.89);

#[derive(Clone, Copy)]
pub struct Area {
    pub width: f64,
    pub height: f64,
}

impl Area {
    fn plot_width(self) -> f64 {
        (self.width - LEFT - RIGHT).max(1.0)
    }
    fn plot_height(self) -> f64 {
        (self.height - TOP - BOTTOM).max(1.0)
    }
    pub fn x(self, freq: f64) -> f64 {
        LEFT + (freq / MIN_FREQ).ln() / (MAX_FREQ / MIN_FREQ).ln() * self.plot_width()
    }
    pub fn y(self, db: f64) -> f64 {
        TOP + (RANGE_DB - db) / (2.0 * RANGE_DB) * self.plot_height()
    }
    pub fn freq(self, x: f64) -> f64 {
        let t = ((x - LEFT) / self.plot_width()).clamp(0.0, 1.0);
        MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf(t)
    }
    pub fn db(self, y: f64) -> f64 {
        (RANGE_DB - (y - TOP) / self.plot_height() * 2.0 * RANGE_DB).clamp(-RANGE_DB, RANGE_DB)
    }

    /// Where a band's handle sits. Pass filters have no gain, so stay at 0 dB.
    pub fn handle(self, band: &Band) -> (f64, f64) {
        let gain = if has_gain(band.kind) {
            band.gain.clamp(-RANGE_DB, RANGE_DB)
        } else {
            0.0
        };
        (self.x(band.freq.clamp(MIN_FREQ, MAX_FREQ)), self.y(gain))
    }

    /// The topmost handle under the pointer.
    pub fn hit(self, bands: &[Band], x: f64, y: f64) -> Option<usize> {
        let distance = |b: &Band| {
            let (hx, hy) = self.handle(b);
            (hx - x).hypot(hy - y)
        };
        bands
            .iter()
            .enumerate()
            .rev()
            .map(|(i, b)| (i, distance(b)))
            .filter(|(_, d)| *d <= HANDLE_RADIUS * 1.6)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }
}

pub fn has_gain(kind: Kind) -> bool {
    !matches!(kind, Kind::LowPass | Kind::HighPass)
}

pub struct View<'a> {
    pub bands: &'a [Band],
    /// Bass boost and loudness filters: drawn in the total, with no handle.
    pub tone: &'a [Band],
    /// Highlighted band (hovered or dragged).
    pub active: Option<usize>,
    /// The profile is applied; drawn grey otherwise.
    pub on: bool,
    /// Theme text colour, so light and dark both work.
    pub ink: (f64, f64, f64),
    /// Live spectrum drawn behind the curves, when the analyzer is on.
    pub spectrum: Option<Spectrum<'a>>,
}

pub struct Spectrum<'a> {
    /// Band levels in dB below full scale, see `spectrum::band_freq`.
    pub levels: &'a [f32],
    /// What the levels are, drawn in the corner of the plot.
    pub label: &'a str,
    /// The preamp in dB, when the bands should be added to the levels to
    /// estimate the sound after the EQ (only for signals tapped before it).
    pub estimate: Option<f64>,
}

/// Levels from `SPECTRUM_TOP_DB` down to `SPECTRUM_TOP_DB - SPECTRUM_RANGE_DB`
/// fill the plot height.
const SPECTRUM_TOP_DB: f64 = -10.0;
const SPECTRUM_RANGE_DB: f64 = 80.0;

fn draw_spectrum(cr: &Context, area: Area, view: &View, spectrum: &Spectrum) {
    let (ir, ig, ib) = view.ink;
    let bottom = TOP + area.plot_height();
    let y_of = |db: f64| {
        let t = (db - SPECTRUM_TOP_DB + SPECTRUM_RANGE_DB) / SPECTRUM_RANGE_DB;
        bottom - t.clamp(0.0, 1.2) * area.plot_height()
    };
    let points = |shift: &dyn Fn(f64) -> f64| -> Vec<(f64, f64)> {
        spectrum
            .levels
            .iter()
            .enumerate()
            .map(|(i, &l)| {
                let f = band_freq(i);
                (area.x(f), y_of(f64::from(l) + shift(f)))
            })
            .collect()
    };
    let trace = |pts: &[(f64, f64)]| {
        for (i, &(x, y)) in pts.iter().enumerate() {
            if i == 0 {
                cr.move_to(x, y);
            } else {
                cr.line_to(x, y);
            }
        }
    };
    let pts = points(&|_| 0.0);
    if let (Some(first), Some(last)) = (pts.first(), pts.last()) {
        trace(&pts);
        cr.line_to(last.0, bottom);
        cr.line_to(first.0, bottom);
        cr.close_path();
        cr.set_source_rgba(ir, ig, ib, 0.12);
        let _ = cr.fill();
        trace(&pts);
        cr.set_source_rgba(ir, ig, ib, 0.35);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    }
    if let (Some(preamp), true) = (spectrum.estimate, view.on) {
        let est = points(&|f| view.bands.iter().map(|b| response(b, f)).sum::<f64>() + preamp);
        trace(&est);
        let (r, g, b) = ACCENT;
        cr.set_source_rgba(r, g, b, 0.8);
        cr.set_line_width(1.2);
        cr.set_dash(&[3.0, 3.0], 0.0);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
    }
    cr.set_source_rgba(ir, ig, ib, 0.6);
    cr.select_font_face("sans-serif", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    text(cr, LEFT + 8.0, TOP + 14.0, 0.0, spectrum.label);
}

fn text(cr: &Context, x: f64, y: f64, align: f64, label: &str) {
    let width = cr.text_extents(label).map_or(0.0, |e| e.x_advance());
    cr.move_to(x - width * align, y);
    let _ = cr.show_text(label);
}

fn trace(cr: &Context, area: Area, gain: impl Fn(f64) -> f64) {
    let mut x = LEFT;
    while x <= area.width - RIGHT {
        // Let steep filters run off the plot; the clip hides them.
        let y = area.y(gain(area.freq(x)).max(-2.0 * RANGE_DB));
        if x == LEFT {
            cr.move_to(x, y);
        } else {
            cr.line_to(x, y);
        }
        x += 2.0;
    }
}

pub fn draw(cr: &Context, area: Area, view: &View) {
    let (ir, ig, ib) = view.ink;
    let ink = |alpha: f64| cr.set_source_rgba(ir, ig, ib, alpha);
    let line = |alpha: f64| {
        let (r, g, b) = if view.on { ACCENT } else { view.ink };
        cr.set_source_rgba(r, g, b, if view.on { alpha } else { alpha * 0.45 });
    };
    cr.select_font_face("sans-serif", FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(10.5);
    cr.set_line_width(1.0);

    for db in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        let y = area.y(db).floor() + 0.5;
        ink(if db == 0.0 { 0.35 } else { 0.10 });
        cr.move_to(LEFT, y);
        cr.line_to(area.width - RIGHT, y);
        let _ = cr.stroke();
        ink(0.6);
        let label = if db > 0.0 {
            format!("+{db}")
        } else {
            format!("{db}")
        };
        text(cr, LEFT - 6.0, y + 4.0, 1.0, &label);
    }
    let marks = [
        (20.0, "20"),
        (50.0, "50"),
        (100.0, "100"),
        (200.0, "200"),
        (500.0, "500"),
        (1000.0, "1k"),
        (2000.0, "2k"),
        (5000.0, "5k"),
        (10000.0, "10k"),
        (20000.0, "20k"),
    ];
    for (freq, label) in marks {
        let x = area.x(freq).floor() + 0.5;
        ink(0.10);
        cr.move_to(x, TOP);
        cr.line_to(x, area.height - BOTTOM);
        let _ = cr.stroke();
        ink(0.6);
        text(cr, x, area.height - 7.0, 0.5, label);
    }

    let _ = cr.save();
    cr.rectangle(LEFT, TOP, area.plot_width(), area.plot_height());
    cr.clip();

    if let Some(spectrum) = &view.spectrum {
        draw_spectrum(cr, area, view, spectrum);
    }

    // The band being edited, on its own.
    if let Some(band) = view.active.and_then(|i| view.bands.get(i)) {
        trace(cr, area, |f| response(band, f));
        line(0.8);
        cr.set_dash(&[4.0, 4.0], 0.0);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
    }

    // All bands together, shaded towards 0 dB.
    let total = |f: f64| {
        view.bands
            .iter()
            .chain(view.tone)
            .map(|b| response(b, f))
            .sum::<f64>()
    };
    trace(cr, area, total);
    cr.line_to(area.width - RIGHT, area.y(0.0));
    cr.line_to(LEFT, area.y(0.0));
    cr.close_path();
    line(0.18);
    let _ = cr.fill();
    trace(cr, area, total);
    line(1.0);
    cr.set_line_width(2.5);
    let _ = cr.stroke();
    let _ = cr.restore();

    cr.set_font_size(11.0);
    cr.select_font_face("sans-serif", FontSlant::Normal, FontWeight::Bold);
    for (i, band) in view.bands.iter().enumerate() {
        let (x, y) = area.handle(band);
        let radius = if view.active == Some(i) {
            HANDLE_RADIUS + 2.0
        } else {
            HANDLE_RADIUS
        };
        cr.new_path();
        cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
        let (r, g, b) = if view.on { ACCENT } else { (0.5, 0.5, 0.5) };
        cr.set_source_rgb(r, g, b);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.set_line_width(1.5);
        let _ = cr.stroke();
        text(cr, x, y + 4.0, 0.5, &(i + 1).to_string());
    }

    // Values of the band under the pointer, kept inside the plot.
    if let Some(band) = view.active.and_then(|i| view.bands.get(i)) {
        let (x, y) = area.handle(band);
        let label = if has_gain(band.kind) {
            format!(
                "{:.0} Hz  ·  {:+.1} dB  ·  Q {:.2}",
                band.freq, band.gain, band.q
            )
        } else {
            format!("{:.0} Hz  ·  Q {:.2}", band.freq, band.q)
        };
        let width = cr.text_extents(&label).map_or(0.0, |e| e.x_advance()) + 16.0;
        let left = (x - width / 2.0).clamp(LEFT, (area.width - RIGHT - width).max(LEFT));
        let above = y - HANDLE_RADIUS - 28.0;
        let top = if above > 0.0 {
            above
        } else {
            y + HANDLE_RADIUS + 8.0
        };
        cr.rectangle(left, top, width, 20.0);
        cr.set_source_rgba(0.1, 0.1, 0.1, 0.9);
        let _ = cr.fill();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        text(cr, left + 8.0, top + 14.0, 0.0, &label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = Area {
        width: 700.0,
        height: 300.0,
    };

    #[test]
    fn pixels_round_trip() {
        assert!((AREA.freq(AREA.x(1000.0)) - 1000.0).abs() < 0.01);
        assert!((AREA.db(AREA.y(-4.5)) + 4.5).abs() < 0.01);
        assert!((AREA.freq(-50.0) - MIN_FREQ).abs() < 1e-9);
        assert_eq!(AREA.db(-999.0), RANGE_DB);
    }

    #[test]
    fn hit_picks_the_handle_under_the_pointer() {
        let bands = [
            Band {
                freq: 100.0,
                ..Default::default()
            },
            Band::default(),
        ];
        let (x, y) = AREA.handle(&bands[1]);
        assert_eq!(AREA.hit(&bands, x + 3.0, y), Some(1));
        assert_eq!(AREA.hit(&bands, x, y + 60.0), None);
    }
}
