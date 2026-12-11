# Flatpak

Build and install for the current user:

```bash
flatpak install flathub org.gnome.Platform//49 org.gnome.Sdk//49 \
    org.freedesktop.Sdk.Extension.rust-stable//25.08 \
    org.freedesktop.Sdk.Extension.llvm20//25.08
make flatpak          # needs flatpak-builder
flatpak run io.github.errusso.PipeQ settings
```

`cargo-sources.json` lists every crate from `Cargo.lock` so the build runs
offline. Regenerate it with `make flatpak-sources` after any change to
`Cargo.lock`. The script uses only the Python standard library.

## Sandbox permissions

| Permission | Why |
| --- | --- |
| `--socket=wayland`, `--socket=fallback-x11`, `--device=dri`, `--share=ipc` | GTK window. |
| `--filesystem=xdg-run/pipewire-0` | PipeQ sets `audioconvert.filter-graph.0` on hardware nodes. The restricted PipeWire socket that Flatpak gives by default cannot write node properties. This is the same permission EasyEffects uses. |
| `--talk-name=org.kde.StatusNotifierWatcher`, `--own-name=org.kde.*` | Tray icon. The `ksni` crate owns `org.kde.StatusNotifierItem-<pid>-<n>`. The pid inside the sandbox is not known in advance, so the prefix is opened as a wildcard. |
| `--filesystem=host-os:ro`, `LADSPA_PATH`, `LV2_PATH` | Only to detect host plugins (see below). Drop it if you accept that the UI says "not installed". |

No network, no home access. The settings file is in the sandbox, at
`~/.var/app/io.github.errusso.PipeQ/config/pipeq/config.toml`. This was a
choice: `--filesystem=xdg-config/pipeq` would mount the host folder, but PipeQ
reads `$XDG_CONFIG_HOME`, which Flatpak points at the sandbox, so it would not
use it. A sandbox config keeps the permissions small. The cost is that a host
install and the Flatpak do not share profiles. Copy the file once if you
switch.

## What does not work, or works differently

- **Start at login.** The toggle writes `autostart/pipeq.desktop` into the
  sandbox config with `Exec` set to `/app/bin/pipeq`. The host never reads it.
  A working version must call the Background portal
  (`org.freedesktop.portal.Background.RequestBackground` with `autostart=true`
  and `commandline=["pipeq"]`) in `src/autostart.rs`. This is not done yet.
  Until then, start PipeQ from the desktop's own autostart settings with
  `flatpak run io.github.errusso.PipeQ`.
- **Microphone effects (LADSPA and LV2 plugins).** The graph is loaded into the
  PipeWire server on the host, and that server loads the plugin libraries. The
  sandbox cannot supply them. Install `noise-suppression-for-voice` (LADSPA)
  and `lsp-plugins-lv2` on the host, as for the native package. Plugins in a
  Flatpak extension, or in the sandbox, are invisible to the host server. The
  only way to ship them in the Flatpak is to install them into a host path that
  PipeWire searches, for example `~/.ladspa` or `~/.lv2`, or to set
  `LADSPA_PATH` and `LV2_PATH` for the host PipeWire service. The
  `host-os:ro` permission lets PipeQ see `/usr/lib/{ladspa,lv2}` so it can
  report correctly whether they are installed. Plugins in `~/.ladspa` or
  `~/.lv2` are not detected.
- **"Open config folder" in the tray.** It runs `xdg-open`, which is not in the
  sandbox. It does nothing. The folder is the sandbox path above.
- **Command line.** Use `flatpak run io.github.errusso.PipeQ devices` and so on.
  `import` can only read files the sandbox can see, for example
  `flatpak run --filesystem=xdg-download:ro io.github.errusso.PipeQ import ...`.
  The Import button in the window uses the file portal and needs no extra
  permission.
- **GNOME** needs the AppIndicator extension for the tray, as for the native
  build.

## Checks

```bash
appstreamcli validate --no-net packaging/flatpak/io.github.errusso.PipeQ.metainfo.xml
desktop-file-validate data/io.github.errusso.PipeQ.desktop
```
