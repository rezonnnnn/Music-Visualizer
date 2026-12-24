# Music Visualizer

**A 320 KB music visualizer that lives quietly on your Windows desktop.**

One `.exe`. No installer, no runtime, no browser engine. It listens to whatever your speakers are playing (Spotify, YouTube, games) and draws it as a row of soft, round-ended bars that glide with the music. Put it anywhere on your desktop, size it, lock it, and it sits behind your windows like part of the wallpaper.

![The widget, locked](docs/widget.png)

[![build](https://github.com/rezonnnnn/Music-Visualizer/actions/workflows/build.yml/badge.svg)](https://github.com/rezonnnnn/Music-Visualizer/actions/workflows/build.yml)

## Get it

There is no download for now: a signed release that passes Windows security checks is in the works. Until then, [build it yourself](#build-it) (one command), put `music-visualizer.exe` in any folder and double-click it.

1. It appears unlocked, floating on top: a row of dots when nothing is playing. **Drag it** where you want it and **drag an edge** to resize.
2. **Double-click it** to lock. It drops behind your windows, clicks pass straight through it, and it remembers its spot.
3. To change anything later, use the **tray icon** (or just run the `.exe` again): Lock position, Settings, Start with Windows, Quit.

Windows 10 or 11, 64-bit.

## Make it yours

<img src="docs/settings.png" width="360" alt="Settings window">

Everything applies as you move the controls:

- **Colour**, with the standard Windows colour picker (a soft white by default)
- **Opacity**, **columns** (8 to 96, 32 by default) and **frame rate** (15 to 60; matched to your screen so that every frame stays up equally long, which turns 60 into 72 on a 144 Hz screen)
- **Lock position** and **Always on top** (off by default: locked, it lives on the desktop behind your windows)
- **Hide on fullscreen**: steps aside for fullscreen apps, games and presentations
- **Start with Windows**
- **Reset position**: back to bottom centre, if you lose it

Settings are saved in `%APPDATA%\MusicVisualizer\settings.ini`. It is a plain text file; edits apply within a second of saving. For a portable copy (a USB stick, say), put a `settings.ini` next to the `.exe` and it will use that one instead.

## Your sound stays on your PC

The app reads your speaker output to draw it. That is all it does with it.

- Nothing is recorded, saved or sent anywhere.
- There is no account, no telemetry and no update check.
- **The program contains no networking code at all.** Every build runs [a check](tests/check_imports.py) that fails if a networking library is ever linked or named.

## Why it's light

It sleeps whenever there is nothing to hear or nobody to see it, and a frame costs very little when it does draw:

| | Measured |
|---|---|
| Size on disk | about 320 KB (one file) |
| Drawing to music | about 105 million CPU cycles a second at 72 fps, around 3% of one core |
| Audio analysis | about 20 microseconds a frame, under 0.2% of one core |
| Asleep | about 3 million CPU cycles a second, under 0.1% of one core |
| Memory | 53 MB private with an Nvidia driver, almost all of it the graphics driver Windows loads |

Measured on a Ryzen 5 9600X with a GeForce GTX 1660 SUPER, Windows 11. `tests/bench.ps1` compares builds on your own PC.

How it stays that light:

- **One pixel shader draws everything.** Every bar, with its round ends, soft edges and fade, is computed per pixel on the GPU in a single draw call. There are no textures and no fonts.
- **It only draws when the picture changes.** Bar heights move in eighths of a pixel, so slow falls stay smooth, and a frame identical to the last one is skipped.
- **It keeps step with your screen.** Every frame stays up for the same number of screen refreshes, and is handed over between two of them, so the app never waits on the graphics driver.
- **Windows does the transparency.** The widget is handed to the desktop compositor (DirectComposition), so the CPU never touches a pixel.
- **Audio comes straight from Windows.** It reads the speaker output directly (WASAPI loopback). No virtual audio cable, no "share your screen" prompt.
- **It stops when you cannot see it.** Locked on the desktop and completely behind another window, it draws nothing.
- **It sleeps when nothing is playing.** After 1.5 seconds of silence the row closes towards its middle, and it stops drawing and checks for audio four times a second.
- **The analysis and drawing buffers have a fixed size.** Nothing grows while it runs.

## How it is tested

Every change is built from scratch and tested on Windows Server 2022 and 2025 before it can be released:

- **23 analysis tests**: music fills the bars at loud and quiet volumes, at five sample rates and from a mono file; bars glide instead of jumping, even on hard drum hits; a kick does not pull the other bars down, and a jump in volume does not flatten the row; two bass notes stand apart; silence draws nothing and bars sink back when the sound stops; pure tones land in the right column.
- **The app tests** on a real desktop: first-run placement, dragging with the mouse, double-click to lock, click-through, the tray menu, the settings window, the colour picker, Start with Windows, live reload, waking for music and sleeping on silence or when covered, staying on the desktop through Win+D ("Show desktop"), recovering from a lost graphics device, returning from an off-screen position, portable mode, and a clean exit.
- **The privacy check** above.

The test machines have no sound card or GPU, so they use a built-in test signal and software graphics. Real audio is checked by hand on a desktop PC.

## Remove it

1. Untick **Start with Windows** if you ticked it.
2. **Quit** from the tray icon and delete the `.exe`.
3. Delete the folder `%APPDATA%\MusicVisualizer` if you want your settings gone too.

Nothing else is left behind.

## Build it

You need [rustup](https://rustup.rs), the Rust installer. No Visual Studio or Windows SDK: if rustup offers to install them, you can decline.

```
build.cmd
```

The result is `build/music-visualizer.exe`. Use `build.cmd` rather than plain `cargo build`: it also sets up the linker, and explains why in its comments.

The code is in `src/`: `engine.rs` is the frame loop, `analysis.rs` turns sound into bar heights, `audio.rs` captures it, `gfx.rs` and `shader.hlsl` draw, and `app.rs`, `settings.rs` and `config.rs` are the widget window, the settings window and the settings file.

The analysis tests need Python with numpy: run `build.cmd --example analysis_test`, then `python tests/run_tests.py target/release/examples/analysis_test.exe`. `tests/ui_test.ps1` runs the app tests; it changes your Music Visualizer settings, so it is meant for a test machine. The workflow in `.github/workflows/build.yml` shows the exact commands.

## Known limits

- **Not code-signed yet**, so expect a SmartScreen prompt, and some corporate antivirus tools remove it.
- **Tested hardware is narrow**: one Intel laptop, one Nvidia desktop and GitHub's test machines. Setups with more than one monitor have not been tried.
- **Very quiet music draws smaller bars**: below about -50 dB the bars reach roughly half height, so that background noise is not blown up into a full picture.
- **Switching audio devices** (plugging in headphones) is handled in the code but not covered by a test.
- **Memory** is mostly the graphics driver; a lighter drawing path is on the list.

Found a problem? [Open an issue](https://github.com/rezonnnnn/Music-Visualizer/issues).

## Licence

MIT. See [LICENSE](LICENSE). Changes are listed in [CHANGELOG.md](CHANGELOG.md).
