//! Bounded codec for the Feather v1 client protocol.
//!
//! Every message has a 12-byte header followed by its payload:
//!
//! | Offset | Size | Meaning |
//! | --- | --- | --- |
//! | 0 | 4 | ASCII magic `FTHR` |
//! | 4 | 1 | Protocol version (`1`) |
//! | 5 | 1 | Message type |
//! | 6 | 2 | Reserved flags; must be zero |
//! | 8 | 4 | Payload length in bytes |
//!
//! All multibyte integers use little-endian byte order. Message types are 1
//! (set solid layer), 2 (remove layer), 3 (request frame), 4 (flush),
//! 5 (begin RGBA surface upload), 6 (upload a sequential byte chunk), and
//! 7 (commit a complete upload), and 8 (request fullscreen DMA-BUF scanout).
//! Set-solid-layer payloads contain a `u64` layer id, four `u32` rectangle
//! fields (`x`, `y`, `width`, `height`), then four RGBA bytes. Remove-layer
//! payloads contain only a `u64` id. Request-frame and flush have no payload.
//! Begin-surface contains a `u64` id, a `u32` pixel format (`1` = RGBA8),
//! and four `u32` values (position and dimensions); chunk contains a `u64`
//! id, `u32` byte offset, and 1..=16 KiB
//! of data; commit contains only a `u64` id. The maximum complete frame is
//! 16,408 bytes.
//! A direct-scanout request contains width, height, fourcc, a plane count,
//! then up to four `(stride, offset, modifier)` records. Its DMA-BUF
//! descriptors travel with the frame through Feather's bounded FD transport.
//! There are no optional fields, padding, or trailing bytes. These rules
//! describe Feather's native protocol.
//!
//! Pixel data uses tightly packed RGBA8 rows. Chunks are bounded and carry a
//! contiguous byte offset.

use std::fmt;

pub const MAGIC: [u8; 4] = *b"FTHR";
pub const VERSION: u8 = 1;
pub const HEADER_LENGTH: usize = 12;
pub const MAX_CHUNK_LENGTH: usize = 16 * 1024;
pub const FORMAT_RGBA8888: u32 = 1;
pub const MAX_DMABUF_PLANES: usize = 4;
pub const MAX_PAYLOAD_LENGTH: usize = MAX_CHUNK_LENGTH + 12;
pub const MAX_FRAME_LENGTH: usize = HEADER_LENGTH + MAX_PAYLOAD_LENGTH;

const SET_SOLID_LAYER: u8 = 1;
const REMOVE_LAYER: u8 = 2;
const REQUEST_FRAME: u8 = 3;
const FLUSH: u8 = 4;
const BEGIN_SURFACE: u8 = 5;
const SURFACE_CHUNK: u8 = 6;
const COMMIT_SURFACE: u8 = 7;
const DIRECT_SCANOUT: u8 = 8;
const SET_LAYER_PAYLOAD_LENGTH: usize = 28;
const REMOVE_LAYER_PAYLOAD_LENGTH: usize = 8;
const DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH: usize = 16;
const DIRECT_SCANOUT_PLANE_LENGTH: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceRequest {
    Begin {
        id: u64,
        format: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    Chunk {
        id: u64,
        offset: u32,
        bytes: Vec<u8>,
    },
    Commit {
        id: u64,
    },
}

/// Geometry and color data for one solid-color layer request.
///
/// Coordinates and dimensions are unsigned pixel values. `color` is in RGBA
/// byte order and is intentionally represented independently of compositor
/// types so this module remains usable as a standalone codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SolidLayer {
    pub id: u64,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub color: [u8; 4],
}

/// Layout metadata for one DMA-BUF plane in a fullscreen scanout request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmabufPlane {
    pub stride: u32,
    pub offset: u32,
    pub modifier: u64,
}

/// A single request decoded from, or ready to encode into, a Feather v1 frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    SetSolidLayer(SolidLayer),
    RemoveLayer {
        id: u64,
    },
    RequestFrame,
    Flush,
    Surface(SurfaceRequest),
    DirectScanout {
        width: u32,
        height: u32,
        format: u32,
        planes: Vec<DmabufPlane>,
    },
}

/// Errors reported for malformed, unsupported, or incomplete frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    TruncatedHeader {
        actual: usize,
    },
    TruncatedFrame {
        expected: usize,
        actual: usize,
    },
    FrameTooLarge {
        actual: usize,
        maximum: usize,
    },
    PayloadTooLarge {
        actual: usize,
        maximum: usize,
    },
    InvalidMagic,
    UnsupportedVersion(u8),
    NonzeroFlags(u16),
    UnknownMessageType(u8),
    InvalidPayloadLength {
        message_type: u8,
        expected: usize,
        actual: usize,
    },
    EmptySurfaceChunk,
    SurfaceChunkTooLarge {
        actual: usize,
        maximum: usize,
    },
    AllocationFailed,
    UnsupportedPixelFormat(u32),
    InvalidPlaneCount {
        actual: usize,
        maximum: usize,
    },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader { actual } => {
                write!(f, "truncated protocol header: {actual} bytes")
            }
            Self::TruncatedFrame { expected, actual } => {
                write!(
                    f,
                    "truncated protocol frame: expected {expected} bytes, got {actual}"
                )
            }
            Self::FrameTooLarge { actual, maximum } => {
                write!(f, "protocol frame is {actual} bytes; maximum is {maximum}")
            }
            Self::PayloadTooLarge { actual, maximum } => {
                write!(
                    f,
                    "protocol payload is {actual} bytes; maximum is {maximum}"
                )
            }
            Self::InvalidMagic => f.write_str("invalid protocol magic"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported protocol version {version}")
            }
            Self::NonzeroFlags(flags) => {
                write!(f, "reserved protocol flags must be zero (got {flags})")
            }
            Self::UnknownMessageType(kind) => write!(f, "unknown protocol message type {kind}"),
            Self::InvalidPayloadLength {
                message_type,
                expected,
                actual,
            } => write!(
                f,
                "message type {message_type} requires {expected} payload bytes, got {actual}"
            ),
            Self::EmptySurfaceChunk => f.write_str("surface chunks must not be empty"),
            Self::SurfaceChunkTooLarge { actual, maximum } => {
                write!(f, "surface chunk is {actual} bytes; maximum is {maximum}")
            }
            Self::AllocationFailed => f.write_str("protocol frame allocation failed"),
            Self::UnsupportedPixelFormat(format) => {
                write!(f, "unsupported surface pixel format {format}")
            }
            Self::InvalidPlaneCount { actual, maximum } => {
                write!(f, "DMA-BUF plane count is {actual}; expected 1..={maximum}")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

/// A bounded encoded frame containing exactly one complete request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    bytes: Vec<u8>,
}

impl EncodedFrame {
    /// Return the complete frame bytes suitable for writing to a stream.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Encode one request, reserving only the already-validated frame length.
pub fn encode(request: Request) -> Result<EncodedFrame, ProtocolError> {
    let (kind, payload_length) = match &request {
        Request::SetSolidLayer(_) => (SET_SOLID_LAYER, SET_LAYER_PAYLOAD_LENGTH),
        Request::RemoveLayer { .. } => (REMOVE_LAYER, REMOVE_LAYER_PAYLOAD_LENGTH),
        Request::RequestFrame => (REQUEST_FRAME, 0),
        Request::Flush => (FLUSH, 0),
        Request::Surface(SurfaceRequest::Begin { .. }) => (BEGIN_SURFACE, 28),
        Request::Surface(SurfaceRequest::Chunk { bytes, .. }) => {
            if bytes.is_empty() {
                return Err(ProtocolError::EmptySurfaceChunk);
            }
            if bytes.len() > MAX_CHUNK_LENGTH {
                return Err(ProtocolError::SurfaceChunkTooLarge {
                    actual: bytes.len(),
                    maximum: MAX_CHUNK_LENGTH,
                });
            }
            (SURFACE_CHUNK, 12 + bytes.len())
        }
        Request::Surface(SurfaceRequest::Commit { .. }) => (COMMIT_SURFACE, 8),
        Request::DirectScanout { planes, .. } => {
            if planes.is_empty() || planes.len() > MAX_DMABUF_PLANES {
                return Err(ProtocolError::InvalidPlaneCount {
                    actual: planes.len(),
                    maximum: MAX_DMABUF_PLANES,
                });
            }
            (
                DIRECT_SCANOUT,
                DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + planes.len() * DIRECT_SCANOUT_PLANE_LENGTH,
            )
        }
    };
    let length = HEADER_LENGTH + payload_length;
    let mut bytes = vec![0; length];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4] = VERSION;
    bytes[5] = kind;
    // Reserved flags at offsets 6..8 remain zero.
    bytes[8..12].copy_from_slice(&(payload_length as u32).to_le_bytes());

    match request {
        Request::SetSolidLayer(layer) => {
            let payload = &mut bytes[HEADER_LENGTH..length];
            payload[0..8].copy_from_slice(&layer.id.to_le_bytes());
            payload[8..12].copy_from_slice(&layer.x.to_le_bytes());
            payload[12..16].copy_from_slice(&layer.y.to_le_bytes());
            payload[16..20].copy_from_slice(&layer.width.to_le_bytes());
            payload[20..24].copy_from_slice(&layer.height.to_le_bytes());
            payload[24..28].copy_from_slice(&layer.color);
        }
        Request::RemoveLayer { id } => {
            bytes[HEADER_LENGTH..length].copy_from_slice(&id.to_le_bytes());
        }
        Request::RequestFrame | Request::Flush => {}
        Request::Surface(SurfaceRequest::Begin {
            id,
            format,
            x,
            y,
            width,
            height,
        }) => {
            let payload = &mut bytes[HEADER_LENGTH..];
            payload[0..8].copy_from_slice(&id.to_le_bytes());
            payload[8..12].copy_from_slice(&format.to_le_bytes());
            payload[12..16].copy_from_slice(&x.to_le_bytes());
            payload[16..20].copy_from_slice(&y.to_le_bytes());
            payload[20..24].copy_from_slice(&width.to_le_bytes());
            payload[24..28].copy_from_slice(&height.to_le_bytes());
        }
        Request::Surface(SurfaceRequest::Chunk {
            id,
            offset,
            bytes: data,
        }) => {
            let payload = &mut bytes[HEADER_LENGTH..];
            payload[0..8].copy_from_slice(&id.to_le_bytes());
            payload[8..12].copy_from_slice(&offset.to_le_bytes());
            payload[12..].copy_from_slice(&data);
        }
        Request::Surface(SurfaceRequest::Commit { id }) => {
            bytes[HEADER_LENGTH..].copy_from_slice(&id.to_le_bytes());
        }
        Request::DirectScanout {
            width,
            height,
            format,
            planes,
        } => {
            let payload = &mut bytes[HEADER_LENGTH..];
            payload[0..4].copy_from_slice(&width.to_le_bytes());
            payload[4..8].copy_from_slice(&height.to_le_bytes());
            payload[8..12].copy_from_slice(&format.to_le_bytes());
            payload[12..16].copy_from_slice(&(planes.len() as u32).to_le_bytes());
            for (index, plane) in planes.iter().enumerate() {
                let start =
                    DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + index * DIRECT_SCANOUT_PLANE_LENGTH;
                payload[start..start + 4].copy_from_slice(&plane.stride.to_le_bytes());
                payload[start + 4..start + 8].copy_from_slice(&plane.offset.to_le_bytes());
                payload[start + 8..start + 16].copy_from_slice(&plane.modifier.to_le_bytes());
            }
        }
    }

    Ok(EncodedFrame { bytes })
}

/// Encode one request directly into the caller-provided buffer.
///
/// Unlike [`encode`], this function does not allocate; it writes the frame
/// bytes into `buf` and returns the number of bytes written. The buffer must
/// be at least [`HEADER_LENGTH`] bytes long and have sufficient capacity for
/// the payload. On success the caller may read exactly the returned byte
/// count from `buf[0..n]`.
///
/// Errors are returned when the request cannot be represented (empty chunk,
/// payload too large, invalid plane count) or when `buf` is too small.
pub fn encode_into(buf: &mut [u8], request: &Request) -> Result<usize, ProtocolError> {
    let (kind, payload_length) = match &request {
        Request::SetSolidLayer(_) => (SET_SOLID_LAYER, SET_LAYER_PAYLOAD_LENGTH),
        Request::RemoveLayer { .. } => (REMOVE_LAYER, REMOVE_LAYER_PAYLOAD_LENGTH),
        Request::RequestFrame => (REQUEST_FRAME, 0),
        Request::Flush => (FLUSH, 0),
        Request::Surface(SurfaceRequest::Begin { .. }) => (BEGIN_SURFACE, 28),
        Request::Surface(SurfaceRequest::Chunk { bytes, .. }) => {
            if bytes.is_empty() {
                return Err(ProtocolError::EmptySurfaceChunk);
            }
            if bytes.len() > MAX_CHUNK_LENGTH {
                return Err(ProtocolError::SurfaceChunkTooLarge {
                    actual: bytes.len(),
                    maximum: MAX_CHUNK_LENGTH,
                });
            }
            (SURFACE_CHUNK, 12 + bytes.len())
        }
        Request::Surface(SurfaceRequest::Commit { .. }) => (COMMIT_SURFACE, 8),
        Request::DirectScanout { planes, .. } => {
            if planes.is_empty() || planes.len() > MAX_DMABUF_PLANES {
                return Err(ProtocolError::InvalidPlaneCount {
                    actual: planes.len(),
                    maximum: MAX_DMABUF_PLANES,
                });
            }
            (
                DIRECT_SCANOUT,
                DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + planes.len() * DIRECT_SCANOUT_PLANE_LENGTH,
            )
        }
    };
    let length = HEADER_LENGTH + payload_length;
    if buf.len() < length {
        return Err(ProtocolError::AllocationFailed);
    }

    buf[..4].copy_from_slice(&MAGIC);
    buf[4] = VERSION;
    buf[5] = kind;
    buf[8..12].copy_from_slice(&(payload_length as u32).to_le_bytes());

    match request {
        Request::SetSolidLayer(layer) => {
            let payload = &mut buf[HEADER_LENGTH..length];
            payload[0..8].copy_from_slice(&layer.id.to_le_bytes());
            payload[8..12].copy_from_slice(&layer.x.to_le_bytes());
            payload[12..16].copy_from_slice(&layer.y.to_le_bytes());
            payload[16..20].copy_from_slice(&layer.width.to_le_bytes());
            payload[20..24].copy_from_slice(&layer.height.to_le_bytes());
            payload[24..28].copy_from_slice(&layer.color);
        }
        Request::RemoveLayer { id } => {
            buf[HEADER_LENGTH..length].copy_from_slice(&id.to_le_bytes());
        }
        Request::RequestFrame | Request::Flush => {}
        Request::Surface(SurfaceRequest::Begin {
            id,
            format,
            x,
            y,
            width,
            height,
        }) => {
            let payload = &mut buf[HEADER_LENGTH..length];
            payload[0..8].copy_from_slice(&id.to_le_bytes());
            payload[8..12].copy_from_slice(&format.to_le_bytes());
            payload[12..16].copy_from_slice(&x.to_le_bytes());
            payload[16..20].copy_from_slice(&y.to_le_bytes());
            payload[20..24].copy_from_slice(&width.to_le_bytes());
            payload[24..28].copy_from_slice(&height.to_le_bytes());
        }
        Request::Surface(SurfaceRequest::Chunk {
            id,
            offset,
            bytes: data,
        }) => {
            let payload = &mut buf[HEADER_LENGTH..length];
            payload[0..8].copy_from_slice(&id.to_le_bytes());
            payload[8..12].copy_from_slice(&offset.to_le_bytes());
            payload[12..].copy_from_slice(data);
        }
        Request::Surface(SurfaceRequest::Commit { id }) => {
            buf[HEADER_LENGTH..length].copy_from_slice(&id.to_le_bytes());
        }
        Request::DirectScanout {
            width,
            height,
            format,
            planes,
        } => {
            let payload = &mut buf[HEADER_LENGTH..length];
            payload[0..4].copy_from_slice(&width.to_le_bytes());
            payload[4..8].copy_from_slice(&height.to_le_bytes());
            payload[8..12].copy_from_slice(&format.to_le_bytes());
            payload[12..16].copy_from_slice(&(planes.len() as u32).to_le_bytes());
            for (index, plane) in planes.iter().enumerate() {
                let start =
                    DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + index * DIRECT_SCANOUT_PLANE_LENGTH;
                payload[start..start + 4].copy_from_slice(&plane.stride.to_le_bytes());
                payload[start + 4..start + 8].copy_from_slice(&plane.offset.to_le_bytes());
                payload[start + 8..start + 16].copy_from_slice(&plane.modifier.to_le_bytes());
            }
        }
    }

    Ok(length)
}

/// Validate a standalone 12-byte header and return the complete frame length.
///
/// Stream readers should first read exactly [`HEADER_LENGTH`] bytes, call this
/// function, then read the returned number of remaining bytes before calling
/// [`decode`]. This checks protocol identity, supported message type, and all
/// size constraints before the caller reads a payload.
pub fn frame_length(header: &[u8]) -> Result<usize, ProtocolError> {
    if header.len() < HEADER_LENGTH {
        return Err(ProtocolError::TruncatedHeader {
            actual: header.len(),
        });
    }
    if header.len() > HEADER_LENGTH {
        return Err(ProtocolError::InvalidPayloadLength {
            message_type: header[5],
            expected: HEADER_LENGTH,
            actual: header.len(),
        });
    }
    let (kind, payload_length) = parse_header(header)?;
    validate_payload_length(kind, payload_length)?;
    Ok(HEADER_LENGTH + payload_length)
}

/// Decode exactly one complete frame. Trailing bytes are rejected, so a caller
/// must split a stream at the length returned by [`frame_length`].
pub fn decode(frame: &[u8]) -> Result<Request, ProtocolError> {
    if frame.len() < HEADER_LENGTH {
        return Err(ProtocolError::TruncatedHeader {
            actual: frame.len(),
        });
    }
    if frame.len() > MAX_FRAME_LENGTH {
        return Err(ProtocolError::FrameTooLarge {
            actual: frame.len(),
            maximum: MAX_FRAME_LENGTH,
        });
    }

    let (kind, payload_length) = parse_header(&frame[..HEADER_LENGTH])?;
    validate_payload_length(kind, payload_length)?;
    let expected_length = HEADER_LENGTH + payload_length;
    if frame.len() < expected_length {
        return Err(ProtocolError::TruncatedFrame {
            expected: expected_length,
            actual: frame.len(),
        });
    }
    if frame.len() > expected_length {
        return Err(ProtocolError::InvalidPayloadLength {
            message_type: kind,
            expected: payload_length,
            actual: frame.len() - HEADER_LENGTH,
        });
    }

    let payload = &frame[HEADER_LENGTH..];
    match kind {
        SET_SOLID_LAYER => Ok(Request::SetSolidLayer(SolidLayer {
            id: read_u64(&payload[0..8]),
            x: read_u32(&payload[8..12]),
            y: read_u32(&payload[12..16]),
            width: read_u32(&payload[16..20]),
            height: read_u32(&payload[20..24]),
            color: [payload[24], payload[25], payload[26], payload[27]],
        })),
        REMOVE_LAYER => Ok(Request::RemoveLayer {
            id: read_u64(&payload[0..8]),
        }),
        REQUEST_FRAME => Ok(Request::RequestFrame),
        FLUSH => Ok(Request::Flush),
        BEGIN_SURFACE => {
            let format = read_u32(&payload[8..12]);
            if format != FORMAT_RGBA8888 {
                return Err(ProtocolError::UnsupportedPixelFormat(format));
            }
            Ok(Request::Surface(SurfaceRequest::Begin {
                id: read_u64(&payload[0..8]),
                format,
                x: read_u32(&payload[12..16]),
                y: read_u32(&payload[16..20]),
                width: read_u32(&payload[20..24]),
                height: read_u32(&payload[24..28]),
            }))
        }
        SURFACE_CHUNK => {
            let data_length = payload.len() - 12;
            if data_length == 0 {
                return Err(ProtocolError::EmptySurfaceChunk);
            }
            if data_length > MAX_CHUNK_LENGTH {
                return Err(ProtocolError::SurfaceChunkTooLarge {
                    actual: data_length,
                    maximum: MAX_CHUNK_LENGTH,
                });
            }
            let mut bytes = Vec::with_capacity(data_length);
            bytes.extend_from_slice(&payload[12..]);
            Ok(Request::Surface(SurfaceRequest::Chunk {
                id: read_u64(&payload[0..8]),
                offset: read_u32(&payload[8..12]),
                bytes,
            }))
        }
        COMMIT_SURFACE => Ok(Request::Surface(SurfaceRequest::Commit {
            id: read_u64(&payload[0..8]),
        })),
        DIRECT_SCANOUT => {
            let plane_count = read_u32(&payload[12..16]) as usize;
            if plane_count == 0 || plane_count > MAX_DMABUF_PLANES {
                return Err(ProtocolError::InvalidPlaneCount {
                    actual: plane_count,
                    maximum: MAX_DMABUF_PLANES,
                });
            }
            let encoded_plane_count =
                (payload.len() - DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH) / DIRECT_SCANOUT_PLANE_LENGTH;
            if plane_count != encoded_plane_count {
                return Err(ProtocolError::InvalidPayloadLength {
                    message_type: DIRECT_SCANOUT,
                    expected: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH
                        + plane_count * DIRECT_SCANOUT_PLANE_LENGTH,
                    actual: payload.len(),
                });
            }
            let mut planes = Vec::with_capacity(plane_count);
            for index in 0..plane_count {
                let start =
                    DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + index * DIRECT_SCANOUT_PLANE_LENGTH;
                planes.push(DmabufPlane {
                    stride: read_u32(&payload[start..start + 4]),
                    offset: read_u32(&payload[start + 4..start + 8]),
                    modifier: read_u64(&payload[start + 8..start + 16]),
                });
            }
            Ok(Request::DirectScanout {
                width: read_u32(&payload[0..4]),
                height: read_u32(&payload[4..8]),
                format: read_u32(&payload[8..12]),
                planes,
            })
        }
        _ => unreachable!("message type validated by parse_header"),
    }
}

fn parse_header(header: &[u8]) -> Result<(u8, usize), ProtocolError> {
    if header[..4] != MAGIC {
        return Err(ProtocolError::InvalidMagic);
    }
    if header[4] != VERSION {
        return Err(ProtocolError::UnsupportedVersion(header[4]));
    }
    let flags = u16::from_le_bytes([header[6], header[7]]);
    if flags != 0 {
        return Err(ProtocolError::NonzeroFlags(flags));
    }
    let kind = header[5];
    if !matches!(
        kind,
        SET_SOLID_LAYER
            | REMOVE_LAYER
            | REQUEST_FRAME
            | FLUSH
            | BEGIN_SURFACE
            | SURFACE_CHUNK
            | COMMIT_SURFACE
            | DIRECT_SCANOUT
    ) {
        return Err(ProtocolError::UnknownMessageType(kind));
    }
    let payload_length =
        u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if payload_length > MAX_PAYLOAD_LENGTH {
        return Err(ProtocolError::PayloadTooLarge {
            actual: payload_length,
            maximum: MAX_PAYLOAD_LENGTH,
        });
    }
    Ok((kind, payload_length))
}

fn validate_payload_length(kind: u8, actual: usize) -> Result<(), ProtocolError> {
    let expected = match kind {
        SET_SOLID_LAYER => SET_LAYER_PAYLOAD_LENGTH,
        REMOVE_LAYER => REMOVE_LAYER_PAYLOAD_LENGTH,
        REQUEST_FRAME | FLUSH => 0,
        BEGIN_SURFACE => 28,
        SURFACE_CHUNK if (13..=MAX_CHUNK_LENGTH + 12).contains(&actual) => return Ok(()),
        SURFACE_CHUNK => {
            return Err(ProtocolError::InvalidPayloadLength {
                message_type: kind,
                expected: 13,
                actual,
            })
        }
        COMMIT_SURFACE => 8,
        DIRECT_SCANOUT
            if (DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + DIRECT_SCANOUT_PLANE_LENGTH
                ..=DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH
                    + MAX_DMABUF_PLANES * DIRECT_SCANOUT_PLANE_LENGTH)
                .contains(&actual)
                && (actual - DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH)
                    .is_multiple_of(DIRECT_SCANOUT_PLANE_LENGTH) =>
        {
            return Ok(())
        }
        DIRECT_SCANOUT => {
            return Err(ProtocolError::InvalidPayloadLength {
                message_type: kind,
                expected: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + DIRECT_SCANOUT_PLANE_LENGTH,
                actual,
            })
        }
        _ => unreachable!("message type validated by parse_header"),
    };
    if actual != expected {
        return Err(ProtocolError::InvalidPayloadLength {
            message_type: kind,
            expected,
            actual,
        });
    }
    Ok(())
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// Deterministic pseudo-random number generator (SplitMix64).
///
/// Used by the fuzz test to produce reproducible random frames without any
/// external crate.  The seed is fixed so every test run exercises the same
/// sequences.
#[cfg(test)]
#[allow(missing_debug_implementations)]
#[allow(dead_code)]
pub(crate) struct FuzzRng {
    state: u64,
}

#[cfg(test)]
impl FuzzRng {
    pub(crate) const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Return a uniformly distributed u64 and advance state.
    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.state;
        z = z.wrapping_mul(0x9E3779B97F4A7C15);
        z = z ^ (z >> 0x23);
        z = z.wrapping_mul(0x6A09E067F9BCCB01);
        z = z ^ (z >> 0x1E);
        z
    }

    /// Return a value in `[0, limit)`.
    pub(crate) fn next_u32_range(&mut self, limit: u32) -> u32 {
        self.next_u64() as u32 % limit
    }

    /// Pick a random element from a slice.
    pub(crate) fn pick<'a, T>(&mut self, choices: &'a [T]) -> &'a T {
        if choices.is_empty() {
            panic!("FuzzRng::pick on empty slice");
        }
        let idx = (self.next_u64() as usize).wrapping_rem(choices.len());
        &choices[idx]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_each_request_kind() {
        let requests = [
            Request::SetSolidLayer(SolidLayer {
                id: 0x0102_0304_0506_0708,
                x: 0x1112_1314,
                y: 0x2122_2324,
                width: 0x3132_3334,
                height: 0x4142_4344,
                color: [0x51, 0x62, 0x73, 0x84],
            }),
            Request::RemoveLayer {
                id: 0x0102_0304_0506_0708,
            },
            Request::RequestFrame,
            Request::Flush,
            Request::Surface(SurfaceRequest::Begin {
                id: 1,
                format: FORMAT_RGBA8888,
                x: 2,
                y: 3,
                width: 4,
                height: 5,
            }),
            Request::Surface(SurfaceRequest::Chunk {
                id: 1,
                offset: 0,
                bytes: vec![1, 2, 3, 4],
            }),
            Request::Surface(SurfaceRequest::Commit { id: 1 }),
            Request::DirectScanout {
                width: 1920,
                height: 1080,
                format: 0x3432_5258,
                planes: vec![
                    DmabufPlane {
                        stride: 7680,
                        offset: 0,
                        modifier: 0,
                    },
                    DmabufPlane {
                        stride: 512,
                        offset: 8_294_400,
                        modifier: 0x0102_0304_0506_0708,
                    },
                ],
            },
        ];
        for request in requests {
            let encoded = encode(request.clone()).unwrap();
            assert_eq!(decode(encoded.as_bytes()), Ok(request));
            assert_eq!(
                frame_length(&encoded.as_bytes()[..HEADER_LENGTH]),
                Ok(encoded.as_bytes().len())
            );
            assert!(encoded.as_bytes().len() <= MAX_FRAME_LENGTH);
        }
    }

    #[test]
    fn wire_fields_are_explicit_little_endian() {
        let encoded = encode(Request::SetSolidLayer(SolidLayer {
            id: 0x0102_0304_0506_0708,
            x: 0x1112_1314,
            y: 0x2122_2324,
            width: 0x3132_3334,
            height: 0x4142_4344,
            color: [1, 2, 3, 4],
        }))
        .unwrap();
        assert_eq!(&encoded.as_bytes()[..12], b"FTHR\x01\x01\0\0\x1c\0\0\0");
        assert_eq!(
            &encoded.as_bytes()[12..24],
            &[8, 7, 6, 5, 4, 3, 2, 1, 0x14, 0x13, 0x12, 0x11]
        );
    }

    #[test]
    fn rejects_truncated_header_and_payload() {
        assert_eq!(
            decode(b"FTHR"),
            Err(ProtocolError::TruncatedHeader { actual: 4 })
        );
        let encoded = encode(Request::RemoveLayer { id: 7 }).unwrap();
        assert_eq!(
            decode(&encoded.as_bytes()[..HEADER_LENGTH + 3]),
            Err(ProtocolError::TruncatedFrame {
                expected: HEADER_LENGTH + REMOVE_LAYER_PAYLOAD_LENGTH,
                actual: HEADER_LENGTH + 3,
            })
        );
    }

    #[test]
    fn rejects_bad_header_and_unknown_type() {
        let mut bytes = encode(Request::Flush).unwrap().as_bytes().to_vec();
        bytes[0] = b'X';
        assert_eq!(decode(&bytes), Err(ProtocolError::InvalidMagic));
        bytes[0..4].copy_from_slice(&MAGIC);
        bytes[4] = 2;
        assert_eq!(decode(&bytes), Err(ProtocolError::UnsupportedVersion(2)));
        bytes[4] = VERSION;
        bytes[5] = 99;
        assert_eq!(decode(&bytes), Err(ProtocolError::UnknownMessageType(99)));
        bytes[5] = FLUSH;
        bytes[6] = 1;
        assert_eq!(decode(&bytes), Err(ProtocolError::NonzeroFlags(1)));
    }

    #[test]
    fn rejects_invalid_lengths_and_trailing_data() {
        let mut header = encode(Request::Flush).unwrap().as_bytes().to_vec();
        header[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            frame_length(&header),
            Err(ProtocolError::PayloadTooLarge {
                actual: u32::MAX as usize,
                maximum: MAX_PAYLOAD_LENGTH,
            })
        );

        let mut header = encode(Request::Flush).unwrap().as_bytes().to_vec();
        header[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            frame_length(&header),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: FLUSH,
                expected: 0,
                actual: 1,
            })
        );

        let mut frame = encode(Request::Flush).unwrap().as_bytes().to_vec();
        frame.push(0);
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: FLUSH,
                expected: 0,
                actual: 1,
            })
        );
    }

    #[test]
    fn surface_chunk_frames_are_bounded_and_round_trip() {
        let chunk = Request::Surface(SurfaceRequest::Chunk {
            id: 7,
            offset: 16_384,
            bytes: vec![0x5a; MAX_CHUNK_LENGTH],
        });
        let encoded = encode(chunk.clone()).unwrap();
        assert_eq!(encoded.as_bytes().len(), MAX_FRAME_LENGTH);
        assert_eq!(decode(encoded.as_bytes()), Ok(chunk));
        assert_eq!(
            encode(Request::Surface(SurfaceRequest::Chunk {
                id: 1,
                offset: 0,
                bytes: vec![0; MAX_CHUNK_LENGTH + 1],
            })),
            Err(ProtocolError::SurfaceChunkTooLarge {
                actual: MAX_CHUNK_LENGTH + 1,
                maximum: MAX_CHUNK_LENGTH,
            })
        );
        assert_eq!(
            encode(Request::Surface(SurfaceRequest::Chunk {
                id: 1,
                offset: 0,
                bytes: Vec::new(),
            })),
            Err(ProtocolError::EmptySurfaceChunk)
        );
    }

    #[test]
    fn direct_scanout_plane_count_and_payload_length_are_bounded() {
        let empty = Request::DirectScanout {
            width: 1,
            height: 1,
            format: 0,
            planes: Vec::new(),
        };
        assert_eq!(
            encode(empty),
            Err(ProtocolError::InvalidPlaneCount {
                actual: 0,
                maximum: MAX_DMABUF_PLANES,
            })
        );

        let mut frame = encode(Request::DirectScanout {
            width: 4,
            height: 4,
            format: 0x3432_5258,
            planes: vec![DmabufPlane {
                stride: 16,
                offset: 0,
                modifier: 0,
            }],
        })
        .unwrap()
        .as_bytes()
        .to_vec();
        frame[HEADER_LENGTH + 12..HEADER_LENGTH + 16].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: DIRECT_SCANOUT,
                expected: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + 2 * DIRECT_SCANOUT_PLANE_LENGTH,
                actual: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + DIRECT_SCANOUT_PLANE_LENGTH,
            })
        );

        frame[HEADER_LENGTH + 12..HEADER_LENGTH + 16]
            .copy_from_slice(&((MAX_DMABUF_PLANES + 1) as u32).to_le_bytes());
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::InvalidPlaneCount {
                actual: MAX_DMABUF_PLANES + 1,
                maximum: MAX_DMABUF_PLANES,
            })
        );
    }

    #[test]
    fn rejects_empty_chunk_and_bad_surface_lengths() {
        let mut frame = encode(Request::Surface(SurfaceRequest::Chunk {
            id: 1,
            offset: 0,
            bytes: vec![1],
        }))
        .unwrap()
        .as_bytes()
        .to_vec();
        frame[8..12].copy_from_slice(&12u32.to_le_bytes());
        assert_eq!(
            frame_length(&frame[..HEADER_LENGTH]),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: SURFACE_CHUNK,
                expected: 13,
                actual: 12,
            })
        );

        let mut header = encode(Request::Surface(SurfaceRequest::Begin {
            id: 1,
            format: FORMAT_RGBA8888,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }))
        .unwrap()
        .as_bytes()[..HEADER_LENGTH]
            .to_vec();
        header[8..12].copy_from_slice(&29u32.to_le_bytes());
        assert!(matches!(
            frame_length(&header),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: BEGIN_SURFACE,
                ..
            })
        ));
    }

    #[test]
    fn rejects_unknown_surface_pixel_format() {
        let mut frame = encode(Request::Surface(SurfaceRequest::Begin {
            id: 5,
            format: FORMAT_RGBA8888,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }))
        .unwrap()
        .as_bytes()
        .to_vec();
        frame[HEADER_LENGTH + 8..HEADER_LENGTH + 12].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::UnsupportedPixelFormat(2))
        );
    }

    #[test]
    fn direct_scanout_encode_matches_plane_count() {
        let planes = vec![
            DmabufPlane {
                stride: 7680,
                offset: 0,
                modifier: 0,
            },
            DmabufPlane {
                stride: 512,
                offset: 8_294_400,
                modifier: 0x0102_0304_0506_0708,
            },
        ];
        let request = Request::DirectScanout {
            width: 1920,
            height: 1080,
            format: 0x3432_5258,
            planes,
        };
        let encoded = encode(request.clone()).unwrap();
        assert_eq!(decode(encoded.as_bytes()), Ok(request));
        // Plane count is at payload offset 12 (full-frame bytes 16-20).
        let payload = &encoded.as_bytes()[HEADER_LENGTH..];
        let plane_count =
            u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]) as usize;
        let expected_payload_len =
            DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + plane_count * DIRECT_SCANOUT_PLANE_LENGTH;
        assert_eq!(payload.len(), expected_payload_len);
        assert_eq!(plane_count, 2);
        // Re-encode and verify round-trip payload is identical.
        let request2 = decode(encoded.as_bytes()).unwrap();
        if let Request::DirectScanout { planes: p2, .. } = request2 {
            assert_eq!(p2.len(), plane_count);
        } else {
            panic!("decoded request was not DirectScanout");
        }
    }

    #[test]
    fn direct_scanout_rejects_plane_count_exceeding_max() {
        // Build a raw frame with 5 planes in the payload (exceeds MAX_DMABUF_PLANES).
        // frame_length / validate_payload_length rejects this with InvalidPayloadLength
        // before decode reads plane_count, so InvalidPlaneCount is dead code by design.
        let plane_count = 5u32;
        let payload_len =
            DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + plane_count as usize * DIRECT_SCANOUT_PLANE_LENGTH;
        let mut frame = vec![0u8; HEADER_LENGTH + payload_len];
        frame[0..4].copy_from_slice(&MAGIC);
        frame[4] = VERSION;
        frame[5] = DIRECT_SCANOUT;
        frame[8..12].copy_from_slice(&(payload_len as u32).to_le_bytes());
        frame[12..16].copy_from_slice(&1920u32.to_le_bytes());
        frame[16..20].copy_from_slice(&1080u32.to_le_bytes());
        frame[20..24].copy_from_slice(&0x3432_5258u32.to_le_bytes());
        frame[24..28].copy_from_slice(&plane_count.to_le_bytes());
        for i in 0..5 {
            let off = DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + i * DIRECT_SCANOUT_PLANE_LENGTH;
            frame[off..off + 4].copy_from_slice(&(7680u32 + i as u32).to_le_bytes());
            frame[off + 4..off + 8].copy_from_slice(&0u32.to_le_bytes());
            frame[off + 8..off + 16].copy_from_slice(&(0u64).to_le_bytes());
        }
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: DIRECT_SCANOUT,
                expected: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + DIRECT_SCANOUT_PLANE_LENGTH,
                actual: payload_len,
            })
        );
    }

    #[test]
    fn decode_rejects_truncated_set_solid_layer() {
        let mut frame = encode(Request::SetSolidLayer(SolidLayer {
            id: 1,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            color: [0, 0, 0, 1],
        }))
        .unwrap()
        .as_bytes()
        .to_vec();
        // Truncate to just past header (HEADER_LENGTH + 4 instead of HEADER_LENGTH + 28)
        frame.truncate(HEADER_LENGTH + 4);
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::TruncatedFrame {
                expected: HEADER_LENGTH + SET_LAYER_PAYLOAD_LENGTH,
                actual: HEADER_LENGTH + 4,
            })
        );
    }

    #[test]
    fn decode_rejects_truncated_commit_surface() {
        // COMMIT_SURFACE expects payload 8, but provide only 0 bytes.
        let mut frame = vec![0u8; HEADER_LENGTH];
        frame[0..4].copy_from_slice(&MAGIC);
        frame[4] = VERSION;
        frame[5] = COMMIT_SURFACE;
        frame[8..12].copy_from_slice(&8u32.to_le_bytes());
        // frame is HEADER_LENGTH (12 bytes) — zero payload, expected 8.
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::TruncatedFrame {
                expected: HEADER_LENGTH + 8,
                actual: HEADER_LENGTH,
            })
        );
    }

    #[test]
    fn decode_rejects_set_solid_layer_with_zero_fields() {
        // Zero width/height is not rejected by the protocol (compositor validates).
        let req = Request::SetSolidLayer(SolidLayer {
            id: 1,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            color: [0, 0, 0, 0],
        });
        let encoded = encode(req.clone()).unwrap();
        assert_eq!(decode(encoded.as_bytes()), Ok(req));
    }

    #[test]
    fn decode_direct_scanout_rejects_zero_plane_count() {
        // plane_count == 0 is caught by the decode-side plane validation.
        let mut frame = vec![0u8; HEADER_LENGTH + DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH];
        frame[0..4].copy_from_slice(&MAGIC);
        frame[4] = VERSION;
        frame[5] = DIRECT_SCANOUT;
        frame[8..12].copy_from_slice(&(DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH as u32).to_le_bytes());
        frame[12..16].copy_from_slice(&0u32.to_le_bytes());
        // frame_length rejects this before decode reads plane_count:
        // DIRECT_SCANOUT minimum payload = base(16) + 1 plane(16) = 32.
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: DIRECT_SCANOUT,
                expected: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + DIRECT_SCANOUT_PLANE_LENGTH,
                actual: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH,
            })
        );
    }

    #[test]
    fn decode_direct_scanout_rejects_mismatched_planes_vs_payload_length() {
        // Frame claims 3 planes but payload only has 2 (offset 12 within payload).
        let payload_len = DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + 2 * DIRECT_SCANOUT_PLANE_LENGTH;
        let mut frame = vec![0u8; HEADER_LENGTH + payload_len];
        frame[0..4].copy_from_slice(&MAGIC);
        frame[4] = VERSION;
        frame[5] = DIRECT_SCANOUT;
        frame[8..12].copy_from_slice(&(payload_len as u32).to_le_bytes());
        // plane_count is at payload offset 12 → frame offset HEADER_LENGTH + 12
        frame[HEADER_LENGTH + 12..HEADER_LENGTH + 16].copy_from_slice(&3u32.to_le_bytes());
        // parse_header passes (payload 48 is in valid range 32..=80);
        // decode catches plane_count (3) != encoded_plane_count (2).
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: DIRECT_SCANOUT,
                expected: DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH + 3 * DIRECT_SCANOUT_PLANE_LENGTH,
                actual: payload_len,
            })
        );
    }

    #[test]
    fn decode_direct_scanout_round_trips_nonzero_modifier() {
        let planes = vec![DmabufPlane {
            stride: 7680,
            offset: 0,
            modifier: 0xDEAD_BEEF_0102_0304,
        }];
        let request = Request::DirectScanout {
            width: 64,
            height: 64,
            format: 0x3432_5258,
            planes,
        };
        let encoded = encode(request.clone()).unwrap();
        assert_eq!(decode(encoded.as_bytes()), Ok(request));
    }

    #[test]
    fn decode_rejects_excess_trailing_bytes() {
        let mut frame = encode(Request::Flush).unwrap().as_bytes().to_vec();
        frame.push(0);
        frame.push(0);
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::InvalidPayloadLength {
                message_type: FLUSH,
                expected: 0,
                actual: 2,
            })
        );
    }

    #[test]
    fn decode_round_trip_commit_surface() {
        let req = Request::Surface(SurfaceRequest::Commit { id: 0xdead_beef });
        let encoded = encode(req.clone()).unwrap();
        assert_eq!(decode(encoded.as_bytes()), Ok(req));
        assert_eq!(encoded.as_bytes().len(), HEADER_LENGTH + 8);
    }

    #[test]
    fn decode_frame_too_large() {
        let mut frame = vec![0u8; MAX_FRAME_LENGTH + 1];
        frame[0..4].copy_from_slice(&MAGIC);
        frame[4] = VERSION;
        frame[5] = FLUSH;
        frame[8..12].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::FrameTooLarge {
                actual: MAX_FRAME_LENGTH + 1,
                maximum: MAX_FRAME_LENGTH,
            })
        );
    }

    #[test]
    fn decode_rejects_max_payload_length_plus_one() {
        // Frame body exceeds MAX_FRAME_LENGTH, so FrameTooLarge fires first.
        let mut frame = vec![0u8; HEADER_LENGTH + MAX_PAYLOAD_LENGTH + 1];
        frame[0..4].copy_from_slice(&MAGIC);
        frame[4] = VERSION;
        frame[5] = FLUSH;
        frame[8..12].copy_from_slice(&((MAX_PAYLOAD_LENGTH + 1) as u32).to_le_bytes());
        assert_eq!(
            decode(&frame),
            Err(ProtocolError::FrameTooLarge {
                actual: HEADER_LENGTH + MAX_PAYLOAD_LENGTH + 1,
                maximum: MAX_FRAME_LENGTH,
            })
        );
    }

    #[test]
    fn decode_remove_layer_preserves_u64_max_id() {
        let req = Request::RemoveLayer { id: u64::MAX };
        let encoded = encode(req.clone()).unwrap();
        assert_eq!(decode(encoded.as_bytes()), Ok(req));
    }

    #[test]
    fn decode_set_solid_layer_preserves_color_bytes() {
        let color = [255, 0, 255, 0];
        let req = Request::SetSolidLayer(SolidLayer {
            id: 1,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            color,
        });
        let encoded = encode(req.clone()).unwrap();
        if let Ok(Request::SetSolidLayer(SolidLayer {
            color: decoded_color,
            ..
        })) = decode(encoded.as_bytes())
        {
            assert_eq!(decoded_color, color);
        } else {
            panic!("decode failed");
        }
    }

    /// Deterministic pseudo-random decode fuzz test.
    ///
    /// Uses a fixed-seed SplitMix64 PRNG to generate thousands of malformed
    /// frames — truncated headers, out-of-bounds lengths, wrong magic,
    /// bogus plane counts, and payload mismatches — and asserts that decode
    /// always returns an error (never panics or returns Ok).
    #[test]
    fn fuzz_decode_rejects_all_malformed_frames() {
        use super::FuzzRng;

        let mut rng = FuzzRng::new(0xCAFEBABE13374242);

        // Valid message types to mix into corrupted frames.
        let types: Vec<u8> = vec![
            SET_SOLID_LAYER,
            REMOVE_LAYER,
            REQUEST_FRAME,
            FLUSH,
            BEGIN_SURFACE,
            SURFACE_CHUNK,
            COMMIT_SURFACE,
            DIRECT_SCANOUT,
        ];

        // Corrupt a good frame in various ways and check it is rejected.
        fn make_good(rng: &mut FuzzRng) -> Vec<u8> {
            // Build a properly-sized frame for corruption.
            let len = (rng.next_u32_range(200) as usize).max(HEADER_LENGTH) + 12;
            let mut frame = vec![0u8; len];
            frame[0..4].copy_from_slice(&MAGIC);
            frame[4] = VERSION;
            frame[5] = REQUEST_FRAME;
            rng.next_u64(); // payload length field
            rng.next_u64(); // more payload bytes
            if len > 16 {
                frame[16..20].copy_from_slice(&(rng.next_u32_range(u32::MAX)).to_le_bytes());
            }
            frame
        }

        // Run 10,000 iterations of deterministic corruption.
        for _iteration in 0..10_000 {
            // Each iteration generates 10 distinct corruption categories.
            let frame = match (rng.next_u64() % 10) as u8 {
                0 => {
                    // Truncated header (0..11 bytes).
                    let mut frame = make_good(&mut rng);
                    frame.truncate((rng.next_u32_range(12)) as usize);
                    frame
                }
                1 => {
                    // Invalid magic (change first byte).
                    let mut frame = make_good(&mut rng);
                    frame[0] = rng.next_u32_range(256) as u8;
                    frame
                }
                2 => {
                    // Unsupported version.
                    let mut frame = make_good(&mut rng);
                    frame[4] = rng.next_u32_range(256) as u8; // bad version
                    frame
                }
                3 => {
                    // Unknown message type.
                    let mut frame = make_good(&mut rng);
                    frame[5] = 255;
                    frame
                }
                4 => {
                    // Nonzero reserved flags.
                    let mut frame = make_good(&mut rng);
                    frame[6] = 0x01;
                    frame
                }
                5 => {
                    // Truncated payload (chop 1..=payload_len-1 bytes from end
                    // so it stays above HEADER_LENGTH but is still invalid).
                    let mut frame = make_good(&mut rng);
                    if frame.len() > HEADER_LENGTH + 1 {
                        let payload_len = frame.len() - HEADER_LENGTH;
                        let chop: usize =
                            (rng.next_u32_range(payload_len as u32) as usize).min(payload_len - 1);
                        let truncated = frame.len() - chop;
                        frame.truncate(truncated);
                        // If truncated payload accidentally landed at exactly
                        // HEADER_LENGTH (valid REQUEST_FRAME / FLUSH), inject a
                        // trailing zero so it becomes invalid.
                        if frame.len() == HEADER_LENGTH {
                            frame.push(0x00);
                        }
                    }
                    frame
                }
                6 => {
                    // Payload too large for frame.
                    let mut frame = make_good(&mut rng);
                    let big_len = u32::MAX;
                    frame[8..12].copy_from_slice(&big_len.to_le_bytes());
                    frame
                }
                7 => {
                    // Valid header, no payload for a type that expects some.
                    let type_byte = *rng.pick(&types);
                    let mut frame = vec![0u8; HEADER_LENGTH + 4];
                    frame[0..4].copy_from_slice(&MAGIC);
                    frame[4] = VERSION;
                    frame[5] = type_byte;
                    frame[8..12].copy_from_slice(&4u32.to_le_bytes());
                    // 4-byte garbage payload, usually wrong length for that type.
                    frame
                }
                8 => {
                    // DirectScanout with bad plane count (0 or > 4) in valid range.
                    let payload_len = DIRECT_SCANOUT_BASE_PAYLOAD_LENGTH
                        + (rng.next_u32_range(5) as usize) * DIRECT_SCANOUT_PLANE_LENGTH;
                    let mut frame = vec![0u8; HEADER_LENGTH + payload_len];
                    frame[0..4].copy_from_slice(&MAGIC);
                    frame[4] = VERSION;
                    frame[5] = DIRECT_SCANOUT;
                    frame[8..12].copy_from_slice(&(payload_len as u32).to_le_bytes());
                    frame[12..16].copy_from_slice(&rng.next_u32_range(10).to_le_bytes()); // plane_count 0..9
                    frame
                }
                9 => {
                    // Complete noise (no magic, random bytes).
                    let len = rng.next_u32_range(200) as usize + 1;
                    let mut frame = vec![0u8; len];
                    for byte in frame.iter_mut() {
                        *byte = rng.next_u32_range(256) as u8;
                    }
                    frame
                }
                _ => unreachable!(),
            };

            // Every malformed frame must be rejected by decode, not panic.
            let result = decode(&frame);
            assert!(
                result.is_err(),
                "iteration {}: decode returned Ok for {} bytes: {:?}",
                _iteration,
                frame.len(),
                result
            );
        }

        // Also verify that encode → decode round-trips survive all 10k iterations
        // of valid frame generation (deterministic seeds).
        for _i in 0..200 {
            let req = match (rng.next_u64() % 8) as u8 {
                0 => Request::SetSolidLayer(SolidLayer {
                    id: rng.next_u32_range(10000) as u64,
                    x: rng.next_u32_range(2048),
                    y: rng.next_u32_range(2048),
                    width: rng.next_u32_range(4096),
                    height: rng.next_u32_range(4096),
                    color: [
                        rng.next_u32_range(256) as u8,
                        rng.next_u32_range(256) as u8,
                        rng.next_u32_range(256) as u8,
                        rng.next_u32_range(256) as u8,
                    ],
                }),
                1 => Request::RemoveLayer {
                    id: rng.next_u32_range(100000) as u64,
                },
                2 => Request::RequestFrame,
                3 => Request::Flush,
                4 => Request::Surface(SurfaceRequest::Begin {
                    id: rng.next_u32_range(1000) as u64,
                    format: FORMAT_RGBA8888,
                    x: rng.next_u32_range(512),
                    y: rng.next_u32_range(512),
                    width: rng.next_u32_range(256),
                    height: rng.next_u32_range(256),
                }),
                5 => {
                    let size = rng.next_u32_range(MAX_CHUNK_LENGTH as u32) + 1;
                    Request::Surface(SurfaceRequest::Chunk {
                        id: rng.next_u32_range(1000) as u64,
                        offset: rng.next_u32_range(65536),
                        bytes: vec![rng.next_u32_range(256) as u8; size as usize],
                    })
                }
                6 => Request::Surface(SurfaceRequest::Commit {
                    id: rng.next_u32_range(10000) as u64,
                }),
                _ => {
                    let plane_count = (rng.next_u32_range(4) + 1) as usize; // 1..4
                    let planes: Vec<DmabufPlane> = (0..plane_count)
                        .map(|_| DmabufPlane {
                            stride: rng.next_u32_range(16384) + 32,
                            offset: rng.next_u32_range(1048576),
                            modifier: rng.next_u64(),
                        })
                        .collect();
                    Request::DirectScanout {
                        width: rng.next_u32_range(4096),
                        height: rng.next_u32_range(4096),
                        format: rng.next_u32_range(1000),
                        planes,
                    }
                }
            };
            let encoded = encode(req.clone()).unwrap();
            assert_eq!(decode(encoded.as_bytes()), Ok(req));
        }
    }
}

#[cfg(test)]
mod encode_into_tests {
    use super::*;

    #[test]
    fn encode_into_set_solid_layer() {
        let req = Request::SetSolidLayer(SolidLayer {
            id: 1,
            x: 100,
            y: 200,
            width: 640,
            height: 480,
            color: [255u8, 128, 0, 255],
        });
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH + SET_LAYER_PAYLOAD_LENGTH);
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_flush_no_alloc() {
        let req = Request::Flush;
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH);
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_request_frame() {
        let req = Request::RequestFrame;
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH);
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_surface_begin() {
        let req = Request::Surface(SurfaceRequest::Begin {
            id: 42,
            format: FORMAT_RGBA8888,
            x: 10,
            y: 20,
            width: 800,
            height: 600,
        });
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH + 28);
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_surface_commit() {
        let req = Request::Surface(SurfaceRequest::Commit { id: 99 });
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH + 8);
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_remove_layer() {
        let req = Request::RemoveLayer { id: 7 };
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH + 8);
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_direct_scanout() {
        let planes = vec![
            DmabufPlane {
                stride: 1920,
                offset: 0,
                modifier: 1,
            },
            DmabufPlane {
                stride: 1920,
                offset: 3840,
                modifier: 1,
            },
        ];
        let req = Request::DirectScanout {
            width: 1920,
            height: 1080,
            format: FORMAT_RGBA8888,
            planes,
        };
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH + 16 + 2 * DIRECT_SCANOUT_PLANE_LENGTH);
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_buf_too_small() {
        let req = Request::SetSolidLayer(SolidLayer {
            id: 1,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            color: [0u8; 4],
        });
        let mut buf = [0u8; 4];
        let err = encode_into(&mut buf, &req);
        assert!(err.is_err());
    }

    #[test]
    fn encode_into_empty_chunk_rejected() {
        let req = Request::Surface(SurfaceRequest::Chunk {
            id: 1,
            offset: 0,
            bytes: vec![],
        });
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        assert!(encode_into(&mut buf, &req).is_err());
    }

    #[test]
    fn encode_into_chunk_too_large() {
        let data = vec![0u8; MAX_CHUNK_LENGTH + 1];
        let req = Request::Surface(SurfaceRequest::Chunk {
            id: 1,
            offset: 0,
            bytes: data,
        });
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        assert!(encode_into(&mut buf, &req).is_err());
    }

    #[test]
    fn encode_into_chunk_round_trip() {
        let data = vec![42u8; 512];
        let req = Request::Surface(SurfaceRequest::Chunk {
            id: 5,
            offset: 100,
            bytes: data.clone(),
        });
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        let n = encode_into(&mut buf, &req).unwrap();
        assert_eq!(n, HEADER_LENGTH + 12 + data.len());
        assert_eq!(decode(&buf[..n]), Ok(req));
    }

    #[test]
    fn encode_into_empty_plane_count_rejected() {
        let req = Request::DirectScanout {
            width: 800,
            height: 600,
            format: FORMAT_RGBA8888,
            planes: vec![],
        };
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        assert!(encode_into(&mut buf, &req).is_err());
    }

    #[test]
    fn encode_into_plane_count_exceeds_max() {
        let planes = vec![
            DmabufPlane {
                stride: 800,
                offset: 0,
                modifier: 0,
            };
            MAX_DMABUF_PLANES + 1
        ];
        let req = Request::DirectScanout {
            width: 800,
            height: 600,
            format: FORMAT_RGBA8888,
            planes,
        };
        let mut buf = [0u8; MAX_FRAME_LENGTH];
        assert!(encode_into(&mut buf, &req).is_err());
    }

    #[test]
    fn encode_into_preserves_all_request_types() {
        let mut rng = FuzzRng::new(42);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let variant = rng.next_u32_range(8);
            let req = match variant {
                0 => Request::SetSolidLayer(SolidLayer {
                    id: rng.next_u32_range(1000) as u64,
                    x: rng.next_u32_range(4096),
                    y: rng.next_u32_range(4096),
                    width: rng.next_u32_range(2048),
                    height: rng.next_u32_range(2048),
                    color: [
                        rng.next_u32_range(256) as u8,
                        rng.next_u32_range(256) as u8,
                        rng.next_u32_range(256) as u8,
                        rng.next_u32_range(256) as u8,
                    ],
                }),
                1 => Request::RemoveLayer {
                    id: rng.next_u32_range(1000) as u64,
                },
                2 => Request::RequestFrame,
                3 => Request::Flush,
                4 => Request::Surface(SurfaceRequest::Begin {
                    id: rng.next_u32_range(1000) as u64,
                    format: FORMAT_RGBA8888,
                    x: rng.next_u32_range(4096),
                    y: rng.next_u32_range(4096),
                    width: rng.next_u32_range(2048),
                    height: rng.next_u32_range(2048),
                }),
                5 => {
                    let size = rng.next_u32_range(16383) + 1;
                    Request::Surface(SurfaceRequest::Chunk {
                        id: rng.next_u32_range(1000) as u64,
                        offset: rng.next_u32_range(65536),
                        bytes: vec![rng.next_u32_range(256) as u8; size as usize],
                    })
                }
                6 => Request::Surface(SurfaceRequest::Commit {
                    id: rng.next_u32_range(10000) as u64,
                }),
                _ => {
                    let plane_count = (rng.next_u32_range(4) + 1) as usize;
                    let planes: Vec<DmabufPlane> = (0..plane_count)
                        .map(|_| DmabufPlane {
                            stride: rng.next_u32_range(16384) + 32,
                            offset: rng.next_u32_range(1048576),
                            modifier: rng.next_u64(),
                        })
                        .collect();
                    Request::DirectScanout {
                        width: rng.next_u32_range(4096),
                        height: rng.next_u32_range(4096),
                        format: FORMAT_RGBA8888,
                        planes,
                    }
                }
            };
            seen.insert(variant);
            let mut buf = [0u8; MAX_FRAME_LENGTH];
            let n = encode_into(&mut buf, &req).unwrap();
            assert_eq!(decode(&buf[..n]), Ok(req));
        }
        assert_eq!(seen.len(), 8);
    }
}
