//! Reads EqualizerAPO "ParametricEQ.txt" files, the format AutoEq publishes
//! for headphones.

use crate::config::{Band, Kind, Profile};
use anyhow::{Result, bail};

/// Returns the preamp and bands. Filters switched OFF are skipped; unknown
/// filter types are an error rather than a silently different sound.
pub fn parse(text: &str) -> Result<(f64, Vec<Band>)> {
    let mut preamp = 0.0;
    let mut bands = Vec::new();
    for line in text.lines().map(str::trim) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let after = |key: &str| {
            words
                .iter()
                .position(|w| w.eq_ignore_ascii_case(key))
                .and_then(|i| words.get(i + 1))
        };
        let number = |key: &str| after(key).and_then(|v| v.parse::<f64>().ok());
        if line.starts_with("Preamp:") {
            preamp = number("Preamp:").unwrap_or(0.0);
        } else if line.starts_with("Filter") && words.contains(&"ON") {
            let kind = match after("ON").copied() {
                Some("PK" | "PEQ") => Kind::Peak,
                Some("LS" | "LSC") => Kind::LowShelf,
                Some("HS" | "HSC") => Kind::HighShelf,
                Some("LP" | "LPQ") => Kind::LowPass,
                Some("HP" | "HPQ") => Kind::HighPass,
                _ => bail!("unsupported filter: {line}"),
            };
            let Some(freq) = number("Fc") else {
                bail!("filter without a frequency: {line}")
            };
            bands.push(Band {
                kind,
                freq,
                gain: number("Gain").unwrap_or(0.0),
                q: number("Q").unwrap_or(0.707),
            });
        }
    }
    if bands.is_empty() {
        bail!("no filters found (expected a ParametricEQ.txt file)");
    }
    Ok((preamp, bands))
}

pub fn apply(profile: &mut Profile, text: &str) -> Result<()> {
    (profile.preamp, profile.bands) = parse(text)?;
    profile.normalize();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_autoeq() {
        let (preamp, bands) = parse(
            "Preamp: -6.2 dB\nFilter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70\nFilter 2: OFF PK Fc 1 Hz\nFilter 3: ON PK Fc 2000 Hz Gain -2 dB Q 1.4\n",
        )
        .unwrap();
        assert_eq!(preamp, -6.2);
        assert_eq!(bands.len(), 2);
        assert_eq!(
            bands[0],
            Band {
                kind: Kind::LowShelf,
                freq: 105.0,
                gain: 5.5,
                q: 0.7
            }
        );
    }

    #[test]
    fn rejects_unknown_or_empty() {
        assert!(parse("Filter 1: ON NO Fc 100 Hz").is_err());
        assert!(parse("hello").is_err());
    }
}
