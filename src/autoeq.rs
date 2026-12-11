//! Searches the AutoEq results (github.com/jaakkopasanen/AutoEq) and fetches
//! `ParametricEQ.txt` profiles. The index and every profile are cached under
//! `~/.cache/pipeq`. All functions block: call them from a worker thread.

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const RAW: &str = "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results";
/// The cached index is refreshed after this long.
const INDEX_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// One measured headphone, as listed in `results/INDEX.md`.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// Who measured it, with the rig: "oratory1990", "crinacle on GRAS 43AG-7".
    pub source: String,
    /// Percent-encoded directory below `results/`, as in the index.
    path: String,
}

impl Entry {
    fn url(&self) -> String {
        let file = self.path.rsplit('/').next().unwrap_or_default();
        format!("{RAW}/{}/{file}%20ParametricEQ.txt", self.path)
    }

    /// File name in the profile cache.
    fn cache_name(&self) -> String {
        format!("{}.txt", self.path.replace('/', "_"))
    }
}

/// Parses `results/INDEX.md`. Lines that are not entries are skipped, as are
/// entries with a path that could leave the `results/` tree.
pub fn parse_index(text: &str) -> Vec<Entry> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Entry> {
    // `- [Name](./source/form/Name) by source on rig`; the path may hold
    // parentheses of its own, so it ends at ") by " or at the last ")".
    let rest = line.strip_prefix("- [")?;
    let (name, rest) = rest.split_once("](./")?;
    let (path, source) = match rest.split_once(") by ") {
        Some((path, source)) => (path, source),
        None => (rest.trim_end().strip_suffix(')')?, ""),
    };
    let safe = !path.is_empty()
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != ".." && !s.contains('\\'));
    safe.then(|| Entry {
        name: name.to_string(),
        source: source.trim().to_string(),
        path: path.to_string(),
    })
}

/// Entries that contain every word of `query`, best first, at most `limit`.
pub fn search<'a>(entries: &'a [Entry], query: &str, limit: usize) -> Vec<&'a Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let query = words.join(" ");
    let mut hits: Vec<(u8, usize, &Entry)> = entries
        .iter()
        .filter_map(|e| {
            let name = e.name.to_lowercase();
            let hay = format!("{name} {}", e.source.to_lowercase());
            if !words.iter().all(|w| hay.contains(w)) {
                return None;
            }
            let rank = if name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if name.contains(&query) {
                2
            } else {
                3
            };
            Some((rank, name.len(), e))
        })
        .collect();
    hits.sort_by_key(|(rank, len, _)| (*rank, *len)); // stable: index order breaks ties
    hits.into_iter().take(limit).map(|h| h.2).collect()
}

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
        })
        .join("pipeq")
}

fn get(url: &str) -> Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let mut response = agent.get(url).call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => anyhow!("not found on GitHub"),
        ureq::Error::StatusCode(code) => anyhow!("GitHub answered with HTTP {code}"),
        ureq::Error::Timeout(_) => anyhow!("GitHub did not answer in time"),
        e => anyhow!("no connection to GitHub ({e})"),
    })?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_string()
        .map_err(|e| anyhow!("download failed ({e})"))
}

fn age(path: &Path) -> Option<Duration> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    SystemTime::now().duration_since(modified).ok()
}

fn store(path: &Path, text: &str) {
    // A cache that cannot be written is only a missed optimisation.
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// The list of all profiles: from the cache when fresh, else downloaded. A
/// stale cache is used when the download fails.
pub fn index() -> Result<Vec<Entry>> {
    let file = cache_dir().join("autoeq-index.md");
    let cached = std::fs::read_to_string(&file).ok();
    let fresh = age(&file).is_some_and(|a| a < INDEX_MAX_AGE);
    if let Some(text) = cached.as_deref().filter(|_| fresh) {
        let entries = parse_index(text);
        if !entries.is_empty() {
            return Ok(entries);
        }
    }
    match get(&format!("{RAW}/INDEX.md")) {
        Ok(text) => {
            let entries = parse_index(&text);
            if entries.is_empty() {
                bail!("the AutoEq index has an unknown format");
            }
            store(&file, &text);
            Ok(entries)
        }
        Err(e) => match cached.map(|t| parse_index(&t)).filter(|v| !v.is_empty()) {
            Some(entries) => Ok(entries),
            None => Err(e).context("could not load the AutoEq index"),
        },
    }
}

/// The `ParametricEQ.txt` text of an entry, from the cache or downloaded.
pub fn profile(entry: &Entry) -> Result<String> {
    let file = cache_dir().join("profiles").join(entry.cache_name());
    if let Ok(text) = std::fs::read_to_string(&file) {
        return Ok(text);
    }
    let text = get(&entry.url()).with_context(|| format!("could not download {}", entry.name))?;
    store(&file, &text);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = "# Index
This is a list.

- [HIFIMAN Sundara](./crinacle/GRAS%2043AG-7%20over-ear/HIFIMAN%20Sundara) by crinacle on GRAS 43AG-7
- [HIFIMAN Sundara (2018)](./Innerfidelity/over-ear/HIFIMAN%20Sundara%20(2018)) by Innerfidelity
- [Sennheiser HD 600](./oratory1990/over-ear/Sennheiser%20HD%20600) by oratory1990
- [Sennheiser HD 650](./oratory1990/over-ear/Sennheiser%20HD%20650) by oratory1990
- [Bad](./../../etc/passwd) by nobody
- [No source](./DHRME/in-ear/No%20source)
";

    #[test]
    fn parses_index() {
        let e = parse_index(INDEX);
        assert_eq!(e.len(), 5);
        assert_eq!(e[0].name, "HIFIMAN Sundara");
        assert_eq!(e[0].source, "crinacle on GRAS 43AG-7");
        assert_eq!(
            e[1].path,
            "Innerfidelity/over-ear/HIFIMAN%20Sundara%20(2018)"
        );
        assert_eq!(e[4].source, "");
        assert_eq!(e[4].path, "DHRME/in-ear/No%20source");
    }

    #[test]
    fn builds_urls() {
        let e = parse_index(INDEX);
        assert_eq!(
            e[1].url(),
            format!(
                "{RAW}/Innerfidelity/over-ear/HIFIMAN%20Sundara%20(2018)/HIFIMAN%20Sundara%20(2018)%20ParametricEQ.txt"
            )
        );
        assert_eq!(
            e[2].cache_name(),
            "oratory1990_over-ear_Sennheiser%20HD%20600.txt"
        );
    }

    #[test]
    fn rejects_paths_outside_results() {
        assert!(parse_index(INDEX).iter().all(|e| e.name != "Bad"));
        assert!(parse_line("- [x](./a//b) by y").is_none());
        assert!(parse_line("- [x](./a/../b) by y").is_none());
    }

    #[test]
    fn searches_by_words_and_rank() {
        let e = parse_index(INDEX);
        let names =
            |q: &str| -> Vec<&str> { search(&e, q, 10).iter().map(|e| e.name.as_str()).collect() };
        assert_eq!(names("hd600"), Vec::<&str>::new());
        assert_eq!(names("sennheiser 600"), ["Sennheiser HD 600"]);
        assert_eq!(
            names("sundara"),
            ["HIFIMAN Sundara", "HIFIMAN Sundara (2018)"]
        );
        assert_eq!(names("hifiman sundara"), names("SUNDARA"));
        assert_eq!(names("oratory"), ["Sennheiser HD 600", "Sennheiser HD 650"]);
        assert!(names("   ").is_empty());
        assert_eq!(search(&e, "sennheiser", 1).len(), 1);
    }
}
