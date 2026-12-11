//! Frequency response of a profile, using the same biquad formulas as
//! PipeWire's builtin filters so the graph shows what is heard.

use crate::config::{Band, Kind};
use std::f64::consts::PI;

const RATE: f64 = 48000.0;

/// Gain in dB that one band applies at `freq`.
pub fn response(band: &Band, freq: f64) -> f64 {
    let w0 = 2.0 * PI * (band.freq / RATE).min(0.499);
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * band.q);
    let a = 10f64.powf(band.gain / 40.0);
    let k = 2.0 * a.sqrt() * alpha;
    let (b, den) = match band.kind {
        Kind::Peak => (
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        ),
        Kind::LowShelf => (
            [
                a * ((a + 1.0) - (a - 1.0) * cos + k),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - k),
            ],
            [
                (a + 1.0) + (a - 1.0) * cos + k,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - k,
            ],
        ),
        Kind::HighShelf => (
            [
                a * ((a + 1.0) + (a - 1.0) * cos + k),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - k),
            ],
            [
                (a + 1.0) - (a - 1.0) * cos + k,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - k,
            ],
        ),
        Kind::LowPass => (
            [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        ),
        Kind::HighPass => (
            [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        ),
    };
    let w = 2.0 * PI * freq / RATE;
    let power = |c: [f64; 3]| {
        let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
        let im = c[1] * w.sin() + c[2] * (2.0 * w).sin();
        re * re + im * im
    };
    10.0 * (power(b) / power(den)).max(1e-12).log10()
}

/// Total gain in dB of a profile's bands and tone filters at `freq`.
#[cfg(test)]
pub fn total(profile: &crate::config::Profile, freq: f64) -> f64 {
    let bands = profile.bands.iter().map(|b| response(b, freq));
    let tone = profile.tone().into_iter().map(|(_, b)| response(&b, freq));
    bands.chain(tone).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band(kind: Kind, gain: f64) -> Band {
        Band {
            kind,
            freq: 1000.0,
            gain,
            q: 0.707,
        }
    }

    #[test]
    fn matches_the_filter_shapes() {
        assert!((response(&band(Kind::Peak, 6.0), 1000.0) - 6.0).abs() < 0.01);
        assert!((response(&band(Kind::LowShelf, 6.0), 20.0) - 6.0).abs() < 0.1);
        assert!(response(&band(Kind::LowShelf, 6.0), 20000.0).abs() < 0.1);
        assert!((response(&band(Kind::HighShelf, -6.0), 20000.0) + 6.0).abs() < 0.1);
        assert!(response(&band(Kind::LowPass, 0.0), 10000.0) < -30.0);
        assert!(response(&band(Kind::HighPass, 0.0), 50.0) < -30.0);
    }

    #[test]
    fn tone_filters_show_in_the_total() {
        use crate::config::Profile;
        let mut p = Profile::default();
        assert!(total(&p, 30.0).abs() < 1e-9);
        p.bass_boost = Some(6.0);
        assert!((total(&p, 20.0) - 6.0).abs() < 0.3);
        assert!(total(&p, 5000.0).abs() < 0.3);
        p.bass_boost = None;
        p.loudness = Some(100.0);
        assert!(total(&p, 20.0) > 7.0);
        assert!(total(&p, 20000.0) > 4.0);
        assert!(total(&p, 1000.0).abs() < 1.0);
        p.bands = vec![band(Kind::Peak, 3.0)];
        assert!((total(&p, 1000.0) - 3.0).abs() < 1.0);
    }
}
