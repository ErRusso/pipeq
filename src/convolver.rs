//! Room correction and speaker simulation: PipeWire's builtin `convolver`
//! filter, loaded with the user's impulse response (a WAV file).
//!
//! The device's graph runs once per channel, so every channel gets the same
//! impulse response. A file with several channels is read from its first
//! channel (the convolver's `channel = 0`); a mono file is used as it is.
//!
//! A graph naming a file that PipeWire cannot read fails to load as a whole,
//! taking the EQ with it. So the convolver is left out until the file has been
//! checked, on a worker thread: the GTK thread never reads the file.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Longest audio data accepted. A longer file is not an impulse response.
const MAX_DATA_BYTES: u64 = 64 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Convolver {
    /// Absolute path of the impulse response. Empty until one is chosen.
    pub path: PathBuf,
    /// Level after the convolution, dB.
    pub gain: f64,
}

impl Default for Convolver {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            gain: 0.0,
        }
    }
}

impl Convolver {
    pub fn normalize(&mut self) {
        self.gain = if self.gain.is_finite() {
            self.gain
        } else {
            0.0
        }
        .clamp(-24.0, 20.0);
    }
}

/// What the header of a WAV file says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Info {
    pub channels: u16,
    pub rate: u32,
    pub frames: u64,
}

impl Info {
    pub fn describe(self) -> String {
        let kind = if self.channels == 1 {
            "mono".to_string()
        } else {
            format!("{} channels, first one used", self.channels)
        };
        format!(
            "{kind}, {:.2} s at {} Hz",
            self.frames as f64 / f64::from(self.rate.max(1)),
            self.rate
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Being read on a worker thread.
    Checking,
    Ready(Info),
    Invalid(String),
}

/// Reads the header of a WAV file: RIFF (or RF64), `fmt ` and `data`.
pub fn parse(reader: &mut (impl Read + Seek)) -> Result<Info, String> {
    let mut head = [0u8; 12];
    reader
        .read_exact(&mut head)
        .map_err(|_| "not a WAV file (too short)".to_string())?;
    if !(&head[..4] == b"RIFF" || &head[..4] == b"RF64") || &head[8..] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut format: Option<(u16, u32, u64)> = None;
    loop {
        let mut chunk = [0u8; 8];
        if reader.read_exact(&mut chunk).is_err() {
            return Err("the WAV file has no audio data".into());
        }
        let id = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        match &id {
            b"fmt " => {
                if size < 16 {
                    return Err("the WAV file has a damaged format header".into());
                }
                let mut f = [0u8; 16];
                reader
                    .read_exact(&mut f)
                    .map_err(|_| "the WAV file is cut short".to_string())?;
                let tag = u16::from_le_bytes([f[0], f[1]]);
                let channels = u16::from_le_bytes([f[2], f[3]]);
                let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
                // PCM, float, or the extensible form of those.
                if !matches!(tag, 1 | 3 | 0xFFFE) {
                    return Err(format!("unsupported WAV encoding (type {tag})"));
                }
                let bytes = u64::from(u16::from_le_bytes([f[14], f[15]]).div_ceil(8));
                format = Some((channels, rate, bytes));
                skip(reader, size - 16 + (size & 1))?;
            }
            b"data" => {
                let (channels, rate, bytes) =
                    format.ok_or("the WAV file has no format header before its data")?;
                if channels == 0 || rate == 0 || bytes == 0 {
                    return Err("the WAV file has a damaged format header".into());
                }
                // RF64 and streamed files carry a placeholder size.
                let size = if size == u64::from(u32::MAX) {
                    let here = reader.stream_position().map_err(|e| e.to_string())?;
                    let end = reader.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
                    end.saturating_sub(here)
                } else {
                    size
                };
                if size == 0 {
                    return Err("the WAV file has no audio data".into());
                }
                if size > MAX_DATA_BYTES {
                    return Err("the WAV file is too long for an impulse response".into());
                }
                return Ok(Info {
                    channels,
                    rate,
                    frames: size / (u64::from(channels) * bytes),
                });
            }
            _ => skip(reader, size + (size & 1))?,
        }
    }
}

fn skip(reader: &mut impl Seek, n: u64) -> Result<(), String> {
    reader
        .seek(SeekFrom::Current(n as i64))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Checks a file. Blocks: call it from a worker thread, or from the CLI.
pub fn probe(path: &Path) -> Result<Info, String> {
    if !path.is_absolute() {
        return Err("the path must be absolute".into());
    }
    if path.to_string_lossy().chars().any(char::is_control) {
        return Err("the path has control characters".into());
    }
    let file = std::fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "the file does not exist".to_string(),
        std::io::ErrorKind::PermissionDenied => "the file cannot be read".to_string(),
        _ => format!("the file cannot be opened: {e}"),
    })?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("this is not a file".into());
    }
    parse(&mut std::io::BufReader::new(file))
}

fn cache() -> &'static Mutex<HashMap<PathBuf, Status>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Status>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Raised whenever a check finishes.
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

fn store(path: PathBuf, status: Status) {
    if let Ok(mut c) = cache().lock() {
        c.insert(path, status);
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// The state of a file. An unknown one is queued for checking and reads as
/// `Checking` until the worker is done. Never touches the disk itself.
pub fn status(path: &Path) -> Status {
    if path.as_os_str().is_empty() {
        return Status::Invalid("no file chosen".into());
    }
    let Ok(mut c) = cache().lock() else {
        return Status::Checking;
    };
    if let Some(s) = c.get(path) {
        return s.clone();
    }
    c.insert(path.to_path_buf(), Status::Checking);
    drop(c);
    spawn(path.to_path_buf());
    Status::Checking
}

/// Forgets what is known about a file and checks it again, for when the user
/// picks it (it may have changed since).
pub fn recheck(path: &Path) {
    if path.as_os_str().is_empty() {
        return;
    }
    if let Ok(mut c) = cache().lock() {
        c.insert(path.to_path_buf(), Status::Checking);
    }
    spawn(path.to_path_buf());
}

fn spawn(path: PathBuf) {
    std::thread::spawn(move || {
        let status = match probe(&path) {
            Ok(info) => Status::Ready(info),
            Err(e) => Status::Invalid(e),
        };
        store(path, status);
    });
}

/// Whether the file is checked and good: only then it goes into the graph.
pub fn ready(path: &Path) -> bool {
    matches!(status(path), Status::Ready(_))
}

/// A string in PipeWire's SPA JSON.
pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Marks a file as checked, so graph text can be tested without a file.
#[cfg(test)]
pub fn assume_ready(path: &Path, info: Info) {
    cache()
        .lock()
        .unwrap()
        .insert(path.to_path_buf(), Status::Ready(info));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A WAV file of 16-bit PCM.
    fn wav(channels: u16, rate: u32, frames: u32) -> Vec<u8> {
        let data = frames * u32::from(channels) * 2;
        let mut v = b"RIFF".to_vec();
        v.extend((36 + data).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(channels.to_le_bytes());
        v.extend(rate.to_le_bytes());
        v.extend((rate * u32::from(channels) * 2).to_le_bytes());
        v.extend((channels * 2).to_le_bytes());
        v.extend(16u16.to_le_bytes());
        v.extend(b"data");
        v.extend(data.to_le_bytes());
        v.extend(vec![0u8; data as usize]);
        v
    }

    #[test]
    fn reads_mono_and_stereo_headers() {
        let mono = parse(&mut Cursor::new(wav(1, 48000, 4800))).unwrap();
        assert_eq!(
            mono,
            Info {
                channels: 1,
                rate: 48000,
                frames: 4800
            }
        );
        let stereo = parse(&mut Cursor::new(wav(2, 44100, 1000))).unwrap();
        assert_eq!((stereo.channels, stereo.frames), (2, 1000));
        assert!(stereo.describe().contains("first one used"));
        assert_eq!(mono.describe(), "mono, 0.10 s at 48000 Hz");
    }

    #[test]
    fn rejects_files_that_are_not_wav() {
        let err = |bytes: Vec<u8>| parse(&mut Cursor::new(bytes)).unwrap_err();
        assert!(err(b"hello".to_vec()).contains("too short"));
        assert_eq!(err(b"OggS and some more bytes".to_vec()), "not a WAV file");
        assert!(err(wav(1, 48000, 0)).contains("no audio data"));
        let mut text = wav(1, 48000, 10);
        text[20] = 2; // ADPCM
        assert!(err(text).contains("unsupported"));
    }

    #[test]
    fn skips_unknown_chunks() {
        let mut v = wav(1, 48000, 10);
        let list: Vec<u8> = [
            b"LIST".to_vec(),
            3u32.to_le_bytes().to_vec(),
            vec![1, 2, 3, 0],
        ]
        .concat();
        v.splice(36..36, list);
        assert_eq!(parse(&mut Cursor::new(v)).unwrap().frames, 10);
    }

    #[test]
    fn probe_names_the_problem() {
        assert!(probe(Path::new("ir.wav")).unwrap_err().contains("absolute"));
        assert!(
            probe(Path::new("/nonexistent/ir.wav"))
                .unwrap_err()
                .contains("does not exist")
        );
        assert!(probe(Path::new("/")).unwrap_err().contains("not a file"));
    }

    #[test]
    fn probe_reads_a_real_file() {
        let path = std::env::temp_dir().join(format!("pipeq-ir-{}.wav", std::process::id()));
        std::fs::write(&path, wav(2, 48000, 480)).unwrap();
        let info = probe(&path).unwrap();
        std::fs::write(&path, b"RIFF....WAVX").unwrap();
        let bad = probe(&path).unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(info.channels, 2);
        assert_eq!(bad, "not a WAV file");
    }

    #[test]
    fn quoting_escapes() {
        assert_eq!(quote(r#"/a "b"\c"#), r#""/a \"b\"\\c""#);
    }
}
