//! MJPEG → RGBA for the V4L2 capture path.
//!
//! `V4L2_PIX_FMT_MJPEG` buffers are ordinary baseline JPEG datastreams, one
//! per frame, so a JPEG decoder is all that is needed — here
//! [`zune_jpeg`], which is pure Rust (no C dependency to build or audit) and
//! can decode straight into a caller-owned RGBA buffer, so the per-frame cost
//! is the decode and nothing else.
//!
//! Two things make webcam MJPEG different from a JPEG file on disk:
//!
//! 1. **Missing `DHT`.** Motion-JPEG as UVC cameras emit it usually omits the
//!    Huffman table segment entirely and relies on the tables in Annex K of
//!    ITU-T T.81 being assumed. That is legal for the "Motion JPEG" profile
//!    and illegal for a standalone JPEG, so a general-purpose decoder stops
//!    with "no Huffman table for component". [`MjpegDecoder`] detects the
//!    missing segment and splices the standard tables in ahead of the first
//!    `SOS`, into a buffer it reuses across frames.
//! 2. **`bytesused`, not `length`.** A dequeued buffer's payload is
//!    `v4l2_buffer.bytesused` bytes long; the rest of the mapping still holds
//!    whatever the previous frame left there. Slicing it wrong feeds trailing
//!    garbage to the decoder. That cut is made by the caller — see
//!    `v4l2::payload_len` — because it applies to YUYV as well.

use anyhow::{anyhow, bail, Context, Result};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

// ---------------------------------------------------------------------------
// The standard (Annex K.3.3) Huffman tables
// ---------------------------------------------------------------------------
//
// Byte-for-byte the tables every MJPEG producer assumes, cross-checked
// against the `DHT` segment ffmpeg's mjpeg encoder writes with
// `-huffman default`.

/// `BITS` — number of codes of each length 1..=16.
const DC_LUMA_COUNTS: [u8; 16] = [0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
/// `HUFFVAL` — the symbols, in code order.
const DC_LUMA_VALUES: [u8; 12] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b];

const DC_CHROMA_COUNTS: [u8; 16] = [0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00];
const DC_CHROMA_VALUES: [u8; 12] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b];

const AC_LUMA_COUNTS: [u8; 16] = [0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d];
#[rustfmt::skip]
const AC_LUMA_VALUES: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const AC_CHROMA_COUNTS: [u8; 16] = [0x00, 0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77];
#[rustfmt::skip]
const AC_CHROMA_VALUES: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

/// The four standard tables as `(Tc << 4 | Th, BITS, HUFFVAL)`, in the order
/// they go into the segment: DC luma, DC chroma, AC luma, AC chroma.
const STANDARD_TABLES: [(u8, &[u8; 16], &[u8]); 4] =
    [(0x00, &DC_LUMA_COUNTS, &DC_LUMA_VALUES), (0x01, &DC_CHROMA_COUNTS, &DC_CHROMA_VALUES), (0x10, &AC_LUMA_COUNTS, &AC_LUMA_VALUES), (0x11, &AC_CHROMA_COUNTS, &AC_CHROMA_VALUES)];

/// Size of the assembled segment: `FF C4`, a 2-byte length, then per table one
/// class/id byte, 16 counts and the symbols (12 for DC, 162 for AC).
const STANDARD_DHT_LEN: usize = 2 + 2 + 2 * (1 + 16 + 12) + 2 * (1 + 16 + 162);

/// The standard Huffman tables as one complete `DHT` segment, ready to be
/// spliced into a stream that has none.
fn standard_dht_segment() -> Vec<u8> {
    let mut seg = Vec::with_capacity(STANDARD_DHT_LEN);
    seg.extend_from_slice(&[0xff, MARKER_DHT]);
    // The length field counts itself but not the marker.
    let payload = (STANDARD_DHT_LEN - 2) as u16;
    seg.extend_from_slice(&payload.to_be_bytes());
    for (class_and_id, counts, values) in STANDARD_TABLES {
        seg.push(class_and_id);
        seg.extend_from_slice(counts);
        seg.extend_from_slice(values);
    }
    seg
}

// ---------------------------------------------------------------------------
// marker walking
// ---------------------------------------------------------------------------

const MARKER_SOI: u8 = 0xd8;
const MARKER_EOI: u8 = 0xd9;
const MARKER_TEM: u8 = 0x01;
const MARKER_DHT: u8 = 0xc4;
const MARKER_SOS: u8 = 0xda;

/// Where the tables have to go, and whether they are needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Offset of the `0xff` of the first `SOS` marker.
    pub sos: usize,
    /// A `DHT` segment was seen before that `SOS`.
    pub has_dht: bool,
}

/// Walks the marker segments ahead of the first scan.
///
/// Only the headers are parsed: entropy-coded data (and the restart markers
/// inside it) is never reached, because `SOS` ends the walk.
pub fn layout(jpeg: &[u8]) -> Result<Layout> {
    if jpeg.len() < 4 || jpeg[0] != 0xff || jpeg[1] != MARKER_SOI {
        bail!("not a JPEG datastream: missing the SOI marker");
    }
    let mut has_dht = false;
    let mut i = 2;
    while i + 1 < jpeg.len() {
        // Fill bytes: any number of 0xff may precede a marker code.
        if jpeg[i] != 0xff {
            bail!("JPEG marker expected at offset {i}, found 0x{:02x}", jpeg[i]);
        }
        let mut marker_at = i;
        while marker_at + 1 < jpeg.len() && jpeg[marker_at + 1] == 0xff {
            marker_at += 1;
        }
        let marker = jpeg[marker_at + 1];
        match marker {
            MARKER_SOS => return Ok(Layout { sos: marker_at, has_dht }),
            // Standalone markers: no length, no payload.
            MARKER_SOI | MARKER_EOI | MARKER_TEM | 0xd0..=0xd7 => i = marker_at + 2,
            _ => {
                let len_at = marker_at + 2;
                if len_at + 1 >= jpeg.len() {
                    bail!("JPEG segment 0x{marker:02x} is truncated at offset {marker_at}");
                }
                let len = u16::from_be_bytes([jpeg[len_at], jpeg[len_at + 1]]) as usize;
                if len < 2 {
                    bail!("JPEG segment 0x{marker:02x} declares a {len}-byte length");
                }
                if marker == MARKER_DHT {
                    has_dht = true;
                }
                i = len_at + len;
            }
        }
    }
    bail!("JPEG datastream has no SOS marker (truncated frame?)")
}

// ---------------------------------------------------------------------------
// decoder
// ---------------------------------------------------------------------------

/// A reusable MJPEG → RGBA decoder.
///
/// Holds the two buffers that would otherwise be allocated per frame: the
/// assembled standard `DHT` segment, and the scratch stream used when a frame
/// needs that segment spliced in.
pub struct MjpegDecoder {
    dht: Vec<u8>,
    spliced: Vec<u8>,
    options: DecoderOptions,
}

impl Default for MjpegDecoder {
    fn default() -> MjpegDecoder {
        MjpegDecoder::new()
    }
}

impl MjpegDecoder {
    pub fn new() -> MjpegDecoder {
        MjpegDecoder {
            dht: standard_dht_segment(),
            spliced: Vec::new(),
            // `new_fast` enables the SIMD paths — this runs once per displayed
            // frame — and turns off strict conformance checking, which real
            // camera streams (padding between segments, a truncated final
            // scan) trip over often enough to matter.
            options: DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGBA),
        }
    }

    /// `frame` with the standard Huffman tables spliced in before the first
    /// `SOS`, or `frame` itself when it already carries a `DHT`.
    ///
    /// The splice reuses `spliced`, so a DHT-less camera costs one memcpy per
    /// frame and no allocation after the first.
    fn with_huffman_tables<'a>(spliced: &'a mut Vec<u8>, dht: &[u8], frame: &'a [u8]) -> Result<&'a [u8]> {
        let layout = layout(frame)?;
        if layout.has_dht {
            return Ok(frame);
        }
        spliced.clear();
        spliced.reserve(frame.len() + dht.len());
        spliced.extend_from_slice(&frame[..layout.sos]);
        spliced.extend_from_slice(dht);
        spliced.extend_from_slice(&frame[layout.sos..]);
        Ok(spliced)
    }

    /// Decodes one MJPEG frame into `dst` as RGBA.
    ///
    /// `width`/`height` are what `VIDIOC_S_FMT` negotiated; a frame that
    /// disagrees is rejected rather than written at the wrong stride. `dst`
    /// must be `width * height * 4` bytes and is reused across frames.
    pub fn decode_to_rgba(&mut self, frame: &[u8], width: u32, height: u32, dst: &mut [u8]) -> Result<()> {
        let (w, h) = (width as usize, height as usize);
        let expected = w.checked_mul(h).and_then(|n| n.checked_mul(4)).ok_or_else(|| anyhow!("frame size {w}x{h} overflows"))?;
        if dst.len() != expected {
            bail!("RGBA destination is {} bytes, expected {expected} for {w}x{h}", dst.len());
        }
        let stream = Self::with_huffman_tables(&mut self.spliced, &self.dht, frame)?;
        let mut decoder = JpegDecoder::new_with_options(stream, self.options);
        decoder.decode_headers().map_err(|e| anyhow!("{e:?}")).context("decode MJPEG headers")?;
        match decoder.dimensions() {
            Some((dw, dh)) if dw == w && dh == h => {}
            Some((dw, dh)) => bail!("MJPEG frame is {dw}x{dh}, but the driver negotiated {w}x{h}"),
            None => bail!("MJPEG frame has no SOF dimensions"),
        }
        decoder.decode_into(dst).map_err(|e| anyhow!("{e:?}")).context("decode MJPEG frame")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // the standard tables
    // -----------------------------------------------------------------------

    #[test]
    fn standard_tables_are_self_consistent() {
        for (class_and_id, counts, values) in STANDARD_TABLES {
            let total: usize = counts.iter().map(|c| *c as usize).sum();
            assert_eq!(total, values.len(), "table 0x{class_and_id:02x}: {total} codes but {} symbols", values.len());
            // A canonical Huffman table cannot run out of code space.
            let mut code = 0u32;
            for (len_minus_one, n) in counts.iter().enumerate() {
                code = (code + u32::from(*n)) << 1;
                assert!(code <= 1 << (len_minus_one + 2), "table 0x{class_and_id:02x} overflows at length {}", len_minus_one + 1);
            }
        }
    }

    #[test]
    fn standard_dht_segment_is_a_well_formed_dht() {
        let seg = standard_dht_segment();
        // 420 bytes: the same segment ffmpeg's mjpeg encoder emits with
        // `-huffman default`.
        assert_eq!(seg.len(), 420);
        assert_eq!(seg.len(), STANDARD_DHT_LEN);
        assert_eq!(&seg[..2], &[0xff, 0xc4]);
        assert_eq!(u16::from_be_bytes([seg[2], seg[3]]) as usize, seg.len() - 2);
        // Walk the payload the way a decoder would and check it ends exactly
        // at the segment boundary, with the four expected table ids.
        let mut ids = Vec::new();
        let mut i = 4;
        while i < seg.len() {
            ids.push(seg[i]);
            let n: usize = seg[i + 1..i + 17].iter().map(|c| *c as usize).sum();
            i += 17 + n;
        }
        assert_eq!(i, seg.len());
        assert_eq!(ids, vec![0x00, 0x01, 0x10, 0x11]);
    }

    // -----------------------------------------------------------------------
    // marker walking and the DHT splice
    // -----------------------------------------------------------------------

    /// A hand-built marker sequence: SOI, an APP0, optionally a 22-byte DHT,
    /// then SOS and two bytes of "scan data".
    fn marker_skeleton(with_dht: bool) -> Vec<u8> {
        let mut v = vec![0xff, 0xd8];
        // APP0, 4-byte payload (length field included).
        v.extend_from_slice(&[0xff, 0xe0, 0x00, 0x04, 0x4a, 0x46]);
        if with_dht {
            // A one-table DHT: class/id, 16 counts (one code of length 1),
            // one symbol.
            v.extend_from_slice(&[0xff, 0xc4, 0x00, 0x14, 0x00, 0x01]);
            v.extend_from_slice(&[0; 15]);
            v.push(0x00);
        }
        v.extend_from_slice(&[0xff, 0xda, 0x00, 0x03, 0x01]);
        v.extend_from_slice(&[0xaa, 0xbb]);
        v
    }

    #[test]
    fn layout_finds_sos_and_notices_a_missing_dht() {
        let without = marker_skeleton(false);
        let l = layout(&without).unwrap();
        assert!(!l.has_dht);
        assert_eq!(&without[l.sos..l.sos + 2], &[0xff, 0xda]);

        let with = marker_skeleton(true);
        let l = layout(&with).unwrap();
        assert!(l.has_dht);
        assert_eq!(&with[l.sos..l.sos + 2], &[0xff, 0xda]);
        // The skeleton's DHT segment is 22 bytes, so the SOS moved by exactly
        // that much.
        assert_eq!(with.len(), without.len() + 22);
        assert_eq!(l.sos, layout(&without).unwrap().sos + 22);
    }

    #[test]
    fn layout_tolerates_fill_bytes_before_a_marker() {
        let mut v = vec![0xff, 0xd8, 0xff, 0xff, 0xff, 0xda, 0x00, 0x03, 0x01];
        v.push(0x00);
        let l = layout(&v).unwrap();
        // The marker is the *last* 0xff before 0xda.
        assert_eq!(l.sos, 4);
        assert!(!l.has_dht);
    }

    #[test]
    fn layout_rejects_rubbish() {
        assert!(layout(&[]).is_err());
        assert!(layout(&[0xff, 0xd8]).is_err());
        // No SOI.
        assert!(layout(&[0x00, 0x01, 0x02, 0x03]).is_err());
        // A segment that claims to be longer than the buffer, then nothing.
        assert!(layout(&[0xff, 0xd8, 0xff, 0xe0, 0xff, 0xff]).is_err());
        // SOI, then a byte that is not a marker.
        assert!(layout(&[0xff, 0xd8, 0x12, 0x34]).is_err());
        // A zero-length segment would loop forever if it were accepted.
        assert!(layout(&[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x00, 0x00, 0x00]).is_err());
    }

    #[test]
    fn splice_inserts_the_tables_immediately_before_sos() {
        let frame = marker_skeleton(false);
        let sos = layout(&frame).unwrap().sos;
        let dht = standard_dht_segment();
        let mut scratch = Vec::new();
        let out = MjpegDecoder::with_huffman_tables(&mut scratch, &dht, &frame).unwrap().to_vec();

        assert_eq!(out.len(), frame.len() + dht.len());
        // Everything before the SOS is untouched…
        assert_eq!(&out[..sos], &frame[..sos]);
        // …then the whole DHT segment…
        assert_eq!(&out[sos..sos + dht.len()], &dht[..]);
        // …then the original SOS and scan.
        assert_eq!(&out[sos + dht.len()..], &frame[sos..]);
        // And the result parses as a stream that now has its tables.
        let l = layout(&out).unwrap();
        assert!(l.has_dht);
        assert_eq!(l.sos, sos + dht.len());
    }

    #[test]
    fn splice_leaves_a_stream_that_already_has_tables_alone() {
        let frame = marker_skeleton(true);
        let dht = standard_dht_segment();
        let mut scratch = Vec::new();
        let out = MjpegDecoder::with_huffman_tables(&mut scratch, &dht, &frame).unwrap();
        assert_eq!(out, &frame[..]);
        // Untouched means no copy was made at all.
        assert!(scratch.is_empty());
    }

    #[test]
    fn splice_scratch_is_reused_across_frames() {
        let frame = marker_skeleton(false);
        let dht = standard_dht_segment();
        let mut scratch = Vec::new();
        let first_len = MjpegDecoder::with_huffman_tables(&mut scratch, &dht, &frame).unwrap().len();
        let capacity = scratch.capacity();
        let ptr = scratch.as_ptr();
        for _ in 0..8 {
            assert_eq!(MjpegDecoder::with_huffman_tables(&mut scratch, &dht, &frame).unwrap().len(), first_len);
        }
        assert_eq!(scratch.capacity(), capacity, "scratch buffer was reallocated");
        assert_eq!(scratch.as_ptr(), ptr, "scratch buffer moved");
    }

    // -----------------------------------------------------------------------
    // a real decode, against a JPEG built here
    // -----------------------------------------------------------------------

    /// Canonical Huffman codes for one table: `symbol -> (code, bit length)`.
    fn codes(counts: &[u8; 16], values: &[u8]) -> Vec<Option<(u16, u8)>> {
        let mut table = vec![None; 256];
        let mut code = 0u16;
        let mut k = 0;
        for (len_minus_one, n) in counts.iter().enumerate() {
            for _ in 0..*n {
                table[values[k] as usize] = Some((code, len_minus_one as u8 + 1));
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        table
    }

    /// A minimal baseline JPEG writer: three components at 1x1 sampling, one
    /// DC-only block per component per MCU, the standard Huffman tables and a
    /// flat quantisation table of 8.
    ///
    /// With a quantiser of 8 the DC coefficient of a flat block is exactly the
    /// level-shifted sample value, so a block written with DC `x` decodes to a
    /// uniform `x + 128`.
    struct FlatJpeg {
        out: Vec<u8>,
        acc: u32,
        nbits: u32,
    }

    impl FlatJpeg {
        /// `dc[i]` is the (Y, Cb, Cr) triple of MCU `i`, left to right.
        fn build(dc: &[(i32, i32, i32)], with_dht: bool) -> Vec<u8> {
            let width = (dc.len() * 8) as u16;
            let height = 8u16;
            let mut j = FlatJpeg { out: Vec::new(), acc: 0, nbits: 0 };
            j.out.extend_from_slice(&[0xff, 0xd8]);
            // DQT, table 0, all entries 8.
            j.out.extend_from_slice(&[0xff, 0xdb, 0x00, 0x43, 0x00]);
            j.out.extend_from_slice(&[8u8; 64]);
            if with_dht {
                j.out.extend_from_slice(&standard_dht_segment());
            }
            // SOF0: 8-bit, 3 components, all 1x1, all quant table 0.
            j.out.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 0x08]);
            j.out.extend_from_slice(&height.to_be_bytes());
            j.out.extend_from_slice(&width.to_be_bytes());
            j.out.push(3);
            for id in 1..=3u8 {
                j.out.extend_from_slice(&[id, 0x11, 0x00]);
            }
            // SOS: Y on tables 0/0, Cb and Cr on tables 1/1.
            j.out.extend_from_slice(&[0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00]);

            let dc_luma = codes(&DC_LUMA_COUNTS, &DC_LUMA_VALUES);
            let ac_luma = codes(&AC_LUMA_COUNTS, &AC_LUMA_VALUES);
            let dc_chroma = codes(&DC_CHROMA_COUNTS, &DC_CHROMA_VALUES);
            let ac_chroma = codes(&AC_CHROMA_COUNTS, &AC_CHROMA_VALUES);
            let mut pred = [0i32; 3];
            for mcu in dc {
                for (c, value) in [mcu.0, mcu.1, mcu.2].into_iter().enumerate() {
                    let luma = c == 0;
                    j.dc_diff(value - pred[c], if luma { &dc_luma } else { &dc_chroma });
                    // End of block: symbol 0x00 in the AC table.
                    j.huff(0x00, if luma { &ac_luma } else { &ac_chroma });
                    pred[c] = value;
                }
            }
            j.flush();
            j.out.extend_from_slice(&[0xff, 0xd9]);
            j.out
        }

        fn huff(&mut self, symbol: u8, table: &[Option<(u16, u8)>]) {
            let (code, len) = table[symbol as usize].expect("symbol is in the table");
            self.push_bits(u32::from(code), u32::from(len));
        }

        /// DC coefficient difference: the magnitude category through the DC
        /// table, then the value in that many bits (T.81 F.1.2.1).
        fn dc_diff(&mut self, diff: i32, table: &[Option<(u16, u8)>]) {
            let s = if diff == 0 { 0 } else { 32 - diff.unsigned_abs().leading_zeros() };
            self.huff(s as u8, table);
            if s > 0 {
                let bits = if diff > 0 { diff as u32 } else { (diff + (1 << s) - 1) as u32 };
                self.push_bits(bits, s);
            }
        }

        fn push_bits(&mut self, bits: u32, n: u32) {
            for i in (0..n).rev() {
                self.acc = (self.acc << 1) | ((bits >> i) & 1);
                self.nbits += 1;
                if self.nbits == 8 {
                    self.emit_byte(self.acc as u8);
                    self.acc = 0;
                    self.nbits = 0;
                }
            }
        }

        /// Entropy-coded data is byte-stuffed: a literal 0xff is followed by
        /// 0x00 so it cannot be mistaken for a marker.
        fn emit_byte(&mut self, b: u8) {
            self.out.push(b);
            if b == 0xff {
                self.out.push(0x00);
            }
        }

        /// Pad the last partial byte with 1 bits, as T.81 requires.
        fn flush(&mut self) {
            while self.nbits != 0 {
                self.push_bits(1, 1);
            }
        }
    }

    fn pixel(rgba: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * width + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    fn near(got: [u8; 4], grey: u8) -> bool {
        got[3] == 255 && got[..3].iter().all(|c| (i32::from(*c) - i32::from(grey)).abs() <= 3)
    }

    /// Three 8x8 MCUs: mid grey, brighter, darker. Chroma stays at 0, i.e.
    /// neutral 128, so every pixel is grey and `Y + 128` is the answer.
    const MCUS: [(i32, i32, i32); 3] = [(0, 0, 0), (60, 0, 0), (-60, 0, 0)];

    #[test]
    fn decodes_a_jpeg_with_its_own_tables_to_rgba() {
        let jpeg = FlatJpeg::build(&MCUS, true);
        // A few hundred bytes, most of it the DHT segment.
        assert!(jpeg.len() < 600, "fixture grew to {} bytes", jpeg.len());
        let mut dec = MjpegDecoder::new();
        let mut rgba = vec![0u8; 24 * 8 * 4];
        dec.decode_to_rgba(&jpeg, 24, 8, &mut rgba).unwrap();
        for y in [0, 3, 7] {
            assert!(near(pixel(&rgba, 24, 0, y), 128), "block 0 -> {:?}", pixel(&rgba, 24, 0, y));
            assert!(near(pixel(&rgba, 24, 8, y), 188), "block 1 -> {:?}", pixel(&rgba, 24, 8, y));
            assert!(near(pixel(&rgba, 24, 23, y), 68), "block 2 -> {:?}", pixel(&rgba, 24, 23, y));
        }
    }

    #[test]
    fn decodes_a_dht_less_jpeg_only_because_of_the_splice() {
        let no_dht = FlatJpeg::build(&MCUS, false);
        assert!(!layout(&no_dht).unwrap().has_dht);

        // Without the tables the decoder cannot do anything with the scan:
        // this is the failure every "my MJPEG webcam shows nothing" report
        // comes down to.
        let mut bare = JpegDecoder::new_with_options(&no_dht[..], DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGBA));
        assert!(bare.decode().is_err(), "a DHT-less stream unexpectedly decoded on its own");

        // With the splice it decodes to the same image as the DHT-carrying
        // fixture.
        let mut dec = MjpegDecoder::new();
        let mut spliced_rgba = vec![0u8; 24 * 8 * 4];
        dec.decode_to_rgba(&no_dht, 24, 8, &mut spliced_rgba).unwrap();
        let mut reference = vec![0u8; 24 * 8 * 4];
        dec.decode_to_rgba(&FlatJpeg::build(&MCUS, true), 24, 8, &mut reference).unwrap();
        assert_eq!(spliced_rgba, reference);
    }

    #[test]
    fn decode_reuses_the_destination_and_rejects_a_mismatched_one() {
        let jpeg = FlatJpeg::build(&MCUS, false);
        let mut dec = MjpegDecoder::new();
        let mut rgba = vec![0u8; 24 * 8 * 4];
        let ptr = rgba.as_ptr();
        for _ in 0..4 {
            dec.decode_to_rgba(&jpeg, 24, 8, &mut rgba).unwrap();
        }
        assert_eq!(rgba.as_ptr(), ptr);

        // Wrong-sized destination, and a frame whose SOF disagrees with the
        // negotiated geometry: both are refused rather than written at the
        // wrong stride.
        let mut small = vec![0u8; 8];
        assert!(dec.decode_to_rgba(&jpeg, 24, 8, &mut small).is_err());
        let mut other = vec![0u8; 16 * 8 * 4];
        let err = dec.decode_to_rgba(&jpeg, 16, 8, &mut other).unwrap_err().to_string();
        assert!(err.contains("24x8"), "unhelpful mismatch error: {err}");
    }

    #[test]
    fn slicing_at_bytesused_keeps_the_work_proportional_to_the_frame() {
        let frame = FlatJpeg::build(&MCUS, false);
        // What a dequeued MJPEG buffer actually looks like: the frame, then the
        // unused remainder of a mapping sized for the worst case, still holding
        // whatever was there before.
        let mut mapping = frame.clone();
        mapping.extend_from_slice(&[0xa5; 8192]);

        let mut dec = MjpegDecoder::new();
        let mut sliced = vec![0u8; 24 * 8 * 4];
        dec.decode_to_rgba(&mapping[..frame.len()], 24, 8, &mut sliced).unwrap();
        let sliced_work = dec.spliced.len();
        assert_eq!(sliced_work, frame.len() + STANDARD_DHT_LEN);

        // Handing the decoder the whole mapping happens to produce the same
        // image — baseline JPEG stops at EOI and ignores the tail — but it
        // copies the entire mapping on every single frame, and a frame whose
        // scan was truncated would be decoded against the previous frame's
        // leftovers instead of failing. Hence `bytesused`, not `length`.
        let mut whole = vec![0u8; 24 * 8 * 4];
        dec.decode_to_rgba(&mapping, 24, 8, &mut whole).unwrap();
        assert_eq!(sliced, whole);
        assert_eq!(dec.spliced.len(), sliced_work + 8192);
    }

    #[test]
    fn decode_rejects_a_truncated_frame_without_panicking() {
        let jpeg = FlatJpeg::build(&MCUS, true);
        let mut dec = MjpegDecoder::new();
        let mut rgba = vec![0u8; 24 * 8 * 4];
        // Headers cut in half: no SOS, so the marker walk refuses it.
        assert!(dec.decode_to_rgba(&jpeg[..jpeg.len() / 2], 24, 8, &mut rgba).is_err());
        // Empty, and not-a-JPEG.
        assert!(dec.decode_to_rgba(&[], 24, 8, &mut rgba).is_err());
        assert!(dec.decode_to_rgba(&[0u8; 64], 24, 8, &mut rgba).is_err());
    }
}
