//! The GPU world drawn with Direct3D 11: the same meshes, pictures and shaders as `gpu_world` draws with wgpu, for
//! the window `crate::dx11` makes.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{BOOL, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_LINELIST, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use super::*;
use crate::dx11::{Made, made};

/// Compiled from `assets/dx11/world.hlsl` (the commands are in it).
const VERTEX_SHADER: &[u8] = include_bytes!("../assets/dx11/world_vs.cso");

static IN_USE: AtomicBool = AtomicBool::new(false);

/// Whether the window is drawn with Direct3D 11 (and so the world).
pub fn in_use() -> bool {
    IN_USE.load(Ordering::Relaxed)
}

/// How a mesh is drawn: its shader, and how it meets what is there.
struct Look {
    shader: ID3D11PixelShader,
    raster: ID3D11RasterizerState,
    depth: ID3D11DepthStencilState,
    blend: ID3D11BlendState,
}

struct Looks {
    solid: Look,
    water: Look,
    lod: Look,
    lod_water: Look,
    ghost: Look,
    line: Look,
    line_mark: Look,
    line_invert: Look,
}

pub struct DxWorld {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    held: Held,
    /// The pages of meshes (None: let go of, or the card had no memory for it and what is in it is not drawn).
    pages: Vec<Option<ID3D11Buffer>>,
    quads: ID3D11Buffer,
    quads_room: u32,
    ghost: Vec<(ID3D11Buffer, u32)>,
    lines: Option<(ID3D11Buffer, u32)>,
    inverted: Option<(ID3D11Buffer, u32)>,
    looks: Looks,
    vertex_shader: ID3D11VertexShader,
    layout: ID3D11InputLayout,
    uniform: ID3D11Buffer,
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    sampler: ID3D11SamplerState,
    /// What the card refused this frame (out of memory): told of, not the end of the app.
    refused: Option<windows::core::Error>,
}

/// A buffer the GPU reads, with its first contents (or room for `size` bytes).
fn buffer(device: &ID3D11Device, kind: D3D11_BIND_FLAG, size: usize, data: Option<&[u8]>) -> Made<ID3D11Buffer> {
    assert!(data.is_none_or(|d| d.len() >= size));
    let desc = D3D11_BUFFER_DESC { ByteWidth: size as u32, Usage: D3D11_USAGE_DEFAULT, BindFlags: kind.0 as u32, ..Default::default() };
    let start = data.map(|d| D3D11_SUBRESOURCE_DATA { pSysMem: d.as_ptr().cast(), SysMemPitch: 0, SysMemSlicePitch: 0 });
    // SAFETY: the description and the data (at least `size` bytes) live through the call.
    made(|out| unsafe { device.CreateBuffer(&desc, start.as_ref().map(std::ptr::from_ref), Some(out)) })
}

fn corner_buffer(device: &ID3D11Device, corners: &[Vert]) -> Made<ID3D11Buffer> {
    let data = bytemuck::cast_slice(corners);
    buffer(device, D3D11_BIND_VERTEX_BUFFER, data.len(), Some(data))
}

impl Looks {
    // SAFETY (every creating call): the descriptions and shaders live through each call.
    fn new(device: &ID3D11Device) -> Made<Self> {
        let raster = |cull| {
            let desc = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: cull, ScissorEnable: BOOL(1), DepthClipEnable: BOOL(1), ..Default::default() };
            made(|out| unsafe { device.CreateRasterizerState(&desc, Some(out)) })
        };
        let depth = |write: bool, compare| {
            let desc = D3D11_DEPTH_STENCIL_DESC {
                DepthEnable: BOOL(1),
                DepthWriteMask: if write { D3D11_DEPTH_WRITE_MASK_ALL } else { D3D11_DEPTH_WRITE_MASK_ZERO },
                DepthFunc: compare,
                ..Default::default()
            };
            made(|out| unsafe { device.CreateDepthStencilState(&desc, Some(out)) })
        };
        // How the drawn color and what is there are added up, and whether color is written at all.
        let blend = |how: Option<(D3D11_BLEND, D3D11_BLEND)>, colors: bool| {
            let (from, to) = how.unwrap_or((D3D11_BLEND_ONE, D3D11_BLEND_ZERO));
            let mut desc = D3D11_BLEND_DESC::default();
            desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: BOOL(how.is_some().into()),
                SrcBlend: from,
                DestBlend: to,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: if colors { D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8 } else { 0 },
            };
            made(|out| unsafe { device.CreateBlendState(&desc, Some(out)) })
        };
        let shader = |code: &[u8]| made(|out| unsafe { device.CreatePixelShader(code, None, Some(out)) });

        // (What each is for, and why, is told where wgpu's pipelines are made: `Res::new`.)
        let (back, both) = (raster(D3D11_CULL_BACK)?, raster(D3D11_CULL_NONE)?);
        let (opaque, over) = (blend(None, true)?, blend(Some((D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA)), true)?);
        let (keep, behind) = (depth(true, D3D11_COMPARISON_LESS)?, depth(false, D3D11_COMPARISON_LESS)?);
        let line = shader(include_bytes!("../assets/dx11/world_line.cso"))?;
        let solid = |code: &[u8]| Made::Ok(Look { shader: shader(code)?, raster: back.clone(), depth: keep.clone(), blend: opaque.clone() });
        let clear = |code: &[u8]| Made::Ok(Look { shader: shader(code)?, raster: both.clone(), depth: behind.clone(), blend: over.clone() });
        Ok(Looks {
            solid: solid(include_bytes!("../assets/dx11/world_solid.cso"))?,
            lod: solid(include_bytes!("../assets/dx11/world_lod.cso"))?,
            water: clear(include_bytes!("../assets/dx11/world_water.cso"))?,
            lod_water: clear(include_bytes!("../assets/dx11/world_lod_water.cso"))?,
            ghost: clear(include_bytes!("../assets/dx11/world_ghost.cso"))?,
            line: Look { shader: line.clone(), raster: both.clone(), depth: depth(false, D3D11_COMPARISON_LESS_EQUAL)?, blend: over.clone() },
            line_mark: Look { shader: line.clone(), raster: both.clone(), depth: depth(true, D3D11_COMPARISON_LESS_EQUAL)?, blend: blend(None, false)? },
            line_invert: Look { shader: line, raster: both.clone(), depth: depth(false, D3D11_COMPARISON_EQUAL)?, blend: blend(Some((D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_ZERO)), true)? },
        })
    }
}

impl DxWorld {
    /// Sets the world's drawing up, and tells the app it is there.
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, ctx: &egui::Context) -> Made<Self> {
        let element = |name, index, format, offset: usize| D3D11_INPUT_ELEMENT_DESC {
            SemanticName: name,
            SemanticIndex: index,
            Format: format,
            InputSlot: 0,
            AlignedByteOffset: offset as u32,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        };
        let elements = [
            element(s!("POSITION"), 0, DXGI_FORMAT_R32G32B32_FLOAT, std::mem::offset_of!(Vert, pos)),
            element(s!("TEXCOORD"), 0, DXGI_FORMAT_R16G16_UNORM, std::mem::offset_of!(Vert, uv)),
            element(s!("COLOR"), 0, DXGI_FORMAT_R8G8B8A8_UNORM, std::mem::offset_of!(Vert, color)),
            element(s!("COLOR"), 1, DXGI_FORMAT_R8G8B8A8_UNORM, std::mem::offset_of!(Vert, light)),
        ];
        let size = crate::street_view::SIZE as u32;
        let pictures = D3D11_TEXTURE2D_DESC {
            Width: size,
            Height: size,
            MipLevels: MIPS,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let sampler = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_POINT_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let quads_room = PAGE_VERTS / 4;
        let quads = quad_indices(quads_room);
        // SAFETY (the creating calls): the descriptions and shaders live through each call.
        let texture: ID3D11Texture2D = made(|out| unsafe { device.CreateTexture2D(&pictures, None, Some(out)) })?;
        let world = DxWorld {
            held: Held::default(),
            pages: Vec::new(),
            quads: buffer(device, D3D11_BIND_INDEX_BUFFER, quads.len() * 4, Some(bytemuck::cast_slice(&quads)))?,
            quads_room,
            ghost: Vec::new(),
            lines: None,
            inverted: None,
            looks: Looks::new(device)?,
            vertex_shader: made(|out| unsafe { device.CreateVertexShader(VERTEX_SHADER, None, Some(out)) })?,
            layout: made(|out| unsafe { device.CreateInputLayout(&elements, VERTEX_SHADER, Some(out)) })?,
            uniform: buffer(device, D3D11_BIND_CONSTANT_BUFFER, std::mem::size_of::<Uniform>(), None)?,
            view: made(|out| unsafe { device.CreateShaderResourceView(&texture, None, Some(out)) })?,
            texture,
            sampler: made(|out| unsafe { device.CreateSamplerState(&sampler, Some(out)) })?,
            refused: None,
            device: device.clone(),
            context: context.clone(),
        };
        IN_USE.store(true, Ordering::Relaxed);
        set_ready(ctx);
        Ok(world)
    }

    /// Before each frame: a closed world's meshes go from the graphics card.
    pub fn tidy(&mut self) {
        self.let_go_closed();
    }

    /// Draws a world's paint callback into the target that is bound (with its depth). What else was bound is
    /// changed. A callback that is not a world's is passed over.
    pub fn draw(&mut self, callback: &egui::PaintCallback, info: &egui::PaintCallbackInfo) -> Made<()> {
        let Some(paint) = callback.callback.downcast_ref::<Paint>() else { return Ok(()) };
        let draws = paint.take_on(self);
        let refused = self.refused.take();
        let began = std::time::Instant::now();
        let at = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        let uniform = paint.uniform();
        let mut lod_indices = 0u64;
        let c = &self.context;
        // SAFETY: all that is bound is held by `self` past the drawing; the meshes drawn lie inside their pages, and
        // the uniform's data is as long as its buffer.
        unsafe {
            c.UpdateSubresource(&self.uniform, 0, None, std::ptr::from_ref(&uniform).cast(), 0, 0);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: at.left_px as f32, TopLeftY: at.top_px as f32, Width: at.width_px as f32, Height: at.height_px as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.RSSetScissorRects(Some(&[RECT { left: clip.left_px, top: clip.top_px, right: clip.left_px + clip.width_px, bottom: clip.top_px + clip.height_px }]));
            c.IASetInputLayout(&self.layout);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.IASetIndexBuffer(&self.quads, DXGI_FORMAT_R32_UINT, 0);
            c.VSSetShader(&self.vertex_shader, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.uniform.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.uniform.clone())]));
            c.PSSetShaderResources(0, Some(&[Some(self.view.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

            let mut page = usize::MAX;
            let mut mesh = |to: usize, count: u32, base: u32| {
                let Some(corners) = self.pages.get(to).and_then(Option::as_ref) else { return };
                if page != to {
                    page = to;
                    self.corners(corners);
                }
                c.DrawIndexed(count, 0, base as i32);
            };
            // (In wgpu's order, see `Paint::paint`.)
            self.look(&self.looks.solid);
            for &(pg, first, count) in &draws.solid_runs {
                for &[n, _, _, base, _] in &draws.args[first as usize..(first + count) as usize] {
                    mesh(pg, n, base);
                }
            }
            self.look(&self.looks.lod);
            for g in paint.lods_in_view(&self.held).filter(|g| g.solid > 0) {
                lod_indices += u64::from(g.solid);
                mesh(g.page, g.solid, g.vbase);
            }
            self.look(&self.looks.lod_water);
            for g in paint.lods_in_view(&self.held).filter(|g| g.water > 0) {
                lod_indices += u64::from(g.water);
                mesh(g.page, g.water, g.water_base());
            }
            self.look(&self.looks.water);
            for &(pg, first, count) in &draws.water_runs {
                for &[n, _, _, base, _] in &draws.args[first as usize..(first + count) as usize] {
                    mesh(pg, n, base);
                }
            }
            if !self.ghost.is_empty() {
                self.look(&self.looks.ghost);
                for (corners, count) in &self.ghost {
                    self.corners(corners);
                    c.DrawIndexed(*count, 0, 0);
                }
            }
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_LINELIST);
            if let Some((corners, count)) = &self.lines {
                self.look(&self.looks.line);
                self.corners(corners);
                c.Draw(*count, 0);
            }
            if let Some((corners, count)) = &self.inverted {
                self.corners(corners);
                self.look(&self.looks.line_mark);
                c.Draw(*count, 0);
                self.look(&self.looks.line_invert);
                c.Draw(*count, 0);
            }
        }
        STATS.lod_indices.store(lod_indices, Ordering::Relaxed);
        STATS.paint_us.store(began.elapsed().as_micros() as u32, Ordering::Relaxed);
        refused.map_or(Ok(()), Err)
    }

    fn look(&self, look: &Look) {
        // SAFETY: the states are held by `self`.
        unsafe {
            self.context.RSSetState(&look.raster);
            self.context.OMSetDepthStencilState(&look.depth, 0);
            self.context.OMSetBlendState(&look.blend, None, u32::MAX);
            self.context.PSSetShader(&look.shader, None);
        }
    }

    fn corners(&self, from: &ID3D11Buffer) {
        // SAFETY: the buffer is held by `self`; the pointers are to locals read during the call.
        unsafe { self.context.IASetVertexBuffers(0, 1, Some(&Some(from.clone())), Some(&(VERT_SIZE as u32)), Some(&0)) };
    }

    /// What was made, or None with the refusal kept.
    fn or_refused<T>(&mut self, made: Made<T>) -> Option<T> {
        made.map_err(|e| self.refused = Some(e)).ok()
    }
}

impl Gpu for DxWorld {
    fn held(&mut self) -> &mut Held {
        &mut self.held
    }

    fn new_page(&mut self, page: usize, corners: u32) {
        let made = buffer(&self.device, D3D11_BIND_VERTEX_BUFFER, corners as usize * VERT_SIZE as usize, None);
        let made = self.or_refused(made);
        put_at(&mut self.pages, page, made);
    }

    fn drop_page(&mut self, page: usize) {
        self.pages[page] = None;
    }

    fn write_page(&mut self, page: usize, at: u32, corners: &[Vert]) {
        let data: &[u8] = bytemuck::cast_slice(corners);
        let (Some(Some(b)), false) = (self.pages.get(page), data.is_empty()) else { return };
        let left = at * VERT_SIZE as u32;
        let part = D3D11_BOX { left, top: 0, front: 0, right: left + data.len() as u32, bottom: 1, back: 1 };
        // SAFETY: the data is as long as the part, which lies inside the page (its room was handed out by `place`).
        unsafe { self.context.UpdateSubresource(b, 0, Some(&part), data.as_ptr().cast(), 0, 0) };
    }

    fn index_room(&mut self, corners: usize) {
        let faces = (corners / 4) as u32;
        if faces > self.quads_room {
            let room = faces.next_power_of_two();
            let quads = quad_indices(room);
            let made = buffer(&self.device, D3D11_BIND_INDEX_BUFFER, quads.len() * 4, Some(bytemuck::cast_slice(&quads)));
            if let Some(b) = self.or_refused(made) {
                self.quads = b;
                self.quads_room = room;
            }
        }
    }

    fn write_level(&mut self, mip: u32, x: usize, y: usize, w: usize, h: usize, px: &[u8]) {
        assert!(px.len() >= w * h * 4);
        let part = D3D11_BOX { left: x as u32, top: y as u32, front: 0, right: (x + w) as u32, bottom: (y + h) as u32, back: 1 };
        // SAFETY: the pixels are `h` rows of `w` of four bytes, the size of the part.
        unsafe { self.context.UpdateSubresource(&self.texture, mip, Some(&part), px.as_ptr().cast(), w as u32 * 4, 0) };
    }

    fn set_ghost(&mut self, meshes: Vec<(Key, MeshData)>) {
        self.ghost.clear();
        for (_, m) in meshes {
            let made = corner_buffer(&self.device, &m.water);
            if let Some(b) = self.or_refused(made) {
                self.ghost.push((b, index_count(m.water.len())));
            }
        }
    }

    fn set_lines(&mut self, inverted: bool, corners: &[Vert]) {
        let made = if corners.is_empty() {
            None
        } else {
            let b = corner_buffer(&self.device, corners);
            self.or_refused(b).map(|b| (b, corners.len() as u32))
        };
        if inverted {
            self.inverted = made;
        } else {
            self.lines = made;
        }
    }
}
