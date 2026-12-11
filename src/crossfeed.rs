//! Headphone crossfeed, in the style of bs2b: each ear also hears the other
//! channel, quieter, duller and a little later, as with speakers.
//!
//! Built from PipeWire builtins only (`bq_lowpass`, `delay`, `mixer`). It needs
//! both channels in one graph, so the EQ is built once per channel beside it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crossfeed {
    /// How far the crossed sound is below the direct sound, dB.
    pub level: f64,
    /// The crossed sound has no treble above this, Hz.
    pub cutoff: f64,
}

impl Default for Crossfeed {
    fn default() -> Self {
        Self {
            level: 4.5,
            cutoff: 700.0,
        }
    }
}

/// Time the crossed sound takes to reach the far ear, s.
const DELAY: f64 = 0.0003;

fn limit(v: &mut f64, min: f64, max: f64, fallback: f64) {
    *v = if v.is_finite() { *v } else { fallback }.clamp(min, max);
}

impl Crossfeed {
    pub fn normalize(&mut self) {
        let d = Self::default();
        limit(&mut self.level, 1.0, 15.0, d.level);
        limit(&mut self.cutoff, 300.0, 2000.0, d.cutoff);
    }

    /// Mixer gains `(direct, crossed)`. The direct sound is lowered by the
    /// most the sum can gain, so the mix cannot clip.
    fn gains(self) -> (f64, f64) {
        let cross = 10f64.powf(-self.level / 20.0);
        (1.0 / (1.0 + cross), cross / (1.0 + cross))
    }
}

/// The nodes and links that add the crossfeed to a stereo graph.
pub struct Nodes {
    pub nodes: String,
    pub links: String,
    /// Filter types, as in `Graph::shape`.
    pub shape: Vec<&'static str>,
    pub controls: Vec<(String, f32)>,
    /// Output ports of the left and right mix.
    pub outputs: [&'static str; 2],
}

/// `left` and `right` are the ports (`node:port`) that feed the effect.
/// Each side mixes its own channel with `lowpass -> delay` of the other.
pub fn nodes(cf: Crossfeed, left: &str, right: &str) -> Nodes {
    let (direct, cross) = cf.gains();
    let mut out = Nodes {
        nodes: String::new(),
        links: String::new(),
        shape: Vec::new(),
        controls: Vec::new(),
        outputs: ["cf_mix_l:Out", "cf_mix_r:Out"],
    };
    for (side, own, other) in [("l", left, right), ("r", right, left)] {
        out.nodes.push_str(&format!(
            "{{ type = builtin name = cf_lp_{side} label = bq_lowpass control = {{ Freq = {:.3} Q = 0.707 }} }} \
             {{ type = builtin name = cf_dl_{side} label = delay config = {{ max-delay = 0.01 }} control = {{ \"Delay (s)\" = {DELAY} }} }} \
             {{ type = builtin name = cf_mix_{side} label = mixer control = {{ \"Gain 1\" = {direct:.6} \"Gain 2\" = {cross:.6} }} }} ",
            cf.cutoff
        ));
        out.links.push_str(&format!(
            "{{ output = \"{other}\" input = \"cf_lp_{side}:In\" }} \
             {{ output = \"cf_lp_{side}:Out\" input = \"cf_dl_{side}:In\" }} \
             {{ output = \"cf_dl_{side}:Out\" input = \"cf_mix_{side}:In 2\" }} \
             {{ output = \"{own}\" input = \"cf_mix_{side}:In 1\" }} "
        ));
        out.shape.extend(["cf_lowpass", "cf_delay", "cf_mixer"]);
        out.controls.extend([
            (format!("cf_lp_{side}:Freq"), cf.cutoff as f32),
            (format!("cf_mix_{side}:Gain 1"), direct as f32),
            (format!("cf_mix_{side}:Gain 2"), cross as f32),
        ]);
    }
    out
}
