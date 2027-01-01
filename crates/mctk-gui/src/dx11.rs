//! The window drawn with Direct3D 11, for Windows PCs whose graphics card has neither Vulkan nor
//! Direct3D 12 and no usable OpenGL driver (cards of the Direct3D 10 and 11 age). Without any such
//! card Windows' own software Direct3D 11 (WARP) draws it, so the window opens on every PC.
//!
//! eframe draws with wgpu or OpenGL only, and neither reaches Direct3D 11. This is a small stand-in
//! for its window loop that runs the same `App`: one window, egui's triangles, and the 3D world
//! (`gpu_world::dx11`).

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::App as _;
use eframe::egui::{self, TextureFilter, TextureId, TextureWrapMode, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use egui_winit::accesskit_winit;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{BOOL, HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface as _, s};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::App;
use crate::gpu_world::dx11::DxWorld;

/// Compiled from `assets/dx11/ui.hlsl` (the commands are in it).
const VERTEX_SHADER: &[u8] = include_bytes!("../assets/dx11/ui_vs.cso");
const PIXEL_SHADER: &[u8] = include_bytes!("../assets/dx11/ui_ps.cso");

pub type Made<T> = windows::core::Result<T>;

/// What a creating call handed out (they give it through a pointer, and always do when they succeed).
pub fn made<T>(create: impl FnOnce(*mut Option<T>) -> Made<()>) -> Made<T> {
    let mut out = None;
    create(&mut out)?;
    out.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

struct Texture {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    options: egui::TextureOptions,
}

/// Something drawn in a frame, in egui's order.
enum Run<'a> {
    Triangles { clip: RECT, texture: TextureId, sampler: ID3D11SamplerState, count: u32, first: u32, base: i32 },
    World(&'a egui::PaintCallback, egui::PaintCallbackInfo),
}

/// A buffer written anew each frame, made bigger when a frame needs more.
struct Stream {
    buffer: ID3D11Buffer,
    size: usize,
    kind: D3D11_BIND_FLAG,
}

impl Stream {
    fn new(device: &ID3D11Device, kind: D3D11_BIND_FLAG, size: usize) -> Made<Self> {
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: size as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: kind.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        // SAFETY: the description and the place for the result live through the call.
        let buffer = made(|out| unsafe { device.CreateBuffer(&desc, None, Some(out)) })?;
        Ok(Stream { buffer, size, kind })
    }

    fn write(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext, data: &[u8]) -> Made<()> {
        if data.len() > self.size {
            *self = Stream::new(device, self.kind, data.len().next_power_of_two())?;
        }
        let mut place = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the buffer is dynamic and at least as long as the data; it is unmapped before any other use.
        unsafe {
            context.Map(&self.buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut place))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), place.pData.cast::<u8>(), data.len());
            context.Unmap(&self.buffer, 0);
        }
        Ok(())
    }
}

struct Painter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    chain: IDXGISwapChain,
    /// The window's picture and its size (made again when the window changes size).
    target: Option<(ID3D11RenderTargetView, [u32; 2])>,
    /// The 3D world's drawing (None: the card would not take it, and the app draws 3D itself), and the depth of what
    /// it drew, as big as the window's picture.
    world: Option<DxWorld>,
    depth: Option<ID3D11DepthStencilView>,
    /// For egui's triangles: no depth.
    flat: ID3D11DepthStencilState,
    vertex_shader: ID3D11VertexShader,
    pixel_shader: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    samplers: HashMap<egui::TextureOptions, ID3D11SamplerState>,
    vertices: Stream,
    indices: Stream,
    locals: Stream,
    textures: HashMap<TextureId, Texture>,
    max_texture_side: usize,
    name: String,
}

impl Painter {
    /// `software`: Windows' own software renderer; else a graphics card, and only a real one.
    fn new(window: &Window, ctx: &egui::Context, software: bool) -> Result<Self, String> {
        let hwnd = match window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(w)) => HWND(w.hwnd.get() as *mut _),
            _ => return Err("the window has no handle".into()),
        };
        Self::make(hwnd, ctx, software).map_err(|e| e.message().trim().to_string() + &format!(" ({:#010x})", e.code().0)).and_then(|p| match p {
            Some(p) => Ok(p),
            None => Err("there is no graphics card with a Direct3D 11 driver".into()),
        })
    }

    fn make(hwnd: HWND, ctx: &egui::Context, software: bool) -> Made<Option<Self>> {
        // One buffer copied to the window: the oldest way of showing it, which every Windows has.
        let desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..Default::default() },
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 1,
            OutputWindow: hwnd,
            Windowed: BOOL(1),
            SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
            Flags: 0,
        };
        // (11.1 is not asked for: Windows 7 refuses a list that has it.)
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        // Developer builds: MCTK_DEV_DX10 draws as on a card that has Direct3D 10 only (the oldest taken), with
        // Windows' own check of every call, told of in the terminal (see `told`).
        let old = cfg!(debug_assertions) && std::env::var_os("MCTK_DEV_DX10").is_some();
        let levels = if old { &levels[2..] } else { &levels[..] };
        let flags = if old { D3D11_CREATE_DEVICE_DEBUG } else { D3D11_CREATE_DEVICE_FLAG(0) };
        let (mut chain, mut device, mut context) = (None, None, None);
        // SAFETY: every pointer is to a local that lives through the call.
        unsafe {
            D3D11CreateDeviceAndSwapChain(
                None,
                if software { D3D_DRIVER_TYPE_WARP } else { D3D_DRIVER_TYPE_HARDWARE },
                HMODULE::default(),
                flags,
                Some(levels),
                D3D11_SDK_VERSION,
                Some(&desc),
                Some(&mut chain),
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let (Some(chain), Some(device), Some(context)): (Option<IDXGISwapChain>, Option<ID3D11Device>, Option<ID3D11DeviceContext>) = (chain, device, context) else {
            return Ok(None);
        };
        // SAFETY: plain questions to the device just made.
        let (adapter, level) = unsafe { (device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?, device.GetFeatureLevel()) };
        // A PC without a driver has Microsoft's software renderer stand in as its "graphics card".
        if !software && adapter.VendorId == 0x1414 {
            return Ok(None);
        }
        let end = adapter.Description.iter().position(|&c| c == 0).unwrap_or(adapter.Description.len());
        let name = String::from_utf16_lossy(&adapter.Description[..end]);

        // SAFETY (all the creating calls below): the descriptions and shaders live through each call.
        let vertex_shader = made(|out| unsafe { device.CreateVertexShader(VERTEX_SHADER, None, Some(out)) })?;
        let pixel_shader = made(|out| unsafe { device.CreatePixelShader(PIXEL_SHADER, None, Some(out)) })?;
        let element = |name, format, offset| D3D11_INPUT_ELEMENT_DESC {
            SemanticName: name,
            SemanticIndex: 0,
            Format: format,
            InputSlot: 0,
            AlignedByteOffset: offset,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        };
        // As egui's `Vertex` is laid out.
        let elements = [
            element(s!("POSITION"), DXGI_FORMAT_R32G32_FLOAT, 0),
            element(s!("TEXCOORD"), DXGI_FORMAT_R32G32_FLOAT, 8),
            element(s!("COLOR"), DXGI_FORMAT_R8G8B8A8_UNORM, 16),
        ];
        let layout = made(|out| unsafe { device.CreateInputLayout(&elements, VERTEX_SHADER, Some(out)) })?;
        let mut blend = D3D11_BLEND_DESC::default();
        blend.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: BOOL(1),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_INV_DEST_ALPHA,
            DestBlendAlpha: D3D11_BLEND_ONE,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let blend = made(|out| unsafe { device.CreateBlendState(&blend, Some(out)) })?;
        let raster = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, ScissorEnable: BOOL(1), DepthClipEnable: BOOL(1), ..Default::default() };
        let raster = made(|out| unsafe { device.CreateRasterizerState(&raster, Some(out)) })?;
        let flat = D3D11_DEPTH_STENCIL_DESC::default();
        let flat = made(|out| unsafe { device.CreateDepthStencilState(&flat, Some(out)) })?;
        let world = DxWorld::new(&device, &context, ctx).inspect_err(|e| crate::crash_note(&format!("Direct3D 11: no 3D world: {e}"))).ok();
        let vertices = Stream::new(&device, D3D11_BIND_VERTEX_BUFFER, 1 << 20)?;
        let indices = Stream::new(&device, D3D11_BIND_INDEX_BUFFER, 1 << 19)?;
        let locals = Stream::new(&device, D3D11_BIND_CONSTANT_BUFFER, 16)?;
        Ok(Some(Painter {
            max_texture_side: if level == D3D_FEATURE_LEVEL_11_0 { 16384 } else { 8192 },
            name,
            device,
            context,
            chain,
            target: None,
            world,
            depth: None,
            flat,
            vertex_shader,
            pixel_shader,
            layout,
            blend,
            raster,
            samplers: HashMap::new(),
            vertices,
            indices,
            locals,
            textures: HashMap::new(),
        }))
    }

    /// The window's picture at this size.
    fn target(&mut self, size: [u32; 2]) -> Made<ID3D11RenderTargetView> {
        if let Some((view, at)) = &self.target
            && *at == size
        {
            return Ok(view.clone());
        }
        // Every hold on the old picture is let go before its size may change.
        self.target = None;
        self.depth = None;
        // SAFETY: nothing refers to the buffers any more (the target above was the only holder).
        let view = unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.chain.ResizeBuffers(0, size[0], size[1], DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            let picture: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            made(|out| self.device.CreateRenderTargetView(&picture, None, Some(out)))?
        };
        self.target = Some((view.clone(), size));
        Ok(view)
    }

    /// The depth that goes with the window's picture.
    fn depth(&mut self, size: [u32; 2]) -> Made<ID3D11DepthStencilView> {
        if let Some(d) = &self.depth {
            return Ok(d.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size[0],
            Height: size[1],
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_D24_UNORM_S8_UINT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        // SAFETY: the description lives through the calls.
        let texture: ID3D11Texture2D = made(|out| unsafe { self.device.CreateTexture2D(&desc, None, Some(out)) })?;
        let view: ID3D11DepthStencilView = made(|out| unsafe { self.device.CreateDepthStencilView(&texture, None, Some(out)) })?;
        self.depth = Some(view.clone());
        Ok(view)
    }

    /// Draws the 3D world of a paint callback (egui's own state must be bound again after it).
    fn draw_world(&mut self, callback: &egui::PaintCallback, info: &egui::PaintCallbackInfo, target: &ID3D11RenderTargetView, fresh: bool) -> Made<()> {
        let depth = self.depth(info.screen_size_px)?;
        // SAFETY: the target and depth are held here through the drawing.
        unsafe {
            self.context.OMSetRenderTargets(Some(&[Some(target.clone())]), &depth);
            if fresh {
                self.context.ClearDepthStencilView(&depth, D3D11_CLEAR_DEPTH.0, 1.0, 0);
            }
        }
        self.world.as_mut().map_or(Ok(()), |w| w.draw(callback, info))
    }

    fn sampler(&mut self, options: egui::TextureOptions) -> Made<ID3D11SamplerState> {
        if let Some(s) = self.samplers.get(&options) {
            return Ok(s.clone());
        }
        let near = |f: TextureFilter| f == TextureFilter::Nearest;
        let wrap = match options.wrap_mode {
            TextureWrapMode::ClampToEdge => D3D11_TEXTURE_ADDRESS_CLAMP,
            TextureWrapMode::Repeat => D3D11_TEXTURE_ADDRESS_WRAP,
            TextureWrapMode::MirroredRepeat => D3D11_TEXTURE_ADDRESS_MIRROR,
        };
        let desc = D3D11_SAMPLER_DESC {
            Filter: match (near(options.minification), near(options.magnification)) {
                (true, true) => D3D11_FILTER_MIN_MAG_MIP_POINT,
                (true, false) => D3D11_FILTER_MIN_POINT_MAG_LINEAR_MIP_POINT,
                (false, true) => D3D11_FILTER_MIN_LINEAR_MAG_MIP_POINT,
                (false, false) => D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
            },
            AddressU: wrap,
            AddressV: wrap,
            AddressW: wrap,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        // SAFETY: the description lives through the call.
        let made = made(|out| unsafe { self.device.CreateSamplerState(&desc, Some(out)) })?;
        self.samplers.insert(options, made.clone());
        Ok(made)
    }

    /// A new texture, or a changed part of one.
    fn set_texture(&mut self, id: TextureId, delta: &egui::epaint::ImageDelta) -> Made<()> {
        let [w, h] = delta.image.size();
        if w == 0 || h == 0 {
            return Ok(());
        }
        let own;
        let pixels: &[egui::Color32] = match &delta.image {
            egui::ImageData::Color(image) => &image.pixels,
            egui::ImageData::Font(image) => {
                own = image.srgba_pixels(None).collect::<Vec<_>>();
                &own
            }
        };
        let data = bytemuck::cast_slice::<egui::Color32, u8>(pixels);
        let row = w as u32 * 4;
        if let Some([x, y]) = delta.pos {
            if let Some(t) = self.textures.get(&id) {
                let part = D3D11_BOX { left: x as u32, top: y as u32, front: 0, right: (x + w) as u32, bottom: (y + h) as u32, back: 1 };
                // SAFETY: the data holds `h` rows of `row` bytes, the size of the part.
                unsafe { self.context.UpdateSubresource(&t.texture, 0, Some(&part), data.as_ptr().cast(), row, 0) };
            }
            return Ok(());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: h as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let start = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr().cast(), SysMemPitch: row, SysMemSlicePitch: 0 };
        // SAFETY: the description and the pixels (`h` rows of `row` bytes) live through the calls.
        let texture = made(|out| unsafe { self.device.CreateTexture2D(&desc, Some(&start), Some(out)) })?;
        let view = made(|out| unsafe { self.device.CreateShaderResourceView(&texture, None, Some(out)) })?;
        self.textures.insert(id, Texture { texture, view, options: delta.options });
        Ok(())
    }

    /// Draws a frame and shows it. With `picture`, also gives back what was drawn.
    fn paint(&mut self, size: [u32; 2], pixels_per_point: f32, background: [f32; 4], shapes: &[egui::ClippedPrimitive], textures: &egui::TexturesDelta, picture: bool) -> Made<Option<egui::ColorImage>> {
        for (id, delta) in &textures.set {
            // (One texture the card refuses is a missing picture, not the end of the app.)
            if let Err(e) = self.set_texture(*id, delta) {
                eprintln!("Direct3D 11: a texture could not be made: {e}");
                crate::crash_note(&format!("Direct3D 11: a texture could not be made: {e}"));
            }
        }
        let target = self.target(size)?;

        // All the triangles in one buffer, a run of it for each shape.
        let mut corners: Vec<egui::epaint::Vertex> = Vec::new();
        let mut order: Vec<u32> = Vec::new();
        let mut runs = Vec::new();
        for shape in shapes {
            let mesh = match &shape.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh,
                egui::epaint::Primitive::Callback(world) => {
                    let info = egui::PaintCallbackInfo { viewport: world.rect, clip_rect: shape.clip_rect, pixels_per_point, screen_size_px: size };
                    runs.push(Run::World(world, info));
                    continue;
                }
            };
            let Some(options) = self.textures.get(&mesh.texture_id).map(|t| t.options) else { continue };
            let px = |v: f32, most: u32| (v * pixels_per_point).round().clamp(0.0, most as f32) as i32;
            let clip = RECT {
                left: px(shape.clip_rect.min.x, size[0]),
                top: px(shape.clip_rect.min.y, size[1]),
                right: px(shape.clip_rect.max.x, size[0]),
                bottom: px(shape.clip_rect.max.y, size[1]),
            };
            if clip.right <= clip.left || clip.bottom <= clip.top || mesh.indices.is_empty() {
                continue;
            }
            runs.push(Run::Triangles { clip, texture: mesh.texture_id, sampler: self.sampler(options)?, count: mesh.indices.len() as u32, first: order.len() as u32, base: corners.len() as i32 });
            corners.extend_from_slice(&mesh.vertices);
            order.extend_from_slice(&mesh.indices);
        }
        let points = [size[0] as f32 / pixels_per_point, size[1] as f32 / pixels_per_point, 0.0, 0.0];
        self.locals.write(&self.device, &self.context, bytemuck::cast_slice(&points))?;
        self.vertices.write(&self.device, &self.context, bytemuck::cast_slice(&corners))?;
        self.indices.write(&self.device, &self.context, bytemuck::cast_slice(&order))?;

        // SAFETY: the target is held by `self` until the frame is shown.
        unsafe { self.context.ClearRenderTargetView(&target, &background) };
        self.bind(&target, size);
        let mut bound = None;
        let mut fresh = true;
        for run in &runs {
            match run {
                Run::Triangles { clip, texture, sampler, count, first, base } => {
                    // SAFETY: the run lies inside the buffers written above; what is bound is held by `self` or `runs`.
                    unsafe {
                        if bound != Some(*texture) {
                            self.context.PSSetShaderResources(0, Some(&[self.textures.get(texture).map(|t| t.view.clone())]));
                            self.context.PSSetSamplers(0, Some(&[Some(sampler.clone())]));
                            bound = Some(*texture);
                        }
                        self.context.RSSetScissorRects(Some(&[*clip]));
                        self.context.DrawIndexed(*count, *first, *base);
                    }
                }
                Run::World(callback, info) => {
                    // (A frame of it the card refuses is told of, not the end of the app.)
                    if let Err(e) = self.draw_world(callback, info, &target, fresh) {
                        eprintln!("Direct3D 11: the world was not all drawn: {e}");
                        crate::crash_note(&format!("Direct3D 11: the world was not all drawn: {e}"));
                    }
                    fresh = false;
                    self.bind(&target, size);
                    bound = None;
                }
            }
        }
        let shot = if picture { Some(self.picture(size)?) } else { None };
        // SAFETY: the swap chain is ours and not in use elsewhere.
        unsafe { self.chain.Present(1, DXGI_PRESENT(0)).ok()? };
        for id in &textures.free {
            self.textures.remove(id);
        }
        #[cfg(debug_assertions)]
        self.told();
        Ok(shot)
    }

    /// Prints what Windows' check of the calls found (with MCTK_DEV_DX10; without it there is no such check).
    #[cfg(debug_assertions)]
    fn told(&self) {
        let Ok(queue) = self.device.cast::<ID3D11InfoQueue>() else { return };
        // SAFETY: each message is read into room of the size the queue asked for, aligned as the message is.
        unsafe {
            for i in 0..queue.GetNumStoredMessages() {
                let mut size = 0usize;
                let _ = queue.GetMessage(i, None, &mut size);
                let mut room = vec![0u64; size.div_ceil(8)];
                let message = room.as_mut_ptr().cast::<D3D11_MESSAGE>();
                if size > 0 && queue.GetMessage(i, Some(message), &mut size).is_ok() {
                    let m = &*message;
                    let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength);
                    eprintln!("Direct3D 11 check, severity {}: {}", m.Severity.0, String::from_utf8_lossy(text).trim_end_matches('\0'));
                }
            }
            queue.ClearStoredMessages();
        }
    }

    /// Binds what egui's triangles are drawn with.
    fn bind(&self, target: &ID3D11RenderTargetView, size: [u32; 2]) {
        let c = &self.context;
        let stride = size_of::<egui::epaint::Vertex>() as u32;
        // SAFETY: everything bound here is held by `self` until the frame is shown.
        unsafe {
            c.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            c.OMSetDepthStencilState(&self.flat, 0);
            c.OMSetBlendState(&self.blend, None, u32::MAX);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: size[0] as f32, Height: size[1] as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.RSSetState(&self.raster);
            c.IASetInputLayout(&self.layout);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.IASetVertexBuffers(0, 1, Some(&Some(self.vertices.buffer.clone())), Some(&stride), Some(&0));
            c.IASetIndexBuffer(&self.indices.buffer, DXGI_FORMAT_R32_UINT, 0);
            c.VSSetShader(&self.vertex_shader, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.locals.buffer.clone())]));
            c.PSSetShader(&self.pixel_shader, None);
        }
    }

    /// The frame as drawn, read back (before it is shown, which gives it away).
    fn picture(&self, size: [u32; 2]) -> Made<egui::ColorImage> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size[0],
            Height: size[1],
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let row = size[0] as usize * 4;
        let mut rgba = Vec::with_capacity(row * size[1] as usize);
        // SAFETY: the copy has the picture's size and format; the rows read are inside it while it is mapped.
        unsafe {
            let from: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let copy: ID3D11Texture2D = made(|out| self.device.CreateTexture2D(&desc, None, Some(out)))?;
            self.context.CopyResource(&copy, &from);
            let mut place = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut place))?;
            for y in 0..size[1] as usize {
                rgba.extend_from_slice(std::slice::from_raw_parts(place.pData.cast::<u8>().add(y * place.RowPitch as usize), row));
            }
            self.context.Unmap(&copy, 0);
        }
        Ok(egui::ColorImage::from_rgba_premultiplied([size[0] as usize, size[1] as usize], &rgba))
    }
}

// ---------------------------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------------------------

enum Event {
    /// egui wants a frame at this time (asked for during this pass).
    Repaint { when: Instant, pass: u64 },
    AccessKit(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for Event {
    fn from(e: accesskit_winit::Event) -> Self {
        Event::AccessKit(e)
    }
}

struct Running {
    app: App,
    ctx: egui::Context,
    frame: eframe::Frame,
    input: egui_winit::State,
    painter: Painter,
    window: Window,
    info: ViewportInfo,
    shown: bool,
}

struct Host {
    viewport: egui::ViewportBuilder,
    software: bool,
    proxy: EventLoopProxy<Event>,
    running: Option<Running>,
    /// When the next frame is due.
    next: Option<Instant>,
    failed: Option<String>,
}

/// Runs the app in a window drawn with Direct3D 11 until it is closed. An error means it could not
/// start (or the graphics card was lost: then what is not saved has been asked about).
pub fn run(viewport: egui::ViewportBuilder, software: bool) -> Result<(), String> {
    let events = EventLoop::<Event>::with_user_event().build().map_err(|e| e.to_string())?;
    let mut host = Host { viewport, software, proxy: events.create_proxy(), running: None, next: None, failed: None };
    events.run_app(&mut host).map_err(|e| e.to_string())?;
    if let (Some(_), Some(running)) = (&host.failed, &mut host.running) {
        running.app.rescue();
    }
    host.failed.map_or(Ok(()), Err)
}

impl Host {
    fn start(&mut self, events: &ActiveEventLoop) -> Result<Running, String> {
        let ctx = egui::Context::default();
        // (As eframe sets it up.)
        ctx.options_mut(|o| o.max_passes = 2.try_into().expect("not zero"));
        // Hidden until it has something to show.
        let window = egui_winit::create_window(&ctx, events, &self.viewport.clone().with_visible(false)).map_err(|e| e.to_string())?;
        let painter = Painter::new(&window, &ctx, self.software)?;
        eprintln!("drawing with Direct3D 11: {}", painter.name);
        let proxy = self.proxy.clone();
        ctx.set_request_repaint_callback(move |r| {
            let _ = proxy.send_event(Event::Repaint { when: Instant::now() + r.delay, pass: r.current_cumulative_pass_nr });
        });
        let mut input = egui_winit::State::new(ctx.clone(), ViewportId::ROOT, events, Some(window.scale_factor() as f32), events.system_theme(), Some(painter.max_texture_side));
        input.init_accesskit(&window, self.proxy.clone());
        // The app is given eframe's own types; outside its window loop these are the only way to make them
        // (eframe's version is pinned in Cargo.toml).
        let app = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &ctx, &window, true);
        crate::round_corners(&window);
        crate::pace::start(&window, false, true);
        Ok(Running { app, ctx, frame: eframe::Frame::_new_kittest(), input, painter, window, info, shown: false })
    }

    /// Draws a frame, ending the app when it asked to close (or the card was lost).
    fn draw(&mut self, events: &ActiveEventLoop) {
        let Some(running) = &mut self.running else { return };
        let drawn = running.draw();
        #[cfg(debug_assertions)]
        let drawn = if crate::gpu_world::lost() { Err("MCTK_DEV_LOST".into()) } else { drawn };
        match drawn {
            Ok(false) => {}
            Ok(true) => events.exit(),
            Err(e) => {
                self.failed = Some(e);
                events.exit();
            }
        }
        self.wait(events);
    }

    /// Asks for the next frame when it is due, else sleeps until it is.
    fn wait(&mut self, events: &ActiveEventLoop) {
        match self.next {
            Some(when) if when <= Instant::now() => {
                self.next = None;
                if let Some(r) = &self.running {
                    r.window.request_redraw();
                }
                events.set_control_flow(ControlFlow::Wait);
            }
            Some(when) => events.set_control_flow(ControlFlow::WaitUntil(when)),
            None => events.set_control_flow(ControlFlow::Wait),
        }
    }

    fn soon(&mut self, when: Instant) {
        self.next = Some(self.next.map_or(when, |n| n.min(when)));
    }
}

impl Running {
    /// One frame; `true` when the app is to close.
    fn draw(&mut self) -> Result<bool, String> {
        egui_winit::update_viewport_info(&mut self.info, &self.ctx, &self.window, false);
        let mut raw = self.input.take_egui_input(&self.window);
        raw.viewports = std::iter::once((ViewportId::ROOT, self.info.clone())).collect();
        let closing = raw.viewport().close_requested();
        let (app, frame) = (&mut self.app, &mut self.frame);
        app.raw_input_hook(&self.ctx, &mut raw);
        let mut out = self.ctx.run(raw, |ctx| app.update(ctx, frame));
        self.info.events.clear();
        let commands = out.viewport_output.remove(&ViewportId::ROOT).map(|v| v.commands).unwrap_or_default();
        let close = closing && !commands.contains(&ViewportCommand::CancelClose);

        self.input.handle_platform_output(&self.window, out.platform_output);
        let mut asked = Default::default();
        egui_winit::process_viewport_commands(&self.ctx, &mut self.info, commands, &self.window, &mut asked);
        let mut shots = Vec::new();
        for action in asked {
            match action {
                egui_winit::ActionRequested::Screenshot(data) => shots.push(data),
                egui_winit::ActionRequested::Cut => self.input.egui_input_mut().events.push(egui::Event::Cut),
                egui_winit::ActionRequested::Copy => self.input.egui_input_mut().events.push(egui::Event::Copy),
                egui_winit::ActionRequested::Paste => {
                    if let Some(text) = self.input.clipboard_text().filter(|t| !t.is_empty()) {
                        self.input.egui_input_mut().events.push(egui::Event::Paste(text.replace("\r\n", "\n")));
                    }
                }
            }
        }

        // (Minimized too, when nothing is painted.)
        if let Some(world) = &mut self.painter.world {
            world.tidy();
        }
        let shapes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let size = self.window.inner_size();
        if size.width > 0 && size.height > 0 {
            let background = self.app.clear_color(&self.ctx.style().visuals);
            let picture = self
                .painter
                .paint([size.width, size.height], out.pixels_per_point, background, &shapes, &out.textures_delta, !shots.is_empty())
                .map_err(|e| format!("Direct3D 11 stopped: {e}"))?;
            if let Some(image) = picture.map(Arc::new) {
                for user_data in shots {
                    self.input.egui_input_mut().events.push(egui::Event::Screenshot { viewport_id: ViewportId::ROOT, user_data, image: image.clone() });
                }
                self.ctx.request_repaint();
            }
        } else {
            // Minimized: there is no picture, but textures are told of once only.
            for (id, delta) in &out.textures_delta.set {
                self.painter.set_texture(*id, delta).map_err(|e| format!("Direct3D 11 stopped: {e}"))?;
            }
            for id in &out.textures_delta.free {
                self.painter.textures.remove(id);
            }
            // (Nothing waits for the screen then, so a busy app would run flat out.)
            std::thread::sleep(Duration::from_millis(10));
        }
        if !std::mem::replace(&mut self.shown, true) {
            self.window.set_visible(true);
        }
        Ok(close)
    }
}

impl ApplicationHandler<Event> for Host {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        match self.start(events) {
            Ok(r) => {
                self.running = Some(r);
                // The first frame is drawn here: a hidden window is sent no redraws.
                self.draw(events);
            }
            Err(e) => {
                self.failed = Some(e);
                events.exit();
            }
        }
    }

    fn new_events(&mut self, events: &ActiveEventLoop, _: StartCause) {
        self.wait(events);
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: Event) {
        let Some(r) = &mut self.running else { return };
        match event {
            Event::Repaint { when, pass } => {
                // (One asked for before a frame that has since been drawn is out of date.)
                let now = r.ctx.cumulative_pass_nr_for(ViewportId::ROOT);
                if now == pass || now == pass + 1 {
                    self.soon(when);
                }
            }
            Event::AccessKit(e) => match e.window_event {
                accesskit_winit::WindowEvent::InitialTreeRequested => {
                    r.ctx.enable_accesskit();
                    self.soon(Instant::now());
                }
                accesskit_winit::WindowEvent::ActionRequested(request) => {
                    r.input.on_accesskit_action_request(request);
                    self.soon(Instant::now());
                }
                accesskit_winit::WindowEvent::AccessibilityDeactivated => r.ctx.disable_accesskit(),
            },
        }
        self.wait(events);
    }

    fn device_event(&mut self, events: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        // The mouse's own movement, for looking around with it held.
        if let (DeviceEvent::MouseMotion { delta }, Some(r)) = (event, &mut self.running)
            && r.window.has_focus()
        {
            r.input.on_mouse_motion(delta);
            self.soon(Instant::now());
            self.wait(events);
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(r) = &mut self.running else { return };
        if let WindowEvent::RedrawRequested = event {
            self.draw(events);
            return;
        }
        if let WindowEvent::CloseRequested = event {
            r.info.events.push(ViewportEvent::Close);
            // (Two frames: one to see it, one to act on it.)
            r.ctx.request_repaint();
        }
        let response = r.input.on_window_event(&r.window, &event);
        match event {
            // A window being resized is drawn at once, or it shows its old picture stretched.
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => self.draw(events),
            _ => {
                if response.repaint {
                    self.soon(Instant::now());
                }
                self.wait(events);
            }
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(r) = &mut self.running {
            r.app.on_exit(None);
        }
    }
}
