use anyhow::{Context as _, Result};
use gpui::Glass;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSRange, NSString};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLDevice, MTLLibrary,
    MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState,
    MTLSamplerAddressMode, MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerMipFilter,
    MTLSamplerState, MTLSize, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureType, MTLTextureUsage, MTLViewport,
};

use std::{mem, ptr};

const MAX_MIPS: usize = 6;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct GlassGpu {
    origin: [f32; 2],
    size: [f32; 2],
    mask_origin: [f32; 2],
    mask_size: [f32; 2],
    radius: f32,
    scale: f32,
    regular: u32,
    dark: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GlassGlobals {
    viewport: [f32; 2],
    scale: f32,
    mip_count: f32,
    mips: [[f32; 2]; MAX_MIPS],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GlassDown {
    src_size: [f32; 2],
    dst_size: [f32; 2],
}

pub(crate) struct GlassPipelines {
    down_first: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    down_next: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    glass: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

pub(crate) struct GlassCache {
    width: usize,
    height: usize,
    snapshot: Retained<ProtocolObject<dyn MTLTexture>>,
    pyramid: Retained<ProtocolObject<dyn MTLTexture>>,
    levels: Vec<(usize, usize)>,
}

impl GlassGpu {
    pub(crate) fn from_glass(glass: &Glass) -> Self {
        Self {
            origin: [glass.bounds.origin.x.0, glass.bounds.origin.y.0],
            size: [glass.bounds.size.width.0, glass.bounds.size.height.0],
            mask_origin: [
                glass.content_mask.bounds.origin.x.0,
                glass.content_mask.bounds.origin.y.0,
            ],
            mask_size: [
                glass.content_mask.bounds.size.width.0,
                glass.content_mask.bounds.size.height.0,
            ],
            radius: glass.corner_radius.0,
            scale: glass.scale,
            regular: u32::from(glass.regular.as_bool()),
            dark: u32::from(glass.dark.as_bool()),
        }
    }
}

pub(crate) fn build_pipelines(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
) -> Result<GlassPipelines> {
    let sampler_descriptor = MTLSamplerDescriptor::new();
    sampler_descriptor.setMinFilter(MTLSamplerMinMagFilter::Linear);
    sampler_descriptor.setMagFilter(MTLSamplerMinMagFilter::Linear);
    sampler_descriptor.setMipFilter(MTLSamplerMipFilter::Nearest);
    sampler_descriptor.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    sampler_descriptor.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    let sampler = device
        .newSamplerStateWithDescriptor(&sampler_descriptor)
        .context("creating glass sampler")?;
    Ok(GlassPipelines {
        down_first: build_pipeline(
            device,
            library,
            "glass_down_first",
            "glass_fullscreen_vertex",
            "glass_down_first",
            MTLPixelFormat::RGBA16Float,
            false,
        )?,
        down_next: build_pipeline(
            device,
            library,
            "glass_down_next",
            "glass_fullscreen_vertex",
            "glass_down_next",
            MTLPixelFormat::RGBA16Float,
            false,
        )?,
        glass: build_pipeline(
            device,
            library,
            "glass",
            "glass_vertex",
            "glass_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?,
        sampler,
    })
}

fn build_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    label: &str,
    vertex_name: &str,
    fragment_name: &str,
    pixel_format: MTLPixelFormat,
    premultiplied: bool,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
    let vertex = library
        .newFunctionWithName(&NSString::from_str(vertex_name))
        .with_context(|| format!("locating {vertex_name}"))?;
    let fragment = library
        .newFunctionWithName(&NSString::from_str(fragment_name))
        .with_context(|| format!("locating {fragment_name}"))?;
    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setLabel(Some(&NSString::from_str(label)));
    descriptor.setVertexFunction(Some(vertex.as_ref()));
    descriptor.setFragmentFunction(Some(fragment.as_ref()));
    let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color.setPixelFormat(pixel_format);
    color.setBlendingEnabled(premultiplied);
    if premultiplied {
        color.setRgbBlendOperation(objc2_metal::MTLBlendOperation::Add);
        color.setAlphaBlendOperation(objc2_metal::MTLBlendOperation::Add);
        color.setSourceRGBBlendFactor(objc2_metal::MTLBlendFactor::One);
        color.setSourceAlphaBlendFactor(objc2_metal::MTLBlendFactor::One);
        color.setDestinationRGBBlendFactor(objc2_metal::MTLBlendFactor::OneMinusSourceAlpha);
        color.setDestinationAlphaBlendFactor(objc2_metal::MTLBlendFactor::OneMinusSourceAlpha);
    }
    descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Invalid);
    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .with_context(|| format!("creating {label} pipeline"))
}

pub(crate) fn ensure_cache(
    device: &ProtocolObject<dyn MTLDevice>,
    cache: &mut Option<GlassCache>,
    width: usize,
    height: usize,
    apple_gpu: bool,
) -> Result<()> {
    if cache
        .as_ref()
        .is_some_and(|cache| cache.width == width && cache.height == height)
    {
        return Ok(());
    }
    let snapshot = make_texture(
        device,
        width,
        height,
        MTLPixelFormat::BGRA8Unorm,
        1,
        apple_gpu,
    )?;
    let mut levels = Vec::new();
    let mut mip_w = (width / 2).max(1);
    let mut mip_h = (height / 2).max(1);
    levels.push((mip_w, mip_h));
    while levels.len() < MAX_MIPS && (mip_w > 1 || mip_h > 1) {
        mip_w = (mip_w / 2).max(1);
        mip_h = (mip_h / 2).max(1);
        levels.push((mip_w, mip_h));
    }
    let pyramid = make_texture(
        device,
        levels[0].0,
        levels[0].1,
        MTLPixelFormat::RGBA16Float,
        levels.len(),
        apple_gpu,
    )?;
    *cache = Some(GlassCache {
        width,
        height,
        snapshot,
        pyramid,
        levels,
    });
    Ok(())
}

fn make_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    width: usize,
    height: usize,
    format: MTLPixelFormat,
    mip_count: usize,
    apple_gpu: bool,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>> {
    let descriptor = MTLTextureDescriptor::new();
    unsafe {
        descriptor.setWidth(width);
        descriptor.setHeight(height);
        descriptor.setMipmapLevelCount(mip_count);
    }
    descriptor.setPixelFormat(format);
    descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    descriptor.setStorageMode(if apple_gpu || cfg!(target_os = "ios") {
        MTLStorageMode::Private
    } else {
        MTLStorageMode::Managed
    });
    device
        .newTextureWithDescriptor(&descriptor)
        .context("allocating glass texture")
}

pub(crate) fn draw_glasses(
    device: &ProtocolObject<dyn MTLDevice>,
    pipelines: &GlassPipelines,
    cache: &GlassCache,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    framebuffer: &ProtocolObject<dyn MTLTexture>,
    glasses: &ProtocolObject<dyn MTLBuffer>,
    glass_offset: usize,
    range: std::ops::Range<usize>,
    apple_gpu: bool,
) -> Result<()> {
    let blit = command_buffer
        .blitCommandEncoder()
        .context("creating glass snapshot encoder")?;
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            framebuffer,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize {
                width: cache.width,
                height: cache.height,
                depth: 1,
            },
            &cache.snapshot,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
        );
    }
    blit.endEncoding();

    build_pyramid(pipelines, cache, command_buffer)?;

    let pass = MTLRenderPassDescriptor::new();
    let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(framebuffer));
    color.setLoadAction(MTLLoadAction::Load);
    color.setStoreAction(MTLStoreAction::Store);
    let encoder = command_buffer
        .renderCommandEncoderWithDescriptor(&pass)
        .context("creating glass encoder")?;
    encoder.setViewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: cache.width as f64,
        height: cache.height as f64,
        znear: 0.0,
        zfar: 1.0,
    });
    let mut mips = [[1.0, 1.0]; MAX_MIPS];
    for (index, level) in cache.levels.iter().enumerate() {
        mips[index] = [level.0 as f32, level.1 as f32];
    }
    let globals = GlassGlobals {
        viewport: [cache.width as f32, cache.height as f32],
        scale: 1.0,
        mip_count: cache.levels.len() as f32,
        mips,
    };
    encoder.setRenderPipelineState(&pipelines.glass);
    unsafe {
        encoder.setVertexBuffer_offset_atIndex(Some(glasses), glass_offset, 0);
        encoder.setFragmentBuffer_offset_atIndex(Some(glasses), glass_offset, 0);
        encoder.setVertexBytes_length_atIndex(
            ptr::NonNull::from(&globals).cast(),
            mem::size_of_val(&globals),
            1,
        );
        encoder.setFragmentBytes_length_atIndex(
            ptr::NonNull::from(&globals).cast(),
            mem::size_of_val(&globals),
            1,
        );
        encoder.setFragmentTexture_atIndex(Some(&cache.snapshot), 0);
        encoder.setFragmentTexture_atIndex(Some(&cache.pyramid), 1);
        encoder.setFragmentSamplerState_atIndex(Some(&pipelines.sampler), 0);
        encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
            MTLPrimitiveType::TriangleStrip,
            0,
            4,
            range.len(),
            range.start,
        );
    }
    encoder.endEncoding();
    let _ = (device, apple_gpu);
    Ok(())
}

fn build_pyramid(
    pipelines: &GlassPipelines,
    cache: &GlassCache,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
) -> Result<()> {
    let mut src_size = [cache.width as f32, cache.height as f32];
    for (level, &(width, height)) in cache.levels.iter().enumerate() {
        let pass = MTLRenderPassDescriptor::new();
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&cache.pyramid));
        color.setLevel(level);
        color.setLoadAction(MTLLoadAction::DontCare);
        color.setStoreAction(MTLStoreAction::Store);
        let encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&pass)
            .context("creating glass pyramid encoder")?;
        encoder.setViewport(MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: width as f64,
            height: height as f64,
            znear: 0.0,
            zfar: 1.0,
        });
        let down = GlassDown {
            src_size,
            dst_size: [width as f32, height as f32],
        };
        let pipeline = if level == 0 {
            &pipelines.down_first
        } else {
            &pipelines.down_next
        };
        encoder.setRenderPipelineState(pipeline);
        let source = if level == 0 {
            cache.snapshot.clone()
        } else {
            unsafe {
                cache
                    .pyramid
                    .newTextureViewWithPixelFormat_textureType_levels_slices(
                        MTLPixelFormat::RGBA16Float,
                        MTLTextureType::Type2D,
                        NSRange {
                            location: level - 1,
                            length: 1,
                        },
                        NSRange {
                            location: 0,
                            length: 1,
                        },
                    )
            }
            .context("viewing the previous glass mip")?
        };
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(&source), 0);
            encoder.setFragmentSamplerState_atIndex(Some(&pipelines.sampler), 0);
            encoder.setFragmentBytes_length_atIndex(
                ptr::NonNull::from(&down).cast(),
                mem::size_of_val(&down),
                0,
            );
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        src_size = [width as f32, height as f32];
    }
    Ok(())
}
