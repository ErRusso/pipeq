# PipeQ

A per-device equalizer for PipeWire. Each headphone output and microphone gets
its own EQ, loaded **inside the device node** (`audioconvert.filter-graph`):
no virtual sink, no moved streams, and your default device stays your hardware.
That also means it does not get in the way of PipeDuck.

## Use

    make install              # into ~/.local
    pipeq                     # run in the tray
    pipeq settings            # open the window
    pipeq devices             # list devices (EQ marks the equalized ones)
    pipeq import <device> ParametricEQ.txt   # AutoEq / EqualizerAPO

In the window, drag a point on the response graph to change frequency and gain,
scroll on it to change Q, double-click to add a band and right-click to remove
one. The curve shows the bands only, without the preamp.

Settings live in `~/.config/pipeq/config.toml` and are reloaded when edited.
The EQ is active while PipeQ runs and removed when it quits. If it is killed,
the EQ stays until PipeWire restarts or PipeQ runs again.

## Limits

* Headphones and speakers sharing one jack are one device, so one profile.
* The device's monitor (used by screen recorders) carries the audio before EQ.
* Needs PipeWire with filter-graph support (tested on 1.6.12).
