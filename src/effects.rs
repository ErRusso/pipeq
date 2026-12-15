//! Microphone effects: RNNoise ahead of the EQ bands, LSP's LV2 dynamics after.
//!
//! PipeWire has no compressor of its own. A graph naming a plugin that is not
//! installed fails to load as a whole, taking the EQ with it, so the effects are
//! left out when LSP is missing.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::OnceLock;

const LSP: &str = "http://lsp-plug.in/plugins/lv2";

/// Removes steady noise (hiss, fans, hum), also while speaking.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Denoise {
    /// Below this chance of speech the output is muted, %.
    pub vad: f64,
}

impl Default for Denoise {
    fn default() -> Self {
        Self { vad: 30.0 }
    }
}

impl Denoise {
    pub fn normalize(&mut self) {
        limit(&mut self.vad, 0.0, 99.0, Self::default().vad);
    }
}

/// Quietens the room between words.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gate {
    /// Level below which the gate closes, dB.
    pub threshold: f64,
    /// Gain while closed, dB.
    pub reduction: f64,
}

/// Keeps your voice at one loudness when you lean in or away.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoLevel {
    /// Loudness to aim for, LUFS.
    pub target: f64,
    /// Most gain it may add, dB.
    pub max_gain: f64,
}

/// Evens out loud and quiet speech.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compressor {
    pub threshold: f64,
    pub ratio: f64,
    pub makeup: f64,
}

/// Tames harsh "s" sounds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeEsser {
    pub threshold: f64,
    /// Where the sibilance is, Hz.
    pub freq: f64,
}

/// Keeps peaks from clipping.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limiter {
    pub ceiling: f64,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            threshold: -42.0,
            reduction: -12.0,
        }
    }
}

impl Default for AutoLevel {
    fn default() -> Self {
        Self {
            target: -23.0,
            max_gain: 18.0,
        }
    }
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            threshold: -26.0,
            ratio: 3.0,
            makeup: 4.0,
        }
    }
}

impl Default for DeEsser {
    fn default() -> Self {
        Self {
            threshold: -30.0,
            freq: 6500.0,
        }
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self { ceiling: -1.5 }
    }
}

fn limit(v: &mut f64, min: f64, max: f64, fallback: f64) {
    *v = if v.is_finite() { *v } else { fallback }.clamp(min, max);
}

impl Gate {
    pub fn normalize(&mut self) {
        let d = Self::default();
        limit(&mut self.threshold, -80.0, 0.0, d.threshold);
        limit(&mut self.reduction, -60.0, 0.0, d.reduction);
    }
}

impl AutoLevel {
    pub fn normalize(&mut self) {
        let d = Self::default();
        limit(&mut self.target, -40.0, -10.0, d.target);
        limit(&mut self.max_gain, 0.0, 36.0, d.max_gain);
    }
}

impl Compressor {
    pub fn normalize(&mut self) {
        let d = Self::default();
        limit(&mut self.threshold, -60.0, 0.0, d.threshold);
        limit(&mut self.ratio, 1.0, 20.0, d.ratio);
        limit(&mut self.makeup, 0.0, 24.0, d.makeup);
    }
}

impl DeEsser {
    pub fn normalize(&mut self) {
        let d = Self::default();
        limit(&mut self.threshold, -60.0, 0.0, d.threshold);
        limit(&mut self.freq, 2000.0, 10000.0, d.freq);
    }
}

impl Limiter {
    pub fn normalize(&mut self) {
        limit(&mut self.ceiling, -24.0, 0.0, Self::default().ceiling);
    }
}

/// Which plugin sets are installed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Plugins {
    pub lsp: bool,
    pub rnnoise: bool,
}

impl Plugins {
    pub fn installed() -> Self {
        Self {
            lsp: available(),
            rnnoise: denoise_available(),
        }
    }
}

/// RNNoise as a graph stage. It works on the raw signal, so it goes first.
pub fn denoise_stage(d: Denoise) -> Stage {
    Stage {
        name: "denoise",
        plugin: "type = ladspa plugin = librnnoise_ladspa label = noise_suppressor_mono".into(),
        input: "Input",
        output: "Output",
        fixed: &[
            ("VAD Grace Period (ms)", 200.0),
            ("Retroactive VAD Grace (ms)", 20.0),
        ],
        controls: vec![("VAD Threshold (%)", d.vad as f32)],
    }
}

/// One plugin instance in the graph.
pub struct Stage {
    pub name: &'static str,
    /// The node's type and plugin, as written in the graph.
    pub plugin: String,
    /// Names of its audio ports.
    pub input: &'static str,
    pub output: &'static str,
    /// Fixed port values, set only when the graph is loaded.
    pub fixed: &'static [(&'static str, f32)],
    /// Port values the user can change.
    pub controls: Vec<(&'static str, f32)>,
}

fn linear(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

fn stage(
    name: &'static str,
    plugin: &str,
    fixed: &'static [(&'static str, f32)],
    controls: Vec<(&'static str, f32)>,
) -> Stage {
    Stage {
        name,
        plugin: format!("type = lv2 plugin = \"{LSP}/{plugin}\""),
        input: "in",
        output: "out",
        fixed,
        controls,
    }
}

/// The enabled effects, in processing order.
pub fn stages(
    gate: Option<Gate>,
    autolevel: Option<AutoLevel>,
    compressor: Option<Compressor>,
    deesser: Option<DeEsser>,
    limiter: Option<Limiter>,
) -> Vec<Stage> {
    let gate = gate.map(|g| {
        stage(
            "gate",
            "gate_mono",
            &[("at", 5.0), ("rt", 250.0), ("hold", 150.0)],
            vec![("gt", linear(g.threshold)), ("gr", linear(g.reduction))],
        )
    });
    // After the gate, so the room between words is not lifted. `max_on` caps the lift.
    let autolevel = autolevel.map(|a| {
        stage(
            "level",
            "autogain_mono",
            &[("max_on", 1.0), ("silence", -60.0)],
            vec![("level", a.target as f32), ("max_amp", a.max_gain as f32)],
        )
    });
    let compressor = compressor.map(|c| {
        stage(
            "comp",
            "compressor_mono",
            &[("at", 10.0), ("rt", 150.0)],
            vec![
                ("al", linear(c.threshold)),
                ("cr", c.ratio as f32),
                ("mk", linear(c.makeup)),
            ],
        )
    });
    let deesser = deesser.map(|d| {
        stage(
            "deess",
            "deesser_mono",
            &[("ratio", 3.0)],
            vec![("thresh", linear(d.threshold)), ("pk1_f", d.freq as f32)],
        )
    });
    // `boost` would raise everything up to the ceiling; `alr` rides the level.
    let limiter = limiter.map(|l| {
        stage(
            "limit",
            "limiter_mono",
            &[("boost", 0.0), ("alr", 0.0)],
            vec![("th", linear(l.ceiling))],
        )
    });
    [gate, autolevel, compressor, deesser, limiter]
        .into_iter()
        .flatten()
        .collect()
}

/// Whether the RNNoise LADSPA plugin is installed.
pub fn denoise_available() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        search_path("LADSPA_PATH", "ladspa")
            .iter()
            .any(|d| d.join("librnnoise_ladspa.so").is_file())
    })
}

/// Where plugins of one standard are looked for.
fn search_path(variable: &str, name: &str) -> Vec<PathBuf> {
    match std::env::var_os(variable) {
        Some(path) => std::env::split_paths(&path).collect(),
        None => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(format!(".{name}")))
            .into_iter()
            .chain(
                ["/usr/local/lib", "/usr/lib", "/usr/lib64"].map(|d| PathBuf::from(d).join(name)),
            )
            .collect(),
    }
}

/// Whether the LSP plugins are installed.
pub fn available() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        search_path("LV2_PATH", "lv2")
            .iter()
            .any(|d| d.join("lsp-plugins.lv2/compressor_mono.ttl").is_file())
    })
}
