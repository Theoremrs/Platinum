use crate::custom_pass::{
    self, COUNTERS, FrameTiming, LIMITS, MetalFrame, MetalPass, MetalSurface, PresentEvent,
    RenderDiagnosticKind, RendererIdentity, bump,
};
use crate::metal_atlas::MetalAtlas;
use anyhow::{Context as _, Result};
use block2::RcBlock;
use gpui::{
    AtlasTextureId, BackdropMaterial, Bounds, ContentMask, Corners, DevicePixels, Hsla,
    PaintSurface, PaintedPath, Point, PrimitiveBatch, ScaledPixels, Scene, Size, SurfaceAlpha,
    SurfaceRowOrder, quad_depth, quad_depth_scale, size,
};
#[cfg(any(test, feature = "bench-support", feature = "test-support"))]
use image::RgbaImage;
use objc2::{Message, msg_send, rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceDisplayP3};
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBufferGetHeight,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferGetWidthOfPlane, kCVPixelFormatType_32BGRA,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, kCVReturnSuccess,
};
use objc2_foundation::{NSRange, NSString};
#[cfg(target_os = "macos")]
use objc2_metal::MTLCopyAllDevices;
#[cfg(any(test, feature = "bench-support", feature = "test-support"))]
use objc2_metal::MTLRegion;
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLBuffer, MTLClearColor, MTLCommandBuffer,
    MTLCommandEncoder, MTLCommandQueue, MTLCompareFunction, MTLCreateSystemDefaultDevice,
    MTLDepthStencilDescriptor, MTLDepthStencilState, MTLDevice, MTLDrawable, MTLGPUFamily,
    MTLLibrary, MTLLoadAction, MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState,
    MTLResourceOptions, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage, MTLViewport,
};
use objc2_metal::{MTLBlitCommandEncoder, MTLOrigin, MTLResource, MTLSize};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use parking_lot::Mutex;

use std::{
    cell::{Cell, OnceCell},
    collections::HashMap,
    mem,
    mem::MaybeUninit,
    ops::Range,
    ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

#[cfg(not(feature = "runtime_shaders"))]
const SHADERS_METALLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders.metallib"));
#[cfg(feature = "runtime_shaders")]
const SHADERS_SOURCE_FILE: &str = include_str!(concat!(env!("OUT_DIR"), "/stitched_shaders.metal"));
/// Metal requires the offset a buffer is bound at to be 256-byte aligned.
const INSTANCE_BUFFER_ALIGNMENT: usize = 256;
const MAX_INSTANCE_BUFFER_SIZE: usize = 256 * 1024 * 1024;

pub type Context = Arc<Mutex<InstanceBufferPool>>;
pub type Renderer = MetalRenderer;

pub fn new_renderer(
    context: self::Context,
    transparent: bool,
    use_display_p3: bool,
) -> Result<Renderer> {
    MetalRenderer::new(context, transparent, use_display_p3)
}

pub struct InstanceBufferPool {
    buffer_size: usize,
    buffers: Vec<InstanceBuffer>,
}

impl Default for InstanceBufferPool {
    fn default() -> Self {
        Self {
            buffer_size: 2 * 1024 * 1024,
            buffers: Vec::new(),
        }
    }
}

struct InstanceBuffer {
    metal_buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    size: usize,
}

// SAFETY: Each buffer has one CPU writer and returns to the mutex-protected pool only after GPU completion.
unsafe impl Send for InstanceBuffer {}

impl InstanceBufferPool {
    pub(crate) fn reset(&mut self, buffer_size: usize) {
        self.buffer_size = buffer_size;
        self.buffers.clear();
    }

    fn acquire(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        unified_memory: bool,
    ) -> Result<InstanceBuffer> {
        if let Some(buffer) = self.buffers.pop() {
            return Ok(buffer);
        }
        let options = if unified_memory {
            MTLResourceOptions::StorageModeShared
                // Buffers are write only which can benefit from the combined cache
                // https://developer.apple.com/documentation/metal/mtlresourceoptions/cpucachemodewritecombined
                | MTLResourceOptions::CPUCacheModeWriteCombined
        } else {
            MTLResourceOptions::StorageModeManaged
        };
        let buffer = device
            .newBufferWithLength_options(self.buffer_size, options)
            .with_context(|| format!("allocating {}-byte instance buffer", self.buffer_size))?;
        Ok(InstanceBuffer {
            metal_buffer: buffer,
            size: self.buffer_size,
        })
    }

    fn release(&mut self, buffer: InstanceBuffer) {
        if buffer.size == self.buffer_size {
            self.buffers.push(buffer)
        }
    }
}

pub struct MetalRenderer {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    layer: Option<Retained<CAMetalLayer>>,
    is_apple_gpu: bool,
    is_unified_memory: bool,
    presents_with_transaction: bool,
    /// For headless rendering, tracks whether output should be opaque
    opaque: bool,
    /// Whether the last scene drawn to the layer let native views show through it.
    shows_native_views: bool,
    command_queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    path_tiles_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    shadows_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quads_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    opaque_quads_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    underlines_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    monochrome_sprites_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    polychrome_sprites_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    surfaces_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    // THEOREM PATCH: BGRA surfaces, drawn from one texture.
    surfaces_bgra_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    native_views_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    // THEOREM PATCH (GPU-001, GPU-005): custom pass compositing and backdrop materials.
    custom_surfaces_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    backdrop_blur_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    backdrop_composite_pipeline_state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Bound in place of a backdrop texture when a material draws its tint only.
    backdrop_placeholder: Retained<ProtocolObject<dyn MTLTexture>>,
    /// Capture and blur targets, grown on demand up to the backdrop limit.
    backdrop_textures: Option<BackdropTextures>,
    renderer_id: u64,
    frame_index: u64,
    depth_write_state: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    depth_test_state: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    depth_texture: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
    sprite_atlas: Arc<MetalAtlas>,
    core_video_texture_cache: CFRetained<CVMetalTextureCache>,
    /// Offscreen render target reused across `render_scene` calls when
    /// rendering headlessly without reading pixels back.
    #[cfg(any(test, feature = "bench-support", feature = "test-support"))]
    headless_render_target: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
}

impl MetalRenderer {
    /// Creates a new MetalRenderer with a CAMetalLayer for window-based rendering.
    pub fn new(
        instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
        transparent: bool,
        use_display_p3: bool,
    ) -> Result<Self> {
        let device = Self::create_device()?;
        let layer = CAMetalLayer::new();
        Self::configure_layer(&layer, &device, transparent, use_display_p3);
        Self::new_internal(device, Some(layer), !transparent, instance_buffer_pool)
    }

    /// Creates a renderer for a CAMetalLayer owned by a platform view, such as
    /// the backing layer UIKit creates for a view whose `layerClass` is
    /// `CAMetalLayer`. The renderer retains the layer.
    pub fn from_layer(
        instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
        layer: &CAMetalLayer,
        transparent: bool,
    ) -> Result<Self> {
        let device = Self::create_device()?;
        let layer = layer.retain();
        Self::configure_layer(&layer, &device, transparent, false);
        Self::new_internal(device, Some(layer), !transparent, instance_buffer_pool)
    }

    fn configure_layer(
        layer: &CAMetalLayer,
        device: &ProtocolObject<dyn MTLDevice>,
        transparent: bool,
        use_display_p3: bool,
    ) {
        layer.setDevice(Some(device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        if use_display_p3 {
            // SAFETY: The constant is extern, from Core Graphics
            let display_p3_name = unsafe { kCGColorSpaceDisplayP3 };
            if let Some(display_p3_color_space) = CGColorSpace::with_name(Some(display_p3_name)) {
                layer.setColorspace(Some(&display_p3_color_space));
            } else {
                log::error!("unable to create the Display P3 color space");
            }
        }
        // Support direct-to-display rendering if the window is not transparent
        // https://developer.apple.com/documentation/metal/managing-your-game-window-for-metal-in-macos
        layer.setOpaque(!transparent);
        layer.setMaximumDrawableCount(3);
        // Allow texture reading for visual tests and UI automation screenshots
        // (captures without ScreenCaptureKit). Only debug builds pay the
        // presentation cost, even when `test-support` is compiled in.
        #[cfg(all(feature = "test-support", debug_assertions))]
        layer.setFramebufferOnly(false);
        layer.setNeedsDisplayOnBoundsChange(true);
        // UIKit sizes a view's backing layer itself; only AppKit-hosted
        // layers need to track their superlayer's bounds.
        #[cfg(target_os = "macos")]
        layer.setAutoresizingMask(
            objc2_quartz_core::CAAutoresizingMask::LayerWidthSizable
                | objc2_quartz_core::CAAutoresizingMask::LayerHeightSizable,
        );
    }

    /// Creates a new headless MetalRenderer for offscreen rendering without a window.
    ///
    /// This renderer can render scenes to images without requiring a CAMetalLayer,
    /// window, or AppKit. Use `render_scene_to_image()` to render scenes.
    #[cfg(any(test, feature = "bench-support", feature = "test-support"))]
    pub fn new_headless(instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>) -> Result<Self> {
        let device = Self::create_device()?;
        Self::new_internal(device, None, true, instance_buffer_pool)
    }

    #[cfg(target_os = "macos")]
    fn create_device() -> Result<Retained<ProtocolObject<dyn MTLDevice>>> {
        // Prefer low‐power integrated GPUs on Intel Mac. On Apple
        // Silicon, there is only ever one GPU, so this is equivalent to
        // `metal::Device::system_default()`.
        if let Some(device) = MTLCopyAllDevices()
            .iter()
            .min_by_key(|device| (device.isRemovable(), !device.isLowPower()))
        {
            Ok(device)
        } else {
            // For some reason `all()` can return an empty list, see https://github.com/zed-industries/zed/issues/37689
            // In that case, we fall back to the system default device.
            log::error!(
                "Unable to enumerate Metal devices; attempting to use system default device"
            );
            Self::system_default_device()
        }
    }

    #[cfg(target_os = "ios")]
    fn create_device() -> Result<Retained<ProtocolObject<dyn MTLDevice>>> {
        Self::system_default_device()
    }

    fn system_default_device() -> Result<Retained<ProtocolObject<dyn MTLDevice>>> {
        MTLCreateSystemDefaultDevice().context("accessing a compatible Metal device")
    }

    fn new_internal(
        device: Retained<ProtocolObject<dyn MTLDevice>>,
        layer: Option<Retained<CAMetalLayer>>,
        opaque: bool,
        instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
    ) -> Result<Self> {
        #[cfg(feature = "runtime_shaders")]
        let library = device
            .newLibraryWithSource_options_error(
                &NSString::from_str(SHADERS_SOURCE_FILE),
                Some(&objc2_metal::MTLCompileOptions::new()),
            )
            .context("building Metal library")?;
        #[cfg(not(feature = "runtime_shaders"))]
        let library = device
            .newLibraryWithData_error(&dispatch2::DispatchData::from_static_bytes(
                SHADERS_METALLIB,
            ))
            .context("loading Metal library")?;

        // Shared memory can be used only if CPU and GPU share the same memory space.
        // https://developer.apple.com/documentation/metal/setting-resource-storage-modes
        // iOS does not support managed resources. Its simulator may report a
        // non-unified host GPU even though resources must still use shared storage.
        let is_unified_memory = cfg!(target_os = "ios") || device.hasUnifiedMemory();
        // Only Apple GPUs can create shared-storage textures on macOS.
        // https://developer.apple.com/documentation/metal/mtlgpufamily
        let is_apple_gpu = device.supportsFamily(MTLGPUFamily::Apple1);

        let path_tiles_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "path_tiles",
            "path_tile_vertex",
            "path_tile_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        let shadows_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "shadows",
            "shadow_vertex",
            "shadow_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        let quads_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "quads",
            "quad_vertex",
            "quad_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        let opaque_quads_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "opaque_quads",
            "opaque_quad_vertex",
            "opaque_quad_fragment",
            MTLPixelFormat::BGRA8Unorm,
            false,
        )?;
        let underlines_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "underlines",
            "underline_vertex",
            "underline_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        let monochrome_sprites_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "monochrome_sprites",
            "monochrome_sprite_vertex",
            "monochrome_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        let polychrome_sprites_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "polychrome_sprites",
            "polychrome_sprite_vertex",
            "polychrome_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        let surfaces_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "surfaces",
            "surface_vertex",
            "surface_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        // THEOREM PATCH: BGRA surfaces.
        let surfaces_bgra_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "surfaces_bgra",
            "surface_vertex",
            "surface_bgra_fragment",
            MTLPixelFormat::BGRA8Unorm,
            true,
        )?;
        // Blending is off so that the transparent output replaces what was drawn beneath it.
        let native_views_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "native_views",
            "native_view_vertex",
            "native_view_fragment",
            MTLPixelFormat::BGRA8Unorm,
            false,
        )?;

        // THEOREM PATCH (GPU-001, GPU-005): custom pass textures and backdrop
        // composites hold premultiplied color.
        let custom_surfaces_pipeline_state = build_premultiplied_pipeline_state(
            &device,
            &library,
            "custom_surfaces",
            "custom_surface_vertex",
            "custom_surface_fragment",
            true,
        )?;
        let backdrop_blur_pipeline_state = build_premultiplied_pipeline_state(
            &device,
            &library,
            "backdrop_blur",
            "backdrop_fullscreen_vertex",
            "backdrop_blur_fragment",
            false,
        )?;
        let backdrop_composite_pipeline_state = build_premultiplied_pipeline_state(
            &device,
            &library,
            "backdrop_composite",
            "backdrop_composite_vertex",
            "backdrop_composite_fragment",
            true,
        )?;
        let backdrop_placeholder = {
            let descriptor = MTLTextureDescriptor::new();
            // SAFETY: A 1x1 2D texture is within every device's limits.
            unsafe {
                descriptor.setWidth(1);
                descriptor.setHeight(1);
            }
            descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            descriptor.setUsage(MTLTextureUsage::ShaderRead);
            descriptor.setStorageMode(MTLStorageMode::Private);
            device
                .newTextureWithDescriptor(&descriptor)
                .context("allocating backdrop placeholder texture")?
        };

        let depth_write_state = build_depth_stencil_state(&device, true)?;
        let depth_test_state = build_depth_stencil_state(&device, false)?;

        let command_queue = device.newCommandQueue().context("creating command queue")?;
        let renderer_id = custom_pass::next_renderer_id();
        custom_pass::record_identity(RendererIdentity {
            renderer_id,
            device: Retained::as_ptr(&device) as *const () as usize,
            command_queue: Retained::as_ptr(&command_queue) as *const () as usize,
        });
        let supports_shared_storage = cfg!(target_os = "ios") || is_apple_gpu;
        #[expect(
            clippy::arc_with_non_send_sync,
            reason = "PlatformWindow::sprite_atlas requires Arc, not Send or Sync"
        )]
        let sprite_atlas = Arc::new(MetalAtlas::new(device.clone(), supports_shared_storage));
        let mut cache = ptr::null_mut();
        // SAFETY: The output pointer is writable and both optional attribute dictionaries are absent.
        let status = unsafe {
            CVMetalTextureCache::create(None, None, &device, None, ptr::NonNull::from(&mut cache))
        };
        anyhow::ensure!(
            status == kCVReturnSuccess,
            "creating CoreVideo Metal texture cache: status {status}"
        );
        let cache = ptr::NonNull::new(cache).context("retrieving CoreVideo Metal texture cache")?;
        // SAFETY: The successful create call transfers ownership of this non-null cache.
        let core_video_texture_cache = unsafe { CFRetained::from_raw(cache) };

        Ok(Self {
            device,
            layer,
            presents_with_transaction: false,
            is_apple_gpu,
            is_unified_memory,
            opaque,
            shows_native_views: false,
            command_queue,
            path_tiles_pipeline_state,
            shadows_pipeline_state,
            quads_pipeline_state,
            opaque_quads_pipeline_state,
            underlines_pipeline_state,
            monochrome_sprites_pipeline_state,
            polychrome_sprites_pipeline_state,
            surfaces_pipeline_state,
            surfaces_bgra_pipeline_state,
            native_views_pipeline_state,
            custom_surfaces_pipeline_state,
            backdrop_blur_pipeline_state,
            backdrop_composite_pipeline_state,
            backdrop_placeholder,
            backdrop_textures: None,
            renderer_id,
            frame_index: 0,
            depth_write_state,
            depth_test_state,
            depth_texture: None,
            instance_buffer_pool,
            sprite_atlas,
            core_video_texture_cache,
            #[cfg(any(test, feature = "bench-support", feature = "test-support"))]
            headless_render_target: None,
        })
    }

    pub fn layer(&self) -> Option<&CAMetalLayer> {
        self.layer.as_deref()
    }

    pub fn layer_ptr(&self) -> *mut CAMetalLayer {
        self.layer
            .as_ref()
            .map(|layer| Retained::as_ptr(layer).cast_mut())
            .unwrap_or(ptr::null_mut())
    }

    pub fn sprite_atlas(&self) -> &Arc<MetalAtlas> {
        &self.sprite_atlas
    }

    pub fn presents_with_transaction(&self) -> bool {
        self.presents_with_transaction
    }

    pub fn set_presents_with_transaction(&mut self, presents_with_transaction: bool) {
        self.presents_with_transaction = presents_with_transaction;
        if let Some(layer) = &self.layer {
            layer.setPresentsWithTransaction(presents_with_transaction);
        }
    }

    pub fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        if let Some(layer) = &self.layer {
            layer.setDrawableSize(CGSize::new(size.width.0 as f64, size.height.0 as f64));
        }
    }

    pub fn update_transparency(&mut self, transparent: bool) {
        self.opaque = !transparent;
        if let Some(layer) = &self.layer {
            layer.setOpaque(self.opaque && !self.shows_native_views);
        }
    }

    pub fn destroy(&self) {
        // nothing to do
    }

    /// THEOREM PATCH (GPU-002): identifies this renderer in custom pass frames,
    /// diagnostics, timings and [`custom_pass::renderer_identity`].
    pub fn renderer_id(&self) -> u64 {
        self.renderer_id
    }

    pub fn draw(&mut self, scene: &Scene) {
        let layer = match &self.layer {
            Some(l) => l.clone(),
            None => {
                log::error!(
                    "draw() called on headless renderer - use render_scene_to_image() instead"
                );
                return;
            }
        };
        // Native views sit beneath the layer, so it can only be opaque, and
        // eligible for direct-to-display presentation, while none are showing.
        let shows_native_views = !scene.native_views.is_empty();
        if shows_native_views != self.shows_native_views {
            self.shows_native_views = shows_native_views;
            layer.setOpaque(self.opaque && !shows_native_views);
        }
        // THEOREM PATCH (GPU-005): a backdrop material copies from the drawable,
        // which must then be readable. Only frames that draw one give up the
        // framebuffer-only fast path. Debug test builds keep it readable always.
        #[cfg(not(all(feature = "test-support", debug_assertions)))]
        {
            let framebuffer_only = !scene
                .surfaces
                .iter()
                .any(|surface| surface.backdrop.is_some());
            if layer.framebufferOnly() != framebuffer_only {
                layer.setFramebufferOnly(framebuffer_only);
            }
        }
        let Some(drawable) = layer.nextDrawable() else {
            log::error!(
                "failed to retrieve next drawable, drawable size: {:?}",
                layer.drawableSize()
            );
            return;
        };
        // The drawable was sized when the layer handed it out, which can be
        // before a resize the layer has since taken.
        let texture = drawable.texture();
        let viewport_size: Size<DevicePixels> = size(
            (texture.width() as i32).into(),
            (texture.height() as i32).into(),
        );

        let command_buffer = match self.render_frame(scene, &drawable.texture(), viewport_size) {
            Ok(command_buffer) => command_buffer,
            Err(error) => {
                log::error!("failed to render: {error:#}");
                return;
            }
        };

        // THEOREM PATCH (GPU-008): record when the frame reached the display.
        if custom_pass::frame_timing_enabled() {
            let renderer_id = self.renderer_id;
            let frame_index = self.frame_index;
            let block = RcBlock::new(
                move |drawable: ptr::NonNull<ProtocolObject<dyn MTLDrawable>>| {
                    // SAFETY: Metal passes the live drawable; `presentedTime`
                    // returns a CFTimeInterval (f64) and has no side effects.
                    let presented_time: f64 =
                        unsafe { msg_send![drawable.as_ref(), presentedTime] };
                    custom_pass::push_present(PresentEvent {
                        renderer_id,
                        frame_index,
                        presented_time,
                    });
                },
            );
            // SAFETY: Metal copies the block and calls it once after presentation.
            unsafe { drawable.addPresentedHandler(RcBlock::as_ptr(&block)) };
        }

        if self.presents_with_transaction {
            command_buffer.commit();
            command_buffer.waitUntilScheduled();
            drawable.present();
        } else {
            command_buffer.presentDrawable(ProtocolObject::from_ref(&*drawable));
            command_buffer.commit();
        }
    }

    fn render_frame(
        &mut self,
        scene: &Scene,
        texture: &ProtocolObject<dyn MTLTexture>,
        viewport_size: Size<DevicePixels>,
    ) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>> {
        // THEOREM PATCH (GPU-002, GPU-008): count the frame and run custom passes
        // in their own command buffer, committed before this frame's.
        let encode_start = Instant::now();
        self.frame_index += 1;
        bump(&COUNTERS.frames, 1);
        let custom = self.encode_custom_passes(scene)?;

        let mut writer = InstanceBufferWriter::new(
            &self.device,
            &self.instance_buffer_pool,
            self.is_unified_memory,
        )?;
        let instance_bindings = write_instances(scene, &mut writer).with_context(|| {
            format!(
                "writing instance data: {} paths, {} shadows, {} quads, {} underlines, {} mono, {} poly, {} surfaces",
                scene.paths.len(),
                scene.shadows.len(),
                scene.quads.len(),
                scene.underlines.len(),
                scene.monochrome_sprites.len(),
                scene.polychrome_sprites.len(),
                scene.surfaces.len(),
            )
        })?;
        let mut surface_textures = Vec::new();
        let mut backdrop_captures = 0;
        let command_buffer = self.draw_primitives_to_texture(
            scene,
            &instance_bindings,
            texture,
            viewport_size,
            &mut surface_textures,
            &custom,
            &mut backdrop_captures,
        )?;

        let timing = custom_pass::frame_timing_enabled().then(|| FrameTiming {
            renderer_id: self.renderer_id,
            frame_index: self.frame_index,
            cpu_encode_seconds: encode_start.elapsed().as_secs_f64(),
            custom_surfaces: custom.textures.len() as u32,
            backdrop_captures,
            device_allocated_bytes: self.device.currentAllocatedSize() as u64,
            ..FrameTiming::default()
        });
        let custom_span = custom.span.clone();
        // THEOREM PATCH (LB-01): each surface's release value is held with its
        // textures until this frame's GPU work completes, which is when its
        // producer may reuse the buffer.
        let surface_releases: Vec<_> = scene
            .surfaces
            .iter()
            .filter_map(|surface| surface.release.clone())
            .collect();
        let instance_buffer_pool = self.instance_buffer_pool.clone();
        let frame_resources = Cell::new(Some((
            writer.finish(),
            surface_textures,
            custom.textures,
            surface_releases,
        )));
        let block = RcBlock::new(
            move |command_buffer: ptr::NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                if let Some((
                    instance_buffer,
                    _surface_textures,
                    _custom_textures,
                    _surface_releases,
                )) = frame_resources.take()
                {
                    instance_buffer_pool.lock().release(instance_buffer);
                }
                if let Some(mut timing) = timing {
                    // SAFETY: Metal passes the completed command buffer.
                    let (gpu_start, gpu_end) = gpu_span(unsafe { command_buffer.as_ref() });
                    timing.gpu_start = gpu_start;
                    timing.gpu_end = gpu_end;
                    if let Some(span) = &custom_span {
                        (timing.custom_gpu_start, timing.custom_gpu_end) = span.get();
                    }
                    custom_pass::push_timing(timing);
                }
            },
        );
        // SAFETY: Metal copies the live block and invokes it once after this frame completes.
        // Its captures own the frame resources and use the pool mutex when returning the buffer.
        unsafe {
            command_buffer.addCompletedHandler(RcBlock::as_ptr(&block));
        }

        Ok(command_buffer)
    }

    /// Renders the scene to a texture and returns the pixel data as an RGBA image.
    /// This does not present the frame to screen - useful for visual testing
    /// where we want to capture what would be rendered without displaying it.
    ///
    /// Note: This requires a layer-backed renderer. For headless rendering,
    /// use `render_scene_to_image()` instead.
    #[cfg(any(test, feature = "test-support"))]
    pub fn render_to_image(&mut self, scene: &Scene) -> Result<RgbaImage> {
        let layer = self
            .layer
            .clone()
            .ok_or_else(|| anyhow::anyhow!("render_to_image requires a layer-backed renderer"))?;
        let viewport_size = layer.drawableSize();
        let viewport_size: Size<DevicePixels> = size(
            (viewport_size.width.ceil() as i32).into(),
            (viewport_size.height.ceil() as i32).into(),
        );
        // Taking a drawable would cost the window one of its few drawables,
        // so render into a texture we own.
        self.render_offscreen(scene, viewport_size)
    }

    /// Renders a scene to an image without requiring a window or CAMetalLayer.
    ///
    /// This is the primary method for headless rendering. It creates an offscreen
    /// texture, renders the scene to it, and returns the pixel data as an RGBA image.
    #[cfg(any(test, feature = "bench-support", feature = "test-support"))]
    pub fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> Result<RgbaImage> {
        if size.width.0 <= 0 || size.height.0 <= 0 {
            anyhow::bail!("Invalid size for render_scene_to_image: {:?}", size);
        }

        // Headless callers do not have a Cocoa event-loop pool to release
        // autoreleased command buffers and render-pass descriptors.
        objc2::rc::autoreleasepool(|_| self.render_offscreen(scene, size))
    }

    /// Renders a scene into a new offscreen texture of `size` and reads it
    /// back, without presenting anything.
    #[cfg(any(test, feature = "bench-support", feature = "test-support"))]
    fn render_offscreen(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<RgbaImage> {
        if size.width.0 <= 0 || size.height.0 <= 0 {
            anyhow::bail!("Invalid size for render_offscreen: {:?}", size);
        }

        let texture_descriptor = MTLTextureDescriptor::new();
        // SAFETY: The dimensions are positive and this descriptor creates a 2D texture.
        unsafe {
            texture_descriptor.setWidth(size.width.0 as usize);
            texture_descriptor.setHeight(size.height.0 as usize);
        }
        texture_descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        texture_descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        // Like the atlas, only Apple GPUs can create shared textures on macOS;
        // Intel Macs cannot, even with unified memory. iOS has no managed storage.
        let uses_shared_storage = cfg!(target_os = "ios") || self.is_apple_gpu;
        texture_descriptor.setStorageMode(if uses_shared_storage {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Managed
        });
        let target_texture = self
            .device
            .newTextureWithDescriptor(&texture_descriptor)
            .context("allocating offscreen render target")?;

        let command_buffer = self.render_frame(scene, &target_texture, size)?;

        // Managed textures require an explicit blit synchronize before the CPU
        // can read back the rendered data. Without this, get_bytes returns
        // stale zeros.
        if !uses_shared_storage {
            let blit = command_buffer
                .blitCommandEncoder()
                .context("creating blit command encoder")?;
            blit.synchronizeResource(ProtocolObject::from_ref(&*target_texture));
            blit.endEncoding();
        }

        command_buffer.commit();
        command_buffer.waitUntilCompleted();

        read_texture_to_image(&target_texture)
    }

    /// Renders a scene to a reused offscreen texture without reading pixels
    /// back or blocking on GPU completion.
    ///
    /// This mirrors the CPU cost of presenting a frame to a window (scene
    /// encoding, instance buffer writes, command submission) and is used by
    /// headless benchmark rendering, where the produced pixels are never
    /// inspected.
    #[cfg(any(test, feature = "bench-support", feature = "test-support"))]
    pub fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<()> {
        if size.width.0 <= 0 || size.height.0 <= 0 {
            anyhow::bail!("Invalid size for render_scene: {:?}", size);
        }

        objc2::rc::autoreleasepool(|_| {
            let needs_new_target = self.headless_render_target.as_ref().is_none_or(|texture| {
                texture.width() != size.width.0 as usize
                    || texture.height() != size.height.0 as usize
            });
            if needs_new_target {
                let texture_descriptor = MTLTextureDescriptor::new();
                unsafe {
                    texture_descriptor.setWidth(size.width.0 as usize);
                    texture_descriptor.setHeight(size.height.0 as usize);
                }
                texture_descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
                texture_descriptor
                    .setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
                texture_descriptor.setStorageMode(MTLStorageMode::Private);
                self.headless_render_target = Some(
                    self.device
                        .newTextureWithDescriptor(&texture_descriptor)
                        .context("allocating headless render target")?,
                );
            }
            let target_texture = self
                .headless_render_target
                .clone()
                .context("retrieving headless render target")?;

            let command_buffer = self.render_frame(scene, &target_texture, size)?;

            // Commit without waiting, mirroring presentation to a real window where
            // the CPU doesn't block on the GPU.
            command_buffer.commit();
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_primitives_to_texture(
        &mut self,
        scene: &Scene,
        instance_bindings: &InstanceBindings,
        texture: &ProtocolObject<dyn MTLTexture>,
        viewport_size: Size<DevicePixels>,
        surface_textures: &mut Vec<CFRetained<CVMetalTexture>>,
        custom: &CustomPassFrame,
        backdrop_captures: &mut u32,
    ) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>> {
        let command_queue = self.command_queue.clone();
        let command_buffer = command_queue
            .commandBuffer()
            .context("creating command buffer")?;
        let alpha = if self.opaque { 1. } else { 0. };
        let depth_texture = self.depth_texture_matching(texture)?;

        // THEOREM PATCH (GPU-005): each sampled backdrop splits the frame into
        // segments. A segment's opaque pre-pass draws only that segment's
        // quads, so a backdrop never samples anything painted after it.
        let backdrops = self.plan_backdrops(scene, texture);
        let quad_count = scene.quads.len();
        let mut segment_ends = backdrops
            .iter()
            .filter(|backdrop| backdrop.capture.is_some())
            .map(|backdrop| backdrop.quads_before)
            .chain([quad_count]);
        let depth_scale = quad_depth_scale(quad_count);

        let mut command_encoder = self.begin_segment(
            &command_buffer,
            texture,
            &depth_texture,
            viewport_size,
            Some(MTLClearColor {
                red: 0.,
                green: 0.,
                blue: 0.,
                alpha,
            }),
            depth_scale,
            quad_count,
            0..segment_ends.next().unwrap_or(quad_count),
            instance_bindings,
        )?;

        let mut quad_cursor: u32 = 0;
        let mut path_tile_cursor = 0;
        for batch in scene.batches() {
            // Quad shaders assign each quad its own depth.
            // In every other batch type, the depth is fixed to the position of the quad cursor.
            let depth_range = if matches!(&batch, PrimitiveBatch::Quads(_)) {
                (0.0, 1.0)
            } else {
                let depth = quad_depth(quad_cursor, depth_scale) as f64;
                (depth, depth)
            };
            set_viewport(&command_encoder, viewport_size, depth_range);

            match batch {
                PrimitiveBatch::Shadows(range) => {
                    self.draw_shadows(range, instance_bindings, &command_encoder)
                }
                PrimitiveBatch::Quads(range) => {
                    quad_cursor += range.len() as u32;
                    self.draw_quads(range, instance_bindings, &command_encoder)
                }
                PrimitiveBatch::Paths(range) => {
                    let tiles_start = path_tile_cursor;
                    path_tile_cursor += scene.paths[range]
                        .iter()
                        .map(PaintedPath::tile_count)
                        .sum::<usize>();
                    self.draw_path_tiles(
                        tiles_start..path_tile_cursor,
                        instance_bindings,
                        &command_encoder,
                    )
                }
                PrimitiveBatch::Underlines(range) => {
                    self.draw_underlines(range, instance_bindings, &command_encoder)
                }
                PrimitiveBatch::MonochromeSprites { texture_id, range } => self
                    .draw_monochrome_sprites(
                        texture_id,
                        range,
                        instance_bindings,
                        &command_encoder,
                    ),
                PrimitiveBatch::PolychromeSprites { texture_id, range } => self
                    .draw_polychrome_sprites(
                        texture_id,
                        range,
                        instance_bindings,
                        &command_encoder,
                    ),
                PrimitiveBatch::Surfaces(range) => {
                    let mut start = range.start;
                    for index in range.clone() {
                        let Some(material) = scene.surfaces[index].backdrop.as_ref() else {
                            continue;
                        };
                        if let Err(error) = self.draw_surfaces(
                            &scene.surfaces[start..index],
                            start,
                            instance_bindings,
                            &command_encoder,
                            surface_textures,
                            custom,
                        ) {
                            command_encoder.endEncoding();
                            return Err(error);
                        }
                        start = index + 1;
                        let Some(plan) = backdrops
                            .iter()
                            .find(|backdrop| backdrop.surface_index == index)
                        else {
                            // Entirely clipped away.
                            continue;
                        };
                        if let Some(region) = plan.capture {
                            command_encoder.endEncoding();
                            self.capture_backdrop(&command_buffer, texture, region, material)?;
                            *backdrop_captures += 1;
                            command_encoder = self.begin_segment(
                                &command_buffer,
                                texture,
                                &depth_texture,
                                viewport_size,
                                None,
                                depth_scale,
                                quad_count,
                                quad_cursor as usize..segment_ends.next().unwrap_or(quad_count),
                                instance_bindings,
                            )?;
                            set_viewport(&command_encoder, viewport_size, depth_range);
                        }
                        self.draw_backdrop(
                            &command_encoder,
                            &scene.surfaces[index],
                            material,
                            plan.capture,
                        );
                    }
                    if let Err(error) = self.draw_surfaces(
                        &scene.surfaces[start..range.end],
                        start,
                        instance_bindings,
                        &command_encoder,
                        surface_textures,
                        custom,
                    ) {
                        command_encoder.endEncoding();
                        return Err(error);
                    }
                }
                PrimitiveBatch::NativeViews(range) => {
                    self.draw_native_views(range, instance_bindings, &command_encoder)
                }
                PrimitiveBatch::SubpixelSprites { .. } => unreachable!(),
            }
        }

        command_encoder.endEncoding();

        Ok(command_buffer)
    }

    /// THEOREM PATCH (GPU-005): starts a render pass over `texture` that
    /// clears it, or loads what earlier segments drew when `clear` is `None`,
    /// then draws the opaque quads in `quads` front to back.
    #[allow(clippy::too_many_arguments)]
    fn begin_segment(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        texture: &ProtocolObject<dyn MTLTexture>,
        depth_texture: &ProtocolObject<dyn MTLTexture>,
        viewport_size: Size<DevicePixels>,
        clear: Option<MTLClearColor>,
        depth_scale: f32,
        quad_count: usize,
        quads: Range<usize>,
        instance_bindings: &InstanceBindings,
    ) -> Result<Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>> {
        let command_encoder = new_command_encoder_for_texture(
            command_buffer,
            texture,
            depth_texture,
            viewport_size,
            clear,
        )?;
        // SAFETY: Metal copies both values, which match every vertex shader's
        // `GlobalInputIndex_ViewportSize` and `GlobalInputIndex_DepthScale` arguments.
        unsafe {
            command_encoder.setVertexBytes_length_atIndex(
                ptr::NonNull::from(&viewport_size).cast(),
                mem::size_of_val(&viewport_size),
                GlobalInputIndex::ViewportSize as usize,
            );
            command_encoder.setVertexBytes_length_atIndex(
                ptr::NonNull::from(&depth_scale).cast(),
                mem::size_of_val(&depth_scale),
                GlobalInputIndex::DepthScale as usize,
            );
        }
        self.draw_opaque_quads(quad_count, quads, instance_bindings, &command_encoder);
        command_encoder.setDepthStencilState(Some(&self.depth_test_state));
        Ok(command_encoder)
    }

    /// THEOREM PATCH (GPU-002): runs the frame's registered custom passes in
    /// one extra command buffer on this renderer's queue and commits it, so
    /// the frame's own command buffer, committed later, reads finished
    /// textures. Encodes nothing, and creates no command buffer, when the
    /// scene has no custom surface.
    fn encode_custom_passes(&self, scene: &Scene) -> Result<CustomPassFrame> {
        let mut frame = CustomPassFrame::default();
        if !scene
            .surfaces
            .iter()
            .any(|surface| surface.custom.is_some())
        {
            return Ok(frame);
        }
        bump(&COUNTERS.frames_with_custom, 1);
        let reject = |kind| {
            custom_pass::report(self.renderer_id, self.frame_index, kind);
            bump(&COUNTERS.custom_rejected, 1);
        };

        let mut accepted: Vec<(usize, Arc<dyn MetalPass>, Size<DevicePixels>)> = Vec::new();
        for (index, surface) in scene.surfaces.iter().enumerate() {
            let Some(payload) = &surface.custom else {
                continue;
            };
            let Some(MetalSurface(pass)) = (*payload.0).downcast_ref::<MetalSurface>() else {
                reject(RenderDiagnosticKind::UnsupportedPayload);
                continue;
            };
            if !custom_pass::is_registered(&**pass) {
                reject(RenderDiagnosticKind::UnregisteredPass {
                    label: pass.label(),
                });
                continue;
            }
            let surface_size = size(
                DevicePixels(surface.bounds.size.width.0.ceil() as i32),
                DevicePixels(surface.bounds.size.height.0.ceil() as i32),
            );
            if let Err(kind) = LIMITS.check_surface(surface_size) {
                reject(kind);
                continue;
            }
            if accepted.len() == LIMITS.max_passes_per_frame {
                reject(RenderDiagnosticKind::TooManyPasses);
                continue;
            }
            accepted.push((index, pass.clone(), surface_size));
        }
        if accepted.is_empty() {
            return Ok(frame);
        }

        let command_buffer = OnceCell::new();
        // A pass carried by several surfaces encodes once; each surface
        // composites the texture that encode returned.
        let mut encoded: Vec<(
            Arc<dyn MetalPass>,
            Option<Retained<ProtocolObject<dyn MTLTexture>>>,
        )> = Vec::new();
        for (index, pass, surface_size) in &accepted {
            let texture = match encoded.iter().find(|(done, _)| Arc::ptr_eq(done, pass)) {
                Some((_, texture)) => texture.clone(),
                None => {
                    let texture = pass.encode(&MetalFrame {
                        device: &self.device,
                        size: *surface_size,
                        renderer_id: self.renderer_id,
                        frame_index: self.frame_index,
                        queue: &self.command_queue,
                        command_buffer: &command_buffer,
                    });
                    bump(&COUNTERS.custom_passes_encoded, 1);
                    encoded.push((pass.clone(), texture.clone()));
                    texture
                }
            };
            match texture {
                None => reject(RenderDiagnosticKind::MissingTexture {
                    label: pass.label(),
                }),
                Some(texture)
                    if !matches!(
                        texture.pixelFormat(),
                        MTLPixelFormat::BGRA8Unorm
                            | MTLPixelFormat::RGBA8Unorm
                            | MTLPixelFormat::RGBA16Float
                    ) =>
                {
                    reject(RenderDiagnosticKind::UnsupportedTextureFormat {
                        label: pass.label(),
                    })
                }
                Some(texture) => {
                    frame.textures.insert(*index, texture);
                }
            }
        }

        // No pass had new work: nothing is created or committed, and the
        // frame composites the textures the passes already hold.
        let Some(Some(command_buffer)) = command_buffer.into_inner() else {
            return Ok(frame);
        };
        let span = Arc::new(GpuSpan::default());
        frame.span = Some(span.clone());
        let passes = Cell::new(Some(encoded));
        let block = RcBlock::new(
            move |command_buffer: ptr::NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                // SAFETY: Metal passes the completed command buffer.
                span.set(gpu_span(unsafe { command_buffer.as_ref() }));
                // The passes, and the resources they hold, outlive the GPU work.
                drop(passes.take());
            },
        );
        // SAFETY: Metal copies the live block and invokes it once after completion.
        unsafe { command_buffer.addCompletedHandler(RcBlock::as_ptr(&block)) };
        command_buffer.commit();
        bump(&COUNTERS.custom_command_buffers, 1);
        Ok(frame)
    }

    /// THEOREM PATCH (GPU-005, GPU-007): decides, before anything is encoded,
    /// which backdrop materials sample the scene and which draw their tint
    /// only, and makes sure the capture textures exist.
    fn plan_backdrops(
        &mut self,
        scene: &Scene,
        texture: &ProtocolObject<dyn MTLTexture>,
    ) -> Vec<BackdropPlan> {
        let mut plans = Vec::new();
        if !scene
            .surfaces
            .iter()
            .any(|surface| surface.backdrop.is_some())
        {
            return plans;
        }

        let mut quads_before = vec![0; scene.surfaces.len()];
        let mut quad_cursor = 0;
        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Quads(range) => quad_cursor += range.len(),
                PrimitiveBatch::Surfaces(range) => quads_before[range].fill(quad_cursor),
                _ => {}
            }
        }

        let texture_size = (texture.width() as f32, texture.height() as f32);
        let readable =
            !texture.isFramebufferOnly() && texture.pixelFormat() == MTLPixelFormat::BGRA8Unorm;
        let mut captures = 0;
        let mut needed = (0, 0);
        for (surface_index, surface) in scene.surfaces.iter().enumerate() {
            let Some(material) = surface.backdrop.as_ref() else {
                continue;
            };
            let Some(region) = capture_region(
                surface.bounds,
                surface.content_mask.bounds,
                material.sample_margin(),
                texture_size,
            ) else {
                continue;
            };
            let fallback = if !readable {
                Some(RenderDiagnosticKind::BackdropFramebufferOnly)
            } else if region.width > LIMITS.max_backdrop_dimension as usize
                || region.height > LIMITS.max_backdrop_dimension as usize
            {
                Some(RenderDiagnosticKind::BackdropOversized {
                    width: region.width as u64,
                    height: region.height as u64,
                })
            } else if captures == LIMITS.max_backdrops_per_frame {
                Some(RenderDiagnosticKind::BackdropBudgetExhausted)
            } else if scene
                .native_views
                .iter()
                .any(|view| region.overlaps(view.bounds.intersect(&view.content_mask.bounds)))
            {
                Some(RenderDiagnosticKind::BackdropOverNativeView)
            } else if scene.surfaces[..surface_index].iter().any(|earlier| {
                // THEOREM PATCH (closeout step 4, LB-01): a CoreVideo frame
                // comes from outside GPUI (a browser engine, a screen capture,
                // protected media), and nothing marks one safe to read, so no
                // material samples it. Surfaces earlier in the list are the
                // ones already in the texture; the region includes the sample
                // margin. Custom passes are GPUI's own and stay sampleable.
                earlier.image_buffer.is_some()
                    && region.overlaps(earlier.bounds.intersect(&earlier.content_mask.bounds))
            }) {
                Some(RenderDiagnosticKind::BackdropOverExternalSurface)
            } else {
                None
            };
            let capture = match fallback {
                Some(kind) => {
                    custom_pass::report(self.renderer_id, self.frame_index, kind);
                    bump(&COUNTERS.backdrop_fallbacks, 1);
                    None
                }
                None => {
                    captures += 1;
                    needed = (needed.0.max(region.width), needed.1.max(region.height));
                    Some(region)
                }
            };
            plans.push(BackdropPlan {
                surface_index,
                quads_before: quads_before[surface_index],
                capture,
            });
        }

        if captures > 0
            && let Err(error) = self.ensure_backdrop_textures(needed.0, needed.1)
        {
            log::error!("allocating backdrop textures: {error:#}");
            for plan in plans.iter_mut().filter(|plan| plan.capture.is_some()) {
                plan.capture = None;
                custom_pass::report(
                    self.renderer_id,
                    self.frame_index,
                    RenderDiagnosticKind::BackdropResourceError,
                );
                bump(&COUNTERS.backdrop_fallbacks, 1);
            }
        }
        plans
    }

    /// Grows the cached capture and blur targets to hold `width` x `height`.
    fn ensure_backdrop_textures(&mut self, width: usize, height: usize) -> Result<()> {
        let (current_width, current_height) = self
            .backdrop_textures
            .as_ref()
            .map_or((0, 0), |textures| (textures.width, textures.height));
        if current_width >= width && current_height >= height {
            return Ok(());
        }
        // Round up so a slowly growing material does not reallocate every frame.
        let limit = LIMITS.max_backdrop_dimension as usize;
        let width = width.max(current_width).next_multiple_of(256).min(limit);
        let height = height.max(current_height).next_multiple_of(256).min(limit);
        let new_texture = |label: &str| -> Result<Retained<ProtocolObject<dyn MTLTexture>>> {
            let descriptor = MTLTextureDescriptor::new();
            // SAFETY: Both dimensions are positive and at most the backdrop limit.
            unsafe {
                descriptor.setWidth(width);
                descriptor.setHeight(height);
            }
            descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
            descriptor.setStorageMode(MTLStorageMode::Private);
            let texture = self
                .device
                .newTextureWithDescriptor(&descriptor)
                .with_context(|| format!("allocating {width}x{height} backdrop {label} texture"))?;
            texture.setLabel(Some(&NSString::from_str(label)));
            Ok(texture)
        };
        let textures = BackdropTextures {
            capture: new_texture("capture")?,
            scratch: new_texture("blur")?,
            width,
            height,
        };
        let old_bytes = self
            .backdrop_textures
            .as_ref()
            .map_or(0, BackdropTextures::bytes);
        custom_pass::add_resident_backdrop_bytes(textures.bytes() as i64 - old_bytes as i64);
        // In-flight command buffers retain the textures they reference.
        self.backdrop_textures = Some(textures);
        Ok(())
    }

    /// Copies `region` of what the frame has drawn so far and blurs it in place.
    fn capture_backdrop(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        texture: &ProtocolObject<dyn MTLTexture>,
        region: CaptureRegion,
        material: &BackdropMaterial,
    ) -> Result<()> {
        let textures = self
            .backdrop_textures
            .as_ref()
            .context("backdrop textures were not allocated")?;
        let blit = command_buffer
            .blitCommandEncoder()
            .context("creating backdrop blit encoder")?;
        // SAFETY: The region lies inside the readable source texture, the
        // destination is at least as large, and both are BGRA8Unorm.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                texture,
                0,
                0,
                MTLOrigin {
                    x: region.x,
                    y: region.y,
                    z: 0,
                },
                MTLSize {
                    width: region.width,
                    height: region.height,
                    depth: 1,
                },
                &textures.capture,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
            );
        }
        blit.endEncoding();
        bump(&COUNTERS.backdrop_captures, 1);
        bump(&COUNTERS.backdrop_encoder_splits, 1);
        bump(
            &COUNTERS.backdrop_captured_bytes,
            (region.width * region.height * 4) as u64,
        );

        let radius = material.blur_radius;
        if radius >= 0.5 {
            let taps = ((radius / 2.0).ceil() as u32).clamp(1, LIMITS.max_blur_taps);
            self.blur_backdrop(
                command_buffer,
                &textures.capture,
                &textures.scratch,
                region,
                radius,
                taps,
                (1.0, 0.0),
            )?;
            self.blur_backdrop(
                command_buffer,
                &textures.scratch,
                &textures.capture,
                region,
                radius,
                taps,
                (0.0, 1.0),
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn blur_backdrop(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        source: &ProtocolObject<dyn MTLTexture>,
        destination: &ProtocolObject<dyn MTLTexture>,
        region: CaptureRegion,
        radius: f32,
        taps: u32,
        (direction_x, direction_y): (f32, f32),
    ) -> Result<()> {
        let descriptor = MTLRenderPassDescriptor::new();
        // SAFETY: Index zero is within the render pass's color attachment array.
        let color_attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        color_attachment.setTexture(Some(destination));
        color_attachment.setLoadAction(MTLLoadAction::DontCare);
        color_attachment.setStoreAction(MTLStoreAction::Store);
        let encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&descriptor)
            .context("creating backdrop blur encoder")?;
        set_viewport(
            &encoder,
            size(
                DevicePixels(region.width as i32),
                DevicePixels(region.height as i32),
            ),
            (0.0, 1.0),
        );
        encoder.setRenderPipelineState(&self.backdrop_blur_pipeline_state);
        let params = BackdropBlurParams {
            width: region.width as f32,
            height: region.height as f32,
            direction_x,
            direction_y,
            radius,
            taps,
        };
        // SAFETY: Metal copies the parameters, which match the shader's layout,
        // and the source texture outlives the command buffer.
        unsafe {
            encoder.setFragmentBytes_length_atIndex(
                ptr::NonNull::from(&params).cast(),
                mem::size_of_val(&params),
                BackdropInputIndex::Params as usize,
            );
            encoder.setFragmentTexture_atIndex(Some(source), BackdropInputIndex::Source as usize);
            encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                0,
                3,
                1,
                0,
            );
        }
        encoder.endEncoding();
        Ok(())
    }

    /// Draws a backdrop material: the captured, blurred scene refracted
    /// through the material's exact outline (or its rounded rectangle), or its
    /// tint alone.
    fn draw_backdrop(
        &self,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        surface: &PaintSurface,
        material: &BackdropMaterial,
        capture: Option<CaptureRegion>,
    ) {
        let region = capture.unwrap_or_default();
        let params = BackdropCompositeParams {
            bounds: surface.bounds,
            content_mask: surface.content_mask,
            tint: material.tint,
            corner_radius: material.corner_radius,
            bezel: material.bezel,
            refraction: material.refraction,
            edge_light: material.edge_light,
            sample_origin_x: region.x as f32,
            sample_origin_y: region.y as f32,
            sample_width: region.width as f32,
            sample_height: region.height as f32,
            sample_backdrop: capture.is_some() as u32,
            outline_len: 0,
        };
        // THEOREM PATCH (DL-004): the outline travels inline with the draw.
        // `clamped` bounds it to `MAX_OUTLINE_POINTS`, so it stays within
        // Metal's 4 KiB inline argument limit; one placeholder point is bound
        // when there is none, so the shader's argument is always valid.
        let outline: Vec<[f32; 2]> = match material.outline.as_deref() {
            Some(points) => points.iter().map(|p| [p.x, p.y]).collect(),
            None => vec![[0.0, 0.0]],
        };
        let params = BackdropCompositeParams {
            outline_len: material
                .outline
                .as_ref()
                .map_or(0, |points| points.len() as u32),
            ..params
        };
        let source = match (capture, &self.backdrop_textures) {
            (Some(_), Some(textures)) => &textures.capture,
            _ => &self.backdrop_placeholder,
        };
        command_encoder.setRenderPipelineState(&self.backdrop_composite_pipeline_state);
        // SAFETY: Metal copies the parameters, which match both shaders'
        // layout, and the source texture outlives the command buffer.
        unsafe {
            command_encoder.setVertexBytes_length_atIndex(
                ptr::NonNull::from(&params).cast(),
                mem::size_of_val(&params),
                BackdropInputIndex::Params as usize,
            );
            command_encoder.setFragmentBytes_length_atIndex(
                ptr::NonNull::from(&params).cast(),
                mem::size_of_val(&params),
                BackdropInputIndex::Params as usize,
            );
            command_encoder.setFragmentBytes_length_atIndex(
                ptr::NonNull::from(outline.as_slice()).cast(),
                mem::size_of_val(outline.as_slice()),
                BackdropInputIndex::Outline as usize,
            );
            command_encoder
                .setFragmentTexture_atIndex(Some(source), BackdropInputIndex::Source as usize);
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                1,
                0,
            );
        }
    }

    fn depth_texture_matching(
        &mut self,
        target: &ProtocolObject<dyn MTLTexture>,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>> {
        if let Some(depth_texture) = &self.depth_texture
            && depth_texture.width() == target.width()
            && depth_texture.height() == target.height()
        {
            return Ok(depth_texture.clone());
        }
        let descriptor = MTLTextureDescriptor::new();
        // SAFETY: The size is the size of an existing render target, which the device supports.
        unsafe {
            descriptor.setWidth(target.width());
            descriptor.setHeight(target.height());
        }
        descriptor.setPixelFormat(MTLPixelFormat::Depth32Float);
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        // The depth buffer never leaves its render pass, so Apple GPUs can keep
        // it in tile memory without allocating any backing store.
        descriptor.setStorageMode(if self.is_apple_gpu {
            MTLStorageMode::Memoryless
        } else {
            MTLStorageMode::Private
        });
        let depth_texture = self
            .device
            .newTextureWithDescriptor(&descriptor)
            .context("allocating depth texture")?;
        self.depth_texture = Some(depth_texture.clone());
        Ok(depth_texture)
    }

    /// Draws the opaque rectangles among `quads` (indices into the scene's
    /// quads) front to back, writing depth. THEOREM PATCH (GPU-005): takes a
    /// range so a backdrop segment never pre-draws quads painted after it.
    fn draw_opaque_quads(
        &self,
        quad_count: usize,
        quads: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if quads.is_empty() {
            return;
        }
        let quad_count_value = quad_count as u32;

        command_encoder.setRenderPipelineState(&self.opaque_quads_pipeline_state);
        command_encoder.setDepthStencilState(Some(&self.depth_write_state));
        // SAFETY: The scene's quads and the copied count match the shader layouts and slots.
        // Metal retains the buffer, and writer.finish publishes its writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.quads.buffer),
                instance_bindings.quads.offset,
                QuadInputIndex::Quads as usize,
            );
            command_encoder.setVertexBytes_length_atIndex(
                ptr::NonNull::from(&quad_count_value).cast(),
                mem::size_of_val(&quad_count_value),
                QuadInputIndex::QuadCount as usize,
            );
            // Instance `i` draws quad `quad_count - 1 - i`.
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                quads.len(),
                quad_count - quads.end,
            );
        }
    }

    fn draw_native_views(
        &self,
        native_views: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if native_views.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.native_views_pipeline_state);
        // SAFETY: The SurfaceBounds instances match the shader layout and slot.
        // Metal retains the buffer, and writer.finish publishes its writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.native_views.buffer),
                instance_bindings.native_views.offset,
                SurfaceInputIndex::Surfaces as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                native_views.len(),
                native_views.start,
            );
        }
    }

    fn draw_path_tiles(
        &self,
        tiles: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if tiles.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.path_tiles_pipeline_state);
        // SAFETY: The scene's tile range and its curves and paints match the uploaded shader layouts and slots.
        // Metal retains the buffers, and writer.finish publishes their writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.path_tiles.buffer),
                instance_bindings.path_tiles.offset,
                PathTileInputIndex::Tiles as usize,
            );
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.path_paints.buffer),
                instance_bindings.path_paints.offset,
                PathTileInputIndex::Paints as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.path_tiles.buffer),
                instance_bindings.path_tiles.offset,
                PathTileInputIndex::Tiles as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.path_curves.buffer),
                instance_bindings.path_curves.offset,
                PathTileInputIndex::Curves as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.path_paints.buffer),
                instance_bindings.path_paints.offset,
                PathTileInputIndex::Paints as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                tiles.len(),
                tiles.start,
            );
        }
    }

    fn draw_shadows(
        &self,
        shadows: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if shadows.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.shadows_pipeline_state);
        // SAFETY: The scene's shadow range matches the uploaded shader layouts and slots.
        // Metal retains the buffers, and writer.finish publishes their writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.shadows.buffer),
                instance_bindings.shadows.offset,
                ShadowInputIndex::Shadows as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.shadows.buffer),
                instance_bindings.shadows.offset,
                ShadowInputIndex::Shadows as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                shadows.len(),
                shadows.start,
            );
        }
    }

    fn draw_quads(
        &self,
        quads: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if quads.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.quads_pipeline_state);
        // SAFETY: The scene's quad range matches the uploaded shader layouts and slots.
        // Metal retains the buffers, and writer.finish publishes their writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.quads.buffer),
                instance_bindings.quads.offset,
                QuadInputIndex::Quads as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.quads.buffer),
                instance_bindings.quads.offset,
                QuadInputIndex::Quads as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                quads.len(),
                quads.start,
            );
        }
    }

    fn draw_underlines(
        &self,
        underlines: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if underlines.is_empty() {
            return;
        }

        command_encoder.setRenderPipelineState(&self.underlines_pipeline_state);
        // SAFETY: The scene's underline range matches the uploaded shader layouts and slots.
        // Metal retains the buffers, and writer.finish publishes their writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.underlines.buffer),
                instance_bindings.underlines.offset,
                UnderlineInputIndex::Underlines as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.underlines.buffer),
                instance_bindings.underlines.offset,
                UnderlineInputIndex::Underlines as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                underlines.len(),
                underlines.start,
            );
        }
    }

    fn draw_monochrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if sprites.is_empty() {
            return;
        }

        let Some(texture) = self.sprite_atlas.metal_texture(texture_id) else {
            return;
        };
        let texture_size = size(
            DevicePixels(texture.width() as i32),
            DevicePixels(texture.height() as i32),
        );
        command_encoder.setRenderPipelineState(&self.monochrome_sprites_pipeline_state);
        // SAFETY: The scene's sprite range and copied sizes match the shader layouts and slots.
        // Metal retains the buffers and texture, and writer.finish publishes the instance writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.monochrome_sprites.buffer),
                instance_bindings.monochrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
            command_encoder.setVertexBytes_length_atIndex(
                ptr::NonNull::from(&texture_size).cast(),
                mem::size_of_val(&texture_size),
                SpriteInputIndex::AtlasTextureSize as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.monochrome_sprites.buffer),
                instance_bindings.monochrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
            command_encoder.setFragmentTexture_atIndex(
                Some(&texture),
                SpriteInputIndex::AtlasTexture as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                sprites.len(),
                sprites.start,
            );
        }
    }

    fn draw_polychrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: Range<usize>,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    ) {
        if sprites.is_empty() {
            return;
        }

        let Some(texture) = self.sprite_atlas.metal_texture(texture_id) else {
            return;
        };
        let texture_size = size(
            DevicePixels(texture.width() as i32),
            DevicePixels(texture.height() as i32),
        );
        command_encoder.setRenderPipelineState(&self.polychrome_sprites_pipeline_state);
        // SAFETY: The scene's sprite range and copied sizes match the shader layouts and slots.
        // Metal retains the buffers and texture, and writer.finish publishes the instance writes.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.polychrome_sprites.buffer),
                instance_bindings.polychrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
            command_encoder.setVertexBytes_length_atIndex(
                ptr::NonNull::from(&texture_size).cast(),
                mem::size_of_val(&texture_size),
                SpriteInputIndex::AtlasTextureSize as usize,
            );
            command_encoder.setFragmentBuffer_offset_atIndex(
                Some(&instance_bindings.polychrome_sprites.buffer),
                instance_bindings.polychrome_sprites.offset,
                SpriteInputIndex::Sprites as usize,
            );
            command_encoder.setFragmentTexture_atIndex(
                Some(&texture),
                SpriteInputIndex::AtlasTexture as usize,
            );
            command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                sprites.len(),
                sprites.start,
            );
        }
    }

    fn draw_surfaces(
        &mut self,
        surfaces: &[PaintSurface],
        first_surface: usize,
        instance_bindings: &InstanceBindings,
        command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        surface_textures: &mut Vec<CFRetained<CVMetalTexture>>,
        custom: &CustomPassFrame,
    ) -> Result<()> {
        if surfaces.is_empty() {
            return Ok(());
        }

        // SAFETY: The SurfaceBounds instances match the shader layout and slot.
        // Metal retains the buffers, and writer.finish publishes CPU writes before submission.
        unsafe {
            command_encoder.setVertexBuffer_offset_atIndex(
                Some(&instance_bindings.surfaces.buffer),
                instance_bindings.surfaces.offset,
                SurfaceInputIndex::Surfaces as usize,
            );
        }

        for (index, surface) in surfaces.iter().enumerate() {
            // THEOREM PATCH (GPU-001): a custom surface composites its pass's
            // texture; one whose pass was rejected draws nothing.
            if surface.custom.is_some() {
                if let Some(texture) = custom.textures.get(&(first_surface + index)) {
                    command_encoder.setRenderPipelineState(&self.custom_surfaces_pipeline_state);
                    // SAFETY: The texture matches the shader slot and is retained
                    // by the frame's completion handler; the instance is in range.
                    unsafe {
                        command_encoder.setFragmentTexture_atIndex(
                            Some(texture),
                            CustomSurfaceInputIndex::Texture as usize,
                        );
                        command_encoder
                            .drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                                MTLPrimitiveType::TriangleStrip,
                                0,
                                4,
                                1,
                                first_surface + index,
                            );
                    }
                    bump(&COUNTERS.custom_surfaces_composited, 1);
                }
                continue;
            }
            let Some(image_buffer) = surface.image_buffer.as_deref() else {
                continue;
            };
            bump(&COUNTERS.image_buffer_surfaces, 1);
            let width = CVPixelBufferGetWidth(image_buffer);
            let height = CVPixelBufferGetHeight(image_buffer);
            let texture_size = size(
                DevicePixels::from(width as i32),
                DevicePixels::from(height as i32),
            );
            // THEOREM PATCH: a content region outside the buffer fails the
            // frame, as an unsupported format does; it is never clamped.
            surface_content(surface)?;

            // THEOREM PATCH: the size is passed in, since a buffer with one
            // plane reports no plane sizes.
            let plane_texture =
                |plane, format, width, height| -> Result<CFRetained<CVMetalTexture>> {
                    let mut texture = ptr::null_mut();
                    // SAFETY: The buffer has this plane in this format and size, and the output pointer is writable.
                    let status = unsafe {
                        CVMetalTextureCache::create_texture_from_image(
                            None,
                            &self.core_video_texture_cache,
                            image_buffer,
                            None,
                            format,
                            width,
                            height,
                            plane,
                            ptr::NonNull::from(&mut texture),
                        )
                    };
                    anyhow::ensure!(
                        status == kCVReturnSuccess,
                        "creating CoreVideo Metal texture for plane {plane}: status {status}"
                    );
                    let texture =
                        ptr::NonNull::new(texture).context("retrieving CoreVideo Metal texture")?;
                    // SAFETY: The successful create call transfers ownership of this non-null texture.
                    Ok(unsafe { CFRetained::from_raw(texture) })
                };

            // THEOREM PATCH: a BGRA buffer is one plane, drawn by
            // `surface_bgra_fragment` as its metadata describes; a YCbCr buffer
            // is two. Any other format is refused, never reinterpreted.
            let pixel_format = CVPixelBufferGetPixelFormatType(image_buffer);
            let textures = if pixel_format == kCVPixelFormatType_32BGRA {
                command_encoder.setRenderPipelineState(&self.surfaces_bgra_pipeline_state);
                vec![plane_texture(0, MTLPixelFormat::BGRA8Unorm, width, height)?]
            } else if pixel_format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
                command_encoder.setRenderPipelineState(&self.surfaces_pipeline_state);
                let plane = |plane, format| {
                    plane_texture(
                        plane,
                        format,
                        CVPixelBufferGetWidthOfPlane(image_buffer, plane),
                        CVPixelBufferGetHeightOfPlane(image_buffer, plane),
                    )
                };
                vec![
                    plane(0, MTLPixelFormat::R8Unorm)?,
                    plane(1, MTLPixelFormat::RG8Unorm)?,
                ]
            } else {
                anyhow::bail!("unsupported surface pixel format: {pixel_format:#x}");
            };

            // SAFETY: The size is copied from a live value.
            unsafe {
                command_encoder.setVertexBytes_length_atIndex(
                    ptr::NonNull::from(&texture_size).cast(),
                    mem::size_of_val(&texture_size),
                    SurfaceInputIndex::TextureSize as usize,
                );
            }
            for (texture, slot) in textures
                .iter()
                .zip([SurfaceInputIndex::YTexture, SurfaceInputIndex::CbCrTexture])
            {
                let metal_texture = CVMetalTextureGetTexture(texture)
                    .context("retrieving surface Metal texture")?;
                // SAFETY: Each plane matches its shader texture slot. The frame
                // completion handler retains the CoreVideo wrappers until GPU reads finish.
                unsafe {
                    command_encoder.setFragmentTexture_atIndex(Some(&metal_texture), slot as usize);
                }
            }
            surface_textures.extend(textures);

            // SAFETY: This draws one instance within the uploaded scene's surface range.
            unsafe {
                command_encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                    1,
                    first_surface + index,
                );
            }
        }
        Ok(())
    }
}

fn new_command_encoder_for_texture(
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    texture: &ProtocolObject<dyn MTLTexture>,
    depth_texture: &ProtocolObject<dyn MTLTexture>,
    viewport_size: Size<DevicePixels>,
    clear_color: Option<MTLClearColor>,
) -> Result<Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>> {
    let render_pass_descriptor = MTLRenderPassDescriptor::new();
    // SAFETY: Index zero is within the render pass's color attachment array.
    let color_attachment = unsafe {
        render_pass_descriptor
            .colorAttachments()
            .objectAtIndexedSubscript(0)
    };
    color_attachment.setTexture(Some(texture));
    color_attachment.setStoreAction(MTLStoreAction::Store);
    // THEOREM PATCH (GPU-005): a pass after a backdrop split keeps what the
    // frame drew before it.
    match clear_color {
        Some(clear_color) => {
            color_attachment.setLoadAction(MTLLoadAction::Clear);
            color_attachment.setClearColor(clear_color);
        }
        None => color_attachment.setLoadAction(MTLLoadAction::Load),
    }

    let depth_attachment = render_pass_descriptor.depthAttachment();
    depth_attachment.setTexture(Some(depth_texture));
    depth_attachment.setLoadAction(MTLLoadAction::Clear);
    depth_attachment.setClearDepth(0.0);
    // The depth buffer is only needed within this pass.
    depth_attachment.setStoreAction(MTLStoreAction::DontCare);

    let command_encoder = command_buffer
        .renderCommandEncoderWithDescriptor(&render_pass_descriptor)
        .context("creating render command encoder")?;
    command_encoder.setViewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: i32::from(viewport_size.width) as f64,
        height: i32::from(viewport_size.height) as f64,
        znear: 0.0,
        zfar: 1.0,
    });
    Ok(command_encoder)
}

#[cfg(any(test, feature = "bench-support", feature = "test-support"))]
fn read_texture_to_image(texture: &ProtocolObject<dyn MTLTexture>) -> Result<RgbaImage> {
    // THEOREM PATCH (GPU-002): screenshots are the only CPU readback.
    bump(&COUNTERS.readbacks, 1);
    let width = texture.width() as u32;
    let height = texture.height() as u32;
    let bytes_per_row = width as usize * 4;
    let mut pixels = vec![0u8; height as usize * bytes_per_row];

    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: width as usize,
            height: height as usize,
            depth: 1,
        },
    };
    unsafe {
        texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            ptr::NonNull::from(pixels.as_mut_slice()).cast(),
            bytes_per_row,
            region,
            0,
        );
    }

    // Convert BGRA to RGBA (swap B and R channels)
    for chunk in pixels.chunks_exact_mut(4) {
        chunk.swap(0, 2);
    }

    RgbaImage::from_raw(width, height, pixels).context("creating RGBA image from pixel data")
}

fn build_pipeline_state(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    pixel_format: MTLPixelFormat,
    blending: bool,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
    let vertex_fn = library
        .newFunctionWithName(&NSString::from_str(vertex_fn_name))
        .with_context(|| format!("locating vertex function {vertex_fn_name}"))?;
    let fragment_fn = library
        .newFunctionWithName(&NSString::from_str(fragment_fn_name))
        .with_context(|| format!("locating fragment function {fragment_fn_name}"))?;

    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setLabel(Some(&NSString::from_str(label)));
    descriptor.setVertexFunction(Some(vertex_fn.as_ref()));
    descriptor.setFragmentFunction(Some(fragment_fn.as_ref()));
    // SAFETY: Index zero is within the pipeline's color attachment array.
    let color_attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color_attachment.setPixelFormat(pixel_format);
    color_attachment.setBlendingEnabled(blending);
    color_attachment.setRgbBlendOperation(MTLBlendOperation::Add);
    color_attachment.setAlphaBlendOperation(MTLBlendOperation::Add);
    color_attachment.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
    color_attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    color_attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth32Float);

    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .with_context(|| format!("creating {label} render pipeline"))
}

fn build_depth_stencil_state(
    device: &ProtocolObject<dyn MTLDevice>,
    write_depth: bool,
) -> Result<Retained<ProtocolObject<dyn MTLDepthStencilState>>> {
    let descriptor = MTLDepthStencilDescriptor::new();
    descriptor.setDepthCompareFunction(MTLCompareFunction::Greater);
    descriptor.setDepthWriteEnabled(write_depth);
    device
        .newDepthStencilStateWithDescriptor(&descriptor)
        .context("creating depth stencil state")
}

/// THEOREM PATCH (GPU-001, GPU-005): a pipeline whose fragment output is
/// premultiplied (One, OneMinusSourceAlpha), with or without the frame's
/// depth attachment.
fn build_premultiplied_pipeline_state(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    in_frame_pass: bool,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
    let vertex_fn = library
        .newFunctionWithName(&NSString::from_str(vertex_fn_name))
        .with_context(|| format!("locating vertex function {vertex_fn_name}"))?;
    let fragment_fn = library
        .newFunctionWithName(&NSString::from_str(fragment_fn_name))
        .with_context(|| format!("locating fragment function {fragment_fn_name}"))?;

    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setLabel(Some(&NSString::from_str(label)));
    descriptor.setVertexFunction(Some(vertex_fn.as_ref()));
    descriptor.setFragmentFunction(Some(fragment_fn.as_ref()));
    // SAFETY: Index zero is within the pipeline's color attachment array.
    let color_attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color_attachment.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    // Passes outside the frame (the backdrop blur) replace their target.
    color_attachment.setBlendingEnabled(in_frame_pass);
    color_attachment.setRgbBlendOperation(MTLBlendOperation::Add);
    color_attachment.setAlphaBlendOperation(MTLBlendOperation::Add);
    color_attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
    color_attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    color_attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    if in_frame_pass {
        descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth32Float);
    }

    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .with_context(|| format!("creating {label} render pipeline"))
}

fn set_viewport(
    command_encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    viewport_size: Size<DevicePixels>,
    (znear, zfar): (f64, f64),
) {
    command_encoder.setViewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: i32::from(viewport_size.width) as f64,
        height: i32::from(viewport_size.height) as f64,
        znear,
        zfar,
    });
}

/// A completed command buffer's GPU start and end, in host seconds.
fn gpu_span(command_buffer: &ProtocolObject<dyn MTLCommandBuffer>) -> (f64, f64) {
    // SAFETY: Both properties return a CFTimeInterval (f64) and have no side
    // effects. They are read through `msg_send!` so this crate need not enable
    // objc2-metal's Core Foundation feature.
    unsafe {
        (
            msg_send![command_buffer, GPUStartTime],
            msg_send![command_buffer, GPUEndTime],
        )
    }
}

/// THEOREM PATCH (GPU-002): what a frame's custom passes produced.
#[derive(Default)]
struct CustomPassFrame {
    /// The texture to composite for each accepted custom surface, by scene
    /// surface index. The frame's completion handler retains them.
    textures: HashMap<usize, Retained<ProtocolObject<dyn MTLTexture>>>,
    /// GPU timing of the custom pass command buffer, when one was committed.
    span: Option<Arc<GpuSpan>>,
}

#[derive(Default)]
struct GpuSpan {
    start: AtomicU64,
    end: AtomicU64,
}

impl GpuSpan {
    fn set(&self, (start, end): (f64, f64)) {
        self.start.store(start.to_bits(), Ordering::Relaxed);
        self.end.store(end.to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> (f64, f64) {
        (
            f64::from_bits(self.start.load(Ordering::Relaxed)),
            f64::from_bits(self.end.load(Ordering::Relaxed)),
        )
    }
}

/// THEOREM PATCH (GPU-005): how one backdrop material is drawn this frame.
struct BackdropPlan {
    surface_index: usize,
    /// Quads painted before the material; its segment's pre-pass starts here.
    quads_before: usize,
    /// The area of the frame copied for it, or `None` to draw its tint only.
    capture: Option<CaptureRegion>,
}

/// A rectangle of device pixels within the frame's texture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CaptureRegion {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl CaptureRegion {
    fn overlaps(&self, bounds: Bounds<ScaledPixels>) -> bool {
        let (left, top) = (self.x as f32, self.y as f32);
        let (right, bottom) = (left + self.width as f32, top + self.height as f32);
        bounds.size.width.0 > 0.0
            && bounds.size.height.0 > 0.0
            && bounds.origin.x.0 < right
            && bounds.origin.x.0 + bounds.size.width.0 > left
            && bounds.origin.y.0 < bottom
            && bounds.origin.y.0 + bounds.size.height.0 > top
    }
}

/// The pixels a material can sample: its visible area grown by its sample
/// margin, within the texture. `None` when nothing of it is visible.
fn capture_region(
    bounds: Bounds<ScaledPixels>,
    mask: Bounds<ScaledPixels>,
    margin: f32,
    (texture_width, texture_height): (f32, f32),
) -> Option<CaptureRegion> {
    let left = bounds.origin.x.0.max(mask.origin.x.0);
    let top = bounds.origin.y.0.max(mask.origin.y.0);
    let right = (bounds.origin.x.0 + bounds.size.width.0).min(mask.origin.x.0 + mask.size.width.0);
    let bottom =
        (bounds.origin.y.0 + bounds.size.height.0).min(mask.origin.y.0 + mask.size.height.0);
    if !(right > left && bottom > top) {
        return None;
    }
    let left = (left - margin).floor().max(0.0);
    let top = (top - margin).floor().max(0.0);
    let right = (right + margin).ceil().min(texture_width);
    let bottom = (bottom + margin).ceil().min(texture_height);
    if !(right > left && bottom > top) {
        return None;
    }
    Some(CaptureRegion {
        x: left as usize,
        y: top as usize,
        width: (right - left) as usize,
        height: (bottom - top) as usize,
    })
}

/// The renderer's backdrop capture target and blur scratch target.
struct BackdropTextures {
    capture: Retained<ProtocolObject<dyn MTLTexture>>,
    scratch: Retained<ProtocolObject<dyn MTLTexture>>,
    width: usize,
    height: usize,
}

impl BackdropTextures {
    fn bytes(&self) -> u64 {
        2 * (self.width * self.height * 4) as u64
    }
}

impl Drop for MetalRenderer {
    fn drop(&mut self) {
        custom_pass::forget_identity(self.renderer_id);
        if let Some(textures) = &self.backdrop_textures {
            custom_pass::add_resident_backdrop_bytes(-(textures.bytes() as i64));
        }
    }
}

#[derive(Clone)]
struct InstanceBinding {
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    offset: usize,
}

struct InstanceBindings {
    quads: InstanceBinding,
    path_tiles: InstanceBinding,
    path_curves: InstanceBinding,
    path_paints: InstanceBinding,
    shadows: InstanceBinding,
    underlines: InstanceBinding,
    monochrome_sprites: InstanceBinding,
    polychrome_sprites: InstanceBinding,
    surfaces: InstanceBinding,
    native_views: InstanceBinding,
}

/// THEOREM PATCH: the region of a surface's buffer that holds its frame: the
/// producer's content region, or the whole buffer, refused when it does not
/// lie inside the buffer or is empty.
fn surface_content(surface: &PaintSurface) -> Result<Bounds<DevicePixels>> {
    // THEOREM PATCH (GPU-001 with LB-01): a custom or backdrop surface has no
    // buffer, so it has no content region to sample.
    let Some(image_buffer) = surface.image_buffer.as_deref() else {
        return Ok(Bounds::default());
    };
    let width = CVPixelBufferGetWidth(image_buffer);
    let height = CVPixelBufferGetHeight(image_buffer);
    let Some(content) = surface.metadata.content else {
        return Ok(Bounds {
            origin: Point::default(),
            size: size(DevicePixels(width as i32), DevicePixels(height as i32)),
        });
    };
    let fits = |origin: DevicePixels, extent: DevicePixels, limit: usize| {
        origin.0 >= 0 && extent.0 > 0 && i64::from(origin.0) + i64::from(extent.0) <= limit as i64
    };
    anyhow::ensure!(
        fits(content.origin.x, content.size.width, width)
            && fits(content.origin.y, content.size.height, height),
        "surface content {content:?} is empty or lies outside its {width}x{height} buffer"
    );
    Ok(content)
}

fn write_instances(scene: &Scene, writer: &mut InstanceBufferWriter) -> Result<InstanceBindings> {
    let mut path_paints = Vec::with_capacity(scene.paths.len());
    let mut path_curves = Vec::new();
    let mut path_tiles = Vec::new();
    for path in &scene.paths {
        path.append_to(&mut path_paints, &mut path_curves, &mut path_tiles);
    }
    Ok(InstanceBindings {
        quads: writer.write(&scene.quads)?,
        path_tiles: writer.write(&path_tiles)?,
        path_curves: writer.write(&path_curves)?,
        path_paints: writer.write(&path_paints)?,
        shadows: writer.write(&scene.shadows)?,
        underlines: writer.write(&scene.underlines)?,
        monochrome_sprites: writer.write(&scene.monochrome_sprites)?,
        polychrome_sprites: writer.write(&scene.polychrome_sprites)?,
        surfaces: writer.write_iter(scene.surfaces.iter().map(|surface| SurfaceBounds {
            bounds: surface.bounds,
            content_mask: surface.content_mask,
            corner_radii: surface.corner_radii,
            row_order: surface.metadata.row_order,
            alpha: surface.metadata.alpha,
            // An invalid region is refused when the surface is drawn.
            content: surface_content(surface).unwrap_or_default(),
        }))?,
        native_views: writer.write_iter(scene.native_views.iter().map(|native_view| {
            SurfaceBounds {
                bounds: native_view.bounds,
                content_mask: native_view.content_mask,
                corner_radii: Corners::default(),
                row_order: SurfaceRowOrder::default(),
                alpha: SurfaceAlpha::default(),
                content: Bounds::default(),
            }
        }))?,
    })
}

struct InstanceBufferWriter {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    pool: Arc<Mutex<InstanceBufferPool>>,
    unified_memory: bool,
    filled: Vec<(InstanceBuffer, usize)>,
    current: InstanceBuffer,
    offset: usize,
}

impl InstanceBufferWriter {
    fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        pool: &Arc<Mutex<InstanceBufferPool>>,
        unified_memory: bool,
    ) -> Result<Self> {
        let current = pool.lock().acquire(device, unified_memory)?;
        Ok(Self {
            device: device.retain(),
            pool: pool.clone(),
            unified_memory,
            filled: Vec::new(),
            current,
            offset: 0,
        })
    }

    fn allocate<T>(&mut self, count: usize) -> Result<(InstanceBinding, &mut [MaybeUninit<T>])> {
        let size = mem::size_of::<T>() * count;
        let mut offset = self.offset.next_multiple_of(INSTANCE_BUFFER_ALIGNMENT);
        if offset + size > self.current.size {
            self.grow(size)?;
            offset = 0;
        }
        self.offset = offset + size;

        let binding = InstanceBinding {
            buffer: self.current.metal_buffer.clone(),
            offset,
        };
        // SAFETY: The aligned reservation lies within this frame's exclusively owned buffer and does not overlap prior writes.
        let values = unsafe {
            let start = self
                .current
                .metal_buffer
                .contents()
                .as_ptr()
                .cast::<u8>()
                .add(offset);
            slice::from_raw_parts_mut(start.cast::<MaybeUninit<T>>(), count)
        };
        Ok((binding, values))
    }

    fn write<T>(&mut self, values: &[T]) -> Result<InstanceBinding> {
        let (binding, destination) = self.allocate::<T>(values.len())?;
        // SAFETY: The disjoint source and destination hold the same number of T values, and the destination stays MaybeUninit.
        unsafe {
            ptr::copy_nonoverlapping(
                values.as_ptr(),
                destination.as_mut_ptr().cast::<T>(),
                values.len(),
            );
        }
        Ok(binding)
    }

    fn write_iter<T>(
        &mut self,
        values: impl ExactSizeIterator<Item = T>,
    ) -> Result<InstanceBinding> {
        let (binding, destination) = self.allocate::<T>(values.len())?;
        for (slot, value) in destination.iter_mut().zip(values) {
            slot.write(value);
        }
        Ok(binding)
    }

    fn grow(&mut self, required: usize) -> Result<()> {
        let mut pool = self.pool.lock();
        let buffer_size = (pool.buffer_size * 2)
            .max(required.next_power_of_two())
            .min(MAX_INSTANCE_BUFFER_SIZE);
        anyhow::ensure!(
            buffer_size >= required,
            "instance buffer needs {required} bytes, above the maximum of {MAX_INSTANCE_BUFFER_SIZE}"
        );
        anyhow::ensure!(
            buffer_size > self.current.size,
            "frame instance data exceeds the {MAX_INSTANCE_BUFFER_SIZE}-byte maximum"
        );
        if buffer_size != pool.buffer_size {
            log::info!("increased instance buffer size to {buffer_size}");
            pool.reset(buffer_size);
        }
        let buffer = pool.acquire(&self.device, self.unified_memory)?;
        drop(pool);

        let filled = mem::replace(&mut self.current, buffer);
        self.filled.push((filled, self.offset));
        self.offset = 0;
        Ok(())
    }

    fn finish(self) -> InstanceBuffer {
        let Self {
            unified_memory,
            filled,
            current,
            offset,
            ..
        } = self;

        if !unified_memory {
            for (buffer, written) in &filled {
                if *written == 0 {
                    continue;
                }
                buffer.metal_buffer.didModifyRange(NSRange {
                    location: 0,
                    length: *written,
                });
            }
            if offset > 0 {
                current.metal_buffer.didModifyRange(NSRange {
                    location: 0,
                    length: offset,
                });
            }
        }

        // Metal retains encoded resources until the command buffer completes.
        // Only the final, largest buffer is worth keeping in the pool.
        drop(filled);
        current
    }
}

/// Vertex buffer slots bound once per render pass and shared by every
/// pipeline. Each primitive's own slots start after these.
#[repr(C)]
enum GlobalInputIndex {
    ViewportSize = 0,
    DepthScale = 1,
}

#[repr(C)]
enum ShadowInputIndex {
    Shadows = 2,
}

#[repr(C)]
enum QuadInputIndex {
    Quads = 2,
    QuadCount = 3,
}

#[repr(C)]
enum UnderlineInputIndex {
    Underlines = 2,
}

#[repr(C)]
enum SpriteInputIndex {
    Sprites = 2,
    AtlasTextureSize = 3,
    AtlasTexture = 4,
}

#[repr(C)]
enum SurfaceInputIndex {
    Surfaces = 2,
    TextureSize = 3,
    YTexture = 4,
    CbCrTexture = 5,
}

/// THEOREM PATCH (GPU-001): the custom surface pipeline's texture slot.
#[repr(C)]
enum CustomSurfaceInputIndex {
    Texture = 0,
}

/// THEOREM PATCH (GPU-005): backdrop blur and composite slots. `Params` is a
/// buffer slot, `Source` a texture slot.
#[repr(C)]
enum BackdropInputIndex {
    Source = 0,
    Params = 2,
    /// THEOREM PATCH (DL-004): the material's outline points.
    Outline = 3,
}

/// One direction of the separable backdrop blur.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct BackdropBlurParams {
    pub width: f32,
    pub height: f32,
    pub direction_x: f32,
    pub direction_y: f32,
    pub radius: f32,
    pub taps: u32,
}

/// A backdrop material in device pixels, as the composite shaders read it.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct BackdropCompositeParams {
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub tint: Hsla,
    pub corner_radius: f32,
    pub bezel: f32,
    pub refraction: f32,
    pub edge_light: f32,
    pub sample_origin_x: f32,
    pub sample_origin_y: f32,
    pub sample_width: f32,
    pub sample_height: f32,
    pub sample_backdrop: u32,
    /// THEOREM PATCH (DL-004): points in the outline bound at
    /// `BackdropInputIndex::Outline`; fewer than three means the rounded
    /// rectangle.
    pub outline_len: u32,
}

#[repr(C)]
enum PathTileInputIndex {
    Tiles = 2,
    Curves = 3,
    Paints = 4,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct SurfaceBounds {
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    // THEOREM PATCH: rounded corners and the producer's metadata.
    pub corner_radii: Corners<ScaledPixels>,
    pub row_order: SurfaceRowOrder,
    pub alpha: SurfaceAlpha,
    /// The region of the buffer to sample, in pixels.
    pub content: Bounds<DevicePixels>,
}

#[cfg(any(test, feature = "bench-support", feature = "test-support"))]
pub struct MetalHeadlessRenderer {
    renderer: MetalRenderer,
}

#[cfg(any(test, feature = "bench-support", feature = "test-support"))]
impl MetalHeadlessRenderer {
    pub fn new() -> Result<Self> {
        let instance_buffer_pool = Arc::new(Mutex::new(InstanceBufferPool::default()));
        let renderer = MetalRenderer::new_headless(instance_buffer_pool)?;
        Ok(Self { renderer })
    }
}

#[cfg(any(test, feature = "bench-support", feature = "test-support"))]
impl gpui::PlatformHeadlessRenderer for MetalHeadlessRenderer {
    fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<image::RgbaImage> {
        self.renderer.render_scene_to_image(scene, size)
    }

    fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> anyhow::Result<()> {
        self.renderer.render_scene(scene, size)
    }

    fn sprite_atlas(&self) -> Arc<dyn gpui::PlatformAtlas> {
        self.renderer.sprite_atlas().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Quad, SurfaceMetadata};
    use objc2_core_foundation::{CFDictionary, CFType};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress,
        CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRow,
        CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
        kCVPixelFormatType_32BGRA,
    };
    use objc2_metal::MTLCommandBufferStatus;

    #[test]
    fn render_to_image_rejects_zero_sized_layer() -> Result<()> {
        let mut renderer = MetalRenderer::new(Default::default(), false, false)?;
        for (width, height) in [(0, 0), (0, 64), (64, 0)] {
            renderer.update_drawable_size(size(DevicePixels(width), DevicePixels(height)));
            assert!(renderer.render_to_image(&Scene::default()).is_err());
        }
        Ok(())
    }

    #[test]
    fn render_core_video_surface() {
        let surface_properties_key = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
        let attributes = CFDictionary::from_slices(
            &[surface_properties_key],
            &[&*CFDictionary::<CFType, CFType>::empty()],
        );
        let mut image_buffer = ptr::null_mut();
        assert_eq!(
            unsafe {
                CVPixelBufferCreate(
                    None,
                    16,
                    16,
                    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                    Some(attributes.as_opaque()),
                    ptr::NonNull::from(&mut image_buffer),
                )
            },
            kCVReturnSuccess
        );
        let image_buffer = ptr::NonNull::new(image_buffer).unwrap();
        let image_buffer = unsafe { CFRetained::from_raw(image_buffer) };
        unsafe {
            assert_eq!(
                CVPixelBufferLockBaseAddress(&image_buffer, CVPixelBufferLockFlags::empty()),
                kCVReturnSuccess
            );
            for plane in 0..2 {
                let bytes = CVPixelBufferGetBaseAddressOfPlane(&image_buffer, plane).cast::<u8>();
                let length = CVPixelBufferGetBytesPerRowOfPlane(&image_buffer, plane)
                    * CVPixelBufferGetHeightOfPlane(&image_buffer, plane);
                slice::from_raw_parts_mut(bytes, length).fill(128);
            }
            assert_eq!(
                CVPixelBufferUnlockBaseAddress(&image_buffer, CVPixelBufferLockFlags::empty()),
                kCVReturnSuccess
            );
        }

        let bounds = Bounds {
            origin: Point::default(),
            size: size(ScaledPixels(16.0), ScaledPixels(16.0)),
        };
        let mut scene = Scene::default();
        scene.insert_primitive(PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            image_buffer: Some(image_buffer.clone()),
            custom: None,
            backdrop: None,
            corner_radii: Corners::default(),
            metadata: SurfaceMetadata::default(),
            release: None,
        });
        drop(image_buffer);
        scene.finish();

        let mut renderer =
            MetalRenderer::new_headless(Arc::new(Mutex::new(InstanceBufferPool::default())))
                .unwrap();
        let image = renderer
            .render_scene_to_image(&scene, size(DevicePixels(16), DevicePixels(16)))
            .unwrap();
        for image::Rgba([red, green, blue, alpha]) in image.pixels() {
            assert!(red.abs_diff(128) <= 2);
            assert!(green.abs_diff(128) <= 2);
            assert!(blue.abs_diff(128) <= 2);
            assert_eq!(*alpha, 255);
        }

        let descriptor = MTLTextureDescriptor::new();
        unsafe {
            descriptor.setWidth(16);
            descriptor.setHeight(16);
        }
        descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        let uses_shared_storage = cfg!(target_os = "ios") || renderer.is_apple_gpu;
        descriptor.setStorageMode(if uses_shared_storage {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Managed
        });
        let target_texture = renderer
            .device
            .newTextureWithDescriptor(&descriptor)
            .unwrap();
        let command_buffer = renderer
            .render_frame(
                &scene,
                &target_texture,
                size(DevicePixels(16), DevicePixels(16)),
            )
            .unwrap();
        if !uses_shared_storage {
            let blit = command_buffer.blitCommandEncoder().unwrap();
            blit.synchronizeResource(ProtocolObject::from_ref(&*target_texture));
            blit.endEncoding();
        }
        drop(scene);
        drop(renderer);
        command_buffer.commit();
        command_buffer.waitUntilCompleted();
        assert_eq!(command_buffer.status(), MTLCommandBufferStatus::Completed);
        assert_eq!(read_texture_to_image(&target_texture).unwrap(), image);
    }

    // THEOREM PATCH (LB-AT-01): deterministic BGRA frames through the Metal path.

    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];

    /// An IOSurface-backed buffer of `format`, without contents.
    fn io_surface_buffer(width: usize, height: usize, format: u32) -> CFRetained<CVPixelBuffer> {
        let surface_properties_key = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
        let attributes = CFDictionary::from_slices(
            &[surface_properties_key],
            &[&*CFDictionary::<CFType, CFType>::empty()],
        );
        let mut image_buffer = ptr::null_mut();
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width,
                height,
                format,
                Some(attributes.as_opaque()),
                ptr::NonNull::from(&mut image_buffer),
            )
        };
        assert_eq!(status, kCVReturnSuccess, "creating a {format:#x} buffer");
        unsafe { CFRetained::from_raw(ptr::NonNull::new(image_buffer).unwrap()) }
    }

    /// A 32BGRA buffer whose pixel `x` of row `y` in memory, row 0 first,
    /// holds the BGRA bytes `pixel(x, y)`.
    fn bgra_buffer(
        width: usize,
        height: usize,
        pixel: impl Fn(usize, usize) -> [u8; 4],
    ) -> CFRetained<CVPixelBuffer> {
        let image_buffer = io_surface_buffer(width, height, kCVPixelFormatType_32BGRA);
        unsafe {
            assert_eq!(
                CVPixelBufferLockBaseAddress(&image_buffer, CVPixelBufferLockFlags::empty()),
                kCVReturnSuccess
            );
            let base = CVPixelBufferGetBaseAddress(&image_buffer).cast::<u8>();
            let bytes_per_row = CVPixelBufferGetBytesPerRow(&image_buffer);
            for y in 0..height {
                let row = slice::from_raw_parts_mut(base.add(y * bytes_per_row), width * 4);
                for (x, bytes) in row.chunks_exact_mut(4).enumerate() {
                    bytes.copy_from_slice(&pixel(x, y));
                }
            }
            assert_eq!(
                CVPixelBufferUnlockBaseAddress(&image_buffer, CVPixelBufferLockFlags::empty()),
                kCVReturnSuccess
            );
        }
        image_buffer
    }

    fn square(origin: f32, side: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: Point::new(ScaledPixels(origin), ScaledPixels(origin)),
            size: size(ScaledPixels(side), ScaledPixels(side)),
        }
    }

    /// Renders `surfaces` over an opaque white quad filling a `side` square frame.
    fn render_over_white(side: i32, surfaces: Vec<PaintSurface>) -> Result<RgbaImage> {
        let frame = square(0.0, side as f32);
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: frame,
            content_mask: ContentMask { bounds: frame },
            background: gpui::white().into(),
            ..Default::default()
        });
        for surface in surfaces {
            scene.insert_primitive(surface);
        }
        scene.finish();
        let mut renderer =
            MetalRenderer::new_headless(Arc::new(Mutex::new(InstanceBufferPool::default())))?;
        renderer.render_scene_to_image(&scene, size(DevicePixels(side), DevicePixels(side)))
    }

    fn rgb(image: &RgbaImage, x: u32, y: u32) -> [u8; 3] {
        let image::Rgba([red, green, blue, _]) = *image.get_pixel(x, y);
        [red, green, blue]
    }

    fn assert_near(actual: [u8; 3], expected: [u8; 3], at: &str) {
        let close = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 3);
        assert!(close, "{at}: {actual:?}, expected {expected:?}");
    }

    /// A surface filling `bounds`, clipped to `mask`.
    fn paint_surface(
        image_buffer: CFRetained<CVPixelBuffer>,
        bounds: Bounds<ScaledPixels>,
        mask: Bounds<ScaledPixels>,
        metadata: SurfaceMetadata,
    ) -> PaintSurface {
        PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds: mask },
            image_buffer: Some(image_buffer),
            custom: None,
            backdrop: None,
            corner_radii: Corners::default(),
            metadata,
            release: None,
        }
    }

    fn metadata(row_order: SurfaceRowOrder, alpha: SurfaceAlpha) -> SurfaceMetadata {
        SurfaceMetadata {
            row_order,
            alpha,
            content: None,
        }
    }

    #[test]
    fn render_bgra_surface_rows_in_the_producer_order() {
        // Red rows first in memory, blue rows after.
        let render = |row_order| {
            let image_buffer = bgra_buffer(16, 16, |_, y| if y < 8 { RED } else { BLUE });
            let bounds = square(0.0, 16.0);
            let surface = paint_surface(
                image_buffer,
                bounds,
                bounds,
                metadata(row_order, SurfaceAlpha::Opaque),
            );
            render_over_white(16, vec![surface]).unwrap()
        };
        let top_down = render(SurfaceRowOrder::TopDown);
        assert_near(rgb(&top_down, 8, 2), [255, 0, 0], "top-down, top");
        assert_near(rgb(&top_down, 8, 13), [0, 0, 255], "top-down, bottom");
        let bottom_up = render(SurfaceRowOrder::BottomUp);
        assert_near(rgb(&bottom_up, 8, 2), [0, 0, 255], "bottom-up, top");
        assert_near(rgb(&bottom_up, 8, 13), [255, 0, 0], "bottom-up, bottom");
    }

    /// A grey YCbCr buffer: each row's luma from `luma_of_row`, no chroma.
    fn ycbcr_buffer(side: usize, luma_of_row: impl Fn(usize) -> u8) -> CFRetained<CVPixelBuffer> {
        let image_buffer =
            io_surface_buffer(side, side, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        unsafe {
            CVPixelBufferLockBaseAddress(&image_buffer, CVPixelBufferLockFlags::empty());
            let luma = CVPixelBufferGetBaseAddressOfPlane(&image_buffer, 0).cast::<u8>();
            let luma_stride = CVPixelBufferGetBytesPerRowOfPlane(&image_buffer, 0);
            for y in 0..side {
                slice::from_raw_parts_mut(luma.add(y * luma_stride), side).fill(luma_of_row(y));
            }
            let chroma = CVPixelBufferGetBaseAddressOfPlane(&image_buffer, 1).cast::<u8>();
            let chroma_length = CVPixelBufferGetBytesPerRowOfPlane(&image_buffer, 1)
                * CVPixelBufferGetHeightOfPlane(&image_buffer, 1);
            slice::from_raw_parts_mut(chroma, chroma_length).fill(128);
            CVPixelBufferUnlockBaseAddress(&image_buffer, CVPixelBufferLockFlags::empty());
        }
        image_buffer
    }

    #[test]
    fn render_ycbcr_surface_rows_in_the_producer_order() {
        // Bright luma rows first in memory, dark rows after.
        let render = |row_order| {
            let image_buffer = ycbcr_buffer(16, |y| if y < 8 { 235 } else { 16 });
            let bounds = square(0.0, 16.0);
            let surface = paint_surface(
                image_buffer,
                bounds,
                bounds,
                metadata(row_order, SurfaceAlpha::Opaque),
            );
            render_over_white(16, vec![surface]).unwrap()
        };
        let top_down = render(SurfaceRowOrder::TopDown);
        assert!(rgb(&top_down, 8, 2)[0] > 200 && rgb(&top_down, 8, 13)[0] < 40);
        let bottom_up = render(SurfaceRowOrder::BottomUp);
        assert!(rgb(&bottom_up, 8, 2)[0] < 40 && rgb(&bottom_up, 8, 13)[0] > 200);
    }

    #[test]
    fn render_ycbcr_surface_never_filters_in_pixels_beyond_its_content() {
        // Bright rows 4 to 19 hold the frame; the rows around them are stale
        // and dark. Magnified three times, its top and bottom rows stay bright.
        let image_buffer = ycbcr_buffer(24, |y| if (4..20).contains(&y) { 235 } else { 16 });
        let bounds = square(0.0, 48.0);
        let mut surface = paint_surface(
            image_buffer,
            bounds,
            bounds,
            metadata(SurfaceRowOrder::TopDown, SurfaceAlpha::Opaque),
        );
        surface.metadata.content = Some(Bounds {
            origin: Point::new(DevicePixels(0), DevicePixels(4)),
            size: size(DevicePixels(24), DevicePixels(16)),
        });
        let image = render_over_white(48, vec![surface]).unwrap();
        for y in [0, 47] {
            let [red, ..] = rgb(&image, 24, y);
            assert!(red > 200, "row {y}: {red}");
        }
    }

    #[test]
    fn render_ycbcr_surface_clipped_by_its_corners() {
        let bounds = square(0.0, 16.0);
        let mut rounded = paint_surface(
            ycbcr_buffer(16, |_| 16),
            bounds,
            bounds,
            metadata(SurfaceRowOrder::TopDown, SurfaceAlpha::Opaque),
        );
        rounded.corner_radii = Corners {
            top_left: ScaledPixels(8.0),
            ..Corners::default()
        };
        let image = render_over_white(16, vec![rounded]).unwrap();
        assert!(
            rgb(&image, 0, 0)[0] > 240,
            "rounded corner: {:?}",
            rgb(&image, 0, 0)
        );
        assert!(
            rgb(&image, 15, 0)[0] < 40,
            "square corner: {:?}",
            rgb(&image, 15, 0)
        );
        assert!(rgb(&image, 8, 8)[0] < 40, "middle: {:?}", rgb(&image, 8, 8));
    }

    #[test]
    fn render_bgra_surface_alpha_as_the_producer_says() {
        // Half-transparent red stored premultiplied, with a fully transparent
        // first column, over white.
        let render = |alpha| {
            let image_buffer = bgra_buffer(16, 16, |x, _| {
                if x == 0 {
                    [0, 0, 0, 0]
                } else {
                    [0, 0, 128, 128]
                }
            });
            let bounds = square(0.0, 16.0);
            let surface = paint_surface(
                image_buffer,
                bounds,
                bounds,
                metadata(SurfaceRowOrder::TopDown, alpha),
            );
            render_over_white(16, vec![surface]).unwrap()
        };
        let premultiplied = render(SurfaceAlpha::Premultiplied);
        assert_near(rgb(&premultiplied, 8, 8), [255, 127, 127], "premultiplied");
        assert_near(
            rgb(&premultiplied, 0, 8),
            [255, 255, 255],
            "transparent edge",
        );
        // The same bytes read as straight alpha are a darker red at half opacity.
        let straight = render(SurfaceAlpha::Straight);
        assert_near(rgb(&straight, 8, 8), [191, 127, 127], "straight");
        assert_near(
            rgb(&straight, 0, 8),
            [255, 255, 255],
            "straight transparent edge",
        );
        // An opaque buffer's alpha channel is ignored.
        let opaque = render(SurfaceAlpha::Opaque);
        assert_near(rgb(&opaque, 8, 8), [128, 0, 0], "opaque");
        assert_near(rgb(&opaque, 0, 8), [0, 0, 0], "opaque edge");
    }

    #[test]
    fn render_bgra_surface_clipped_by_its_mask_and_corners() {
        let opaque_red = metadata(SurfaceRowOrder::TopDown, SurfaceAlpha::Opaque);
        let bounds = square(0.0, 16.0);
        let left_half = Bounds {
            origin: Point::default(),
            size: size(ScaledPixels(8.0), ScaledPixels(16.0)),
        };
        let masked = paint_surface(
            bgra_buffer(16, 16, |_, _| RED),
            bounds,
            left_half,
            opaque_red,
        );
        let image = render_over_white(16, vec![masked]).unwrap();
        assert_near(rgb(&image, 4, 8), [255, 0, 0], "inside the mask");
        assert_near(rgb(&image, 12, 8), [255, 255, 255], "outside the mask");

        let mut rounded =
            paint_surface(bgra_buffer(16, 16, |_, _| RED), bounds, bounds, opaque_red);
        rounded.corner_radii = Corners {
            top_left: ScaledPixels(8.0),
            ..Corners::default()
        };
        let image = render_over_white(16, vec![rounded]).unwrap();
        assert_near(rgb(&image, 0, 0), [255, 255, 255], "rounded corner");
        assert_near(rgb(&image, 15, 0), [255, 0, 0], "square corner");
        assert_near(rgb(&image, 8, 8), [255, 0, 0], "middle");
    }

    #[test]
    fn render_bgra_surface_samples_only_its_content() {
        // A 32x24 buffer whose top-left 16x16 holds the frame: red rows
        // first in memory, then green. Everything else is stale blue.
        let render = |content: Bounds<DevicePixels>, row_order| {
            let image_buffer = bgra_buffer(32, 24, |x, y| match (x < 16, y) {
                (true, 0..8) => RED,
                (true, 8..16) => GREEN,
                _ => BLUE,
            });
            let bounds = square(0.0, 16.0);
            let mut surface = paint_surface(
                image_buffer,
                bounds,
                bounds,
                metadata(row_order, SurfaceAlpha::Opaque),
            );
            surface.metadata.content = Some(content);
            render_over_white(16, vec![surface])
        };
        let region = |x, y, side| Bounds {
            origin: Point::new(DevicePixels(x), DevicePixels(y)),
            size: size(DevicePixels(side), DevicePixels(side)),
        };
        let frame = region(0, 0, 16);
        let top_down = render(frame, SurfaceRowOrder::TopDown).unwrap();
        for (x, y, expected, at) in [
            (1, 1, [255, 0, 0], "top-left"),
            (14, 6, [255, 0, 0], "top-right"),
            (1, 9, [0, 255, 0], "bottom-left"),
            (14, 14, [0, 255, 0], "bottom-right"),
        ] {
            assert_near(rgb(&top_down, x, y), expected, at);
        }
        // Row order applies within the region: its last row is drawn first.
        let bottom_up = render(frame, SurfaceRowOrder::BottomUp).unwrap();
        assert_near(rgb(&bottom_up, 8, 2), [0, 255, 0], "bottom-up, top");
        assert_near(rgb(&bottom_up, 8, 13), [255, 0, 0], "bottom-up, bottom");
        // The region's origin selects where the frame is.
        let elsewhere = render(region(16, 8, 16), SurfaceRowOrder::TopDown).unwrap();
        assert_near(rgb(&elsewhere, 8, 8), [0, 0, 255], "offset region");
        // A region outside the buffer, or empty, is refused, not clamped.
        for outside in [
            region(17, 0, 16),
            region(0, 9, 16),
            region(-1, 0, 16),
            region(0, -1, 16),
            region(0, 0, 0),
        ] {
            let error = render(outside, SurfaceRowOrder::TopDown).unwrap_err();
            assert!(
                error.to_string().contains("outside its 32x24 buffer"),
                "{outside:?}: {error}"
            );
        }
    }

    #[test]
    fn render_bgra_surface_at_one_and_two_device_pixels_per_pixel() {
        let opaque = metadata(SurfaceRowOrder::TopDown, SurfaceAlpha::Opaque);
        // Red rows above blue, and a blue first column, so both axes show.
        let pattern = |x: usize, y: usize| if x == 0 || y >= 8 { BLUE } else { RED };
        for scale in [1.0, 2.0] {
            let side = 16.0 * scale;
            let bounds = square(0.0, side);
            let surface = paint_surface(bgra_buffer(16, 16, pattern), bounds, bounds, opaque);
            let image = render_over_white(side as i32, vec![surface]).unwrap();
            let at = |x: f32, y: f32| rgb(&image, (x * scale) as u32, (y * scale) as u32);
            assert_near(at(8.0, 3.0), [255, 0, 0], &format!("{scale}x upper half"));
            assert_near(at(8.0, 12.0), [0, 0, 255], &format!("{scale}x lower half"));
            assert_near(
                at(0.25, 3.0),
                [0, 0, 255],
                &format!("{scale}x first column"),
            );
        }
    }

    #[test]
    fn render_bgra_surface_never_filters_in_pixels_beyond_its_content() {
        // A red frame in the middle of a buffer whose other pixels are stale
        // blue, drawn magnified: the filter must not reach across the
        // frame's edges into the stale pixels.
        let image_buffer = bgra_buffer(32, 24, |x, y| {
            let inside = (8..24).contains(&x) && (4..20).contains(&y);
            if inside { RED } else { BLUE }
        });
        let side = 64.0;
        let bounds = square(0.0, side);
        let mut surface = paint_surface(
            image_buffer,
            bounds,
            bounds,
            metadata(SurfaceRowOrder::TopDown, SurfaceAlpha::Opaque),
        );
        surface.metadata.content = Some(Bounds {
            origin: Point::new(DevicePixels(8), DevicePixels(4)),
            size: size(DevicePixels(16), DevicePixels(16)),
        });
        let image = render_over_white(side as i32, vec![surface]).unwrap();
        let last = side as u32 - 1;
        for (x, y) in [(0, 0), (last, 0), (0, last), (last, last), (0, 32), (32, 0)] {
            assert_near(
                rgb(&image, x, y),
                [255, 0, 0],
                &format!("edge pixel ({x}, {y})"),
            );
        }
    }

    #[test]
    fn render_refuses_an_unsupported_surface_format() {
        // A half-float RGBA buffer, the kind an extended-range producer writes.
        const RGBA_HALF: u32 = u32::from_be_bytes(*b"RGhA");
        let image_buffer = io_surface_buffer(16, 16, RGBA_HALF);
        let bounds = square(0.0, 16.0);
        let surface = paint_surface(image_buffer, bounds, bounds, SurfaceMetadata::default());
        let error = render_over_white(16, vec![surface]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported surface pixel format: 0x52476841"),
            "{error:#}"
        );
    }

    #[test]
    fn surface_release_waits_for_the_gpu_to_finish_the_frame() {
        let release: gpui::SurfaceRelease = Arc::new(());
        let released = Arc::downgrade(&release);
        let bounds = square(0.0, 16.0);
        let mut surface = paint_surface(
            bgra_buffer(16, 16, |_, _| RED),
            bounds,
            bounds,
            SurfaceMetadata::default(),
        );
        surface.release = Some(release);
        let mut scene = Scene::default();
        scene.insert_primitive(surface);
        scene.finish();

        let mut renderer =
            MetalRenderer::new_headless(Arc::new(Mutex::new(InstanceBufferPool::default())))
                .unwrap();
        let descriptor = MTLTextureDescriptor::new();
        unsafe {
            descriptor.setWidth(16);
            descriptor.setHeight(16);
        }
        descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        descriptor.setStorageMode(MTLStorageMode::Private);
        let target_texture = renderer
            .device
            .newTextureWithDescriptor(&descriptor)
            .unwrap();
        let command_buffer = renderer
            .render_frame(
                &scene,
                &target_texture,
                size(DevicePixels(16), DevicePixels(16)),
            )
            .unwrap();
        // Neither the scene nor the renderer's own handles are what keep it.
        drop(scene);
        drop(renderer);
        assert!(released.upgrade().is_some(), "released before the GPU ran");

        command_buffer.commit();
        command_buffer.waitUntilCompleted();
        assert_eq!(command_buffer.status(), MTLCommandBufferStatus::Completed);
        // The completion handler may run just after the wait returns.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while released.upgrade().is_some() {
            assert!(std::time::Instant::now() < deadline, "never released");
            std::thread::yield_now();
        }
    }

    // THEOREM PATCH (closeout step 4): a backdrop material never samples an
    // imported frame. The frames are real IOSurface-backed 32BGRA buffers
    // drawn through the surface path above; the glass is a renderer-owned
    // backdrop that only blurs, so every pixel it changes is sampled.

    /// The renderer's counters and diagnostics are process-wide, so the
    /// backdrop tests run one at a time.
    static BACKDROP_TESTS: Mutex<()> = Mutex::new(());

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: Point::new(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(width), ScaledPixels(height)),
        }
    }

    /// A glass that only blurs: no refraction, rim, corners, tint or edge
    /// light. Its sample margin is `ceil(blur_radius + 1)`.
    fn blur_only(bounds: Bounds<ScaledPixels>, blur_radius: f32) -> PaintSurface {
        PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            image_buffer: None,
            custom: None,
            backdrop: Some(BackdropMaterial {
                blur_radius,
                refraction: 0.0,
                bezel: 0.0,
                corner_radius: 0.0,
                tint: gpui::transparent_black(),
                edge_light: 0.0,
                outline: None,
            }),
            corner_radii: Corners::default(),
            metadata: SurfaceMetadata::default(),
            release: None,
        }
    }

    /// An opaque imported frame of one colour filling `bounds`.
    fn imported_frame(bounds: Bounds<ScaledPixels>, pixel: [u8; 4]) -> PaintSurface {
        let image_buffer = bgra_buffer(
            bounds.size.width.0 as usize,
            bounds.size.height.0 as usize,
            |_, _| pixel,
        );
        paint_surface(
            image_buffer,
            bounds,
            bounds,
            metadata(SurfaceRowOrder::TopDown, SurfaceAlpha::Opaque),
        )
    }

    fn opaque_quad(bounds: Bounds<ScaledPixels>, color: Hsla) -> Quad {
        Quad {
            bounds,
            content_mask: ContentMask { bounds },
            background: color.into(),
            ..Default::default()
        }
    }

    /// One frame's pixels and what the renderer decided for its backdrops.
    struct BackdropFrame {
        image: RgbaImage,
        /// The scene's surfaces in draw order: `frame` or `glass`.
        surfaces: Vec<&'static str>,
        /// This renderer's diagnostics for the frame.
        diagnostics: Vec<RenderDiagnosticKind>,
        captures: u64,
        fallbacks: u64,
    }

    /// Renders what `paint` inserts over an opaque white `side` square.
    fn render_backdrop_frame(side: i32, paint: impl FnOnce(&mut Scene)) -> BackdropFrame {
        let _serial = BACKDROP_TESTS.lock();
        let frame = rect(0.0, 0.0, side as f32, side as f32);
        let mut scene = Scene::default();
        scene.insert_primitive(opaque_quad(frame, gpui::white()));
        paint(&mut scene);
        scene.finish();
        let surfaces = scene
            .surfaces
            .iter()
            .map(|surface| match surface.backdrop {
                Some(_) => "glass",
                None => "frame",
            })
            .collect();

        let mut renderer =
            MetalRenderer::new_headless(Arc::new(Mutex::new(InstanceBufferPool::default())))
                .unwrap();
        let before = custom_pass::stats();
        let image = renderer
            .render_scene_to_image(&scene, size(DevicePixels(side), DevicePixels(side)))
            .unwrap();
        let counted = custom_pass::stats().since(&before);
        let diagnostics = custom_pass::take_diagnostics()
            .into_iter()
            .filter(|diagnostic| diagnostic.renderer_id == renderer.renderer_id())
            .map(|diagnostic| diagnostic.kind)
            .collect();
        BackdropFrame {
            image,
            surfaces,
            diagnostics,
            captures: counted.backdrop_captures,
            fallbacks: counted.backdrop_fallbacks,
        }
    }

    const RED_RGB: [u8; 3] = [255, 0, 0];
    const WHITE_RGB: [u8; 3] = [255, 255, 255];

    /// The glass misses the frame, but its sample margin does not: blur 8
    /// reads 9 device pixels beyond its left edge at x = 42, into the frame,
    /// which ends at x = 40.
    #[test]
    fn backdrop_never_samples_an_imported_frame_within_its_sample_margin() {
        let drawn = render_backdrop_frame(96, |scene| {
            scene.insert_primitive(imported_frame(rect(0.0, 0.0, 40.0, 96.0), RED));
            scene.insert_primitive(blur_only(rect(42.0, 16.0, 48.0, 64.0), 8.0));
        });
        assert_eq!(
            drawn.surfaces,
            ["frame", "glass"],
            "the frame is drawn first"
        );
        assert_near(rgb(&drawn.image, 20, 48), RED_RGB, "the frame itself");
        for x in 42..=45 {
            assert_near(
                rgb(&drawn.image, x, 48),
                WHITE_RGB,
                &format!("glass at x = {x}, beside the frame"),
            );
        }
        assert_eq!(
            drawn.diagnostics,
            [RenderDiagnosticKind::BackdropOverExternalSurface]
        );
        assert_eq!(
            (drawn.captures, drawn.fallbacks),
            (0, 1),
            "(captures, fallbacks)"
        );
    }

    /// The glass lies over the frame's edge: drawn as its tint, the edge
    /// stays exactly where the frame put it.
    #[test]
    fn backdrop_never_samples_an_imported_frame_beneath_it() {
        let drawn = render_backdrop_frame(96, |scene| {
            scene.insert_primitive(imported_frame(rect(0.0, 0.0, 40.0, 96.0), RED));
            scene.insert_primitive(blur_only(rect(24.0, 16.0, 48.0, 64.0), 8.0));
        });
        assert_eq!(
            drawn.surfaces,
            ["frame", "glass"],
            "the frame is drawn first"
        );
        assert_near(
            rgb(&drawn.image, 38, 48),
            RED_RGB,
            "under the glass, inside the frame",
        );
        assert_near(
            rgb(&drawn.image, 42, 48),
            WHITE_RGB,
            "under the glass, beside the frame",
        );
        assert_eq!(
            drawn.diagnostics,
            [RenderDiagnosticKind::BackdropOverExternalSurface]
        );
        assert_eq!(
            (drawn.captures, drawn.fallbacks),
            (0, 1),
            "(captures, fallbacks)"
        );
    }

    /// Positive control for the pixel oracle: the same geometry with GPUI's
    /// own red quad where the frame was. The glass samples it, and the red
    /// bleeds into the columns the tests above require to stay white.
    #[test]
    fn backdrop_samples_gpui_content_in_the_same_place() {
        let drawn = render_backdrop_frame(96, |scene| {
            scene.insert_primitive(opaque_quad(rect(0.0, 0.0, 40.0, 96.0), gpui::red()));
            scene.insert_primitive(blur_only(rect(42.0, 16.0, 48.0, 64.0), 8.0));
        });
        let [_, green, blue] = rgb(&drawn.image, 42, 48);
        assert!(
            green < 240 && blue < 240,
            "glass at x = 42 shows no sampled red: {:?}",
            rgb(&drawn.image, 42, 48)
        );
        assert!(drawn.diagnostics.is_empty(), "{:?}", drawn.diagnostics);
        assert_eq!(
            (drawn.captures, drawn.fallbacks),
            (1, 0),
            "(captures, fallbacks)"
        );
    }

    /// Positive control for the exclusion: a frame in the same scene, but
    /// outside the glass's sample area, leaves the glass sampling, and it
    /// blurs the black edge under it.
    #[test]
    fn backdrop_away_from_an_imported_frame_still_samples() {
        let drawn = render_backdrop_frame(128, |scene| {
            scene.insert_primitive(imported_frame(rect(0.0, 0.0, 32.0, 128.0), RED));
            scene.insert_primitive(opaque_quad(rect(80.0, 0.0, 48.0, 128.0), gpui::black()));
            scene.insert_primitive(blur_only(rect(64.0, 32.0, 40.0, 64.0), 8.0));
        });
        assert_eq!(
            drawn.surfaces,
            ["frame", "glass"],
            "the frame is drawn first"
        );
        assert_near(rgb(&drawn.image, 16, 64), RED_RGB, "the frame itself");
        let [white_side, ..] = rgb(&drawn.image, 77, 64);
        let [black_side, ..] = rgb(&drawn.image, 83, 64);
        assert!(
            white_side < 230 && black_side > 25,
            "the glass did not blur the edge at x = 80: {white_side} and {black_side}"
        );
        assert!(drawn.diagnostics.is_empty(), "{:?}", drawn.diagnostics);
        assert_eq!(
            (drawn.captures, drawn.fallbacks),
            (1, 0),
            "(captures, fallbacks)"
        );
    }

    /// Only frames drawn before the glass are excluded: one painted after it
    /// is not in the texture when the glass samples.
    #[test]
    fn backdrop_painted_before_an_imported_frame_still_samples() {
        let drawn = render_backdrop_frame(96, |scene| {
            scene.insert_primitive(blur_only(rect(42.0, 16.0, 48.0, 64.0), 8.0));
            scene.insert_primitive(imported_frame(rect(0.0, 0.0, 40.0, 96.0), RED));
        });
        assert_eq!(
            drawn.surfaces,
            ["glass", "frame"],
            "the glass is drawn first"
        );
        assert_near(rgb(&drawn.image, 20, 48), RED_RGB, "the frame itself");
        assert_near(
            rgb(&drawn.image, 42, 48),
            WHITE_RGB,
            "glass beside the frame",
        );
        assert!(drawn.diagnostics.is_empty(), "{:?}", drawn.diagnostics);
        assert_eq!(
            (drawn.captures, drawn.fallbacks),
            (1, 0),
            "(captures, fallbacks)"
        );
    }
}
