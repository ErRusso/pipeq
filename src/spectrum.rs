//! Spectrum analysis for the live display: a radix-2 FFT, log-spaced bands and
//! smoothing. Pure code; the PipeWire capture lives in `audio.rs`.

use crate::graph::{MAX_FREQ, MIN_FREQ};
use std::f32::consts::PI;

pub const FFT_SIZE: usize = 4096;
/// Bands in a frame, spaced evenly on a log frequency axis.
pub const BANDS: usize = 120;
/// Level of silence, in dB below full scale.
pub const FLOOR_DB: f32 = -100.0;
/// Frames per second sent to the window.
pub const FPS: u32 = 30;

/// Lower edge of band `i`; `i == BANDS` gives the upper edge of the last one.
fn edge(i: f64) -> f64 {
    MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf(i / BANDS as f64)
}

/// Centre frequency of a band, for placing it on the graph.
pub fn band_freq(i: usize) -> f64 {
    edge(i as f64 + 0.5)
}

/// In-place FFT. Both slices must have the same power-of-two length.
pub fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let step = -2.0 * PI / len as f32;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (step * k as f32).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - tr, im[a] - ti);
                (re[a], im[a]) = (re[a] + tr, im[a] + ti);
            }
        }
        len *= 2;
    }
}

/// Groups bin powers (full scale sine = 1.0) into log bands, in dB. A tone
/// reads about its own level; broadband noise reads higher in wide bands.
pub fn bands(power: &[f32], rate: f32) -> [f32; BANDS] {
    let per_hz = FFT_SIZE as f64 / f64::from(rate);
    let at = |k: usize| power.get(k).copied().unwrap_or(0.0);
    std::array::from_fn(|i| {
        let (lo, hi) = (edge(i as f64) * per_hz, edge(i as f64 + 1.0) * per_hz);
        let p = if hi - lo < 1.0 {
            // Narrower than a bin (low end): interpolate between the neighbours.
            let x = ((lo + hi) / 2.0 - 0.5).max(0.0);
            let (k, t) = (x.floor() as usize, x.fract() as f32);
            at(k) * (1.0 - t) + at(k + 1) * t
        } else {
            let (first, last) = (
                (lo - 0.5).ceil().max(0.0) as usize,
                (hi - 0.5).floor() as usize,
            );
            // Energy in the band, like a fractional-octave analyzer; a Hann
            // window spreads one tone over 1.5 bins' worth of power.
            (first..=last).map(at).sum::<f32>() / 1.5
        };
        (10.0 * (p + 1e-12).log10()).max(FLOOR_DB)
    })
}

/// Collects samples and turns them into smoothed band levels.
pub struct Analyzer {
    ring: Vec<f32>,
    write: usize,
    filled: usize,
    since: usize,
    window: Vec<f32>,
    gain: f32,
    levels: [f32; BANDS],
}

impl Default for Analyzer {
    fn default() -> Self {
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        // A full scale sine then reads 1.0 (0 dB) in its bin.
        let gain = 2.0 / window.iter().sum::<f32>();
        Self {
            ring: vec![0.0; FFT_SIZE],
            write: 0,
            filled: 0,
            since: 0,
            window,
            gain,
            levels: [FLOOR_DB; BANDS],
        }
    }
}

impl Analyzer {
    /// Adds interleaved samples. Returns a frame about `FPS` times a second.
    pub fn push(&mut self, samples: &[f32], channels: usize, rate: u32) -> Option<[f32; BANDS]> {
        let channels = channels.max(1);
        for frame in samples.chunks_exact(channels) {
            self.ring[self.write] = frame.iter().sum::<f32>() / channels as f32;
            self.write = (self.write + 1) % FFT_SIZE;
            self.filled = (self.filled + 1).min(FFT_SIZE);
            self.since += 1;
        }
        if self.filled < FFT_SIZE || self.since < (rate / FPS).max(1) as usize {
            return None;
        }
        self.since = 0;
        Some(self.analyze(rate as f32))
    }

    fn analyze(&mut self, rate: f32) -> [f32; BANDS] {
        let mut re: Vec<f32> = (0..FFT_SIZE)
            .map(|i| self.ring[(self.write + i) % FFT_SIZE] * self.window[i])
            .collect();
        let mut im = vec![0.0; FFT_SIZE];
        fft(&mut re, &mut im);
        let power: Vec<f32> = (0..FFT_SIZE / 2)
            .map(|k| (re[k] * re[k] + im[k] * im[k]) * self.gain * self.gain)
            .collect();
        for (level, new) in self.levels.iter_mut().zip(bands(&power, rate)) {
            // Rise fast, fall slowly, so peaks are readable.
            let speed = if new > *level { 0.6 } else { 0.15 };
            *level += (new - *level) * speed;
        }
        self.levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48000;

    fn sine(freq: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * PI * freq * i as f32 / RATE as f32).sin())
            .collect()
    }

    #[test]
    fn fft_matches_a_plain_dft() {
        let x: Vec<f32> = (0..16).map(|i| ((i * 7) % 5) as f32 - 2.0).collect();
        let (mut re, mut im) = (x.clone(), vec![0.0; 16]);
        fft(&mut re, &mut im);
        for k in 0..16 {
            let (mut r, mut m) = (0.0, 0.0);
            for (i, v) in x.iter().enumerate() {
                let a = -2.0 * PI * (k * i) as f32 / 16.0;
                r += v * a.cos();
                m += v * a.sin();
            }
            assert!(
                (re[k] - r).abs() < 1e-3 && (im[k] - m).abs() < 1e-3,
                "bin {k}"
            );
        }
    }

    #[test]
    fn full_scale_sine_reads_zero_db_in_the_right_band() {
        let mut a = Analyzer::default();
        // A frequency that sits exactly on a bin.
        let freq = 128.0 * RATE as f32 / FFT_SIZE as f32;
        let mut frame = None;
        for _ in 0..40 {
            frame = a.push(&sine(freq, 2048), 1, RATE).or(frame);
        }
        let frame = frame.unwrap();
        let (peak, level) = frame
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        assert!((band_freq(peak) / f64::from(freq) - 1.0).abs() < 0.06);
        assert!(level.abs() < 1.5, "peak {level} dB");
        // Far from the tone it is quiet.
        assert!(frame[0] < -60.0 && frame[BANDS - 1] < -60.0);
    }

    #[test]
    fn silence_stays_at_the_floor() {
        let mut a = Analyzer::default();
        let frame = a.push(&vec![0.0; FFT_SIZE * 2], 2, RATE).unwrap();
        assert!(frame.iter().all(|&l| l == FLOOR_DB));
    }

    #[test]
    fn frames_arrive_at_the_frame_rate_and_mix_channels() {
        let mut a = Analyzer::default();
        a.push(&vec![0.0; FFT_SIZE * 2], 2, RATE); // fill
        let hop = (RATE / FPS) as usize;
        assert!(a.push(&vec![0.0; (hop - 10) * 2], 2, RATE).is_none());
        assert!(a.push(&[0.0; 20 * 2], 2, RATE).is_some());
    }

    #[test]
    fn bands_cover_the_axis_in_order() {
        assert!((band_freq(0) / MIN_FREQ - 1.0).abs() < 0.03);
        assert!((band_freq(BANDS - 1) / MAX_FREQ - 1.0).abs() < 0.03);
        assert!((1..BANDS).all(|i| band_freq(i) > band_freq(i - 1)));
    }

    #[test]
    fn low_bands_narrower_than_a_bin_are_interpolated() {
        // Power only in bin 5 (about 58 Hz): neighbours are filled, none panics.
        let mut power = vec![0.0; FFT_SIZE / 2];
        power[5] = 1.0;
        let b = bands(&power, RATE as f32);
        assert!(b.iter().all(|l| l.is_finite() && *l >= FLOOR_DB));
        assert!(b.iter().cloned().fold(FLOOR_DB, f32::max) > -10.0);
    }
}
