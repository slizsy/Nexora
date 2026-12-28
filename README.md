<div align="center">

<img src="icon/nexora.png" width="112" alt="Nexora icon">

# Nexora

**A lightweight replacement for the NVIDIA overlay.**<br>
Same layout, same shortcuts, and it barely uses your PC.

[![Download](https://img.shields.io/github/v/release/slizsy/Nexora?label=download&color=white&labelColor=191919)](https://github.com/slizsy/Nexora/releases/latest)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-white?labelColor=191919)
![Written in Rust](https://img.shields.io/badge/written%20in-Rust-white?labelColor=191919)

<img src="docs/menu.png" width="820" alt="The menu, the gallery and the statistics page">

</div>

## Features

| | |
|---|---|
| **Instant Replay** | Save the last minutes after something happened |
| **Recording and screenshots** | 720p to 8K, H.264 or HEVC |
| **Gallery** | Watch clips inside the overlay, in fullscreen, and keep favorites |
| **Statistics** | FPS, 1% low, graphics card, processor, memory and more, in your colors |
| **Volume mixer** | Change what you hear and what gets recorded, per program |
| **Filters** | 13 presets, or make your own |

Nothing is put into your games, and there's no driver.

<div align="center">
<img src="docs/more.png" width="820" alt="Video capture, the volume mixer and filters">
<br><br>
<img src="docs/statistics.png" width="820" alt="Statistics as a bar">
</div>

## Install

1. Download **NexoraSetup.exe** from the [latest release](https://github.com/slizsy/Nexora/releases/latest).
2. Open it and allow the administrator question.
3. Press **Alt+Z**. Nexora stays in the tray.

Nexora isn't code signed, so Windows may say it doesn't know the app. **More info > Run anyway** continues.

**Coming from the NVIDIA overlay?** Your shortcuts and replay settings are copied over. The installer can also turn the NVIDIA overlay off and
move its clips to Nexora, or open NVIDIA's uninstaller to remove the NVIDIA app. Both are up to you, and your graphics driver stays.

## Shortcuts

| Keys | |
|---|---|
| Alt+Z | Open the menu |
| Alt+F9 | Start or stop recording |
| Alt+F10 | Save the replay |
| Alt+Shift+F10 | Instant Replay on or off |
| Alt+F1 | Screenshot |
| Alt+F3 | Filters |
| Alt+R | Statistics |
| Ctrl+Alt+M | Microphone |

You can change them in Settings. While the NVIDIA overlay is on, it holds these keys, so Nexora adds Ctrl to them.

<details>
<summary>In the player</summary>

| Keys | |
|---|---|
| Space | Play or pause |
| Left, Right | Jump 5 seconds |
| Up, Down | Volume |
| M | Mute |
| F or double click | Fullscreen |
| S | Favorite |
| Page Up, Page Down | Next or previous one |
| Delete, twice | Move to the Recycle Bin |
| Escape | Back |

</details>

## How light is it?

Measured during Fortnite, with Instant Replay (1080p, 60 FPS) and statistics on:

| Processor | Graphics card | Video encoder | Memory |
|---|---|---|---|
| 0.14% | 0.2% | 9% | about 315 MB, mostly the replay |

That's one PC with a 24-thread processor and an NVIDIA card. AMD and Intel graphics haven't been tested yet.

## Good to know

- **Use borderless.** Nexora can't show over exclusive fullscreen.
- **It records your main screen**, with everything on it. **Video capture > Record** can switch to only the program in front.
- **Processor temperature** needs HWiNFO (with Shared Memory Support on), Core Temp or MSI Afterburner running.
- **Filters** change the whole screen, not only the game.
- **HEVC clips** may need Microsoft's HEVC extension to play.
- **Something wrong?** Use **Settings > Help > Copy report** and open an [issue](https://github.com/slizsy/Nexora/issues). Reports don't have names of people, windows or files in them.

<details>
<summary>Building it yourself</summary>

`cargo build --release` makes `target/release/Nexora.exe`. It works from any folder, but Windows then asks each time the frame rate
is turned on. The installer in the releases is made separately.

`cargo test` runs the tests. These check more, without opening a window:

- `Nexora.exe --pictures <folder>` saves what each page looks like
- `Nexora.exe --selftest <folder> [hevc]` makes a replay and a recording from a made up picture and tone
- `Nexora.exe --playtest <clip.mp4> <folder>` plays, pauses and jumps through a clip

</details>

---

<sub>Nexora is an independent project. It isn't made by, connected to or approved by NVIDIA.</sub>
