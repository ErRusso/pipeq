//! EQ profiles, one per device (`node.name`), stored as TOML.

use crate::convolver::{self, Convolver};
use crate::crossfeed::{self, Crossfeed};
use crate::effects::{
    self, AutoLevel, Compressor, DeEsser, Denoise, Gate, Limiter, Plugins, Stage,
};
use crate::soundboard::Soundboard;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MAX_BANDS: usize = 10;
/// PipeWire copies each `audioconvert.filter-graph.N` value into 511 bytes
/// and loads graphs `.0` to `.6`, so a longer chain is split over several.
pub const MAX_PART: usize = 500;
pub const MAX_PARTS: usize = 7;
pub const MAX_BASS_BOOST: f64 = 12.0;

/// A loadable filter graph, with what is needed to retune it in place.
#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    /// The `filter.graph` descriptions, run one after the other. PipeWire
    /// keeps at most `MAX_PART` bytes per description and `MAX_PARTS` of them.
    pub parts: Vec<String>,
    /// Filter types in order; equal shapes differ only in `controls`.
    pub shape: Vec<String>,
    pub controls: Vec<(String, f32)>,
}

impl Graph {
    /// All descriptions in one string, for tests.
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.parts.join(" ")
    }

    pub fn fits(&self) -> bool {
        self.parts.len() <= MAX_PARTS && self.parts.iter().all(|p| p.len() <= MAX_PART)
    }
}

/// A number as short as possible: `250`, `-2.5`, `0.007943`.
fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Peak,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Peak,
        Kind::LowShelf,
        Kind::HighShelf,
        Kind::LowPass,
        Kind::HighPass,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Peak => "Peak",
            Kind::LowShelf => "Low shelf",
            Kind::HighShelf => "High shelf",
            Kind::LowPass => "Low pass",
            Kind::HighPass => "High pass",
        }
    }

    /// Name of the PipeWire builtin biquad.
    pub fn builtin(self) -> &'static str {
        match self {
            Kind::Peak => "bq_peaking",
            Kind::LowShelf => "bq_lowshelf",
            Kind::HighShelf => "bq_highshelf",
            Kind::LowPass => "bq_lowpass",
            Kind::HighPass => "bq_highpass",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub kind: Kind,
    pub freq: f64,
    #[serde(default)]
    pub gain: f64,
    pub q: f64,
}

impl Default for Band {
    fn default() -> Self {
        Self {
            kind: Kind::Peak,
            freq: 1000.0,
            gain: 0.0,
            q: 1.0,
        }
    }
}

impl Band {
    fn clamped(self) -> Self {
        Self {
            kind: self.kind,
            freq: finite(self.freq, 1000.0).clamp(10.0, 22000.0),
            gain: finite(self.gain, 0.0).clamp(-24.0, 20.0),
            q: finite(self.q, 1.0).clamp(0.1, 20.0),
        }
    }
}

fn finite(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    /// Friendly name, kept so unplugged devices stay recognisable.
    pub label: String,
    pub enabled: bool,
    pub preamp: f64,
    pub bands: Vec<Band>,
    /// Bass boost in dB and loudness strength in % (outputs); off when absent or 0.
    pub bass_boost: Option<f64>,
    pub loudness: Option<f64>,
    /// Room correction with an impulse response, off when absent.
    pub convolver: Option<Convolver>,
    /// Effects, off when absent.
    pub denoise: Option<Denoise>,
    pub gate: Option<Gate>,
    pub autolevel: Option<AutoLevel>,
    pub compressor: Option<Compressor>,
    pub deesser: Option<DeEsser>,
    pub limiter: Option<Limiter>,
    /// Output effect. Stereo only, so it replaces the microphone effects.
    pub crossfeed: Option<Crossfeed>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            label: String::new(),
            enabled: true,
            preamp: 0.0,
            bands: Vec::new(),
            bass_boost: None,
            loudness: None,
            convolver: None,
            denoise: None,
            gate: None,
            autolevel: None,
            compressor: None,
            deesser: None,
            limiter: None,
            crossfeed: None,
        }
    }
}

impl Profile {
    pub fn normalize(&mut self) {
        self.preamp = finite(self.preamp, 0.0).clamp(-24.0, 20.0);
        self.bands.truncate(MAX_BANDS);
        for (v, max) in [
            (&mut self.bass_boost, MAX_BASS_BOOST),
            (&mut self.loudness, 100.0),
        ] {
            *v = v
                .map(|x| finite(x, 0.0).clamp(0.0, max))
                .filter(|x| *x > 0.0);
        }
        for b in &mut self.bands {
            *b = b.clamped();
        }
        self.convolver.iter_mut().for_each(Convolver::normalize);
        self.denoise.iter_mut().for_each(Denoise::normalize);
        self.gate.iter_mut().for_each(Gate::normalize);
        self.autolevel.iter_mut().for_each(AutoLevel::normalize);
        self.compressor.iter_mut().for_each(Compressor::normalize);
        self.deesser.iter_mut().for_each(DeEsser::normalize);
        self.limiter.iter_mut().for_each(Limiter::normalize);
        self.crossfeed.iter_mut().for_each(Crossfeed::normalize);
    }

    /// Replaces the sound with a "studio microphone" chain: rumble and mud cut,
    /// presence and air added, noise removed, then gate, compressor, de-esser and limiter.
    pub fn studio(&mut self) {
        let band = |kind, freq, gain, q| Band {
            kind,
            freq,
            gain,
            q,
        };
        self.enabled = true;
        self.preamp = 0.0;
        self.bands = vec![
            band(Kind::HighPass, 80.0, 0.0, 0.7),
            band(Kind::Peak, 250.0, -2.5, 1.0),
            band(Kind::Peak, 600.0, -1.5, 1.4),
            band(Kind::Peak, 4500.0, 3.0, 0.9),
            band(Kind::HighShelf, 11000.0, 0.0, 0.7),
        ];
        self.denoise = Some(Denoise::default());
        self.gate = Some(Gate::default());
        self.compressor = Some(Compressor::default());
        self.deesser = Some(DeEsser::default());
        self.limiter = Some(Limiter::default());
    }

    /// The extra filters of bass boost and loudness, as named graph nodes.
    /// They are separate from the bands, so they never use up a band slot.
    /// The response graph draws the same filters, so it matches what is heard.
    pub fn tone(&self) -> Vec<(&'static str, Band)> {
        let shelf = |kind, freq, gain| Band {
            kind,
            freq,
            gain,
            q: 0.7,
        };
        let mut nodes = Vec::new();
        if let Some(db) = self.bass_boost.filter(|d| *d > 0.0) {
            nodes.push(("bass", shelf(Kind::LowShelf, 80.0, db)));
        }
        if let Some(s) = self.loudness.filter(|s| *s > 0.0) {
            // Equal-loudness style: the ear loses bass and treble at low volume.
            let s = s / 100.0;
            nodes.push(("loud_lo", shelf(Kind::LowShelf, 100.0, 8.0 * s)));
            nodes.push(("loud_hi", shelf(Kind::HighShelf, 8000.0, 5.0 * s)));
        }
        nodes
    }

    /// The `filter.graph` description PipeWire loads into the device node:
    /// a preamp (a high shelf at 0 Hz is a flat gain), noise removal, the bands,
    /// then the other effects. `plugins` says which of those can be loaded.
    pub fn graph(&self, plugins: Plugins) -> Graph {
        let mut p = self.clone();
        p.normalize();
        if let Some(cf) = p.crossfeed {
            return p.stereo_graph(cf);
        }
        let mut chain = Chain::new(p.preamp, "");
        if let Some(d) = p.denoise.filter(|_| plugins.rnnoise) {
            chain.effect(effects::denoise_stage(d));
        }
        // Only a checked file: PipeWire would reject the whole graph otherwise.
        if let Some(c) = p.convolver.as_ref().filter(|c| convolver::ready(&c.path)) {
            chain.convolver(c);
        }
        for (i, b) in p.bands.iter().enumerate() {
            chain.band(i, b);
        }
        for (name, b) in p.tone() {
            chain.node(name, &b);
        }
        if plugins.lsp {
            for s in effects::stages(p.gate, p.autolevel, p.compressor, p.deesser, p.limiter) {
                chain.effect(s);
            }
        }
        chain.finish()
    }

    /// Crossfeed needs both channels in one graph: the preamp and bands run
    /// once per channel (`pre_l`, `b0_r`, ...), then the channels are crossed.
    fn stereo_graph(&self, cf: Crossfeed) -> Graph {
        let sides = ["_l", "_r"].map(|suffix| {
            let mut chain = Chain::new(self.preamp, suffix);
            for (i, b) in self.bands.iter().enumerate() {
                chain.band(i, b);
            }
            for (name, b) in self.tone() {
                chain.node(&format!("{name}{suffix}"), &b);
            }
            chain
        });
        let port = |c: &Chain| format!("{}:{}", c.last.0, c.last.1);
        let cross = crossfeed::nodes(cf, &port(&sides[0]), &port(&sides[1]));
        let (mut nodes, mut links) = (String::new(), String::new());
        let (mut shape, mut controls) = (Vec::new(), Vec::new());
        for c in sides {
            nodes.push_str(&c.nodes);
            nodes.push(' ');
            links.push_str(&c.links);
            shape.extend(c.shape);
            controls.extend(c.controls);
        }
        shape.extend(cross.shape.iter().map(|s| s.to_string()));
        controls.extend(cross.controls);
        // The two channels are cross-linked, so this graph cannot be split.
        Graph {
            parts: vec![format!(
                "{{ nodes = [ {nodes}{} ] links = [ {links}{}] inputs = [ \"pre_l:In\" \"pre_r:In\" ] outputs = [ \"{}\" \"{}\" ] }}",
                cross.nodes, cross.links, cross.outputs[0], cross.outputs[1]
            )],
            shape,
            controls,
        }
    }
}

/// A graph being built, one node after the other.
struct Chain {
    /// Appended to node names, to tell the two channels apart.
    suffix: &'static str,
    nodes: String,
    links: String,
    /// The last node and the name of its output port.
    last: (String, &'static str),
    shape: Vec<String>,
    controls: Vec<(String, f32)>,
    /// Each node on its own, to split the chain into parts.
    items: Vec<Item>,
    /// Where in `nodes` the last item ended.
    mark: usize,
}

struct Item {
    text: String,
    name: String,
    input: String,
    output: &'static str,
}

impl Chain {
    fn new(preamp: f64, suffix: &'static str) -> Self {
        let text = format!(
            "{{ type = builtin name = pre{suffix} label = bq_highshelf control = {{ Freq = 0 Q = 1 Gain = {} }} }}",
            num(preamp)
        );
        Self {
            suffix,
            mark: text.len(),
            items: vec![Item {
                text: text.clone(),
                name: format!("pre{suffix}"),
                input: "In".into(),
                output: "Out",
            }],
            nodes: text,
            links: String::new(),
            last: (format!("pre{suffix}"), "Out"),
            shape: Vec::new(),
            controls: vec![(format!("pre{suffix}:Gain"), preamp as f32)],
        }
    }

    /// Links the node pushed since the last call to the one before it.
    fn link(&mut self, name: &str, input: &str, output: &'static str) {
        let (from, port) = &self.last;
        self.links.push_str(&format!(
            "{{ output = \"{from}:{port}\" input = \"{name}:{input}\" }} "
        ));
        self.items.push(Item {
            text: self.nodes[self.mark..].trim().to_string(),
            name: name.to_string(),
            input: input.to_string(),
            output,
        });
        self.mark = self.nodes.len();
        self.last = (name.to_string(), output);
    }

    fn band(&mut self, i: usize, b: &Band) {
        self.node(&format!("b{i}{}", self.suffix), b);
    }

    fn node(&mut self, name: &str, b: &Band) {
        self.nodes.push_str(&format!(
            " {{ type = builtin name = {name} label = {} control = {{ Freq = {} Q = {} Gain = {} }} }}",
            b.kind.builtin(),
            num(b.freq),
            num(b.q),
            num(b.gain)
        ));
        self.link(name, "In", "Out");
        self.shape.push(b.kind.builtin().to_string());
        for (control, value) in [("Freq", b.freq), ("Q", b.q), ("Gain", b.gain)] {
            self.controls
                .push((format!("{name}:{control}"), value as f32));
        }
    }

    /// The impulse response (a mono node reading `channel = 0` of the file),
    /// then its level as a flat gain, like the preamp. The file is part of the
    /// shape: it cannot change without loading the graph again.
    fn convolver(&mut self, c: &Convolver) {
        self.nodes.push_str(&format!(
            " {{ type = builtin name = conv label = convolver config = {{ filename = {} channel = 0 }} }}",
            convolver::quote(&c.path.to_string_lossy()),
        ));
        self.link("conv", "In", "Out");
        self.nodes.push_str(&format!(
            " {{ type = builtin name = cgain label = bq_highshelf control = {{ Freq = 0 Q = 1 Gain = {} }} }}",
            num(c.gain)
        ));
        self.link("cgain", "In", "Out");
        self.shape
            .push(format!("convolver:{}", c.path.to_string_lossy()));
        self.controls
            .push(("cgain:Gain".to_string(), c.gain as f32));
    }

    fn effect(&mut self, s: Stage) {
        let values: String = s
            .fixed
            .iter()
            .chain(&s.controls)
            .map(|(port, value)| format!("\"{port}\" = {} ", num(f64::from(*value))))
            .collect();
        self.nodes.push_str(&format!(
            " {{ {} name = {} control = {{ {values}}} }}",
            s.plugin, s.name
        ));
        self.link(s.name, s.input, s.output);
        self.shape.push(s.name.to_string());
        for (port, value) in s.controls {
            self.controls.push((format!("{}:{port}", s.name), value));
        }
    }

    /// Packs the nodes, in order, into parts of at most `MAX_PART` bytes.
    /// A link never crosses two parts: PipeWire runs the parts in series.
    fn finish(self) -> Graph {
        let text = |nodes: &str, links: &str| {
            if links.is_empty() {
                format!("{{ nodes = [ {nodes} ] }}")
            } else {
                format!("{{ nodes = [ {nodes} ] links = [ {links} ] }}")
            }
        };
        let (mut parts, mut nodes, mut links) = (Vec::new(), String::new(), String::new());
        let mut prev: Option<(&str, &str)> = None;
        for item in &self.items {
            let link = prev.map_or(String::new(), |(name, port)| {
                format!(
                    "{{ output = \"{name}:{port}\" input = \"{}:{}\" }}",
                    item.name, item.input
                )
            });
            let join = |a: &str, b: &str| {
                if a.is_empty() || b.is_empty() {
                    format!("{a}{b}")
                } else {
                    format!("{a} {b}")
                }
            };
            let (n, l) = (join(&nodes, &item.text), join(&links, &link));
            if !nodes.is_empty() && text(&n, &l).len() > MAX_PART {
                parts.push(text(&nodes, &links));
                (nodes, links) = (item.text.clone(), String::new());
            } else {
                (nodes, links) = (n, l);
            }
            prev = Some((&item.name, item.output));
        }
        parts.push(text(&nodes, &links));
        Graph {
            parts,
            shape: self.shape,
            controls: self.controls,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub devices: BTreeMap<String, Profile>,
    #[serde(skip_serializing_if = "Soundboard::is_default")]
    pub soundboard: Soundboard,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            devices: BTreeMap::new(),
            soundboard: Soundboard::default(),
        }
    }
}

impl Config {
    /// What each configured device should have: a graph, or `None` for flat.
    pub fn desired(&self) -> BTreeMap<String, Option<Graph>> {
        self.devices
            .iter()
            .map(|(n, p)| {
                (
                    n.clone(),
                    (self.enabled && p.enabled).then(|| p.graph(Plugins::installed())),
                )
            })
            .collect()
    }

    pub fn load(path: &Path) -> Result<Config> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(e).with_context(|| format!("could not read {}", path.display())),
        };
        let mut config: Config =
            toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))?;
        config.devices.values_mut().for_each(Profile::normalize);
        config.soundboard.normalize();
        Ok(config)
    }

    /// Atomic: a crash never leaves a half-written file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().context("config path has no parent")?;
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
}

pub fn path() -> PathBuf {
    config_home().join("pipeq/config.toml")
}

#[cfg(test)]
mod tests {
    /// Node names in the order they run, over all parts.
    fn order(g: &Graph) -> Vec<String> {
        g.text()
            .split(" name = ")
            .skip(1)
            .map(|t| t.split(' ').next().unwrap().to_string())
            .collect()
    }

    #[test]
    fn long_chains_split_into_parts_that_fit() {
        let mut p = Profile::default();
        p.studio();
        p.bands = vec![Band::default(); MAX_BANDS];
        p.bass_boost = Some(6.0);
        p.loudness = Some(50.0);
        p.autolevel = Some(AutoLevel::default());
        let g = p.graph(ALL);
        assert!(g.parts.len() > 1);
        let sizes: Vec<_> = g.parts.iter().map(String::len).collect();
        assert!(g.fits(), "{sizes:?}");
        for part in &g.parts {
            // Each link joins two nodes of the same part.
            for link in part.split("output = \"").skip(1) {
                let from = link.split(':').next().unwrap();
                let to = link
                    .split("input = \"")
                    .nth(1)
                    .unwrap()
                    .split(':')
                    .next()
                    .unwrap();
                assert!(part.contains(&format!("name = {from} ")));
                assert!(part.contains(&format!("name = {to} ")));
            }
        }
        let names = order(&g);
        assert_eq!(names.iter().filter(|n| *n == "pre").count(), 1);
        assert_eq!(names.len(), 1 + MAX_BANDS + 3 + 1 + 5);
    }

    use super::*;

    const ALL: Plugins = Plugins {
        lsp: true,
        rnnoise: true,
    };

    #[test]
    fn graph_chains_preamp_and_bands() {
        let p = Profile {
            preamp: -4.0,
            bands: vec![Band::default(), Band::default()],
            ..Default::default()
        };
        let graph = p.graph(ALL);
        let g = graph.text();
        assert!(g.contains("name = pre label = bq_highshelf") && g.contains("Gain = -4 "));
        assert_eq!(order(&graph), ["pre", "b0", "b1"]);
        assert!(g.contains("output = \"pre:Out\" input = \"b0:In\""));
        assert!(g.contains("output = \"b0:Out\" input = \"b1:In\""));
    }

    #[test]
    fn only_structural_changes_alter_the_shape() {
        let mut p = Profile {
            bands: vec![Band::default()],
            ..Default::default()
        };
        let before = p.graph(ALL);
        p.bands[0].gain = 3.0;
        assert_eq!(p.graph(ALL).shape, before.shape);
        assert!(p.graph(ALL).controls.contains(&("b0:Gain".into(), 3.0)));
        p.bands[0].kind = Kind::LowShelf;
        assert_ne!(p.graph(ALL).shape, before.shape);
    }

    fn with_ir(path: &str, gain: f64) -> Profile {
        let path = PathBuf::from(path);
        convolver::assume_ready(
            &path,
            convolver::Info {
                channels: 1,
                rate: 48000,
                frames: 100,
            },
        );
        Profile {
            bands: vec![Band::default()],
            convolver: Some(Convolver { path, gain }),
            ..Default::default()
        }
    }

    #[test]
    fn convolver_sits_between_preamp_and_bands() {
        let g = with_ir("/ir/room \"A\".wav", -3.0).graph(ALL);
        assert!(g.text().contains(
            "name = conv label = convolver config = { filename = \"/ir/room \\\"A\\\".wav\" channel = 0 }"
        ));
        assert_eq!(order(&g), ["pre", "conv", "cgain", "b0"]);
        assert!(
            g.text().contains(
                "name = cgain label = bq_highshelf control = { Freq = 0 Q = 1 Gain = -3 }"
            )
        );
        assert!(g.controls.contains(&("cgain:Gain".into(), -3.0)));
    }

    #[test]
    fn convolver_file_change_reloads_but_gain_does_not() {
        let a = with_ir("/ir/a.wav", 0.0).graph(ALL);
        let louder = with_ir("/ir/a.wav", 4.0).graph(ALL);
        let other = with_ir("/ir/b.wav", 0.0).graph(ALL);
        assert_eq!(a.shape, louder.shape);
        assert_ne!(a.text(), louder.text());
        assert_ne!(a.shape, other.shape);
        let mut off = with_ir("/ir/a.wav", 0.0);
        off.convolver = None;
        assert_ne!(a.shape, off.graph(ALL).shape);
    }

    #[test]
    fn unchecked_or_bad_file_leaves_the_convolver_out() {
        let mut p = with_ir("/ir/a.wav", 0.0);
        p.convolver.as_mut().unwrap().path = PathBuf::new();
        assert!(!p.graph(ALL).text().contains("convolver"));
        p.convolver.as_mut().unwrap().path = "/nonexistent/pipeq-test.wav".into();
        let g = p.graph(ALL);
        assert!(!g.text().contains("convolver") && g.text().contains("b0"));
    }

    #[test]
    fn convolver_table_round_trips() {
        let c: Config = toml::from_str(
            "[devices.x.convolver]\npath = \"/ir/a.wav\"\ngain = -2.5\n[devices.y]\n",
        )
        .unwrap();
        assert_eq!(c.devices["x"].convolver.as_ref().unwrap().gain, -2.5);
        assert!(c.devices["y"].convolver.is_none());
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }

    #[test]
    fn tone_nodes_are_separate_from_the_bands() {
        let mut p = Profile {
            bands: vec![Band::default()],
            ..Default::default()
        };
        let flat = p.graph(ALL);
        p.bass_boost = Some(6.0);
        p.loudness = Some(50.0);
        let g = p.graph(ALL);
        assert!(g.text().contains("name = bass label = bq_lowshelf"));
        assert!(g.text().contains("name = loud_lo label = bq_lowshelf"));
        assert!(g.text().contains("name = loud_hi label = bq_highshelf"));
        assert_eq!(order(&g), ["pre", "b0", "bass", "loud_lo", "loud_hi"]);
        assert!(g.controls.contains(&("bass:Gain".into(), 6.0)));
        assert!(g.controls.contains(&("loud_lo:Gain".into(), 4.0)));
        assert!(g.controls.contains(&("loud_hi:Gain".into(), 2.5)));
        assert!(g.shape != flat.shape);
        // Moving a slider only changes controls.
        p.bass_boost = Some(9.0);
        p.loudness = Some(80.0);
        let moved = p.graph(ALL);
        assert_eq!(moved.shape, g.shape);
        assert!(moved.controls.contains(&("bass:Gain".into(), 9.0)));
        // Zero is off, and bands are untouched.
        p.bass_boost = Some(0.0);
        p.loudness = None;
        p.normalize();
        assert_eq!(p.graph(ALL).shape, flat.shape);
        p.bands = vec![Band::default(); MAX_BANDS];
        p.bass_boost = Some(99.0);
        p.normalize();
        assert_eq!((p.bands.len(), p.bass_boost), (MAX_BANDS, Some(12.0)));
        assert_eq!(
            p.graph(ALL).text().matches("name = b").count(),
            MAX_BANDS + 1
        );
    }

    #[test]
    fn effects_follow_the_bands() {
        let mut p = Profile::default();
        p.studio();
        let g = p.graph(ALL);
        assert_eq!(
            order(&g),
            [
                "pre", "denoise", "b0", "b1", "b2", "b3", "b4", "gate", "comp", "deess", "limit"
            ]
        );
        assert!(g.fits());
        assert!(g.controls.iter().any(|c| c.0 == "comp:mk" && c.1 > 1.5));
        // Without the plugins the EQ still loads.
        assert!(!p.graph(Plugins::default()).text().contains("lv2"));
        p.gate = None;
        assert_ne!(p.graph(ALL).shape, g.shape);
    }

    #[test]
    fn crossfeed_builds_a_stereo_graph() {
        let mut p = Profile {
            preamp: -2.0,
            bands: vec![Band::default()],
            ..Default::default()
        };
        let mono = p.graph(ALL);
        assert!(!mono.text().contains("inputs"));
        p.crossfeed = Some(Crossfeed::default());
        let g = p.graph(ALL);
        // The EQ runs per channel, then each side mixes in the other one.
        assert!(g.text().contains("name = pre_l") && g.text().contains("name = b0_r"));
        assert!(g.text().contains("inputs = [ \"pre_l:In\" \"pre_r:In\" ]"));
        assert!(
            g.text()
                .contains("outputs = [ \"cf_mix_l:Out\" \"cf_mix_r:Out\" ]")
        );
        assert!(
            g.text()
                .contains("output = \"b0_r:Out\" input = \"cf_lp_l:In\"")
        );
        assert!(
            g.text()
                .contains("output = \"cf_dl_l:Out\" input = \"cf_mix_l:In 2\"")
        );
        assert!(
            g.text()
                .contains("output = \"b0_l:Out\" input = \"cf_mix_l:In 1\"")
        );
        // Every control names a node of the graph.
        for (name, _) in &g.controls {
            let node = name.split(':').next().unwrap();
            assert!(g.text().contains(&format!("name = {node} ")), "{name}");
        }
        // Mic effects need mono plugins, so they are left out.
        p.gate = Some(Gate::default());
        assert!(!p.graph(ALL).text().contains("lv2"));
    }

    #[test]
    fn crossfeed_reloads_only_when_toggled() {
        let mut p = Profile::default();
        let off = p.graph(ALL);
        p.crossfeed = Some(Crossfeed::default());
        let on = p.graph(ALL);
        assert_ne!(on.shape, off.shape);
        // Level and cutoff only retune controls.
        p.crossfeed = Some(Crossfeed {
            level: 9.0,
            cutoff: 1200.0,
        });
        let tuned = p.graph(ALL);
        assert_eq!(tuned.shape, on.shape);
        let names: Vec<_> = tuned.controls.iter().map(|c| &c.0).collect();
        assert_eq!(names, on.controls.iter().map(|c| &c.0).collect::<Vec<_>>());
        assert!(tuned.controls.contains(&("cf_lp_r:Freq".into(), 1200.0)));
        assert!(tuned.controls != on.controls);
        // Direct and crossed gain stay below unity together.
        let gain = |g: &Graph, n: &str| g.controls.iter().find(|c| c.0 == n).unwrap().1;
        assert!(gain(&on, "cf_mix_l:Gain 1") + gain(&on, "cf_mix_l:Gain 2") <= 1.0001);
        assert!(gain(&tuned, "cf_mix_l:Gain 2") < gain(&on, "cf_mix_l:Gain 2"));
    }

    #[test]
    fn crossfeed_values_are_clamped_and_round_trip() {
        let mut p = Profile {
            crossfeed: Some(Crossfeed {
                level: f64::NAN,
                cutoff: 5.0,
            }),
            ..Default::default()
        };
        p.normalize();
        assert_eq!(
            p.crossfeed,
            Some(Crossfeed {
                level: 4.5,
                cutoff: 300.0
            })
        );
        let mut c = Config::default();
        c.devices.insert("alsa_output.x".into(), p);
        let text = toml::to_string_pretty(&c).unwrap();
        assert!(text.contains("[devices.\"alsa_output.x\".crossfeed]"));
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }

    #[test]
    fn auto_level_sits_between_gate_and_compressor() {
        let mut p = Profile::default();
        p.studio();
        p.autolevel = Some(AutoLevel::default());
        let g = p.graph(ALL);
        let names = order(&g);
        let at = names.iter().position(|n| n == "level").unwrap();
        assert_eq!(
            (names[at - 1].as_str(), names[at + 1].as_str()),
            ("gate", "comp")
        );
        assert!(g.controls.iter().any(|(n, _)| n == "level:level"));
    }

    #[test]
    fn studio_profile_round_trips() {
        let mut c = Config::default();
        let mut p = Profile::default();
        p.studio();
        c.devices.insert("alsa_input.x".into(), p);
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }

    #[test]
    fn bad_values_are_clamped() {
        let mut p = Profile {
            preamp: f64::NAN,
            bands: vec![
                Band {
                    kind: Kind::Peak,
                    freq: -5.0,
                    gain: 99.0,
                    q: 0.0
                };
                40
            ],
            ..Default::default()
        };
        p.normalize();
        assert_eq!((p.preamp, p.bands.len()), (0.0, MAX_BANDS));
        assert_eq!(
            (p.bands[0].freq, p.bands[0].gain, p.bands[0].q),
            (10.0, 20.0, 0.1)
        );
    }

    #[test]
    fn disabled_means_flat() {
        let mut c = Config::default();
        c.devices.insert("a".into(), Profile::default());
        assert!(c.desired()["a"].is_some());
        c.enabled = false;
        assert!(c.desired()["a"].is_none());
    }

    #[test]
    fn toml_round_trip() {
        let mut c = Config::default();
        c.devices.insert(
            "alsa_output.x".into(),
            Profile {
                bands: vec![Band::default()],
                ..Default::default()
            },
        );
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }
}
