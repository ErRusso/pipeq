# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

PipeQ is a per-device equalizer for PipeWire (Rust, GTK4/libadwaita, tray). See `README.md` for user-facing behaviour and limits.

## Commands

```bash
cargo build --release
cargo clippy --release --all-targets
cargo fmt
cargo test --release
cargo test --release only_structural_changes   # one test, by name substring
cargo run --release -- settings                # run with the window open
cargo run --release -- devices                 # list hardware nodes (`help` lists all commands)
make install                                   # into ~/.local
```

Running the app changes live audio, using the real `~/.config/pipeq/config.toml`. It is single-instance through the GTK application ID, so a second launch only forwards to the running process: stop that one before testing a new build.

## Design constraint

The EQ is loaded into the hardware node itself by setting `audioconvert.filter-graph.0` in its Props. PipeQ never creates a sink, moves a stream or changes the default device. This is the point of the app: it must coexist with PipeDuck (a sibling ducking app that routes streams through its own virtual sink) while the user's default device stays the hardware.

The soundboard keeps this rule: each clip is a `pw-play` child process (`soundboard.rs`), and `audio.rs` only adds links from it into apps' recording streams (those fed by a hardware source). Never add a virtual source for it.

## Data flow

`config.toml` → `config::Config` → `Config::desired()` (per `node.name`: a `Graph`, or `None` for flat) → `audio::Audio` → device node.

- `state.rs` (`Shared`) owns the config and device list on the GTK thread. UI and tray edit through `Shared::edit`; edits are applied and saved at most every 150 ms, so dragging is heard live. External changes to the file (CLI `import`, an editor) are picked up by mtime polling.
- `main.rs` drives all of that from one 100 ms glib timer: tray events, signals, device updates, config reload.
- `audio.rs` runs PipeWire on its own thread, talked to by channel. It binds hardware sinks and sources (nodes with a `device.id`), applies profiles as they appear, and reconnects if PipeWire restarts. Dropping `Audio` clears the loaded graphs.

## Things that are easy to break

- `sync` in `audio.rs` reloads the whole graph only when `Graph::shape` (the filter types) changes. Otherwise it sets just the changed controls (`pre:Gain`, `b0:Freq`, ...), which avoids clicks. Node names in `Profile::graph` and control names in `Graph::controls` must stay in step.
- The preamp is a `bq_highshelf` at 0 Hz, which PipeWire treats as a flat gain.
- `curve.rs` reimplements PipeWire's biquads (`spa/plugins/audioconvert/biquad.c`) so the graph matches what is heard. A new filter type needs `Kind`, `Kind::builtin`, `curve::response` and `import::parse`.
- In `ui.rs`, filling widgets from the config must happen with `loading` set, or it is recorded as a user edit. Rebuilding band rows from inside one of their own signal handlers needs `idle_add_local_once`.

## Verifying audio changes

Unit tests cover only the pure parts (graph text, curve, import, hit-testing). For the PipeWire side:

- `pw-dump <node-id>` lists loaded controls such as `pre:Gain` in the node's Props.
- A sink's monitor is tapped **before** the filter graph, so recording it shows no EQ. To measure, put the graph on a source (for example `module-remap-source` over a `module-null-sink` monitor) and record that.
