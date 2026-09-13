//! A deliberately small V4L2 capture path: `VIDIOC_*` ioctls issued through
//! `libc`, `MMAP` streaming, YUYV or MJPEG.
//!
//! There is no v4l2 crate in the dependency tree on purpose — the rest of the
//! workspace talks to the kernel through `libc` too, and the surface we need
//! is nine ioctls wide.
//!
//! Every request number and every struct layout below was derived from
//! `/usr/include/linux/videodev2.h` (linux-libc-dev, x86_64) and is pinned by
//! the `size_of` assertions in the test module at the bottom of this file.
//! The numbers are the `_IOR`/`_IOWR`/`_IOW` encodings of the header's
//! macros, i.e. they already contain the struct size — which is exactly why
//! the size assertions matter: a wrong struct means a wrong ioctl number.
//!
//! Supported: `V4L2_PIX_FMT_YUYV` (packed 4:2:2) and `V4L2_PIX_FMT_MJPEG`
//! (decoded by [`crate::mjpeg`]), single-plane capture, memory-mapped
//! buffers. YUYV is preferred whenever the device offers it: it converts to
//! RGBA with a few integer multiplies per pixel, where MJPEG costs a full
//! JPEG decode per displayed frame. Not supported: H.264/H.265 or any other
//! inter-frame format (no video decoder here), multi-planar formats,
//! USERPTR/DMABUF. A device that offers neither YUYV nor MJPEG is reported as
//! unusable so the caller can fall back (`blitzer-core`'s
//! `start_webcam_overlay` falls back to `ffplay`, which has a full ffmpeg
//! decoder behind it).

use crate::mjpeg::MjpegDecoder;
use anyhow::{anyhow, bail, Context, Result};
use std::fmt;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// ioctl request numbers
// ---------------------------------------------------------------------------
//
// _IOC(dir, 'V', nr, size) = dir<<30 | size<<16 | 'V'<<8 | nr   (asm-generic)
// 'V' = 0x56, _IOC_READ = 2 (bit 31), _IOC_WRITE = 1 (bit 30).
//
// nr / struct / verified value:
//   0  VIDIOC_QUERYCAP   _IOR ('V',  0, v4l2_capability)     0x8068_5600
//   2  VIDIOC_ENUM_FMT   _IOWR('V',  2, v4l2_fmtdesc)        0xc040_5602
//   5  VIDIOC_S_FMT      _IOWR('V',  5, v4l2_format)         0xc0d0_5605
//   8  VIDIOC_REQBUFS    _IOWR('V',  8, v4l2_requestbuffers) 0xc014_5608
//   9  VIDIOC_QUERYBUF   _IOWR('V',  9, v4l2_buffer)         0xc058_5609
//  15  VIDIOC_QBUF       _IOWR('V', 15, v4l2_buffer)         0xc058_560f
//  17  VIDIOC_DQBUF      _IOWR('V', 17, v4l2_buffer)         0xc058_5611
//  18  VIDIOC_STREAMON   _IOW ('V', 18, int)                 0x4004_5612
//  19  VIDIOC_STREAMOFF  _IOW ('V', 19, int)                 0x4004_5613

const VIDIOC_QUERYCAP: u64 = 0x8068_5600;
const VIDIOC_ENUM_FMT: u64 = 0xc040_5602;
const VIDIOC_S_FMT: u64 = 0xc0d0_5605;
const VIDIOC_REQBUFS: u64 = 0xc014_5608;
const VIDIOC_QUERYBUF: u64 = 0xc058_5609;
const VIDIOC_QBUF: u64 = 0xc058_560f;
const VIDIOC_DQBUF: u64 = 0xc058_5611;
const VIDIOC_STREAMON: u64 = 0x4004_5612;
const VIDIOC_STREAMOFF: u64 = 0x4004_5613;

/// `_IOC` encoding, used by the tests to re-derive the constants above.
#[cfg(test)]
const fn ioc(dir: u64, nr: u64, size: u64) -> u64 {
    (dir << 30) | (size << 16) | (0x56 << 8) | nr
}
#[cfg(test)]
const IOC_WRITE: u64 = 1;
#[cfg(test)]
const IOC_READ: u64 = 2;

pub const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
pub const V4L2_CAP_STREAMING: u32 = 0x0400_0000;
pub const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;

const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
const V4L2_MEMORY_MMAP: u32 = 1;
const V4L2_FIELD_ANY: u32 = 0;

/// `v4l2_fourcc('Y','U','Y','V')`.
pub const V4L2_PIX_FMT_YUYV: u32 = fourcc(*b"YUYV");
/// `v4l2_fourcc('M','J','P','G')`.
pub const V4L2_PIX_FMT_MJPEG: u32 = fourcc(*b"MJPG");

/// The capture formats this crate can turn into RGBA, in preference order.
///
/// YUYV first, always: it is uncompressed, so a frame costs one pass of
/// integer arithmetic instead of a JPEG decode. MJPEG exists because plenty of
/// UVC cameras offer YUYV only at low resolutions or low frame rates — and
/// some offer nothing else at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Yuyv,
    Mjpeg,
}

impl PixelFormat {
    pub const fn fourcc(self) -> u32 {
        match self {
            PixelFormat::Yuyv => V4L2_PIX_FMT_YUYV,
            PixelFormat::Mjpeg => V4L2_PIX_FMT_MJPEG,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            PixelFormat::Yuyv => "YUYV",
            PixelFormat::Mjpeg => "MJPG",
        }
    }
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One entry of a device's `VIDIOC_ENUM_FMT` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedFormat {
    pub fourcc: u32,
    /// The driver's own `description`, e.g. "Motion-JPEG".
    pub description: String,
}

impl fmt::Display for OfferedFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", fourcc_name(self.fourcc), self.description)
    }
}

/// The formats worth attempting on a device that offers `offered`, most
/// preferred first.
///
/// An empty `offered` means the driver answered no `ENUM_FMT` at all (it is
/// allowed to, and some loopback devices do): in that case both formats are
/// worth a `S_FMT`, which is the real test anyway. An empty *result* means the
/// device offers neither, and the caller reports it as unusable.
pub fn preferred_formats(offered: &[OfferedFormat]) -> Vec<PixelFormat> {
    if offered.is_empty() {
        return vec![PixelFormat::Yuyv, PixelFormat::Mjpeg];
    }
    [PixelFormat::Yuyv, PixelFormat::Mjpeg].into_iter().filter(|f| offered.iter().any(|o| o.fourcc == f.fourcc())).collect()
}

/// How many bytes of a dequeued buffer are this frame's payload.
///
/// `bytesused` is what the driver wrote; `length` is only how large the
/// mapping is. For MJPEG the two are wildly different — a 1280x720 buffer is
/// sized for the worst case and a typical frame fills a fraction of it — and
/// the bytes past `bytesused` still hold the previous frame's tail, which a
/// JPEG decoder will happily choke on.
///
/// `None` means there is nothing to decode: a compressed frame of zero length
/// is a dropped frame, not a full buffer. For YUYV a zero is instead read as
/// "this driver does not fill `bytesused` in", because an uncompressed frame
/// always occupies the whole buffer and some older drivers leave the field at
/// zero on `DQBUF`.
pub fn payload_len(format: PixelFormat, bytesused: u32, length: usize) -> Option<usize> {
    match (format, bytesused) {
        (PixelFormat::Mjpeg, 0) => None,
        (PixelFormat::Yuyv, 0) => Some(length),
        (_, n) => Some((n as usize).min(length)),
    }
}

pub const fn fourcc(c: [u8; 4]) -> u32 {
    (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16) | ((c[3] as u32) << 24)
}

/// Human-readable fourcc, for error messages (`YUYV`, `MJPG`, …).
pub fn fourcc_name(v: u32) -> String {
    let b = [v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8];
    if b.iter().all(|c| c.is_ascii_graphic()) {
        String::from_utf8_lossy(&b).into_owned()
    } else {
        format!("0x{v:08x}")
    }
}

// ---------------------------------------------------------------------------
// structs (repr(C), layouts taken from videodev2.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FmtDesc {
    index: u32,
    type_: u32,
    flags: u32,
    description: [u8; 32],
    pixelformat: u32,
    mbus_code: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

/// `v4l2_format`: a `type` discriminant plus a 200-byte union whose widest
/// member (`v4l2_window`) holds a pointer, hence the 8-byte alignment and the
/// explicit padding after `type`.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Format {
    type_: u32,
    _pad: u32,
    pix: PixFormat,
    /// Remainder of the `fmt` union (200 bytes total, 48 used by `pix`).
    _union_tail: [u8; 152],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RequestBuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

/// `v4l2_buffer`. `timestamp` is a `struct timeval` (two 64-bit words on
/// x86_64) which forces the 4 bytes of padding after `field`; the `m` union
/// is pointer-sized, so only its first word is the MMAP `offset`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    _pad: u32,
    timestamp_sec: i64,
    timestamp_usec: i64,
    timecode: [u8; 16],
    sequence: u32,
    memory: u32,
    m_offset: u32,
    _m_pad: u32,
    length: u32,
    reserved2: u32,
    request_fd: i32,
    _tail_pad: u32,
}

fn zeroed<T: Copy>() -> T {
    // Every struct above is a plain-old-data kernel ABI struct: all-zero is a
    // valid value and is what the V4L2 API expects for unused fields.
    unsafe { std::mem::zeroed() }
}

fn cstr_field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

// ---------------------------------------------------------------------------
// errors
// ---------------------------------------------------------------------------

/// No usable capture device. The caller turns this into exit code 4 so that
/// `blitzer-core` can fall back to `ffplay`.
#[derive(Debug)]
pub struct Unavailable(pub String);

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unavailable {}

fn unavailable(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Unavailable(msg.into()))
}

// ---------------------------------------------------------------------------
// raw syscall helpers
// ---------------------------------------------------------------------------

/// `ioctl`, retried on `EINTR`. `arg` must point at a struct of the size
/// encoded in `request`.
///
/// # Safety
/// `arg` must be a valid, writable pointer to the struct `request` expects.
unsafe fn ioctl(fd: libc::c_int, request: u64, arg: *mut libc::c_void) -> std::io::Result<()> {
    loop {
        // The third ioctl argument is variadic; libc types the request as
        // c_ulong on glibc and c_int on musl, hence the inferred cast.
        if libc::ioctl(fd, request as _, arg) == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn do_ioctl<T>(fd: libc::c_int, request: u64, arg: &mut T, what: &str) -> Result<()> {
    unsafe { ioctl(fd, request, (arg as *mut T).cast()) }.with_context(|| format!("ioctl {what}"))
}

/// `true` when the fd has data to read. `timeout_ms` < 0 blocks.
fn poll_readable(fd: libc::c_int, timeout_ms: i32) -> Result<bool> {
    let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    let n = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if n < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            // A signal arrived; the caller re-checks its exit flag.
            return Ok(false);
        }
        return Err(err).context("poll camera fd");
    }
    if pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
        bail!("camera fd reported an error (device unplugged?)");
    }
    Ok(n > 0 && pfd.revents & libc::POLLIN != 0)
}

fn open_device(path: &Path) -> Result<libc::c_int> {
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| anyhow!("device path contains a NUL byte"))?;
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
    if fd < 0 {
        let err = std::io::Error::last_os_error();
        return Err(unavailable(format!("open {}: {err}", path.display())));
    }
    Ok(fd)
}

fn query_cap(fd: libc::c_int) -> Result<Capability> {
    let mut cap: Capability = zeroed();
    do_ioctl(fd, VIDIOC_QUERYCAP, &mut cap, "VIDIOC_QUERYCAP")?;
    Ok(cap)
}

/// The capabilities that apply to *this* node. A laptop that exposes
/// `/dev/video0` (camera) and `/dev/video1` (metadata) reports the union of
/// both in `capabilities`; only `device_caps` distinguishes them, and it is
/// valid only when `V4L2_CAP_DEVICE_CAPS` is set.
fn node_caps(cap: &Capability) -> u32 {
    if cap.capabilities & V4L2_CAP_DEVICE_CAPS != 0 {
        cap.device_caps
    } else {
        cap.capabilities
    }
}

// ---------------------------------------------------------------------------
// device enumeration
// ---------------------------------------------------------------------------

/// `VIDIOC_ENUM_FMT` over the capture queue of an open fd.
///
/// A driver signals the end of the list with `EINVAL`, and one that does not
/// implement `ENUM_FMT` at all fails on index 0; either way the walk stops and
/// an empty list is a legitimate answer. The 32-entry cap is a guard against a
/// driver that never says stop.
fn enum_formats(fd: libc::c_int) -> Vec<OfferedFormat> {
    let mut out = Vec::new();
    for index in 0..32u32 {
        let mut d: FmtDesc = zeroed();
        d.index = index;
        d.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if unsafe { ioctl(fd, VIDIOC_ENUM_FMT, (&mut d as *mut FmtDesc).cast()) }.is_err() {
            break;
        }
        out.push(OfferedFormat { fourcc: d.pixelformat, description: cstr_field(&d.description) });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub path: PathBuf,
    /// `card` from `VIDIOC_QUERYCAP`, e.g. "Integrated Camera: Integrated C".
    pub card: String,
    /// Everything `VIDIOC_ENUM_FMT` reports on the capture queue, in the
    /// driver's own order. `--list-devices` prints it so that a user whose
    /// camera was rejected can see why.
    pub formats: Vec<OfferedFormat>,
}

/// `/dev/videoN` nodes from a list of `/dev` entry names, ordered by N.
///
/// Numeric order, not lexicographic: `video10` must come after `video2`, and
/// names that are not `video` + decimal digits are not video nodes at all.
pub fn sorted_video_nodes<S: AsRef<str>>(names: &[S]) -> Vec<PathBuf> {
    let mut found: Vec<(u32, PathBuf)> = names
        .iter()
        .filter_map(|n| {
            let n = n.as_ref();
            let digits = n.strip_prefix("video")?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((digits.parse::<u32>().ok()?, PathBuf::from("/dev").join(n)))
        })
        .collect();
    found.sort_by_key(|(n, _)| *n);
    found.into_iter().map(|(_, p)| p).collect()
}

/// Every `/dev/video*` that reports `V4L2_CAP_VIDEO_CAPTURE`, lowest node
/// number first. Nodes that cannot be opened or queried are skipped silently:
/// enumeration must not fail because some unrelated node is busy.
pub fn list_capture_devices() -> Vec<DeviceInfo> {
    let Ok(dir) = std::fs::read_dir("/dev") else { return Vec::new() };
    let names: Vec<String> = dir.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let mut out = Vec::new();
    for path in sorted_video_nodes(&names) {
        let Ok(fd) = open_device(&path) else { continue };
        let cap = query_cap(fd);
        let is_capture = cap.as_ref().map(|c| node_caps(c) & V4L2_CAP_VIDEO_CAPTURE != 0).unwrap_or(false);
        // Only worth an ENUM_FMT walk if this node really is a capture node.
        let formats = if is_capture { enum_formats(fd) } else { Vec::new() };
        unsafe { libc::close(fd) };
        if let Ok(cap) = cap {
            if is_capture {
                out.push(DeviceInfo { path, card: cstr_field(&cap.card), formats });
            }
        }
    }
    out
}

/// Lowest-numbered `/dev/video*` that is really a capture device.
pub fn default_device() -> Option<PathBuf> {
    list_capture_devices().into_iter().next().map(|d| d.path)
}

// ---------------------------------------------------------------------------
// YUYV → RGBA
// ---------------------------------------------------------------------------

/// BT.601 limited-range YCbCr → RGB, integer math (8-bit fixed point).
///
/// R = (298·(Y−16) + 409·(V−128) + 128) >> 8, and so on. Y=235 → 255,
/// Y=16 → 0.
#[inline]
fn ycbcr_to_rgb(y: i32, u: i32, v: i32) -> (u8, u8, u8) {
    let c = 298 * (y - 16);
    let d = u - 128;
    let e = v - 128;
    let clamp = |x: i32| x.clamp(0, 255 << 8) as u32;
    ((clamp(c + 409 * e + 128) >> 8) as u8, (clamp(c - 100 * d - 208 * e + 128) >> 8) as u8, (clamp(c + 516 * d + 128) >> 8) as u8)
}

/// Converts a packed YUYV (`Y0 U Y1 V`) image into opaque RGBA.
///
/// `stride` is the source's bytes per line (`bytesperline`, which can be
/// larger than `width * 2`). `dst` must be exactly `width * height * 4`.
pub fn yuyv_to_rgba(src: &[u8], width: u32, height: u32, stride: usize, dst: &mut [u8]) -> Result<()> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 {
        bail!("empty frame");
    }
    if w % 2 != 0 {
        // YUYV shares one chroma pair between two horizontal pixels, so an
        // odd width has no meaning. No real device reports one.
        bail!("YUYV frame width {w} is odd");
    }
    if stride < w * 2 {
        bail!("YUYV stride {stride} is smaller than {} bytes per line", w * 2);
    }
    if src.len() < (h - 1) * stride + w * 2 {
        bail!("YUYV frame is short: {} bytes for {w}x{h} (stride {stride})", src.len());
    }
    if dst.len() != w * h * 4 {
        bail!("RGBA destination is {} bytes, expected {}", dst.len(), w * h * 4);
    }
    for row in 0..h {
        let s = &src[row * stride..row * stride + w * 2];
        let d = &mut dst[row * w * 4..(row + 1) * w * 4];
        for (pair, out) in s.chunks_exact(4).zip(d.chunks_exact_mut(8)) {
            let (y0, u, y1, v) = (pair[0] as i32, pair[1] as i32, pair[2] as i32, pair[3] as i32);
            let (r0, g0, b0) = ycbcr_to_rgb(y0, u, v);
            let (r1, g1, b1) = ycbcr_to_rgb(y1, u, v);
            out[0] = r0;
            out[1] = g0;
            out[2] = b0;
            out[3] = 255;
            out[4] = r1;
            out[5] = g1;
            out[6] = b1;
            out[7] = 255;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Camera
// ---------------------------------------------------------------------------

struct Mapped {
    ptr: *mut libc::c_void,
    len: usize,
}

/// How a dequeued buffer becomes RGBA. Also the record of which format was
/// negotiated: there is exactly one decoder per format.
enum FrameDecoder {
    /// `bytesperline`, which the driver may pad beyond `width * 2`.
    Yuyv {
        stride: usize,
    },
    Mjpeg(MjpegDecoder),
}

/// A streaming YUYV or MJPEG capture device. Dropping it stops the stream,
/// unmaps the buffers and closes the fd.
pub struct Camera {
    fd: libc::c_int,
    path: PathBuf,
    card: String,
    width: u32,
    height: u32,
    /// Replaced by `init` once `S_FMT` has settled; the placeholder is never
    /// used to convert anything.
    decoder: FrameDecoder,
    buffers: Vec<Mapped>,
    streaming: bool,
    /// Consecutive MJPEG frames the decoder refused. A single corrupt frame on
    /// a USB bus is normal; a stream of them is not.
    decode_failures: u32,
}

/// Frame sizes tried, in order, before accepting whatever the driver picks.
const SIZE_PREFERENCES: [(u32, u32); 2] = [(640, 360), (1280, 720)];

/// How many MJPEG frames in a row may fail to decode before the overlay gives
/// up. At 30 fps this is about a second of garbage — long enough to ride out a
/// USB hiccup, short enough that a permanently broken stream does not leave a
/// frozen picture-in-picture on the recording.
const MAX_CONSECUTIVE_DECODE_FAILURES: u32 = 30;

impl Camera {
    /// Opens `path`, negotiates YUYV (preferred) or MJPEG, maps `buffer_count`
    /// buffers and starts streaming. Every failure here is an [`Unavailable`].
    pub fn open(path: &Path, buffer_count: u32) -> Result<Camera> {
        let fd = open_device(path)?;
        let mut cam =
            Camera { fd, path: path.to_path_buf(), card: String::new(), width: 0, height: 0, decoder: FrameDecoder::Yuyv { stride: 0 }, buffers: Vec::new(), streaming: false, decode_failures: 0 };
        // From here on `cam`'s Drop closes the fd, so `?` is safe.
        cam.init(buffer_count)?;
        Ok(cam)
    }

    fn init(&mut self, buffer_count: u32) -> Result<()> {
        let cap = query_cap(self.fd).map_err(|e| unavailable(format!("{}: QUERYCAP failed: {e:#}", self.path.display())))?;
        let caps = node_caps(&cap);
        self.card = cstr_field(&cap.card);
        if caps & V4L2_CAP_VIDEO_CAPTURE == 0 {
            return Err(unavailable(format!("{} ({}) is not a video capture device", self.path.display(), self.card)));
        }
        if caps & V4L2_CAP_STREAMING == 0 {
            return Err(unavailable(format!("{} ({}) does not support streaming I/O", self.path.display(), self.card)));
        }

        let formats = enum_formats(self.fd);
        let candidates = preferred_formats(&formats);
        if candidates.is_empty() {
            return Err(unavailable(self.unsupported_format_message(&formats, None)));
        }

        // Format-major, then the existing resolution preference order: a
        // camera that can do YUYV at all should do YUYV, even if that means
        // taking the second-choice resolution. A S_FMT that fails outright is
        // just this candidate losing, not the end of the negotiation.
        let mut chosen = None;
        let mut last_err = None;
        'negotiate: for format in candidates {
            for (w, h) in SIZE_PREFERENCES {
                match self.set_format(w, h, format) {
                    Ok(pix) if pix.pixelformat == format.fourcc() => {
                        chosen = Some((format, pix));
                        break 'negotiate;
                    }
                    Ok(_) => {}
                    Err(e) => last_err = Some(format!("{e:#}")),
                }
            }
        }
        let Some((format, pix)) = chosen else {
            return Err(unavailable(self.unsupported_format_message(&formats, last_err.as_deref())));
        };

        // S_FMT reports what the driver actually accepted; the requested size
        // is only a hint, so everything downstream uses these values.
        self.width = pix.width;
        self.height = pix.height;
        if self.width == 0 || self.height == 0 {
            return Err(unavailable(format!("{} reported a {}x{} frame", self.path.display(), self.width, self.height)));
        }
        self.decoder = match format {
            // `bytesperline` is meaningful only for uncompressed formats; a
            // driver that under-reports it (or reports 0) gets the minimum.
            PixelFormat::Yuyv => FrameDecoder::Yuyv { stride: (pix.bytesperline as usize).max(pix.width as usize * 2) },
            PixelFormat::Mjpeg => FrameDecoder::Mjpeg(MjpegDecoder::new()),
        };

        self.request_buffers(buffer_count)?;
        self.map_buffers()?;
        for i in 0..self.buffers.len() {
            self.queue(i as u32)?;
        }
        self.stream_on()?;
        Ok(())
    }

    fn unsupported_format_message(&self, formats: &[OfferedFormat], last_err: Option<&str>) -> String {
        let list = if formats.is_empty() { "none reported".to_string() } else { formats.iter().map(OfferedFormat::to_string).collect::<Vec<_>>().join(", ") };
        let mut msg = format!("{} ({}) will give us neither YUYV nor MJPEG; blitzer-cam has no H.264/H.265 decoder. Formats offered: {list}", self.path.display(), self.card);
        if let Some(e) = last_err {
            msg.push_str(&format!(" (last S_FMT error: {e})"));
        }
        msg
    }

    fn set_format(&self, width: u32, height: u32, format: PixelFormat) -> Result<PixFormat> {
        let mut f: Format = zeroed();
        f.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        f.pix = PixFormat {
            width,
            height,
            pixelformat: format.fourcc(),
            field: V4L2_FIELD_ANY,
            bytesperline: 0,
            sizeimage: 0,
            colorspace: 0,
            priv_: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        };
        do_ioctl(self.fd, VIDIOC_S_FMT, &mut f, "VIDIOC_S_FMT").map_err(|e| unavailable(format!("{}: S_FMT {width}x{height} {format} failed: {e:#}", self.path.display())))?;
        Ok(f.pix)
    }

    fn request_buffers(&self, count: u32) -> Result<u32> {
        let mut r: RequestBuffers = zeroed();
        r.count = count;
        r.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        r.memory = V4L2_MEMORY_MMAP;
        do_ioctl(self.fd, VIDIOC_REQBUFS, &mut r, "VIDIOC_REQBUFS").map_err(|e| unavailable(format!("{}: REQBUFS failed: {e:#}", self.path.display())))?;
        if r.count < 2 {
            return Err(unavailable(format!("{}: driver granted only {} buffers", self.path.display(), r.count)));
        }
        Ok(r.count)
    }

    fn map_buffers(&mut self) -> Result<()> {
        // REQBUFS may grant fewer buffers than asked for; QUERYBUF tells us
        // where each one lives.
        let mut index = 0u32;
        loop {
            let mut b: Buffer = zeroed();
            b.index = index;
            b.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            b.memory = V4L2_MEMORY_MMAP;
            if unsafe { ioctl(self.fd, VIDIOC_QUERYBUF, (&mut b as *mut Buffer).cast()) }.is_err() {
                break;
            }
            let len = b.length as usize;
            let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, self.fd, b.m_offset as libc::off_t) };
            if ptr == libc::MAP_FAILED {
                let err = std::io::Error::last_os_error();
                return Err(unavailable(format!("{}: mmap buffer {index}: {err}", self.path.display())));
            }
            self.buffers.push(Mapped { ptr, len });
            index += 1;
        }
        if self.buffers.len() < 2 {
            return Err(unavailable(format!("{}: only {} buffer(s) could be mapped", self.path.display(), self.buffers.len())));
        }
        Ok(())
    }

    fn queue(&self, index: u32) -> Result<()> {
        let mut b: Buffer = zeroed();
        b.index = index;
        b.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        b.memory = V4L2_MEMORY_MMAP;
        do_ioctl(self.fd, VIDIOC_QBUF, &mut b, "VIDIOC_QBUF")
    }

    /// `VIDIOC_DQBUF`. `Ok(None)` means "nothing ready yet" (`EAGAIN`), which
    /// a non-blocking fd can report even right after `poll`.
    fn dequeue(&self) -> Result<Option<Buffer>> {
        let mut b: Buffer = zeroed();
        b.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        b.memory = V4L2_MEMORY_MMAP;
        match unsafe { ioctl(self.fd, VIDIOC_DQBUF, (&mut b as *mut Buffer).cast()) } {
            Ok(()) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e).context("ioctl VIDIOC_DQBUF"),
        }
    }

    fn stream_on(&mut self) -> Result<()> {
        let mut t: i32 = V4L2_BUF_TYPE_VIDEO_CAPTURE as i32;
        do_ioctl(self.fd, VIDIOC_STREAMON, &mut t, "VIDIOC_STREAMON").map_err(|e| unavailable(format!("{}: STREAMON failed: {e:#}", self.path.display())))?;
        self.streaming = true;
        Ok(())
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn as_raw_fd(&self) -> libc::c_int {
        self.fd
    }

    /// The negotiated capture format.
    pub fn format(&self) -> PixelFormat {
        match self.decoder {
            FrameDecoder::Yuyv { .. } => PixelFormat::Yuyv,
            FrameDecoder::Mjpeg(_) => PixelFormat::Mjpeg,
        }
    }

    /// Number of RGBA bytes a frame needs.
    pub fn rgba_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    /// Waits up to `timeout_ms` for a frame and writes the **newest** one
    /// available as RGBA into `rgba`. Returns `false` on timeout, and on an
    /// MJPEG frame that could not be decoded.
    ///
    /// Frames that queued up behind the newest one are dropped without being
    /// converted: at 60 fps in and 30 fps out the overlay should show the
    /// current frame, not a growing backlog. That matters much more for MJPEG
    /// than it did for YUYV — decoding a frame that is then thrown away is the
    /// most expensive thing this loop could do — so the drain below requeues
    /// the stale buffers and only the survivor is ever handed to a decoder.
    /// The caller's `--fps` gate is the other half of the same guarantee: it
    /// decides whether to call this at all, so surplus frames are dropped
    /// before the decode, not after.
    pub fn grab_latest(&mut self, rgba: &mut [u8], timeout_ms: i32) -> Result<bool> {
        if !poll_readable(self.fd, timeout_ms)? {
            return Ok(false);
        }
        let Some(mut buf) = self.dequeue()? else { return Ok(false) };
        while poll_readable(self.fd, 0)? {
            match self.dequeue()? {
                Some(newer) => {
                    self.queue(buf.index)?;
                    buf = newer;
                }
                None => break,
            }
        }
        let index = buf.index as usize;
        let Some(mapped) = self.buffers.get(index) else {
            bail!("driver returned buffer index {index}, only {} are mapped", self.buffers.len());
        };
        // Copy the raw parts out first: the slice below must not borrow self,
        // because `queue` needs it back.
        let (ptr, cap) = (mapped.ptr.cast::<u8>(), mapped.len);
        // `bytesused`, never `length`: the mapping is sized for the worst case
        // and everything past the payload is the previous frame's leftovers.
        let Some(used) = payload_len(self.format(), buf.bytesused, cap) else {
            // A zero-length compressed frame. Nothing to show; give the buffer
            // back and let the caller try again.
            self.queue(buf.index)?;
            return Ok(false);
        };
        let src = unsafe { std::slice::from_raw_parts(ptr, used) };
        let (width, height) = (self.width, self.height);
        let converted = match &mut self.decoder {
            FrameDecoder::Yuyv { stride } => yuyv_to_rgba(src, width, height, *stride, rgba),
            FrameDecoder::Mjpeg(decoder) => decoder.decode_to_rgba(src, width, height, rgba),
        };
        self.queue(buf.index)?;
        match converted {
            Ok(()) => {
                self.decode_failures = 0;
                Ok(true)
            }
            // A YUYV conversion failure is a geometry bug and will not fix
            // itself, so it stays fatal. A JPEG that will not decode is
            // usually one damaged frame off the USB bus: skip it, and only
            // give up once they stop being the exception.
            Err(e) if matches!(self.decoder, FrameDecoder::Mjpeg(_)) => {
                self.decode_failures += 1;
                if self.decode_failures > MAX_CONSECUTIVE_DECODE_FAILURES {
                    return Err(e).with_context(|| format!("{} MJPEG frames in a row failed to decode", self.decode_failures));
                }
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        if self.streaming {
            let mut t: i32 = V4L2_BUF_TYPE_VIDEO_CAPTURE as i32;
            let _ = unsafe { ioctl(self.fd, VIDIOC_STREAMOFF, (&mut t as *mut i32).cast()) };
        }
        for b in self.buffers.drain(..) {
            unsafe { libc::munmap(b.ptr, b.len) };
        }
        unsafe { libc::close(self.fd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ioctl numbers encode the struct size, so these two assertions are
    /// one check: a layout that drifts from videodev2.h changes the request
    /// number and the kernel answers ENOTTY.
    #[test]
    fn struct_sizes_match_videodev2_h() {
        assert_eq!(std::mem::size_of::<Capability>(), 104);
        assert_eq!(std::mem::size_of::<Format>(), 208);
        assert_eq!(std::mem::size_of::<PixFormat>(), 48);
        assert_eq!(std::mem::size_of::<RequestBuffers>(), 20);
        assert_eq!(std::mem::size_of::<Buffer>(), 88);
        assert_eq!(std::mem::size_of::<FmtDesc>(), 64);
        // v4l2_format's union contains a pointer-bearing member.
        assert_eq!(std::mem::align_of::<Format>(), 8);
        // struct timeval forces 8-byte alignment on v4l2_buffer.
        assert_eq!(std::mem::align_of::<Buffer>(), 8);
    }

    #[test]
    fn field_offsets_match_videodev2_h() {
        macro_rules! off {
            ($t:ty, $f:ident) => {{
                let v: $t = zeroed();
                (std::ptr::addr_of!(v.$f) as usize) - (std::ptr::addr_of!(v) as usize)
            }};
        }
        assert_eq!(off!(Capability, card), 16);
        assert_eq!(off!(Capability, capabilities), 84);
        assert_eq!(off!(Capability, device_caps), 88);
        // v4l2_format.fmt
        assert_eq!(off!(Format, pix), 8);
        assert_eq!(off!(PixFormat, pixelformat), 8);
        assert_eq!(off!(PixFormat, bytesperline), 16);
        assert_eq!(off!(PixFormat, sizeimage), 20);
        assert_eq!(off!(RequestBuffers, memory), 8);
        assert_eq!(off!(Buffer, timestamp_sec), 24);
        assert_eq!(off!(Buffer, timecode), 40);
        assert_eq!(off!(Buffer, sequence), 56);
        assert_eq!(off!(Buffer, memory), 60);
        // v4l2_buffer.m
        assert_eq!(off!(Buffer, m_offset), 64);
        assert_eq!(off!(Buffer, length), 72);
        assert_eq!(off!(FmtDesc, description), 12);
        assert_eq!(off!(FmtDesc, pixelformat), 44);
    }

    #[test]
    fn ioctl_numbers_are_the_ioc_encodings() {
        assert_eq!(VIDIOC_QUERYCAP, ioc(IOC_READ, 0, std::mem::size_of::<Capability>() as u64));
        assert_eq!(VIDIOC_ENUM_FMT, ioc(IOC_READ | IOC_WRITE, 2, std::mem::size_of::<FmtDesc>() as u64));
        assert_eq!(VIDIOC_S_FMT, ioc(IOC_READ | IOC_WRITE, 5, std::mem::size_of::<Format>() as u64));
        assert_eq!(VIDIOC_REQBUFS, ioc(IOC_READ | IOC_WRITE, 8, std::mem::size_of::<RequestBuffers>() as u64));
        assert_eq!(VIDIOC_QUERYBUF, ioc(IOC_READ | IOC_WRITE, 9, std::mem::size_of::<Buffer>() as u64));
        assert_eq!(VIDIOC_QBUF, ioc(IOC_READ | IOC_WRITE, 15, std::mem::size_of::<Buffer>() as u64));
        assert_eq!(VIDIOC_DQBUF, ioc(IOC_READ | IOC_WRITE, 17, std::mem::size_of::<Buffer>() as u64));
        assert_eq!(VIDIOC_STREAMON, ioc(IOC_WRITE, 18, 4));
        assert_eq!(VIDIOC_STREAMOFF, ioc(IOC_WRITE, 19, 4));
        // Literal cross-check against the values printed by a C program that
        // included linux/videodev2.h on x86_64.
        assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
        assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
        assert_eq!(VIDIOC_DQBUF, 0xc058_5611);
    }

    #[test]
    fn fourcc_round_trip() {
        assert_eq!(V4L2_PIX_FMT_YUYV, 0x5659_5559);
        assert_eq!(fourcc(*b"MJPG"), 0x4750_4a4d);
        assert_eq!(V4L2_PIX_FMT_MJPEG, 0x4750_4a4d);
        assert_eq!(fourcc_name(V4L2_PIX_FMT_YUYV), "YUYV");
        assert_eq!(fourcc_name(V4L2_PIX_FMT_MJPEG), "MJPG");
        assert_eq!(fourcc_name(0), "0x00000000");
        assert_eq!(PixelFormat::Yuyv.fourcc(), V4L2_PIX_FMT_YUYV);
        assert_eq!(PixelFormat::Mjpeg.fourcc(), V4L2_PIX_FMT_MJPEG);
        assert_eq!(PixelFormat::Mjpeg.to_string(), "MJPG");
    }

    fn offered(codes: &[&[u8; 4]]) -> Vec<OfferedFormat> {
        codes.iter().map(|c| OfferedFormat { fourcc: fourcc(**c), description: fourcc_name(fourcc(**c)) }).collect()
    }

    #[test]
    fn yuyv_is_preferred_and_mjpeg_is_the_fallback() {
        // The common UVC webcam: both, YUYV first in the driver's list.
        assert_eq!(preferred_formats(&offered(&[b"YUYV", b"MJPG"])), vec![PixelFormat::Yuyv, PixelFormat::Mjpeg]);
        // Same device, opposite enumeration order: our preference wins, not
        // the driver's. YUYV costs no decode, so it is always first.
        assert_eq!(preferred_formats(&offered(&[b"MJPG", b"YUYV"])), vec![PixelFormat::Yuyv, PixelFormat::Mjpeg]);
        // An MJPEG-only camera is now usable instead of being an exit 4.
        assert_eq!(preferred_formats(&offered(&[b"MJPG"])), vec![PixelFormat::Mjpeg]);
        assert_eq!(preferred_formats(&offered(&[b"YUYV"])), vec![PixelFormat::Yuyv]);
        // Noise around the two we know does not change the answer.
        assert_eq!(preferred_formats(&offered(&[b"NV12", b"MJPG", b"H264", b"YUYV", b"RGB3"])), vec![PixelFormat::Yuyv, PixelFormat::Mjpeg]);
    }

    #[test]
    fn a_device_with_neither_format_is_rejected() {
        // Still exit 4: no inter-frame decoder here.
        assert!(preferred_formats(&offered(&[b"H264"])).is_empty());
        assert!(preferred_formats(&offered(&[b"H264", b"NV12", b"YU12"])).is_empty());
        // But a driver that reports no formats at all is not evidence of
        // anything, so both are still worth an S_FMT.
        assert_eq!(preferred_formats(&[]), vec![PixelFormat::Yuyv, PixelFormat::Mjpeg]);
    }

    #[test]
    fn payload_length_comes_from_bytesused_not_length() {
        // The MJPEG case that matters: a 1280x720 buffer sized for the worst
        // case, holding a 40 KiB frame. Handing the decoder all 1.8 MB feeds
        // it the tail of the previous frame.
        assert_eq!(payload_len(PixelFormat::Mjpeg, 40_000, 1_843_200), Some(40_000));
        assert_eq!(payload_len(PixelFormat::Yuyv, 921_600, 1_843_200), Some(921_600));
        // A driver that lies high is clamped to the mapping: a slice past the
        // end of an mmap is a segfault, not a short read.
        assert_eq!(payload_len(PixelFormat::Mjpeg, u32::MAX, 4096), Some(4096));
        assert_eq!(payload_len(PixelFormat::Yuyv, 5000, 4096), Some(4096));
        // bytesused == 0: nothing to decode for a compressed frame, but a full
        // buffer for an uncompressed one (some drivers never set the field).
        assert_eq!(payload_len(PixelFormat::Mjpeg, 0, 1_843_200), None);
        assert_eq!(payload_len(PixelFormat::Yuyv, 0, 921_600), Some(921_600));
    }

    #[test]
    fn node_caps_prefers_device_caps() {
        let mut cap: Capability = zeroed();
        // A metadata node on a camera that also has a capture node: the
        // union says "capture", device_caps says otherwise.
        cap.capabilities = V4L2_CAP_DEVICE_CAPS | V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING;
        cap.device_caps = V4L2_CAP_STREAMING;
        assert_eq!(node_caps(&cap) & V4L2_CAP_VIDEO_CAPTURE, 0);
        // An old driver without DEVICE_CAPS: fall back to capabilities.
        cap.capabilities = V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING;
        cap.device_caps = 0;
        assert_ne!(node_caps(&cap) & V4L2_CAP_VIDEO_CAPTURE, 0);
    }

    #[test]
    fn video_nodes_sort_numerically_and_reject_non_nodes() {
        let names = ["video10", "null", "video1", "video", "video2x", "video0", "videoX", "v4l-subdev0"];
        let got = sorted_video_nodes(&names);
        assert_eq!(got, vec![PathBuf::from("/dev/video0"), PathBuf::from("/dev/video1"), PathBuf::from("/dev/video10")]);
    }

    #[test]
    fn cstr_field_stops_at_nul() {
        assert_eq!(cstr_field(b"Integrated Camera\0\0\0"), "Integrated Camera");
        assert_eq!(cstr_field(b"nonul"), "nonul");
    }

    fn near(a: u8, b: u8) -> bool {
        (a as i32 - b as i32).abs() <= 2
    }

    #[test]
    fn yuyv_white_and_black() {
        // Two pixels, Y=235 (limited-range white), neutral chroma.
        let white = [235u8, 128, 235, 128];
        let mut rgba = [0u8; 8];
        yuyv_to_rgba(&white, 2, 1, 4, &mut rgba).unwrap();
        for px in rgba.chunks_exact(4) {
            assert!(near(px[0], 255) && near(px[1], 255) && near(px[2], 255), "white -> {px:?}");
            assert_eq!(px[3], 255);
        }

        let black = [16u8, 128, 16, 128];
        yuyv_to_rgba(&black, 2, 1, 4, &mut rgba).unwrap();
        for px in rgba.chunks_exact(4) {
            assert!(near(px[0], 0) && near(px[1], 0) && near(px[2], 0), "black -> {px:?}");
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn yuyv_mid_grey_and_primaries() {
        // Mid grey: Y=126 sits in the middle of 16..235 -> ~128.
        let mut rgba = [0u8; 8];
        yuyv_to_rgba(&[126, 128, 126, 128], 2, 1, 4, &mut rgba).unwrap();
        assert!(near(rgba[0], 128) && near(rgba[1], 128) && near(rgba[2], 128), "grey -> {:?}", &rgba[..4]);

        // BT.601 limited-range red (Y=81, Cb=90, Cr=240) -> (255, 0, 0).
        yuyv_to_rgba(&[81, 90, 81, 240], 2, 1, 4, &mut rgba).unwrap();
        assert!(near(rgba[0], 255) && near(rgba[1], 0) && near(rgba[2], 0), "red -> {:?}", &rgba[..4]);

        // BT.601 limited-range blue (Y=41, Cb=240, Cr=110) -> (0, 0, 255).
        yuyv_to_rgba(&[41, 240, 41, 110], 2, 1, 4, &mut rgba).unwrap();
        assert!(near(rgba[0], 0) && near(rgba[1], 0) && near(rgba[2], 255), "blue -> {:?}", &rgba[..4]);
    }

    #[test]
    fn yuyv_honours_stride_padding() {
        // 2x2 with a 6-byte stride: the two padding bytes must be skipped.
        let src = [235u8, 128, 235, 128, 0xff, 0xff, 16, 128, 16, 128, 0xff, 0xff];
        let mut rgba = [0u8; 16];
        yuyv_to_rgba(&src, 2, 2, 6, &mut rgba).unwrap();
        assert!(near(rgba[0], 255), "row 0 -> {:?}", &rgba[..4]);
        assert!(near(rgba[8], 0), "row 1 -> {:?}", &rgba[8..12]);
    }

    #[test]
    fn yuyv_rejects_bad_geometry() {
        let mut rgba = [0u8; 16];
        // odd width
        assert!(yuyv_to_rgba(&[0; 8], 3, 1, 6, &mut rgba).is_err());
        // stride below the line length
        assert!(yuyv_to_rgba(&[0; 8], 2, 2, 3, &mut rgba).is_err());
        // source too short
        assert!(yuyv_to_rgba(&[0; 4], 2, 2, 4, &mut rgba).is_err());
        // destination of the wrong size
        let mut small = [0u8; 4];
        assert!(yuyv_to_rgba(&[0; 8], 2, 1, 4, &mut small).is_err());
    }
}
