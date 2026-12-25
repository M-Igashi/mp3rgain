//! ITU-R BS.1770-4 integrated loudness measurement (K-weighting + gating).
//!
//! This is the measurement engine behind the opt-in ReplayGain 2.0 (`--rg2`)
//! and EBU R128 (`--r128`) analysis modes (issues #269 / #270). It runs
//! alongside — never instead of — the ReplayGain 1.0 analyzer in
//! [`crate::replaygain`], which stays the default for mp3gain compatibility.
//!
//! The pipeline per BS.1770-4:
//!
//! 1. K-weighting: a high-shelf ("head") filter cascaded with an RLB
//!    high-pass, per channel. The spec tabulates coefficients only for
//!    48 kHz; they are derived analytically here for any sample rate.
//! 2. Gating blocks: 400 ms windows with 75% overlap (100 ms step).
//!    Block energy is the channel-weighted mean square of the filtered
//!    signal (weights: 1.0 for L/R/C, 1.41 for surround, 0 for LFE).
//! 3. Gating: blocks below -70 LUFS are dropped (absolute gate); the mean
//!    of the survivors minus 10 LU forms the relative gate; integrated
//!    loudness is the mean energy of blocks passing both gates.
//!
//! Input samples are normalized floats (digital full scale = 1.0) — unlike
//! the RG1 analyzer, which expects 16-bit-scaled samples, because LUFS is
//! defined relative to full scale.

/// The K-weighting cascade has ~+0.691 dB of gain at 997 Hz; BS.1770 cancels
/// it with this constant so a 997 Hz reference tone reads its dBFS level.
const LOUDNESS_OFFSET: f64 = -0.691;

/// Absolute gating threshold from BS.1770-4.
const ABSOLUTE_GATE_LUFS: f64 = -70.0;

/// Relative gate sits this many LU below the mean of the absolutely-gated
/// blocks; in energy terms a factor of 10^(-10/10) = 0.1.
const RELATIVE_GATE_FACTOR: f64 = 0.1;

fn energy_to_loudness(energy: f64) -> f64 {
    LOUDNESS_OFFSET + 10.0 * energy.log10()
}

fn loudness_to_energy(lufs: f64) -> f64 {
    10f64.powf((lufs - LOUDNESS_OFFSET) / 10.0)
}

/// Samples in one 100 ms sub-block, rounded to the nearest sample. A divided
/// track is cut on this grid (issue #337), so the planner and the analyzer
/// have to agree on it exactly.
pub(crate) fn subblock_len(sample_rate: u32) -> usize {
    (sample_rate as usize + 5) / 10
}

/// Second-order IIR section, direct form II transposed.
#[derive(Clone)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn new(coeffs: (f64, f64, f64, f64, f64)) -> Self {
        let (b0, b1, b2, a1, a2) = coeffs;
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Stage-1 shelving filter coefficients `(b0, b1, b2, a1, a2)`.
///
/// Analytic derivation of the BS.1770 pre-filter for an arbitrary sample
/// rate (same parameterization as libebur128, after Brecht De Man,
/// "Evaluation of Implementations of the EBU R128 Loudness Measurement").
/// At 48 kHz this reproduces the coefficient table in BS.1770-4.
fn shelf_coefficients(sample_rate: f64) -> (f64, f64, f64, f64, f64) {
    let f0 = 1681.974450955533;
    let gain_db = 3.999843853973347;
    let q = 0.7071752369554196;

    let k = (std::f64::consts::PI * f0 / sample_rate).tan();
    let vh = 10f64.powf(gain_db / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;

    (
        (vh + vb * k / q + k * k) / a0,
        2.0 * (k * k - vh) / a0,
        (vh - vb * k / q + k * k) / a0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    )
}

/// Stage-2 RLB high-pass filter coefficients `(b0, b1, b2, a1, a2)`.
fn highpass_coefficients(sample_rate: f64) -> (f64, f64, f64, f64, f64) {
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;

    let k = (std::f64::consts::PI * f0 / sample_rate).tan();
    let a0 = 1.0 + k / q + k * k;

    (
        1.0,
        -2.0,
        1.0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    )
}

/// K-weighting filter for one channel: shelf then RLB high-pass.
#[derive(Clone)]
struct KWeightingFilter {
    shelf: Biquad,
    highpass: Biquad,
}

impl KWeightingFilter {
    fn new(sample_rate: u32) -> Self {
        let fs = sample_rate as f64;
        Self {
            shelf: Biquad::new(shelf_coefficients(fs)),
            highpass: Biquad::new(highpass_coefficients(fs)),
        }
    }

    #[inline]
    fn process(&mut self, sample: f64) -> f64 {
        self.highpass.process(self.shelf.process(sample))
    }
}

/// BS.1770 channel weights by channel count, assuming the usual ordering
/// (L R [C] [LFE] Ls Rs). Mono and stereo — the only layouts MP3 and almost
/// all AAC files use — are weight 1.0; the LFE of a 5.1 layout is excluded.
/// Unknown layouts fall back to 1.0 everywhere.
fn channel_weights(channels: usize) -> Vec<f64> {
    match channels {
        4 => vec![1.0, 1.0, 1.41, 1.41],
        5 => vec![1.0, 1.0, 1.0, 1.41, 1.41],
        6 => vec![1.0, 1.0, 1.0, 0.0, 1.41, 1.41],
        n => vec![1.0; n],
    }
}

/// Channel-weighted mean-square energies of the 400 ms gating blocks of one
/// or more tracks. Album loudness is measured over the concatenation of the
/// album's tracks, so per-track block lists are kept and merged with
/// [`BlockEnergies::accumulate`] before gating — mirroring how the RG1 path
/// merges per-track histograms.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlockEnergies {
    energies: Vec<f64>,
}

impl BlockEnergies {
    /// An empty set, ready to [`accumulate`](Self::accumulate) into.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of gating blocks measured.
    pub fn len(&self) -> usize {
        self.energies.len()
    }

    /// True when no complete 400 ms block was measured.
    pub fn is_empty(&self) -> bool {
        self.energies.is_empty()
    }

    /// Append another track's blocks (album accumulation).
    pub fn accumulate(&mut self, other: &BlockEnergies) {
        self.energies.extend_from_slice(&other.energies);
    }

    /// Form the 400 ms gating blocks from a track's 100 ms sub-block sums.
    ///
    /// A block is four consecutive sub-blocks, so consecutive blocks overlap
    /// by 75%, and a trailing partial sub-block is not in the list at all: the
    /// spec measures only complete blocks.
    ///
    /// Taking the sums as input rather than folding blocks as they complete is
    /// what lets one track be analyzed in several pieces (issue #337). A block
    /// straddling a piece boundary is formed here, from the concatenation, so
    /// it is not lost and not counted twice.
    pub fn from_subblock_sums(sums: &[f64], subblock_len: usize) -> Self {
        let divisor = (4 * subblock_len) as f64;
        Self {
            energies: sums
                .windows(4)
                .map(|window| window.iter().sum::<f64>() / divisor)
                .collect(),
        }
    }

    /// Integrated loudness in LUFS after absolute and relative gating.
    ///
    /// Returns `f64::NEG_INFINITY` when no block survives the gates
    /// (silence or near-silence) — callers should treat that as "no
    /// measurable loudness" rather than a huge gain.
    pub fn integrated_lufs(&self) -> f64 {
        let absolute_gate = loudness_to_energy(ABSOLUTE_GATE_LUFS);
        let Some(ungated_mean) = gated_mean(&self.energies, absolute_gate) else {
            return f64::NEG_INFINITY;
        };

        let gate = absolute_gate.max(ungated_mean * RELATIVE_GATE_FACTOR);
        match gated_mean(&self.energies, gate) {
            Some(mean) => energy_to_loudness(mean),
            None => f64::NEG_INFINITY,
        }
    }
}

/// Mean of the energies strictly above `gate`; `None` when none survive.
fn gated_mean(energies: &[f64], gate: f64) -> Option<f64> {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &e in energies {
        if e > gate {
            sum += e;
            count += 1;
        }
    }
    (count > 0).then_some(sum / count as f64)
}

/// BS.1770-4 Annex 2 true-peak meter (issue #292).
///
/// Estimates inter-sample peaks by oversampling the input with a polyphase
/// FIR interpolator — a 49-tap Hann-windowed sinc, the same design as
/// libebur128. 4× oversampling at the common rates; 2× is sufficient at
/// ≥ 88.2 kHz where a further octave of oversampling adds nothing below
/// the original Nyquist.
///
/// The center tap lands exactly on one polyphase phase, so that phase
/// reproduces the input samples unchanged — the reported peak is therefore
/// always ≥ the sample peak. Values above 1.0 are expected for lossy codecs
/// that reconstruct above the sample grid.
pub struct TruePeakMeter {
    /// Polyphase coefficients, k-major: `coef[k * factor + p]` multiplies the
    /// input from `k` frames ago in phase `p`. Since integer division gives
    /// `(j / factor) * factor + j % factor == j`, that is simply the 49 taps
    /// in their natural order, zero-padded so every phase is [`Self::taps`]
    /// long. One pass over `k` then drives all phases at once and loads each
    /// history sample once instead of once per phase (issue #334).
    coef: Vec<f64>,
    /// Oversampling factor, and therefore the number of phases: 4 below
    /// 88.2 kHz, 2 above.
    factor: usize,
    /// Taps per phase, i.e. how far back the filter reaches.
    taps: usize,
    /// Per-channel input history, `2 * taps` long with every sample written
    /// twice so the analysis window `history[pos..pos + taps]` is always
    /// contiguous. The conditional wrap a plain ring buffer needs is what
    /// stopped the inner loop from vectorizing (issue #334).
    history: Vec<Vec<f64>>,
    /// Write position in the first half; steps backwards per frame so index
    /// `k` ahead of it is the sample from `k` frames ago. Replaces the
    /// per-sample `rotate_right(1)` memmove the history used to pay on every
    /// frame of every channel, the same trick `EqualLoudnessFilter` uses
    /// (issue #255).
    pos: usize,
    peak: f64,
}

/// The peak of all `F` polyphase outputs for one frame of one channel.
///
/// `F` is a const generic so the inner loop unrolls into `F` independent
/// accumulators. That is the point of the whole restructure: a single `acc`
/// per phase makes the loop run at FMA *latency*, because each add depends on
/// the previous one, and nothing else can be in flight (issue #334).
///
/// Bit-identical to summing each phase separately: within a phase the terms
/// are still added in ascending `k`, and `max` over the phases is order
/// independent.
#[inline]
fn polyphase_peak<const F: usize>(coef: &[f64], window: &[f64]) -> f64 {
    let mut acc = [0.0f64; F];
    // `chunks_exact` plus zip keeps every index provably in range, so the
    // inner loop is `F` bare multiply-adds with no bounds check between them.
    for (&h, taps) in window.iter().zip(coef.chunks_exact(F)) {
        for (a, &c) in acc.iter_mut().zip(taps) {
            *a += c * h;
        }
    }
    acc.iter().fold(0.0f64, |peak, a| peak.max(a.abs()))
}

impl TruePeakMeter {
    const TAPS: usize = 49;

    /// Build a meter for `channels` channels at `sample_rate`.
    ///
    /// Oversamples 4x below 88.2 kHz and 2x at or above it.
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        let factor: usize = if sample_rate >= 88_200 { 2 } else { 4 };
        let taps = Self::TAPS.div_ceil(factor);
        let mut coef = vec![0.0; taps * factor];
        for (j, c) in coef.iter_mut().enumerate().take(Self::TAPS) {
            let m = j as f64 - (Self::TAPS - 1) as f64 / 2.0;
            let sinc = if m.abs() > 1e-9 {
                let x = m * std::f64::consts::PI / factor as f64;
                x.sin() / x
            } else {
                1.0
            };
            let window = 0.5
                * (1.0 - (2.0 * std::f64::consts::PI * j as f64 / (Self::TAPS - 1) as f64).cos());
            *c = sinc * window;
        }
        Self {
            coef,
            factor,
            taps,
            // Doubled, so the window is contiguous wherever `pos` lands.
            history: vec![vec![0.0; 2 * taps]; channels.max(1)],
            pos: 0,
            peak: 0.0,
        }
    }

    /// Add one frame of normalized samples (full scale = 1.0), one per
    /// channel. Extra samples beyond the configured channel count are
    /// ignored.
    #[inline]
    pub fn add_frame(&mut self, frame: &[f64]) {
        let Self {
            coef,
            factor,
            taps,
            history,
            pos,
            peak,
        } = self;
        let taps = *taps;
        if taps == 0 {
            return;
        }
        // Step the write position backwards so index `k` ahead of it is the
        // sample from `k` frames ago, matching `coef[k * factor + p]`.
        *pos = (*pos + taps - 1) % taps;
        let start = *pos;
        for (history, &sample) in history.iter_mut().zip(frame) {
            // Written twice, `taps` apart, so the window below never wraps.
            history[start] = sample;
            history[start + taps] = sample;
            let window = &history[start..start + taps];
            let frame_peak = match *factor {
                2 => polyphase_peak::<2>(coef, window),
                _ => polyphase_peak::<4>(coef, window),
            };
            *peak = peak.max(frame_peak);
        }
    }

    /// Maximum absolute interpolated amplitude seen so far.
    pub fn peak(&self) -> f64 {
        self.peak
    }

    /// Forget the maximum, keeping the filter history.
    ///
    /// A chunk of a track calls this once its warm-up ends (issue #337).
    /// Until then the history is still partly the zeros it started with, and
    /// an interpolator fed a step from silence overshoots: the values it
    /// reports during warm-up are an artifact of the cold start, not peaks the
    /// signal ever reaches. After 48 real samples the history is entirely real
    /// and everything from there is exact.
    pub fn reset_peak(&mut self) {
        self.peak = 0.0;
    }
}

/// Streaming BS.1770 analyzer for one track.
///
/// Feed decoded frames with [`add_frame`](Self::add_frame), then take the
/// gating blocks with [`into_blocks`](Self::into_blocks). A trailing partial
/// block is discarded, as the spec measures only complete 400 ms blocks.
pub struct Bs1770Analyzer {
    filters: Vec<KWeightingFilter>,
    weights: Vec<f64>,
    /// Optional BS.1770-4 Annex 2 true-peak meter, fed the raw (pre
    /// K-weighting) samples of every frame (issue #292).
    true_peak: Option<TruePeakMeter>,
    /// Samples per 100 ms sub-block (rounded for rates not divisible by 10,
    /// e.g. 11025 Hz).
    subblock_len: usize,
    /// Weighted sum of squares accumulating in the current sub-block.
    subblock_sum: f64,
    subblock_samples: usize,
    /// One weighted sum of squares per completed 100 ms sub-block. The gating
    /// blocks are formed from this at the end rather than as each sub-block
    /// completes, so a track analyzed in pieces can concatenate the pieces'
    /// sums and get the same blocks (issue #337).
    subblock_sums: Vec<f64>,
}

impl Bs1770Analyzer {
    /// `channels` beyond the first are analyzed with BS.1770 channel weights;
    /// see `channel_weights` for the layout assumption.
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            filters: vec![KWeightingFilter::new(sample_rate); channels],
            weights: channel_weights(channels),
            true_peak: None,
            subblock_len: subblock_len(sample_rate),
            subblock_sum: 0.0,
            subblock_samples: 0,
            subblock_sums: Vec::new(),
        }
    }

    /// [`new`](Self::new) plus a [`TruePeakMeter`] measuring the raw input
    /// alongside the loudness analysis (issue #292).
    pub fn new_with_true_peak(sample_rate: u32, channels: usize) -> Self {
        let mut analyzer = Self::new(sample_rate, channels);
        analyzer.true_peak = Some(TruePeakMeter::new(sample_rate, channels.max(1)));
        analyzer
    }

    /// True peak measured so far; `None` unless constructed with
    /// [`new_with_true_peak`](Self::new_with_true_peak).
    pub fn true_peak(&self) -> Option<f64> {
        self.true_peak.as_ref().map(TruePeakMeter::peak)
    }

    /// Discard the true peak measured so far, keeping the filter history; see
    /// [`TruePeakMeter::reset_peak`].
    pub fn reset_true_peak(&mut self) {
        if let Some(meter) = &mut self.true_peak {
            meter.reset_peak();
        }
    }

    /// Add one frame of normalized samples (full scale = 1.0), one per
    /// channel. Extra samples beyond the configured channel count are
    /// ignored; missing ones count as silence.
    #[inline]
    pub fn add_frame(&mut self, frame: &[f64]) {
        if let Some(meter) = &mut self.true_peak {
            meter.add_frame(frame);
        }
        let mut acc = 0.0;
        for ((filter, &weight), &sample) in self.filters.iter_mut().zip(&self.weights).zip(frame) {
            let y = filter.process(sample);
            acc += weight * y * y;
        }
        self.subblock_sum += acc;
        self.subblock_samples += 1;
        if self.subblock_samples >= self.subblock_len {
            self.finish_subblock();
        }
    }

    /// Advance the filter state without accumulating anything.
    ///
    /// A chunk of a track feeds the samples before its first wanted one
    /// through here (issue #337): the K-weighting biquads and the true-peak
    /// FIR history converge to the state the whole-file pass would have had,
    /// while the sub-block sums stay owned by whichever chunk the samples
    /// actually belong to. The true-peak meter is fed too, for its history;
    /// what it reports over the warm-up is a cold-start artifact, which the
    /// caller discards with [`reset_true_peak`](Self::reset_true_peak).
    #[inline]
    pub fn warm_up_frame(&mut self, frame: &[f64]) {
        if let Some(meter) = &mut self.true_peak {
            meter.add_frame(frame);
        }
        for (filter, &sample) in self.filters.iter_mut().zip(frame) {
            filter.process(sample);
        }
    }

    fn finish_subblock(&mut self) {
        self.subblock_sums.push(self.subblock_sum);
        self.subblock_sum = 0.0;
        self.subblock_samples = 0;
    }

    /// Finish analysis, returning the gating blocks for this track.
    pub fn into_blocks(self) -> BlockEnergies {
        BlockEnergies::from_subblock_sums(&self.subblock_sums, self.subblock_len)
    }

    /// The per-sub-block sums instead of the blocks, for a caller that will
    /// concatenate several pieces of one track before gating (issue #337).
    pub fn into_subblock_sums(self) -> Vec<f64> {
        self.subblock_sums
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EBU Tech 3341 allows a +/-0.1 LU deviation on the compliance cases.
    const TOLERANCE: f64 = 0.1;

    #[test]
    fn coefficients_match_bs1770_reference_at_48khz() {
        // Coefficient tables from ITU-R BS.1770-4, Tables 1 and 2.
        let (b0, b1, b2, a1, a2) = shelf_coefficients(48000.0);
        assert!((b0 - 1.53512485958697).abs() < 1e-6);
        assert!((b1 - -2.69169618940638).abs() < 1e-6);
        assert!((b2 - 1.19839281085285).abs() < 1e-6);
        assert!((a1 - -1.69065929318241).abs() < 1e-6);
        assert!((a2 - 0.73248077421585).abs() < 1e-6);

        let (b0, b1, b2, a1, a2) = highpass_coefficients(48000.0);
        assert_eq!(b0, 1.0);
        assert_eq!(b1, -2.0);
        assert_eq!(b2, 1.0);
        assert!((a1 - -1.99004745483398).abs() < 1e-5);
        assert!((a2 - 0.99007225036621).abs() < 1e-5);
    }

    fn append_sine(samples: &mut Vec<f64>, level_dbfs: f64, seconds: f64, sample_rate: u32) {
        let amplitude = crate::gain::db_to_linear(level_dbfs);
        let count = (seconds * sample_rate as f64) as usize;
        let step = 2.0 * std::f64::consts::PI * 997.0 / sample_rate as f64;
        for n in 0..count {
            samples.push(amplitude * (step * n as f64).sin());
        }
    }

    fn integrated_stereo(samples: &[f64], sample_rate: u32) -> f64 {
        let mut analyzer = Bs1770Analyzer::new(sample_rate, 2);
        for &s in samples {
            analyzer.add_frame(&[s, s]);
        }
        analyzer.into_blocks().integrated_lufs()
    }

    /// EBU Tech 3341 case 1: 997 Hz stereo sine at -23 dBFS reads -23 LUFS.
    #[test]
    fn tech3341_case1_minus23_sine() {
        for &rate in &[48000u32, 44100] {
            let mut samples = Vec::new();
            append_sine(&mut samples, -23.0, 20.0, rate);
            let lufs = integrated_stereo(&samples, rate);
            assert!(
                (lufs - -23.0).abs() < TOLERANCE,
                "expected -23 LUFS at {} Hz, got {:.3}",
                rate,
                lufs
            );
        }
    }

    /// EBU Tech 3341 case 2: same tone at -33 dBFS reads -33 LUFS.
    #[test]
    fn tech3341_case2_minus33_sine() {
        let mut samples = Vec::new();
        append_sine(&mut samples, -33.0, 20.0, 48000);
        let lufs = integrated_stereo(&samples, 48000);
        assert!((lufs - -33.0).abs() < TOLERANCE, "got {:.3}", lufs);
    }

    /// Relative gate (Tech 3341 case 3 shape): quiet -36 dBFS lead-in/out
    /// around a -23 dBFS body must be gated out, reading -23 LUFS overall.
    #[test]
    fn relative_gate_excludes_quiet_passages() {
        let mut samples = Vec::new();
        append_sine(&mut samples, -36.0, 2.5, 48000);
        append_sine(&mut samples, -23.0, 15.0, 48000);
        append_sine(&mut samples, -36.0, 2.5, 48000);
        let lufs = integrated_stereo(&samples, 48000);
        assert!((lufs - -23.0).abs() < TOLERANCE, "got {:.3}", lufs);
    }

    /// Absolute gate: silence around the tone must not drag loudness down.
    #[test]
    fn absolute_gate_excludes_silence() {
        let mut samples = vec![0.0; 5 * 48000];
        append_sine(&mut samples, -23.0, 20.0, 48000);
        samples.extend(std::iter::repeat_n(0.0, 5 * 48000));
        let lufs = integrated_stereo(&samples, 48000);
        assert!((lufs - -23.0).abs() < TOLERANCE, "got {:.3}", lufs);
    }

    /// A tone in only one channel carries half the energy: -3.01 LU lower.
    #[test]
    fn single_channel_reads_3db_below_stereo() {
        let mut samples = Vec::new();
        append_sine(&mut samples, -23.0, 20.0, 48000);
        let mut analyzer = Bs1770Analyzer::new(48000, 2);
        for &s in &samples {
            analyzer.add_frame(&[s, 0.0]);
        }
        let lufs = analyzer.into_blocks().integrated_lufs();
        assert!((lufs - -26.01).abs() < TOLERANCE, "got {:.3}", lufs);
    }

    #[test]
    fn silence_has_no_measurable_loudness() {
        let samples = vec![0.0; 10 * 48000];
        let lufs = integrated_stereo(&samples, 48000);
        assert!(lufs.is_infinite() && lufs < 0.0);
    }

    /// Album accumulation equals measuring the concatenated tracks: two
    /// equal-length tracks at -23 and -33 dBFS average (in energy) to
    /// -23 + 10*log10((1 + 0.1) / 2) ~= -25.6 LUFS, with both tracks
    /// above the relative gate.
    #[test]
    fn accumulate_merges_tracks_like_concatenation() {
        let mut a = Vec::new();
        append_sine(&mut a, -23.0, 20.0, 48000);
        let mut b = Vec::new();
        append_sine(&mut b, -33.0, 20.0, 48000);

        let mut analyzer_a = Bs1770Analyzer::new(48000, 2);
        for &s in &a {
            analyzer_a.add_frame(&[s, s]);
        }
        let mut analyzer_b = Bs1770Analyzer::new(48000, 2);
        for &s in &b {
            analyzer_b.add_frame(&[s, s]);
        }

        let mut album = analyzer_a.into_blocks();
        album.accumulate(&analyzer_b.into_blocks());

        let expected = -23.0 + 10.0 * (1.1f64 / 2.0).log10();
        let lufs = album.integrated_lufs();
        assert!(
            (lufs - expected).abs() < TOLERANCE,
            "expected {:.3}, got {:.3}",
            expected,
            lufs
        );
    }

    /// 11025 Hz is not divisible by 10; the rounded 100 ms sub-block must
    /// still produce a sane measurement (997 Hz is well below Nyquist).
    #[test]
    fn odd_sample_rate_11025() {
        let mut samples = Vec::new();
        append_sine(&mut samples, -23.0, 20.0, 11025);
        let lufs = integrated_stereo(&samples, 11025);
        assert!((lufs - -23.0).abs() < 0.2, "got {:.3}", lufs);
    }

    /// Worst-case inter-sample peak: a sine at fs/4 sampled at ±45° phase
    /// hits only ±sin(45°) ≈ 0.707 on the sample grid while the waveform
    /// peaks at 1.0. The sample peak underreads by 3 dB; the true-peak
    /// meter must recover ≈ 0 dBTP (EBU Tech 3341 cases 17/18 allow
    /// +0.2/−0.4 dB).
    #[test]
    fn true_peak_recovers_intersample_peak() {
        for &rate in &[44100u32, 48000] {
            let mut meter = TruePeakMeter::new(rate, 1);
            let mut sample_peak = 0.0f64;
            let step = 2.0 * std::f64::consts::PI / 4.0; // fs/4 tone
            for n in 0..rate as usize {
                let s = (step * n as f64 + std::f64::consts::PI / 4.0).sin();
                sample_peak = sample_peak.max(s.abs());
                meter.add_frame(&[s]);
            }
            assert!((sample_peak - 0.707).abs() < 0.01);
            let tp_db = 20.0 * meter.peak().log10();
            assert!(
                tp_db > -0.4 && tp_db < 0.2,
                "expected ~0 dBTP at {} Hz, got {:.3} dBTP",
                rate,
                tp_db
            );
        }
    }

    /// The center tap lands on one polyphase phase, so the interpolated
    /// peak can never read below the sample peak.
    #[test]
    fn true_peak_never_below_sample_peak() {
        let mut meter = TruePeakMeter::new(48000, 2);
        let mut sample_peak = 0.0f64;
        // Deterministic irregular signal.
        let mut x = 0.123f64;
        for _ in 0..48000 {
            x = (x * 997.0).sin();
            sample_peak = sample_peak.max(x.abs());
            meter.add_frame(&[x, -x]);
        }
        assert!(meter.peak() >= sample_peak - 1e-12);
    }

    /// At ≥ 88.2 kHz the meter drops to 2× oversampling; a plain sine
    /// aligned with the grid must still read its amplitude, not more than
    /// a fraction of a dB high.
    #[test]
    fn true_peak_2x_at_high_rates() {
        let mut meter = TruePeakMeter::new(96000, 1);
        let mut samples = Vec::new();
        append_sine(&mut samples, -6.0, 1.0, 96000);
        for &s in &samples {
            meter.add_frame(&[s]);
        }
        let expected = crate::gain::db_to_linear(-6.0);
        assert!((meter.peak() - expected).abs() / expected < 0.01);
    }

    /// The 3.7.0 loop, transcribed: a ring buffer with a conditional wrap and
    /// one accumulator per phase, walked phase by phase. Kept here as the
    /// reference the #334 restructure has to reproduce exactly.
    fn reference_true_peak(sample_rate: u32, frames: &[[f64; 2]], channels: usize) -> f64 {
        let factor: usize = if sample_rate >= 88_200 { 2 } else { 4 };
        let mut phases: Vec<Vec<f64>> = vec![Vec::new(); factor];
        for j in 0..TruePeakMeter::TAPS {
            let m = j as f64 - (TruePeakMeter::TAPS - 1) as f64 / 2.0;
            let sinc = if m.abs() > 1e-9 {
                let x = m * std::f64::consts::PI / factor as f64;
                x.sin() / x
            } else {
                1.0
            };
            let window = 0.5
                * (1.0
                    - (2.0 * std::f64::consts::PI * j as f64 / (TruePeakMeter::TAPS - 1) as f64)
                        .cos());
            phases[j % factor].push(sinc * window);
        }
        let len = phases.iter().map(Vec::len).max().unwrap_or(0);
        let mut history = vec![vec![0.0; len]; channels];
        let mut pos = 0usize;
        let mut peak = 0.0f64;
        for frame in frames {
            pos = (pos + len - 1) % len;
            for (history, &sample) in history.iter_mut().zip(frame) {
                history[pos] = sample;
                for phase in &phases {
                    let mut acc = 0.0;
                    for (k, &c) in phase.iter().enumerate() {
                        let idx = pos + k;
                        let idx = if idx >= len { idx - len } else { idx };
                        acc += c * history[idx];
                    }
                    peak = peak.max(acc.abs());
                }
            }
        }
        peak
    }

    /// The #334 restructure changed the memory layout and the loop shape of
    /// the polyphase filter, not its design, so its output has to stay
    /// bit-identical.
    ///
    /// Compared against the transcribed 3.7.0 loop rather than against
    /// recorded constants: the same input has to produce the same `f64` on
    /// whatever machine is running the test, and the two implementations
    /// share the input samples, so a libm that rounds `sin` differently moves
    /// both sides together. Exact equality, not a tolerance, because a
    /// difference here means the filter itself moved, which is a separate
    /// decision needing its own discussion (the f32 variant, say).
    #[test]
    fn true_peak_matches_the_previous_loop_exactly() {
        for (rate, channels) in [(44100u32, 2usize), (96000, 1)] {
            // Deterministic, and materialized once so both implementations
            // see identical inputs.
            let frames: Vec<[f64; 2]> = (0..rate as usize)
                .map(|n| {
                    let t = n as f64 / rate as f64;
                    let l = 0.9 * (2.0 * std::f64::consts::PI * 997.0 * t).sin()
                        + 0.1 * (2.0 * std::f64::consts::PI * 13_000.0 * t).sin();
                    [l, -0.5 * l]
                })
                .collect();

            let mut meter = TruePeakMeter::new(rate, channels);
            for frame in &frames {
                meter.add_frame(&frame[..channels]);
            }
            assert_eq!(
                meter.peak(),
                reference_true_peak(rate, &frames, channels),
                "{rate} Hz, {channels} channel(s)"
            );
        }
    }

    /// A cold interpolator overshoots. Fed a signal that starts from silence,
    /// its output can exceed anything the signal itself reaches, because half
    /// the 49-tap window is still the zeros it was initialized with.
    ///
    /// That is why a chunk of a track throws away what its meter measured
    /// during the warm-up region (issue #337): those values are an artifact of
    /// the cold start, and reporting one as the track's true peak is how a
    /// divided run came out 19% high on Windows before this was fixed.
    #[test]
    fn true_peak_overshoots_from_a_cold_start() {
        let level = 0.5;
        // Alternating sign is what the interpolator responds to most strongly.
        let mut meter = TruePeakMeter::new(44100, 1);
        for n in 0..24 {
            meter.add_frame(&[if n % 2 == 0 { level } else { -level }]);
        }
        let cold = meter.peak();
        assert!(
            cold > level * 1.05,
            "a cold start should overshoot, got {cold}"
        );

        // With the history entirely real, the same signal settles to a value
        // the whole-file pass would also report.
        meter.reset_peak();
        for n in 24..4096 {
            meter.add_frame(&[if n % 2 == 0 { level } else { -level }]);
        }
        let warm = meter.peak();
        assert!(warm < cold, "warm {warm} should be below the cold {cold}");
    }

    #[test]
    fn true_peak_silence_is_zero() {
        let mut meter = TruePeakMeter::new(44100, 2);
        for _ in 0..44100 {
            meter.add_frame(&[0.0, 0.0]);
        }
        assert_eq!(meter.peak(), 0.0);
    }
}
