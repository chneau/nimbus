use ::openh264::decoder::Decoder as OpenH264Decoder;
use ::openh264::formats::YUVSource;

use super::{BufferPool, CpuImage, FrameImage, Matrix, PixelLayout, Plane, VideoFrame};
use crate::MediaError;

pub struct VideoDecoder {
    decoder: OpenH264Decoder,
    pool: BufferPool,
    consecutive_errors: u32,
    keyframe_needed: bool,
}

impl VideoDecoder {
    pub fn new(_width: u32, _height: u32, _force_software: bool) -> Result<Self, MediaError> {
        Ok(Self {
            decoder: OpenH264Decoder::new()
                .map_err(|error| MediaError::Init(format!("OpenH264: {error}")))?,
            pool: BufferPool::default(),
            consecutive_errors: 0,
            keyframe_needed: true,
        })
    }

    pub fn backend(&self) -> &'static str {
        "Software (OpenH264)"
    }

    pub fn is_hardware(&self) -> bool {
        false
    }

    pub fn decode(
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

    pub fn needs_keyframe(&self) -> bool {
        self.keyframe_needed
    }

    pub fn consecutive_errors(&self) -> u32 {
        self.consecutive_errors
    }
}
