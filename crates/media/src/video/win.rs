use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr;
use std::slice;

use ::openh264::decoder::Decoder as OpenH264Decoder;
use ::openh264::formats::YUVSource;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer, IMFActivate, IMFMediaType, IMFSample,
    IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFSTARTUP_NOSOCKET,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_INFO,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use super::{BufferPool, CpuImage, Matrix, PixelLayout, Plane, VideoFrame};
use crate::MediaError;

const MFMEDIA_TYPE_VIDEO: GUID = GUID::from_u128(0x7364_6976_0000_0010_8000_00aa00389b71);

enum Backend {
    MediaFoundation(MediaFoundationDecoder),
    OpenH264(OpenH264Decoder),
}

pub struct VideoDecoder {
    backend: Backend,
    pool: BufferPool,
    consecutive_errors: u32,
    keyframe_needed: bool,
}

impl VideoDecoder {
    pub fn new(width: u32, height: u32, force_software: bool) -> Result<Self, MediaError> {
        let backend = if force_software {
            Backend::OpenH264(open_openh264()?)
        } else {
            match MediaFoundationDecoder::new(width, height) {
                Ok(decoder) => Backend::MediaFoundation(decoder),
                Err(error) => {
                    tracing::warn!(%error, "Media Foundation decoder unavailable; using OpenH264");
                    Backend::OpenH264(open_openh264()?)
                }
            }
        };
        Ok(Self {
            backend,
            pool: BufferPool::default(),
            consecutive_errors: 0,
            keyframe_needed: true,
        })
    }

    pub fn backend(&self) -> &'static str {
        match &self.backend {
            Backend::MediaFoundation(_) => "Hardware (Media Foundation, low latency)",
            Backend::OpenH264(_) => "Software (OpenH264)",
        }
    }

    pub fn is_hardware(&self) -> bool {
        matches!(&self.backend, Backend::MediaFoundation(_))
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
        match self.decode_inner(data, pts) {
            Ok(frame) => {
                if keyframe {
                    self.keyframe_needed = false;
                }
                if frame.is_some() {
                    self.consecutive_errors = 0;
                }
                Ok(frame)
            }
            Err(error) => {
                self.keyframe_needed = true;
                self.consecutive_errors += 1;
                Err(error)
            }
        }
    }

    pub fn needs_keyframe(&self) -> bool {
        self.keyframe_needed
    }

    pub fn consecutive_errors(&self) -> u32 {
        self.consecutive_errors
    }

    fn decode_inner(&mut self, data: &[u8], pts: i64) -> Result<Option<VideoFrame>, MediaError> {
        match &mut self.backend {
            Backend::MediaFoundation(decoder) => {
                let frame = decoder.decode(data, pts)?;
                frame
                    .map(|frame| self.from_media_foundation(frame))
                    .transpose()
            }
            Backend::OpenH264(decoder) => {
                let yuv = decoder
                    .decode(data)
                    .map_err(|error| MediaError::Decode(format!("OpenH264: {error}")))?;
                let Some(yuv) = yuv else {
                    return Ok(None);
                };
                let (width, height) = yuv.dimensions();
                let (y_stride, u_stride, v_stride) = yuv.strides();
                let chroma_width = width / 2;
                let chroma_height = height / 2;
                let total = y_stride * height + u_stride * chroma_height + v_stride * chroma_height;
                let mut data = self.pool.get(total);
                data.extend_from_slice(yuv.y());
                let y_offset = 0;
                let u_offset = y_stride * height;
                data.extend_from_slice(yuv.u());
                let v_offset = u_offset + u_stride * chroma_height;
                data.extend_from_slice(yuv.v());
                let planes = [
                    Plane {
                        offset: y_offset,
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
                    image: super::FrameImage::Cpu(CpuImage::new(
                        PixelLayout::Yuv420p,
                        data,
                        planes,
                        3,
                        Some(self.pool.clone()),
                    )),
                }))
            }
        }
    }

    fn from_media_foundation(&self, frame: MediaFoundationFrame) -> Result<VideoFrame, MediaError> {
        let width = frame.width;
        let height = frame.height;
        let total = width as usize * height as usize * 3 / 2;
        if frame.data.len() != total {
            return Err(MediaError::Decode(format!(
                "Media Foundation returned {} bytes for {width}x{height} NV12",
                frame.data.len()
            )));
        }
        let mut data = self.pool.get(total);
        data.extend_from_slice(&frame.data);
        let planes = [
            Plane {
                offset: 0,
                stride: width as usize,
                width,
                height,
            },
            Plane {
                offset: width as usize * height as usize,
                stride: width as usize,
                width: width / 2,
                height: height / 2,
            },
            Plane::default(),
        ];
        Ok(VideoFrame {
            width,
            height,
            full_range: false,
            matrix: Matrix::Bt709,
            pts: frame.pts,
            image: super::FrameImage::Cpu(CpuImage::new(
                PixelLayout::Nv12,
                data,
                planes,
                2,
                Some(self.pool.clone()),
            )),
        })
    }
}

struct MediaFoundationFrame {
    data: Vec<u8>,
    width: u32,
    height: u32,
    pts: i64,
}

struct MfSession;

impl MfSession {
    fn new() -> Result<Self, String> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|error| format!("CoInitializeEx failed: {error}"))?;
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
                CoUninitialize();
                return Err(format!("MFStartup failed: {error}"));
            }
        }
        Ok(Self)
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

struct MediaFoundationDecoder {
    transform: IMFTransform,
    width: u32,
    height: u32,
    output_info: MFT_OUTPUT_STREAM_INFO,
    submitted: BTreeMap<i64, i64>,
    _session: MfSession,
}

impl MediaFoundationDecoder {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
            return Err(format!("invalid NV12 decoder size {width}x{height}"));
        }
        let session = MfSession::new()?;
        unsafe {
            let input_type = create_video_type(MFVideoFormat_H264, width, height)?;
            let output_type = create_video_type(MFVideoFormat_NV12, width, height)?;
            let transform = activate_decoder(&input_type, &output_type)?;
            transform
                .SetInputType(0, &input_type, 0)
                .map_err(|error| format!("SetInputType failed: {error}"))?;
            transform
                .SetOutputType(0, &output_type, 0)
                .map_err(|error| format!("SetOutputType failed: {error}"))?;
            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let value = VARIANT::from(true);
                if let Err(error) = api.SetValue(&CODECAPI_AVLowLatencyMode, &value) {
                    tracing::debug!(%error, "Media Foundation low-latency mode unsupported");
                }
            }
            if let Ok(attributes) = transform.GetAttributes()
                && let Err(error) = attributes.SetUINT32(&MF_LOW_LATENCY, 1)
            {
                tracing::debug!(%error, "Media Foundation transform rejected low latency");
            }
            let output_info = transform
                .GetOutputStreamInfo(0)
                .map_err(|error| format!("GetOutputStreamInfo failed: {error}"))?;
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Ok(Self {
                transform,
                width,
                height,
                output_info,
                submitted: BTreeMap::new(),
                _session: session,
            })
        }
    }

    fn decode(
        &mut self,
        data: &[u8],
        pts: i64,
    ) -> Result<Option<MediaFoundationFrame>, MediaError> {
        let sample_time = pts.max(0).saturating_mul(10);
        let sample = unsafe {
            create_input_sample(data, sample_time)
                .map_err(|error| MediaError::Decode(format!("Media Foundation: {error}")))?
        };
        unsafe {
            if self.transform.ProcessInput(0, &sample, 0).is_err() {
                let frames = self.collect_output()?;
                self.transform
                    .ProcessInput(0, &sample, 0)
                    .map_err(|error| {
                        MediaError::Decode(format!("Media Foundation ProcessInput: {error}"))
                    })?;
                self.submitted.insert(sample_time, pts);
                return Ok(frames.into_iter().last());
            }
            self.submitted.insert(sample_time, pts);
            Ok(self.collect_output()?.into_iter().last())
        }
    }

    unsafe fn collect_output(&mut self) -> Result<Vec<MediaFoundationFrame>, MediaError> {
        let mut frames = Vec::new();
        loop {
            let provides_samples =
                self.output_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let sample = if provides_samples {
                None
            } else {
                let size = self
                    .output_info
                    .cbSize
                    .max(self.width.saturating_mul(self.height).saturating_mul(3) / 2);
                Some(unsafe {
                    create_empty_sample(size as usize)
                        .map_err(|error| MediaError::Decode(format!("Media Foundation: {error}")))?
                })
            };
            let mut output = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            let result = unsafe {
                self.transform
                    .ProcessOutput(0, slice::from_mut(&mut output), &raw mut status)
            };
            let sample = unsafe { std::mem::ManuallyDrop::take(&mut output.pSample) };
            let _events = unsafe { std::mem::ManuallyDrop::take(&mut output.pEvents) };
            match result {
                Ok(()) => {
                    if let Some(sample) = sample {
                        frames.push(unsafe {
                            extract_frame(&sample, self.width, self.height, &mut self.submitted)?
                        });
                    }
                }
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.renegotiate_output()?;
                }
                Err(error) => {
                    return Err(MediaError::Decode(format!(
                        "Media Foundation ProcessOutput: {error}"
                    )));
                }
            }
        }
        Ok(frames)
    }

    fn renegotiate_output(&mut self) -> Result<(), MediaError> {
        unsafe {
            let mut index = 0;
            loop {
                let media_type = match self.transform.GetOutputAvailableType(0, index) {
                    Ok(media_type) => media_type,
                    Err(error) => {
                        return Err(MediaError::Decode(format!(
                            "Media Foundation output renegotiation failed: {error}"
                        )));
                    }
                };
                let subtype = media_type
                    .GetGUID(&MF_MT_SUBTYPE)
                    .map_err(|error| MediaError::Decode(format!("Media Foundation: {error}")))?;
                if subtype == MFVideoFormat_NV12 {
                    let size = media_type.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|error| {
                        MediaError::Decode(format!("Media Foundation: {error}"))
                    })?;
                    if size != 0 {
                        self.width = (size >> 32) as u32;
                        self.height = size as u32;
                    }
                    self.transform
                        .SetOutputType(0, &media_type, 0)
                        .map_err(|error| {
                            MediaError::Decode(format!("Media Foundation SetOutputType: {error}"))
                        })?;
                    self.output_info = self.transform.GetOutputStreamInfo(0).map_err(|error| {
                        MediaError::Decode(format!("Media Foundation GetOutputStreamInfo: {error}"))
                    })?;
                    return Ok(());
                }
                index += 1;
            }
        }
    }
}

unsafe fn activate_decoder(
    input_type: &IMFMediaType,
    output_type: &IMFMediaType,
) -> Result<IMFTransform, String> {
    let input = register_type_info(
        unsafe { input_type.GetGUID(&MF_MT_SUBTYPE) }.map_err(|error| error.to_string())?,
    );
    let output = register_type_info(
        unsafe { output_type.GetGUID(&MF_MT_SUBTYPE) }.map_err(|error| error.to_string())?,
    );
    let mut activates: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER | MFT_ENUM_FLAG_SYNCMFT,
            Some(&raw const input),
            Some(&raw const output),
            &raw mut activates,
            &raw mut count,
        )
        .map_err(|error| format!("MFTEnumEx decoder discovery failed: {error}"))?;
        if count == 0 {
            if !activates.is_null() {
                CoTaskMemFree(Some(activates.cast::<c_void>()));
            }
            return Err("no hardware H.264 decoder is available".into());
        }
        if activates.is_null() {
            return Err(format!(
                "MFTEnumEx returned {count} decoder activations through a null array"
            ));
        }
        let slots = slice::from_raw_parts_mut(activates, count as usize);
        let activations = slots
            .iter_mut()
            .filter_map(Option::take)
            .collect::<Vec<_>>();
        CoTaskMemFree(Some(activates.cast::<c_void>()));
        for activation in activations {
            if let Ok(transform) = activation.ActivateObject::<IMFTransform>() {
                return Ok(transform);
            }
        }
    }
    Err("hardware H.264 decoder activation failed".into())
}

fn register_type_info(
    subtype: GUID,
) -> windows::Win32::Media::MediaFoundation::MFT_REGISTER_TYPE_INFO {
    windows::Win32::Media::MediaFoundation::MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMEDIA_TYPE_VIDEO,
        guidSubtype: subtype,
    }
}

unsafe fn create_video_type(
    subtype: GUID,
    width: u32,
    height: u32,
) -> Result<IMFMediaType, String> {
    unsafe {
        let media_type: IMFMediaType =
            MFCreateMediaType().map_err(|error| format!("MFCreateMediaType failed: {error}"))?;
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMEDIA_TYPE_VIDEO)
            .map_err(|error| format!("SetGUID major failed: {error}"))?;
        media_type
            .SetGUID(&MF_MT_SUBTYPE, &subtype)
            .map_err(|error| format!("SetGUID subtype failed: {error}"))?;
        media_type
            .SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(width) << 32) | u64::from(height),
            )
            .map_err(|error| format!("SetUINT64 frame size failed: {error}"))?;
        media_type
            .SetUINT64(&MF_MT_FRAME_RATE, (60u64 << 32) | 1)
            .map_err(|error| format!("SetUINT64 frame rate failed: {error}"))?;
        media_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|error| format!("SetUINT32 interlace mode failed: {error}"))?;
        Ok(media_type)
    }
}

unsafe fn create_input_sample(data: &[u8], sample_time: i64) -> Result<IMFSample, String> {
    unsafe {
        let sample: IMFSample =
            MFCreateSample().map_err(|error| format!("MFCreateSample failed: {error}"))?;
        let len = u32::try_from(data.len()).map_err(|_| "input frame is too large".to_string())?;
        let buffer = MFCreateMemoryBuffer(len)
            .map_err(|error| format!("MFCreateMemoryBuffer failed: {error}"))?;
        let mut destination = ptr::null_mut();
        buffer
            .Lock(&raw mut destination, None, None)
            .map_err(|error| format!("input buffer Lock failed: {error}"))?;
        ptr::copy_nonoverlapping(data.as_ptr(), destination, data.len());
        buffer
            .SetCurrentLength(len)
            .map_err(|error| format!("SetCurrentLength failed: {error}"))?;
        buffer
            .Unlock()
            .map_err(|error| format!("input buffer Unlock failed: {error}"))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|error| format!("AddBuffer failed: {error}"))?;
        sample
            .SetSampleTime(sample_time)
            .map_err(|error| format!("SetSampleTime failed: {error}"))?;
        Ok(sample)
    }
}

unsafe fn create_empty_sample(size: usize) -> Result<IMFSample, String> {
    unsafe {
        let sample: IMFSample =
            MFCreateSample().map_err(|error| format!("MFCreateSample failed: {error}"))?;
        let size = u32::try_from(size).map_err(|_| "output sample is too large".to_string())?;
        let buffer = MFCreateMemoryBuffer(size)
            .map_err(|error| format!("MFCreateMemoryBuffer failed: {error}"))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|error| format!("AddBuffer failed: {error}"))?;
        Ok(sample)
    }
}

unsafe fn extract_frame(
    sample: &IMFSample,
    width: u32,
    height: u32,
    submitted: &mut BTreeMap<i64, i64>,
) -> Result<MediaFoundationFrame, MediaError> {
    unsafe {
        let sample_time = sample.GetSampleTime().map_err(|error| {
            MediaError::Decode(format!("Media Foundation output has no timestamp: {error}"))
        })?;
        let pts = submitted.remove(&sample_time).unwrap_or(sample_time / 10);
        let buffer = sample
            .GetBufferByIndex(0)
            .map_err(|error| MediaError::Decode(format!("Media Foundation: {error}")))?;
        let expected = width as usize * height as usize * 3 / 2;
        let data = if let Ok(buffer_2d) = buffer.cast::<IMF2DBuffer>() {
            let mut scanline = ptr::null_mut();
            let mut pitch = 0i32;
            buffer_2d
                .Lock2D(&raw mut scanline, &raw mut pitch)
                .map_err(|error| MediaError::Decode(format!("Lock2D failed: {error}")))?;
            let contiguous = buffer_2d
                .GetContiguousLength()
                .map_or(expected, |length| length as usize);
            let result = (|| {
                if scanline.is_null() || pitch <= 0 {
                    return Err(MediaError::Decode(
                        "Media Foundation returned an invalid scanline".into(),
                    ));
                }
                let pitch = pitch as usize;
                if pitch < width as usize {
                    return Err(MediaError::Decode(format!(
                        "Media Foundation pitch {pitch} is smaller than width {width}"
                    )));
                }
                let visible_height = height as usize;
                let padded_height = contiguous
                    .checked_div(width as usize)
                    .and_then(|rows| rows.checked_mul(2))
                    .and_then(|value| value.checked_div(3))
                    .filter(|padded| *padded >= visible_height)
                    .unwrap_or(visible_height);
                let mut data = vec![0u8; expected];
                for row in 0..visible_height {
                    ptr::copy_nonoverlapping(
                        scanline.add(row * pitch),
                        data.as_mut_ptr().add(row * width as usize),
                        width as usize,
                    );
                }
                let uv = scanline.add(pitch * padded_height);
                let uv_offset = width as usize * visible_height;
                for row in 0..visible_height / 2 {
                    ptr::copy_nonoverlapping(
                        uv.add(row * pitch),
                        data.as_mut_ptr().add(uv_offset + row * width as usize),
                        width as usize,
                    );
                }
                Ok(data)
            })();
            let _ = buffer_2d.Unlock2D();
            result?
        } else {
            let mut source = ptr::null_mut();
            let mut length = 0u32;
            buffer
                .Lock(&raw mut source, None, Some(&raw mut length))
                .map_err(|error| MediaError::Decode(format!("Lock failed: {error}")))?;
            let length = length as usize;
            let result = if length < expected {
                Err(MediaError::Decode(format!(
                    "Media Foundation returned {length} bytes; expected {expected}"
                )))
            } else {
                let row = width as usize;
                let visible_height = height as usize;
                let padded_height = length
                    .checked_div(row)
                    .and_then(|rows| rows.checked_mul(2))
                    .and_then(|value| value.checked_div(3))
                    .filter(|padded| {
                        *padded >= visible_height
                            && row * *padded + row * (visible_height / 2) <= length
                    });
                let mut data = vec![0u8; expected];
                if let Some(padded_height) = padded_height {
                    for row_index in 0..height as usize {
                        ptr::copy_nonoverlapping(
                            source.add(row_index * row),
                            data.as_mut_ptr().add(row_index * row),
                            row,
                        );
                    }
                    let uv = source.add(row * padded_height);
                    let uv_offset = row * height as usize;
                    for row_index in 0..height as usize / 2 {
                        ptr::copy_nonoverlapping(
                            uv.add(row_index * row),
                            data.as_mut_ptr().add(uv_offset + row_index * row),
                            row,
                        );
                    }
                } else {
                    ptr::copy_nonoverlapping(source, data.as_mut_ptr(), expected);
                }
                Ok(data)
            };
            let _ = buffer.Unlock();
            result?
        };
        Ok(MediaFoundationFrame {
            data,
            width,
            height,
            pts,
        })
    }
}

fn open_openh264() -> Result<OpenH264Decoder, MediaError> {
    OpenH264Decoder::new().map_err(|error| MediaError::Init(format!("OpenH264: {error}")))
}
