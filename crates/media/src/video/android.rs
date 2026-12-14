use std::time::Duration;

use ::openh264::decoder::Decoder as OpenH264Decoder;
use ::openh264::formats::YUVSource;
use ndk::media::media_codec::{
    DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection,
};
use ndk::media::media_format::MediaFormat;

use super::{BufferPool, CpuImage, FrameImage, Matrix, PixelLayout, Plane, VideoFrame};
use crate::MediaError;

const AVC_MIME: &str = "video/avc";
const COLOR_FORMAT_KEY: &str = "color-format";
const HEIGHT_KEY: &str = "height";
const MIME_KEY: &str = "mime";
const SLICE_HEIGHT_KEY: &str = "slice-height";
const STRIDE_KEY: &str = "stride";
const WIDTH_KEY: &str = "width";
const COLOR_FORMAT_PLANAR: i32 = 19;
const COLOR_FORMAT_SEMIPLANAR: i32 = 21;
const COLOR_FORMAT_FLEXIBLE: i32 = 0x7F42_0888;

#[derive(Clone, Copy)]
struct OutputLayout {
    width: usize,
    height: usize,
    stride: usize,
    slice_height: usize,
    color_format: i32,
}

fn media_error(stage: &str, error: ndk::media_error::MediaError) -> MediaError {
    MediaError::Decode(format!("MediaCodec {stage}: {error:?}"))
}

fn init_error(stage: &str, error: ndk::media_error::MediaError) -> MediaError {
    MediaError::Init(format!("MediaCodec {stage}: {error:?}"))
}

pub struct VideoDecoder {
    hardware: Option<HardwareDecoder>,
    software: Option<SoftwareDecoder>,
    pool: BufferPool,
}

impl VideoDecoder {
    pub fn new(width: u32, height: u32, force_software: bool) -> Result<Self, MediaError> {
        let pool = BufferPool::default();
        let hardware = if force_software {
            None
        } else {
            match HardwareDecoder::new(width, height, pool.clone()) {
                Ok(decoder) => Some(decoder),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "hardware H.264 decoder unavailable; using OpenH264"
                    );
                    None
                }
            }
        };
        let software = if hardware.is_none() {
            Some(SoftwareDecoder::new(pool.clone())?)
        } else {
            None
        };
        Ok(Self {
            hardware,
            software,
            pool,
        })
    }

    pub fn backend(&self) -> &'static str {
        if self.hardware.is_some() {
            "MediaCodec (hardware)"
        } else {
            "Software (OpenH264)"
        }
    }

    pub fn is_hardware(&self) -> bool {
        self.hardware.is_some()
    }

    pub fn decode(
        &mut self,
        data: &[u8],
        pts: i64,
        keyframe: bool,
    ) -> Result<Option<VideoFrame>, MediaError> {
        let mut hardware_failure = None;
        if let Some(hardware) = self.hardware.as_mut() {
            match hardware.decode(data, pts, keyframe) {
                Ok(frame) => return Ok(frame),
                Err(error) => {
                    if hardware.consecutive_errors >= 8 {
                        hardware_failure = Some(error);
                    } else {
                        return Err(error);
                    }
                }
            }
        }
        if let Some(error) = hardware_failure {
            tracing::warn!(
                %error,
                "hardware H.264 decode failed repeatedly; falling back to OpenH264"
            );
            self.hardware = None;
            self.software = Some(SoftwareDecoder::new(self.pool.clone())?);
            return Err(error);
        }
        match self.software.as_mut() {
            Some(software) => software.decode(data, pts, keyframe),
            None => Err(MediaError::Decode("no video decoder available".into())),
        }
    }

    pub fn needs_keyframe(&self) -> bool {
        match (&self.hardware, &self.software) {
            (Some(hardware), _) => hardware.keyframe_needed,
            (_, Some(software)) => software.keyframe_needed,
            _ => true,
        }
    }

    pub fn consecutive_errors(&self) -> u32 {
        match (&self.hardware, &self.software) {
            (Some(hardware), _) => hardware.consecutive_errors,
            (_, Some(software)) => software.consecutive_errors,
            _ => 0,
        }
    }
}

struct HardwareDecoder {
    codec: MediaCodec,
    pool: BufferPool,
    keyframe_needed: bool,
    consecutive_errors: u32,
    width: usize,
    height: usize,
    stride: usize,
    slice_height: usize,
    color_format: i32,
    format_known: bool,
}

impl HardwareDecoder {
    fn new(width: u32, height: u32, pool: BufferPool) -> Result<Self, MediaError> {
        let width_i32 =
            i32::try_from(width).map_err(|_| MediaError::Init("video width too large".into()))?;
        let height_i32 =
            i32::try_from(height).map_err(|_| MediaError::Init("video height too large".into()))?;
        let mut format = MediaFormat::new();
        format.set_str(MIME_KEY, AVC_MIME);
        format.set_i32(WIDTH_KEY, width_i32);
        format.set_i32(HEIGHT_KEY, height_i32);
        format.set_i32("low-latency", 1);
        format.set_i32("vdec-lowlatency", 1);
        format.set_i32("operating-rate", 120);
        format.set_i32("priority", 0);
        format.set_i32("color-format", COLOR_FORMAT_SEMIPLANAR);
        format.set_i32("frame-rate", 60);
        format.set_i32("max-input-size", width_i32 * height_i32 * 2);
        let codec = MediaCodec::from_decoder_type(AVC_MIME)
            .ok_or_else(|| MediaError::Init("MediaCodec has no H.264 decoder".into()))?;
        codec
            .configure(&format, None, MediaCodecDirection::Decoder)
            .map_err(|error| init_error("configure", error))?;
        codec.start().map_err(|error| init_error("start", error))?;
        tracing::info!(width, height, "hardware H.264 decoder opened");
        Ok(Self {
            codec,
            pool,
            keyframe_needed: true,
            consecutive_errors: 0,
            width: width as usize,
            height: height as usize,
            stride: width as usize,
            slice_height: height as usize,
            color_format: COLOR_FORMAT_SEMIPLANAR,
            format_known: false,
        })
    }

    fn decode(
        &mut self,
        data: &[u8],
        pts: i64,
        keyframe: bool,
    ) -> Result<Option<VideoFrame>, MediaError> {
        if self.keyframe_needed && !keyframe {
            return Ok(None);
        }
        match self.queue(data, pts) {
            Ok(queued) => {
                if !queued && !keyframe {
                    self.keyframe_needed = true;
                }
                if queued && keyframe {
                    self.keyframe_needed = false;
                }
                let drained = self.drain(pts, queued);
                if drained.is_err() {
                    self.keyframe_needed = true;
                }
                match drained {
                    Ok(frame) => {
                        self.consecutive_errors = 0;
                        Ok(frame)
                    }
                    Err(error) => {
                        self.consecutive_errors += 1;
                        Err(error)
                    }
                }
            }
            Err(error) => {
                self.keyframe_needed = true;
                self.consecutive_errors += 1;
                Err(error)
            }
        }
    }

    fn queue(&mut self, data: &[u8], pts: i64) -> Result<bool, MediaError> {
        let mut input = match self
            .codec
            .dequeue_input_buffer(Duration::from_millis(5))
            .map_err(|error| media_error("dequeue input", error))?
        {
            DequeuedInputBufferResult::Buffer(buffer) => buffer,
            DequeuedInputBufferResult::TryAgainLater => {
                tracing::warn!("MediaCodec had no input buffer; dropping encoded frame");
                return Ok(false);
            }
        };
        let buffer = input.buffer_mut();
        if buffer.len() < data.len() {
            return Err(MediaError::Decode(format!(
                "MediaCodec input buffer {} smaller than frame {}",
                buffer.len(),
                data.len()
            )));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr(),
                buffer.as_mut_ptr().cast::<u8>(),
                data.len(),
            );
        }
        let time = (pts.max(0) as u64).saturating_mul(1000) / 90;
        self.codec
            .queue_input_buffer(input, 0, data.len(), time, 0)
            .map_err(|error| media_error("queue input", error))?;
        Ok(true)
    }

    fn drain(&mut self, pts: i64, wait: bool) -> Result<Option<VideoFrame>, MediaError> {
        let mut frame = None;
        let mut timeout = if wait {
            Duration::from_millis(8)
        } else {
            Duration::ZERO
        };
        loop {
            match self
                .codec
                .dequeue_output_buffer(timeout)
                .map_err(|error| media_error("dequeue output", error))?
            {
                DequeuedOutputBufferInfoResult::Buffer(buffer) => {
                    let info = *buffer.info();
                    timeout = Duration::ZERO;
                    if !self.format_known {
                        let layout = self.read_layout()?;
                        self.width = layout.width;
                        self.height = layout.height;
                        self.stride = layout.stride;
                        self.slice_height = layout.slice_height;
                        self.color_format = layout.color_format;
                        self.format_known = true;
                        tracing::info!(
                            width = layout.width,
                            height = layout.height,
                            stride = layout.stride,
                            slice_height = layout.slice_height,
                            color_format = layout.color_format,
                            "MediaCodec output format"
                        );
                    }
                    if info.size() > 0 {
                        frame = Some(self.frame_from_buffer(
                            buffer.buffer(),
                            info.offset(),
                            info.size(),
                            pts,
                        )?);
                    }
                    self.codec
                        .release_output_buffer(buffer, false)
                        .map_err(|error| media_error("release output", error))?;
                }
                DequeuedOutputBufferInfoResult::OutputFormatChanged => {
                    let layout = self.read_layout()?;
                    self.width = layout.width;
                    self.height = layout.height;
                    self.stride = layout.stride;
                    self.slice_height = layout.slice_height;
                    self.color_format = layout.color_format;
                    self.format_known = true;
                    tracing::info!(
                        width = layout.width,
                        height = layout.height,
                        stride = layout.stride,
                        slice_height = layout.slice_height,
                        color_format = layout.color_format,
                        "MediaCodec output format"
                    );
                }
                DequeuedOutputBufferInfoResult::OutputBuffersChanged => {}
                DequeuedOutputBufferInfoResult::TryAgainLater => break,
            }
        }
        Ok(frame)
    }

    fn read_layout(&self) -> Result<OutputLayout, MediaError> {
        let format = self.codec.output_format();
        let color_format = format
            .i32(COLOR_FORMAT_KEY)
            .unwrap_or(COLOR_FORMAT_SEMIPLANAR);
        let width = format
            .i32(WIDTH_KEY)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(self.width)
            .max(1);
        let height = format
            .i32(HEIGHT_KEY)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(self.height)
            .max(1);
        let stride = format
            .i32(STRIDE_KEY)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(width)
            .max(width);
        let slice_height = format
            .i32(SLICE_HEIGHT_KEY)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(height)
            .max(height);
        Ok(OutputLayout {
            width,
            height,
            stride,
            slice_height,
            color_format,
        })
    }

    fn frame_from_buffer(
        &self,
        buffer: &[u8],
        offset: i32,
        size: i32,
        pts: i64,
    ) -> Result<VideoFrame, MediaError> {
        let width = self.width;
        let height = self.height;
        if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(MediaError::Decode(format!(
                "unsupported decoded size {width}x{height}"
            )));
        }
        let start = usize::try_from(offset)
            .map_err(|_| MediaError::Decode("negative output offset".into()))?;
        let length =
            usize::try_from(size).map_err(|_| MediaError::Decode("negative output size".into()))?;
        let end = start
            .checked_add(length)
            .ok_or_else(|| MediaError::Decode("output range overflow".into()))?;
        let source = buffer
            .get(start..end)
            .ok_or_else(|| MediaError::Decode("output buffer range invalid".into()))?;
        let stride = self.stride;
        let slice_height = self.slice_height;
        let chroma_width = width / 2;
        let chroma_height = height / 2;
        let y_bytes = stride * slice_height;
        let (layout, planes, plane_count, total) = match self.color_format {
            COLOR_FORMAT_PLANAR => {
                let chroma_stride = stride / 2;
                let chroma_bytes = chroma_stride * (slice_height / 2);
                (
                    PixelLayout::Yuv420p,
                    [
                        Plane {
                            offset: 0,
                            stride,
                            width: width as u32,
                            height: height as u32,
                        },
                        Plane {
                            offset: y_bytes,
                            stride: chroma_stride,
                            width: chroma_width as u32,
                            height: chroma_height as u32,
                        },
                        Plane {
                            offset: y_bytes + chroma_bytes,
                            stride: chroma_stride,
                            width: chroma_width as u32,
                            height: chroma_height as u32,
                        },
                    ],
                    3,
                    y_bytes + chroma_bytes * 2,
                )
            }
            COLOR_FORMAT_SEMIPLANAR | COLOR_FORMAT_FLEXIBLE => {
                let chroma_stride = stride;
                let chroma_bytes = chroma_stride * (slice_height / 2);
                (
                    PixelLayout::Nv12,
                    [
                        Plane {
                            offset: 0,
                            stride,
                            width: width as u32,
                            height: height as u32,
                        },
                        Plane {
                            offset: y_bytes,
                            stride: chroma_stride,
                            width: chroma_width as u32,
                            height: (chroma_height as u32).max(1),
                        },
                        Plane::default(),
                    ],
                    2,
                    y_bytes + chroma_bytes,
                )
            }
            other => {
                return Err(MediaError::Decode(format!(
                    "unsupported MediaCodec color format {other}"
                )));
            }
        };
        if source.len() < total {
            return Err(MediaError::Decode(format!(
                "output buffer {} smaller than frame {total}",
                source.len()
            )));
        }
        let mut data = self.pool.get(total);
        data.extend_from_slice(&source[..total]);
        Ok(VideoFrame {
            width: width as u32,
            height: height as u32,
            full_range: false,
            matrix: Matrix::Bt709,
            pts,
            image: FrameImage::Cpu(CpuImage::new(
                layout,
                data,
                planes,
                plane_count,
                Some(self.pool.clone()),
            )),
        })
    }
}

impl Drop for HardwareDecoder {
    fn drop(&mut self) {
        let _ = self.codec.stop();
    }
}

struct SoftwareDecoder {
    decoder: OpenH264Decoder,
    pool: BufferPool,
    consecutive_errors: u32,
    keyframe_needed: bool,
}

impl SoftwareDecoder {
    fn new(pool: BufferPool) -> Result<Self, MediaError> {
        Ok(Self {
            decoder: OpenH264Decoder::new()
                .map_err(|error| MediaError::Init(format!("OpenH264: {error}")))?,
            pool,
            consecutive_errors: 0,
            keyframe_needed: true,
        })
    }

    fn decode(
        &mut self,
        data: &[u8],
        pts: i64,
        keyframe: bool,
    ) -> Result<Option<VideoFrame>, MediaError> {
        if self.keyframe_needed && !keyframe {
            return Ok(None);
        }
        match self.decoder.decode(data) {
            Ok(Some(yuv)) => {
                if keyframe {
                    self.keyframe_needed = false;
                }
                self.consecutive_errors = 0;
                let (width, height) = yuv.dimensions();
                let (y_stride, u_stride, v_stride) = yuv.strides();
                let chroma_width = width / 2;
                let chroma_height = height / 2;
                let total = y_stride * height + u_stride * chroma_height + v_stride * chroma_height;
                let mut data = self.pool.get(total);
                data.extend_from_slice(yuv.y());
                let u_offset = y_stride * height;
                data.extend_from_slice(yuv.u());
                let v_offset = u_offset + u_stride * chroma_height;
                data.extend_from_slice(yuv.v());
                let planes = [
                    Plane {
                        offset: 0,
                        stride: y_stride,
                        width: width as u32,
                        height: height as u32,
                    },
                    Plane {
                        offset: u_offset,
                        stride: u_stride,
                        width: chroma_width as u32,
                        height: chroma_height as u32,
                    },
                    Plane {
                        offset: v_offset,
                        stride: v_stride,
                        width: chroma_width as u32,
                        height: chroma_height as u32,
                    },
                ];
                Ok(Some(VideoFrame {
                    width: width as u32,
                    height: height as u32,
                    full_range: false,
                    matrix: Matrix::Bt709,
                    pts,
                    image: FrameImage::Cpu(CpuImage::new(
                        PixelLayout::Yuv420p,
                        data,
                        planes,
                        3,
                        Some(self.pool.clone()),
                    )),
                }))
            }
            Ok(None) => Ok(None),
            Err(error) => {
                self.keyframe_needed = true;
                self.consecutive_errors += 1;
                Err(MediaError::Decode(format!("OpenH264: {error}")))
            }
        }
    }
}
