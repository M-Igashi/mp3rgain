pub mod albumgroup;
pub mod apply;
pub mod audio_hash;
pub mod info;
pub mod max_amplitude;
pub mod replaygain;
pub mod tags;
pub mod threading;
pub mod undo;
pub mod utils;

use anyhow::Result;
use colored::*;

use crate::cli::options::{AlbumGrouping, Options, StoredTagMode};
use crate::cli::parse_args::{dedup_files, expand_files_recursive};

use apply::{cmd_apply, cmd_apply_channel};
use audio_hash::cmd_audio_hash;
use info::cmd_info;
use max_amplitude::cmd_max_amplitude;
use replaygain::{cmd_album_gain, cmd_album_gain_grouped, cmd_track_gain};
use tags::{cmd_check_tags, cmd_delete_tags};
use undo::cmd_undo;

/// Validate options and dispatch to the appropriate `cmd_*` handler.
pub fn run(mut opts: Options) -> Result<()> {
    // Validate options
    if opts.files.is_empty() {
        eprintln!("{}: no files specified", "error".red().bold());
        std::process::exit(1);
    }

    // Expand files if recursive mode
    if opts.recursive {
        // --album-depth counts levels from the arguments as typed, which the
        // expansion below flattens away (issue #331).
        opts.arg_roots = opts.files.clone();
        opts.files = expand_files_recursive(&opts.files)?;
        if opts.files.is_empty() {
            eprintln!("{}: no audio files found (MP3/M4A)", "error".red().bold());
            std::process::exit(1);
        }
    }

    // A file listed twice, directly, through a symlink or by overlapping -R
    // roots, is processed once (issue #370).
    let duplicates = dedup_files(&mut opts.files);
    if duplicates > 0 && opts.text_output() {
        eprintln!(
            "{}: {} duplicate path(s) skipped; a file listed more than once is processed once",
            "note".cyan(),
            duplicates
        );
    }

    // Configure the global rayon pool from -j / --threads / MP3RGAIN_THREADS.
    // Default is std::thread::available_parallelism(); -j 1 forces serial.
    let threads = threading::effective_threads(&opts);
    threading::install_global_pool(threads);
    // Resolved once, so later effective_threads calls do not re-read the
    // environment.
    opts.threads = Some(threads);
    // Dividing a track across workers only pays when the pool would otherwise
    // sit idle, which is decided by the whole run rather than by any one
    // album or file (issue #337).
    opts.chunk_tracks = threads > 1 && opts.files.len() < threads;

    // -f option warning (assume MPEG2)
    if opts.assume_mpeg2 && opts.text_output() {
        eprintln!(
            "{}: -f (assume MPEG2) is accepted for compatibility but has no effect",
            "note".cyan()
        );
    }

    // -s r warning: recalculation is mp3rgain's default, so the flag only
    // matters as an override of -s R (issues #253, #298)
    if opts.force_recalc && !opts.use_stored_tags && opts.text_output() {
        eprintln!(
            "{}: -s r (force recalculation) is accepted for compatibility but has no effect (recalculation is the default; use -s R to reuse stored tags)",
            "note".cyan()
        );
    }

    // -s R warning: tell the user up front when stored tags will be ignored
    // (see Options::stored_tags_usable for the reasons)
    if opts.use_stored_tags && !opts.stored_tags_usable() && opts.text_output() {
        eprintln!(
            "{}: -s R is ignored with -s r, -d/-m modifiers, or --rg2/--r128; files will be re-analyzed",
            "note".cyan()
        );
    }

    // Determine action based on options. parse_args has refused every other
    // action next to --audio-hash.
    if let Some(version) = opts.audio_hash {
        return cmd_audio_hash(&opts.files, version, &opts);
    }

    if opts.max_amplitude_only {
        // -x: only find max amplitude
        return cmd_max_amplitude(&opts.files, &opts);
    }

    if opts.stored_tag_mode == StoredTagMode::Delete {
        // -s d: delete stored tag info. With -u, cmd_delete_tags undoes the
        // frame-level gain first: deleting first would destroy MP3GAIN_UNDO
        // and make the applied gain permanently irreversible (issue #305).
        return cmd_delete_tags(&opts.files, &opts);
    }

    if opts.stored_tag_mode == StoredTagMode::Check {
        // -s c: check/show stored tag info
        return cmd_check_tags(&opts.files, &opts);
    }

    if opts.undo {
        // -u: undo from the stored undo value
        return cmd_undo(&opts.files, &opts);
    }

    if opts.album_gain && !opts.skip_album {
        // -a: apply album gain (ReplayGain). --album-by splits the run into
        // one album per directory or per release instead of pooling.
        if opts.album_by != AlbumGrouping::Pooled {
            return cmd_album_gain_grouped(&opts.files, &opts);
        }
        return cmd_album_gain(&opts.files, &opts);
    }

    // -e on its own is not an action but mp3gain's track-only analysis,
    // handled by cmd_info below (issue #378). -a -e and -e --tags-only still
    // mean track gain.
    if opts.track_gain || (opts.skip_album && (opts.album_gain || opts.tags_only)) {
        // -r: apply track gain (ReplayGain)
        return cmd_track_gain(&opts.files, &opts);
    }

    if let Some((channel, steps)) = opts.channel_gain {
        // -l: apply channel-specific gain
        return cmd_apply_channel(&opts.files, channel, steps, &opts);
    }

    if let Some(steps) = opts.gain_steps {
        // -g: apply fixed gain steps
        cmd_apply(&opts.files, steps, &opts)
    } else {
        // Default: analyze files (mp3gain compatible), without the album
        // summary under -e. With -d modifier, perform ReplayGain analysis
        cmd_info(&opts.files, &opts)
    }
}
