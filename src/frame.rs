use crate::analysis::{ChannelMode, MpegVersion};
use crate::error::{Error, Result};
use std::path::Path;

/// APEv2 tag preamble (needed for find_audio_end)
pub(crate) const APE_PREAMBLE: &[u8; 8] = b"APETAGEX";

/// APEv2 flag: header present
pub(crate) const APE_FLAG_HEADER_PRESENT: u32 = 1 << 31;

/// Parsed MP3 frame header
#[derive(Debug, Clone)]
pub(crate) struct FrameHeader {
    pub version: MpegVersion,
    pub has_crc: bool,
    pub sample_rate: u32,
    pub channel_mode: ChannelMode,
    pub frame_size: usize,
    pub bitrate_kbps: u32,
}

impl FrameHeader {
    pub fn granule_count(&self) -> usize {
        match self.version {
            MpegVersion::Mpeg1 => 2,
            _ => 1,
        }
    }

    pub fn samples_per_frame(&self) -> usize {
        self.granule_count() * 576
    }

    pub fn side_info_offset(&self) -> usize {
        if self.has_crc {
            6
        } else {
            4
        }
    }

    pub fn side_info_len(&self) -> usize {
        match (self.version, self.channel_mode) {
            (MpegVersion::Mpeg1, ChannelMode::Mono) => 17,
            (MpegVersion::Mpeg1, _) => 32,
            (_, ChannelMode::Mono) => 9,
            (_, _) => 17,
        }
    }

    /// Where a Xing or Info VBR header starts within the frame: 4 + the side
    /// info length, even when the frame has a CRC. That is where LAME writes
    /// it and where mpg123, ffmpeg and symphonia look. Adding the 2 CRC bytes
    /// missed it, so the Info frame was gained as audio (issue #374).
    pub fn xing_offset(&self) -> usize {
        4 + self.side_info_len()
    }
}

/// Bitrate table for MPEG1 Layer III
const BITRATE_TABLE_MPEG1_L3: [u32; 15] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];

/// Bitrate table for MPEG2/2.5 Layer III
const BITRATE_TABLE_MPEG2_L3: [u32; 15] =
    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// Sample rate table
const SAMPLE_RATE_TABLE: [[u32; 3]; 3] = [
    [44100, 48000, 32000], // MPEG1
    [22050, 24000, 16000], // MPEG2
    [11025, 12000, 8000],  // MPEG2.5
];

/// Parse a 4-byte frame header
pub(crate) fn parse_header(header: &[u8]) -> Option<FrameHeader> {
    if header.len() < 4 {
        return None;
    }

    // Check sync word (11 bits: 0xFF + upper 3 bits of second byte)
    if header[0] != 0xFF || (header[1] & 0xE0) != 0xE0 {
        return None;
    }

    // MPEG version (bits 4-3 of byte 1)
    let version_bits = (header[1] >> 3) & 0x03;
    let version = match version_bits {
        0b00 => MpegVersion::Mpeg25,
        0b10 => MpegVersion::Mpeg2,
        0b11 => MpegVersion::Mpeg1,
        _ => return None,
    };

    // Layer (bits 2-1 of byte 1) - only Layer III supported
    let layer_bits = (header[1] >> 1) & 0x03;
    if layer_bits != 0b01 {
        return None;
    }

    // Protection bit (bit 0 of byte 1) - 0 means CRC present
    let has_crc = (header[1] & 0x01) == 0;

    // Bitrate index (bits 7-4 of byte 2)
    let bitrate_index = (header[2] >> 4) & 0x0F;
    if bitrate_index == 0 || bitrate_index == 15 {
        return None;
    }

    let bitrate_kbps = match version {
        MpegVersion::Mpeg1 => BITRATE_TABLE_MPEG1_L3[bitrate_index as usize],
        _ => BITRATE_TABLE_MPEG2_L3[bitrate_index as usize],
    };

    // Sample rate index (bits 3-2 of byte 2)
    let sr_index = ((header[2] >> 2) & 0x03) as usize;
    if sr_index == 3 {
        return None;
    }

    let version_index = match version {
        MpegVersion::Mpeg1 => 0,
        MpegVersion::Mpeg2 => 1,
        MpegVersion::Mpeg25 => 2,
    };
    let sample_rate = SAMPLE_RATE_TABLE[version_index][sr_index];

    // Padding (bit 1 of byte 2)
    let padding = (header[2] & 0x02) != 0;

    // Channel mode (bits 7-6 of byte 3)
    let channel_bits = (header[3] >> 6) & 0x03;
    let channel_mode = match channel_bits {
        0b00 => ChannelMode::Stereo,
        0b01 => ChannelMode::JointStereo,
        0b10 => ChannelMode::DualChannel,
        0b11 => ChannelMode::Mono,
        _ => unreachable!(),
    };

    // Calculate frame size
    let samples_per_frame = match version {
        MpegVersion::Mpeg1 => 1152,
        _ => 576,
    };
    let padding_size = if padding { 1 } else { 0 };
    let frame_size =
        (samples_per_frame * bitrate_kbps as usize * 125) / sample_rate as usize + padding_size;

    Some(FrameHeader {
        version,
        has_crc,
        sample_rate,
        channel_mode,
        frame_size,
        bitrate_kbps,
    })
}

/// Location of a global_gain field within the file
#[derive(Debug, Clone, Copy)]
pub(crate) struct GainLocation {
    pub byte_offset: usize,
    pub bit_offset: u8,
}

/// A frame has at most 2 granules × 2 channels = 4 global_gain locations.
pub(crate) const MAX_GAIN_LOCATIONS: usize = 4;

/// Calculate global_gain locations within a frame's side information.
///
/// Writes into the caller-supplied `out` buffer and returns the populated
/// length. Avoids the per-frame `Vec` allocation the previous version paid on
/// every frame (~7500/file for a typical 3-minute MP3).
pub(crate) fn calculate_gain_locations(
    frame_offset: usize,
    header: &FrameHeader,
    out: &mut [GainLocation; MAX_GAIN_LOCATIONS],
) -> usize {
    let side_info_start = frame_offset + header.side_info_offset();

    let num_channels = header.channel_mode.channel_count();
    let num_granules = header.granule_count();

    let bits_before_granules = match (header.version, num_channels) {
        (MpegVersion::Mpeg1, 1) => 18,
        (MpegVersion::Mpeg1, _) => 20,
        (_, 1) => 9,
        (_, _) => 10,
    };

    let bits_per_granule_channel = match header.version {
        MpegVersion::Mpeg1 => 59,
        _ => 63,
    };

    let mut len = 0;
    for gr in 0..num_granules {
        for ch in 0..num_channels {
            let granule_start_bit =
                bits_before_granules + (gr * num_channels + ch) * bits_per_granule_channel;
            let global_gain_bit = granule_start_bit + 21;

            out[len] = GainLocation {
                byte_offset: side_info_start + global_gain_bit / 8,
                bit_offset: (global_gain_bit % 8) as u8,
            };
            len += 1;
        }
    }

    len
}

/// Read 8-bit value at bit-unaligned position (raw byte/bit offset)
pub(crate) fn read_bits_u8(data: &[u8], byte_offset: usize, bit_offset: u8) -> u8 {
    if byte_offset >= data.len() {
        return 0;
    }

    if bit_offset == 0 {
        data[byte_offset]
    } else if byte_offset + 1 < data.len() {
        let high = data[byte_offset] << bit_offset;
        let low = data[byte_offset + 1] >> (8 - bit_offset);
        high | low
    } else {
        data[byte_offset] << bit_offset
    }
}

/// Write 8-bit value at bit-unaligned position (raw byte/bit offset)
pub(crate) fn write_bits_u8(data: &mut [u8], byte_offset: usize, bit_offset: u8, value: u8) {
    if byte_offset >= data.len() {
        return;
    }

    if bit_offset == 0 {
        data[byte_offset] = value;
    } else if byte_offset + 1 < data.len() {
        let mask_high = 0xFFu8 << (8 - bit_offset);
        let mask_low = 0xFFu8 >> bit_offset;

        data[byte_offset] = (data[byte_offset] & mask_high) | (value >> bit_offset);
        data[byte_offset + 1] = (data[byte_offset + 1] & mask_low) | (value << (8 - bit_offset));
    } else {
        let mask_high = 0xFFu8 << (8 - bit_offset);
        data[byte_offset] = (data[byte_offset] & mask_high) | (value >> bit_offset);
    }
}

/// Read 8-bit value at bit-unaligned position
pub(crate) fn read_gain_at(data: &[u8], loc: &GainLocation) -> u8 {
    read_bits_u8(data, loc.byte_offset, loc.bit_offset)
}

/// Write 8-bit value at bit-unaligned position
pub(crate) fn write_gain_at(data: &mut [u8], loc: &GainLocation, value: u8) {
    write_bits_u8(data, loc.byte_offset, loc.bit_offset, value)
}

/// CRC-16 (polynomial 0x8005, initial value 0xFFFF) over header bytes 2-3
/// and the side info, the region a Layer III frame's CRC protects.
fn frame_crc(frame: &[u8], side_info_len: usize) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in frame[2..4].iter().chain(&frame[6..6 + side_info_len]) {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Rewrite the CRC of a CRC-protected frame after its side info changed, as
/// mp3gain's `crcWriteHeader` does. global_gain lives in the protected side
/// info, so without this every gained frame fails a CRC check (issue #374).
fn update_crc(data: &mut [u8], frame_offset: usize, header: &FrameHeader) {
    let side_info_len = header.side_info_len();
    if let Some(frame) = data.get_mut(frame_offset..frame_offset + 6 + side_info_len) {
        let crc = frame_crc(frame, side_info_len);
        frame[4..6].copy_from_slice(&crc.to_be_bytes());
    }
}

/// Skip ID3v2 tag at beginning of data
pub(crate) fn skip_id3v2(data: &[u8]) -> usize {
    if data.len() < 10 || &data[0..3] != b"ID3" {
        return 0;
    }

    let size = ((data[6] as usize & 0x7F) << 21)
        | ((data[7] as usize & 0x7F) << 14)
        | ((data[8] as usize & 0x7F) << 7)
        | (data[9] as usize & 0x7F);

    10 + size
}

/// Open `path` positioned after a leading ID3v2 tag, which is skipped by its
/// declared size rather than read (cover art can run to megabytes), for the
/// readers that only need the head of the audio.
pub(crate) fn open_after_id3v2(path: &Path) -> std::io::Result<std::fs::File> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let mut head = [0u8; 10];
    let n = file.read(&mut head)?;
    file.seek(SeekFrom::Start(skip_id3v2(&head[..n]) as u64))?;
    Ok(file)
}

/// Whether `data` ends in a 128-byte ID3v1 tag.
pub(crate) fn ends_with_id3v1(data: &[u8]) -> bool {
    data.len() >= 128 && data[data.len() - 128..].starts_with(b"TAG")
}

/// Read u32 little-endian from slice
pub(crate) fn read_u32_le(data: &[u8]) -> u32 {
    u32::from_le_bytes([data[0], data[1], data[2], data[3]])
}

/// Where the APEv2 tag whose 32-byte footer is `footer` begins, header
/// included, given the footer's position `footer_start`. `None` when the
/// declared size is larger than everything before the footer, which only a
/// corrupt tag claims; callers treat that as no valid tag rather than
/// discarding the audio before it.
pub(crate) fn ape_tag_start(footer: &[u8], footer_start: usize) -> Option<usize> {
    let tag_size = read_u32_le(&footer[12..]) as usize;
    let flags = read_u32_le(&footer[20..]);
    let header_size = if (flags & APE_FLAG_HEADER_PRESENT) != 0 {
        32
    } else {
        0
    };
    (footer_start + 32)
        .checked_sub(tag_size)?
        .checked_sub(header_size)
}

/// Find the end of audio data (before trailing tags)
pub(crate) fn find_audio_end(data: &[u8]) -> usize {
    let mut audio_end = data.len();

    if ends_with_id3v1(data) {
        audio_end -= 128;
    }

    // Check for APE tag before ID3v1 (or at end if no ID3v1)
    if audio_end >= 32 && &data[audio_end - 32..audio_end - 24] == APE_PREAMBLE {
        let footer_start = audio_end - 32;
        if let Some(start) = ape_tag_start(&data[footer_start..], footer_start) {
            audio_end = start;
        }
    }

    audio_end
}

/// Check if a frame carries a Xing or Info VBR header at
/// [`FrameHeader::xing_offset`].
pub(crate) fn is_xing_frame(data: &[u8], frame_offset: usize, header: &FrameHeader) -> bool {
    let xing_offset = frame_offset + header.xing_offset();

    if xing_offset + 4 > data.len() {
        return false;
    }

    let marker = &data[xing_offset..xing_offset + 4];
    marker == b"Xing" || marker == b"Info"
}

/// A Fraunhofer VBRI header sits 32 bytes after the 4-byte frame header,
/// whatever the MPEG version, channel mode, or CRC.
pub(crate) fn is_vbri_frame(frame: &[u8]) -> bool {
    frame.get(36..40) == Some(b"VBRI".as_slice())
}

/// Header of the frame starting at `pos`, if it is a valid one: another sync
/// word follows it, or it ends exactly at `audio_end`.
pub(crate) fn frame_at(data: &[u8], pos: usize, audio_end: usize) -> Option<FrameHeader> {
    let header = parse_header(&data[pos..])?;
    let next_pos = pos + header.frame_size;
    let valid = if next_pos + 2 <= audio_end {
        data[next_pos] == 0xFF && (data[next_pos + 1] & 0xE0) == 0xE0
    } else {
        next_pos <= audio_end
    };
    valid.then_some(header)
}

/// Scan forward from `pos` to the next valid, non-Xing MP3 frame.
/// Returns `(frame_pos, header, next_pos)`, or `None` when no further
/// frame exists before `audio_end`. Shared by the frame iterator and the
/// gain-apply walks so the scan/validate/skip-Xing logic exists once.
///
/// `reference` is the `(version, sample_rate)` of the first accepted frame,
/// or `None` for the first call. Frames whose MPEG version or sample rate
/// differ from the reference are skipped, matching mp3gain's `frameSearch`,
/// which only accepts frames consistent with the first one. Without this,
/// a stray valid-looking header inside trailing tags/garbage (a different
/// sample rate) would be counted as a frame and inflate `MP3GAIN_MINMAX`
/// (issue #214).
///
/// The audio hash ([`crate::audiohash`]) walks the same frames, which is what
/// keeps it unchanged by a gain change, and its v1 definition in
/// `docs/audio-hash.md` spells out these rules and [`find_audio_end`]'s. A
/// change to which frames are accepted changes v1 hashes, so it needs a new
/// hash version as well.
pub(crate) fn next_frame(
    data: &[u8],
    mut pos: usize,
    audio_end: usize,
    reference: Option<(MpegVersion, u32)>,
) -> Option<(usize, FrameHeader, usize)> {
    while pos + 4 <= audio_end {
        let Some(header) = frame_at(data, pos, audio_end) else {
            pos += 1;
            continue;
        };
        let next_pos = pos + header.frame_size;

        // Skip Xing/Info VBR header frames to match mp3gain behavior.
        if is_xing_frame(data, pos, &header) {
            pos = next_pos;
            continue;
        }

        // Skip frames inconsistent with the first accepted frame (mp3gain's
        // frameSearch requires a matching MPEG version + sample rate). VBR
        // varies only the bitrate, so real audio always matches.
        if let Some((ver, sr)) = reference {
            if header.version != ver || header.sample_rate != sr {
                pos += 1;
                continue;
            }
        }

        return Some((pos, header, next_pos));
    }

    None
}

/// Header of the first accepted (non-Xing) frame, or `None` when `data`
/// holds no MP3 frame. Cheap: stops at the first hit instead of walking the
/// file, for callers that only need the stream's channel mode or version.
pub(crate) fn first_frame_header(data: &[u8]) -> Option<FrameHeader> {
    let audio_end = find_audio_end(data);
    next_frame(data, skip_id3v2(data), audio_end, None).map(|(_, header, _)| header)
}

/// Call `callback` for every frame in `data` and return the frame count.
/// A stream with no frames at all is [`Error::NoMp3Frames`].
pub(crate) fn iterate_frames<F>(data: &[u8], mut callback: F) -> Result<usize>
where
    F: FnMut(usize, &FrameHeader, &[GainLocation]),
{
    let audio_end = find_audio_end(data);
    let mut pos = skip_id3v2(data);
    let mut frame_count = 0;
    let mut reference = None;
    let mut locations = [GainLocation {
        byte_offset: 0,
        bit_offset: 0,
    }; MAX_GAIN_LOCATIONS];

    while let Some((frame_pos, header, next_pos)) = next_frame(data, pos, audio_end, reference) {
        reference.get_or_insert((header.version, header.sample_rate));
        let len = calculate_gain_locations(frame_pos, &header, &mut locations);
        callback(frame_pos, &header, &locations[..len]);

        frame_count += 1;
        pos = next_pos;
    }

    if frame_count == 0 {
        return Err(Error::NoMp3Frames);
    }
    Ok(frame_count)
}

/// Gain adjustment mode
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum GainMode {
    Saturating,
    Wrapping,
}

impl GainMode {
    /// The mode `-w` asks for.
    pub(crate) fn from_wrap(wrap: bool) -> Self {
        if wrap {
            GainMode::Wrapping
        } else {
            GainMode::Saturating
        }
    }
}

/// Outcome of an [`apply_gain_to_data`] pass.
///
/// `frames` is the number of frames touched (the value the function used
/// to return bare). `saturated_low` / `saturated_high` count global_gain
/// values that ended at 0 (silence) / clamped at 255 (distortion) under
/// saturating mode, where the original value is lost, i.e. the apply is no
/// longer losslessly reversible at those locations (issue #207). A value
/// lowered to exactly 0 counts too: undo leaves a 0 alone, so it cannot come
/// back (issue #496). Wrapping mode never saturates, so both counts stay 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SaturationStats {
    pub frames: usize,
    pub saturated_low: usize,
    pub saturated_high: usize,
    /// Values whose target lay outside 0..=255, so the audio is no longer
    /// the original shifted by the requested steps. A value that lands on
    /// exactly 0 is still shifted correctly and is not counted here.
    pub clamped: usize,
    /// Post-apply minimum global_gain across the touched locations.
    pub min_gain: u8,
    /// Post-apply maximum global_gain across the touched locations.
    pub max_gain: u8,
}

impl Default for SaturationStats {
    fn default() -> Self {
        Self {
            frames: 0,
            saturated_low: 0,
            saturated_high: 0,
            clamped: 0,
            min_gain: 255,
            max_gain: 0,
        }
    }
}

impl SaturationStats {
    /// Whether any value clamped, so the stored residual can no longer be
    /// computed arithmetically. A value that landed on exactly 0 does not
    /// make it so: the audio is still the original shifted by the requested
    /// steps, only undo cannot bring that value back.
    pub fn saturated(&self) -> bool {
        self.clamped > 0
    }

    /// Record one saturating adjustment of `current` by `steps`, using the
    /// same `[-255, 255]` step clamp as [`adjust_gain_value`]. A 0 is left
    /// as it is in both directions, so undo restores it and it is not counted.
    /// A value that ends at 0 cannot be restored, since undo leaves the 0
    /// alone, so it counts whether it was lowered onto 0 or clamped there
    /// (issue #496).
    pub(crate) fn tally(&mut self, current: u8, steps: i32) {
        if current == 0 {
            return;
        }
        let target = current as i32 + steps.clamp(-255, 255);
        if target > 255 {
            self.saturated_high += 1;
        } else if target <= 0 {
            self.saturated_low += 1;
        }
        if !(0..=255).contains(&target) {
            self.clamped += 1;
        }
    }
}

/// Apply the gain adjustment to a single gain location.
///
/// `steps` is normalized first (clamp for saturating, modulo for wrapping)
/// so that extreme values like `i32::MIN` cannot overflow the arithmetic.
///
/// Saturating mode leaves a value of 0 unchanged, whatever the sign of
/// `steps`, as mp3gain does: encoders store silent frames with a global_gain
/// of 0, and some leave audio data behind it that a raised gain would make
/// audible (issue #417). Wrapping mode moves it like any other value.
pub(crate) fn adjust_gain_value(current: u8, steps: i32, mode: GainMode) -> u8 {
    match mode {
        GainMode::Saturating if current == 0 => 0,
        GainMode::Saturating => {
            let steps = steps.clamp(-255, 255);
            if steps > 0 {
                current.saturating_add(steps as u8)
            } else {
                current.saturating_sub((-steps) as u8)
            }
        }
        GainMode::Wrapping => ((current as i32 + steps.rem_euclid(256)) % 256) as u8,
    }
}

/// Adjust the global_gain at `loc` by `steps` and record the result in
/// `stats`.
fn adjust_gain_at(
    data: &mut [u8],
    loc: &GainLocation,
    steps: i32,
    mode: GainMode,
    stats: &mut SaturationStats,
) {
    let current_gain = read_gain_at(data, loc);
    let new_gain = adjust_gain_value(current_gain, steps, mode);
    if mode == GainMode::Saturating {
        stats.tally(current_gain, steps);
    }
    stats.min_gain = stats.min_gain.min(new_gain);
    stats.max_gain = stats.max_gain.max(new_gain);
    write_gain_at(data, loc, new_gain);
}

/// Internal function to apply gain to frames in data. With
/// `channel_index = None` every gain location in each frame is adjusted;
/// with `Some(ch)` only that channel's location per granule is touched.
pub(crate) fn apply_gain_to_data(
    data: &mut [u8],
    gain_steps: i32,
    mode: GainMode,
    channel_index: Option<usize>,
) -> SaturationStats {
    let audio_end = find_audio_end(data);
    let mut pos = skip_id3v2(data);
    let mut stats = SaturationStats::default();
    let mut reference = None;
    let mut locations = [GainLocation {
        byte_offset: 0,
        bit_offset: 0,
    }; MAX_GAIN_LOCATIONS];

    while let Some((frame_pos, header, next_pos)) = next_frame(data, pos, audio_end, reference) {
        reference.get_or_insert((header.version, header.sample_rate));
        let len = calculate_gain_locations(frame_pos, &header, &mut locations);

        match channel_index {
            None => {
                for loc in &locations[..len] {
                    adjust_gain_at(data, loc, gain_steps, mode, &mut stats);
                }
            }
            Some(ch) => {
                let num_channels = header.channel_mode.channel_count();
                for gr in 0..header.granule_count() {
                    if let Some(loc) = locations[..len].get(gr * num_channels + ch) {
                        adjust_gain_at(data, loc, gain_steps, mode, &mut stats);
                    }
                }
            }
        }

        if header.has_crc {
            update_crc(data, frame_pos, &header);
        }

        stats.frames += 1;
        pos = next_pos;
    }

    stats
}

/// Scan gain range (min/max global_gain) across all frames in file data.
pub(crate) fn scan_gain_range(data: &[u8]) -> Result<(u8, u8)> {
    let mut min_gain = 255u8;
    let mut max_gain = 0u8;

    iterate_frames(data, |_pos, _header, locations| {
        for loc in locations {
            let gain = read_gain_at(data, loc);
            min_gain = min_gain.min(gain);
            max_gain = max_gain.max(gain);
        }
    })?;

    Ok((min_gain, max_gain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_valid_header() {
        let header = [0xFF, 0xFB, 0x90, 0x00];
        let parsed = parse_header(&header);
        assert!(parsed.is_some());
        let h = parsed.unwrap();
        assert_eq!(h.version, MpegVersion::Mpeg1);
        assert_eq!(h.sample_rate, 44100);
        // 1152 samples at 128 kbps / 44.1 kHz, no padding — covers the
        // bitrate and sample-rate table lookups that feed frame_size.
        assert_eq!(h.frame_size, 417);
    }

    #[test]
    fn test_parse_invalid_header() {
        assert!(parse_header(&[0x00, 0x00, 0x00, 0x00]).is_none());
        assert!(parse_header(&[0xFF, 0xFF, 0x90, 0x00]).is_none());
    }

    #[test]
    fn test_bit_operations() {
        let mut data = vec![0xAB, 0xCD, 0xEF, 0x12, 0x34];

        let loc_aligned = GainLocation {
            byte_offset: 1,
            bit_offset: 0,
        };
        assert_eq!(read_gain_at(&data, &loc_aligned), 0xCD);

        let loc_unaligned = GainLocation {
            byte_offset: 1,
            bit_offset: 4,
        };
        assert_eq!(read_gain_at(&data, &loc_unaligned), 0xDE);

        write_gain_at(&mut data, &loc_aligned, 0x42);
        assert_eq!(data[1], 0x42);

        data = vec![0xAB, 0xCD, 0xEF, 0x12, 0x34];
        write_gain_at(&mut data, &loc_unaligned, 0x99);
        assert_eq!(data[1], 0xC9);
        assert_eq!(data[2], 0x9F);
    }

    #[test]
    fn test_saturation_tally() {
        let mut s = SaturationStats::default();
        s.tally(200, 100); // 300 -> clamps high
        s.tally(250, 50); //  300 -> clamps high
        s.tally(10, -50); //  -40 -> clamps low
        s.tally(100, 10); //  110 -> in range
        s.tally(255, 0); //   255 -> exactly at ceiling, not over
        s.tally(0, 0); //     0   -> left alone, not counted
        s.tally(0, -50); //   0   -> left alone, not clamped
        assert_eq!(s.saturated_high, 2);
        assert_eq!(s.saturated_low, 1);
        assert_eq!(s.clamped, 3);

        // Issue #496: lowered onto exactly 0, the value is lost to undo like
        // a clamped one, though the audio is still shifted exactly.
        s.tally(5, -5);
        assert_eq!(s.saturated_low, 2);
        assert_eq!(s.clamped, 3);
    }

    /// Issue #417: a global_gain of 0 stays 0 in saturating mode, as in
    /// mp3gain, and wraps like any other value under `-w`.
    #[test]
    fn test_zero_gain_is_left_alone_unless_wrapping() {
        use GainMode::{Saturating, Wrapping};
        assert_eq!(adjust_gain_value(0, 5, Saturating), 0);
        assert_eq!(adjust_gain_value(0, -5, Saturating), 0);
        assert_eq!(adjust_gain_value(1, 5, Saturating), 6);
        assert_eq!(adjust_gain_value(3, -5, Saturating), 0);
        assert_eq!(adjust_gain_value(0, 5, Wrapping), 5);
        assert_eq!(adjust_gain_value(0, -1, Wrapping), 255);
    }

    #[test]
    fn test_skip_id3v2() {
        let data_no_tag = vec![0xFF, 0xFB, 0x90, 0x00];
        assert_eq!(skip_id3v2(&data_no_tag), 0);

        let data_with_tag = vec![b'I', b'D', b'3', 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(skip_id3v2(&data_with_tag), 10);
    }

    #[test]
    fn test_is_xing_frame() {
        let mut data = vec![0u8; 100];
        data[0] = 0xFF;
        data[1] = 0xFB;
        data[2] = 0x90;
        data[3] = 0x00;

        data[36] = b'X';
        data[37] = b'i';
        data[38] = b'n';
        data[39] = b'g';

        let header = parse_header(&data).unwrap();
        assert!(is_xing_frame(&data, 0, &header));

        data[36] = b'I';
        data[37] = b'n';
        data[38] = b'f';
        data[39] = b'o';
        assert!(is_xing_frame(&data, 0, &header));

        data[36] = 0x00;
        data[37] = 0x00;
        data[38] = 0x00;
        data[39] = 0x00;
        assert!(!is_xing_frame(&data, 0, &header));

        // A CRC does not move the marker: LAME still writes it at 36 (issue #374).
        data[1] = 0xFA;
        data[36..40].copy_from_slice(b"Info");
        let header = parse_header(&data).unwrap();
        assert!(header.has_crc);
        assert!(is_xing_frame(&data, 0, &header));
    }

    /// Header, CRC and side info of real `lame -p` frames (MPEG-1 stereo,
    /// MPEG-1 mono, MPEG-2 stereo, MPEG-2.5 mono), before and after
    /// `mp3gain -g 2`, which rewrites the CRC (issue #374).
    const CRC_FRAMES: [(&str, &str); 4] = [
        (
            "fffa9264543c3d0df3b115430f7c400000000d20e000010d54550e2fec668000003480000004",
            "fffa92647f6a3d0df3b115440f7c400000000d40e000010d5455122fec668000003500000004",
        ),
        (
            "fffa52c463a6048209c421199de000016583e265af6848",
            "fffa52c46264048209c4211d9de000016583e2e5af6848",
        ),
        (
            "fff2826490c74e1805b91e02cf50000000034801800000",
            "fff282649ebb4e1805b92202cf50000000035001800000",
        ),
        (
            "ffe218c4f7ea060de8f29421943800",
            "ffe218c47429060de8f29c21943800",
        ),
    ];

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn test_crc_matches_mp3gain() {
        for (before, after) in CRC_FRAMES {
            let (before, after) = (unhex(before), unhex(after));
            let header = parse_header(&before).unwrap();
            assert!(header.has_crc);
            assert_eq!(
                frame_crc(&before, header.side_info_len()),
                u16::from_be_bytes([before[4], before[5]])
            );

            let mut frame = before.clone();
            frame.resize(header.frame_size, 0);
            let stats = apply_gain_to_data(&mut frame, 2, GainMode::Saturating, None);
            assert_eq!(stats.frames, 1);
            assert_eq!(frame[..after.len()], after[..]);
        }
    }

    /// Build a complete MPEG1 Layer III stereo frame (128 kbps, no CRC) at the
    /// given sample-rate index, with `gg` written into every global_gain slot.
    fn make_frame(sr_idx: u8, gg: u8) -> Vec<u8> {
        let sample_rate = SAMPLE_RATE_TABLE[0][sr_idx as usize] as usize;
        let frame_size = (1152 * 128 * 125) / sample_rate;
        let mut frame = vec![0u8; frame_size];
        frame[0] = 0xFF;
        frame[1] = 0xFB; // MPEG1, Layer III, no CRC
        frame[2] = (9 << 4) | (sr_idx << 2); // bitrate idx 9 = 128 kbps, no padding
        frame[3] = 0x00; // stereo

        let header = parse_header(&frame).unwrap();
        let mut locs = [GainLocation {
            byte_offset: 0,
            bit_offset: 0,
        }; MAX_GAIN_LOCATIONS];
        let n = calculate_gain_locations(0, &header, &mut locs);
        for loc in &locs[..n] {
            write_gain_at(&mut frame, loc, gg);
        }
        frame
    }

    /// Issue #214: a frame whose sample rate differs from the first frame must
    /// be excluded from the global_gain range, matching mp3gain's frameSearch.
    /// A stray valid-looking header inside trailing tags/garbage (a different
    /// sample rate) otherwise inflates the recorded MP3GAIN_MINMAX max.
    #[test]
    fn test_scan_gain_range_skips_mismatched_sample_rate() {
        // 44100 Hz stream (gg=150) with one 48000 Hz frame (gg=243) embedded.
        let mut data = Vec::new();
        for _ in 0..3 {
            data.extend_from_slice(&make_frame(0, 150));
        }
        data.extend_from_slice(&make_frame(1, 243)); // 48000 Hz, high gain
        for _ in 0..2 {
            data.extend_from_slice(&make_frame(0, 150));
        }
        assert_eq!(scan_gain_range(&data).unwrap(), (150, 150));

        // Control: the same high-gain frame at the stream's own sample rate is
        // real audio and must be counted.
        let mut ok = Vec::new();
        for _ in 0..3 {
            ok.extend_from_slice(&make_frame(0, 150));
        }
        ok.extend_from_slice(&make_frame(0, 243));
        for _ in 0..2 {
            ok.extend_from_slice(&make_frame(0, 150));
        }
        assert_eq!(scan_gain_range(&ok).unwrap(), (150, 243));
    }
}
