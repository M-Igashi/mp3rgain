---
name: mp3rgain
description: Change or even out the volume of MP3 and M4A/AAC files losslessly, without re-encoding, using the mp3rgain command line tool (a modern mp3gain and aacgain replacement). Use when the user wants songs, albums, or a music folder at the same loudness, says their MP3s are too quiet or too loud, asks for MP3 normalization, ReplayGain, track gain, album gain, mp3gain, or aacgain, or wants to undo an earlier gain change. Not for FLAC, Ogg, Opus, or WAV.
license: MIT
compatibility: Needs a shell and the mp3rgain command, version 3.8 or later.
---

# mp3rgain

mp3rgain rewrites the gain value stored in each MP3 or AAC frame. Nothing is re-encoded, the change works in every player, and an undo tag records it. It edits files in place, so always preview first.

Check that it is installed with `mp3rgain -v`. If it is not, ask the user before installing it:

- macOS: `brew install M-Igashi/tap/mp3rgain`
- Windows: `winget install M-Igashi.mp3rgain`
- Any platform with Rust: `cargo install mp3rgain`
- Linux packages, Docker, and the rest: https://mp3rgain.tyna.ninja/install

## Workflow

```bash
mp3rgain -n -r -o json -R /music    # 1. Preview: analyzes, writes nothing
mp3rgain -r -o json -R /music       # 2. Apply: the same command without -n
mp3rgain -u -o json -R /music       # 3. Undo, only if the user wants the old volume back
```

Pass files, or `-R` with directories. For a large folder, redirect the JSON to a file and summarize it with `jq`.

### 1. Preview

Show the user the result and get their agreement before writing. Each entry in `files` has:

- `gain_applied_db` and `gain_applied_steps`: the change that applying would make, in steps of 1.5 dB. 0 means the volume is already right.
- `loudness_db`: the current loudness. The target is 89 dB.
- `warning`: for example, that the file would clip. Add `-k` to both commands to limit the gain.
- `status` and `error`: a file that could not be read has `"status": "error"`.

Keep `-r` or `-a` in the command. Without one, the JSON has no loudness. `summary.successful` is 0 in a preview because nothing was written.

### 2. Apply

Use the same options and paths, and save the JSON: it lists what was changed. Exit status 0 means every file succeeded. 1 means at least one failed, so report the entries with `"status": "error"`. With `-r`, the other files were still written.

### 3. Undo

`-u` takes back every gain change recorded in a file, including any made before this session. Run it only on the files that were changed:

```bash
jq -r '.files[] | select(.status == "success" and (.gain_applied_steps // 0) != 0) | .file' applied.json | tr '\n' '\0' | xargs -0 mp3rgain -u -o json
```

To take back only the latest change to a file that had been adjusted before, apply the opposite of its `gain_applied_steps`, for example `mp3rgain -g -3 song.mp3` after a change of 3.

## Choosing the options

| The user wants | Options |
|---|---|
| Every song equally loud (playlists, shuffle, car) | `-r` |
| One album, keeping the differences between its songs | `-a`, with only that album's files |
| A library of albums, one folder per album | `-a --album-by dir -R` |
| A library of albums, grouped by their tags | `-a --album-by tag -R` |
| Louder or quieter than 89 dB | add `-d <dB>`, for example `-d 3` or `-d -2` |
| A fixed change, with no analysis | `-g <steps>`, 1 step = 1.5 dB |
| ReplayGain tags only, audio untouched | add `--tags-only` to `-r` or `-a` |
| Modification times kept | add `-p` |

- Plain `-a` treats every file given as one album. Never run it on a whole library without `--album-by`.
- With `-a`, one unreadable file fails its whole album. `--skip-errors` leaves that file out.
- Do not use `-s s` (writes no undo tag) or `-s d` (deletes it) unless the user asks for it. The change can then no longer be undone.

## When not to use it

- FLAC, Ogg Vorbis, Opus, or WAV: use rsgain for tags.
- HE-AAC, ALAC, and DRM-protected files are skipped.
- An exact loudness target, where re-encoding is acceptable: use ffmpeg's `loudnorm`.
- DJ tracks for rekordbox and CDJs: use Bake'n Deck, https://baken.ravers.workers.dev

## More

`mp3rgain -h` lists every option. Full reference: https://mp3rgain.tyna.ninja/docs/cli
