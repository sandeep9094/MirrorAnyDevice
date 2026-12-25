//! Software H.264 decoding and RGBA conversion backed by `ffmpeg-next`.

use std::io;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};

use ffmpeg_next::codec::{self, Id};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling::{
    context::Context as ScalerContext, flag::Flags as ScaleFlags,
};
use ffmpeg_next::util::frame::video::Video as AvVideoFrame;
use ffmpeg_next::{Packet as AvPacket, decoder, error as av_error};
use thiserror::Error;

use crate::protocol::MediaPacket;

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Errors returned while initializing, spawning, or running the H.264 decoder.
#[derive(Debug, Error)]
pub enum DecoderError {
    /// Initializing FFmpeg failed.
    #[error("Failed to initialize FFmpeg: {0}")]
    Init(String),

    /// No software H.264 decoder was found in the linked FFmpeg libraries.
    #[error("FFmpeg software H.264 decoder not found")]
    CodecNotFound,

    /// FFmpeg returned an error during codec setup, decoding, or scaling.
    #[error("FFmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg_next::Error),

    /// Decoded frame reported a zero width or height.
    #[error("Decoded frame has invalid dimensions: {width}x{height}")]
    InvalidFrameDimensions {
        /// Frame width in pixels.
        width: u32,
        /// Frame height in pixels.
        height: u32,
    },

    /// Spawning the background decoder thread failed.
    #[error("Failed to spawn decoder thread: {0}")]
    ThreadSpawn(#[from] io::Error),
}

fn ensure_ffmpeg_init() -> Result<(), DecoderError> {
    let result = FFMPEG_INIT.get_or_init(|| ffmpeg_next::init().map_err(|e| e.to_string()));
    result.clone().map_err(DecoderError::Init)
}

/// Tightly packed RGBA8 video frame ready for GPU upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Tightly packed RGBA8 pixel buffer (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    /// Presentation timestamp in microseconds, when available.
    pub pts_us: Option<u64>,
}

/// Single-slot buffer keeping only the latest decoded frame.
/// Newer frames overwrite unconsumed older ones so UI lag never builds a queue.
#[derive(Debug, Default)]
pub struct LatestFrame {
    slot: Mutex<Option<VideoFrame>>,
}

impl LatestFrame {
    /// Create an empty frame slot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace any unconsumed frame with `frame`.
    pub fn store(&self, frame: VideoFrame) {
        let mut guard = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some(frame);
    }

    /// Remove and return the latest decoded frame, if one is waiting.
    pub fn take(&self) -> Option<VideoFrame> {
        let mut guard = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        guard.take()
    }

    /// Drop any waiting frame.
    pub fn clear(&self) {
        let mut guard = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = None;
    }
}

/// Messages sent from the stream demuxer thread to the H.264 decoder thread.
#[derive(Debug)]
pub enum DecoderInput {
    /// Encoded H.264 Annex-B packet to decode.
    Packet(MediaPacket),
    /// Signals a new video encoding session (rotation or resize).
    SessionChanged {
        /// New video width in pixels.
        width: u32,
        /// New video height in pixels.
        height: u32,
    },
}

/// Software H.264 decoder backed by `ffmpeg-next`.
pub struct H264Decoder {
    decoder: decoder::Video,
    scaler: Option<(ScalerSpec, ScalerContext)>,
    decoded: AvVideoFrame,
    rgba: AvVideoFrame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScalerSpec {
    format: Pixel,
    width: u32,
    height: u32,
}

impl H264Decoder {
    /// Initialize FFmpeg and open the built-in software H.264 decoder.
    ///
    /// # Errors
    /// - Returns [`DecoderError::Init`] if FFmpeg initialization fails.
    /// - Returns [`DecoderError::CodecNotFound`] if the H.264 decoder is unavailable.
    /// - Returns [`DecoderError::Ffmpeg`] if opening the decoder context fails.
    pub fn new() -> Result<Self, DecoderError> {
        ensure_ffmpeg_init()?;

        // Prefer the built-in software H.264 decoder explicitly in Phase 1.
        let codec = decoder::find_by_name("h264")
            .or_else(|| decoder::find(Id::H264))
            .ok_or(DecoderError::CodecNotFound)?;

        let context = codec::context::Context::new_with_codec(codec);
        let decoder = context.decoder().video()?;

        Ok(Self {
            decoder,
            scaler: None,
            decoded: AvVideoFrame::empty(),
            rgba: AvVideoFrame::empty(),
        })
    }

    /// Reset decoder state (e.g., after a `scrcpy` session resize/rotation change).
    pub fn flush(&mut self) {
        self.decoder.flush();
        self.scaler = None;
        self.rgba = AvVideoFrame::empty();
    }

    /// Decode one H.264 Annex-B media packet and emit any ready RGBA frames.
    ///
    /// # Errors
    /// Returns [`DecoderError::Ffmpeg`] or [`DecoderError::InvalidFrameDimensions`] on failure.
    pub fn decode_packet(&mut self, packet: &MediaPacket) -> Result<Vec<VideoFrame>, DecoderError> {
        let mut av_packet = AvPacket::copy(&packet.data);
        if let Some(pts) = packet.pts_us {
            av_packet.set_pts(i64::try_from(pts).ok());
        }

        self.decoder.send_packet(&av_packet)?;
        self.drain_frames()
    }

    /// Signal EOF and drain any buffered frames remaining in the decoder.
    ///
    /// # Errors
    /// Returns [`DecoderError::Ffmpeg`] or [`DecoderError::InvalidFrameDimensions`] on failure.
    pub fn finish(&mut self) -> Result<Vec<VideoFrame>, DecoderError> {
        self.decoder.send_eof()?;
        self.drain_frames()
    }

    fn drain_frames(&mut self) -> Result<Vec<VideoFrame>, DecoderError> {
        let mut frames = Vec::new();
        loop {
            match self.decoder.receive_frame(&mut self.decoded) {
                Ok(()) => {}
                Err(
                    ffmpeg_next::Error::Other {
                        errno: av_error::EAGAIN,
                    }
                    | ffmpeg_next::Error::Eof,
                ) => break,
                Err(err) => return Err(err.into()),
            }

            let width = self.decoded.width();
            let height = self.decoded.height();
            let format = self.decoded.format();
            if width == 0 || height == 0 {
                return Err(DecoderError::InvalidFrameDimensions { width, height });
            }

            let spec = ScalerSpec {
                format,
                width,
                height,
            };
            let scaler = match self.scaler.as_mut() {
                Some((cur, ctx)) if *cur == spec => ctx,
                _ => {
                    let ctx = ScalerContext::get(
                        format,
                        width,
                        height,
                        Pixel::RGBA,
                        width,
                        height,
                        ScaleFlags::BILINEAR,
                    )?;
                    // Reset the cached output frame so FFmpeg allocates a buffer
                    // matching the new dimensions/format instead of returning OutputChanged.
                    self.rgba = AvVideoFrame::empty();
                    &mut self.scaler.insert((spec, ctx)).1
                }
            };
            scaler.run(&self.decoded, &mut self.rgba)?;

            let pts_us = self.decoded.pts().and_then(|p| u64::try_from(p).ok());
            frames.push(VideoFrame {
                width,
                height,
                rgba: copy_tight_rgba(&self.rgba, width, height),
                pts_us,
            });
        }
        Ok(frames)
    }
}

fn copy_tight_rgba(frame: &AvVideoFrame, width: u32, height: u32) -> Vec<u8> {
    let row_bytes = (width as usize) * 4;
    let height_usize = height as usize;
    let stride = frame.stride(0);
    let src = frame.data(0);

    let mut out = vec![0u8; row_bytes * height_usize];
    if stride == row_bytes {
        out.copy_from_slice(&src[..row_bytes * height_usize]);
    } else {
        for y in 0..height_usize {
            let src_start = y * stride;
            let dst_start = y * row_bytes;
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&src[src_start..src_start + row_bytes]);
        }
    }
    out
}

/// Spawn a dedicated thread that decodes incoming H.264 packets into `latest_frame`.
/// `on_frame` is invoked whenever a new frame is stored (e.g. to request a UI repaint).
///
/// # Errors
/// Returns [`DecoderError::ThreadSpawn`] if spawning the OS thread fails.
pub fn spawn_decoder_thread<F>(
    rx: Receiver<DecoderInput>,
    latest_frame: Arc<LatestFrame>,
    on_frame: F,
) -> Result<JoinHandle<Result<(), DecoderError>>, DecoderError>
where
    F: Fn() + Send + 'static,
{
    let handle = thread::Builder::new()
        .name("mirror-h264-decoder".to_owned())
        .spawn(move || {
            let mut decoder = H264Decoder::new()?;

            for msg in rx {
                match msg {
                    DecoderInput::SessionChanged { .. } => {
                        decoder.flush();
                    }
                    DecoderInput::Packet(packet) => {
                        let frames = decoder.decode_packet(&packet)?;
                        for frame in frames {
                            latest_frame.store(frame);
                            on_frame();
                        }
                    }
                }
            }

            Ok(())
        })?;
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    mod latest_frame {
        use super::*;

        #[test]
        fn returns_newest_frame_when_overwritten_before_take() {
            let slot = LatestFrame::new();
            slot.store(VideoFrame {
                width: 10,
                height: 10,
                rgba: vec![1; 400],
                pts_us: Some(1),
            });
            slot.store(VideoFrame {
                width: 20,
                height: 20,
                rgba: vec![2; 1600],
                pts_us: Some(2),
            });

            let got = slot.take().unwrap();
            assert_eq!((got.width, got.pts_us), (20, Some(2)));
        }

        #[test]
        fn becomes_empty_after_take() {
            let slot = LatestFrame::new();
            slot.store(VideoFrame {
                width: 4,
                height: 4,
                rgba: vec![0; 64],
                pts_us: None,
            });
            let _ = slot.take();
            assert_eq!(slot.take(), None);
        }
    }

    mod h264_decoder {
        use super::*;

        fn encode_synthetic_h264(color: &str, size: &str) -> Option<Vec<u8>> {
            let output = Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color=c={color}:s={size}:d=0.1:r=30"),
                    "-frames:v",
                    "1",
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                    "-tune",
                    "zerolatency",
                    "-f",
                    "h264",
                    "pipe:1",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            if !output.status.success() || output.stdout.is_empty() {
                return None;
            }
            Some(output.stdout)
        }

        #[test]
        fn decodes_synthetic_red_h264_frame_to_rgba() {
            let Some(data) = encode_synthetic_h264("red", "64x48") else {
                return;
            };
            let mut decoder = H264Decoder::new().unwrap();

            let mut frames = decoder
                .decode_packet(&MediaPacket {
                    pts_us: Some(33_333),
                    is_config: false,
                    is_key_frame: true,
                    data,
                })
                .unwrap();
            frames.extend(decoder.finish().unwrap());

            let first = &frames[0];
            assert_eq!(
                (first.width, first.height, first.rgba.len(), first.rgba[3]),
                (64, 48, 64 * 48 * 4, 255)
            );
            assert!(
                first.rgba[0] > 200 && first.rgba[1] < 50 && first.rgba[2] < 50,
                "expected red pixel, got rgba={:?}",
                &first.rgba[..4]
            );
        }

        #[test]
        fn handles_rotation_dimension_change_without_output_changed_error() {
            let Some(landscape) = encode_synthetic_h264("red", "64x48") else {
                return;
            };
            let Some(portrait) = encode_synthetic_h264("blue", "48x64") else {
                return;
            };

            // Path 1: rotation with explicit flush() (mirrors SessionChanged handling).
            let mut decoder = H264Decoder::new().unwrap();
            let mut first_frames = decoder
                .decode_packet(&MediaPacket {
                    pts_us: Some(0),
                    is_config: false,
                    is_key_frame: true,
                    data: landscape.clone(),
                })
                .unwrap();
            first_frames.extend(decoder.finish().unwrap());
            assert_eq!((first_frames[0].width, first_frames[0].height), (64, 48));

            decoder.flush();
            let mut second_frames = decoder
                .decode_packet(&MediaPacket {
                    pts_us: Some(33_333),
                    is_config: false,
                    is_key_frame: true,
                    data: portrait.clone(),
                })
                .unwrap();
            second_frames.extend(decoder.finish().unwrap());
            let rotated = second_frames
                .pop()
                .expect("expected decoded portrait frame after flush");
            assert_eq!(
                (rotated.width, rotated.height, rotated.rgba.len()),
                (48, 64, 48 * 64 * 4)
            );

            // Path 2: direct dimension change without flush() (tests scaler rebuild resets rgba).
            let mut decoder2 = H264Decoder::new().unwrap();
            let first = decoder2
                .decode_packet(&MediaPacket {
                    pts_us: Some(0),
                    is_config: false,
                    is_key_frame: true,
                    data: landscape,
                })
                .unwrap();
            let second = decoder2
                .decode_packet(&MediaPacket {
                    pts_us: Some(33_333),
                    is_config: false,
                    is_key_frame: true,
                    data: portrait,
                })
                .unwrap();
            let mut all = first;
            all.extend(second);
            all.extend(decoder2.finish().unwrap());
            let last = all.pop().expect("expected decoded portrait frame");
            assert_eq!(
                (last.width, last.height, last.rgba.len()),
                (48, 64, 48 * 64 * 4)
            );
        }
    }
}
