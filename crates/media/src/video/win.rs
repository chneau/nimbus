use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr;
use std::slice;

use ::openh264::decoder::Decoder as OpenH264Decoder;
use ::openh264::formats::YUVSource;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer, IMFActivate, IMFDXGIBuffer,
    IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SA_D3D11_AWARE,
    MF_VERSION, MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_INFO, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive,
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
            Backend::MediaFoundation(decoder) if decoder.is_hardware() => {
                "Hardware (Media Foundation, low latency)"
            }
            Backend::MediaFoundation(_) => "Software (Media Foundation, low latency)",
            Backend::OpenH264(_) => "Software (OpenH264)",
        }
    }

    pub fn is_hardware(&self) -> bool {
        matches!(&self.backend, Backend::MediaFoundation(decoder) if decoder.is_hardware())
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
                let frame = decoder.decode(data, pts, &self.pool)?;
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
        let data = frame.data;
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

struct InputSample {
    sample: IMFSample,
    buffer: IMFMediaBuffer,
    capacity: usize,
}

struct StagingTexture {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    texture: ID3D11Texture2D,
}

struct D3dContext {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    staging: Option<StagingTexture>,
}

impl D3dContext {
    fn new() -> Result<Self, String> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE(ptr::null_mut()),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                None,
            )
            .map_err(|error| format!("D3D11CreateDevice failed: {error}"))?;
            let device =
                device.ok_or_else(|| "D3D11CreateDevice returned no device".to_string())?;
            if let Ok(multithread) = device.cast::<ID3D10Multithread>() {
                let _ = multithread.SetMultithreadProtected(true);
            }
            let context = device
                .GetImmediateContext()
                .map_err(|error| format!("GetImmediateContext failed: {error}"))?;
            let mut reset_token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&raw mut reset_token, &raw mut manager)
                .map_err(|error| format!("MFCreateDXGIDeviceManager failed: {error}"))?;
            let manager = manager
                .ok_or_else(|| "MFCreateDXGIDeviceManager returned no manager".to_string())?;
            manager
                .ResetDevice(&device, reset_token)
                .map_err(|error| format!("DXGI device manager ResetDevice failed: {error}"))?;
            Ok(Self {
                device,
                context,
                manager,
                staging: None,
            })
        }
    }

    fn staging_texture(
        &mut self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11Texture2D, MediaError> {
        if let Some(staging) = &self.staging
            && staging.width == width
            && staging.height == height
            && staging.format == format
        {
            return Ok(staging.texture.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        unsafe {
            self.device
                .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
                .map_err(|error| {
                    MediaError::Decode(format!("D3D11 staging texture creation failed: {error}"))
                })?;
        }
        let texture = texture.ok_or_else(|| {
            MediaError::Decode("D3D11 staging texture creation returned no texture".into())
        })?;
        let handle = texture.clone();
        self.staging = Some(StagingTexture {
            width,
            height,
            format,
            texture,
        });
        Ok(handle)
    }
}

struct MediaFoundationDecoder {
    transform: IMFTransform,
    width: u32,
    height: u32,
    output_info: MFT_OUTPUT_STREAM_INFO,
    submitted: BTreeMap<i64, i64>,
    input_sample: Option<InputSample>,
    output_sample: Option<IMFSample>,
    output_capacity: usize,
    d3d: Option<D3dContext>,
    _activate: Option<IMFActivate>,
    _session: MfSession,
}

impl Drop for MediaFoundationDecoder {
    fn drop(&mut self) {
        unsafe {
            if self.d3d.is_some() {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            }
            if let Some(activate) = self._activate.take() {
                let _ = activate.ShutdownObject();
            }
        }
    }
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
            let (transform, activate) = activate_decoder(&input_type, &output_type)?;
            let mut d3d_aware = false;
            if let Ok(attributes) = transform.GetAttributes() {
                if let Err(error) = attributes.SetUINT32(&MF_LOW_LATENCY, 1) {
                    tracing::debug!(%error, "Media Foundation transform rejected low latency");
                }
                d3d_aware = attributes
                    .GetUINT32(&MF_SA_D3D11_AWARE)
                    .is_ok_and(|value| value != 0);
            }
            let mut d3d = if d3d_aware {
                match D3dContext::new() {
                    Ok(context) => {
                        let manager = Interface::as_raw(&context.manager) as usize;
                        match transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager) {
                            Ok(()) => {
                                tracing::info!("Media Foundation DXVA hardware decode enabled");
                                Some(context)
                            }
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "Media Foundation rejected the D3D11 device manager; using software decode"
                                );
                                None
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "D3D11 device unavailable; using Media Foundation software decode");
                        None
                    }
                }
            } else {
                None
            };
            let mut width = width;
            let mut height = height;
            if let Err(error) = configure_types(&transform, &input_type, &mut width, &mut height) {
                if d3d.is_some() {
                    tracing::warn!(
                        %error,
                        "Media Foundation D3D11 setup failed; retrying software decode"
                    );
                    let _ = transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
                    d3d = None;
                    configure_types(&transform, &input_type, &mut width, &mut height)?;
                } else {
                    return Err(error);
                }
            }
            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let value = VARIANT::from(true);
                if let Err(error) = api.SetValue(&CODECAPI_AVLowLatencyMode, &value) {
                    tracing::debug!(%error, "Media Foundation low-latency mode unsupported");
                }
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
                input_sample: None,
                output_sample: None,
                output_capacity: 0,
                d3d,
                _activate: Some(activate),
                _session: session,
            })
        }
    }

    fn is_hardware(&self) -> bool {
        self.d3d.is_some()
    }

    fn decode(
        &mut self,
        data: &[u8],
        pts: i64,
        pool: &BufferPool,
    ) -> Result<Option<MediaFoundationFrame>, MediaError> {
        let sample_time = pts.max(0).saturating_mul(10);
        let result = self.decode_inner(data, sample_time, pts, pool);
        if result.is_err() {
            self.input_sample = None;
            self.output_sample = None;
            self.output_capacity = 0;
        }
        result
    }

    fn decode_inner(
        &mut self,
        data: &[u8],
        sample_time: i64,
        pts: i64,
        pool: &BufferPool,
    ) -> Result<Option<MediaFoundationFrame>, MediaError> {
        let sample = self
            .prepare_input_sample(data, sample_time)
            .map_err(|error| MediaError::Decode(format!("Media Foundation: {error}")))?;
        unsafe {
            if self.transform.ProcessInput(0, &sample, 0).is_err() {
                let frames = self.collect_output(pool)?;
                self.transform
                    .ProcessInput(0, &sample, 0)
                    .map_err(|error| {
                        MediaError::Decode(format!("Media Foundation ProcessInput: {error}"))
                    })?;
                self.submitted.insert(sample_time, pts);
                return Ok(frames.into_iter().last());
            }
            self.submitted.insert(sample_time, pts);
            Ok(self.collect_output(pool)?.into_iter().last())
        }
    }

    fn prepare_input_sample(&mut self, data: &[u8], sample_time: i64) -> Result<IMFSample, String> {
        let len = u32::try_from(data.len()).map_err(|_| "input frame is too large".to_string())?;
        if let Some(input) = &self.input_sample
            && input.capacity >= data.len()
        {
            unsafe {
                let mut destination = ptr::null_mut();
                input
                    .buffer
                    .Lock(&raw mut destination, None, None)
                    .map_err(|error| format!("input buffer Lock failed: {error}"))?;
                if !data.is_empty() {
                    ptr::copy_nonoverlapping(data.as_ptr(), destination, data.len());
                }
                let set = input.buffer.SetCurrentLength(len);
                let unlock = input.buffer.Unlock();
                set.map_err(|error| format!("SetCurrentLength failed: {error}"))?;
                unlock.map_err(|error| format!("Unlock failed: {error}"))?;
                input
                    .sample
                    .SetSampleTime(sample_time)
                    .map_err(|error| format!("SetSampleTime failed: {error}"))?;
                return Ok(input.sample.clone());
            }
        }
        self.input_sample = None;
        let (sample, buffer) = unsafe { create_input_sample(data, sample_time)? };
        self.input_sample = Some(InputSample {
            sample: sample.clone(),
            buffer,
            capacity: data.len(),
        });
        Ok(sample)
    }

    fn prepare_output_sample(&mut self) -> Result<IMFSample, MediaError> {
        let size = self
            .output_info
            .cbSize
            .max(self.width.saturating_mul(self.height).saturating_mul(3) / 2)
            as usize;
        if let Some(sample) = &self.output_sample
            && self.output_capacity >= size
        {
            return Ok(sample.clone());
        }
        let sample = unsafe {
            create_empty_sample(size)
                .map_err(|error| MediaError::Decode(format!("Media Foundation: {error}")))?
        };
        self.output_sample = Some(sample.clone());
        self.output_capacity = size;
        Ok(sample)
    }

    unsafe fn collect_output(
        &mut self,
        pool: &BufferPool,
    ) -> Result<Vec<MediaFoundationFrame>, MediaError> {
        let mut frames = Vec::new();
        loop {
            let provides_samples =
                self.output_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let sample = if provides_samples {
                None
            } else {
                Some(self.prepare_output_sample()?)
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
                        let width = self.width;
                        let height = self.height;
                        frames.push(unsafe {
                            extract_frame(
                                &sample,
                                width,
                                height,
                                &mut self.submitted,
                                pool,
                                self.d3d.as_mut(),
                            )?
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

unsafe fn configure_types(
    transform: &IMFTransform,
    input_type: &IMFMediaType,
    width: &mut u32,
    height: &mut u32,
) -> Result<(), String> {
    unsafe {
        transform
            .SetInputType(0, input_type, 0)
            .map_err(|error| format!("SetInputType failed: {error}"))?;
        let mut index = 0u32;
        loop {
            let media_type = transform
                .GetOutputAvailableType(0, index)
                .map_err(|error| format!("no NV12 output type available: {error}"))?;
            let subtype = media_type
                .GetGUID(&MF_MT_SUBTYPE)
                .map_err(|error| format!("output subtype lookup failed: {error}"))?;
            if subtype == MFVideoFormat_NV12 {
                if let Ok(size) = media_type.GetUINT64(&MF_MT_FRAME_SIZE)
                    && size != 0
                {
                    *width = (size >> 32) as u32;
                    *height = size as u32;
                }
                transform
                    .SetOutputType(0, &media_type, 0)
                    .map_err(|error| format!("SetOutputType failed: {error}"))?;
                return Ok(());
            }
            index += 1;
        }
    }
}

unsafe fn activate_decoder(
    input_type: &IMFMediaType,
    output_type: &IMFMediaType,
) -> Result<(IMFTransform, IMFActivate), String> {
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
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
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
            let _ = activation.SetUINT32(&MF_LOW_LATENCY, 1);
            if let Ok(transform) = activation.ActivateObject::<IMFTransform>() {
                return Ok((transform, activation));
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

unsafe fn create_input_sample(
    data: &[u8],
    sample_time: i64,
) -> Result<(IMFSample, IMFMediaBuffer), String> {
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
            .map_err(|error| format!("Unlock failed: {error}"))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|error| format!("AddBuffer failed: {error}"))?;
        sample
            .SetSampleTime(sample_time)
            .map_err(|error| format!("SetSampleTime failed: {error}"))?;
        Ok((sample, buffer))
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

unsafe fn extract_dxgi_frame(
    dxgi: &IMFDXGIBuffer,
    width: u32,
    height: u32,
    pool: &BufferPool,
    d3d: &mut D3dContext,
) -> Result<Vec<u8>, MediaError> {
    unsafe {
        let mut raw_texture = ptr::null_mut();
        dxgi.GetResource(&ID3D11Texture2D::IID, &raw mut raw_texture)
            .map_err(|error| MediaError::Decode(format!("D3D11 GetResource failed: {error}")))?;
        if raw_texture.is_null() {
            return Err(MediaError::Decode(
                "D3D11 GetResource returned a null texture".into(),
            ));
        }
        let texture = <ID3D11Texture2D as Interface>::from_raw(raw_texture);
        let subresource = dxgi.GetSubresourceIndex().map_err(|error| {
            MediaError::Decode(format!("D3D11 subresource lookup failed: {error}"))
        })?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&raw mut desc);
        if desc.Format != DXGI_FORMAT_NV12 || desc.Width < width || desc.Height < height {
            return Err(MediaError::Decode(format!(
                "unsupported D3D11 frame {:?} {}x{} for {width}x{height}",
                desc.Format, desc.Width, desc.Height
            )));
        }
        let staging = d3d.staging_texture(desc.Width, desc.Height, desc.Format)?;
        let source: ID3D11Resource = texture.cast().map_err(|error| {
            MediaError::Decode(format!("D3D11 source resource cast failed: {error}"))
        })?;
        let destination: ID3D11Resource = staging.cast().map_err(|error| {
            MediaError::Decode(format!("D3D11 staging resource cast failed: {error}"))
        })?;
        d3d.context
            .CopySubresourceRegion(&destination, 0, 0, 0, 0, &source, subresource, None);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d3d.context
            .Map(&destination, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
            .map_err(|error| MediaError::Decode(format!("D3D11 Map failed: {error}")))?;
        let result = (|| -> Result<Vec<u8>, MediaError> {
            if mapped.pData.is_null() {
                return Err(MediaError::Decode(
                    "D3D11 Map returned a null pointer".into(),
                ));
            }
            let row_pitch = mapped.RowPitch as usize;
            let row_width = width as usize;
            let visible_height = height as usize;
            let plane_height = desc.Height as usize;
            if row_pitch < row_width {
                return Err(MediaError::Decode(format!(
                    "D3D11 row pitch {row_pitch} is smaller than width {width}"
                )));
            }
            let expected = row_width * visible_height * 3 / 2;
            let source = mapped.pData.cast::<u8>();
            let uv = source.add(
                row_pitch
                    .checked_mul(plane_height)
                    .ok_or_else(|| MediaError::Decode("D3D11 plane offset overflow".into()))?,
            );
            let mut data = pool.get(expected);
            let destination = data.as_mut_ptr();
            for row in 0..visible_height {
                ptr::copy_nonoverlapping(
                    source.add(row * row_pitch),
                    destination.add(row * row_width),
                    row_width,
                );
            }
            let uv_offset = row_width * visible_height;
            for row in 0..visible_height / 2 {
                ptr::copy_nonoverlapping(
                    uv.add(row * row_pitch),
                    destination.add(uv_offset + row * row_width),
                    row_width,
                );
            }
            data.set_len(expected);
            Ok(data)
        })();
        d3d.context.Unmap(&destination, 0);
        result
    }
}

unsafe fn extract_frame(
    sample: &IMFSample,
    width: u32,
    height: u32,
    submitted: &mut BTreeMap<i64, i64>,
    pool: &BufferPool,
    d3d: Option<&mut D3dContext>,
) -> Result<MediaFoundationFrame, MediaError> {
    unsafe {
        let sample_time = sample.GetSampleTime().map_err(|error| {
            MediaError::Decode(format!("Media Foundation output has no timestamp: {error}"))
        })?;
        let pts = submitted.remove(&sample_time).unwrap_or(sample_time / 10);
        let buffer = sample
            .GetBufferByIndex(0)
            .map_err(|error| MediaError::Decode(format!("Media Foundation: {error}")))?;
        let data = match extract_cpu_buffer(&buffer, width, height, pool) {
            Ok(data) => data,
            Err(cpu_error) => {
                if let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() {
                    let d3d = d3d.ok_or_else(|| {
                        MediaError::Decode(
                            "Media Foundation returned a DXGI sample without a D3D11 device".into(),
                        )
                    })?;
                    extract_dxgi_frame(&dxgi, width, height, pool, d3d)?
                } else {
                    return Err(cpu_error);
                }
            }
        };
        Ok(MediaFoundationFrame {
            data,
            width,
            height,
            pts,
        })
    }
}

unsafe fn extract_cpu_buffer(
    buffer: &IMFMediaBuffer,
    width: u32,
    height: u32,
    pool: &BufferPool,
) -> Result<Vec<u8>, MediaError> {
    unsafe {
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
            let result = (|| -> Result<Vec<u8>, MediaError> {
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
                let mut data = pool.get(expected);
                let destination = data.as_mut_ptr();
                for row in 0..visible_height {
                    ptr::copy_nonoverlapping(
                        scanline.add(row * pitch),
                        destination.add(row * width as usize),
                        width as usize,
                    );
                }
                let uv = scanline.add(pitch * padded_height);
                let uv_offset = width as usize * visible_height;
                for row in 0..visible_height / 2 {
                    ptr::copy_nonoverlapping(
                        uv.add(row * pitch),
                        destination.add(uv_offset + row * width as usize),
                        width as usize,
                    );
                }
                data.set_len(expected);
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
            let result = (|| -> Result<Vec<u8>, MediaError> {
                if length < expected {
                    return Err(MediaError::Decode(format!(
                        "Media Foundation returned {length} bytes; expected {expected}"
                    )));
                }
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
                let mut data = pool.get(expected);
                let destination = data.as_mut_ptr();
                if let Some(padded_height) = padded_height {
                    for row_index in 0..height as usize {
                        ptr::copy_nonoverlapping(
                            source.add(row_index * row),
                            destination.add(row_index * row),
                            row,
                        );
                    }
                    let uv = source.add(row * padded_height);
                    let uv_offset = row * height as usize;
                    for row_index in 0..height as usize / 2 {
                        ptr::copy_nonoverlapping(
                            uv.add(row_index * row),
                            destination.add(uv_offset + row_index * row),
                            row,
                        );
                    }
                } else {
                    ptr::copy_nonoverlapping(source, destination, expected);
                }
                data.set_len(expected);
                Ok(data)
            })();
            let _ = buffer.Unlock();
            result?
        };
        Ok(data)
    }
}

fn open_openh264() -> Result<OpenH264Decoder, MediaError> {
    OpenH264Decoder::new().map_err(|error| MediaError::Init(format!("OpenH264: {error}")))
}
