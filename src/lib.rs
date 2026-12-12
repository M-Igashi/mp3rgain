//! # mp3rgain
//!
//! Lossless MP3 volume adjustment library - a modern mp3gain replacement.
//!
//! This library provides lossless MP3 volume adjustment by modifying
//! the `global_gain` field in each frame's side information.
//!
//! ## Features
//!
//! - **Lossless**: No re-encoding, preserves audio quality
//! - **Fast**: Direct binary manipulation, no audio decoding
//! - **Compatible**: Works with all MP3 files (MPEG1/2/2.5 Layer III)
//! - **Reversible**: Changes can be undone by applying negative gain
//!
//! ## Optional Features
//!
//! - **replaygain**: Enable ReplayGain analysis (requires symphonia)
//!   - Track gain calculation (`-r` flag)
//!   - Album gain calculation (`-a` flag)
//!
//! ## Example
//!
//! ```no_run
//! use mp3rgain::{apply_gain, apply_gain_db, analyze, GainOptions, Channel};
//! use std::path::Path;
//!
//! // Simple gain adjustment: +2 steps (+3.0 dB)
//! let frames = apply_gain(Path::new("song.mp3"), 2).unwrap();
//! println!("Modified {} frames", frames);
//!
//! // Or specify gain in dB directly
//! let frames = apply_gain_db(Path::new("song.mp3"), 4.5).unwrap();
//!
//! // Builder pattern for advanced options
//! GainOptions::new(5)
//!     .wrap(true)
//!     .undo(true)
//!     .apply(Path::new("song.mp3")).unwrap();
//!
//! // Channel-specific gain with undo support
//! GainOptions::new(3)
//!     .channel(Channel::Left)
//!     .undo(true)
//!     .apply(Path::new("song.mp3")).unwrap();
//! ```
//!
//! ## Modules
//!
//! - [`analysis`] - MP3 file analysis and amplitude detection
//! - [`apply`] - The unified apply pipeline both frontends drive ([`apply_with_options`])
//! - [`audiohash`] - A hash of the encoded audio that tags and gain changes leave alone ([`audio_hash`]);
//!   feature `audio-hash`, on by default
//! - [`gain`] - Gain adjustment operations and the [`GainOptions`] builder
//! - [`ape`] - APEv2 tag reading, writing, and management
//! - [`bitrate`] - Average bitrate and CBR/VBR of a file, for display
//! - [`id3v2`] - ReplayGain and undo values in ID3v2 TXXX frames
//! - [`replaygain`] - ReplayGain loudness analysis
//! - [`bs1770`] - ITU-R BS.1770 loudness engine for the RG2/R128 modes (feature-gated)
//! - [`albummeta`] - Album identity tags, deciding which files are one release
//! - [`mp4meta`] - MP4/M4A metadata handling
//! - [`aac`] - AAC bitstream parsing (feature-gated)
//! - [`adts`] - Raw ADTS AAC streams (feature-gated)
//! - [`error`] - The crate's [`Error`] and [`Result`] types
//!
//! ## Technical Details
//!
//! Each gain step scales amplitude by 2^(1/4) ≈ 1.505 dB (fixed by MP3 specification).
//! The global_gain field is 8 bits, allowing values 0-255.

// docs.rs is the API reference this crate's README points at, so every public
// item has to carry documentation. `warn` rather than `deny`: CI runs
// `cargo clippy -- -D warnings`, which is what enforces it, while a local
// build mid-edit still succeeds.
#![warn(missing_docs)]

#[cfg(feature = "aac")]
pub mod aac;
#[cfg(feature = "aac")]
mod aac_codebooks;
#[cfg(feature = "aac")]
pub mod adts;

pub mod albummeta;
pub mod analysis;
pub mod ape;
pub mod apply;
#[cfg(feature = "audio-hash")]
pub mod audiohash;
pub mod bitrate;
#[cfg(feature = "replaygain")]
pub mod bs1770;
pub mod error;
mod frame;
pub mod gain;
pub mod id3v2;
pub mod mp4meta;
pub mod replaygain;

pub use albummeta::{read_album_tags, repeated_position, AlbumLabel, AlbumTags, ReleaseKey};
pub use analysis::{
    analyze, analyze_data, find_max_amplitude, gain_range, is_mono, ChannelMode,
    MaxAmplitudeResult, Mp3Analysis, MpegVersion,
};
pub use ape::{
    delete_ape_tag, read_ape_tag, read_ape_tag_from_file, write_ape_album_minmax, write_ape_tag,
    ApeItem, ApeTag, TAG_MP3GAIN_ALBUM_MINMAX, TAG_MP3GAIN_MINMAX, TAG_MP3GAIN_UNDO,
    TAG_REPLAYGAIN_ALBUM_GAIN, TAG_REPLAYGAIN_ALBUM_PEAK, TAG_REPLAYGAIN_ALGORITHM,
    TAG_REPLAYGAIN_TRACK_GAIN, TAG_REPLAYGAIN_TRACK_PEAK,
};
pub use apply::{
    apply_with_options, predict_apply, write_album_minmax, write_album_minmax_with_layout,
    write_album_minmax_with_options, write_replaygain_tags_only, AacAlbumInfo, AlbumMinmaxOptions,
    ApplyOptions, ApplyReport, ClippingDetection, TagsOnlyOptions,
};
#[cfg(feature = "audio-hash")]
pub use audiohash::{audio_hash, audio_hash_data, AudioHash, AudioHashVersion};
pub use bitrate::{read_bitrate, Bitrate, BitrateMode};
pub use error::{Error, Result};
pub use gain::{
    album_clip_reduction, apply_gain, apply_gain_db, apply_gain_to_peak, db_to_linear, db_to_steps,
    max_unclipped_steps, peak_to_headroom_db, peak_to_pcm_sample, steps_to_db, undo_gain,
    would_clip, Channel, GainOptions, GAIN_STEP_DB, MAX_GAIN,
};
pub use id3v2::{
    delete_id3v2_replaygain, read_id3v2_replaygain, undo_gain_id3v2, write_id3v2_replaygain,
    Id3v2ReplayGain,
};

use replaygain::AudioFileType;
use std::path::{Path, PathBuf};

/// File extensions mp3rgain can process.
pub const SUPPORTED_EXTENSIONS: &[&str] = &["mp3", "m4a", "aac", "mp4"];

/// Returns true if `path` is a regular audio file mp3rgain can process.
/// Filters out macOS resource fork files (`._*`) and unsupported extensions.
pub fn is_supported_audio_path(path: &Path) -> bool {
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("._"))
    {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
}

/// Collect supported audio file paths from a directory.
///
/// When `recursive` is true, descends into subdirectories. Files are filtered
/// by [`is_supported_audio_path`]. The returned paths are not sorted.
pub fn collect_audio_files(dir: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    collect_audio_files_into(dir, recursive, &mut result)?;
    Ok(result)
}

/// Apply gain in dB, auto-dispatching by file format.
///
/// Classifies the file with [`AudioFileType::from_path`] and routes MP4/AAC
/// and raw ADTS through the AAC pipeline (which rewrites only the AAC
/// `global_gain` bitfields). All other files take the MP3 pipeline. A build
/// without the `aac` feature refuses AAC with [`Error::FeatureNotAvailable`].
///
/// Calling [`gain::apply_gain_db`] directly on an M4A file would scan the raw
/// bytes for MP3 sync words and overwrite the byte following any match,
/// corrupting the MP4 container — see issue #149.
pub fn apply_gain_db_auto(file_path: &Path, gain_db: f64) -> Result<usize> {
    let steps = gain::db_to_steps(gain_db);
    match AudioFileType::from_path(file_path) {
        AudioFileType::Mp3 => gain::apply_gain(file_path, steps),
        #[cfg(feature = "aac")]
        AudioFileType::Aac => aac::apply_aac_gain_to_path(file_path, file_path, steps),
        #[cfg(feature = "aac")]
        AudioFileType::Adts => {
            adts::apply_adts_gain(file_path, file_path, steps, None).map(|o| o.modified)
        }
        #[cfg(not(feature = "aac"))]
        _ => Err(Error::aac_unavailable()),
    }
}

/// Which container MP3 tags are written to.
///
/// The two tag families have different audiences. `REPLAYGAIN_*` is read by
/// players, and they look in ID3v2 — ffmpeg (and everything built on it) does
/// not read APEv2 on MP3 at all, and Rockbox only handles APE tags for WavPack
/// and Musepack. `MP3GAIN_UNDO` / `MP3GAIN_MINMAX` are read by nothing but the
/// mp3gain lineage, which looks in APEv2. [`TagLayout::Split`] therefore sends
/// each family where its readers are, and is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TagLayout {
    /// `REPLAYGAIN_*` in ID3v2 TXXX, `MP3GAIN_*` in APEv2. Default.
    #[default]
    Split,
    /// Everything in APEv2 — byte-for-byte mp3gain behaviour (`-s a`).
    Ape,
    /// Everything in ID3v2 TXXX (`-s i`).
    Id3v2,
}

impl TagLayout {
    /// Whether `REPLAYGAIN_*` goes to ID3v2 TXXX.
    pub fn replaygain_in_id3v2(self) -> bool {
        matches!(self, TagLayout::Split | TagLayout::Id3v2)
    }

    /// Whether `MP3GAIN_UNDO` / `MP3GAIN_MINMAX` go to ID3v2 TXXX.
    pub fn mp3gain_in_id3v2(self) -> bool {
        matches!(self, TagLayout::Id3v2)
    }
}

/// Undo previously-applied gain, auto-dispatching by file format and tag mode.
///
/// AAC files go through the AAC undo path. For MP3 the undo tag is read from
/// wherever `layout` puts it, falling back to the other container so a file
/// tagged under a different layout still rolls back.
pub fn undo_gain_auto(file_path: &Path, layout: TagLayout) -> Result<usize> {
    match AudioFileType::from_path(file_path) {
        AudioFileType::Mp3 => {}
        #[cfg(feature = "aac")]
        AudioFileType::Aac => return aac::undo_aac_gain(file_path),
        #[cfg(feature = "aac")]
        AudioFileType::Adts => return adts::undo_adts_gain(file_path),
        #[cfg(not(feature = "aac"))]
        _ => return Err(Error::aac_unavailable()),
    }
    let (use_id3v2, _) = mp3_undo_source(file_path, layout);

    // Issue #306: under the split layout the REPLAYGAIN_* values live in the
    // container that did not hold the undo tag, and they described the
    // pre-undo audio. Both undo paths strip those stale copies inside their
    // own temp-file write, so the rollback and the cleanup of both
    // containers land in one rename.
    if use_id3v2 {
        id3v2::undo_gain_id3v2(file_path)
    } else {
        gain::undo_gain(file_path)
    }
}

/// Delete ReplayGain / undo tags, auto-dispatching by file format and tag mode.
///
/// For AAC, deletes both the ReplayGain and undo freeform tags. For MP3, both
/// containers are cleared under [`TagLayout::Split`] — the point of `-s d` is
/// to leave no gain tags behind, and a split-tagged file has them in two
/// places.
pub fn delete_gain_tags_auto(file_path: &Path, layout: TagLayout) -> Result<()> {
    match AudioFileType::from_path(file_path) {
        AudioFileType::Aac => return mp4meta::delete_gain_tags(file_path),
        // Raw ADTS keeps everything in ID3v2, so that is the only container
        // to clear (issue #330).
        AudioFileType::Adts => return id3v2::delete_id3v2_replaygain(file_path),
        _ => {}
    }
    match layout {
        TagLayout::Id3v2 => id3v2::delete_id3v2_replaygain(file_path),
        TagLayout::Ape => ape::delete_ape_tag(file_path),
        TagLayout::Split => {
            id3v2::delete_id3v2_replaygain(file_path)?;
            ape::delete_ape_tag(file_path)
        }
    }
}

/// Configuration for [`undo_gain_auto_with_options`] and
/// [`delete_gain_tags_auto_with_options`].
///
/// Construct via `TagWriteOptions::default()` and set fields directly.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct TagWriteOptions {
    /// Which container the MP3 tags are in, as for [`undo_gain_auto`].
    pub tag_layout: TagLayout,
    /// `-p`: restore the file's mtime after the write, as
    /// [`ApplyOptions::preserve_timestamp`] does for an apply.
    pub preserve_timestamp: bool,
}

/// [`undo_gain_auto`] that can also keep the file's mtime, so a frontend does
/// not have to wrap the call to restore it (as #463 did for the album range).
/// The mtime is restored only when the undo changed something.
pub fn undo_gain_auto_with_options(file_path: &Path, opts: &TagWriteOptions) -> Result<usize> {
    let mtime = apply::read_mtime_if(file_path, opts.preserve_timestamp);
    let frames = undo_gain_auto(file_path, opts.tag_layout)?;
    if let (Some(mtime), true) = (mtime, frames > 0) {
        apply::restore_timestamp(file_path, mtime);
    }
    Ok(frames)
}

/// [`delete_gain_tags_auto`] that can also keep the file's mtime, as
/// [`undo_gain_auto_with_options`] does.
pub fn delete_gain_tags_auto_with_options(file_path: &Path, opts: &TagWriteOptions) -> Result<()> {
    let mtime = apply::read_mtime_if(file_path, opts.preserve_timestamp);
    delete_gain_tags_auto(file_path, opts.tag_layout)?;
    if let Some(mtime) = mtime {
        apply::restore_timestamp(file_path, mtime);
    }
    Ok(())
}

/// Tag store a [`StoredGainTags`] snapshot was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GainTagSource {
    /// MP4/AAC iTunes freeform tags.
    Aac,
    /// ID3v2 TXXX frames.
    Id3v2,
    /// APEv2 tag. `tag_present` distinguishes a file with no APE tag at all
    /// from one whose APE tag simply carries no mp3gain items.
    Ape {
        /// Whether the file had an APEv2 tag at all.
        tag_present: bool,
    },
    /// Both containers were read and merged ([`TagLayout::Split`]).
    Split,
}

impl GainTagSource {
    /// The undo and minmax item names as written in this container. The MP4
    /// freeform atoms are lowercase `mp3rgain_*`, unlike the uppercase
    /// `MP3GAIN_*` keys of APEv2 and ID3v2.
    pub fn undo_minmax_keys(self) -> (&'static str, &'static str) {
        match self {
            GainTagSource::Aac => (mp4meta::UNDO_TAG, mp4meta::MINMAX_TAG),
            _ => (TAG_MP3GAIN_UNDO, TAG_MP3GAIN_MINMAX),
        }
    }
}

/// Owned snapshot of the gain tags stored in one file, as returned by
/// [`read_gain_tags_auto`]. `None` means the tag is absent (not an error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGainTags {
    /// Which container these values were read from.
    pub source: GainTagSource,
    /// `REPLAYGAIN_TRACK_GAIN` as stored. Parse with
    /// [`track_gain_db`](Self::track_gain_db).
    pub track_gain: Option<String>,
    /// `REPLAYGAIN_TRACK_PEAK` as stored. Parse with
    /// [`track_peak_value`](Self::track_peak_value).
    pub track_peak: Option<String>,
    /// `REPLAYGAIN_ALBUM_GAIN` as stored.
    pub album_gain: Option<String>,
    /// `REPLAYGAIN_ALBUM_PEAK` as stored.
    pub album_peak: Option<String>,
    /// `REPLAYGAIN_ALGORITHM`; only written by the `--rg2` / `--r128` modes,
    /// so `None` on anything measured with mp3gain-compatible ReplayGain 1.0.
    pub algorithm: Option<String>,
    /// `MP3GAIN_UNDO`. Its sign convention differs by container: see
    /// [`ape::format_undo_value`].
    pub undo: Option<String>,
    /// `MP3GAIN_MINMAX`, the post-apply `global_gain` range.
    pub minmax: Option<String>,
    /// `MP3GAIN_ALBUM_MINMAX`, MP3 only; always `None` for AAC.
    pub album_minmax: Option<String>,
}

impl StoredGainTags {
    /// Snapshot of the ID3v2 TXXX frames `rg` carries, without the album
    /// range, which `Id3v2ReplayGain` has no field for.
    fn from_id3v2(rg: id3v2::Id3v2ReplayGain) -> Self {
        Self {
            source: GainTagSource::Id3v2,
            track_gain: rg.track_gain,
            track_peak: rg.track_peak,
            album_gain: rg.album_gain,
            album_peak: rg.album_peak,
            algorithm: rg.algorithm,
            undo: rg.undo,
            minmax: rg.minmax,
            album_minmax: None,
        }
    }

    /// Snapshot of an APEv2 tag's ReplayGain and mp3gain items, or of a file
    /// without one.
    fn from_ape(tag: Option<ape::ApeTag>) -> Self {
        let Some(tag) = tag else {
            return Self::empty(GainTagSource::Ape { tag_present: false });
        };
        let get = |key: &str| tag.get(key).map(str::to_string);
        Self {
            source: GainTagSource::Ape { tag_present: true },
            track_gain: get(TAG_REPLAYGAIN_TRACK_GAIN),
            track_peak: get(TAG_REPLAYGAIN_TRACK_PEAK),
            album_gain: get(TAG_REPLAYGAIN_ALBUM_GAIN),
            album_peak: get(TAG_REPLAYGAIN_ALBUM_PEAK),
            algorithm: get(TAG_REPLAYGAIN_ALGORITHM),
            undo: get(TAG_MP3GAIN_UNDO),
            minmax: get(TAG_MP3GAIN_MINMAX),
            album_minmax: get(TAG_MP3GAIN_ALBUM_MINMAX),
        }
    }

    /// A snapshot with every tag absent, attributed to `source`.
    pub fn empty(source: GainTagSource) -> Self {
        Self {
            source,
            track_gain: None,
            track_peak: None,
            album_gain: None,
            album_peak: None,
            algorithm: None,
            undo: None,
            minmax: None,
            album_minmax: None,
        }
    }

    /// `REPLAYGAIN_TRACK_GAIN` parsed to dB, if present and well-formed.
    pub fn track_gain_db(&self) -> Option<f64> {
        self.track_gain.as_deref().and_then(ape::parse_rg_gain)
    }

    /// `REPLAYGAIN_TRACK_PEAK` parsed to a linear peak.
    pub fn track_peak_value(&self) -> Option<f64> {
        self.track_peak.as_deref().and_then(ape::parse_rg_peak)
    }

    /// `REPLAYGAIN_ALBUM_GAIN` parsed to dB.
    pub fn album_gain_db(&self) -> Option<f64> {
        self.album_gain.as_deref().and_then(ape::parse_rg_gain)
    }

    /// `REPLAYGAIN_ALBUM_PEAK` parsed to a linear peak.
    pub fn album_peak_value(&self) -> Option<f64> {
        self.album_peak.as_deref().and_then(ape::parse_rg_peak)
    }

    /// `(gain_db, peak)` from `REPLAYGAIN_TRACK_*` when the stored values can
    /// stand in for a ReplayGain 1.0 analysis (`-s R`, issue #298): both tags
    /// present and parseable, and no `REPLAYGAIN_ALGORITHM` marker, which
    /// would mean BS.1770 values that don't match the RG1 target. The CLI's
    /// `-s R` and the GUI's "Use stored tags" share this rule.
    pub fn rg1_track_values(&self) -> Option<(f64, f64)> {
        if self.algorithm.is_some() {
            return None;
        }
        Some((self.track_gain_db()?, self.track_peak_value()?))
    }

    /// Album variant of [`Self::rg1_track_values`]: additionally requires the
    /// `REPLAYGAIN_ALBUM_*` pair.
    pub fn rg1_album_values(&self) -> Option<StoredAlbumValues> {
        let (track_gain_db, track_peak) = self.rg1_track_values()?;
        Some(StoredAlbumValues {
            track_gain_db,
            track_peak,
            album_gain_db: self.album_gain_db()?,
            album_peak: self.album_peak_value()?,
        })
    }

    /// True if at least one gain tag is present.
    pub fn has_any(&self) -> bool {
        self.track_gain.is_some()
            || self.track_peak.is_some()
            || self.album_gain.is_some()
            || self.album_peak.is_some()
            || self.algorithm.is_some()
            || self.undo.is_some()
            || self.minmax.is_some()
            || self.album_minmax.is_some()
    }
}

/// Read stored gain tags (ReplayGain plus mp3gain undo/minmax) without
/// modifying the file, auto-dispatching by file format and tag mode.
///
/// Mirrors [`delete_gain_tags_auto`]'s dispatch: AAC files read the MP4
/// freeform tags, MP3 files read whichever container(s) `layout` uses. Under
/// [`TagLayout::Split`] both are read and merged — each field prefers the
/// container it is written to, then falls back to the other, so tags left by
/// mp3gain or by an earlier `-s i` run still show up. The AAC branch is
/// fail-soft (unreadable tags come back empty); ID3v2/APE read errors are
/// propagated.
pub fn read_gain_tags_auto(file_path: &Path, layout: TagLayout) -> Result<StoredGainTags> {
    match AudioFileType::from_path(file_path) {
        AudioFileType::Aac => {
            let (undo_tags, rg_tags) = mp4meta::read_gain_tags(file_path).unwrap_or_default();
            return Ok(StoredGainTags {
                source: GainTagSource::Aac,
                track_gain: rg_tags.track_gain().map(str::to_string),
                track_peak: rg_tags.track_peak().map(str::to_string),
                album_gain: rg_tags.album_gain().map(str::to_string),
                album_peak: rg_tags.album_peak().map(str::to_string),
                algorithm: rg_tags.algorithm().map(str::to_string),
                undo: undo_tags.undo().map(str::to_string),
                minmax: undo_tags.minmax().map(str::to_string),
                album_minmax: None,
            });
        }
        // Raw ADTS writes to ID3v2 whatever the layout, so that is where its
        // tags are read from too (issue #330).
        AudioFileType::Adts => {
            return Ok(StoredGainTags::from_id3v2(id3v2::read_id3v2_replaygain(
                file_path,
            )?))
        }
        _ => {}
    }
    if layout.mp3gain_in_id3v2() {
        let (rg, album_minmax) = id3v2::read_id3v2_stored(file_path)?;
        return Ok(StoredGainTags {
            album_minmax,
            ..StoredGainTags::from_id3v2(rg)
        });
    }
    if layout == TagLayout::Split {
        let (id3, id3_album_minmax) = id3v2::read_id3v2_stored(file_path)?;
        let ape = StoredGainTags::from_ape(ape::read_ape_tag_from_file(file_path)?);
        return Ok(StoredGainTags {
            source: GainTagSource::Split,
            track_gain: id3.track_gain.or(ape.track_gain),
            track_peak: id3.track_peak.or(ape.track_peak),
            album_gain: id3.album_gain.or(ape.album_gain),
            album_peak: id3.album_peak.or(ape.album_peak),
            algorithm: id3.algorithm.or(ape.algorithm),
            undo: ape.undo.or(id3.undo),
            minmax: ape.minmax.or(id3.minmax),
            album_minmax: ape.album_minmax.or(id3_album_minmax),
        });
    }
    Ok(StoredGainTags::from_ape(ape::read_ape_tag_from_file(
        file_path,
    )?))
}

/// One file's stored RG1 values in album mode, from
/// [`StoredGainTags::rg1_album_values`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredAlbumValues {
    /// This file's `REPLAYGAIN_TRACK_GAIN` in dB.
    pub track_gain_db: f64,
    /// This file's `REPLAYGAIN_TRACK_PEAK` as a linear peak.
    pub track_peak: f64,
    /// `REPLAYGAIN_ALBUM_GAIN` in dB, shared by every album member.
    pub album_gain_db: f64,
    /// `REPLAYGAIN_ALBUM_PEAK`, the loudest peak in the album.
    pub album_peak: f64,
}

/// Two stored `REPLAYGAIN_ALBUM_GAIN` values are "the same album" within this
/// many dB: the 6-decimal tag format and mp3gain's own rounding both stay
/// well inside it.
pub const ALBUM_GAIN_TOLERANCE_DB: f64 = 0.05;

/// The shared album gain and the loudest album peak across the members of
/// one album, from each file's stored `(album_gain_db, album_peak)`, or
/// `None` if the set is empty or the gains disagree by more than
/// [`ALBUM_GAIN_TOLERANCE_DB`]. Stored values are residuals of each file's
/// current loudness, so a partial or inconsistent set cannot be mixed with a
/// fresh analysis: any gap means the whole album gets rescanned (`-s R`,
/// issue #298; GUI issue #302).
pub fn consistent_album_gain(values: impl IntoIterator<Item = (f64, f64)>) -> Option<(f64, f64)> {
    let mut album_gain: Option<f64> = None;
    let mut album_peak: f64 = 0.0;
    for (gain, peak) in values {
        album_peak = album_peak.max(peak);
        match album_gain {
            Some(g) if (g - gain).abs() > ALBUM_GAIN_TOLERANCE_DB => return None,
            Some(_) => {}
            None => album_gain = Some(gain),
        }
    }
    Some((album_gain?, album_peak))
}

/// Expand directories in `paths` into the supported audio files they contain
/// (recursively), keeping plain file paths as they are and preserving input
/// order. Shared by the CLI's `-R` and the GUI's folder drop / Add Folder, so
/// the two agree on what a directory expands to.
pub fn expand_audio_paths(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut result = Vec::with_capacity(paths.len());
    for path in paths {
        if path.is_dir() {
            result.extend(collect_audio_files(path, true)?);
        } else {
            result.push(path.clone());
        }
    }
    Ok(result)
}

/// Read the cumulative *applied* left-channel gain, in steps, without
/// modifying the file — i.e. how much louder the file currently is than its
/// original, which an undo would roll back.
///
/// The on-disk sign convention differs by container (MP3 stores the undo
/// delta, AAC the applied gain — see [`ape::format_undo_value`]), so the MP3
/// values are negated here and the returned number means the same thing for
/// every format. Mirrors [`undo_gain_auto`]'s container dispatch, so the value
/// matches what `undo_gain_auto` would actually reverse. Returns `None` if the
/// tag is absent or unreadable.
pub fn read_undo_steps(file_path: &Path, layout: TagLayout) -> Option<i32> {
    read_undo_channel_steps(file_path, layout).map(|(left, _)| left)
}

/// [`read_undo_steps`] for both channels, as `(left, right)`. The two differ
/// only on an MP3 one of whose channels was adjusted on its own (`-l`), which
/// leaves the file at no single level a caller could shift a reading by.
pub fn read_undo_channel_steps(file_path: &Path, layout: TagLayout) -> Option<(i32, i32)> {
    // MP3 stores the undo delta (the value to re-add to restore the
    // original), so the applied gain is its negation.
    let applied = |undo: &str| {
        let (left, right) = ape::parse_undo_values(Some(undo));
        (left.wrapping_neg(), right.wrapping_neg())
    };
    match AudioFileType::from_path(file_path) {
        AudioFileType::Aac => {
            let undo_tags = mp4meta::read_undo_tags(file_path).ok()?;
            // AAC already stores the applied gain.
            undo_tags
                .undo()
                .map(|undo| ape::parse_undo_values(Some(undo)))
        }
        // Raw ADTS keeps the MP3 undo-delta convention, in ID3v2 only.
        AudioFileType::Adts => id3v2_undo(file_path).as_deref().map(applied),
        // The container undo_gain_auto would roll back from.
        _ => mp3_undo_source(file_path, layout).1.as_deref().map(applied),
    }
}

fn id3v2_undo(file_path: &Path) -> Option<String> {
    id3v2::read_id3v2_replaygain(file_path).ok()?.undo
}

/// Which container an MP3's undo comes from, `true` for ID3v2, with its
/// `MP3GAIN_UNDO` value: the layout's own container, unless only the other
/// one holds an undo tag. With neither, the layout's own, so the undo reports
/// that container's missing tag.
fn mp3_undo_source(file_path: &Path, layout: TagLayout) -> (bool, Option<String>) {
    let read = |id3v2: bool| {
        if id3v2 {
            id3v2_undo(file_path)
        } else {
            let tag = ape::read_ape_tag_from_file(file_path).ok().flatten()?;
            tag.get(TAG_MP3GAIN_UNDO).map(str::to_string)
        }
    };
    let own = layout.mp3gain_in_id3v2();
    match read(own) {
        Some(undo) => (own, Some(undo)),
        None => match read(!own) {
            Some(undo) => (!own, Some(undo)),
            None => (own, None),
        },
    }
}

fn collect_audio_files_into(dir: &Path, recursive: bool, result: &mut Vec<PathBuf>) -> Result<()> {
    let entries = std::fs::read_dir(dir).map_err(|e| Error::io_read(dir, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| Error::io_read(dir, e))?;
        let file_type = entry.file_type().map_err(|e| Error::io_read(dir, e))?;
        let path = entry.path();
        if file_type.is_dir() {
            if recursive {
                collect_audio_files_into(&path, recursive, result)?;
            }
        } else if is_supported_audio_path(&path) {
            result.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod undo_steps_tests {
    use super::*;
    use std::io::Write;

    fn write_temp(name: &str, data: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join("mp3rgain_undo_steps_tests");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(name);
        std::fs::File::create(&path)
            .unwrap()
            .write_all(data)
            .unwrap();
        path
    }

    /// `read_undo_steps` must report the cumulative *applied* gain, whichever
    /// container the tag came from. MP3 stores the undo delta (the negation of
    /// the applied gain), so a file that had +4 steps applied carries
    /// `-004,-004` and must read back as `+4`.
    ///
    /// The GUI reverses its displayed volume / gain columns by this value
    /// after an undo, so a sign flip here silently doubled the error instead
    /// of cancelling it, and left the cached peak wrong for the next
    /// prevent-clipping check.
    #[test]
    fn read_undo_steps_reports_applied_gain_for_mp3() {
        let mut tag = ape::ApeTag::new();
        // What an apply of +4 steps records.
        tag.set_undo_gain(-4, -4, false);
        let data = ape::replace_ape_tag(&vec![0u8; 8_000], &tag);
        let path = write_temp("applied_plus4.mp3", &data);

        for layout in [TagLayout::Split, TagLayout::Ape] {
            assert_eq!(
                read_undo_steps(&path, layout),
                Some(4),
                "{layout:?} should report the applied gain, not the stored delta"
            );
        }

        // An attenuating apply reads back negative.
        let mut tag = ape::ApeTag::new();
        tag.set_undo_gain(3, 3, false);
        let data = ape::replace_ape_tag(&vec![0u8; 8_000], &tag);
        let path = write_temp("applied_minus3.mp3", &data);
        assert_eq!(read_undo_steps(&path, TagLayout::Split), Some(-3));

        // No tag at all stays None rather than reading as 0.
        let path = write_temp("untagged.mp3", &vec![0u8; 8_000]);
        assert_eq!(read_undo_steps(&path, TagLayout::Split), None);
    }

    /// Issue #471: after `-l` the channels carry different values, and the
    /// left one alone hides it. What `-l 1 2` records reads back as (0, 2).
    #[test]
    fn read_undo_channel_steps_reports_both_channels() {
        let mut tag = ape::ApeTag::new();
        tag.set_undo_gain(0, -2, false);
        let data = ape::replace_ape_tag(&vec![0u8; 8_000], &tag);
        let path = write_temp("right_plus2.mp3", &data);

        assert_eq!(
            read_undo_channel_steps(&path, TagLayout::Split),
            Some((0, 2))
        );
        assert_eq!(read_undo_steps(&path, TagLayout::Split), Some(0));
    }
}

#[cfg(test)]
mod stored_tag_tests {
    use super::*;

    fn tags(track: Option<&str>, peak: Option<&str>, algorithm: Option<&str>) -> StoredGainTags {
        StoredGainTags {
            track_gain: track.map(str::to_string),
            track_peak: peak.map(str::to_string),
            algorithm: algorithm.map(str::to_string),
            ..StoredGainTags::empty(GainTagSource::Split)
        }
    }

    /// The `-s R` trust rule shared by the CLI and GUI: both track values
    /// parse, and no BS.1770 marker.
    #[test]
    fn rg1_track_values_requires_both_values_and_no_algorithm_marker() {
        let (gain, peak) = tags(Some("+1.500000 dB"), Some("0.912345"), None)
            .rg1_track_values()
            .unwrap();
        assert!((gain - 1.5).abs() < 1e-9);
        assert!((peak - 0.912345).abs() < 1e-9);

        assert!(tags(Some("+1.5 dB"), None, None)
            .rg1_track_values()
            .is_none());
        assert!(tags(None, Some("0.9"), None).rg1_track_values().is_none());
        assert!(tags(Some("junk"), Some("0.9"), None)
            .rg1_track_values()
            .is_none());
        assert!(tags(Some("+1.5 dB"), Some("0.9"), Some("ITU-R BS.1770"))
            .rg1_track_values()
            .is_none());
    }

    #[test]
    fn rg1_album_values_needs_the_album_pair_too() {
        let mut t = tags(Some("+1.5 dB"), Some("0.9"), None);
        assert!(t.rg1_album_values().is_none());
        t.album_gain = Some("-2.000000 dB".into());
        t.album_peak = Some("0.999".into());
        let v = t.rg1_album_values().unwrap();
        assert!((v.album_gain_db - -2.0).abs() < 1e-9);
        assert!((v.album_peak - 0.999).abs() < 1e-9);
        assert!((v.track_gain_db - 1.5).abs() < 1e-9);
    }

    /// Members must agree on the album gain (within the tolerance) and the
    /// album peak is the loudest member's. A gap or a disagreement means the
    /// whole album gets rescanned.
    #[test]
    fn consistent_album_gain_agrees_within_tolerance_and_takes_max_peak() {
        let (gain, peak) =
            consistent_album_gain([(-3.0, 0.8), (-3.04, 0.95), (-2.97, 0.5)]).unwrap();
        assert!(
            (gain - -3.0).abs() < 1e-9,
            "first member's gain is reported"
        );
        assert!((peak - 0.95).abs() < 1e-9);

        assert!(consistent_album_gain([(-3.0, 0.8), (-3.2, 0.9)]).is_none());
        assert!(consistent_album_gain(std::iter::empty()).is_none());
    }
}

#[cfg(all(test, feature = "aac"))]
mod auto_dispatch_tests {
    use super::*;
    use std::io::Write;

    /// Regression for issue #149: applying gain to an MP4 file via the
    /// auto-dispatcher must NOT run the MP3 sync-word scanner, which would
    /// overwrite bytes inside MP4 atoms whenever they happen to look like a
    /// valid MPEG L3 frame header and corrupt the container.
    ///
    /// The crafted MP4 below embeds a 72-byte MPEG2.5 L3 8kbps frame header
    /// immediately after the ftyp box. The buggy MP3 path would treat byte 27
    /// (the `global_gain` location inside the side info) as a writable gain
    /// slot and rewrite it. The dispatch must hand the file to the AAC path
    /// (which rejects it cleanly because there's no `mdat`) and leave the
    /// bytes untouched.
    #[test]
    fn auto_dispatch_does_not_corrupt_mp4_when_payload_mimics_mp3_frame() {
        let dir = std::env::temp_dir().join("mp3rgain_issue_149");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("fake.m4a");

        // ftyp box (20 bytes) + two back-to-back MPEG2.5 L3 8kbps/11025Hz stereo
        // "frames" (52 bytes each). The MP3 scanner validates a frame by looking
        // for another sync word at next_pos or by next_pos == audio_end — so two
        // chained frames make the first one parse as valid.
        let mut bytes = vec![
            0x00, 0x00, 0x00, 0x14, b'f', b't', b'y', b'p', b'M', b'4', b'A', b' ', 0x00, 0x00,
            0x00, 0x00, b'M', b'4', b'A', b' ', // ftyp box (20 bytes, accepted brand)
        ];
        let frame_header = [0xFFu8, 0xE3, 0x10, 0x00];
        bytes.extend_from_slice(&frame_header);
        bytes.resize(20 + 52, 0x55); // pad first frame to 52 bytes
        bytes.extend_from_slice(&frame_header);
        bytes.resize(20 + 52 + 52, 0x55); // pad second frame to 52 bytes
        let original = bytes.clone();

        std::fs::File::create(&path)
            .unwrap()
            .write_all(&bytes)
            .unwrap();

        let _ = apply_gain_db_auto(&path, 3.0);

        let after = std::fs::read(&path).unwrap();
        assert_eq!(
            after, original,
            "MP4 bytes must be untouched by auto dispatch"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
