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
