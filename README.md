<p align="center">
  <img src="assets/pipeq.svg" alt="PipeQ logo" width="160">
</p>

<h1 align="center">PipeQ</h1>

<p align="center">A per-device equalizer for PipeWire that leaves your default output alone.</p>

<p align="center">
  <a href="https://github.com/ErRusso/pipeq/actions/workflows/ci.yml"><img src="https://github.com/ErRusso/pipeq/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue.svg" alt="License: MIT"></a>
</p>

Each headphone output, speaker and microphone gets its own EQ, loaded **inside
the device node** (PipeWire's `audioconvert.filter-graph`). There is no virtual
sink to select and no stream is moved, so your default device stays your real
hardware and other routing tools, such as
[PipeDuck](https://github.com/ErRusso/pipeduck), keep working.

![Frequency response graph with one numbered point per band](assets/response-graph.png)

## Features

- One profile per device, applied when it appears and again after PipeWire restarts.
- A response graph you edit directly: drag a point for frequency and gain, scroll
  on it for width, double-click to add a band, right-click to remove it.
- Peak, low shelf, high shelf, low pass and high pass filters, up to 10 bands,
  with a preamp.
- Output sliders for bass boost (a low shelf at 80 Hz, up to 12 dB) and loudness
  (a gentle low and high shelf, for quiet listening). They are extra filters, so
  they use no band slots, and the graph shows them.
- Microphone effects: noise removal, noise gate, auto level, compressor, de-esser and
  limiter, and a one-click "Studio sound" preset. Noise removal needs
  [RNNoise's LADSPA plugin](https://github.com/werman/noise-suppression-for-voice)
  (Arch: `noise-suppression-for-voice`), the others the
  [LSP plugins](https://lsp-plug.in) in LV2 form (Arch: `lsp-plugins-lv2`).
- Soundboard: play sound files from the window, the tray or a hotkey, for you
  and for the people on a call.
- Named presets: save a device's bands, preamp and effects under a name, load
  them onto any device, delete them, or share them as a TOML file.
- AutoEq search: find a headphone model in the settings window (or with
  `pipeq autoeq`) and load its profile in one click.
- Room correction and speaker simulation: convolve an output with an impulse
  response (WAV file), before the EQ bands.
- Headphone crossfeed (Output tab): each ear also hears the other channel,
  quieter, low-passed and slightly delayed, in the style of bs2b. It uses
  PipeWire's own filter types, so it needs no plugin.
- Import of `ParametricEQ.txt` files, the format used by
  [AutoEq](https://github.com/jaakkopasanen/AutoEq) and EqualizerAPO.
- Optional live spectrum behind the response graph (see "Good to know").
- libadwaita settings window with separate Output and Microphone tabs, a tray
  icon and a "Start at login" option.

## Install

### Arch Linux

```bash
git clone https://github.com/ErRusso/pipeq
cd pipeq
make package      # builds packaging/arch/pipeq/pipeq-*.pkg.tar.zst
sudo pacman -U packaging/arch/pipeq/pipeq-[0-9]*.pkg.tar.zst
```

`packaging/arch/pipeq-git` builds the latest commit.

### Flatpak

```bash
make flatpak      # needs flatpak-builder; see packaging/flatpak/README.md
flatpak run io.github.errusso.PipeQ settings
```

The sandbox has its own config, cannot start at login yet, and still needs the
microphone plugins installed on the host. `packaging/flatpak/README.md` lists
the permissions and limits.

### From source

Requirements: PipeWire with filter-graph support (tested on 1.6.12), GTK 4.10+,
libadwaita 1.4+ and a StatusNotifierItem tray (GNOME needs the AppIndicator
extension).

To build you also need Rust 1.92+, `clang`, `pkg-config` and the development
files for PipeWire, GTK 4 and libadwaita.

```bash
# Arch
sudo pacman -S --needed rust clang pkgconf pipewire gtk4 libadwaita

git clone https://github.com/ErRusso/pipeq
cd pipeq
make install      # into ~/.local; `make uninstall` removes it
```

## Use

```bash
pipeq                                   # run in the tray and apply the EQ
pipeq settings                          # open the window
pipeq devices                           # list devices; "EQ" marks equalized ones
pipeq import <device> ParametricEQ.txt  # load a profile into a device
pipeq autoeq <device> "HD 600"          # search AutoEq online, load the profile
pipeq studio <mic>                      # studio sound on a microphone
pipeq preset save <device> <name>       # save a device's sound as a preset
pipeq preset load <name> <device>       # put a preset on a device
pipeq preset list                       # list presets
pipeq preset delete <name>
pipeq preset export <name> <file>       # write a preset file to share
pipeq preset import <file> [name]       # store a shared preset file
pipeq convolver <device> room.wav [dB]  # room correction; `off` removes it
pipeq sound add horn.wav [name]         # put a sound on the soundboard
pipeq sound list                        # also: sound remove <name>
pipeq play <name>                       # play it; PipeQ must be running
pipeq stop                              # stop all sounds
```

### Soundboard

Add files on the **Soundboard** tab, or with `pipeq sound add`. WAV, FLAC, OGG
and MP3 work (whatever your `libsndfile` reads).

For a global shortcut, click the keyboard button on a sound. Your desktop then
asks which keys to use. The shortcut works while another app has focus, as long
as PipeQ runs. **Edit shortcuts…** changes the keys, and one of them can stop
all sounds. This needs a desktop whose portal offers GlobalShortcuts, such as a
recent GNOME. On other desktops the button is not there: bind a key to
`pipeq play <name>` in your desktop's keyboard settings.

A sound plays to your default output. While "Others hear the sounds" is on,
PipeQ also links it into every app that is recording one of your microphones.
No virtual device is created, and you do not change any setting in the app.

```toml
[soundboard]
to_mic = true

[[soundboard.sounds]]
name = "horn"
path = "/home/me/sounds/horn.wav"
volume = 100.0   # %, 0 to 150
# shortcut = "..."  # set by the keyboard button; your desktop keeps the keys
```

Limits:

- An app's own noise suppression (Discord's Krisp, for example) can remove or
  muffle a sound. Switch it off if the others do not hear it.
- An app that records a virtual source (such as EasyEffects) instead of the
  microphone itself does not get the sounds.
- The sounds do not pass through the microphone's EQ and effects.
- Muting your mic inside the app should also mute the sounds. Muting it in
  system settings does not, because the sounds do not go through the mic.

Presets are TOML files in `~/.config/pipeq/presets/`, with the same keys as a
device profile (`preamp`, `[[bands]]`, effect tables) but no label or switch.
Names keep letters, digits, spaces, `-` and `_`; other characters become `_`.
In the settings window, the **Presets** row of each tab does the same: click a
name to load it (with an Undo), or save, export, delete and import files.
Loading a preset switches the device on and replaces its whole sound.

For measured headphone profiles, use **Search AutoEq** on the Output tab, or
`pipeq autoeq <device> <query>`. If the query matches several profiles (the same
model measured by different people), the command lists them; run it again with
the result number, for example `pipeq autoeq <device> "HD 600" 1`. You can also
download a `ParametricEQ.txt` from
[AutoEq's results](https://github.com/jaakkopasanen/AutoEq/tree/master/results)
and import it.

The search needs the internet only the first time. The index (refreshed after a
week) and each profile are cached in `~/.cache/pipeq`; if GitHub cannot be
reached, a cached index is still used and other failures show a message.

Settings live in `~/.config/pipeq/config.toml` and are reloaded when edited:

```toml
enabled = true

[devices."alsa_output.pci-0000_00_1f.3.analog-stereo"]
label = "Headphones"
enabled = true
preamp = -4.0

[[devices."alsa_output.pci-0000_00_1f.3.analog-stereo".bands]]
kind = "peak"       # peak, lowshelf, highshelf, lowpass, highpass
freq = 60.0
gain = 4.0
q = 1.0
```

Bass boost and loudness are optional numbers in a device's profile (`bass_boost`
in dB, 0 to 12; `loudness` in %, 0 to 100); leave them out or set 0 for off:

```toml
[devices."alsa_output.pci-0000_00_1f.3.analog-stereo"]
bass_boost = 4.0
loudness = 30.0
```

Microphone effects are optional tables in a device's profile; leave one out to
switch it off:

```toml
[devices."alsa_input.usb-Example.mono-fallback".compressor]
threshold = -26.0   # dB
ratio = 3.0
makeup = 4.0        # dB
```

The others are `denoise` (`vad`, %), `gate` (`threshold`, `reduction`), `autolevel` (`target` LUFS, `max_gain` dB), `deesser` (`threshold`,
`freq`) and `limiter` (`ceiling`).

The convolver is an optional table in an output's profile. `path` must be
absolute; `gain` (dB) is applied after the convolution:

```toml
[devices."alsa_output.pci-0000_00_1f.3.analog-stereo".convolver]
path = "/home/me/room-correction.wav"
gain = -3.0
```

The file is checked in the background (it must exist and be a WAV file). If it
is not usable, the settings window says why and the convolver is left out, so
the EQ still loads. Changing the file reloads the device's graph, which can
click once; changing the gain does not.

Crossfeed is an optional table too, for outputs:

```toml
[devices."alsa_output.pci-0000_00_1f.3.analog-stereo".crossfeed]
level = 4.5         # dB below the direct sound, 1 to 15
cutoff = 700.0      # Hz, 300 to 2000
```

## Good to know

- Impulse responses: a mono file is used as it is. PipeWire runs a device's
  graph once per channel, so every channel gets the same response. From a
  stereo (or larger) file only the first channel is read.
- Long impulse responses cost CPU and add latency.
- Crossfeed works on two-channel devices only. While it is on, the EQ and the
  bass and loudness controls run once per channel, and the convolver and the
  microphone effects are not applied. Switching it on or off
  reloads the graph (a short gap in the sound); changing level or cutoff does not.

- The studio preset's levels suit a mic peaking around -17 dB. For a quieter or
  louder one, adjust the gate and compressor thresholds.
- The EQ is active while PipeQ runs and removed when it quits. If it is killed,
  the EQ stays until PipeWire restarts or PipeQ runs again.
- Headphones and speakers sharing one jack are one device, so one profile.
- A device's monitor (used by screen recorders) carries the audio before EQ.
- The graph shows the bands, bass boost and loudness, without the preamp.
- The "Live spectrum" switch draws the signal behind the graph. For an output
  it is the sound **before the EQ**, because a sink's monitor is tapped ahead
  of the filter graph. PipeQ adds the bands and the preamp to it and draws that
  as a dashed line: an estimate of the sound after the EQ, not a measurement.
  For a microphone it draws the device's own signal, which should include the
  effects loaded into it; this is not yet checked on hardware. The switch is
  off at each start. While it is on, PipeQ runs a read-only capture stream on
  the device, which can wake a suspended output. With the switch off, or the
  window closed or on another tab, no stream exists and no analysis runs.

## License

[MIT](LICENSE)
