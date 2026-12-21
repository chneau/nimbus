#[cfg(target_os = "linux")]
use std::collections::{HashMap, VecDeque};
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nimbus_media::video::{CpuImage, FrameImage, Matrix, PixelLayout, VideoFrame};
#[cfg(target_os = "linux")]
use nimbus_media::video::{DmaBufImage, DmaBufLease};

use crate::settings::{FrameGeneration, HdrMode, PresentPref, ScalingMode, Upscaling};

#[cfg(target_os = "linux")]
mod dmabuf;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct VideoParams {
    texel: [f32; 2],
    sharpness: f32,
    layout: u32,
    full_range: u32,
    matrix: u32,
    contrast: f32,
    vibrance: f32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct FsrParams {
    src: [f32; 2],
    dst: [f32; 2],
    sharpness: f32,
    _pad: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct FlowParams {
    src: [f32; 2],
    flow: [f32; 2],
    alpha: f32,
    range: f32,
    _pad: [f32; 2],
}

#[derive(Clone, Copy)]
struct FsrPlan {
    src: (u32, u32),
    dst: (u32, u32),
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Clone, Copy)]
struct VideoRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Clone, Copy, Debug)]
enum HdrEncoding {
    Pq,
    Hlg,
    ExtendedSrgb,
    ExtendedSrgbLinear,
}

impl HdrEncoding {
    fn entry_point(self) -> &'static str {
        match self {
            Self::Pq => "fs_pq",
            Self::Hlg => "fs_hlg",
            Self::ExtendedSrgb => "fs_extended_srgb",
            Self::ExtendedSrgbLinear => "fs_extended_srgb_linear",
        }
    }

    fn color_space(self) -> wgpu::SurfaceColorSpace {
        match self {
            Self::Pq => wgpu::SurfaceColorSpace::Bt2100Pq,
            Self::Hlg => wgpu::SurfaceColorSpace::Bt2100Hlg,
            Self::ExtendedSrgb => wgpu::SurfaceColorSpace::ExtendedSrgb,
            Self::ExtendedSrgbLinear => wgpu::SurfaceColorSpace::ExtendedSrgbLinear,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct HdrSurface {
    format: wgpu::TextureFormat,
    color_space: wgpu::SurfaceColorSpace,
    encoding: HdrEncoding,
}

struct HdrSource {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct FsrTargets {
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    _rgb: wgpu::Texture,
    rgb_view: wgpu::TextureView,
    _fsr: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    blit_bind_group: wgpu::BindGroup,
}

struct VideoTextures {
    width: u32,
    height: u32,
    layout: PixelLayout,
    zero_copy: bool,
    planes: Vec<wgpu::Texture>,
    bind_group: wgpu::BindGroup,
}

struct BlendSnapshot {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct BlendState {
    width: u32,
    height: u32,
    slots: [BlendSnapshot; 2],
    current: usize,
    has_capture: bool,
    has_previous: bool,
    pending_capture: bool,
    bind_group: Option<wgpu::BindGroup>,
}

struct BlendPipeline {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

struct FlowPipelines {
    motion_layout: wgpu::BindGroupLayout,
    motion_pipeline: wgpu::ComputePipeline,
    composite_layout: wgpu::BindGroupLayout,
    composite_pipeline: wgpu::RenderPipeline,
}

struct FlowTargets {
    width: u32,
    height: u32,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DmaBufKey {
    decoder_id: u64,
    buffer_id: u64,
    fd_dev: u64,
    fd_ino: u64,
    width: u32,
    height: u32,
    modifier: u64,
    planes: [(u64, u64, u32, u32); 2],
}

#[cfg(target_os = "linux")]
impl DmaBufKey {
    fn new(image: &DmaBufImage) -> Self {
        let planes = image.planes();
        let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
        let (fd_dev, fd_ino) =
            if unsafe { libc::fstat(image.fd().as_raw_fd(), stat.as_mut_ptr()) } == 0 {
                let stat = unsafe { stat.assume_init() };
                (stat.st_dev, stat.st_ino)
            } else {
                (0, 0)
            };
        Self {
            decoder_id: image.decoder_id,
            buffer_id: image.buffer_id,
            fd_dev,
            fd_ino,
            width: image.width,
            height: image.height,
            modifier: image.modifier,
            planes: [
                (
                    planes[0].offset,
                    planes[0].stride,
                    planes[0].width,
                    planes[0].height,
                ),
                (
                    planes[1].offset,
                    planes[1].stride,
                    planes[1].width,
                    planes[1].height,
                ),
            ],
        }
    }
}

#[cfg(target_os = "linux")]
struct CachedDmaBuf {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

#[cfg(target_os = "linux")]
struct PendingDmaBuf {
    producer_sync: Option<OwnedFd>,
    consumer_release: OwnedFd,
    lease: Option<DmaBufLease>,
    semaphores: Option<dmabuf::FrameSemaphores>,
}

#[cfg(target_os = "linux")]
struct ActiveDmaBuf {
    consumer_release: OwnedFd,
    completion: Option<OwnedFd>,
    lease: Option<DmaBufLease>,
}

#[cfg(target_os = "linux")]
const IMPORT_STATE: wgpu::TextureUses = wgpu::TextureUses::UNINITIALIZED;
#[cfg(target_os = "linux")]
const DMABUF_CACHE_LIMIT: usize = 32;

pub struct Renderer {
    #[cfg(target_os = "linux")]
    interop: Option<dmabuf::DmaBufImporter>,
    #[cfg(target_os = "linux")]
    dmabuf_cache: HashMap<DmaBufKey, CachedDmaBuf>,
    #[cfg(target_os = "linux")]
    dmabuf_order: VecDeque<DmaBufKey>,
    #[cfg(target_os = "linux")]
    pending_dmabuf: Option<PendingDmaBuf>,
    #[cfg(target_os = "linux")]
    active_dmabuf: Option<ActiveDmaBuf>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    sdr_format: wgpu::TextureFormat,
    hdr_surface: Option<HdrSurface>,
    present_modes: Vec<wgpu::PresentMode>,
    pub adapter_name: String,
    pub max_texture_side: u32,
    occluded: bool,
    surface_timeouts: u32,
    last_timeout_warn: Instant,
    surface_blocked: u32,
    last_surface_warn: Instant,

    pipeline: wgpu::RenderPipeline,
    rgb_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    hdr_pipeline: Option<wgpu::RenderPipeline>,
    blend_pipeline: Option<BlendPipeline>,
    flow_pipeline: Option<FlowPipelines>,
    fsr_pipeline: wgpu::ComputePipeline,
    bind_layout: wgpu::BindGroupLayout,
    blit_bind_layout: wgpu::BindGroupLayout,
    fsr_bind_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    fsr_params: wgpu::Buffer,
    flow_params: wgpu::Buffer,
    dummy: wgpu::Texture,
    video: Option<VideoTextures>,
    video_params: VideoParams,
    flow_params_data: FlowParams,
    fsr: Option<FsrTargets>,
    hdr_source: Option<HdrSource>,
    flow_targets: Option<FlowTargets>,
    blend: Option<BlendState>,
    frame_generation: FrameGeneration,
    upscaling: Upscaling,
    scaling: ScalingMode,
    hdr: HdrMode,

    egui: egui_wgpu::Renderer,
    screenshot: Option<std::path::PathBuf>,
    last_slow_upload: Option<Instant>,
    #[cfg(target_os = "macos")]
    metal_cache: Option<nimbus_media::video::videotoolbox::MetalTextureCache>,
    #[cfg(target_os = "macos")]
    pool: nimbus_media::video::BufferPool,
}

pub struct FrameInfo {
    pub surface_wait_ms: f32,
    pub submitted_at: Instant,
    pub presented_at: Instant,
}

fn frame_latency(pref: PresentPref) -> u32 {
    match pref {
        PresentPref::VSync => 2,
        _ => 1,
    }
}

fn pick_present_mode(pref: PresentPref, available: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    use wgpu::PresentMode as P;
    let wanted: &[P] = match pref {
        PresentPref::LowLatency if cfg!(target_os = "windows") => {
            &[P::Mailbox, P::Immediate, P::FifoRelaxed, P::Fifo]
        }
        PresentPref::LowLatency => &[P::Mailbox, P::FifoRelaxed, P::Fifo],
        PresentPref::VSync => &[P::Fifo],
        PresentPref::Immediate => &[P::Immediate, P::Mailbox, P::Fifo],
    };
    wanted
        .iter()
        .copied()
        .find(|m| available.contains(m))
        .unwrap_or(P::Fifo)
}

fn pick_surface_format(caps: &wgpu::SurfaceCapabilities) -> wgpu::TextureFormat {
    caps.formats
        .iter()
        .copied()
        .find(|f| !f.is_srgb())
        .unwrap_or(caps.formats[0])
}

fn pick_hdr_surface(caps: &wgpu::SurfaceCapabilities) -> Option<HdrSurface> {
    let preferences = [
        (HdrEncoding::Pq, wgpu::SurfaceColorSpaces::BT2100_PQ),
        (HdrEncoding::Hlg, wgpu::SurfaceColorSpaces::BT2100_HLG),
        (
            HdrEncoding::ExtendedSrgb,
            wgpu::SurfaceColorSpaces::EXTENDED_SRGB,
        ),
        (
            HdrEncoding::ExtendedSrgbLinear,
            wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR,
        ),
    ];
    for (encoding, color_space) in preferences {
        let format = caps
            .format_capabilities
            .iter()
            .filter(|fc| fc.color_spaces.contains(color_space))
            .min_by_key(|fc| match fc.format {
                wgpu::TextureFormat::Rgb10a2Unorm => 0u8,
                wgpu::TextureFormat::Rgba16Float => 1,
                _ => 2,
            })
            .map(|fc| fc.format);
        if let Some(format) = format {
            return Some(HdrSurface {
                format,
                color_space: encoding.color_space(),
                encoding,
            });
        }
    }
    None
}

fn video_placement(mode: ScalingMode, stream: (u32, u32), viewport: (u32, u32)) -> VideoRect {
    let vw = stream.0 as f32;
    let vh = stream.1 as f32;
    let sw = viewport.0 as f32;
    let sh = viewport.1 as f32;
    let (w, h) = match mode {
        ScalingMode::Fit => {
            let scale = (sw / vw).min(sh / vh);
            ((vw * scale).round().max(1.0), (vh * scale).round().max(1.0))
        }
        ScalingMode::Stretch => (sw, sh),
        ScalingMode::Crop => {
            let scale = (sw / vw).max(sh / vh);
            ((vw * scale).round().max(1.0), (vh * scale).round().max(1.0))
        }
        ScalingMode::Integer => {
            let scale = (sw / vw).min(sh / vh).floor().max(1.0);
            (vw * scale, vh * scale)
        }
    };
    VideoRect {
        x: ((sw - w) / 2.0).floor(),
        y: ((sh - h) / 2.0).floor(),
        w,
        h,
    }
}

fn request_device(
    adapter: &wgpu::Adapter,
    features: wgpu::Features,
    limits: &wgpu::Limits,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("nimbus"),
        required_features: features,
        required_limits: limits.clone(),
        ..Default::default()
    }))
    .context("request_device")
}

impl Renderer {
    pub fn new(
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        present: PresentPref,
        zero_copy: bool,
    ) -> Result<Self> {
        #[cfg(not(target_os = "linux"))]
        let _ = zero_copy;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            apply_limit_buckets: false,
        }))
        .context("no compatible GPU adapter")?;
        let info = adapter.get_info();
        tracing::info!(name = %info.name, backend = ?info.backend, "GPU adapter");
        let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        #[cfg(target_os = "linux")]
        let (device, queue, interop) = {
            let dma_feature = wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF;
            let nv12_feature = wgpu::Features::TEXTURE_FORMAT_NV12;
            let adapter_dma = adapter.features().contains(dma_feature);
            let adapter_nv12 = adapter.features().contains(nv12_feature);
            let required = if adapter_dma && adapter_nv12 {
                dma_feature | nv12_feature
            } else if adapter_dma {
                dma_feature
            } else {
                wgpu::Features::empty()
            };
            let attempt = info.backend == wgpu::Backend::Vulkan && adapter_dma && adapter_nv12;
            if attempt {
                match unsafe { dmabuf::open_device(&adapter, required, &limits) } {
                    Ok(Some((device, queue))) => {
                        let importer = match dmabuf::DmaBufImporter::new(&device) {
                            Ok(importer) => importer,
                            Err(error) => {
                                tracing::warn!(%error, "DMA-BUF semaphore interop unavailable");
                                None
                            }
                        };
                        (device, queue, importer)
                    }
                    Ok(None) => {
                        tracing::warn!(
                            "VK_KHR_external_semaphore_fd unavailable; zero-copy disabled"
                        );
                        let (device, queue) = request_device(&adapter, required, &limits)?;
                        (device, queue, None)
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Vulkan interop device unavailable; using the default device");
                        let (device, queue) = request_device(&adapter, required, &limits)?;
                        (device, queue, None)
                    }
                }
            } else {
                let (device, queue) = request_device(&adapter, required, &limits)?;
                (device, queue, None)
            }
        };
        #[cfg(not(target_os = "linux"))]
        let (device, queue) =
            request_device(&adapter, wgpu::Features::empty(), &limits).context("request_device")?;
        #[cfg(target_os = "linux")]
        {
            let capable = interop.is_some();
            let enabled = zero_copy && capable;
            nimbus_media::video::set_dmabuf_capable(capable);
            nimbus_media::video::set_dmabuf_supported(enabled);
            tracing::info!(
                dmabuf = enabled,
                capable,
                backend = ?info.backend,
                "video interop"
            );
            if !enabled {
                let reason = if !zero_copy {
                    "zero-copy disabled in settings"
                } else if !capable {
                    "DMA-BUF import or explicit sync unavailable"
                } else {
                    "DMA-BUF unavailable"
                };
                tracing::warn!(reason, "video interop disabled");
            }
        }

        let caps = surface.get_capabilities(&adapter);
        let sdr_format = pick_surface_format(&caps);
        let hdr_surface = pick_hdr_surface(&caps);
        let present_modes = caps.present_modes.clone();
        let present_mode = pick_present_mode(present, &present_modes);
        tracing::info!(
            ?sdr_format,
            ?present_mode,
            available = ?present_modes,
            hdr = ?hdr_surface,
            "surface"
        );
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | (caps.usages & wgpu::TextureUsages::COPY_SRC),
            format: sdr_format,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            desired_maximum_frame_latency: frame_latency(present),
            alpha_mode: caps
                .alpha_modes
                .iter()
                .copied()
                .find(|m| *m == wgpu::CompositeAlphaMode::Opaque)
                .unwrap_or(caps.alpha_modes[0]),
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("video"),
            source: wgpu::ShaderSource::Wgsl(include_str!("video.wgsl").into()),
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("video"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(2),
                tex_entry(3),
                tex_entry(4),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("video"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: sdr_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let rgb_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video rgb"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_yuv"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let fsr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fsr"),
            source: wgpu::ShaderSource::Wgsl(include_str!("fsr.wgsl").into()),
        });
        let fsr_bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fsr"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });
        let fsr_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fsr"),
            bind_group_layouts: &[Some(&fsr_bind_layout)],
            immediate_size: 0,
        });
        let fsr_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("fsr"),
            layout: Some(&fsr_layout),
            module: &fsr_shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fsr blit"),
            source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()),
        });
        let blit_bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fsr blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fsr blit"),
            bind_group_layouts: &[Some(&blit_bind_layout)],
            immediate_size: 0,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fsr blit"),
            layout: Some(&blit_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: sdr_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let hdr_pipeline = hdr_surface.map(|hdr| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("hdr encode"),
                source: wgpu::ShaderSource::Wgsl(include_str!("hdr.wgsl").into()),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("hdr encode"),
                bind_group_layouts: &[Some(&blit_bind_layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("hdr encode"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(hdr.encoding.entry_point()),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: hdr.format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("video"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("video params"),
            size: std::mem::size_of::<VideoParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let fsr_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fsr params"),
            size: std::mem::size_of::<FsrParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let flow_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("flow params"),
            size: std::mem::size_of::<FlowParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let max_texture_side = device.limits().max_texture_dimension_2d;
        let dummy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });

        let egui = egui_wgpu::Renderer::new(
            &device,
            sdr_format,
            egui_wgpu::RendererOptions {
                msaa_samples: 1,
                depth_stencil_format: None,
                dithering: false,
                predictable_texture_filtering: false,
            },
        );

        #[cfg(target_os = "macos")]
        let metal_cache = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }.and_then(|hal| {
            nimbus_media::video::videotoolbox::MetalTextureCache::new(hal.raw_device())
        });

        Ok(Self {
            #[cfg(target_os = "linux")]
            interop,
            #[cfg(target_os = "linux")]
            dmabuf_cache: HashMap::new(),
            #[cfg(target_os = "linux")]
            dmabuf_order: VecDeque::new(),
            #[cfg(target_os = "linux")]
            pending_dmabuf: None,
            #[cfg(target_os = "linux")]
            active_dmabuf: None,
            device,
            queue,
            surface,
            config,
            sdr_format,
            hdr_surface,
            present_modes,
            adapter_name: format!("{} ({:?})", info.name, info.backend),
            max_texture_side,
            occluded: false,
            surface_timeouts: 0,
            last_timeout_warn: Instant::now(),
            surface_blocked: 0,
            last_surface_warn: Instant::now(),
            pipeline,
            rgb_pipeline,
            blit_pipeline,
            hdr_pipeline,
            blend_pipeline: None,
            flow_pipeline: None,
            fsr_pipeline,
            bind_layout,
            blit_bind_layout,
            fsr_bind_layout,
            sampler,
            params,
            fsr_params,
            flow_params,
            dummy,
            video: None,
            video_params: VideoParams {
                texel: [0.0; 2],
                sharpness: 0.0,
                layout: 0,
                full_range: 0,
                matrix: 1,
                contrast: 1.0,
                vibrance: 1.0,
            },
            flow_params_data: FlowParams {
                src: [0.0; 2],
                flow: [0.0; 2],
                alpha: 0.0,
                range: 20.0,
                _pad: [0.0; 2],
            },
            fsr: None,
            hdr_source: None,
            flow_targets: None,
            blend: None,
            frame_generation: FrameGeneration::Off,
            upscaling: Upscaling::Off,
            scaling: ScalingMode::Fit,
            hdr: HdrMode::Off,
            #[cfg(target_os = "macos")]
            metal_cache,
            #[cfg(target_os = "macos")]
            pool: Default::default(),
            egui,
            screenshot: None,
            last_slow_upload: None,
        })
    }

    pub fn request_screenshot(&mut self, path: std::path::PathBuf) {
        self.screenshot = Some(path);
    }

    fn capture(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> (wgpu::Buffer, u32) {
        let (w, h) = (self.config.width, self.config.height);
        let bpr = (w * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot"),
            size: (bpr * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        (buffer, bpr)
    }

    fn save_capture(&self, buffer: wgpu::Buffer, bpr: u32, path: &std::path::Path) {
        let (w, h) = (self.config.width, self.config.height);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        if !matches!(rx.recv(), Ok(Ok(()))) {
            tracing::warn!("screenshot map failed");
            return;
        }
        let Ok(data) = slice.get_mapped_range() else {
            tracing::warn!("screenshot: mapped range unavailable");
            return;
        };
        let bgra = matches!(
            self.sdr_format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            let line = &data[(row * bpr) as usize..(row * bpr + w * 4) as usize];
            for px in line.as_chunks::<4>().0 {
                if bgra {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                } else {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
        }
        drop(data);
        buffer.unmap();
        match image::save_buffer(path, &rgba, w, h, image::ExtendedColorType::Rgba8) {
            Ok(()) => tracing::info!("screenshot saved"),
            Err(e) => tracing::warn!("screenshot failed: {e}"),
        }
    }

    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    pub fn replace_surface(&mut self, surface: wgpu::Surface<'static>, width: u32, height: u32) {
        self.surface = surface;
        if width > 0 && height > 0 {
            self.config.width = width;
            self.config.height = height;
        }
        self.blend = None;
        self.flow_targets = None;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.config.width == width && self.config.height == height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.blend = None;
        self.flow_targets = None;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn set_present(&mut self, pref: PresentPref) {
        let mode = pick_present_mode(pref, &self.present_modes);
        let latency = frame_latency(pref);
        if mode != self.config.present_mode || latency != self.config.desired_maximum_frame_latency
        {
            self.config.present_mode = mode;
            self.config.desired_maximum_frame_latency = latency;
            self.surface.configure(&self.device, &self.config);
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    #[cfg(target_os = "linux")]
    fn release_active_dmabuf(&mut self) {
        if let Some(mut active) = self.active_dmabuf.take() {
            if let Some(fence) = active.completion.take()
                && let Err(error) = nimbus_media::video::attach_consumer_fence(
                    active.consumer_release.as_fd(),
                    fence,
                )
            {
                tracing::warn!(%error, "DMA-BUF active release fence import failed");
                nimbus_media::video::set_dmabuf_supported(false);
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            }
            drop(active.lease.take());
        }
    }

    pub fn clear_video(&mut self) {
        self.video = None;
        self.fsr = None;
        self.blend = None;
        self.flow_targets = None;
        #[cfg(target_os = "linux")]
        {
            self.pending_dmabuf = None;
            self.release_active_dmabuf();
            self.dmabuf_cache.clear();
            self.dmabuf_order.clear();
        }
    }

    pub fn has_video(&self) -> bool {
        self.video.is_some()
    }

    fn bind_group(&self, planes: &[wgpu::Texture]) -> wgpu::BindGroup {
        let view = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        let y = view(&planes[0]);
        let u = view(&planes[1]);
        let v = planes.get(2).map(view).unwrap_or_else(|| view(&self.dummy));
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video"),
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&y),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&u),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&v),
                },
            ],
        })
    }

    #[cfg(target_os = "linux")]
    fn dmabuf_bind_group(&self, texture: &wgpu::Texture) -> wgpu::BindGroup {
        let y = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("NV12 luma"),
            format: Some(wgpu::TextureFormat::R8Unorm),
            aspect: wgpu::TextureAspect::Plane0,
            ..Default::default()
        });
        let uv = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("NV12 chroma"),
            format: Some(wgpu::TextureFormat::Rg8Unorm),
            aspect: wgpu::TextureAspect::Plane1,
            ..Default::default()
        });
        let v = self
            .dummy
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video dmabuf"),
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&y),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&uv),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&v),
                },
            ],
        })
    }

    #[cfg(target_os = "linux")]
    fn upload_dmabuf(&mut self, img: &DmaBufImage) -> bool {
        self.release_active_dmabuf();
        let key = DmaBufKey::new(img);
        let (bind_group, new_texture) = match self.dmabuf_cache.get(&key) {
            Some(cached) => (cached.bind_group.clone(), None),
            None => {
                let Some(interop) = self.interop.as_ref() else {
                    return false;
                };
                let hal_texture = {
                    let Some(hal_device) =
                        (unsafe { self.device.as_hal::<wgpu::hal::api::Vulkan>() })
                    else {
                        return false;
                    };
                    match interop.import_texture(&hal_device, img) {
                        Ok(texture) => texture,
                        Err(error) => {
                            tracing::warn!(%error, "NV12 DMA-BUF import failed");
                            return false;
                        }
                    }
                };
                let desc = wgpu::TextureDescriptor {
                    label: Some("NV12 DMA-BUF"),
                    size: wgpu::Extent3d {
                        width: img.width,
                        height: img.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::NV12,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                };
                let texture = unsafe {
                    self.device
                        .create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                            hal_texture,
                            &desc,
                            IMPORT_STATE,
                        )
                };
                let bind_group = self.dmabuf_bind_group(&texture);
                (bind_group, Some(texture))
            }
        };
        if let Some(texture) = new_texture {
            self.dmabuf_cache.insert(
                key,
                CachedDmaBuf {
                    _texture: texture,
                    bind_group: bind_group.clone(),
                },
            );
            self.dmabuf_order.push_back(key);
            while self.dmabuf_order.len() > DMABUF_CACHE_LIMIT {
                if let Some(oldest) = self.dmabuf_order.pop_front() {
                    self.dmabuf_cache.remove(&oldest);
                }
            }
        }
        let Some(producer_sync) = img.take_producer_sync() else {
            tracing::warn!("DMA-BUF frame has no producer fence");
            return false;
        };
        let Some(lease) = img.take_lease() else {
            tracing::warn!("DMA-BUF frame has no surface lease");
            return false;
        };
        let consumer_release = match img.try_clone_fd() {
            Ok(fd) => fd,
            Err(error) => {
                tracing::warn!(%error, "DMA-BUF fd clone failed");
                return false;
            }
        };
        let Some(semaphores) = self
            .interop
            .as_ref()
            .and_then(|interop| interop.frame_semaphores().ok())
        else {
            tracing::warn!("DMA-BUF semaphore creation failed");
            return false;
        };
        self.pending_dmabuf = Some(PendingDmaBuf {
            producer_sync: Some(producer_sync),
            consumer_release,
            lease: Some(lease),
            semaphores: Some(semaphores),
        });
        self.video = Some(VideoTextures {
            width: img.width,
            height: img.height,
            layout: img.layout,
            zero_copy: true,
            planes: Vec::new(),
            bind_group,
        });
        true
    }

    fn ensure_cpu_textures(&mut self, img: &CpuImage, width: u32, height: u32) {
        if let Some(v) = &self.video
            && !v.zero_copy
            && v.width == width
            && v.height == height
            && v.layout == img.layout
        {
            return;
        }
        let make = |w: u32, h: u32, format: wgpu::TextureFormat, label: &str| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let p = img.planes();
        let planes: Vec<wgpu::Texture> = match img.layout {
            PixelLayout::Nv12 => vec![
                make(p[0].width, p[0].height, wgpu::TextureFormat::R8Unorm, "Y"),
                make(p[1].width, p[1].height, wgpu::TextureFormat::Rg8Unorm, "UV"),
            ],
            PixelLayout::Yuv420p => vec![
                make(p[0].width, p[0].height, wgpu::TextureFormat::R8Unorm, "Y"),
                make(p[1].width, p[1].height, wgpu::TextureFormat::R8Unorm, "U"),
                make(p[2].width, p[2].height, wgpu::TextureFormat::R8Unorm, "V"),
            ],
        };
        let bind_group = self.bind_group(&planes);
        tracing::info!(width, height, layout = ?img.layout, "video upload textures (re)created");
        self.video = Some(VideoTextures {
            width,
            height,
            layout: img.layout,
            zero_copy: false,
            planes,
            bind_group,
        });
    }

    fn upload_cpu(&mut self, img: &CpuImage, width: u32, height: u32) {
        self.ensure_cpu_textures(img, width, height);
        let Some(v) = &self.video else { return };
        for (i, tex) in v.planes.iter().enumerate() {
            let p = img.planes()[i];
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                img.plane(i),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(p.stride as u32),
                    rows_per_image: Some(p.height),
                },
                wgpu::Extent3d {
                    width: p.width,
                    height: p.height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    #[cfg(target_os = "macos")]
    fn upload_zero_copy(&mut self, pb: &nimbus_media::video::PixelBuffer) -> bool {
        use wgpu::hal;
        let Some(cache) = &self.metal_cache else {
            return false;
        };
        let Some(planes) = cache.planes(pb) else {
            return false;
        };
        let formats = [wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm];
        let textures: Vec<wgpu::Texture> = planes
            .into_iter()
            .zip(formats)
            .map(|(plane, format)| {
                let size = wgpu::Extent3d {
                    width: plane.width,
                    height: plane.height,
                    depth_or_array_layers: 1,
                };
                let raw = plane.texture.clone();
                unsafe {
                    let hal_texture = hal::metal::Device::texture_from_raw(
                        raw,
                        format,
                        objc2_metal::MTLTextureType::Type2D,
                        1,
                        1,
                        hal::CopyExtent {
                            width: plane.width,
                            height: plane.height,
                            depth: 1,
                        },
                        Some(Box::new(move || drop(plane))),
                    );
                    self.device.create_texture_from_hal::<hal::api::Metal>(
                        hal_texture,
                        &wgpu::TextureDescriptor {
                            label: Some("video plane (IOSurface)"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                        wgpu::TextureUses::RESOURCE,
                    )
                }
            })
            .collect();
        let first = self.video.as_ref().is_none_or(|v| !v.zero_copy);
        let bind_group = self.bind_group(&textures);
        if first {
            tracing::info!(
                width = pb.width(),
                height = pb.height(),
                "zero-copy video (VideoToolbox → Metal)"
            );
        }
        self.video = Some(VideoTextures {
            width: pb.width(),
            height: pb.height(),
            layout: PixelLayout::Nv12,
            zero_copy: true,
            planes: textures,
            bind_group,
        });
        true
    }

    pub fn upload(&mut self, frame: &VideoFrame, sharpness: f32) {
        let started = Instant::now();
        let stage = match &frame.image {
            FrameImage::Cpu(_) => "upload",
            #[cfg(target_os = "linux")]
            FrameImage::DmaBuf(_) => "dmabuf import",
            #[cfg(target_os = "macos")]
            FrameImage::PixelBuffer(_) => "zero-copy upload",
        };
        let uploaded = match &frame.image {
            FrameImage::Cpu(img) => {
                #[cfg(target_os = "linux")]
                self.release_active_dmabuf();
                self.upload_cpu(img, frame.width, frame.height);
                true
            }
            #[cfg(target_os = "linux")]
            FrameImage::DmaBuf(img) => {
                if !self.upload_dmabuf(img) {
                    nimbus_media::video::set_dmabuf_supported(false);
                    tracing::warn!("dmabuf import failed; falling back to CPU frames");
                    false
                } else {
                    true
                }
            }
            #[cfg(target_os = "macos")]
            FrameImage::PixelBuffer(pb) => {
                if !self.upload_zero_copy(pb) {
                    if self.metal_cache.is_some() {
                        tracing::warn!("zero-copy upload failed, copying instead");
                    }
                    let img = pb.copy_to_cpu(&self.pool);
                    self.upload_cpu(&img, frame.width, frame.height);
                }
                true
            }
        };
        if self.frame_generation != FrameGeneration::Off {
            if !uploaded || self.upscaling == Upscaling::Fsr {
                self.blend = None;
            } else if self.blend.as_ref().is_some_and(|blend| {
                blend.width != frame.width || blend.height != frame.height || blend.pending_capture
            }) {
                self.blend = Some(self.new_blend_state(frame.width, frame.height, true));
            } else if let Some(blend) = self.blend.as_mut() {
                blend.pending_capture = true;
                blend.bind_group = None;
            } else {
                self.blend = Some(self.new_blend_state(frame.width, frame.height, true));
            }
        }
        let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
        if elapsed_ms >= 25.0
            && self
                .last_slow_upload
                .is_none_or(|t| started.duration_since(t) >= Duration::from_secs(1))
        {
            tracing::warn!(
                stage,
                ms = elapsed_ms,
                width = frame.width,
                height = frame.height,
                zero_copy = frame.is_zero_copy(),
                "video consumer stage slow"
            );
            self.last_slow_upload = Some(started);
        }
        let params = VideoParams {
            texel: [1.0 / frame.width as f32, 1.0 / frame.height as f32],
            sharpness,
            layout: match frame.layout() {
                PixelLayout::Nv12 => 0,
                PixelLayout::Yuv420p => 1,
            },
            full_range: frame.full_range as u32,
            matrix: match frame.matrix {
                Matrix::Bt601 => 0,
                Matrix::Bt709 => 1,
            },
            contrast: self.video_params.contrast,
            vibrance: self.video_params.vibrance,
        };
        if params != self.video_params {
            self.video_params = params;
            self.queue
                .write_buffer(&self.params, 0, bytemuck::bytes_of(&self.video_params));
        }
        let flow_params = FlowParams {
            src: [frame.width as f32, frame.height as f32],
            flow: [
                frame.width.div_ceil(16).max(1) as f32,
                frame.height.div_ceil(16).max(1) as f32,
            ],
            alpha: self.flow_params_data.alpha,
            range: 32.0,
            _pad: [0.0; 2],
        };
        if flow_params != self.flow_params_data {
            self.flow_params_data = flow_params;
            self.queue.write_buffer(
                &self.flow_params,
                0,
                bytemuck::bytes_of(&self.flow_params_data),
            );
        }
    }

    pub fn set_flow_phase(&mut self, phase: f32) {
        let alpha = phase.clamp(0.0, 1.0);
        if self.flow_params_data.alpha != alpha {
            self.flow_params_data.alpha = alpha;
            self.queue.write_buffer(
                &self.flow_params,
                0,
                bytemuck::bytes_of(&self.flow_params_data),
            );
        }
    }

    pub fn set_sharpness(&mut self, sharpness: f32) {
        if self.video_params.sharpness != sharpness {
            self.video_params.sharpness = sharpness;
            self.queue
                .write_buffer(&self.params, 0, bytemuck::bytes_of(&self.video_params));
        }
    }

    pub fn set_color(&mut self, contrast: f32, vibrance: f32) {
        let contrast = contrast.clamp(0.5, 1.5);
        let vibrance = vibrance.clamp(0.0, 2.0);
        if self.video_params.contrast != contrast || self.video_params.vibrance != vibrance {
            self.video_params.contrast = contrast;
            self.video_params.vibrance = vibrance;
            self.queue
                .write_buffer(&self.params, 0, bytemuck::bytes_of(&self.video_params));
        }
    }

    pub fn set_upscaling(&mut self, upscaling: Upscaling) {
        if upscaling != Upscaling::Fsr {
            self.fsr = None;
        }
        if upscaling == Upscaling::Fsr {
            self.blend = None;
            self.flow_targets = None;
        }
        self.upscaling = upscaling;
    }

    pub fn set_frame_generation(&mut self, mode: FrameGeneration) {
        if self.frame_generation == mode {
            return;
        }
        self.frame_generation = mode;
        self.blend = None;
        match mode {
            FrameGeneration::Blend if self.blend_pipeline.is_none() => {
                self.blend_pipeline = Some(self.create_blend_pipeline());
            }
            FrameGeneration::Flow if self.flow_pipeline.is_none() => {
                self.flow_pipeline = Some(self.create_flow_pipelines());
            }
            _ => {}
        }
    }

    fn create_blend_pipeline(&self) -> BlendPipeline {
        let shader = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("blend"),
                source: wgpu::ShaderSource::Wgsl(include_str!("blend.wgsl").into()),
            });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("blend"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    tex_entry(1),
                    tex_entry(2),
                ],
            });
        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("blend"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("blend"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_blend"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.sdr_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        BlendPipeline { layout, pipeline }
    }

    fn create_flow_pipelines(&self) -> FlowPipelines {
        let motion_shader = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("flow estimate"),
                source: wgpu::ShaderSource::Wgsl(include_str!("flow_estimate.wgsl").into()),
            });
        let texture_entry = |binding, visibility, filterable| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let uniform_entry = |visibility| wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let motion_layout =
            self.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("flow estimate"),
                    entries: &[
                        uniform_entry(wgpu::ShaderStages::COMPUTE),
                        texture_entry(1, wgpu::ShaderStages::COMPUTE, false),
                        texture_entry(2, wgpu::ShaderStages::COMPUTE, false),
                        wgpu::BindGroupLayoutEntry {
                            binding: 3,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::StorageTexture {
                                access: wgpu::StorageTextureAccess::WriteOnly,
                                format: wgpu::TextureFormat::Rgba8Unorm,
                                view_dimension: wgpu::TextureViewDimension::D2,
                            },
                            count: None,
                        },
                    ],
                });
        let motion_pipeline_layout =
            self.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("flow estimate"),
                    bind_group_layouts: &[Some(&motion_layout)],
                    immediate_size: 0,
                });
        let motion_pipeline =
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("flow estimate"),
                    layout: Some(&motion_pipeline_layout),
                    module: &motion_shader,
                    entry_point: Some("cs_motion"),
                    compilation_options: Default::default(),
                    cache: None,
                });
        let composite_shader = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("flow composite"),
                source: wgpu::ShaderSource::Wgsl(include_str!("flow.wgsl").into()),
            });
        let composite_layout =
            self.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("flow composite"),
                    entries: &[
                        uniform_entry(wgpu::ShaderStages::FRAGMENT),
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                        texture_entry(2, wgpu::ShaderStages::FRAGMENT, true),
                        texture_entry(3, wgpu::ShaderStages::FRAGMENT, true),
                    ],
                });
        let composite_pipeline_layout =
            self.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("flow composite"),
                    bind_group_layouts: &[Some(&composite_layout)],
                    immediate_size: 0,
                });
        let composite_pipeline =
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("flow composite"),
                    layout: Some(&composite_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &composite_shader,
                        entry_point: Some("vs_main"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &composite_shader,
                        entry_point: Some("fs_flow"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: self.sdr_format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                });
        FlowPipelines {
            motion_layout,
            motion_pipeline,
            composite_layout,
            composite_pipeline,
        }
    }

    fn ensure_flow_targets(&mut self, src_width: u32, src_height: u32) {
        let width = src_width.div_ceil(16).max(1);
        let height = src_height.div_ceil(16).max(1);
        if self
            .flow_targets
            .as_ref()
            .is_some_and(|targets| targets.width == width && targets.height == height)
        {
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("flow"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.flow_targets = Some(FlowTargets {
            width,
            height,
            _texture: texture,
            view,
        });
    }

    fn new_blend_state(&self, width: u32, height: u32, pending_capture: bool) -> BlendState {
        let make = |label: &str| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.sdr_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            BlendSnapshot {
                _texture: texture,
                view,
            }
        };
        BlendState {
            width,
            height,
            slots: [make("blend frame 0"), make("blend frame 1")],
            current: 0,
            has_capture: false,
            has_previous: false,
            pending_capture,
            bind_group: None,
        }
    }

    pub fn can_generate(&self) -> bool {
        let ready = self.upscaling != Upscaling::Fsr
            && self.video.is_some()
            && self.blend.as_ref().is_some_and(|blend| {
                blend.has_previous && !blend.pending_capture && blend.bind_group.is_some()
            });
        ready
            && match self.frame_generation {
                FrameGeneration::Off => false,
                FrameGeneration::Blend => self.blend_pipeline.is_some(),
                FrameGeneration::Flow => {
                    self.flow_pipeline.is_some() && self.flow_targets.is_some()
                }
            }
    }

    fn encode_blend_capture(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(video) = self.video.as_ref() else {
            return;
        };
        let Some(blend) = self.blend.as_ref() else {
            return;
        };
        if !blend.pending_capture || blend.width != video.width || blend.height != video.height {
            return;
        }
        let (width, height) = (blend.width, blend.height);
        let dest = if blend.has_capture {
            1 - blend.current
        } else {
            blend.current
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blend capture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &blend.slots[dest].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &video.bind_group, &[]);
            pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
            pass.draw(0..3, 0..1);
        }
        let has_previous = {
            let blend = self
                .blend
                .as_mut()
                .unwrap_or_else(|| unreachable!("blend state exists"));
            blend.has_previous = blend.has_capture;
            blend.current = dest;
            blend.has_capture = true;
            blend.pending_capture = false;
            blend.bind_group = None;
            blend.has_previous
        };
        if !has_previous {
            return;
        }
        match self.frame_generation {
            FrameGeneration::Blend => {
                let Some(blend_pipeline) = self.blend_pipeline.as_ref() else {
                    return;
                };
                let blend = self
                    .blend
                    .as_ref()
                    .unwrap_or_else(|| unreachable!("blend state exists"));
                let previous = 1 - blend.current;
                let current = blend.current;
                let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("blend"),
                    layout: &blend_pipeline.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &blend.slots[previous].view,
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                &blend.slots[current].view,
                            ),
                        },
                    ],
                });
                if let Some(blend) = self.blend.as_mut() {
                    blend.bind_group = Some(bind_group);
                }
            }
            FrameGeneration::Flow => {
                self.ensure_flow_targets(width, height);
                let Some(flow_pipeline) = self.flow_pipeline.as_ref() else {
                    return;
                };
                let Some(targets) = self.flow_targets.as_ref() else {
                    return;
                };
                let motion_bind_group = {
                    let blend = self
                        .blend
                        .as_ref()
                        .unwrap_or_else(|| unreachable!("blend state exists"));
                    let previous = 1 - blend.current;
                    let current = blend.current;
                    self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("flow motion"),
                        layout: &flow_pipeline.motion_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.flow_params.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(
                                    &blend.slots[previous].view,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(
                                    &blend.slots[current].view,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&targets.view),
                            },
                        ],
                    })
                };
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("flow motion"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&flow_pipeline.motion_pipeline);
                    pass.set_bind_group(0, &motion_bind_group, &[]);
                    pass.dispatch_workgroups(
                        targets.width.div_ceil(8),
                        targets.height.div_ceil(8),
                        1,
                    );
                }
                let composite_bind_group = {
                    let blend = self
                        .blend
                        .as_ref()
                        .unwrap_or_else(|| unreachable!("blend state exists"));
                    let current = blend.current;
                    self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("flow composite"),
                        layout: &flow_pipeline.composite_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: self.flow_params.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(&self.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(
                                    &blend.slots[current].view,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&targets.view),
                            },
                        ],
                    })
                };
                if let Some(blend) = self.blend.as_mut() {
                    blend.bind_group = Some(composite_bind_group);
                }
            }
            FrameGeneration::Off => {}
        }
    }

    pub fn set_scaling(&mut self, scaling: ScalingMode) {
        self.scaling = scaling;
    }

    pub fn set_hdr(&mut self, hdr: HdrMode) {
        if self.hdr == hdr {
            return;
        }
        self.hdr = hdr;
        let target = if hdr == HdrMode::ToneMap {
            self.hdr_surface
        } else {
            None
        };
        let (format, color_space) = match target {
            Some(surface) => (surface.format, surface.color_space),
            None => (self.sdr_format, wgpu::SurfaceColorSpace::Auto),
        };
        if self.config.format != format || self.config.color_space != color_space {
            self.config.format = format;
            self.config.color_space = color_space;
            self.surface.configure(&self.device, &self.config);
        }
        match (hdr, target) {
            (HdrMode::ToneMap, Some(surface)) => {
                tracing::info!(
                    format = ?surface.format,
                    color_space = ?surface.color_space,
                    encoding = ?surface.encoding,
                    "HDR output enabled"
                );
            }
            (HdrMode::ToneMap, None) => {
                tracing::warn!(
                    "HDR tone mapping requested but no supported HDR surface color space is available; using SDR"
                );
            }
            (HdrMode::Off, _) => tracing::info!("HDR output disabled"),
        }
    }

    fn ensure_hdr_source(&mut self, width: u32, height: u32) {
        if let Some(source) = &self.hdr_source
            && source.width == width
            && source.height == height
        {
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr source"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.sdr_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hdr source"),
            layout: &self.blit_bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        self.hdr_source = Some(HdrSource {
            width,
            height,
            texture,
            bind_group,
        });
    }

    fn ensure_fsr(
        &mut self,
        src_width: u32,
        src_height: u32,
        dst_width: u32,
        dst_height: u32,
    ) -> bool {
        if let Some(f) = &self.fsr
            && f.src_width == src_width
            && f.src_height == src_height
            && f.dst_width == dst_width
            && f.dst_height == dst_height
        {
            return true;
        }

        let make = |label: &str, width: u32, height: u32, usage: wgpu::TextureUsages| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage,
                view_formats: &[],
            })
        };
        let rgb = make(
            "fsr source rgb",
            src_width,
            src_height,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let rgb_view = rgb.create_view(&wgpu::TextureViewDescriptor::default());
        let fsr = make(
            "fsr output",
            dst_width,
            dst_height,
            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let fsr_view = fsr.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fsr"),
            layout: &self.fsr_bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.fsr_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&rgb_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&fsr_view),
                },
            ],
        });
        let blit_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fsr blit"),
            layout: &self.blit_bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&fsr_view),
                },
            ],
        });
        tracing::info!(
            src_width,
            src_height,
            dst_width,
            dst_height,
            "FSR targets (re)created"
        );
        self.fsr = Some(FsrTargets {
            src_width,
            src_height,
            dst_width,
            dst_height,
            _rgb: rgb,
            rgb_view,
            _fsr: fsr,
            bind_group,
            blit_bind_group,
        });
        true
    }

    fn write_fsr_params(&self, src: (u32, u32), dst: (u32, u32), sharpness: f32) {
        let params = FsrParams {
            src: [src.0 as f32, src.1 as f32],
            dst: [dst.0 as f32, dst.1 as f32],
            sharpness: sharpness.clamp(0.0, 1.0),
            _pad: [0.0; 3],
        };
        self.queue
            .write_buffer(&self.fsr_params, 0, bytemuck::bytes_of(&params));
    }

    fn upload_egui_textures(&mut self, textures: &mut egui::TexturesDelta) {
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui
                    .update_texture(&self.device, &self.queue, id, delta);
            }
        }
    }

    fn free_egui_textures(&mut self, textures: &mut egui::TexturesDelta) {
        for id in textures.free.drain() {
            self.egui.free_texture(&id);
        }
    }

    pub fn apply_egui_textures(&mut self, textures: &mut egui::TexturesDelta) {
        self.upload_egui_textures(textures);
        self.free_egui_textures(textures);
    }

    pub fn render(
        &mut self,
        draw_video: bool,
        egui_ctx: &egui::Context,
        mut output: egui::FullOutput,
        pixels_per_point: f32,
    ) -> Option<FrameInfo> {
        let mut textures = std::mem::take(&mut output.textures_delta);
        self.upload_egui_textures(&mut textures);
        let result = self.render_inner(
            draw_video,
            Some((egui_ctx, output, pixels_per_point)),
            false,
        );
        self.free_egui_textures(&mut textures);
        result
    }

    pub fn render_interpolated(
        &mut self,
        draw_video: bool,
        egui_ctx: &egui::Context,
        mut output: egui::FullOutput,
        pixels_per_point: f32,
        phase: f32,
    ) -> Option<FrameInfo> {
        self.set_flow_phase(phase);
        let mut textures = std::mem::take(&mut output.textures_delta);
        self.upload_egui_textures(&mut textures);
        let result =
            self.render_inner(draw_video, Some((egui_ctx, output, pixels_per_point)), true);
        self.free_egui_textures(&mut textures);
        result
    }

    pub fn render_video_only(&mut self, draw_video: bool) -> Option<FrameInfo> {
        self.render_inner(draw_video, None, false)
    }

    pub fn render_video_only_generated(
        &mut self,
        draw_video: bool,
        phase: f32,
    ) -> Option<FrameInfo> {
        self.set_flow_phase(phase);
        self.render_inner(draw_video, None, true)
    }

    fn render_inner(
        &mut self,
        draw_video: bool,
        egui: Option<(&egui::Context, egui::FullOutput, f32)>,
        interpolate: bool,
    ) -> Option<FrameInfo> {
        if interpolate && !self.can_generate() {
            return None;
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let _ = self.device.poll(wgpu::PollType::Poll);
        let surface_start = Instant::now();
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                if self.occluded {
                    self.occluded = false;
                    tracing::info!(
                        acquire_timeouts = self.surface_timeouts,
                        "surface visible again; presentation resumed"
                    );
                    self.surface_timeouts = 0;
                }
                Some(t)
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                tracing::debug!("surface outdated/lost, reconfiguring");
                self.surface.configure(&self.device, &self.config);
                None
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                if !self.occluded {
                    self.occluded = true;
                    tracing::info!("surface occluded; presentation paused");
                }
                None
            }
            other => {
                let timeout = matches!(other, wgpu::CurrentSurfaceTexture::Timeout);
                if timeout {
                    self.surface_timeouts = self.surface_timeouts.saturating_add(1);
                    if self.last_timeout_warn.elapsed() >= Duration::from_secs(1) {
                        self.last_timeout_warn = Instant::now();
                        tracing::warn!(count = self.surface_timeouts, "surface acquire timed out");
                    }
                }
                tracing::debug!(timeout, "no surface texture");
                None
            }
        };
        let surface_wait_ms = surface_start.elapsed().as_secs_f32() * 1000.0;
        if surface_wait_ms >= 50.0 {
            self.surface_blocked = self.surface_blocked.saturating_add(1);
            if self.last_surface_warn.elapsed() >= Duration::from_secs(1) {
                self.last_surface_warn = Instant::now();
                tracing::warn!(
                    ms = format!("{surface_wait_ms:.1}"),
                    count = self.surface_blocked,
                    "surface acquire blocked"
                );
            }
        }
        let hdr_active = self.hdr == HdrMode::ToneMap && self.hdr_surface.is_some();
        if frame.is_none() && self.screenshot.is_none() {
            return None;
        }
        let offscreen = if !hdr_active && frame.is_none() {
            Some(self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("offscreen"),
                size: wgpu::Extent3d {
                    width: self.config.width,
                    height: self.config.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.sdr_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            }))
        } else {
            None
        };
        if hdr_active {
            self.ensure_hdr_source(self.config.width, self.config.height);
        }
        let surface_texture: Option<&wgpu::Texture> = match (&frame, &offscreen) {
            (Some(f), _) => Some(&f.texture),
            (None, Some(t)) => Some(t),
            (None, None) => None,
        };

        let fsr_plan = if draw_video && self.upscaling == Upscaling::Fsr {
            self.video.as_ref().and_then(|v| {
                let viewport = (self.config.width, self.config.height);
                if v.width >= viewport.0 || v.height >= viewport.1 {
                    return None;
                }
                let rect = video_placement(self.scaling, (v.width, v.height), viewport);
                let dst_width = rect.w as u32;
                let dst_height = rect.h as u32;
                if dst_width <= v.width || dst_height <= v.height {
                    return None;
                }
                Some(FsrPlan {
                    src: (v.width, v.height),
                    dst: (dst_width, dst_height),
                    x: rect.x,
                    y: rect.y,
                    w: dst_width as f32,
                    h: dst_height as f32,
                })
            })
        } else {
            None
        };
        if let Some(plan) = fsr_plan {
            self.ensure_fsr(plan.src.0, plan.src.1, plan.dst.0, plan.dst.1);
            self.write_fsr_params(plan.src, plan.dst, self.video_params.sharpness);
        }

        let main_view = if hdr_active {
            let Some(source) = self.hdr_source.as_ref() else {
                unreachable!("HDR source was just ensured");
            };
            source
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default())
        } else {
            let Some(texture) = surface_texture else {
                unreachable!("offscreen target exists without a surface frame");
            };
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        };
        let hdr_bind_group = if hdr_active {
            self.hdr_source
                .as_ref()
                .map(|source| source.bind_group.clone())
        } else {
            None
        };
        let final_view = if hdr_active {
            frame.as_ref().map(|f| {
                f.texture
                    .create_view(&wgpu::TextureViewDescriptor::default())
            })
        } else {
            None
        };

        let egui_frame = egui.map(|(context, output, pixels_per_point)| {
            let primitives = context.tessellate(output.shapes, pixels_per_point);
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [self.config.width, self.config.height],
                pixels_per_point,
            };
            (primitives, screen)
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        let extra = if let Some((primitives, screen)) = &egui_frame {
            self.egui
                .update_buffers(&self.device, &self.queue, &mut encoder, primitives, screen)
        } else {
            Vec::new()
        };

        if draw_video && self.frame_generation != FrameGeneration::Off {
            self.encode_blend_capture(&mut encoder);
        }

        if let Some(plan) = fsr_plan {
            let Some(f) = &self.fsr else {
                unreachable!("FSR targets were just created");
            };
            let Some(v) = &self.video else {
                unreachable!("FSR plan requires video");
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fsr yuv to rgb"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &f.rgb_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.rgb_pipeline);
                pass.set_bind_group(0, &v.bind_group, &[]);
                pass.set_viewport(0.0, 0.0, plan.src.0 as f32, plan.src.1 as f32, 0.0, 1.0);
                pass.draw(0..3, 0..1);
            }
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("fsr easu + rcas"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.fsr_pipeline);
                pass.set_bind_group(0, &f.bind_group, &[]);
                pass.dispatch_workgroups(plan.dst.0.div_ceil(8), plan.dst.1.div_ceil(8), 1);
            }
        }

        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("main"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &main_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();

            if draw_video && interpolate {
                let blend = self
                    .blend
                    .as_ref()
                    .unwrap_or_else(|| unreachable!("interpolation requires blend state"));
                let bind_group = blend
                    .bind_group
                    .as_ref()
                    .unwrap_or_else(|| unreachable!("interpolation requires blend bind group"));
                let rect = video_placement(
                    self.scaling,
                    (blend.width, blend.height),
                    (self.config.width, self.config.height),
                );
                pass.set_viewport(rect.x, rect.y, rect.w, rect.h, 0.0, 1.0);
                match self.frame_generation {
                    FrameGeneration::Flow => {
                        let pipeline = self.flow_pipeline.as_ref().unwrap_or_else(|| {
                            unreachable!("interpolation requires flow pipeline")
                        });
                        pass.set_pipeline(&pipeline.composite_pipeline);
                    }
                    _ => {
                        let pipeline = self.blend_pipeline.as_ref().unwrap_or_else(|| {
                            unreachable!("interpolation requires blend pipeline")
                        });
                        pass.set_pipeline(&pipeline.pipeline);
                    }
                }
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..3, 0..1);
                pass.set_viewport(
                    0.0,
                    0.0,
                    self.config.width as f32,
                    self.config.height as f32,
                    0.0,
                    1.0,
                );
            } else if draw_video && let Some(v) = &self.video {
                let mut drew_fsr = false;
                if let Some(plan) = fsr_plan
                    && let Some(f) = &self.fsr
                {
                    pass.set_viewport(plan.x, plan.y, plan.w, plan.h, 0.0, 1.0);
                    pass.set_pipeline(&self.blit_pipeline);
                    pass.set_bind_group(0, &f.blit_bind_group, &[]);
                    pass.draw(0..3, 0..1);
                    drew_fsr = true;
                }
                if !drew_fsr {
                    let rect = video_placement(
                        self.scaling,
                        (v.width, v.height),
                        (self.config.width, self.config.height),
                    );
                    pass.set_viewport(rect.x, rect.y, rect.w, rect.h, 0.0, 1.0);
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &v.bind_group, &[]);
                    pass.draw(0..3, 0..1);
                }
                pass.set_viewport(
                    0.0,
                    0.0,
                    self.config.width as f32,
                    self.config.height as f32,
                    0.0,
                    1.0,
                );
            }

            if let Some((primitives, screen)) = &egui_frame {
                self.egui.render(&mut pass, primitives, screen);
            }
        }

        if let Some(view) = &final_view {
            let Some(bind_group) = &hdr_bind_group else {
                unreachable!("HDR bind group missing");
            };
            let Some(pipeline) = &self.hdr_pipeline else {
                unreachable!("HDR pipeline missing");
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hdr encode"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.set_viewport(
                0.0,
                0.0,
                self.config.width as f32,
                self.config.height as f32,
                0.0,
                1.0,
            );
            pass.draw(0..3, 0..1);
        }

        let capture_texture = if hdr_active {
            let Some(source) = self.hdr_source.as_ref() else {
                unreachable!("HDR source was just ensured");
            };
            &source.texture
        } else {
            let Some(texture) = surface_texture else {
                unreachable!("render target exists without a surface frame");
            };
            texture
        };
        let shot = self
            .screenshot
            .take()
            .map(|p| (self.capture(&mut encoder, capture_texture), p));
        #[cfg(target_os = "linux")]
        let mut pending_dmabuf = self.pending_dmabuf.take();
        #[cfg(target_os = "linux")]
        let mut completion_ready = false;
        #[cfg(target_os = "linux")]
        if let Some(pending) = pending_dmabuf.as_mut()
            && let Some(interop) = self.interop.as_ref()
            && let Some(semaphores) = pending.semaphores.as_ref()
        {
            if let Some(producer) = pending.producer_sync.take() {
                let fallback = producer.try_clone().ok();
                let acquire_failed = match interop.import_acquire(semaphores, producer) {
                    Ok(()) => false,
                    Err(error) => {
                        tracing::warn!(%error, "DMA-BUF acquire fence import failed");
                        true
                    }
                };
                if (acquire_failed || interop.stage_acquire(&self.queue, semaphores).is_err())
                    && let Some(fence) = fallback
                {
                    let _ = nimbus_media::video::wait_sync_file(fence.as_fd());
                }
            }
            match interop.stage_completion(&self.queue, semaphores) {
                Ok(()) => completion_ready = true,
                Err(error) => {
                    tracing::warn!(%error, "DMA-BUF completion signal could not be staged");
                }
            }
        }
        self.queue
            .submit(extra.into_iter().chain([encoder.finish()]));
        let submitted_at = Instant::now();
        #[cfg(target_os = "linux")]
        if let Some(mut pending) = pending_dmabuf {
            let mut released = completion_ready;
            let mut completion = None;
            if released {
                if let Some(interop) = self.interop.as_ref()
                    && let Some(semaphores) = pending.semaphores.as_ref()
                {
                    match interop.export_completion(semaphores) {
                        Ok(fence) => completion = fence,
                        Err(error) => {
                            tracing::warn!(%error, "DMA-BUF completion fence export failed");
                            released = false;
                        }
                    }
                } else {
                    released = false;
                }
            }
            let lease = pending.lease.take();
            let semaphores = pending.semaphores.take();
            if released {
                if let Some(lease) = lease {
                    self.active_dmabuf = Some(ActiveDmaBuf {
                        consumer_release: pending.consumer_release,
                        completion,
                        lease: Some(lease),
                    });
                }
                self.queue.on_submitted_work_done(move || drop(semaphores));
            } else {
                nimbus_media::video::set_dmabuf_supported(false);
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                drop(lease);
                drop(semaphores);
            }
        }
        let presented = frame.is_some();
        if let Some(frame) = frame {
            self.queue.present(frame);
        }
        let presented_at = Instant::now();
        if let Some(((buf, bpr), path)) = shot {
            self.save_capture(buf, bpr, &path);
        }
        if !presented {
            return None;
        }

        Some(FrameInfo {
            surface_wait_ms,
            submitted_at,
            presented_at,
        })
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
}
