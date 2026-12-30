<p align="center">
  <img src="docs/branding/mp3rgain-banner.png" alt="mp3rgain: lossless MP3/AAC volume normalization" width="800">
</p>

# mp3rgain

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-blue.svg)](https://www.rust-lang.org)
[![crates.io](https://img.shields.io/crates/v/mp3rgain.svg)](https://crates.io/crates/mp3rgain)
[![GitHub Downloads](https://img.shields.io/github/downloads/M-Igashi/mp3rgain/total?label=downloads&color=brightgreen)](https://m-igashi.github.io/mp3rgain/)
[![mp3gain compatible](https://img.shields.io/badge/mp3gain-compatible-brightgreen.svg)](docs/compatibility-report.md)

**Lossless MP3 and AAC volume normalization: a maintained mp3gain and aacgain alternative, written in Rust**

mp3rgain makes MP3 and AAC files play at the same loudness without re-encoding them. It rewrites the `global_gain` value stored in each frame, the same field mp3gain and aacgain edit, so the audio is never decoded and compressed again, no quality is lost, and the new volume plays on every device. It runs ReplayGain track and album analysis, writes standard `REPLAYGAIN_*` tags, and stores an undo tag so the change can be reverted. It comes as a command-line tool (`mp3rgain`) and a desktop app (`mp3rgui`) for Windows, macOS, and Linux.

🌐 **Website:** [mp3rgain.tyna.ninja](https://mp3rgain.tyna.ninja/): [install guide](https://mp3rgain.tyna.ninja/install), [desktop app](https://mp3rgain.tyna.ninja/gui), [how it works](https://mp3rgain.tyna.ninja/how-it-works), [CLI reference](https://mp3rgain.tyna.ninja/docs/cli), [mp3gain alternatives compared](https://mp3rgain.tyna.ninja/vs-mp3gain), [is mp3gain safe?](https://mp3rgain.tyna.ninja/security), and [FAQ](https://mp3rgain.tyna.ninja/faq) · [日本語](https://mp3rgain.tyna.ninja/ja)

- **Lossless**: only the per-frame `global_gain` field changes. Works on MP3, AAC in M4A/MP4 (including the audio track of a video MP4), and raw ADTS `.aac`.
- **Reversible**: `-u` restores the original gain from the undo tag. A frame whose gain would pass the 0..255 limit is clamped instead, cannot be restored exactly, and triggers a warning.
- **ReplayGain**: defaults to ReplayGain 1.0 with mp3gain-identical values. `--rg2` (ReplayGain 2.0, -18 LUFS) and `--r128` (EBU R128, -23 LUFS) use BS.1770 loudness instead. `--tags-only` writes the tags and leaves the audio alone.
- **mp3gain compatible**: mp3gain's flags, TSV output, and `MP3GAIN_UNDO` tag, so scripts and tools built around mp3gain keep working.
- **Built for whole libraries**: recursive scans (`-R`), one album per folder or per release, parallel processing, JSON and TSV output.
- **One binary**: no runtime or codecs to install. macOS (universal), Linux, and Windows, each on x86_64 and ARM64, and the command line tool also on 32-bit ARM Linux (ARMv7).
- **GUI**: `mp3rgui`, a desktop app with drag and drop that follows the classic MP3Gain workflow, in thirteen languages.
- **Memory safe**: written in Rust with no `unsafe` blocks of its own, and none of the C code behind the published mp3gain and aacgain CVEs ([docs/security.md](docs/security.md)).

> [!IMPORTANT]
> **AAC files that crackle after a gain change by mp3rgain 2.8.0 to 3.11.1:** those versions left some frames of FDK-AAC encodes at their original volume ([#402](https://github.com/M-Igashi/mp3rgain/issues/402)). Undo such files with the old version first (`mp3rgain -u`, or Undo Selected in mp3rgui), then upgrade and apply the gain again. Undoing them with 3.12.0 or later makes it worse: the new version also moves the frames the old one never changed, so they end up louder than the original. If you have already upgraded, the 3.11.1 downloads are on [its release page](https://github.com/M-Igashi/mp3rgain/releases/tag/v3.11.1). MP3 files, and AAC files that do not crackle, need nothing. Details are in the [3.12.0 release notes](https://github.com/M-Igashi/mp3rgain/releases/tag/v3.12.0).

**Preparing DJ tracks for rekordbox and CDJs?** [Bake'n Deck](https://baken.ravers.workers.dev) has mp3rgain built in and adds true peak ceiling gain for FLAC, AIFF, and WAV, key + BPM playlist sorting, and a CDJ-safe MP3 export. Why rekordbox's Auto Gain never reaches the CDJ: [rekordbox Auto Gain](https://baken.ravers.workers.dev/auto-gain). A LUFS target or a true peak ceiling: [loudness normalization for DJs](https://baken.ravers.workers.dev/loudness-normalization). Bake'n Deck for Mac, the native app, is on the [Mac App Store](https://baken.ravers.workers.dev/get?from=mp3rgain-readme).

## Installation

### Windows installer (GUI, no terminal needed)

**[Download mp3rgui for Windows](https://github.com/M-Igashi/mp3rgain/releases/latest/download/mp3rgui-windows-setup.exe)** (permanent link: <https://mp3rgain.tyna.ninja/download/windows>). One installer covers x64 and ARM64, adds a Start Menu entry and an uninstaller, and needs no admin rights.

### Command line (`mp3rgain`)

| Platform | Command |
|----------|---------|
| macOS (Homebrew) | `brew install M-Igashi/tap/mp3rgain` |
| macOS (MacPorts) | `sudo port install mp3rgain` |
| Windows (winget) | `winget install M-Igashi.mp3rgain` |
| Debian 12+ / Ubuntu 22.04+ (apt, 26.04 included) | Add the [apt repository](#debian-and-ubuntu-apt-repository), then `sudo apt install mp3rgain` |
| Ubuntu 27.04+, Debian testing (forky) and unstable (sid), from the distribution's own archive | `sudo apt install mp3rgain` |
| Arch Linux (AUR, third-party) | `yay -S mp3rgain-bin` |
| Nix | `nix profile install github:M-Igashi/mp3rgain` |
| pkgx (macOS / Linux) | `pkgx mp3rgain` |
| Android (Termux, from the Termux User Repository) | `pkg install tur-repo && pkg install mp3rgain` |
| Docker | `docker pull ghcr.io/m-igashi/mp3rgain:latest` |
| Cargo (Rust 1.85+) | `cargo install mp3rgain` |

### GUI (`mp3rgui`)

| Platform | Command |
|----------|---------|
| macOS (Homebrew) | `brew install --cask M-Igashi/tap/mp3rgui` |
| Windows (winget) | `winget install M-Igashi.mp3rgui` (portable; use the installer above for a Start Menu entry) |
| Debian 13+ / Ubuntu 24.04+ (apt, 26.04 included) | Add the [apt repository](#debian-and-ubuntu-apt-repository), then `sudo apt install mp3rgui` |
| Arch Linux (AUR) | `yay -S mp3rgui` |

### Debian and Ubuntu apt repository

Every release is also published as a signed apt repository for amd64 and arm64, so both packages update with `apt upgrade`. Ubuntu 27.04+ and Debian testing carry the command line tool themselves, but not `mp3rgui`, and a released distribution stays on the version it shipped with:

```sh
sudo install -d -m 0755 /etc/apt/keyrings
sudo curl -fsSLo /etc/apt/keyrings/mp3rgain.gpg https://github.com/M-Igashi/mp3rgain/releases/latest/download/mp3rgain-archive-keyring.gpg
echo "deb [signed-by=/etc/apt/keyrings/mp3rgain.gpg] https://github.com/M-Igashi/mp3rgain/releases/latest/download/ ./" | sudo tee /etc/apt/sources.list.d/mp3rgain.list
sudo apt update && sudo apt install mp3rgain
```

The signing key's fingerprint is `54E7 BDDA 7581 ED3A 9689 0E9D 1697 D52D 7E5A 289D`. The repository lives in the assets of the latest release, so for a few minutes after a new release is published `apt update` may report that it has no Release file; the next update succeeds. The `.deb` files can also be installed one at a time from [GitHub Releases](https://github.com/M-Igashi/mp3rgain/releases) with `sudo apt install ./mp3rgain_*_amd64.deb`, without updates.

**The Ubuntu PPA is deprecated.** `ppa:m-igashi/mp3rgain` and `ppa:m-igashi/mp3rgui` get no updates after 2026-12-31. The apt repository covers Ubuntu 26.04 too, and for the same version its packages take precedence over the PPA's, so adding it is all it takes to move over. Then remove the PPA with `sudo add-apt-repository --remove ppa:m-igashi/mp3rgain` (and `ppa:m-igashi/mp3rgui` for the GUI).

Notes:

- Archives for every platform are on [GitHub Releases](https://github.com/M-Igashi/mp3rgain/releases). The **[install guide](https://mp3rgain.tyna.ninja/install)** covers checksum verification and troubleshooting (Windows Defender false positives, missing OpenGL, Ubuntu releases older than 22.04). Each archive, installer, and `.deb` also carries a build provenance attestation: `gh attestation verify <file> --repo M-Igashi/mp3rgain` ([SECURITY.md](SECURITY.md#verifying-release-downloads)).
- On macOS the GUI app and DMG are signed with a Developer ID and notarized. The CLI binary is not signed.
- Windows binaries and the installer are not code-signed.
- `mp3rgain-bin` on the AUR is maintained by a third party. This project publishes only `mp3rgui` there.
- `mp3rgui` is not on crates.io. To build it from a clone, run `cargo build --release --manifest-path mp3rgui/Cargo.toml` with Rust 1.95 or later (on Linux, install the GTK 3, xkbcommon, and Wayland development packages first).

## Quick Start

```bash
mp3rgain song.mp3                       # Analyze only: print the recommended gain, change nothing
mp3rgain -r song.mp3                    # Apply track gain (ReplayGain)
mp3rgain -a *.mp3                       # Apply album gain: every file given is one album, as in mp3gain
mp3rgain -a --album-by=tag -R /music    # Whole library, one album per release (from tags)
mp3rgain -a --album-depth 2 -R /music   # Whole library, one album per Artist/Album folder
mp3rgain -s R -a *.mp3                  # Album gain from stored tags; rescan only if a file lacks them
mp3rgain -r --tags-only *.mp3           # Write ReplayGain tags, leave the audio alone
mp3rgain -g 2 song.mp3                  # Manual gain: +2 steps = +3.01 dB (1 step = 1.5051 dB)
mp3rgain -n -r *.mp3                    # Dry run: show what would change
mp3rgain -u song.mp3                    # Undo
mp3rgain --audio-hash -R /music         # Hash the audio, not its tags or gain, to find duplicates
```

Run `mp3rgain -h` for every option, or see the **[full CLI reference](https://mp3rgain.tyna.ninja/docs/cli)** (analysis modes, tag handling, exit codes, recipes). Files are processed in parallel by default; `-j 1` forces serial processing ([design and benchmarks](docs/perf-parallel.md)).

`-a` on its own pools every file you give it into one album, exactly as `mp3gain -a` does, so a per-album script written for mp3gain keeps working. To album-tag a whole library in one run, split it with `--album-by=tag` (tagged library), `--album-depth 2` (untagged `Artist/Album` tree), or `--album-by=dir` (alias `--per-directory`, when one folder is one album).

## Supported Formats

| Format | Gain and analysis | Where the tags go |
|--------|-------------------|-------------------|
| MP3 (MPEG-1, 2, and 2.5 Layer III) | Yes | `REPLAYGAIN_*` in ID3v2, undo data in APEv2 (`-s a`: all APEv2, `-s i`: all ID3v2) |
| AAC-LC in M4A/MP4 | Yes | iTunes freeform atoms (`replaygain_*`, `mp3rgain_undo`) |
| Raw ADTS AAC-LC (`.aac`) | Yes | ID3v2 tag at the start of the stream |
| HE-AAC (v1 and v2), ALAC, DRM-protected M4P | Skipped with a message | |
| FLAC, Opus, Ogg, WAV | Not supported | |

`-R` collects `.mp3`, `.m4a`, `.aac` and `.mp4` files. The format itself is detected from the file content, not the extension.

HE-AAC is skipped because `global_gain` only reaches its AAC core: the SBR high band would keep its original level, and the decoder used for analysis does not reconstruct it either ([#403](https://github.com/M-Igashi/mp3rgain/issues/403)). Undo still works on HE-AAC files adjusted by earlier versions.

## Migrating from mp3gain?

mp3rgain is a drop-in replacement for most setups: the flags, the TSV output, and the APEv2 `MP3GAIN_UNDO` tag match mp3gain, so existing scripts and parsers (e.g. [beets](https://beets.io/)) keep working. Migration is usually a one-line substitution:

```bash
sed -i 's/\bmp3gain\b/mp3rgain/g' your_script.sh
```

Two defaults differ. mp3rgain writes `REPLAYGAIN_*` to ID3v2, where players look, and keeps the undo data in APEv2, where mp3gain looks; `-s a` puts everything in APEv2 exactly as mp3gain does. And it re-analyzes every file, where mp3gain reuses stored values; `-s R` restores mp3gain's behaviour.

See **[docs/migrating-from-mp3gain.md](docs/migrating-from-mp3gain.md)** for the flag equivalence table, the tag layout, and the other intentional differences. Bit-level verification against mp3gain lives in [docs/compatibility-report.md](docs/compatibility-report.md).

## GUI Application

<p align="center">
  <img src="docs/branding/mp3rgui-screenshot-compact.png" alt="mp3rgui showing track and album ReplayGain analysis for a batch of files" width="820">
</p>

`mp3rgui` covers the CLI's core workflow: track and album analysis and gain (ReplayGain 1.0, 2.0, or EBU R128), a target volume, manual and per-channel gain, undo, stored tag inspection and deletion, each file's bitrate and CBR/VBR, and clipping prevention. Drag files or folders onto the window; a progress bar and a Cancel button track the batch. It runs the same apply code as the CLI. Install it from the table above.

Where it differs from the CLI:

- Album analysis groups files per folder by default (also "By tags" or "Single album"), while CLI `-a` pools every file into one album.
- Clipping prevention and timestamp preservation are on by default (`-k` and `-p` are off in the CLI).
- There is no tags-only mode and no true-peak option; use the CLI for those.

Languages: mp3rgui follows the system language and has a Language menu. It ships in English, Basque, Brazilian Portuguese, European Portuguese, French, German, Greek, Indonesian, Italian, Japanese, Simplified Chinese, Spanish, and Turkish; the command line stays English. Each language is one gettext `.po` file compiled into the app, and adding yours needs no programming: see [#440](https://github.com/M-Igashi/mp3rgain/issues/440).

Platform notes: the macOS app needs macOS 11 or later. macOS and Linux draw with OpenGL 2.0+; Windows uses Direct3D 12 or Vulkan with a software fallback, and `MP3RGUI_RENDERER=glow` switches it to OpenGL. On a Wayland desktop, 3.20.2 and later run through XWayland, since the window toolkit has no file drop on Wayland; `env -u DISPLAY mp3rgui` keeps native Wayland, for instance if text looks blurry with fractional scaling. In 3.20.1 and earlier dropped files are ignored there: use the Add buttons, or start it with `env -u WAYLAND_DISPLAY mp3rgui`. If the window cannot open, mp3rgui shows a dialog explaining why and pointing to the CLI. File names in Japanese, Chinese, or Korean are rendered with a CJK font already installed on your system; set `MP3RGUI_FONT` to a font file path to pick a different one.

## Docker / CI

Multi-arch images (`linux/amd64`, `linux/arm64`) are published to GHCR as `ghcr.io/m-igashi/mp3rgain` with tags `latest`, `vX` (e.g. `v3`), and `vX.Y.Z`. The image is `FROM scratch` (~2 MB) with no shell; the entrypoint is the binary itself, so all flags work as on the host:

```bash
docker run --rm --user "$(id -u):$(id -g)" -v /path/to/music:/music ghcr.io/m-igashi/mp3rgain:latest -r -R /music
```

## AI Agents

An agent that can run shell commands, such as Claude Code, Codex, or Cursor, can use mp3rgain directly; no MCP server is needed. [skills/mp3rgain/SKILL.md](skills/mp3rgain/SKILL.md) teaches it to preview, apply, and undo safely, in the open [Agent Skills](https://agentskills.io/) format. Install it with the third-party `skills` CLI (needs Node.js), or copy the `skills/mp3rgain` folder into your agent's skills directory:

```bash
npx skills add M-Igashi/mp3rgain
```

## Library Usage

```rust
use mp3rgain::{apply_gain, analyze};
use std::path::Path;

let frames = apply_gain(Path::new("song.mp3"), 2)?;  // +3.0 dB
let info = analyze(Path::new("song.mp3"))?;
```

`apply_gain` and `analyze` are low-level MP3 helpers: `apply_gain` rewrites the frames and writes no undo tag. The pipeline the CLI and GUI share (atomic write, undo and ReplayGain tags, MP3 and AAC) is `apply::apply_with_options`. API documentation: [docs.rs/mp3rgain](https://docs.rs/mp3rgain).

## Why mp3rgain instead of mp3gain or aacgain?

The original [mp3gain](http://mp3gain.sourceforge.net/) has had no release since 1.6.2, and [aacgain](https://github.com/dgilman/aacgain) none since 2.0.0 (2019); their release builds still carry known CVEs. Debian and Ubuntu ship a patched mp3gain, while its Windows downloads and every aacgain build are unpatched ([is mp3gain safe?](https://mp3rgain.tyna.ninja/security), [docs/security.md](docs/security.md)). mp3rgain is a memory-safe Rust replacement that covers both formats in one tool. It defaults to mp3gain-identical ReplayGain 1.0 values, with BS.1770 loudness (`--rg2` / `--r128`) as an opt-in. [How lossless gain works](https://mp3rgain.tyna.ninja/how-it-works) explains the method.

mp3rgain is not always the right tool:

- FLAC, Ogg, Opus, or WAV files, or a setup where every player honours ReplayGain tags: use [rsgain](https://github.com/complexlogic/rsgain).
- A Windows desktop where you want the reference ReplayGain 2.0 scanner: use [foobar2000](https://www.foobar2000.org/).
- An exact loudness target, where re-encoding is acceptable: use ffmpeg `loudnorm`.
- A DJ library for rekordbox and CDJs: use [Bake'n Deck](https://baken.ravers.workers.dev).

The **[tool comparison](https://mp3rgain.tyna.ninja/vs-mp3gain)** and [docs/COMPARISON.md](docs/COMPARISON.md) cover each of these in detail.

## Documentation

- [CLI Reference](https://mp3rgain.tyna.ninja/docs/cli): options, analysis modes, exit codes, output formats, recipes
- [Install Guide](https://mp3rgain.tyna.ninja/install): all platforms, verification, troubleshooting
- [Desktop App](https://mp3rgain.tyna.ninja/gui): using mp3rgui step by step, its options, coming from MP3Gain
- [How It Works](https://mp3rgain.tyna.ninja/how-it-works): the gain field, 1.5 dB steps, residual tags, undo
- [Migration Guide](docs/migrating-from-mp3gain.md): flag equivalence, substitution patterns, tag layout, beets config
- [Technical Comparison](docs/COMPARISON.md): mp3gain, aacgain, and other ReplayGain tools
- [Compatibility Report](docs/compatibility-report.md): bit-level verification against the original mp3gain
- [Parallel Performance](docs/perf-parallel.md): `-j` / `--threads` design and benchmarks
- [Use Cases](docs/use-cases.md): integration examples (beets, Bake'n Deck, AI agents, etc.)
- [Agent Skill](skills/mp3rgain/SKILL.md): instructions for AI agents that run mp3rgain
- [Audio Hash](docs/audio-hash.md): what `--audio-hash` matches, and its full definition
- [Design Decisions](docs/design-decisions.md): things that look like defects but are deliberate, and where each was decided
- [Security](docs/security.md): memory safety and CVE analysis ([summary on the website](https://mp3rgain.tyna.ninja/security))
- [Roadmap](docs/roadmap.md): development plans
- [Man page](docs/man/mp3rgain.1): installed by the `.deb` packages (apt repository) and the PPA
- [FAQ](https://mp3rgain.tyna.ninja/faq) · [Download Stats](https://m-igashi.github.io/mp3rgain/)

## Contributing

Contributions welcome! See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT License. See [LICENSE](LICENSE).

## See Also

- [Original mp3gain](http://mp3gain.sourceforge.net/)
- [Bake'n Deck (baken)](https://baken.ravers.workers.dev): rekordbox → CDJ prep toolkit for DJs, with mp3rgain built in
