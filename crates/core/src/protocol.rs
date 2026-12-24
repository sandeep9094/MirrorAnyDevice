//! Wire-protocol parser for `scrcpy-server` `v5.0.1` reverse-mode video streams.
//!
//! Matches `DesktopConnection.java`, `Streamer.java`, `demuxer.c`, and
//! `packet_merger.c` from `Genymobile/scrcpy` tag `v5.0.1`:
//! 64-byte device name, 4-byte big-endian codec ID, initial 12-byte session header,
//! then a stream of 12-byte session or media packet headers.

use std::io::{self, Read};

use thiserror::Error;

/// Fixed length in bytes of the UTF-8 null-padded device name sent at connect time.
pub const DEVICE_NAME_FIELD_LEN: usize = 64;
/// Fixed length in bytes of every session or media packet header.
pub const PACKET_HEADER_LEN: usize = 12;

/// Special codec ID meaning the device explicitly disabled the stream.
pub const CODEC_ID_DISABLED: u32 = 0;
/// Special codec ID meaning the device encountered a configuration error.
pub const CODEC_ID_CONFIG_ERROR: u32 = 1;
/// Big-endian ASCII `"h264"` codec ID.
pub const CODEC_ID_H264: u32 = 0x6832_3634;

/// MSB mask of header byte 0 marking a 12-byte session metadata header.
pub const PACKET_FLAG_SESSION_BYTE: u8 = 0x80;
/// Flag bit in `pts_flags` marking a codec configuration (`SPS`/`PPS`) packet.
pub const PACKET_FLAG_CONFIG: u64 = 1 << 62;
/// Flag bit in `pts_flags` marking a keyframe packet.
pub const PACKET_FLAG_KEY_FRAME: u64 = 1 << 61;
/// Bitmask extracting the 61-bit presentation timestamp (in microseconds) from `pts_flags`.
pub const PACKET_PTS_MASK: u64 = PACKET_FLAG_KEY_FRAME - 1;

/// Upper bound on a single media packet payload to reject corrupt headers.
pub const MAX_PACKET_SIZE: u32 = 64 * 1024 * 1024;

/// Errors produced while parsing or reading a `scrcpy v5.0.1` video stream.
#[derive(Debug, Error)]
pub enum ProtocolError {
    /// Underlying stream I/O error.
    #[error("Stream I/O error: {0}")]
    Io(#[from] io::Error),

    /// Device sent codec ID `0` (stream explicitly disabled).
    #[error("Device explicitly disabled the video stream")]
    StreamDisabled,

    /// Device sent codec ID `1` (configuration error).
    #[error("Device reported a video stream configuration error")]
    DeviceConfigError,

    /// Device sent a codec ID other than H.264.
    #[error("Unsupported video codec id: 0x{0:08x}")]
    UnsupportedCodec(u32),

    /// First header after the codec ID was a media packet rather than a session header.
    #[error("Expected initial session header, got a media packet header")]
    MissingInitialSession,

    /// Session metadata reported a zero width or height.
    #[error("Invalid video session dimensions: {width}x{height}")]
    InvalidSessionSize {
        /// Reported video width in pixels.
        width: u32,
        /// Reported video height in pixels.
        height: u32,
    },

    /// Media packet header reported size `0` or exceeded [`MAX_PACKET_SIZE`].
    #[error("Invalid media packet size: {0}")]
    InvalidPacketSize(u32),

    /// Stream reached EOF partway through reading a 12-byte header.
    #[error("Unexpected end of stream inside a 12-byte packet header (read {0} bytes)")]
    TruncatedHeader(usize),
}

/// Video session dimensions and resize origin from a `scrcpy v5` session header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionMeta {
    /// Encoded video width in pixels.
    pub width: u32,
    /// Encoded video height in pixels.
    pub height: u32,
    /// `true` when the server restarted capture due to a client-requested resize.
    pub client_resized: bool,
}

/// Parsed 12-byte header preceding a raw media packet payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaHeader {
    /// Presentation timestamp in microseconds, or `None` for config packets.
    pub pts_us: Option<u64>,
    /// `true` when this packet carries codec configuration data (e.g. SPS/PPS).
    pub is_config: bool,
    /// `true` when this packet is marked as a keyframe.
    pub is_key_frame: bool,
    /// Payload size in bytes following this header.
    pub size: u32,
}

/// Parsed 12-byte `scrcpy v5.0.1` header (either session metadata or media frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketHeader {
    /// Session metadata header (no payload bytes follow).
    Session(SessionMeta),
    /// Media packet header (`size` payload bytes follow).
    Media(MediaHeader),
}

/// Initial handshake metadata read at the beginning of a video stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    /// Device display name sent by `DesktopConnection.sendDeviceMeta`.
    pub device_name: String,
    /// Big-endian codec ID (always [`CODEC_ID_H264`] when accepted).
    pub codec_id: u32,
    /// Initial video session metadata immediately following the codec ID.
    pub initial_session: SessionMeta,
}

/// A single raw encoded packet read from the video stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPacket {
    /// Presentation timestamp in microseconds, or `None` for config packets.
    pub pts_us: Option<u64>,
    /// `true` when this packet carries codec configuration data.
    pub is_config: bool,
    /// `true` when this packet is marked as a keyframe.
    pub is_key_frame: bool,
    /// Raw Annex-B payload bytes.
    pub data: Vec<u8>,
}

/// Next logical item read from the video stream after the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// The server started a new encoding session (e.g. rotation or resize).
    SessionChanged(SessionMeta),
    /// A config or media packet arrived.
    Packet(MediaPacket),
}

/// Parse the 64-byte null-padded UTF-8 device name sent by `DesktopConnection.sendDeviceMeta`.
#[must_use]
pub fn parse_device_name(buf: &[u8; DEVICE_NAME_FIELD_LEN]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Parse a 12-byte `scrcpy v5.0.1` packet header (session or media).
///
/// # Errors
/// - Returns [`ProtocolError::InvalidSessionSize`] if a session header has zero width or height.
/// - Returns [`ProtocolError::InvalidPacketSize`] if a media header has size `0` or above [`MAX_PACKET_SIZE`].
///
/// # Examples
///
/// ```
/// use mirror_core::protocol::{parse_packet_header, PacketHeader, SessionMeta};
///
/// let mut header = [0u8; 12];
/// header[0] = 0x80;
/// header[4..8].copy_from_slice(&720u32.to_be_bytes());
/// header[8..12].copy_from_slice(&1280u32.to_be_bytes());
///
/// assert_eq!(
///     parse_packet_header(&header).unwrap(),
///     PacketHeader::Session(SessionMeta { width: 720, height: 1280, client_resized: false })
/// );
/// ```
pub fn parse_packet_header(buf: &[u8; PACKET_HEADER_LEN]) -> Result<PacketHeader, ProtocolError> {
    if (buf[0] & PACKET_FLAG_SESSION_BYTE) != 0 {
        let client_resized = (buf[3] & 1) != 0;
        let width = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let height = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
        if width == 0 || height == 0 {
            return Err(ProtocolError::InvalidSessionSize { width, height });
        }
        return Ok(PacketHeader::Session(SessionMeta {
            width,
            height,
            client_resized,
        }));
    }

    let pts_flags = u64::from_be_bytes([
        buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
    ]);
    let size = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
    if size == 0 || size > MAX_PACKET_SIZE {
        return Err(ProtocolError::InvalidPacketSize(size));
    }

    let is_config = (pts_flags & PACKET_FLAG_CONFIG) != 0;
    let is_key_frame = (pts_flags & PACKET_FLAG_KEY_FRAME) != 0;
    let pts_us = if is_config {
        None
    } else {
        Some(pts_flags & PACKET_PTS_MASK)
    };

    Ok(PacketHeader::Media(MediaHeader {
        pts_us,
        is_config,
        is_key_frame,
        size,
    }))
}

/// Read the initial `scrcpy v5.0.1` reverse-mode video stream handshake:
/// 64-byte device name, 4-byte codec ID, and 12-byte initial session header.
///
/// # Errors
/// - Returns [`ProtocolError::Io`] on read failure or unexpected EOF.
/// - Returns [`ProtocolError::StreamDisabled`], [`ProtocolError::DeviceConfigError`], or
///   [`ProtocolError::UnsupportedCodec`] when the codec ID is not [`CODEC_ID_H264`].
/// - Returns [`ProtocolError::MissingInitialSession`] or [`ProtocolError::InvalidSessionSize`]
///   if the first header is not a valid session header.
pub fn read_handshake<R: Read>(reader: &mut R) -> Result<StreamInfo, ProtocolError> {
    let mut name_buf = [0u8; DEVICE_NAME_FIELD_LEN];
    reader.read_exact(&mut name_buf)?;
    let device_name = parse_device_name(&name_buf);

    let mut codec_buf = [0u8; 4];
    reader.read_exact(&mut codec_buf)?;
    let codec_id = u32::from_be_bytes(codec_buf);

    match codec_id {
        CODEC_ID_DISABLED => return Err(ProtocolError::StreamDisabled),
        CODEC_ID_CONFIG_ERROR => return Err(ProtocolError::DeviceConfigError),
        CODEC_ID_H264 => {}
        other => return Err(ProtocolError::UnsupportedCodec(other)),
    }

    let mut header_buf = [0u8; PACKET_HEADER_LEN];
    reader.read_exact(&mut header_buf)?;
    let initial_session = match parse_packet_header(&header_buf)? {
        PacketHeader::Session(session) => session,
        PacketHeader::Media(_) => return Err(ProtocolError::MissingInitialSession),
    };

    Ok(StreamInfo {
        device_name,
        codec_id,
        initial_session,
    })
}

fn read_header_or_eof<R: Read>(
    reader: &mut R,
) -> Result<Option<[u8; PACKET_HEADER_LEN]>, ProtocolError> {
    let mut buf = [0u8; PACKET_HEADER_LEN];
    let mut offset = 0;

    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) => {
                if offset == 0 {
                    return Ok(None);
                }
                return Err(ProtocolError::TruncatedHeader(offset));
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(ProtocolError::Io(e)),
        }
    }

    Ok(Some(buf))
}

/// Read the next session change or media packet from the video stream.
/// Returns `Ok(None)` on clean EOF at a packet boundary.
///
/// # Errors
/// - Returns [`ProtocolError::TruncatedHeader`] on EOF inside a 12-byte header.
/// - Returns [`ProtocolError::Io`] on stream read error or truncated payload.
/// - Propagates header validation errors from [`parse_packet_header`].
pub fn read_next_event<R: Read>(reader: &mut R) -> Result<Option<StreamEvent>, ProtocolError> {
    let Some(header_buf) = read_header_or_eof(reader)? else {
        return Ok(None);
    };

    match parse_packet_header(&header_buf)? {
        PacketHeader::Session(session) => Ok(Some(StreamEvent::SessionChanged(session))),
        PacketHeader::Media(meta) => {
            let mut data = vec![0u8; meta.size as usize];
            reader.read_exact(&mut data)?;
            Ok(Some(StreamEvent::Packet(MediaPacket {
                pts_us: meta.pts_us,
                is_config: meta.is_config,
                is_key_frame: meta.is_key_frame,
                data,
            })))
        }
    }
}

/// Mirrors `scrcpy`'s `packet_merger.c` for H.264: keeps the latest config (`SPS`/`PPS`)
/// packet and prepends it to the next non-config media packet.
#[derive(Debug, Default)]
pub struct ConfigMerger {
    pending_config: Option<Vec<u8>>,
}

impl ConfigMerger {
    /// Create an empty [`ConfigMerger`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a packet. Returns `None` when a config packet was buffered for the next frame.
    pub fn merge(&mut self, mut packet: MediaPacket) -> Option<MediaPacket> {
        if packet.is_config {
            self.pending_config = Some(packet.data);
            return None;
        }

        if let Some(mut config) = self.pending_config.take() {
            config.extend_from_slice(&packet.data);
            packet.data = config;
        }

        Some(packet)
    }

    /// Drop any buffered config packet (e.g. when a new video session begins).
    pub fn clear(&mut self) {
        self.pending_config = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    mod parse_device_name {
        use super::*;

        #[test]
        fn trims_at_first_nul_byte() {
            let mut buf = [0u8; DEVICE_NAME_FIELD_LEN];
            buf[..7].copy_from_slice(b"Pixel 8");
            assert_eq!(parse_device_name(&buf), "Pixel 8");
        }

        #[test]
        fn returns_full_length_when_no_nul_present() {
            let full = [b'A'; DEVICE_NAME_FIELD_LEN];
            assert_eq!(parse_device_name(&full), "A".repeat(DEVICE_NAME_FIELD_LEN));
        }
    }

    mod parse_packet_header {
        use super::*;

        #[test]
        fn parses_session_header_with_client_resize_flag() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            buf[0] = 0x80;
            buf[3] = 0x01;
            buf[4..8].copy_from_slice(&720u32.to_be_bytes());
            buf[8..12].copy_from_slice(&1280u32.to_be_bytes());

            assert_eq!(
                parse_packet_header(&buf).unwrap(),
                PacketHeader::Session(SessionMeta {
                    width: 720,
                    height: 1280,
                    client_resized: true,
                })
            );
        }

        #[test]
        fn parses_session_header_without_client_resize_flag() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            buf[0] = 0x80;
            buf[4..8].copy_from_slice(&720u32.to_be_bytes());
            buf[8..12].copy_from_slice(&1280u32.to_be_bytes());

            assert_eq!(
                parse_packet_header(&buf).unwrap(),
                PacketHeader::Session(SessionMeta {
                    width: 720,
                    height: 1280,
                    client_resized: false,
                })
            );
        }

        #[test]
        fn rejects_zero_session_width() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            buf[0] = 0x80;
            buf[4..8].copy_from_slice(&0u32.to_be_bytes());
            buf[8..12].copy_from_slice(&1280u32.to_be_bytes());
            let err = parse_packet_header(&buf).unwrap_err();
            assert!(
                matches!(
                    err,
                    ProtocolError::InvalidSessionSize {
                        width: 0,
                        height: 1280
                    }
                ),
                "unexpected error: {err:?}"
            );
        }

        #[test]
        fn parses_config_packet_header_and_ignores_pts() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            let cfg_flags = PACKET_FLAG_CONFIG | 0x3039;
            buf[0..8].copy_from_slice(&cfg_flags.to_be_bytes());
            buf[8..12].copy_from_slice(&32u32.to_be_bytes());

            assert_eq!(
                parse_packet_header(&buf).unwrap(),
                PacketHeader::Media(MediaHeader {
                    pts_us: None,
                    is_config: true,
                    is_key_frame: false,
                    size: 32,
                })
            );
        }

        #[test]
        fn parses_keyframe_packet_header() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            let pts = 0x3ade_68b1_u64;
            let kf_flags = PACKET_FLAG_KEY_FRAME | pts;
            buf[0..8].copy_from_slice(&kf_flags.to_be_bytes());
            buf[8..12].copy_from_slice(&4096u32.to_be_bytes());

            assert_eq!(
                parse_packet_header(&buf).unwrap(),
                PacketHeader::Media(MediaHeader {
                    pts_us: Some(pts),
                    is_config: false,
                    is_key_frame: true,
                    size: 4096,
                })
            );
        }

        #[test]
        fn parses_regular_media_packet_header() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            buf[0..8].copy_from_slice(&500u64.to_be_bytes());
            buf[8..12].copy_from_slice(&128u32.to_be_bytes());

            assert_eq!(
                parse_packet_header(&buf).unwrap(),
                PacketHeader::Media(MediaHeader {
                    pts_us: Some(500),
                    is_config: false,
                    is_key_frame: false,
                    size: 128,
                })
            );
        }

        #[test]
        fn rejects_zero_media_packet_size() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            buf[8..12].copy_from_slice(&0u32.to_be_bytes());
            let err = parse_packet_header(&buf).unwrap_err();
            assert!(
                matches!(err, ProtocolError::InvalidPacketSize(0)),
                "unexpected error: {err:?}"
            );
        }

        #[test]
        fn rejects_oversized_media_packet() {
            let mut buf = [0u8; PACKET_HEADER_LEN];
            buf[8..12].copy_from_slice(&(MAX_PACKET_SIZE + 1).to_be_bytes());
            let err = parse_packet_header(&buf).unwrap_err();
            assert!(
                matches!(err, ProtocolError::InvalidPacketSize(_)),
                "unexpected error: {err:?}"
            );
        }
    }

    mod read_handshake {
        use super::*;

        #[test]
        fn reads_device_name_codec_and_initial_session() {
            let mut wire = Vec::new();
            let mut name = [0u8; DEVICE_NAME_FIELD_LEN];
            name[..6].copy_from_slice(b"MyTest");
            wire.extend_from_slice(&name);
            wire.extend_from_slice(&CODEC_ID_H264.to_be_bytes());

            let mut s1 = [0u8; PACKET_HEADER_LEN];
            s1[0] = 0x80;
            s1[4..8].copy_from_slice(&576u32.to_be_bytes());
            s1[8..12].copy_from_slice(&1280u32.to_be_bytes());
            wire.extend_from_slice(&s1);

            let info = read_handshake(&mut Cursor::new(wire)).unwrap();
            assert_eq!(
                info,
                StreamInfo {
                    device_name: "MyTest".to_owned(),
                    codec_id: CODEC_ID_H264,
                    initial_session: SessionMeta {
                        width: 576,
                        height: 1280,
                        client_resized: false,
                    },
                }
            );
        }

        #[test]
        fn rejects_disabled_stream_codec_id() {
            let mut wire = vec![0u8; DEVICE_NAME_FIELD_LEN];
            wire.extend_from_slice(&CODEC_ID_DISABLED.to_be_bytes());
            let err = read_handshake(&mut Cursor::new(wire)).unwrap_err();
            assert!(
                matches!(err, ProtocolError::StreamDisabled),
                "unexpected error: {err:?}"
            );
        }

        #[test]
        fn rejects_config_error_codec_id() {
            let mut wire = vec![0u8; DEVICE_NAME_FIELD_LEN];
            wire.extend_from_slice(&CODEC_ID_CONFIG_ERROR.to_be_bytes());
            let err = read_handshake(&mut Cursor::new(wire)).unwrap_err();
            assert!(
                matches!(err, ProtocolError::DeviceConfigError),
                "unexpected error: {err:?}"
            );
        }

        #[test]
        fn rejects_media_packet_before_initial_session() {
            let mut wire = vec![0u8; DEVICE_NAME_FIELD_LEN];
            wire.extend_from_slice(&CODEC_ID_H264.to_be_bytes());
            wire.extend_from_slice(&100u64.to_be_bytes());
            wire.extend_from_slice(&10u32.to_be_bytes());
            let err = read_handshake(&mut Cursor::new(wire)).unwrap_err();
            assert!(
                matches!(err, ProtocolError::MissingInitialSession),
                "unexpected error: {err:?}"
            );
        }
    }

    mod read_next_event {
        use super::*;

        #[test]
        fn reads_config_resize_keyframe_and_clean_eof() {
            let mut wire = Vec::new();
            wire.extend_from_slice(&PACKET_FLAG_CONFIG.to_be_bytes());
            wire.extend_from_slice(&4u32.to_be_bytes());
            wire.extend_from_slice(&[0, 0, 0, 1]);

            let mut resize = [0u8; PACKET_HEADER_LEN];
            resize[0] = 0x80;
            resize[4..8].copy_from_slice(&1280u32.to_be_bytes());
            resize[8..12].copy_from_slice(&576u32.to_be_bytes());
            wire.extend_from_slice(&resize);

            wire.extend_from_slice(&(PACKET_FLAG_KEY_FRAME | 0x2a).to_be_bytes());
            wire.extend_from_slice(&3u32.to_be_bytes());
            wire.extend_from_slice(&[9, 8, 7]);

            let mut cursor = Cursor::new(wire);
            let ev1 = read_next_event(&mut cursor).unwrap().unwrap();
            let ev2 = read_next_event(&mut cursor).unwrap().unwrap();
            let ev3 = read_next_event(&mut cursor).unwrap().unwrap();
            let eof = read_next_event(&mut cursor).unwrap();

            assert_eq!(
                (ev1, ev2, ev3, eof),
                (
                    StreamEvent::Packet(MediaPacket {
                        pts_us: None,
                        is_config: true,
                        is_key_frame: false,
                        data: vec![0, 0, 0, 1],
                    }),
                    StreamEvent::SessionChanged(SessionMeta {
                        width: 1280,
                        height: 576,
                        client_resized: false,
                    }),
                    StreamEvent::Packet(MediaPacket {
                        pts_us: Some(0x2a),
                        is_config: false,
                        is_key_frame: true,
                        data: vec![9, 8, 7],
                    }),
                    None,
                )
            );
        }

        #[test]
        fn returns_truncated_header_error_on_partial_header_eof() {
            let mut cursor = Cursor::new(vec![0u8; 5]);
            let err = read_next_event(&mut cursor).unwrap_err();
            assert!(
                matches!(err, ProtocolError::TruncatedHeader(5)),
                "unexpected error: {err:?}"
            );
        }
    }

    mod config_merger {
        use super::*;

        #[test]
        fn prepends_latest_config_once() {
            let mut merger = ConfigMerger::new();
            let _ = merger.merge(MediaPacket {
                pts_us: None,
                is_config: true,
                is_key_frame: false,
                data: vec![1, 2],
            });
            let _ = merger.merge(MediaPacket {
                pts_us: None,
                is_config: true,
                is_key_frame: false,
                data: vec![3, 4],
            });

            let first_frame = merger
                .merge(MediaPacket {
                    pts_us: Some(10),
                    is_config: false,
                    is_key_frame: true,
                    data: vec![5, 6],
                })
                .unwrap();
            let second_frame = merger
                .merge(MediaPacket {
                    pts_us: Some(20),
                    is_config: false,
                    is_key_frame: false,
                    data: vec![7],
                })
                .unwrap();

            assert_eq!(
                (first_frame.data, second_frame.data),
                (vec![3, 4, 5, 6], vec![7])
            );
        }
    }
}
