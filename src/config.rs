//! EQ profiles, one per device (`node.name`), stored as TOML.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MAX_BANDS: usize = 32;

/// A loadable filter graph, with what is needed to retune it in place.
#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    /// The `filter.graph` description.
    pub text: String,
    /// Filter types in order; equal shapes differ only in `controls`.
    pub shape: Vec<&'static str>,
    pub controls: Vec<(String, f32)>,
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
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            label: String::new(),
            enabled: true,
            preamp: 0.0,
            bands: Vec::new(),
        }
    }
}

impl Profile {
    pub fn normalize(&mut self) {
        self.preamp = finite(self.preamp, 0.0).clamp(-24.0, 20.0);
        self.bands.truncate(MAX_BANDS);
        for b in &mut self.bands {
            *b = b.clamped();
        }
    }

    /// The `filter.graph` description PipeWire loads into the device node:
    /// a preamp (a high shelf at 0 Hz is a flat gain) followed by the bands.
    pub fn graph(&self) -> Graph {
        let mut p = self.clone();
        p.normalize();
        let mut nodes = format!(
            "{{ type = builtin name = pre label = bq_highshelf control = {{ Freq = 0.0 Q = 1.0 Gain = {:.3} }} }}",
            p.preamp
        );
        let mut links = String::new();
        let mut prev = "pre".to_string();
        for (i, b) in p.bands.iter().enumerate() {
            let name = format!("b{i}");
            nodes.push_str(&format!(
                " {{ type = builtin name = {name} label = {} control = {{ Freq = {:.3} Q = {:.3} Gain = {:.3} }} }}",
                b.kind.builtin(),
                b.freq,
                b.q,
                b.gain
            ));
            links.push_str(&format!(
                "{{ output = \"{prev}:Out\" input = \"{name}:In\" }} "
            ));
            prev = name;
        }
        let mut controls = vec![("pre:Gain".to_string(), p.preamp as f32)];
        for (i, b) in p.bands.iter().enumerate() {
            for (control, value) in [("Freq", b.freq), ("Q", b.q), ("Gain", b.gain)] {
                controls.push((format!("b{i}:{control}"), value as f32));
            }
        }
        Graph {
            text: format!("{{ nodes = [ {nodes} ] links = [ {links}] }}"),
            shape: p.bands.iter().map(|b| b.kind.builtin()).collect(),
            controls,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub devices: BTreeMap<String, Profile>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            devices: BTreeMap::new(),
        }
    }
}

impl Config {
    /// What each configured device should have: a graph, or `None` for flat.
    pub fn desired(&self) -> BTreeMap<String, Option<Graph>> {
        self.devices
            .iter()
            .map(|(n, p)| (n.clone(), (self.enabled && p.enabled).then(|| p.graph())))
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
    use super::*;

    #[test]
    fn graph_chains_preamp_and_bands() {
        let p = Profile {
            preamp: -4.0,
            bands: vec![Band::default(), Band::default()],
            ..Default::default()
        };
        let g = p.graph().text;
        assert!(g.contains("name = pre label = bq_highshelf") && g.contains("Gain = -4.000"));
        assert!(g.contains("output = \"pre:Out\" input = \"b0:In\""));
        assert!(g.contains("output = \"b0:Out\" input = \"b1:In\""));
    }

    #[test]
    fn only_structural_changes_alter_the_shape() {
        let mut p = Profile {
            bands: vec![Band::default()],
            ..Default::default()
        };
        let before = p.graph();
        p.bands[0].gain = 3.0;
        assert_eq!(p.graph().shape, before.shape);
        assert!(p.graph().controls.contains(&("b0:Gain".into(), 3.0)));
        p.bands[0].kind = Kind::LowShelf;
        assert_ne!(p.graph().shape, before.shape);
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
