<div align="center">

<img src="icon/nexora.png" width="128" alt="Nexora icon">

# Nexora

**A lightweight replacement for the NVIDIA overlay.** Instant Replay, recording, screenshots, filters, statistics and a volume mixer,<br>with the same layout and shortcuts you already know.

[![Download](https://img.shields.io/github/v/release/slizsy/Nexora?label=download&color=white&labelColor=191919)](https://github.com/slizsy/Nexora/releases/latest)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-white?labelColor=191919)
![Written in Rust](https://img.shields.io/badge/written%20in-Rust-white?labelColor=191919)

<img src="docs/menu.png" width="820" alt="The menu, the gallery and the statistics page">

</div>

## What it does

- **Instant Replay.** Keeps the last minutes ready, so you can save something after it happened.
- **Recording and screenshots.** 720p to 8K, H.264 or HEVC, encoded by the graphics card.
- **Gallery with a player.** Watch clips inside the overlay, go fullscreen, jump around, keep favorites.
- **Statistics.** 21 of them: FPS, 1% low, graphics card, processor, memory and more. As a list or a bar, in your colors, with or without a backdrop.
- **Volume mixer.** Two sliders per program: what you hear, and how loud it is in your clips. Leave Discord out of a recording without muting it.
- **Filters.** 13 presets, plus sliders for saturation, contrast, warmth, hue and more.
- **Careful with your files.** Clips are checked before they get their name, and recordings cut off by a crash are finished at the next start.
- **Easy switch.** Copies your shortcuts and replay settings from the NVIDIA overlay, moves your clips over, and turns the old overlay off if you like.
- **Nothing is put into games.** No injection and no driver.

<div align="center">
<img src="docs/more.png" width="820" alt="Video capture, the volume mixer and filters">
<br><br>
<img src="docs/statistics.png" width="820" alt="Statistics as a bar">
</div>

## How light is it?

Measured for 30 seconds during Fortnite, with Instant Replay (150 seconds, 1080p, 60 FPS) and statistics on:

| | Nexora uses |
|---|---|
| Processor (24 threads) | 0.14% |
| Graphics card, 3D | 0.2% |
| Video encoder | 9% |
| Memory | about 315 MB, mostly the replay itself |

That's one PC with an NVIDIA card. Other PCs will differ, and AMD and Intel graphics haven't been tested yet.

## Install

1. Download **NexoraSetup.exe** from the [latest release](https://github.com/slizsy/Nexora/releases/latest).
2. Open it and allow the administrator question.
3. Press **Alt+Z**.

Nexora isn't code signed, so Windows may say it doesn't know the app. **More info > Run anyway** continues.

### Coming from the NVIDIA overlay?

If you have the NVIDIA app, the installer has two more boxes. Both are off unless you tick them:

- **Turn off the NVIDIA overlay and move its clips to Nexora.** The NVIDIA app stays, without its overlay. Clips and screenshots
  show up in Nexora's gallery. Only files NVIDIA named are moved, and nothing is replaced.
- **Remove the NVIDIA app.** Opens NVIDIA's own uninstaller. Your graphics driver and the NVIDIA Control Panel stay.

Nexora also works next to the NVIDIA overlay, with Ctrl added to the shortcuts.

To remove Nexora, use Windows' **Installed apps** page. Your clips stay.

<details>
<summary>What the administrator rights are for</summary>

The installer puts Nexora in Program Files and leaves a scheduled task that starts the frame rate helper, so Windows doesn't
ask each time (only for people who are administrators). `/quiet` skips the installer's questions. `Nexora.exe` also works by itself from any
folder, but then Windows asks each time the frame rate is turned on.
</details>

## Shortcuts

| Keys | |
|---|---|
| Alt+Z | Open the menu |
| Alt+F9 | Start or stop recording |
| Alt+Shift+F10 | Instant Replay on or off |
| Alt+F10 | Save the replay |
| Alt+F1 | Screenshot |
| Alt+F3 | Filters |
| Alt+R | Statistics |
| Ctrl+Alt+M | Microphone |

All of them can be changed under Settings. The first start copies shortcuts, replay length and quality from NVIDIA's overlay, if it's there. While that
overlay is on it holds these keys, so Nexora adds Ctrl to them (Ctrl+Alt+Z opens the menu) until it's off.

**In the player:** Space pauses, Left and Right jump 5 seconds, Up and Down change the volume, M mutes, F or a double click is fullscreen,
S makes a favorite, Page Up and Page Down go to the next one, Delete twice moves it to the Recycle Bin, Escape goes back.

Captures go to `Videos\Nexora\<program>`. Settings are in `%APPDATA%\Nexora\settings.json`.

## Good to know

- It records the main screen, not one game, so whatever is on that screen ends up in the video.
- The replay is kept in memory, not on disk. The Settings page shows how much it can take.
- Nothing is put into games. So it can't show over exclusive fullscreen: use borderless. Filters color the whole screen instead, with
  the Windows feature made for color blindness, and Windows drops them if Nexora stops.
- The frame rate comes from Windows' own log of finished frames, which needs administrator rights. So a small second copy of
  Nexora does that part, and Windows asks once each time it's turned on. It sees Direct3D games, not all Vulkan or OpenGL ones.
- The gallery shows the newest 200 captures, and favorites however old they are.
- Playing HEVC clips may need Microsoft's HEVC extension on some PCs. If one won't play, the player says so and can open it in another app.
- HDR screens are recorded as normal color.
- Files are written as `.nexora-part`, checked, and only then get their real name. What a crash or power cut leaves behind is finished
  at the next start. Recording stops by itself when the disk is nearly full.
- Above 4096 wide it switches to HEVC by itself. 8K is meant for 30 FPS.
- Windows gives no real processor temperature without a driver. Nexora shows the one from HWiNFO (with Shared Memory Support on), Core Temp or
  MSI Afterburner while one of them runs.
- A program left out of recordings can be heard for about half a second if it starts during one.
- Logs and crash reports are in `%APPDATA%\Nexora\logs`, without names of people, windows or files.

## For developers

### Code

`cargo build --release` makes `target/release/Nexora.exe`. The installer in the releases is made separately.

- `src/main.rs` windows, shortcuts, what each button does
- `src/panel.rs` how the menu looks, `src/gfx.rs` drawing and movement
- `src/recorder.rs` replay and recording, `src/video.rs` capture and encoding, `src/audio.rs` sound, `src/mp4.rs` files
- `src/viewer.rs` the player
- `src/mixer.rs` volumes, `src/safe.rs` where files can go, `src/board.rs` how the statistics look, `src/crash.rs` logs and reports
- `src/filter.rs` filters, `src/stats.rs` statistics, `src/files.rs` the gallery's files
- `src/shot.rs` screenshots, `src/settings.rs` settings

Slides are handed to Windows' compositor (`glide`), so they run at the screen's full rate even when Nexora or a game is
busy. Nothing is drawn while nothing moves.

### Testing

None of these open a window or save anything from the real screen or microphone.

- `cargo test`
- `Nexora.exe --pictures <folder>` saves what each page looks like
- `Nexora.exe --selftest <folder> [hevc]` makes a replay and a recording from a made up picture and tone (13 s)
- `Nexora.exe --capture-speed` runs the real screen through the encoder, counts, and throws it away (result in `%TEMP%\nexora-speed.txt`)
- `Nexora.exe --playtest <clip.mp4> <folder>` plays, pauses and jumps without a window or sound, and saves two pictures

---

Nexora is an independent project. It isn't made by, connected to or approved by NVIDIA.
