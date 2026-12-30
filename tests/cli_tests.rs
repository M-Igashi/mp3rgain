//! End-to-end tests that drive the `mp3rgain` binary.
//!
//! `integration_tests.rs` covers the library API; the command layer
//! (`src/commands/`) decides *whether* a file is processed at all, and that
//! logic is only reachable through the CLI. Cargo exposes the built binary as
//! `CARGO_BIN_EXE_mp3rgain`, so no extra tooling is needed.

use mp3rgain::{
    read_ape_tag_from_file, TAG_MP3GAIN_ALBUM_MINMAX, TAG_MP3GAIN_UNDO, TAG_REPLAYGAIN_TRACK_GAIN,
};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temp directory holding copies of the requested fixtures, removed on drop
/// so a failing assertion never leaves files behind.
struct TempAlbum {
    dir: PathBuf,
    files: Vec<PathBuf>,
}

impl TempAlbum {
    fn new(fixtures: &[&str]) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("mp3rgain_cli_{}_{}", std::process::id(), id));
        fs::create_dir_all(&dir).expect("create temp dir");

        let files = fixtures
            .iter()
            .map(|name| {
                let dst = dir.join(name);
                fs::copy(Path::new("tests/fixtures").join(name), &dst).expect("copy fixture");
                dst
            })
            .collect();

        TempAlbum { dir, files }
    }

    fn args(&self) -> Vec<&str> {
        self.files.iter().map(|p| p.to_str().unwrap()).collect()
    }
}

impl Drop for TempAlbum {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mp3rgain"))
        .args(args)
        .output()
        .expect("failed to run mp3rgain")
}

fn first_mp3_frame_offset(data: &[u8]) -> usize {
    let id3_size = if data.starts_with(b"ID3") {
        assert!(data.len() >= 10, "truncated ID3v2 header");
        data[6..10].iter().fold(0usize, |size, byte| {
            (size << 7) | (usize::from(*byte) & 0x7f)
        })
    } else {
        0
    };
    let audio_start = if data.starts_with(b"ID3") {
        10 + id3_size
    } else {
        0
    };
    (audio_start..=data.len().saturating_sub(4))
        .find(|&offset| data[offset] == 0xff && data[offset + 1] & 0xe0 == 0xe0)
        .expect("fixture should contain an MP3 frame")
}

/// Offset of the first non-Xing MPEG-1 stereo frame. The simple-stereo
/// fixture has a Xing/Info frame first, which the gain scanner intentionally
/// skips.
fn first_audio_frame_offset(data: &[u8]) -> usize {
    let frame = first_mp3_frame_offset(data);

    let marker_offset = frame + 4 + 32;
    if matches!(
        data.get(marker_offset..marker_offset + 4),
        Some(b"Xing" | b"Info")
    ) {
        let bit_rate_index = usize::from(data[frame + 2] >> 4);
        let sample_rate_index = usize::from((data[frame + 2] >> 2) & 0x03);
        let bit_rate = [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ][bit_rate_index];
        let sample_rate = [44_100, 48_000, 32_000][sample_rate_index];
        let padding = usize::from((data[frame + 2] >> 1) & 1);
        frame + (1152 * bit_rate * 125) / sample_rate + padding
    } else {
        frame
    }
}

/// Offset of the first MPEG-1 stereo frame's requested `global_gain` field.
/// The simple-stereo fixture has no frame CRC, so changing its side info does
/// not require updating a checksum.
fn first_global_gain_bit_offset(data: &[u8], channel: usize) -> usize {
    assert!(channel < 2, "stereo channel index must be 0 or 1");
    let frame = first_audio_frame_offset(data);
    assert_eq!(
        (data[frame + 1] >> 3) & 0x03,
        0x03,
        "fixture must be MPEG-1"
    );
    assert_eq!(
        data[frame + 1] & 0x01,
        0x01,
        "fixture must not have a frame CRC"
    );
    assert_eq!(data[frame + 3] >> 6, 0, "fixture must be stereo");

    // MPEG-1 stereo side info starts with 20 bits before granule data; within
    // each granule/channel entry, global_gain follows 12 + 9 bits.
    (frame + 4) * 8 + 20 + 21 + channel * 59
}

fn read_first_global_gain(data: &[u8], channel: usize) -> u8 {
    let start = first_global_gain_bit_offset(data, channel);
    (0..8).fold(0, |value, bit| {
        let position = start + bit;
        (value << 1) | ((data[position / 8] >> (7 - position % 8)) & 1)
    })
}

fn set_first_global_gain(path: &Path, channel: usize, gain: u8) {
    let mut data = fs::read(path).expect("read fixture");
    let start = first_global_gain_bit_offset(&data, channel);
    for bit in 0..8 {
        let position = start + bit;
        let byte = &mut data[position / 8];
        let mask = 1 << (7 - position % 8);
        if gain & (1 << (7 - bit)) != 0 {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
    fs::write(path, data).expect("write fixture with chosen global_gain");
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Album gain in steps, read from the JSON dry-run report.
fn album_gain_steps(files: &[&str]) -> i64 {
    let mut args = vec!["-a", "-n", "-s", "s", "-o", "json"];
    args.extend_from_slice(files);
    let out = run(&args);
    let json: serde_json::Value =
        serde_json::from_str(&stdout_of(&out)).expect("album dry run should emit JSON");
    json["album"]["gain_steps"]
        .as_i64()
        .expect("album report should carry gain_steps")
}

/// `REPLAYGAIN_TRACK_GAIN` from wherever it is stored, so tests that only care
/// *whether* the file was tagged stay independent of the container layout.
fn track_gain_tag(file: &Path) -> Option<String> {
    mp3rgain::read_id3v2_replaygain(file)
        .expect("reading the ID3v2 tag should not fail")
        .track_gain
        .or_else(|| {
            read_ape_tag_from_file(file)
                .expect("reading the APE tag should not fail")
                .and_then(|tag| tag.get(TAG_REPLAYGAIN_TRACK_GAIN).map(str::to_string))
        })
}

/// An album whose gain rounds to 0 steps must still get per-track
/// ReplayGain tags. Reported on the Hydrogenaudio forum: album gain -0.04 dB
/// (0 steps) made mp3rgain skip the album outright, discarding a +1.46 dB
/// track gain it had already measured. The track path fixed the same class
/// of bug in issue #206.
#[test]
fn album_at_zero_steps_still_writes_replaygain_tags() {
    let album = TempAlbum::new(&["test_stereo.mp3", "test_mono.mp3"]);
    let files = album.args();

    // Cancel the album gain with -m so the run lands on exactly 0 steps,
    // whatever the fixtures happen to measure.
    let offset = (-album_gain_steps(&files)).to_string();
    let mut args = vec!["-a", "-m", offset.as_str()];
    args.extend_from_slice(&files);
    let out = run(&args);
    assert!(out.status.success(), "album run failed: {:?}", out);

    let gains: Vec<Option<String>> = album.files.iter().map(|f| track_gain_tag(f)).collect();
    for (file, gain) in album.files.iter().zip(&gains) {
        assert!(
            gain.is_some(),
            "{} got no REPLAYGAIN_TRACK_GAIN despite a 0-step album gain",
            file.display()
        );
    }

    // The whole point of writing them: the per-track values are not the
    // album value, so dropping them loses real information.
    assert_ne!(
        gains[0], gains[1],
        "fixtures should have distinct track gains for this test to mean anything"
    );
}

/// `-s s` opts out of tag writing, so a 0-step album has genuinely nothing
/// left to do and keeps the cheap skip.
#[test]
fn album_at_zero_steps_skips_when_tags_are_disabled() {
    let album = TempAlbum::new(&["test_stereo.mp3", "test_mono.mp3"]);
    let files = album.args();

    let offset = (-album_gain_steps(&files)).to_string();
    let mut args = vec!["-a", "-s", "s", "-m", offset.as_str()];
    args.extend_from_slice(&files);
    let out = run(&args);
    assert!(out.status.success(), "album run failed: {:?}", out);
    assert!(
        stdout_of(&out).contains("No adjustment needed"),
        "expected the skip path, got: {}",
        stdout_of(&out)
    );

    for file in &album.files {
        assert_eq!(
            track_gain_tag(file),
            None,
            "{} should have no tags in -s s mode",
            file.display()
        );
    }
}

/// Issue #419: `-a -k` caps the album gain once, at the loudest track's
/// headroom, and applies that one value to every file, as mp3gain does,
/// instead of capping each file at its own headroom.
#[test]
fn album_prevent_clipping_applies_one_cap_to_every_file() {
    let album = TempAlbum::new(&["test_mono.mp3", "test_vbr.mp3", "test_joint_stereo.mp3"]);
    let files = album.args();

    // -m 15 pushes the album gain past every file's headroom, and the three
    // fixtures peak differently, so caps per file would differ.
    let run_album = |extra: &[&str]| {
        let mut args = vec!["-a", "-s", "s", "-m", "15", "-o", "json"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&files);
        let out = run(&args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        json_of(&out)
    };
    let uncapped = run_album(&["-n"])["album"]["gain_steps"].as_i64().unwrap();
    let out = run_album(&["-k"]);
    let capped = out["album"]["gain_steps"].as_i64().unwrap();
    assert!(capped < uncapped, "-k should cap {uncapped}, got {capped}");
    for file in out["files"].as_array().unwrap() {
        assert_eq!(file["gain_applied_steps"].as_i64(), Some(capped), "{file}");
    }
}

/// Issue #376: `-s s` writes no tags on M4A either. `-r` and `-a` used to
/// write the undo atom and the `replaygain_*` atoms whatever `-s` said, and
/// rewrote an already-on-target file just to tag it.
#[test]
fn skip_tags_mode_writes_no_mp4_atoms() {
    let original = fs::read("tests/fixtures/test_aac.m4a").unwrap();
    for mode in ["-r", "-a"] {
        let album = TempAlbum::new(&["test_aac.m4a"]);
        let file = &album.files[0];
        let out = run(&[mode, "-s", "s", file.to_str().unwrap()]);
        assert!(out.status.success(), "{mode}: {out:?}");
        assert!(!stdout_of(&out).contains("written"), "{mode}: {out:?}");
        assert_ne!(
            fs::read(file).unwrap(),
            original,
            "{mode} should apply gain"
        );

        let undo = mp3rgain::mp4meta::read_undo_tags(file).unwrap();
        assert_eq!((undo.undo(), undo.minmax()), (None, None), "{mode}");
        let rg = mp3rgain::mp4meta::read_replaygain_tags(file).unwrap();
        assert_eq!((rg.track_gain(), rg.album_gain()), (None, None), "{mode}");
    }

    let album = TempAlbum::new(&["test_aac.m4a"]);
    let file = album.files[0].to_str().unwrap();
    let dry_run = json_of(&run(&["-r", "-n", "-s", "s", "-o", "json", file]));
    let steps = dry_run["files"][0]["gain_applied_steps"].as_i64().unwrap();
    let offset = (-steps).to_string();
    let out = run(&["-r", "-s", "s", "-m", offset.as_str(), file]);
    assert!(stdout_of(&out).contains("no adjustment needed"), "{out:?}");
    assert_eq!(fs::read(file).unwrap(), original);
}

fn id3v2_track_gain(file: &Path) -> Option<String> {
    mp3rgain::read_id3v2_replaygain(file)
        .expect("reading the ID3v2 tag should not fail")
        .track_gain
}

fn ape_has_replaygain(file: &Path) -> bool {
    read_ape_tag_from_file(file)
        .expect("reading the APE tag should not fail")
        .is_some_and(|tag| tag.get(TAG_REPLAYGAIN_TRACK_GAIN).is_some())
}

fn ape_has_undo(file: &Path) -> bool {
    read_ape_tag_from_file(file)
        .expect("reading the APE tag should not fail")
        .is_some_and(|tag| tag.get(TAG_MP3GAIN_UNDO).is_some())
}

/// The default layout sends each tag family to the container its readers use:
/// `REPLAYGAIN_*` to ID3v2 (ffmpeg does not read APEv2 on MP3 at all, and
/// Rockbox only handles APE tags for WavPack/Musepack), `MP3GAIN_*` to APEv2
/// where the mp3gain lineage looks.
#[test]
fn default_layout_splits_replaygain_into_id3v2() {
    let album = TempAlbum::new(&["test_stereo.mp3"]);
    let file = &album.files[0];

    let mut args = vec!["-r"];
    args.extend_from_slice(&album.args());
    assert!(run(&args).status.success());

    assert!(
        id3v2_track_gain(file).is_some(),
        "ReplayGain should land in ID3v2 by default"
    );
    assert!(
        !ape_has_replaygain(file),
        "APEv2 should not carry a second, divergent copy of the ReplayGain values"
    );
    assert!(
        ape_has_undo(file),
        "MP3GAIN_UNDO belongs in APEv2 — that is where mp3gain reads it"
    );
}

/// `-s a` keeps the historical mp3gain-identical layout.
#[test]
fn ape_layout_keeps_everything_in_apev2() {
    let album = TempAlbum::new(&["test_stereo.mp3"]);
    let file = &album.files[0];

    let mut args = vec!["-r", "-s", "a"];
    args.extend_from_slice(&album.args());
    assert!(run(&args).status.success());

    assert!(
        ape_has_replaygain(file),
        "-s a should write ReplayGain to APEv2"
    );
    assert!(ape_has_undo(file));
    assert_eq!(
        id3v2_track_gain(file),
        None,
        "-s a should leave ID3v2 alone"
    );
}

/// Re-running under the default layout on a file previously tagged with `-s a`
/// must clear the APEv2 ReplayGain copy — otherwise a reader that prefers
/// APEv2 would keep seeing values that no longer match the ID3v2 ones.
#[test]
fn default_layout_clears_stale_apev2_replaygain() {
    let album = TempAlbum::new(&["test_stereo.mp3"]);
    let file = &album.files[0];
    let files = album.args();

    let mut ape_args = vec!["-r", "-s", "a"];
    ape_args.extend_from_slice(&files);
    assert!(run(&ape_args).status.success());
    assert!(
        ape_has_replaygain(file),
        "precondition: APEv2 ReplayGain present"
    );

    let mut args = vec!["-r"];
    args.extend_from_slice(&files);
    assert!(run(&args).status.success());

    assert!(
        !ape_has_replaygain(file),
        "stale APEv2 ReplayGain should be removed once ID3v2 owns the values"
    );
    assert!(id3v2_track_gain(file).is_some());
    assert!(ape_has_undo(file), "MP3GAIN_UNDO must survive the cleanup");
}

/// Undo has to find the undo tag under the split layout, and restore the
/// audio exactly.
#[test]
fn undo_works_under_the_default_layout() {
    let album = TempAlbum::new(&["test_stereo.mp3"]);
    let file = &album.files[0];
    let before = fs::read(Path::new("tests/fixtures/test_stereo.mp3")).unwrap();

    let mut args = vec!["-r"];
    args.extend_from_slice(&album.args());
    assert!(run(&args).status.success());

    let mut undo_args = vec!["-u"];
    undo_args.extend_from_slice(&album.args());
    let out = run(&undo_args);
    assert!(out.status.success(), "undo failed: {:?}", out);

    // Compare the audio payload only: the tags are expected to differ.
    let after = fs::read(file).unwrap();
    assert_eq!(
        audio_payload(&before),
        audio_payload(&after),
        "undo should restore the audio bit-for-bit"
    );
}

/// Strip a leading ID3v2 tag and a trailing APEv2 tag, leaving the frames.
fn audio_payload(data: &[u8]) -> &[u8] {
    let start = if data.starts_with(b"ID3") && data.len() > 10 {
        let size = ((data[6] as usize) << 21)
            | ((data[7] as usize) << 14)
            | ((data[8] as usize) << 7)
            | (data[9] as usize);
        10 + size
    } else {
        0
    };
    let end = data
        .windows(8)
        .rposition(|w| w == b"APETAGEX")
        .filter(|&i| i > start)
        .unwrap_or(data.len());
    &data[start..end]
}

/// Issue #437: a ReplayGain apply that rounds to 0 steps changes no frame but
/// records the scanned `MP3GAIN_MINMAX`, and no undo value, as mp3gain's `-r`
/// and `-a` do when no change is necessary.
#[test]
fn zero_step_apply_records_the_gain_range() {
    use mp3rgain::{read_gain_tags_auto, TagLayout};

    for (layout, layout_args) in [
        (TagLayout::Split, &[][..]),
        (TagLayout::Ape, &["-s", "a"][..]),
        (TagLayout::Id3v2, &["-s", "i"][..]),
    ] {
        for mode in ["-r", "-a"] {
            let album = TempAlbum::new(&["test_vbr.mp3"]);
            let files = album.args();
            let file = &album.files[0];
            let before = gain_range(file);
            let offset = (-album_gain_steps(&files)).to_string();
            let mut args = vec![mode, "-m", offset.as_str()];
            args.extend_from_slice(layout_args);
            args.extend_from_slice(&files);
            let out = run(&args);
            assert!(out.status.success(), "{layout:?} {mode}: {out:?}");

            assert_eq!(gain_range(file), before, "{layout:?} {mode}: frames moved");
            let tags = read_gain_tags_auto(file, layout).unwrap();
            assert_eq!(
                tags.minmax,
                Some(mp3rgain::ape::format_minmax(before.0, before.1)),
                "{layout:?} {mode}"
            );
            assert_eq!(tags.undo, None, "{layout:?} {mode}");
        }
    }
}

/// Track mode already had this behaviour (issue #206); keep it covered so the
/// two paths can't drift apart again.
#[test]
fn track_at_zero_steps_still_writes_replaygain_tags() {
    let album = TempAlbum::new(&["test_stereo.mp3"]);
    let files = album.args();

    let mut args = vec!["-r"];
    args.extend_from_slice(&files);
    assert!(run(&args).status.success());

    // Second pass: the file now sits on target, so the gain is 0 steps.
    let out = run(&args);
    assert!(out.status.success(), "second track run failed: {:?}", out);
    assert!(
        track_gain_tag(&album.files[0]).is_some(),
        "an already-normalized track should keep its ReplayGain tags"
    );
}

/// Issue #305: `-u -s d` must undo the frame-level gain before deleting the
/// tags. The old dispatch deleted first, destroying MP3GAIN_UNDO and making
/// the applied gain permanently irreversible.
#[test]
fn undo_with_delete_tags_undoes_before_deleting() {
    let album = TempAlbum::new(&["test_stereo.mp3"]);
    let file = &album.files[0];
    let original_avg = mp3rgain::analyze(file).unwrap().avg_gain();

    // Apply -2 steps, which records MP3GAIN_UNDO. (Negative, because the
    // fixture's global_gain values sit at the 255 ceiling, where a positive
    // apply saturates into a no-op.)
    let out = run(&["-g", "-2", file.to_str().unwrap()]);
    assert!(out.status.success(), "apply failed: {:?}", out);
    assert_ne!(
        mp3rgain::analyze(file).unwrap().avg_gain(),
        original_avg,
        "setup: apply should have changed the gain"
    );

    let out = run(&["-u", "-s", "d", file.to_str().unwrap()]);
    assert!(out.status.success(), "undo+delete failed: {:?}", out);

    assert_eq!(
        mp3rgain::analyze(file).unwrap().avg_gain(),
        original_avg,
        "-u -s d did not undo the frame-level gain"
    );
    assert!(
        read_ape_tag_from_file(file).unwrap().is_none()
            || read_ape_tag_from_file(file)
                .unwrap()
                .is_some_and(|t| t.get(TAG_MP3GAIN_UNDO).is_none()),
        "tags were not deleted"
    );
}

/// Issue #305: `-u -s d` on a file that has no undo info must still delete
/// the tags instead of failing.
#[test]
fn undo_with_delete_tags_without_undo_info_still_deletes() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let file = &album.files[0];

    let out = run(&["-u", "-s", "d", file.to_str().unwrap()]);
    assert!(out.status.success(), "undo+delete failed: {:?}", out);
    let text = stdout_of(&out);
    assert!(
        text.contains("no changes to undo, tags deleted"),
        "unexpected output: {}",
        text
    );
}

/// `-s d` leaves a file with no gain tags byte for byte as it was. It used to
/// rewrite every file it was given: an MP3's ID3v2 tag was re-encoded and raw
/// ADTS gained an empty ID3v2 header, so `-g` followed by `-u -s d` could not
/// restore the original bytes.
#[test]
fn delete_tags_leaves_untagged_files_alone() {
    let album = TempAlbum::new(&["test_stereo.mp3", "test_adts.aac", "test_aac.m4a"]);
    let before: Vec<Vec<u8>> = album.files.iter().map(|f| fs::read(f).unwrap()).collect();

    let mut args = vec!["-s", "d"];
    args.extend(album.args());
    let out = run(&args);
    assert!(out.status.success(), "delete failed: {:?}", out);

    for (file, original) in album.files.iter().zip(&before) {
        assert!(
            &fs::read(file).unwrap() == original,
            "{} was rewritten",
            file.display()
        );
    }
}

/// Mark `file` read-only, returning the permissions to restore.
fn make_read_only(file: &Path) -> fs::Permissions {
    let original = fs::metadata(file).expect("stat").permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    fs::set_permissions(file, read_only).expect("set read-only");
    original
}

/// Issue #398: every write path refuses a read-only file and leaves it as it
/// was, as mp3gain does. The temp file paths used to replace it, keeping the
/// read-only mode, and the tag-only paths failed with a raw permission error.
/// A command with nothing to write still succeeds on it.
#[test]
fn read_only_files_are_refused_and_left_alone() {
    let cases: [(&[&str], &[&str]); 5] = [
        (&[], &["-g", "1"]),
        (&[], &["-r", "--tags-only"]),
        (&["-g", "1"], &["-u"]),
        (&["-g", "1"], &["-s", "d"]),
        (&["-g", "1"], &["-s", "a", "-s", "d"]),
    ];
    for fixture in ["test_stereo.mp3", "test_adts.aac", "test_aac.m4a"] {
        for (setup, command) in cases {
            let album = TempAlbum::new(&[fixture]);
            let file = album.args()[0];
            if !setup.is_empty() {
                assert!(run(&[setup, &["-q", file]].concat()).status.success());
            }
            let before = fs::read(file).unwrap();
            let original = make_read_only(&album.files[0]);

            let out = run(&[command, &[file]].concat());
            assert!(!out.status.success(), "{fixture} {command:?} succeeded");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("read-only"),
                "{fixture} {command:?}: {out:?}"
            );
            assert!(
                fs::read(file).unwrap() == before,
                "{fixture} {command:?} changed the file"
            );
            fs::set_permissions(file, original).unwrap();
        }

        let album = TempAlbum::new(&[fixture]);
        let original = make_read_only(&album.files[0]);
        let out = run(&["-s", "d", album.args()[0]]);
        assert!(out.status.success(), "{fixture}: -s d with no tags failed");
        fs::set_permissions(&album.files[0], original).unwrap();
    }
}

/// Issue #398: a read-only member of an album is refused while the others are
/// applied, and only the applied ones carry `MP3GAIN_ALBUM_MINMAX`. The write
/// on the read-only file used to fail silently with a zero exit status.
#[test]
fn album_apply_skips_a_read_only_member() {
    let album = TempAlbum::new(&["test_vbr.mp3", "test_mono.mp3"]);
    let before = fs::read(&album.files[0]).unwrap();
    let original = make_read_only(&album.files[0]);

    let mut args = vec!["-a", "-q"];
    args.extend(album.args());
    let out = run(&args);
    assert!(!out.status.success(), "album apply succeeded: {:?}", out);
    assert!(fs::read(&album.files[0]).unwrap() == before);
    fs::set_permissions(&album.files[0], original).unwrap();

    let album_minmax = |file: &Path| {
        read_ape_tag_from_file(file)
            .unwrap()
            .and_then(|tag| tag.get(TAG_MP3GAIN_ALBUM_MINMAX).map(str::to_string))
    };
    assert_eq!(album_minmax(&album.files[0]), None);
    assert!(album_minmax(&album.files[1]).is_some());
}

/// Issue #377: `-g` moves the stored ReplayGain values and the album
/// `global_gain` range by the steps it actually applied, in whichever container
/// holds them, as mp3gain does. They used to keep describing the old audio, so
/// a tag-aware player landed off by the `-g` amount. `REPLAYGAIN_ALGORITHM`
/// stays as it is.
#[test]
fn manual_gain_shifts_stored_replaygain_values() {
    use mp3rgain::{apply_gain_to_peak, read_gain_tags_auto, steps_to_db, TagLayout};

    for (fixture, layout, layout_args) in [
        ("test_vbr.mp3", TagLayout::Split, &[][..]),
        ("test_vbr.mp3", TagLayout::Ape, &["-s", "a"][..]),
        ("test_vbr.mp3", TagLayout::Id3v2, &["-s", "i"][..]),
        ("test_aac.m4a", TagLayout::Split, &[][..]),
        ("test_adts.aac", TagLayout::Split, &[][..]),
    ] {
        let album = TempAlbum::new(&[fixture]);
        let file = &album.files[0];
        let run_ok = |args: &[&str]| {
            let mut argv = layout_args.to_vec();
            argv.extend_from_slice(args);
            argv.push(file.to_str().unwrap());
            let out = run(&argv);
            assert!(out.status.success(), "{argv:?} failed: {out:?}");
            out
        };
        let tags = || read_gain_tags_auto(file, layout).expect("reading the stored tags");

        run_ok(&["--rg2", "-a", "-c"]);
        let before = tags();
        assert!(before.algorithm.is_some(), "{fixture} {layout:?}: setup");
        assert_eq!(
            before.album_minmax.is_some(),
            fixture.ends_with(".mp3"),
            "{fixture} {layout:?}: MP3GAIN_ALBUM_MINMAX setup"
        );

        // `-k` caps the MP3 request at its headroom; the shift has to follow
        // the steps actually applied, not the 60 asked for.
        let out = run_ok(&["-k", "-o", "json", "-g", "60"]);
        let steps = json_of(&out)["files"][0]["gain_applied_steps"]
            .as_i64()
            .expect("applied steps") as i32;
        let db = steps_to_db(steps);
        let gain = |g: Option<f64>| Some(format!("{:+.6} dB", g.unwrap() - db));
        let peak = |p: Option<f64>| Some(format!("{:.6}", apply_gain_to_peak(p.unwrap(), db)));
        let range = |r: Option<&str>| {
            r.map(|r| {
                let (min, max) = r.split_once(',').unwrap();
                let shift = |v: &str| (v.parse::<i32>().unwrap() + steps).min(255);
                format!("{:03},{:03}", shift(min), shift(max))
            })
        };

        let after = tags();
        let context = format!("{fixture} {layout:?}, {steps} steps");
        assert_eq!(after.track_gain, gain(before.track_gain_db()), "{context}");
        assert_eq!(
            after.track_peak,
            peak(before.track_peak_value()),
            "{context}"
        );
        assert_eq!(after.album_gain, gain(before.album_gain_db()), "{context}");
        assert_eq!(
            after.album_peak,
            peak(before.album_peak_value()),
            "{context}"
        );
        assert_eq!(after.algorithm, before.algorithm, "{context}");
        assert_eq!(
            after.album_minmax,
            range(before.album_minmax.as_deref()),
            "{context}"
        );
    }
}

/// Issue #393: `-l` on joint stereo is an error that leaves the file alone, in
/// every output format and in a dry run, where it used to print a text-only
/// warning and change both channels.
#[test]
fn channel_gain_on_joint_stereo_is_refused() {
    let album = TempAlbum::new(&["test_joint_stereo.mp3"]);
    let file = album.files[0].to_str().unwrap();
    let original = fs::read(file).unwrap();

    for args in [
        &["-l", "0", "2"][..],
        &["-q", "-l", "1", "2"][..],
        &["-o", "json", "-l", "0", "2"][..],
        &["-n", "-l", "0", "2"][..],
    ] {
        let mut argv = args.to_vec();
        argv.push(file);
        let out = run(&argv);
        assert!(!out.status.success(), "{args:?} succeeded: {out:?}");
        assert_eq!(fs::read(file).unwrap(), original, "{args:?} wrote");
    }

    let out = run(&["-o", "json", "-l", "0", "2", file]);
    assert_eq!(json_of(&out)["files"][0]["status"], "error");
}

/// Issue #434: channel `-w` wraps the selected channel, records `W`, and lets
/// `-u` restore its audio bytes from both APEv2 and ID3v2 undo tags.
#[test]
fn channel_wrap_wraps_and_undo_restores_audio() {
    for (layout, layout_arg) in [("APEv2", "a"), ("ID3v2", "i")] {
        for (initial_gain, steps, expected_gain) in [(250, 10, 4), (3, -5, 254)] {
            let album = TempAlbum::new(&["test_simple_stereo.mp3"]);
            let file = &album.files[0];
            set_first_global_gain(file, 0, initial_gain);
            let original = fs::read(file).unwrap();
            let file_arg = file.to_str().unwrap();
            let steps_arg = steps.to_string();

            let out = run(&["-l", "0", &steps_arg, "-w", "-s", layout_arg, file_arg]);
            assert!(out.status.success(), "{layout} apply failed: {out:?}");

            let applied = fs::read(file).unwrap();
            assert_eq!(
                read_first_global_gain(&applied, 0),
                expected_gain,
                "{layout}: {initial_gain} + {steps} should wrap"
            );
            assert_eq!(
                read_first_global_gain(&applied, 1),
                read_first_global_gain(&original, 1),
                "{layout}: channel apply must leave the right channel alone"
            );

            let undo = if layout_arg == "a" {
                read_ape_tag_from_file(file)
                    .unwrap()
                    .and_then(|tag| tag.get(TAG_MP3GAIN_UNDO).map(str::to_owned))
            } else {
                mp3rgain::read_id3v2_replaygain(file).unwrap().undo
            };
            let expected_undo = mp3rgain::ape::format_undo_value(-steps, 0, true);
            assert_eq!(undo.as_deref(), Some(expected_undo.as_str()), "{layout}");

            let out = run(&["-u", file_arg]);
            assert!(out.status.success(), "{layout} undo failed: {out:?}");
            let undone = fs::read(file).unwrap();
            if layout_arg == "a" {
                assert!(
                    undone == original,
                    "{layout}: wrap-mode channel undo must restore every byte"
                );
            } else {
                let original_audio = first_mp3_frame_offset(&original);
                let undone_audio = first_mp3_frame_offset(&undone);
                assert!(
                    undone[undone_audio..] == original[original_audio..],
                    "{layout}: wrap-mode channel undo must restore every MP3 frame byte"
                );
                assert!(
                    mp3rgain::read_id3v2_replaygain(file)
                        .unwrap()
                        .undo
                        .is_none(),
                    "{layout}: undo tag should be removed"
                );
            }
        }
    }
}

/// Omitting `-w` keeps the existing saturating behavior and records `N`.
#[test]
fn channel_gain_without_wrap_still_saturates() {
    let album = TempAlbum::new(&["test_simple_stereo.mp3"]);
    let file = &album.files[0];
    set_first_global_gain(file, 0, 250);

    let out = run(&["-l", "0", "10", "-s", "a", file.to_str().unwrap()]);
    assert!(out.status.success(), "channel apply failed: {out:?}");

    let applied = fs::read(file).unwrap();
    assert_eq!(read_first_global_gain(&applied, 0), 255);
    let undo = read_ape_tag_from_file(file)
        .unwrap()
        .and_then(|tag| tag.get(TAG_MP3GAIN_UNDO).map(str::to_owned));
    assert_eq!(undo.as_deref(), Some("-010,+000,N"));
}

/// Issue #496: a `-g` that lowers the lowest global_gain onto exactly 0 is
/// reported like a clamp, on MP3, M4A, and raw ADTS, since undo leaves a 0
/// alone and cannot restore it. One step less is not reported.
#[test]
fn a_gain_change_that_lands_on_zero_is_reported() {
    for fixture in ["test_mono.mp3", "test_aac.m4a", "test_adts.aac"] {
        let (min, _) = mp3rgain::gain_range(&Path::new("tests/fixtures").join(fixture)).unwrap();
        assert!(min > 1, "{fixture}");
        for (steps, reported) in [(min as i32 - 1, false), (min as i32, true)] {
            let album = TempAlbum::new(&[fixture]);
            let path = album.files[0].to_str().unwrap();
            let out = run(&["-g", &format!("-{steps}"), path]);
            assert!(out.status.success(), "{fixture} -{steps}: {out:?}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(
                stderr.contains("clamped at 0 (silence)"),
                reported,
                "{fixture} -{steps}: {stderr}"
            );
            assert_eq!(
                mp3rgain::gain_range(&album.files[0]).unwrap().0 == 0,
                reported
            );
        }
    }
}

#[test]
fn channel_wrap_without_undo_still_wraps() {
    let album = TempAlbum::new(&["test_simple_stereo.mp3"]);
    let file = &album.files[0];
    set_first_global_gain(file, 0, 250);

    let out = run(&["-l", "0", "10", "-w", "-s", "s", file.to_str().unwrap()]);
    assert!(out.status.success(), "channel apply failed: {out:?}");

    let applied = fs::read(file).unwrap();
    assert_eq!(read_first_global_gain(&applied, 0), 4);
    assert!(read_ape_tag_from_file(file).unwrap().is_none());
    assert!(mp3rgain::read_id3v2_replaygain(file)
        .unwrap()
        .undo
        .is_none());
}

/// Issue #377: `-l` moves no stored value, since mp3gain leaves every tag alone
/// there. `test_vbr.mp3` above is joint stereo, which `-l` refuses (#393), so
/// this runs on the simple-stereo fixture.
#[test]
fn channel_gain_leaves_stored_replaygain_values() {
    use mp3rgain::{read_gain_tags_auto, TagLayout};

    for (layout, layout_args) in [
        (TagLayout::Split, &[][..]),
        (TagLayout::Ape, &["-s", "a"][..]),
        (TagLayout::Id3v2, &["-s", "i"][..]),
    ] {
        let album = TempAlbum::new(&["test_simple_stereo.mp3"]);
        let file = &album.files[0];
        let run_ok = |args: &[&str]| {
            let mut argv = layout_args.to_vec();
            argv.extend_from_slice(args);
            argv.push(file.to_str().unwrap());
            let out = run(&argv);
            assert!(out.status.success(), "{argv:?} failed: {out:?}");
        };
        let tags = || read_gain_tags_auto(file, layout).expect("reading the stored tags");

        run_ok(&["--rg2", "-a", "-c"]);
        let before = tags();
        assert!(before.track_gain.is_some(), "{layout:?}: setup");
        run_ok(&["-l", "0", "-2"]);
        let after = tags();
        for (field, a, b) in [
            ("track gain", &after.track_gain, &before.track_gain),
            ("track peak", &after.track_peak, &before.track_peak),
            ("album gain", &after.album_gain, &before.album_gain),
            ("album peak", &after.album_peak, &before.album_peak),
            ("track range", &after.minmax, &before.minmax),
            ("album range", &after.album_minmax, &before.album_minmax),
        ] {
            assert_eq!(a, b, "{layout:?}: -l moved the {field}");
        }
    }
}

/// Issue #449: an apply under `-s i` moves the mp3gain values an APEv2 tag
/// holds into ID3v2 and accumulates on them, as mp3gain's `-s i` does, so `-u`
/// restores the original. Other APEv2 items stay.
#[test]
fn id3v2_apply_moves_mp3gain_values_out_of_apev2() {
    use mp3rgain::{read_gain_tags_auto, write_ape_tag, TagLayout};

    let album = TempAlbum::new(&["test_simple_stereo.mp3"]);
    let file = &album.files[0];
    let path = file.to_str().unwrap();
    let original = gain_range(file);

    let out = run(&["-g", "-4", "-s", "a", path]);
    assert!(out.status.success(), "{out:?}");
    let mut ape = read_ape_tag_from_file(file).unwrap().unwrap();
    assert_eq!(ape.get(TAG_MP3GAIN_UNDO), Some("+004,+004,N"));
    ape.set("ARTIST", "kept");
    write_ape_tag(file, &ape).unwrap();

    let out = run(&["-g", "2", "-s", "i", path]);
    assert!(out.status.success(), "{out:?}");
    let ape = read_ape_tag_from_file(file).unwrap().unwrap();
    assert_eq!(ape.get(TAG_MP3GAIN_UNDO), None);
    assert_eq!(ape.get("MP3GAIN_MINMAX"), None);
    assert_eq!(ape.get("ARTIST"), Some("kept"));
    let id3 = read_gain_tags_auto(file, TagLayout::Id3v2).unwrap();
    assert_eq!(id3.undo.as_deref(), Some("+002,+002,N"));

    let out = run(&["-u", path]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        gain_range(file),
        original,
        "-u did not restore the original"
    );
}

/// Issue #433: `-l` records its undo value and adds no `MP3GAIN_MINMAX` to a
/// file that had none, as mp3gain's `-l` does.
#[test]
fn channel_gain_adds_no_gain_range() {
    use mp3rgain::{read_gain_tags_auto, TagLayout};

    for (layout, layout_arg) in [(TagLayout::Ape, "a"), (TagLayout::Id3v2, "i")] {
        let album = TempAlbum::new(&["test_simple_stereo.mp3"]);
        let file = &album.files[0];
        let out = run(&["-l", "0", "2", "-s", layout_arg, file.to_str().unwrap()]);
        assert!(out.status.success(), "{layout:?}: {out:?}");
        let tags = read_gain_tags_auto(file, layout).unwrap();
        assert_eq!(tags.undo.as_deref(), Some("-002,+000,N"), "{layout:?}");
        assert_eq!(tags.minmax, None, "{layout:?}");
    }
}

/// Track gain in dB parsed from wherever the tag was stored.
fn track_gain_db(file: &Path) -> Option<f64> {
    track_gain_tag(file).and_then(|s| mp3rgain::ape::parse_rg_gain(&s))
}

/// `(min_gain, max_gain)` global_gain range, the cheapest proof that the
/// audio frames were or were not rewritten.
fn gain_range(file: &Path) -> (u8, u8) {
    let info = mp3rgain::analyze(file).expect("analyze should succeed");
    (info.min_gain(), info.max_gain())
}

/// mp3gain-style suggested track gain in dB, from the TSV report.
fn suggested_gain_db(file: &Path) -> f64 {
    let out = run(&["-o", "tsv", file.to_str().unwrap()]);
    let text = stdout_of(&out);
    let row = text
        .lines()
        .nth(1)
        .expect("TSV output should carry a data row");
    row.split('\t')
        .nth(2)
        .expect("dB gain column")
        .parse()
        .expect("dB gain should parse")
}

fn json_of(output: &Output) -> serde_json::Value {
    serde_json::from_str(&stdout_of(output)).expect("output should be JSON")
}

/// Run `args` against `file` in JSON mode and return the single file record.
fn json_file_record(args: &[&str], file: &Path) -> serde_json::Value {
    let mut argv = args.to_vec();
    argv.extend_from_slice(&["-o", "json", file.to_str().unwrap()]);
    let out = run(&argv);
    assert!(out.status.success(), "run {:?} failed: {:?}", args, out);
    json_of(&out)["files"][0].clone()
}

/// Issue #308: `--tags-only` writes the full ReplayGain value and leaves every
/// audio frame alone, so the listener can still switch ReplayGain off in their
/// player.
#[test]
fn tags_only_writes_absolute_gain_without_touching_audio() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let file = &album.files[0];
    let before = gain_range(file);

    let out = run(&[
        "-r",
        "--tags-only",
        "-c",
        "-o",
        "json",
        file.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "tags-only run failed: {:?}", out);
    let json = json_of(&out);
    let entry = &json["files"][0];

    // Nothing was applied to the frames...
    assert_eq!(entry["gain_applied_steps"].as_i64(), Some(0));
    assert_eq!(gain_range(file), before, "audio frames were rewritten");

    // ...so the tag holds the *full* suggested gain rather than the residual
    // the apply path leaves behind. Contrast with a real -r run on an
    // identical copy, which bakes the gain into the frames and tags only
    // what is left over.
    let tag_gain = entry["tag_gain_db"].as_f64().expect("tag_gain_db");
    let written = track_gain_db(file).expect("REPLAYGAIN_TRACK_GAIN should be written");
    assert!((written - tag_gain).abs() < 0.01, "written {}", written);

    let applied = TempAlbum::new(&["test_mono.mp3"]);
    let applied_file = &applied.files[0];
    let suggested = suggested_gain_db(applied_file);
    assert!(
        (written - suggested).abs() < 0.01,
        "tags-only wrote {} but the analysis suggests {}",
        written,
        suggested
    );

    // The apply path tags what is left over after baking gain into the
    // frames, so its value is the same measurement minus whatever it applied.
    let record = json_file_record(&["-r", "-c"], applied_file);
    let applied_db = record["gain_applied_db"].as_f64().expect("gain_applied_db");
    let residual = track_gain_db(applied_file).expect("residual gain");
    assert!(
        (residual - (suggested - applied_db)).abs() < 0.05,
        "apply wrote {} but the residual of {} after {} dB is {}",
        residual,
        suggested,
        applied_db,
        suggested - applied_db
    );

    // No gain change happened, so nothing describes one.
    if let Some(tag) = read_ape_tag_from_file(file).unwrap() {
        assert!(
            tag.get(TAG_MP3GAIN_UNDO).is_none(),
            "--tags-only wrote an undo tag"
        );
    }
}

/// Issue #308, album mode: every file gets the same album value, and no
/// `MP3GAIN_ALBUM_MINMAX` is written since no apply produced a gain range.
#[test]
fn tags_only_album_writes_shared_album_tag_and_no_minmax() {
    let album = TempAlbum::new(&["test_stereo.mp3", "test_mono.mp3"]);
    let files = album.args();
    let before: Vec<(u8, u8)> = album.files.iter().map(|f| gain_range(f)).collect();

    let mut args = vec!["-a", "--tags-only", "-c"];
    args.extend_from_slice(&files);
    let out = run(&args);
    assert!(
        out.status.success(),
        "album tags-only run failed: {:?}",
        out
    );

    let mut album_gains = Vec::new();
    for (file, before) in album.files.iter().zip(&before) {
        assert_eq!(gain_range(file), *before, "audio frames were rewritten");
        let rg = mp3rgain::read_id3v2_replaygain(file).expect("ID3v2 read");
        album_gains.push(
            rg.album_gain
                .as_deref()
                .and_then(mp3rgain::ape::parse_rg_gain)
                .expect("REPLAYGAIN_ALBUM_GAIN should be written"),
        );
        // MP3GAIN_ALBUM_MINMAX is an APEv2 item describing a post-apply
        // global_gain range; there was no apply, so nothing should have been
        // appended at all.
        assert!(
            read_ape_tag_from_file(file).unwrap().is_none(),
            "--tags-only appended an APEv2 tag in the default split layout"
        );
    }
    assert_eq!(
        album_gains[0], album_gains[1],
        "album gain must be identical across the album"
    );
}

/// Issue #308: `-d` shifts the written value exactly. A sub-step value like
/// 0.4 dB rounds to zero steps in the apply path, but a tag holds a float, so
/// here it has to land verbatim.
#[test]
fn tags_only_d_modifier_shifts_written_value_exactly() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let file = &album.files[0];

    let out = run(&["-r", "--tags-only", "-c", file.to_str().unwrap()]);
    assert!(out.status.success(), "baseline run failed: {:?}", out);
    let base = track_gain_db(file).expect("baseline gain");

    let out = run(&[
        "-r",
        "--tags-only",
        "-d",
        "0.4",
        "-c",
        file.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "-d run failed: {:?}", out);
    let shifted = track_gain_db(file).expect("shifted gain");
    assert!(
        (shifted - (base + 0.4)).abs() < 0.001,
        "expected {} + 0.4, got {}",
        base,
        shifted
    );
}

/// Issue #308: `-k` caps the written value at the file's headroom so a player
/// applying the tag cannot push the signal past unity.
#[test]
fn tags_only_k_caps_written_gain_at_headroom() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let file = &album.files[0];

    // +60 dB of pregain is past any real file's headroom, so the written value
    // would clip on playback whatever the fixture happens to measure.
    let uncapped = json_file_record(&["-r", "--tags-only", "-d", "60", "-c"], file);
    let peak = uncapped["peak"].as_f64().expect("peak");
    let wanted = uncapped["tag_gain_db"].as_f64().expect("tag_gain_db");
    assert!(peak > 0.0, "fixture should not be digital silence");
    assert!(
        peak * 10f64.powf(wanted / 20.0) > 1.0,
        "setup: the uncapped value should clip on playback"
    );

    let capped = json_file_record(&["-r", "--tags-only", "-d", "60", "-k"], file);
    let got = capped["tag_gain_db"].as_f64().expect("tag_gain_db");
    assert!(
        got < wanted,
        "-k left the written gain at {} instead of capping it",
        got
    );
    let played_peak = peak * 10f64.powf(got / 20.0);
    assert!(
        played_peak <= 1.0 + 1e-9,
        "capped tag gain still clips: peak {} * gain {} dB = {}",
        peak,
        got,
        played_peak
    );
    // The tag must actually carry the capped value, not just report it.
    let written = track_gain_db(file).expect("REPLAYGAIN_TRACK_GAIN");
    assert!((written - got).abs() < 0.01, "written {}", written);
}

/// Reported on the Hydrogenaudio forum: TSV rows printed the bare filename,
/// which collides as soon as more than one album is scanned in a single run.
#[test]
fn tsv_rows_carry_the_path_as_given() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let file = &album.files[0];
    let path = file.to_str().unwrap();

    let text = stdout_of(&run(&["-o", "tsv", path]));
    let row = text.lines().nth(1).expect("TSV data row");
    assert_eq!(row.split('\t').next(), Some(path), "row: {}", row);
}

/// Reported on the Hydrogenaudio forum (issue #323): `-o tsv` printed the
/// peak on mp3gain's 16-bit sample scale while `-o json` printed the
/// ReplayGain float. RG1 keeps the mp3gain scale for compatibility; the
/// BS.1770 modes report the same float the tags and JSON carry.
#[test]
fn tsv_peak_matches_json_in_rg2_mode_and_mp3gain_scale_in_rg1() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let path = album.files[0].to_str().unwrap();

    let tsv_peak = |mode: &[&str]| -> f64 {
        let mut argv = mode.to_vec();
        argv.extend_from_slice(&["-r", "-n", "-o", "tsv", path]);
        let text = stdout_of(&run(&argv));
        let row = text.lines().nth(1).expect("TSV data row");
        row.split('\t').nth(3).unwrap().parse().unwrap()
    };
    let json_peak = |mode: &[&str]| -> f64 {
        let mut argv = mode.to_vec();
        argv.extend_from_slice(&["-r", "-n", "-o", "json", path]);
        json_of(&run(&argv))["files"][0]["peak"]
            .as_f64()
            .expect("json peak")
    };

    let rg1_json = json_peak(&[]);
    assert!((tsv_peak(&[]) - rg1_json * 32768.0).abs() < 0.01);

    let rg2_json = json_peak(&["--rg2"]);
    assert!((tsv_peak(&["--rg2"]) - rg2_json).abs() < 1e-6);
    assert!(rg2_json < 2.0, "float peak, not a sample value: {rg2_json}");
}

/// Requested on the Hydrogenaudio forum (issue #324): `-a --per-directory`
/// computes one album gain per folder, so a library can be tagged in one
/// run. Each directory must get the same album gain it would get alone.
#[test]
fn per_directory_album_gain_matches_each_directory_run_alone() {
    let root = TempAlbum::new(&[]);
    let mut dirs = Vec::new();
    for (name, fixtures) in [
        ("A", vec!["test_mono.mp3", "test_vbr.mp3"]),
        ("B", vec!["test_stereo.mp3", "test_joint_stereo.mp3"]),
    ] {
        let dir = root.dir.join(name);
        fs::create_dir(&dir).unwrap();
        for f in fixtures {
            fs::copy(Path::new("tests/fixtures").join(f), dir.join(f)).unwrap();
        }
        dirs.push(dir);
    }
    let root_arg = root.dir.to_str().unwrap();

    let out = run(&["-a", "--per-directory", "-n", "-R", "-o", "json", root_arg]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json = json_of(&out);
    let albums = json["albums"].as_array().expect("albums array");
    assert_eq!(albums.len(), 2);
    assert_eq!(json["files"].as_array().unwrap().len(), 4);
    assert_eq!(json["summary"]["total_files"], 4);

    for (dir, album) in dirs.iter().zip(albums) {
        assert_eq!(album["directory"], dir.to_str().unwrap());
        assert_eq!(album["files"], 2);
        let alone = json_of(&run(&[
            "-a",
            "-n",
            "-R",
            "-o",
            "json",
            dir.to_str().unwrap(),
        ]));
        assert_eq!(
            album["gain_db"],
            alone["album"]["gain_db"],
            "{}",
            dir.display()
        );
    }
    assert_ne!(
        albums[0]["gain_db"], albums[1]["gain_db"],
        "the two directories should not share one album gain"
    );

    // Without the flag everything is still one album.
    let pooled = json_of(&run(&["-a", "-n", "-R", "-o", "json", root_arg]));
    assert!(pooled["albums"].is_null());
    assert!(pooled["album"]["gain_db"].is_number());
}

/// Split a `--per-directory` run's stdout into one block per album.
///
/// `-o tsv` blocks are the file rows up to and including the album row, keyed
/// by the directory the rows name. `-o text` blocks start at the group header
/// line and run to the next one. Each block is trimmed, because the blank line
/// text mode puts *between* groups belongs to neither of them and moves with
/// the group order.
fn album_blocks(out: &str, format: &str) -> Vec<(String, String)> {
    let mut blocks: Vec<(String, String)> = Vec::new();
    if format == "tsv" {
        let mut rows: Vec<&str> = Vec::new();
        for line in out.lines().skip(1) {
            rows.push(line);
            if line.starts_with("\"Album\"") {
                let first = rows[0].split('\t').next().unwrap_or_default();
                let key = Path::new(first)
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                blocks.push((key, rows.join("\n")));
                rows.clear();
            }
        }
    } else {
        // Group content is indented; an unindented line either opens the next
        // group or is the run epilogue, which belongs to no group and lands
        // after whichever block printed last.
        let mut in_group = false;
        for line in out.lines() {
            if !line.starts_with(' ') && line.ends_with(" file(s))") {
                blocks.push((line.to_string(), String::new()));
                in_group = true;
            } else if !line.starts_with(' ') && !line.is_empty() {
                in_group = false;
            } else if in_group {
                if let Some(last) = blocks.last_mut() {
                    last.1.push_str(line);
                    last.1.push('\n');
                }
            }
        }
        for block in &mut blocks {
            block.1 = block.1.trim().to_string();
        }
    }
    blocks
}

/// Albums run concurrently under `--per-directory` (issue #332) and now print
/// in completion order rather than input order (issue #348), so stdout is no
/// longer byte-identical between `-j 1` and `-j 4` for the line-oriented
/// formats. What must still hold is the part a consumer depends on: the same
/// set of album blocks, each one intact and internally in file order, and
/// `-j 1` still emitting them in group order.
///
/// `-o json` stays byte-identical at every thread count.
#[test]
fn per_directory_blocks_are_intact_whatever_the_thread_count() {
    let root = TempAlbum::new(&[]);
    for (name, fixtures) in [
        ("A", vec!["test_mono.mp3", "test_vbr.mp3"]),
        ("B", vec!["test_stereo.mp3", "test_joint_stereo.mp3"]),
        ("C", vec!["test_vbr.mp3", "test_aac.m4a"]),
        ("D", vec!["test_mono.mp3"]),
    ] {
        let dir = root.dir.join(name);
        fs::create_dir(&dir).unwrap();
        for f in fixtures {
            fs::copy(Path::new("tests/fixtures").join(f), dir.join(f)).unwrap();
        }
    }
    let root_arg = root.dir.to_str().unwrap();

    for format in ["json", "text", "tsv"] {
        let args = |jobs: &'static str| {
            vec![
                "-a",
                "--per-directory",
                "-n",
                "-R",
                "-o",
                format,
                "-j",
                jobs,
                root_arg,
            ]
        };
        let serial = run(&args("1"));
        let parallel = run(&args("4"));
        assert!(serial.status.success() && parallel.status.success());
        let (serial, parallel) = (stdout_of(&serial), stdout_of(&parallel));

        if format == "json" {
            assert_eq!(serial, parallel, "-o json must not move with -j");
            continue;
        }

        let serial_blocks = album_blocks(&serial, format);
        let parallel_blocks = album_blocks(&parallel, format);
        assert_eq!(serial_blocks.len(), 4, "-o {format}: expected four albums");

        // -j 1 keeps input order, which is what makes a scripted run
        // reproducible when the user asks for it.
        let serial_keys: Vec<&str> = serial_blocks.iter().map(|(k, _)| k.as_str()).collect();
        let mut sorted = serial_keys.clone();
        sorted.sort_unstable();
        assert_eq!(
            serial_keys, sorted,
            "-o {format}: -j 1 must keep group order"
        );

        // Same albums, same bytes per album. Only the order between blocks may
        // differ, so compare them keyed rather than concatenated.
        let by_key = |blocks: Vec<(String, String)>| -> BTreeMap<String, String> {
            blocks.into_iter().collect()
        };
        assert_eq!(
            by_key(serial_blocks),
            by_key(parallel_blocks),
            "-o {format}: an album block changed between -j 1 and -j 4"
        );

        // One blank line between groups and none before the first, whichever
        // group happens to be printed first.
        assert_eq!(
            serial.lines().count(),
            parallel.lines().count(),
            "-o {format}: separator lines differ between -j 1 and -j 4"
        );
    }
}

/// A unit's output has to reach stdout when that unit finishes, not when the
/// run finishes (issue #348). A third-party consumer of `-o tsv` cannot start
/// parsing until the first row arrives, and before this it never arrived
/// before the last file was done.
///
/// Spawn a run whose units finish far apart, read one data row, and check the
/// process is still working. The two paths have separate causes: the per-file
/// commands collected everything before writing, and the album commands
/// emitted in input order so every finished album waited behind the slowest
/// earlier one.
#[test]
fn a_finished_unit_reaches_stdout_before_the_run_ends() {
    let album = TempAlbum::new(&["test_mono.mp3", "test_vbr.mp3", "test_joint_stereo.mp3"]);
    let long = album.dir.join("zz_long.mp3");
    write_long_mp3(&long);
    let long_arg = long.to_str().unwrap().to_string();

    // Per-file: one long file listed first, three short ones after it.
    let mut per_file = vec![
        "-r",
        "--rg2",
        "-n",
        "-o",
        "tsv",
        "-j",
        "4",
        long_arg.as_str(),
    ];
    per_file.extend(album.args());

    // Album: the long file alone in one directory, one short file in each of
    // three others, so three albums finish while the fourth is still running.
    let root = TempAlbum::new(&[]);
    for (name, fixture) in [
        ("A", "test_mono.mp3"),
        ("B", "test_vbr.mp3"),
        ("C", "test_joint_stereo.mp3"),
    ] {
        let dir = root.dir.join(name);
        fs::create_dir(&dir).unwrap();
        fs::copy(Path::new("tests/fixtures").join(fixture), dir.join(fixture)).unwrap();
    }
    let slow_dir = root.dir.join("D");
    write_long_mp3(&slow_dir.join("zz_long.mp3"));
    let root_arg = root.dir.to_str().unwrap().to_string();
    let per_album = vec![
        "-a",
        "--per-directory",
        "--rg2",
        "-n",
        "-R",
        "-o",
        "tsv",
        "-j",
        "4",
        root_arg.as_str(),
    ];

    for (label, args) in [("per-file", per_file), ("per-directory", per_album)] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mp3rgain"))
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to run mp3rgain");
        let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));

        // The header proves nothing: it is printed before any analysis starts.
        let mut header = String::new();
        reader.read_line(&mut header).expect("header");
        assert!(
            header.starts_with("File\t"),
            "{label}: expected the TSV header, got {header:?}"
        );

        let mut row = String::new();
        reader.read_line(&mut row).expect("first data row");
        assert!(
            !row.contains("zz_long"),
            "{label}: the long unit should not be the first to finish, got {row:?}"
        );

        // If the row had been withheld until the end of the run, the process
        // would already have exited by the time it arrived.
        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "{label}: the first row only arrived once the whole run had finished"
        );

        let out = child.wait_with_output().expect("wait");
        assert!(out.status.success(), "{label}: run failed");
    }
}

/// Write a two-minute MP3 built by repeating a one-second fixture's frames.
///
/// MP3 frames concatenate, so this needs no encoder. The ID3 tag and the
/// leading Xing/Info frame are dropped because they declare a one-second frame
/// count, and a track that claims to be one second long is never divided.
fn write_long_mp3(dst: &Path) {
    let fixture = fs::read("tests/fixtures/test_stereo.mp3").expect("fixture");
    let size = &fixture[6..10];
    let id3_len = 10
        + (((size[0] & 0x7f) as usize) << 21
            | ((size[1] & 0x7f) as usize) << 14
            | ((size[2] & 0x7f) as usize) << 7
            | (size[3] & 0x7f) as usize);
    // 320 kbps at 44.1 kHz is a 1044-byte frame, plus one padding byte.
    let body = &fixture[id3_len + 1045..];
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::write(dst, body.repeat(120)).expect("write long mp3");
}

/// A long track is divided across workers when the pool has room for it
/// (issue #337). Each piece starts its filters from zero and runs them through
/// a warm-up region it discards, so the result is not guaranteed bit-identical
/// the way the pipeline in #341 is: the filter state at a piece boundary can
/// differ from the whole-file state in its last bit, which carries through to
/// the reported loudness.
///
/// The bound asserted here is 1e-9 dB against a measured worst case of 7e-15
/// on MP3 and AAC corpora, so it is six orders of margin and would still catch
/// a real error such as a misaligned piece or a dropped block.
#[test]
fn chunked_analysis_matches_the_whole_file_pass() {
    let album = TempAlbum::new(&[]);
    let long = album.dir.join("long.mp3");
    write_long_mp3(&long);
    let path = long.to_str().unwrap();

    for mode in [
        vec!["--rg2", "--true-peak"],
        vec!["--r128", "--true-peak"],
        vec!["--rg2"],
    ] {
        let measure = |jobs: &'static str| -> (f64, f64) {
            let mut args = vec!["-r"];
            args.extend_from_slice(&mode);
            args.extend_from_slice(&["-n", "-o", "json", "-j", jobs, path]);
            let json = json_of(&run(&args));
            let file = &json["files"][0];
            (
                file["loudness_db"].as_f64().expect("loudness"),
                file["peak"].as_f64().expect("peak"),
            )
        };
        let (whole_loudness, whole_peak) = measure("1");
        let (chunked_loudness, chunked_peak) = measure("8");
        assert!(
            (whole_loudness - chunked_loudness).abs() < 1e-9,
            "{mode:?}: {whole_loudness} vs {chunked_loudness}"
        );
        // The true-peak history is exact at a piece boundary, since the
        // warm-up feeds the meter the real preceding samples, so the peak has
        // no tolerance to spend.
        assert_eq!(whole_peak, chunked_peak, "{mode:?}");
    }
}

/// RG1 is never divided: its equal-loudness filter settles far more slowly
/// than the two biquads of K-weighting, and it is the path whose values have
/// to match mp3gain bit for bit.
#[test]
fn rg1_is_never_chunked() {
    let album = TempAlbum::new(&[]);
    let long = album.dir.join("long.mp3");
    write_long_mp3(&long);
    let path = long.to_str().unwrap();

    let measure =
        |jobs: &'static str| stdout_of(&run(&["-r", "-n", "-o", "json", "-j", jobs, path]));
    assert_eq!(measure("1"), measure("8"), "RG1 must be byte-identical");
}

/// Write a two-minute raw ADTS stream by repeating a one-second fixture.
///
/// ADTS frames concatenate the way MP3 frames do, and the fixture carries no
/// ID3 tag and no frame count to contradict, so the repeat is all it takes.
fn write_long_adts(dst: &Path) {
    let fixture = fs::read("tests/fixtures/test_adts.aac").expect("fixture");
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::write(dst, fixture.repeat(120)).expect("write long adts");
}

/// AAC is never divided (issue #349). Chunking seeks each piece to its own
/// start, and an AAC decode that starts at a different packet substitutes a
/// different realisation of every noise-substituted band, for the rest of the
/// file. The energy is preserved so the loudness is not affected, but the peak
/// is, and the peak is what goes into `REPLAYGAIN_TRACK_PEAK`.
///
/// The fixture repeated here does use noise substitution: before the codec was
/// excluded this measured 0.188276 at `-j 1` against 0.188269 at `-j 8`.
///
/// Both peak accumulators are covered, because both move. On the file skamp
/// supplied for #350 the sample peak ran 1.790314 / 1.786002 / 1.804941 /
/// 2.657919 at `-j 1` / 2 / 4 / 8, and the true peak 2.287768 at `-j 1`
/// against 2.687167 at `-j 8`.
#[test]
fn aac_is_never_chunked() {
    let album = TempAlbum::new(&[]);
    let long = album.dir.join("long.aac");
    write_long_adts(&long);
    let path = long.to_str().unwrap();

    for mode in [
        vec!["--rg2"],
        vec!["--rg2", "--true-peak"],
        vec!["--r128", "--true-peak"],
    ] {
        let measure = |jobs: &'static str| {
            let mut args = vec!["-r"];
            args.extend_from_slice(&mode);
            args.extend_from_slice(&["-n", "-o", "json", "-j", jobs, path]);
            let out = stdout_of(&run(&args));
            let json: serde_json::Value = serde_json::from_str(&out).expect("json report");
            let peak = json["files"][0]["peak"].as_f64().expect("peak");
            (out, peak)
        };
        let (whole, whole_peak) = measure("1");
        let (divided, divided_peak) = measure("8");
        assert_eq!(
            whole_peak, divided_peak,
            "{mode:?}: AAC peak must not depend on -j: {whole_peak} vs {divided_peak}"
        );
        assert_eq!(
            whole, divided,
            "{mode:?}: AAC output must be byte-identical"
        );
    }
}

/// The decode and the analysis run on separate threads once `-j` allows it
/// (issue #337). The analyzer still sees every frame once and in order, so
/// this has to be byte-identical to the single-threaded path, not merely
/// close. `--true-peak` is the case that actually exercises it, being over
/// half the analysis cost.
#[test]
fn pipelined_analysis_matches_the_single_threaded_path() {
    let album = TempAlbum::new(&[
        "test_mono.mp3",
        "test_stereo.mp3",
        "test_vbr.mp3",
        "test_joint_stereo.mp3",
        "test_aac.m4a",
    ]);
    for mode in [
        vec!["--rg2", "--true-peak"],
        vec!["--r128", "--true-peak"],
        vec!["--rg2"],
    ] {
        for command in [vec!["-r"], vec!["-a"]] {
            let render = |jobs: &'static str| {
                let mut args = command.clone();
                args.extend_from_slice(&mode);
                args.extend_from_slice(&["-n", "-o", "json", "-j", jobs]);
                args.extend(album.args());
                stdout_of(&run(&args))
            };
            assert_eq!(
                render("1"),
                render("4"),
                "{command:?} {mode:?} differs between -j 1 and -j 4"
            );
        }
    }
}

#[test]
fn per_directory_requires_album_mode() {
    for flag in ["--per-directory", "--album-by=tag"] {
        let out = run(&[flag, "-r", "tests/fixtures/test_mono.mp3"]);
        assert!(!out.status.success(), "{flag}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("requires -a"),
            "{flag}"
        );
    }
    let out = run(&[
        "-a",
        "--album-by=bogus",
        "-n",
        "tests/fixtures/test_mono.mp3",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown --album-by mode"));
}

/// Write `fixture` into `dst` behind a minimal ID3v2.3 tag. Tagging through an
/// external tool would make these tests depend on ffmpeg being installed on
/// every CI runner, and the frames needed here are four text frames.
fn write_tagged_mp3(fixture: &str, dst: &Path, frames: &[(&str, &str)]) {
    let audio = fs::read(Path::new("tests/fixtures").join(fixture)).expect("fixture");
    let mut body = Vec::new();
    for (id, text) in frames {
        // Text frame payload: encoding byte, then the text. TXXX carries
        // "description\0value" in that same payload.
        let mut payload = vec![0u8]; // ISO-8859-1
        payload.extend_from_slice(text.as_bytes());
        body.extend_from_slice(id.as_bytes());
        body.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        body.extend_from_slice(&[0, 0]);
        body.extend_from_slice(&payload);
    }
    let size = body.len() as u32;
    let mut out = Vec::from(*b"ID3\x03\x00\x00");
    // The header length is synchsafe: 7 bits per byte.
    out.extend_from_slice(&[
        ((size >> 21) & 0x7f) as u8,
        ((size >> 14) & 0x7f) as u8,
        ((size >> 7) & 0x7f) as u8,
        (size & 0x7f) as u8,
    ]);
    out.extend_from_slice(&body);
    out.extend_from_slice(&audio);
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::write(dst, out).expect("write tagged mp3");
}

fn albums_of(out: &Output) -> Vec<serde_json::Value> {
    json_of(out)["albums"].as_array().expect("albums").clone()
}

/// The bug in #331: a release whose discs live in subdirectories gets one
/// album gain per disc under `dir` grouping, which is wrong for both
/// compatibility targets. `tag` grouping is the fix, and the value it produces
/// has to be the one the whole release would get pooled into a single album.
#[test]
fn album_by_tag_keeps_a_multi_disc_release_as_one_album() {
    let root = TempAlbum::new(&[]);
    let common = [("TALB", "The Wall"), ("TPE2", "Pink Floyd")];
    for (disc, track, fixture) in [
        (1, 1, "test_mono.mp3"),
        (1, 2, "test_vbr.mp3"),
        (2, 1, "test_stereo.mp3"),
        (2, 2, "test_joint_stereo.mp3"),
    ] {
        let mut frames = common.to_vec();
        let (disc_s, track_s) = (disc.to_string(), track.to_string());
        frames.push(("TPOS", &disc_s));
        frames.push(("TRCK", &track_s));
        let dst = root.dir.join(format!("disc{disc}")).join(fixture);
        write_tagged_mp3(fixture, &dst, &frames);
    }
    let root_arg = root.dir.to_str().unwrap();

    let by_tag = albums_of(&run(&[
        "-a",
        "--album-by=tag",
        "-n",
        "-R",
        "-o",
        "json",
        root_arg,
    ]));
    assert_eq!(by_tag.len(), 1, "both discs are one release");
    assert_eq!(by_tag[0]["album_title"], "The Wall");
    assert_eq!(by_tag[0]["album_artist"], "Pink Floyd");
    assert_eq!(by_tag[0]["files"], 4);
    assert!(
        by_tag[0]["directory"].is_null(),
        "tag groups are not directories"
    );

    // The value must match pooling the same files with plain -a.
    let pooled = json_of(&run(&["-a", "-n", "-R", "-o", "json", root_arg]));
    assert_eq!(by_tag[0]["gain_db"], pooled["album"]["gain_db"]);

    // dir grouping still splits them, which is the behavior #331 reported.
    let by_dir = albums_of(&run(&[
        "-a",
        "--album-by=dir",
        "-n",
        "-R",
        "-o",
        "json",
        root_arg,
    ]));
    assert_eq!(by_dir.len(), 2);
    assert_ne!(by_dir[0]["gain_db"], by_dir[1]["gain_db"]);
}

/// gcocatre on #333: several releases of one album share the artist and album
/// string, and the ways users tell them apart are too varied to enumerate. So
/// nothing is guessed. A repeated (disc, track) inside one group is structural
/// proof that more than one release is in it, and that is what gets reported.
#[test]
fn album_by_tag_reports_two_releases_sharing_one_album_string() {
    let root = TempAlbum::new(&[]);
    for (edition, fixture) in [("1973", "test_mono.mp3"), ("2011", "test_stereo.mp3")] {
        write_tagged_mp3(
            fixture,
            &root.dir.join(edition).join("01.mp3"),
            &[
                ("TALB", "The Dark Side of the Moon"),
                ("TPE2", "Pink Floyd"),
                ("TRCK", "1"),
            ],
        );
    }
    let out = run(&[
        "-a",
        "--album-by=tag",
        "-n",
        "-R",
        "-o",
        "json",
        root.dir.to_str().unwrap(),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(albums_of(&out).len(), 1, "they do group together");
    assert!(
        stderr.contains("track 1 appears 2 times"),
        "the collision has to be reported: {stderr}"
    );
    assert!(
        stderr.contains("1973") && stderr.contains("2011"),
        "{stderr}"
    );
    assert!(stderr.contains("--album-by=dir"), "{stderr}");
}

/// The same two releases, tagged the way Picard tags them, must come apart
/// without any warning: MUSICBRAINZ_ALBUMID is the one field that separates
/// them without guessing.
#[test]
fn album_by_tag_separates_releases_by_musicbrainz_album_id() {
    let root = TempAlbum::new(&[]);
    for (edition, fixture) in [("1973", "test_mono.mp3"), ("2011", "test_stereo.mp3")] {
        write_tagged_mp3(
            fixture,
            &root.dir.join(edition).join("01.mp3"),
            &[
                ("TALB", "The Dark Side of the Moon"),
                ("TPE2", "Pink Floyd"),
                ("TRCK", "1"),
                (
                    "TXXX",
                    &format!("MusicBrainz Album Id\u{0}release-{edition}"),
                ),
            ],
        );
    }
    let out = run(&[
        "-a",
        "--album-by=tag",
        "-n",
        "-R",
        "-o",
        "json",
        root.dir.to_str().unwrap(),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(albums_of(&out).len(), 2, "two releases, two album gains");
    assert!(
        !stderr.contains("appears"),
        "no collision to report: {stderr}"
    );
}

/// Pooling every untagged file in a library into one album is the one outcome
/// that must not happen silently.
#[test]
fn album_by_tag_falls_back_to_directory_without_an_album_tag() {
    let root = TempAlbum::new(&[]);
    for (dir, fixture) in [("a", "test_mono.mp3"), ("b", "test_stereo.mp3")] {
        let dst = root.dir.join(dir).join(fixture);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::copy(Path::new("tests/fixtures").join(fixture), &dst).unwrap();
    }
    let out = run(&[
        "-a",
        "--album-by=tag",
        "-n",
        "-R",
        "-o",
        "json",
        root.dir.to_str().unwrap(),
    ]);
    let albums = albums_of(&out);
    assert_eq!(albums.len(), 2, "not pooled into one album");
    for album in &albums {
        assert!(
            album["directory"].is_string(),
            "reported as a directory group"
        );
        assert!(album["album_title"].is_null());
    }
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no ALBUM tag"),
        "the fallback has to be reported"
    );
}

/// Build `<root>/Pink Floyd/The Wall/disc{1,2}` plus a single-disc Metallica
/// album, so one tree exercises every depth the grouping can be asked for.
fn write_depth_corpus(root: &Path) {
    for (dir, fixture, disc, track) in [
        ("Pink Floyd/The Wall/disc1", "test_mono.mp3", "1", "1"),
        ("Pink Floyd/The Wall/disc1", "test_vbr.mp3", "1", "2"),
        ("Pink Floyd/The Wall/disc2", "test_stereo.mp3", "2", "1"),
        (
            "Pink Floyd/The Wall/disc2",
            "test_joint_stereo.mp3",
            "2",
            "2",
        ),
    ] {
        write_tagged_mp3(
            fixture,
            &root.join(dir).join(fixture),
            &[
                ("TALB", "The Wall"),
                ("TPE2", "Pink Floyd"),
                ("TPOS", disc),
                ("TRCK", track),
            ],
        );
    }
    for (fixture, track) in [("test_mono.mp3", "1"), ("test_stereo.mp3", "2")] {
        write_tagged_mp3(
            fixture,
            &root.join("Metallica/Ride the Lightning").join(fixture),
            &[
                ("TALB", "Ride the Lightning"),
                ("TPE2", "Metallica"),
                ("TPOS", "1"),
                ("TRCK", track),
            ],
        );
    }
}

/// `--album-depth N` is the grouping unit for a library that is not tagged
/// (issue #331): N levels below each root argument, with no glob and no
/// command-line length ceiling, so it works the same on Windows.
#[test]
fn album_depth_groups_at_the_requested_level() {
    let root = TempAlbum::new(&[]);
    write_depth_corpus(&root.dir);
    let root_arg = root.dir.to_str().unwrap();

    let directories = |depth: &str| -> Vec<String> {
        let out = run(&[
            "-a",
            "--album-depth",
            depth,
            "-n",
            "-R",
            "-o",
            "json",
            root_arg,
        ]);
        albums_of(&out)
            .iter()
            .map(|a| {
                // Relative to the temp root, with the separator normalized:
                // Windows reports the same groups as `\\Pink Floyd`.
                a["directory"]
                    .as_str()
                    .expect("depth groups are directories")
                    .trim_start_matches(root_arg)
                    .trim_start_matches(['/', '\\'])
                    .replace('\\', "/")
            })
            .collect()
    };

    assert_eq!(directories("0"), vec![""], "the root itself is one album");
    assert_eq!(directories("1"), vec!["Metallica", "Pink Floyd"]);
    assert_eq!(
        directories("2"),
        vec!["Metallica/Ride the Lightning", "Pink Floyd/The Wall"]
    );
    // Deeper than the tree: every directory that exists becomes its own album.
    assert_eq!(
        directories("3"),
        vec![
            "Metallica/Ride the Lightning",
            "Pink Floyd/The Wall/disc1",
            "Pink Floyd/The Wall/disc2",
        ]
    );
}

/// `--album-depth 0` is what `--album-by=arg` would have been: one album per
/// directory argument. That is why `arg` was dropped rather than implemented.
#[test]
fn album_depth_zero_is_one_album_per_root_argument() {
    let root = TempAlbum::new(&[]);
    write_depth_corpus(&root.dir);
    let floyd = root.dir.join("Pink Floyd");
    let metallica = root.dir.join("Metallica");

    let out = run(&[
        "-a",
        "--album-depth",
        "0",
        "-n",
        "-R",
        "-o",
        "json",
        floyd.to_str().unwrap(),
        metallica.to_str().unwrap(),
    ]);
    let albums = albums_of(&out);
    assert_eq!(albums.len(), 2, "one album per argument");
    assert_eq!(albums[0]["files"], 2, "Metallica sorts first");
    assert_eq!(albums[1]["files"], 4, "both Floyd discs in one album");
}

/// The multi-disc case from #331, solved without tags: grouping two levels
/// down puts both disc folders in the same album, and the value has to match
/// pooling the same files with plain `-a`.
#[test]
fn album_depth_keeps_a_multi_disc_release_together() {
    let root = TempAlbum::new(&[]);
    write_depth_corpus(&root.dir);
    let floyd = root.dir.join("Pink Floyd");
    let floyd_arg = floyd.to_str().unwrap();

    let by_depth = albums_of(&run(&[
        "-a",
        "--album-depth",
        "1",
        "-n",
        "-R",
        "-o",
        "json",
        floyd_arg,
    ]));
    assert_eq!(by_depth.len(), 1);
    assert_eq!(by_depth[0]["files"], 4);

    let pooled = json_of(&run(&["-a", "-n", "-R", "-o", "json", floyd_arg]));
    assert_eq!(by_depth[0]["gain_db"], pooled["album"]["gain_db"]);
}

/// Directory grouping cannot see that two sibling folders are one release, so
/// it has to say so instead of writing a per-disc album gain in silence.
#[test]
fn dir_grouping_warns_when_a_release_is_split_across_sibling_folders() {
    let root = TempAlbum::new(&[]);
    write_depth_corpus(&root.dir);
    let out = run(&[
        "-a",
        "--album-by=dir",
        "-n",
        "-R",
        "-o",
        "json",
        root.dir.to_str().unwrap(),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(albums_of(&out).len(), 3, "dir grouping still splits them");
    assert!(
        stderr.contains(r#"ALBUM "The Wall" is split across 2 directories"#),
        "{stderr}"
    );
    assert!(stderr.contains("--album-by=tag"), "{stderr}");
    // The single-disc album next to it is not a split release.
    assert!(!stderr.contains("Ride the Lightning"), "{stderr}");
}

/// The mirror case, raised by gcocatre on #333: two editions of one album in
/// sibling folders are *already* grouped correctly by directory, so pointing
/// the user at `--album-by=tag` would merge them wrongly. Same (disc, track)
/// in both folders is what separates this from a multi-disc release.
#[test]
fn dir_grouping_stays_quiet_for_two_editions_of_one_album() {
    let root = TempAlbum::new(&[]);
    for edition in ["1973", "2011"] {
        for (fixture, track) in [("test_mono.mp3", "1"), ("test_stereo.mp3", "2")] {
            write_tagged_mp3(
                fixture,
                &root.dir.join(edition).join(fixture),
                &[
                    ("TALB", "The Dark Side of the Moon"),
                    ("TPE2", "Pink Floyd"),
                    ("TPOS", "1"),
                    ("TRCK", track),
                ],
            );
        }
    }
    let out = run(&[
        "-a",
        "--album-by=dir",
        "-n",
        "-R",
        "-o",
        "json",
        root.dir.to_str().unwrap(),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(albums_of(&out).len(), 2);
    assert!(
        !stderr.contains("split across"),
        "no advice to give: {stderr}"
    );
}

#[test]
fn album_depth_rejects_contradictory_invocations() {
    let dir = TempAlbum::new(&["test_mono.mp3"]);
    let arg = dir.dir.to_str().unwrap();
    for (args, expected) in [
        (vec!["-a", "--album-depth", "2", "-n", arg], "requires -R"),
        (
            vec![
                "-a",
                "--album-depth",
                "2",
                "--album-by=tag",
                "-n",
                "-R",
                arg,
            ],
            "mutually exclusive",
        ),
        (
            vec!["-a", "--album-depth", "x", "-n", "-R", arg],
            "needs a level count",
        ),
        (
            vec!["--album-depth", "2", "-r", "-n", "-R", arg],
            "requires -a",
        ),
    ] {
        let out = run(&args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// `--per-directory` shipped in 3.6.1 and keeps working unchanged.
///
/// Pinned to `-j 1`. What is under test is argument parsing, and since #348
/// the line-oriented formats emit albums in completion order, so two parallel
/// runs of the same command can legitimately order their groups differently.
#[test]
fn per_directory_is_an_alias_for_album_by_dir() {
    let root = TempAlbum::new(&[]);
    for (dir, fixture) in [("a", "test_mono.mp3"), ("b", "test_stereo.mp3")] {
        let dst = root.dir.join(dir).join(fixture);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::copy(Path::new("tests/fixtures").join(fixture), &dst).unwrap();
    }
    let root_arg = root.dir.to_str().unwrap();
    for format in ["json", "text", "tsv"] {
        let alias = run(&[
            "-a",
            "--per-directory",
            "-n",
            "-R",
            "-j",
            "1",
            "-o",
            format,
            root_arg,
        ]);
        let explicit = run(&[
            "-a",
            "--album-by=dir",
            "-n",
            "-R",
            "-j",
            "1",
            "-o",
            format,
            root_arg,
        ]);
        assert_eq!(stdout_of(&alias), stdout_of(&explicit), "-o {format}");
    }
}

/// Reported on the Hydrogenaudio forum: `-o tsv` only produced rows for the
/// bare analysis command. Combined with `-r` or `-a` it printed nothing at all.
#[test]
fn tsv_rows_are_emitted_by_the_gain_applying_commands() {
    for args in [
        vec!["-r", "-n"],
        vec!["-a", "-n"],
        vec!["-a", "-e", "-n"],
        vec!["-g", "1", "-n"],
    ] {
        let album = TempAlbum::new(&["test_mono.mp3"]);
        let path = album.files[0].to_str().unwrap();

        let mut argv = args.clone();
        argv.extend_from_slice(&["-o", "tsv", path]);
        let text = stdout_of(&run(&argv));

        assert!(
            text.starts_with("File\tMP3 gain\t"),
            "{:?} lost the TSV header: {:?}",
            args,
            text
        );
        let row = text
            .lines()
            .nth(1)
            .unwrap_or_else(|| panic!("{:?} emitted no TSV row", args));
        assert_eq!(row.split('\t').next(), Some(path), "row: {}", row);
    }
}

/// `-a -o tsv` reports the same recommended gain as `-o tsv` alone, including
/// the trailing `"Album"` summary row.
///
/// Pinned to `-j 1`: since #348 the bare analysis path emits a row as each
/// file finishes, so its row order is completion order and not file order.
#[test]
fn tsv_album_mode_matches_the_analysis_only_rows() {
    let album = TempAlbum::new(&["test_mono.mp3", "test_stereo.mp3"]);
    let mut analysis = vec!["-o", "tsv", "-j", "1"];
    analysis.extend(album.args());
    let expected = stdout_of(&run(&analysis));

    let mut applied = vec!["-o", "tsv", "-a", "-n", "-j", "1"];
    applied.extend(album.args());
    assert_eq!(stdout_of(&run(&applied)), expected);
    assert!(expected.contains("\"Album\"\t"), "{}", expected);
}

/// Issue #378: `-e` on its own is mp3gain's track-only analysis. It used to
/// apply track gain, so a ported mp3gain scan rewrote every file it touched.
/// `-a -e` and `-e --tags-only` keep their track-gain meaning.
#[test]
fn skip_album_on_its_own_only_analyzes() {
    let album = TempAlbum::new(&["test_mono.mp3", "test_stereo.mp3"]);
    let originals: Vec<Vec<u8>> = album.files.iter().map(|f| fs::read(f).unwrap()).collect();

    for format in ["text", "tsv", "json"] {
        let mut plain = vec!["-j", "1", "-o", format];
        plain.extend(album.args());
        let mut skip = vec!["-e", "-j", "1", "-o", format];
        skip.extend(album.args());
        let (plain, skip) = (stdout_of(&run(&plain)), stdout_of(&run(&skip)));

        // The per-track rows of the plain analysis, without its album part.
        assert!(!skip.contains("\"Album\""), "-o {format}: {skip}");
        assert!(
            plain.starts_with(&skip),
            "-o {format}:\n{plain}\nvs\n{skip}"
        );
        assert!(skip.contains("test_stereo.mp3"), "-o {format}: {skip}");
    }
    for (file, original) in album.files.iter().zip(&originals) {
        assert_eq!(&fs::read(file).unwrap(), original, "{}", file.display());
    }

    let out = run(&["-e", "--tags-only", album.args()[0]]);
    assert!(out.status.success(), "{:?}", out);
    assert!(track_gain_tag(&album.files[0]).is_some());
    assert!(!ape_has_undo(&album.files[0]));

    let out = run(&["-a", "-e", album.args()[1]]);
    assert!(out.status.success(), "{:?}", out);
    assert!(
        ape_has_undo(&album.files[1]),
        "-a -e should apply track gain"
    );
}

/// Issue #228 gave the writing commands a non-zero exit on failure but left
/// the read-only ones (info, `-s c`, `-x`) reporting success for a file they
/// could not even open, in every output format.
#[test]
fn read_only_commands_exit_non_zero_on_an_unreadable_file() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let good = album.files[0].to_str().unwrap().to_string();
    let missing = album
        .dir
        .join("no_such_file.mp3")
        .to_str()
        .unwrap()
        .to_string();

    for command in [vec![], vec!["-s", "c"], vec!["-x"]] {
        for format in [vec![], vec!["-o", "tsv"], vec!["-o", "json"]] {
            let base: Vec<&str> = command.iter().chain(format.iter()).copied().collect();

            let mut ok = base.clone();
            ok.push(&good);
            assert!(
                run(&ok).status.success(),
                "{:?} failed on a readable file",
                ok
            );

            for files in [vec![&missing], vec![&good, &missing]] {
                let mut argv = base.clone();
                argv.extend(files.iter().map(|f| f.as_str()));
                assert!(
                    !run(&argv).status.success(),
                    "{:?} exited 0 despite an unreadable file",
                    argv
                );
            }
        }
    }
}

/// The value printed after `label`, e.g. `Max global_gain:` in the `-x` report
/// or `Max mp3 global gain field:` in the default info output.
fn labeled_value(text: &str, label: &str) -> String {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(label))
        .unwrap_or_else(|| panic!("{:?} not found in:\n{}", label, text))
        .trim()
        .to_string()
}

/// The `Max global_gain` / `Min global_gain` columns of the first TSV data row.
fn tsv_gain_columns(text: &str) -> (String, String) {
    let row = text
        .lines()
        .nth(1)
        .unwrap_or_else(|| panic!("TSV output should carry a data row:\n{}", text));
    let columns: Vec<&str> = row.split('\t').collect();
    assert_eq!(columns.len(), 6, "unexpected TSV row: {:?}", row);
    (columns[4].to_string(), columns[5].to_string())
}

/// Issue #329: the info row scanned the global_gain range with the MP3-only
/// analyzer, which fails on AAC, so every AAC file fell back to the (255, 0)
/// accumulator seed and printed it as if it were measured. The info paths must
/// agree with `-x`, which has always dispatched on the container.
#[test]
fn aac_info_row_reports_the_same_global_gain_range_as_max_amplitude() {
    let album = TempAlbum::new(&["test_aac.m4a"]);
    let file = album.files[0].to_str().unwrap();

    let x_report = stdout_of(&run(&["-x", file]));
    let max = labeled_value(&x_report, "Max global_gain:");
    let min = labeled_value(&x_report, "Min global_gain:");
    assert_ne!(
        (max.as_str(), min.as_str()),
        ("255", "0"),
        "the fixture should have a real gain range to compare against"
    );

    assert_eq!(
        tsv_gain_columns(&stdout_of(&run(&["-o", "tsv", file]))),
        (max.clone(), min.clone()),
        "-o tsv disagrees with -x"
    );

    let info = stdout_of(&run(&[file]));
    assert_eq!(labeled_value(&info, "Max mp3 global gain field:"), max);
    assert_eq!(labeled_value(&info, "Min mp3 global gain field:"), min);
}

/// Issue #330: a raw ADTS `.aac` stream is a first-class input. Every gain
/// path used to fail it with "No valid MP3 frames found" (the MP3 scanner
/// running on an AAC bitstream), which also poisoned the exit code of a
/// library scan that was otherwise fine. It now scans, reports and adjusts
/// like AAC in an MP4.
#[test]
fn raw_adts_reports_the_same_global_gain_range_as_max_amplitude() {
    let album = TempAlbum::new(&["test_adts.aac"]);
    let file = album.files[0].to_str().unwrap();

    let x_report = stdout_of(&run(&["-x", file]));
    let max = labeled_value(&x_report, "Max global_gain:");
    let min = labeled_value(&x_report, "Min global_gain:");
    assert_ne!(
        (max.as_str(), min.as_str()),
        ("255", "0"),
        "ADTS should report a measured range, not the accumulator seed"
    );

    let tsv = stdout_of(&run(&["-o", "tsv", file]));
    assert_eq!(
        tsv_gain_columns(&tsv),
        (max.clone(), min.clone()),
        "-o tsv disagrees with -x"
    );
    assert!(
        tsv.lines().any(|line| line.starts_with("\"Album\"")),
        "the album summary row should still be emitted:\n{}",
        tsv
    );

    let info = stdout_of(&run(&[file]));
    assert_eq!(labeled_value(&info, "Max mp3 global gain field:"), max);
    assert_eq!(labeled_value(&info, "Min mp3 global gain field:"), min);
}

/// Issue #529: default `-o json` info ran the MP3 scanner on raw ADTS. The
/// record matches the one an M4A gets.
#[test]
fn raw_adts_json_info_matches_m4a() {
    let album = TempAlbum::new(&["test_adts.aac", "test_aac.m4a"]);
    let [adts, m4a] = [0, 1].map(|i| {
        let out = run(&["-o", "json", album.files[i].to_str().unwrap()]);
        assert!(out.status.success(), "{}", stdout_of(&out));
        let mut record = json_of(&out)["files"][0].clone();
        record.as_object_mut().unwrap().remove("file");
        record
    });
    assert_eq!(adts["status"], "info");
    assert_eq!(adts, m4a);
}

/// The apply/undo round trip on a raw ADTS stream: the gain lands in the
/// bitstream, the undo info lands in ID3v2 (there is no `moov` to hold the
/// freeform atoms the M4A path uses), and `-u` restores the audio bytes
/// exactly (issue #330).
#[test]
fn raw_adts_gain_is_applied_and_undone_losslessly() {
    let album = TempAlbum::new(&["test_adts.aac"]);
    let file = album.files[0].to_str().unwrap();
    let original = fs::read(&album.files[0]).expect("read fixture");

    let out = run(&["-g", "3", file]);
    assert!(out.status.success(), "ADTS apply failed: {:?}", out);
    let applied = fs::read(&album.files[0]).expect("read applied");
    assert_ne!(
        adts_audio(&applied),
        adts_audio(&original),
        "gain not applied"
    );

    // The undo value goes to ID3v2 for ADTS whatever the tag layout, since a
    // raw stream has nowhere else to put it.
    assert!(
        mp3rgain::read_id3v2_replaygain(&album.files[0])
            .expect("reading the ID3v2 tag should not fail")
            .undo
            .is_some(),
        "ADTS apply wrote no MP3GAIN_UNDO"
    );

    let out = run(&["-u", file]);
    assert!(out.status.success(), "ADTS undo failed: {:?}", out);
    assert_eq!(
        adts_audio(&fs::read(&album.files[0]).expect("read undone")),
        adts_audio(&original),
        "undo did not restore the ADTS audio byte-for-byte"
    );
}

/// A raw ADTS file in a library no longer fails the whole run. This is the
/// exact reproducer from issue #330: `-R -r` over a directory holding one
/// `.aac` and one `.mp3` exited 1 even though both files were fine.
#[test]
fn a_library_holding_a_raw_adts_file_exits_zero() {
    let album = TempAlbum::new(&["test_adts.aac", "test_mono.mp3"]);
    let out = run(&["-R", "-r", "-c", album.dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "a library with a raw ADTS file should not exit non-zero: {:?}",
        out
    );
}

/// Issue #330: a file mp3rgain cannot adjust because of its *format* is
/// reported as a skip, not a failure, so one ALAC track in a library does not
/// make the whole run exit non-zero. ALAC used to surface symphonia's
/// "unsupported audio codec", which reads as a genuine error.
#[test]
fn an_unsupported_format_is_skipped_rather_than_failed() {
    let album = TempAlbum::new(&["test_alac.m4a", "test_mono.mp3"]);
    let out = run(&["-R", "-r", "-c", album.dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "an ALAC file in a library should not set the exit code: {:?}",
        out
    );

    let alac = album.files[0].to_str().unwrap();
    let out = run(&["-o", "json", "-r", alac]);
    assert!(
        out.status.success(),
        "ALAC alone should exit zero: {:?}",
        out
    );
    let json: serde_json::Value =
        serde_json::from_str(&stdout_of(&out)).expect("JSON output expected");
    assert_eq!(json["files"][0]["status"], "skipped");
    assert_eq!(json["summary"]["failed"], 0);
}

/// Issue #403: HE-AAC is skipped like ALAC, in either container, by every
/// command that would analyze it or change its gain, and the file is left as
/// it was.
#[test]
fn he_aac_is_skipped_and_left_untouched() {
    for fixture in ["test_he_aac.m4a", "test_he_aac.aac"] {
        let original = fs::read(Path::new("tests/fixtures").join(fixture)).unwrap();
        for args in [
            &["-g", "-2"][..],
            &["-r"],
            &["-a"],
            &["-r", "--tags-only"],
            &["-x"],
        ] {
            let album = TempAlbum::new(&[fixture]);
            let file = album.files[0].to_str().unwrap();
            let mut cmd = args.to_vec();
            cmd.extend(["-o", "json", file]);
            let out = run(&cmd);
            assert!(out.status.success(), "{fixture} {args:?}: {out:?}");
            let json = json_of(&out);
            assert_eq!(
                json["files"][0]["status"], "skipped",
                "{fixture} {args:?}: {json}"
            );
            assert_eq!(fs::read(file).unwrap(), original, "{fixture} {args:?}");
        }
    }
}

/// Album mode agrees with the track path: an unsupported member is dropped
/// from the set without failing the run, and an album with nothing adjustable
/// in it at all is a set of skips rather than "all files failed" (issue #330).
#[test]
fn album_mode_skips_unsupported_members_without_failing() {
    let mixed = TempAlbum::new(&["test_alac.m4a", "test_mono.mp3"]);
    let out = run(&["-R", "-a", "-c", mixed.dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "an ALAC member should not fail the album: {:?}",
        out
    );

    let alac_only = TempAlbum::new(&["test_alac.m4a"]);
    let out = run(&["-o", "json", "-a", alac_only.files[0].to_str().unwrap()]);
    assert!(
        out.status.success(),
        "an album with nothing adjustable should not fail: {:?}",
        out
    );
    let json: serde_json::Value =
        serde_json::from_str(&stdout_of(&out)).expect("JSON output expected");
    assert_eq!(json["files"][0]["status"], "skipped");
    assert_eq!(json["summary"]["failed"], 0);
}

/// The counterpart to the skips above: a genuinely broken file must still
/// fail, or the exit code stops meaning anything (issue #330).
#[test]
fn a_genuinely_unreadable_file_still_fails() {
    let album = TempAlbum::new(&["test_mono.mp3"]);
    let broken = album.dir.join("broken.mp3");
    fs::write(&broken, b"this is not an MP3 at all").expect("write broken file");

    for args in [
        vec!["-R", "-r", "-c"],
        vec!["-R", "-a", "-c", "--skip-errors"],
    ] {
        let mut args = args;
        args.push(album.dir.to_str().unwrap());
        let out = run(&args);
        assert!(
            !out.status.success(),
            "a corrupt file must still set the exit code ({:?}): {:?}",
            args,
            out
        );
    }
}

/// `fixture` after one `-g -2`, the result every run below must reproduce.
fn applied_once(fixture: &str) -> Vec<u8> {
    let reference = TempAlbum::new(&[fixture]);
    let out = run(&["-q", "-c", "-g", "-2", reference.args()[0]]);
    assert!(out.status.success(), "reference apply failed: {:?}", out);
    fs::read(&reference.files[0]).expect("read reference")
}

/// Issue #370: a file listed twice used to lose one change in parallel (both
/// jobs read the original, the later rename dropped the other's write) and get
/// two under `-j 1`. It is now applied once at every thread count, whatever
/// the spelling.
#[test]
fn a_file_listed_twice_is_applied_once() {
    for fixture in ["test_stereo.mp3", "test_adts.aac", "test_aac.m4a"] {
        let expected = applied_once(fixture);
        for threads in ["1", "4"] {
            let album = TempAlbum::new(&[fixture]);
            let file = album.args()[0];
            let respelled = format!("{}/./{}", album.dir.display(), fixture);
            let out = run(&["-q", "-c", "-j", threads, "-g", "-2", file, &respelled]);
            assert!(out.status.success(), "apply failed: {:?}", out);
            assert!(
                fs::read(&album.files[0]).expect("read applied") == expected,
                "{} listed twice with -j {} was not applied exactly once",
                fixture,
                threads
            );
        }
    }
}

/// Issue #370: the rename used to replace a symlink with a standalone copy and
/// leave its target untouched. The write now lands on the target, and a link
/// listed with its target is one file.
#[cfg(unix)]
#[test]
fn a_symlink_is_written_through_to_its_target() {
    for fixture in ["test_stereo.mp3", "test_adts.aac", "test_aac.m4a"] {
        let expected = applied_once(fixture);
        for with_target in [false, true] {
            let album = TempAlbum::new(&[fixture]);
            let link = album.dir.join(format!("link-{}", fixture));
            std::os::unix::fs::symlink(fixture, &link).expect("create symlink");

            let mut args = vec!["-q", "-c", "-g", "-2", link.to_str().unwrap()];
            if with_target {
                args.push(album.args()[0]);
            }
            let out = run(&args);
            assert!(out.status.success(), "apply failed: {:?}", out);
            assert!(
                fs::symlink_metadata(&link).expect("stat link").is_symlink(),
                "{}: the link was replaced by a regular file",
                fixture
            );
            assert!(
                fs::read(&album.files[0]).expect("read target") == expected,
                "{}: the target was not changed exactly once (with target listed: {})",
                fixture,
                with_target
            );
        }
    }
}

/// The ADTS audio, with any ID3v2 tag mp3rgain wrote skipped. Undo restores
/// the frames byte-for-byte; the empty tag container the `id3` crate leaves
/// behind is not part of that guarantee (MP3 undo behaves the same way).
fn adts_audio(data: &[u8]) -> &[u8] {
    if data.len() < 10 || &data[..3] != b"ID3" {
        return data;
    }
    let size = ((data[6] as usize & 0x7F) << 21)
        | ((data[7] as usize & 0x7F) << 14)
        | ((data[8] as usize & 0x7F) << 7)
        | (data[9] as usize & 0x7F);
    &data[10 + size..]
}

/// Issue #436: `-a -p` keeps the original mtime, although the album range is
/// written after the apply has restored it, as mp3gain's single tag write does.
/// Under `-s i` that write replaces the file through a temp file (#450).
#[test]
fn album_gain_with_p_keeps_mtime_after_the_album_range() {
    use mp3rgain::apply::{read_mtime, restore_timestamp};
    use mp3rgain::{read_gain_tags_auto, TagLayout};
    use std::time::{Duration, SystemTime};

    for (layout_arg, layout) in [("a", TagLayout::Ape), ("i", TagLayout::Id3v2)] {
        let album = TempAlbum::new(&["test_vbr.mp3", "test_simple_stereo.mp3"]);
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
        for file in &album.files {
            restore_timestamp(file, old);
        }
        let mut argv = vec!["-a", "-p", "-c", "-s", layout_arg];
        argv.extend(album.files.iter().map(|f| f.to_str().unwrap()));
        let out = run(&argv);
        assert!(out.status.success(), "{out:?}");

        for file in &album.files {
            let tags = read_gain_tags_auto(file, layout).unwrap();
            assert!(tags.album_minmax.is_some(), "-s {layout_arg}: {file:?}");
            assert_eq!(read_mtime(file), Some(old), "-s {layout_arg}: {file:?}");
        }
    }
}

/// Issue #450: `-a -s i` stores the album range as a TXXX frame, as mp3gain
/// does, and `-s d` removes it with the other frames.
#[test]
fn album_gain_under_s_i_writes_the_album_range_to_id3v2() {
    use mp3rgain::{read_gain_tags_auto, TagLayout};

    let album = TempAlbum::new(&["test_vbr.mp3", "test_simple_stereo.mp3"]);
    let mut argv = vec!["-a", "-c", "-s", "i"];
    argv.extend(album.files.iter().map(|f| f.to_str().unwrap()));
    let out = run(&argv);
    assert!(out.status.success(), "{out:?}");

    let ranges: Vec<(u8, u8)> = album.files.iter().map(|f| gain_range(f)).collect();
    let min = ranges.iter().map(|r| r.0).min().unwrap();
    let max = ranges.iter().map(|r| r.1).max().unwrap();
    let expected = mp3rgain::ape::format_minmax(min, max);
    for file in &album.files {
        let tags = read_gain_tags_auto(file, TagLayout::Id3v2).unwrap();
        assert_eq!(
            tags.album_minmax.as_deref(),
            Some(expected.as_str()),
            "{file:?}"
        );
        assert!(read_ape_tag_from_file(file).unwrap().is_none(), "{file:?}");
    }

    let file = album.files[0].to_str().unwrap();
    let out = run(&["-s", "d", "-s", "i", file]);
    assert!(out.status.success(), "{out:?}");
    let tags = read_gain_tags_auto(&album.files[0], TagLayout::Id3v2).unwrap();
    assert_eq!(tags.album_minmax, None);
}

/// Issue #451: `-g` shifts a stored `MP3GAIN_MINMAX` as mp3gain does and adds
/// none to a file without one. Under `-w` a range that would leave 0..=255 is
/// dropped, as mp3gain drops it.
#[test]
fn manual_gain_shifts_the_stored_range_and_adds_none() {
    use mp3rgain::{read_gain_tags_auto, TagLayout};

    for (layout, layout_arg) in [(TagLayout::Ape, "a"), (TagLayout::Id3v2, "i")] {
        let album = TempAlbum::new(&["test_vbr.mp3"]);
        let file = &album.files[0];
        let path = file.to_str().unwrap();
        let tags = || read_gain_tags_auto(file, layout).unwrap();

        let out = run(&["-g", "2", "-s", layout_arg, path]);
        assert!(out.status.success(), "{layout:?}: {out:?}");
        assert_eq!(tags().undo.as_deref(), Some("-002,-002,N"), "{layout:?}");
        assert_eq!(tags().minmax, None, "{layout:?}: -g added a range");

        let out = run(&["-u", "-s", layout_arg, path]);
        assert!(out.status.success(), "{layout:?}: {out:?}");
        let out = run(&["-a", "-c", "-s", layout_arg, path]);
        assert!(out.status.success(), "{layout:?}: {out:?}");
        let (min, max) = gain_range(file);
        let shifted = |by: u8| mp3rgain::ape::format_minmax(min + by, max + by);

        let out = run(&["-g", "2", "-s", layout_arg, path]);
        assert!(out.status.success(), "{layout:?}: {out:?}");
        assert_eq!(tags().minmax, Some(shifted(2)), "{layout:?}");
        assert_eq!(tags().album_minmax, Some(shifted(2)), "{layout:?}");

        let out = run(&["-g", "1", "-w", "-s", layout_arg, path]);
        assert!(out.status.success(), "{layout:?}: {out:?}");
        assert_eq!(tags().minmax, Some(shifted(3)), "{layout:?}");

        let out = run(&["-g", "100", "-w", "-s", layout_arg, path]);
        assert!(out.status.success(), "{layout:?}: {out:?}");
        assert_eq!(tags().minmax, None, "{layout:?}: wrapped range kept");
        assert_eq!(
            tags().album_minmax,
            None,
            "{layout:?}: wrapped album range kept"
        );
    }
}

/// `--audio-hash` (issue #491): one `<hash>  <path>` line per file.
fn audio_hashes(files: &[&str]) -> BTreeMap<String, String> {
    let mut args = vec!["--audio-hash"];
    args.extend_from_slice(files);
    let out = run(&args);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").expect("hash and path");
            assert!(hash.starts_with("mp3rgain-v1:"), "{line}");
            (path.to_string(), hash.to_string())
        })
        .collect()
}

/// The hash is the same before a gain change, after it, after track gain
/// with its tags, and after an undo, on MP3, M4A, and raw ADTS alike.
#[test]
fn audio_hash_survives_gain_changes_tags_and_undo() {
    let album = TempAlbum::new(&[
        "test_mono.mp3",
        "test_joint_stereo.mp3",
        "test_vbr.mp3",
        "test_aac.m4a",
        "test_adts.aac",
    ]);
    let files = album.args();
    let before = audio_hashes(&files);
    assert_eq!(before.len(), files.len());
    let originals: Vec<Vec<u8>> = album.files.iter().map(|f| fs::read(f).unwrap()).collect();

    for action in [
        &["-g", "3"][..],
        &["-r", "-c"],
        &["-u"],
        &["-g", "-2", "-s", "i"],
    ] {
        let mut args = action.to_vec();
        args.extend_from_slice(&files);
        let out = run(&args);
        assert!(out.status.success(), "{action:?}: {out:?}");
        assert_eq!(audio_hashes(&files), before, "after {action:?}");
    }
    for (file, original) in album.files.iter().zip(&originals) {
        assert_ne!(&fs::read(file).unwrap(), original, "{file:?} unchanged");
    }

    // The ADTS fixture is the M4A's stream, so the two hash alike.
    let hash_of = |name: &str| &before[album.dir.join(name).to_str().unwrap()];
    assert_eq!(hash_of("test_aac.m4a"), hash_of("test_adts.aac"));
}

#[test]
fn audio_hash_tsv_json_and_versions() {
    let mono = "tests/fixtures/test_mono.mp3";
    let text = audio_hashes(&[mono]);
    let hash = &text[mono];

    let out = run(&["--audio-hash=v1", mono]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("{hash}  {mono}\n")
    );
    let out = run(&["--audio-hash=1", "-o", "tsv", mono]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("File\tAudio hash\n{mono}\t{hash}\n")
    );
    let out = run(&["--audio-hash", "-o", "json", mono]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["files"][0]["audio_hash"], hash.as_str());

    let out = run(&["--audio-hash=v9", mono]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("available: v1"));
    for action in [&["-g", "2"][..], &["-r"], &["-u"], &["-x"], &["-s", "d"]] {
        let mut args = vec!["--audio-hash"];
        args.extend_from_slice(action);
        args.push(mono);
        let out = run(&args);
        assert!(!out.status.success(), "{action:?} was accepted");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("cannot be combined"),
            "{action:?}: {out:?}"
        );
    }
}

/// ALAC has no audio hash: a skip, like everywhere else, not a failure. A
/// missing file is a failure.
#[test]
fn audio_hash_skips_alac_and_fails_on_a_missing_file() {
    let out = run(&["--audio-hash", "tests/fixtures/test_alac.m4a"]);
    assert!(out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ALAC has no audio hash"));

    let out = run(&["--audio-hash", "tests/fixtures/missing.mp3"]);
    assert!(!out.status.success());
}
