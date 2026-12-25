//! Opus audio decoding via `ffmpeg-next` and real-time playback via `cpal`.

/// `true` when the `audio` Cargo feature (`cpal`) was enabled at compile time.
pub const AUDIO_COMPILED_IN: bool = cfg!(feature = "audio");

#[cfg(feature = "audio")]
mod inner {
    use std::collections::VecDeque;
    use std::io;
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};
    use std::thread::{self, JoinHandle};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
    use ffmpeg_next::codec::{self, Id};
    use ffmpeg_next::format::sample::{self, Sample};
    use ffmpeg_next::software::resampling::Context as ResamplerContext;
    use ffmpeg_next::util::channel_layout::ChannelLayout;
    use ffmpeg_next::util::frame::audio::Audio as AvAudioFrame;
    use ffmpeg_next::{Packet as AvPacket, decoder, error as av_error};
    use thiserror::Error;

    use crate::protocol::{self, MediaPacket, ProtocolError};

    static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();

    const RING_BUFFER_WINDOW_MS: usize = 200;

    /// Errors returned while initializing or running audio decoding/playback.
    #[derive(Debug, Error)]
    pub enum AudioError {
        /// Initializing FFmpeg failed.
        #[error("Failed to initialize FFmpeg: {0}")]
        Init(String),

        /// No Opus decoder was found in the linked FFmpeg libraries.
        #[error("FFmpeg Opus decoder not found")]
        CodecNotFound,

        /// FFmpeg returned an error during codec setup, decoding, or resampling.
        #[error("FFmpeg audio error: {0}")]
        Ffmpeg(#[from] ffmpeg_next::Error),

        /// No default audio output device is available on the host.
        #[error("No default audio output device available")]
        NoOutputDevice,

        /// `cpal` failed to query or build an audio output stream.
        #[error("Audio output error: {0}")]
        Output(String),

        /// Unsupported `cpal` device sample format.
        #[error("Unsupported audio output sample format: {0:?}")]
        UnsupportedSampleFormat(SampleFormat),

        /// Spawning the audio thread failed.
        #[error("Failed to spawn audio thread: {0}")]
        ThreadSpawn(#[from] io::Error),
    }

    fn ensure_ffmpeg_init() -> Result<(), AudioError> {
        let result = FFMPEG_INIT.get_or_init(|| ffmpeg_next::init().map_err(|e| e.to_string()));
        result.clone().map_err(AudioError::Init)
    }

    /// Bounded FIFO sample buffer keeping playback latency low while absorbing jitter.
    #[derive(Debug)]
    pub struct AudioRingBuffer {
        samples: VecDeque<f32>,
        max_samples: usize,
    }

    impl AudioRingBuffer {
        /// Create a ring buffer holding at most `max_samples` interleaved `f32` samples.
        #[must_use]
        pub fn new(max_samples: usize) -> Self {
            let cap = max_samples.max(1);
            Self {
                samples: VecDeque::with_capacity(cap),
                max_samples: cap,
            }
        }

        /// Create a ring buffer sized for roughly 200 ms of audio at `sample_rate` and `channels`.
        #[must_use]
        pub fn for_format(sample_rate: u32, channels: u16) -> Self {
            let per_sec = (sample_rate as usize).saturating_mul(usize::from(channels.max(1)));
            let max_samples = (per_sec * RING_BUFFER_WINDOW_MS / 1000).max(2048);
            Self::new(max_samples)
        }

        /// Push interleaved `f32` samples, dropping oldest samples if capacity is exceeded.
        pub fn push(&mut self, input: &[f32]) {
            if input.len() >= self.max_samples {
                self.samples.clear();
                let tail = &input[input.len() - self.max_samples..];
                self.samples.extend(tail.iter().copied());
                return;
            }
            let overflow = (self.samples.len() + input.len()).saturating_sub(self.max_samples);
            if overflow > 0 {
                self.samples.drain(..overflow);
            }
            self.samples.extend(input.iter().copied());
        }

        /// Fill `out` with queued samples (or silence on underrun).
        pub fn pop_into<S: FromSample<f32>>(&mut self, out: &mut [S]) {
            for slot in out {
                let sample = self.samples.pop_front().unwrap_or(0.0);
                *slot = S::from_sample_(sample.clamp(-1.0, 1.0));
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct ResamplerSpec {
        format: Sample,
        channels: u16,
        rate: u32,
    }

    /// Opus decoder backed by `ffmpeg-next` that resamples to packed `f32` PCM.
    pub struct OpusAudioDecoder {
        decoder: Option<decoder::Audio>,
        resampler: Option<(ResamplerSpec, ResamplerContext)>,
        decoded: AvAudioFrame,
        dst_rate: u32,
        dst_channels: u16,
    }

    impl OpusAudioDecoder {
        /// Create a new Opus decoder targeting interleaved `f32` output at `dst_rate` and `dst_channels`.
        ///
        /// # Errors
        /// Returns [`AudioError::Init`] or [`AudioError::CodecNotFound`] if FFmpeg/Opus is unavailable.
        pub fn new(dst_rate: u32, dst_channels: u16) -> Result<Self, AudioError> {
            ensure_ffmpeg_init()?;
            let _ = find_opus_codec()?;
            Ok(Self {
                decoder: None,
                resampler: None,
                decoded: AvAudioFrame::empty(),
                dst_rate: dst_rate.max(8_000),
                dst_channels: dst_channels.max(1),
            })
        }

        fn open_decoder(&mut self, extradata: Option<&[u8]>) -> Result<(), AudioError> {
            let codec = find_opus_codec()?;
            let mut context = codec::context::Context::new_with_codec(codec);
            if let Some(extra) = extradata
                && !extra.is_empty()
            {
                context.set_extradata(Some(extra));
            }
            self.decoder = Some(context.decoder().audio()?);
            Ok(())
        }

        /// Decode one `scrcpy` Opus config or media packet and append interleaved `f32` samples to `out`.
        ///
        /// # Errors
        /// Returns [`AudioError::Ffmpeg`] or [`AudioError::CodecNotFound`] if decoding fails.
        pub fn decode_packet(
            &mut self,
            packet: &MediaPacket,
            out: &mut Vec<f32>,
        ) -> Result<(), AudioError> {
            if packet.is_config {
                self.resampler = None;
                self.open_decoder(Some(&packet.data))?;
                return Ok(());
            }

            if self.decoder.is_none() {
                self.open_decoder(None)?;
            }

            let mut av_packet = AvPacket::copy(&packet.data);
            if let Some(pts) = packet.pts_us {
                av_packet.set_pts(i64::try_from(pts).ok());
            }

            if let Some(dec) = self.decoder.as_mut() {
                dec.send_packet(&av_packet)?;
            }
            self.drain_frames(out)
        }

        /// Signal EOF and flush any buffered decoded samples into `out`.
        ///
        /// # Errors
        /// Returns [`AudioError::Ffmpeg`] if flushing fails.
        pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), AudioError> {
            if let Some(dec) = self.decoder.as_mut() {
                dec.send_eof()?;
                self.drain_frames(out)?;
            }
            Ok(())
        }

        fn drain_frames(&mut self, out: &mut Vec<f32>) -> Result<(), AudioError> {
            while let Some(dec) = self.decoder.as_mut() {
                match dec.receive_frame(&mut self.decoded) {
                    Ok(()) => {}
                    Err(
                        ffmpeg_next::Error::Other {
                            errno: av_error::EAGAIN,
                        }
                        | ffmpeg_next::Error::Eof,
                    ) => break,
                    Err(err) => return Err(err.into()),
                }

                let src_format = self.decoded.format();
                let src_channels = self.decoded.channels().max(1);
                let src_rate = self.decoded.rate().max(1);
                let spec = ResamplerSpec {
                    format: src_format,
                    channels: src_channels,
                    rate: src_rate,
                };

                let dst_format = Sample::F32(sample::Type::Packed);
                let dst_layout = ChannelLayout::default(i32::from(self.dst_channels));
                let resampler = match self.resampler.as_mut() {
                    Some((cur, ctx)) if *cur == spec => ctx,
                    _ => {
                        let mut src_layout = self.decoded.channel_layout();
                        if src_layout.is_empty() {
                            src_layout = ChannelLayout::default(i32::from(src_channels));
                        }
                        let ctx = ResamplerContext::get(
                            src_format,
                            src_layout,
                            src_rate,
                            dst_format,
                            dst_layout,
                            self.dst_rate,
                        )?;
                        &mut self.resampler.insert((spec, ctx)).1
                    }
                };

                let out_capacity = (self.decoded.samples() * self.dst_rate as usize)
                    .div_ceil(src_rate as usize)
                    + 32;
                let mut out_frame = AvAudioFrame::new(dst_format, out_capacity, dst_layout);
                let delay = resampler.run(&self.decoded, &mut out_frame)?;
                if out_frame.samples() > 0 {
                    out.extend_from_slice(out_frame.plane::<f32>(0));
                }

                if delay.is_some_and(|d| d.output > 0) {
                    let mut extra = AvAudioFrame::new(dst_format, 256, dst_layout);
                    while resampler.flush(&mut extra).ok().flatten().is_some() {
                        if extra.samples() > 0 {
                            out.extend_from_slice(extra.plane::<f32>(0));
                        } else {
                            break;
                        }
                        extra = AvAudioFrame::new(dst_format, 256, dst_layout);
                    }
                    if extra.samples() > 0 {
                        out.extend_from_slice(extra.plane::<f32>(0));
                    }
                }
            }
            Ok(())
        }
    }

    fn find_opus_codec() -> Result<ffmpeg_next::Codec, AudioError> {
        decoder::find_by_name("libopus")
            .or_else(|| decoder::find(Id::OPUS))
            .ok_or(AudioError::CodecNotFound)
    }

    struct AudioOutput {
        _stream: Stream,
        sample_rate: u32,
        channels: u16,
        ring: Arc<Mutex<AudioRingBuffer>>,
    }

    impl AudioOutput {
        fn open_default() -> Result<Self, AudioError> {
            let host = cpal::default_host();
            let device = host
                .default_output_device()
                .ok_or(AudioError::NoOutputDevice)?;
            let supported = device
                .default_output_config()
                .map_err(|e| AudioError::Output(e.to_string()))?;

            let sample_format = supported.sample_format();
            let config: StreamConfig = supported.into();
            let sample_rate = config.sample_rate.0;
            let channels = config.channels;
            let ring = Arc::new(Mutex::new(AudioRingBuffer::for_format(
                sample_rate,
                channels,
            )));

            let stream = match sample_format {
                SampleFormat::F32 => build_typed_stream::<f32>(&device, &config, &ring)?,
                SampleFormat::I16 => build_typed_stream::<i16>(&device, &config, &ring)?,
                SampleFormat::U16 => build_typed_stream::<u16>(&device, &config, &ring)?,
                other => return Err(AudioError::UnsupportedSampleFormat(other)),
            };

            stream
                .play()
                .map_err(|e| AudioError::Output(e.to_string()))?;

            Ok(Self {
                _stream: stream,
                sample_rate,
                channels,
                ring,
            })
        }
    }

    fn build_typed_stream<S>(
        device: &cpal::Device,
        config: &StreamConfig,
        ring: &Arc<Mutex<AudioRingBuffer>>,
    ) -> Result<Stream, AudioError>
    where
        S: SizedSample + FromSample<f32>,
    {
        let ring_ref = Arc::clone(ring);
        device
            .build_output_stream(
                config,
                move |data: &mut [S], _: &cpal::OutputCallbackInfo| {
                    if let Ok(mut guard) = ring_ref.try_lock() {
                        guard.pop_into(data);
                    } else {
                        data.fill(S::EQUILIBRIUM);
                    }
                },
                |_| {},
                None,
            )
            .map_err(|e| AudioError::Output(e.to_string()))
    }

    /// Spawn a background thread that reads the `scrcpy` Opus audio stream and plays it via `cpal`.
    /// Any device-side disable/error or missing host audio output reports via `on_unavailable` and exits
    /// cleanly without failing the video session.
    ///
    /// # Errors
    /// Returns [`AudioError::ThreadSpawn`] if spawning the OS thread fails.
    pub fn spawn_audio_thread<F>(
        mut stream: TcpStream,
        cancel: Arc<AtomicBool>,
        on_unavailable: F,
    ) -> Result<JoinHandle<()>, AudioError>
    where
        F: Fn(String) + Send + 'static,
    {
        let handle = thread::Builder::new()
            .name("mirror-audio".to_owned())
            .spawn(move || {
                // Blocking socket reads match the video stream; cleanup_attempt_handles / request_stop
                // call shutdown(Shutdown::Both) on this socket to unblock immediately on stop.
                match protocol::read_audio_handshake(&mut stream) {
                    Ok(_) => {}
                    Err(ProtocolError::StreamDisabled) => {
                        on_unavailable(
                            "Device disabled audio forwarding (requires Android 11+).".to_owned(),
                        );
                        return;
                    }
                    Err(err) => {
                        if !cancel.load(Ordering::Relaxed) {
                            on_unavailable(format!("Audio stream unavailable: {err}"));
                        }
                        return;
                    }
                }

                let output = match AudioOutput::open_default() {
                    Ok(out) => out,
                    Err(err) => {
                        on_unavailable(format!("Desktop audio output unavailable: {err}"));
                        return;
                    }
                };

                let mut decoder = match OpusAudioDecoder::new(output.sample_rate, output.channels) {
                    Ok(dec) => dec,
                    Err(err) => {
                        on_unavailable(format!("Audio decoder unavailable: {err}"));
                        return;
                    }
                };

                let mut pcm = Vec::with_capacity(4096);
                while !cancel.load(Ordering::Relaxed) {
                    match protocol::read_audio_packet(&mut stream) {
                        Ok(None) => break,
                        Ok(Some(packet)) => {
                            pcm.clear();
                            if let Err(err) = decoder.decode_packet(&packet, &mut pcm) {
                                on_unavailable(format!("Audio decode stopped: {err}"));
                                break;
                            }
                            if !pcm.is_empty() {
                                let mut guard =
                                    output.ring.lock().unwrap_or_else(PoisonError::into_inner);
                                guard.push(&pcm);
                            }
                        }
                        Err(err) => {
                            if !cancel.load(Ordering::Relaxed) {
                                on_unavailable(format!("Audio stream ended: {err}"));
                            }
                            break;
                        }
                    }
                }
            })?;
        Ok(handle)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::process::{Command, Stdio};

        mod ring_buffer {
            use super::*;

            #[test]
            fn pops_samples_in_fifo_order_and_pads_underrun_with_silence() {
                let mut ring = AudioRingBuffer::new(8);
                ring.push(&[0.25, -0.5]);
                let mut out = [9.0_f32; 4];
                ring.pop_into(&mut out);
                assert_eq!(out, [0.25, -0.5, 0.0, 0.0]);
            }

            #[test]
            fn drops_oldest_samples_when_capacity_is_exceeded() {
                let mut ring = AudioRingBuffer::new(4);
                ring.push(&[0.1, 0.2, 0.3]);
                ring.push(&[0.4, 0.5, 0.6]);
                let mut out = [0.0_f32; 4];
                ring.pop_into(&mut out);
                assert_eq!(out, [0.3, 0.4, 0.5, 0.6]);
            }
        }

        mod opus_decoder {
            use super::*;

            fn encode_synthetic_opus_frame() -> Option<Vec<u8>> {
                let out = Command::new("ffmpeg")
                    .args([
                        "-hide_banner",
                        "-loglevel",
                        "error",
                        "-f",
                        "lavfi",
                        "-i",
                        "sine=frequency=440:sample_rate=48000:duration=0.04",
                        "-c:a",
                        "libopus",
                        "-f",
                        "data",
                        "pipe:1",
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .output()
                    .ok()?;
                if !out.status.success() || out.stdout.is_empty() {
                    return None;
                }
                Some(out.stdout)
            }

            #[test]
            fn decodes_opus_and_resamples_at_48k_and_96k() {
                let Some(opus_bytes) = encode_synthetic_opus_frame() else {
                    return;
                };
                for dst_rate in [48_000_u32, 96_000_u32] {
                    let mut dec = OpusAudioDecoder::new(dst_rate, 2).unwrap();
                    let mut pcm = Vec::new();
                    dec.decode_packet(
                        &MediaPacket {
                            pts_us: Some(0),
                            is_config: false,
                            is_key_frame: false,
                            data: opus_bytes.clone(),
                        },
                        &mut pcm,
                    )
                    .unwrap();
                    dec.finish(&mut pcm).unwrap();
                    assert!(
                        !pcm.is_empty(),
                        "expected decoded PCM samples at {dst_rate} Hz"
                    );
                }
            }
        }
    }
}

#[cfg(not(feature = "audio"))]
mod inner {
    use std::io;
    use std::net::TcpStream;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread::{self, JoinHandle};

    use thiserror::Error;

    /// Errors returned when audio forwarding is unavailable.
    #[derive(Debug, Error)]
    pub enum AudioError {
        /// Spawning the audio stub thread failed.
        #[error("Failed to spawn audio thread: {0}")]
        ThreadSpawn(#[from] io::Error),
    }

    /// Stub audio handler used when built without the `audio` feature (`cpal`).
    ///
    /// # Errors
    /// Returns [`AudioError::ThreadSpawn`] if spawning fails.
    pub fn spawn_audio_thread<F>(
        _stream: TcpStream,
        _cancel: Arc<AtomicBool>,
        on_unavailable: F,
    ) -> Result<JoinHandle<()>, AudioError>
    where
        F: Fn(String) + Send + 'static,
    {
        Ok(thread::Builder::new()
            .name("mirror-audio-stub".to_owned())
            .spawn(move || {
                on_unavailable("Desktop audio support was disabled at build time.".to_owned());
            })?)
    }
}

pub use inner::{AudioError, spawn_audio_thread};
#[cfg(feature = "audio")]
pub use inner::{AudioRingBuffer, OpusAudioDecoder};
