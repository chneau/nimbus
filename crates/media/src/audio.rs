use crate::MediaError;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
pub const FRAME_MS: u32 = 20;
pub const FRAME_SAMPLES: usize = 960;

pub struct OpusEncoder {
    inner: opus_pure::OpusEncoder,
    channels: usize,
    packet: Vec<u8>,
}

impl OpusEncoder {
    pub fn new(channels: u32) -> Result<Self, MediaError> {
        let channels = usize::try_from(channels)
            .map_err(|_| MediaError::Init("opus: invalid channel count".into()))?;
        if channels != 1 && channels != 2 {
            return Err(MediaError::Init(format!(
                "opus: unsupported channel count {channels}"
            )));
        }
        let mut inner =
            opus_pure::OpusEncoder::new(SAMPLE_RATE as i32, channels, opus_pure::Application::Voip)
                .map_err(|e| MediaError::Init(format!("opus: {e}")))?;
        inner.bitrate_bps = 64_000;
        Ok(Self {
            inner,
            channels,
            packet: vec![0u8; opus_pure::MAX_PACKET_BYTES],
        })
    }

    pub fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), MediaError> {
        let expected = FRAME_SAMPLES * self.channels;
        if pcm.len() < expected {
            return Err(MediaError::Encode(format!(
                "opus: expected {expected} samples, got {}",
                pcm.len()
            )));
        }
        let n = self
            .inner
            .encode(&pcm[..expected], FRAME_SAMPLES, &mut self.packet)
            .map_err(|e| MediaError::Encode(format!("opus: {e}")))?;
        out.clear();
        out.extend_from_slice(&self.packet[..n]);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod opus_decoder_impl {
    use std::ptr;
    use std::slice;

    use ffmpeg_sys_next as ff;

    use super::{CHANNELS, SAMPLE_RATE};
    use crate::{MediaError, av_err, init_ffmpeg};

    pub struct OpusDecoder {
        ctx: *mut ff::AVCodecContext,
        pkt: *mut ff::AVPacket,
        frame: *mut ff::AVFrame,
        pad: Vec<u8>,
    }

    impl OpusDecoder {
        pub fn new() -> Result<Self, MediaError> {
            init_ffmpeg();
            unsafe {
                let codec = ff::avcodec_find_decoder(ff::AVCodecID::AV_CODEC_ID_OPUS);
                if codec.is_null() {
                    return Err(MediaError::Init("no Opus decoder in FFmpeg".into()));
                }
                let mut ctx = ff::avcodec_alloc_context3(codec);
                if ctx.is_null() {
                    return Err(MediaError::Init("avcodec_alloc_context3 failed".into()));
                }
                (*ctx).sample_rate = SAMPLE_RATE as i32;
                (*ctx).request_sample_fmt = ff::AVSampleFormat::AV_SAMPLE_FMT_FLTP;
                ff::av_channel_layout_default(&mut (*ctx).ch_layout, CHANNELS as i32);
                let ret = ff::avcodec_open2(ctx, codec, ptr::null_mut());
                if ret < 0 {
                    ff::avcodec_free_context(&mut ctx);
                    return Err(MediaError::Init(format!(
                        "avcodec_open2 failed: {}",
                        av_err(ret)
                    )));
                }
                let pkt = ff::av_packet_alloc();
                let frame = ff::av_frame_alloc();
                if pkt.is_null() || frame.is_null() {
                    ff::av_packet_free(&mut { pkt });
                    ff::av_frame_free(&mut { frame });
                    ff::avcodec_free_context(&mut ctx);
                    return Err(MediaError::Init("audio decoder allocation failed".into()));
                }
                Ok(Self {
                    ctx,
                    pkt,
                    frame,
                    pad: Vec::with_capacity(4096),
                })
            }
        }

        pub fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<usize, MediaError> {
            self.pad.clear();
            self.pad.extend_from_slice(data);
            self.pad
                .resize(data.len() + ff::AV_INPUT_BUFFER_PADDING_SIZE as usize, 0);
            unsafe {
                let pkt = self.pkt;
                (*pkt).data = self.pad.as_mut_ptr();
                (*pkt).size = data.len() as i32;
                let ret = ff::avcodec_send_packet(self.ctx, pkt);
                (*pkt).data = ptr::null_mut();
                (*pkt).size = 0;
                if ret < 0 {
                    return Err(MediaError::Decode(av_err(ret)));
                }
                let mut samples = 0;
                loop {
                    let ret = ff::avcodec_receive_frame(self.ctx, self.frame);
                    if ret == ff::AVERROR(libc::EAGAIN) || ret == ff::AVERROR_EOF {
                        return Ok(samples);
                    }
                    if ret < 0 {
                        ff::av_frame_unref(self.frame);
                        return Err(MediaError::Decode(av_err(ret)));
                    }
                    let frame = &*self.frame;
                    if frame.format != ff::AVSampleFormat::AV_SAMPLE_FMT_FLTP as i32
                        || frame.ch_layout.nb_channels != CHANNELS as i32
                    {
                        ff::av_frame_unref(self.frame);
                        return Err(MediaError::Decode(
                            "opus: unexpected decoder sample format".into(),
                        ));
                    }
                    let count = frame.nb_samples as usize;
                    if frame.data[0].is_null() || frame.data[1].is_null() {
                        ff::av_frame_unref(self.frame);
                        return Err(MediaError::Decode("opus: missing channel data".into()));
                    }
                    let left = slice::from_raw_parts(frame.data[0] as *const f32, count);
                    let right = slice::from_raw_parts(frame.data[1] as *const f32, count);
                    out.reserve(count * 2);
                    for (&l, &r) in left.iter().zip(right) {
                        out.push(l);
                        out.push(r);
                    }
                    samples += count;
                    ff::av_frame_unref(self.frame);
                }
            }
        }
    }

    impl Drop for OpusDecoder {
        fn drop(&mut self) {
            unsafe {
                ff::av_frame_free(&mut self.frame);
                ff::av_packet_free(&mut self.pkt);
                ff::avcodec_free_context(&mut self.ctx);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod opus_decoder_impl {
    use super::{CHANNELS, SAMPLE_RATE};
    use crate::MediaError;

    pub struct OpusDecoder {
        inner: opus_decoder::OpusDecoder,
        buf: Vec<f32>,
    }

    impl OpusDecoder {
        pub fn new() -> Result<Self, MediaError> {
            let inner = opus_decoder::OpusDecoder::new(SAMPLE_RATE, CHANNELS as usize)
                .map_err(|e| MediaError::Init(format!("opus: {e:?}")))?;
            let max = inner.max_frame_size_per_channel() * CHANNELS as usize;
            Ok(Self {
                inner,
                buf: vec![0.0; max],
            })
        }

        pub fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<usize, MediaError> {
            let n = self
                .inner
                .decode_float(data, &mut self.buf, false)
                .map_err(|e| MediaError::Decode(format!("opus: {e:?}")))?;
            out.extend_from_slice(&self.buf[..n * CHANNELS as usize]);
            Ok(n)
        }
    }
}

pub use opus_decoder_impl::OpusDecoder;
