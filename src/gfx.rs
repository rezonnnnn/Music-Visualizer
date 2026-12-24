//! Drawing: one pixel shader on a transparent swap chain that the Windows compositor blends on the GPU.

use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result};

use crate::analysis::MAX_COLS;

/// Must match the cbuffer in shader.hlsl.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Constants {
    pub bars: Bars,
    /// Red, green, blue, master opacity.
    pub accent: [f32; 4],
    /// Left edge of the first column, column pitch, bar radius, foot of the bars.
    pub grid: [f32; 4],
    /// Columns, how far the row has opened.
    pub state: [f32; 4],
}

/// Height in pixels and brightness at the top, per column.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq)]
pub struct Bars(pub [[f32; 2]; MAX_COLS]);
impl Default for Bars {
    fn default() -> Self {
        Self([[0.0; 2]; MAX_COLS])
    }
}

pub struct Gfx {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    target: Option<ID3D11RenderTargetView>,
    constants: ID3D11Buffer,
    size: (u32, u32),
    shown: Option<Constants>,
    // the compositor shows the swap chain for as long as these are alive
    _composition: (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual),
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe { self.context.ClearState() };
    }
}

impl Gfx {
    pub fn new(hwnd: HWND, size: (u32, u32)) -> Result<Self> {
        unsafe {
            let (device, context) =
                create_device(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| create_device(D3D_DRIVER_TYPE_WARP))?;
            let dxgi: IDXGIDevice1 = device.cast()?;
            // not 1: every present would then wait for the last one to clear, at twice the CPU time of the whole app
            dxgi.SetMaximumFrameLatency(2)?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let swap_chain = factory.CreateSwapChainForComposition(
                &device,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: size.0,
                    Height: size.1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 3,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                },
                None,
            )?;

            let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = composition.CreateTargetForHwnd(hwnd, true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&swap_chain)?;
            target.SetRoot(&visual)?;
            composition.Commit()?;

            let (mut vs, mut ps, mut constants, mut rasterizer) = (None, None, None, None);
            device.CreateVertexShader(include_bytes!(concat!(env!("OUT_DIR"), "/vs.bin")), None, Some(&mut vs))?;
            device.CreatePixelShader(include_bytes!(concat!(env!("OUT_DIR"), "/ps.bin")), None, Some(&mut ps))?;
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Constants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&desc, None, Some(&mut constants))?;
            let desc =
                D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, ..Default::default() };
            device.CreateRasterizerState(&desc, Some(&mut rasterizer))?;
            context.RSSetState(rasterizer.as_ref());
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(vs.as_ref(), None);
            context.PSSetShader(ps.as_ref(), None);
            context.PSSetConstantBuffers(0, Some(std::slice::from_ref(&constants)));

            let mut gfx = Self {
                device,
                context,
                swap_chain,
                target: None,
                constants: constants.expect("CreateBuffer succeeded"),
                size,
                shown: None,
                _composition: (composition, target, visual),
            };
            gfx.make_target()?;
            Ok(gfx)
        }
    }

    fn make_target(&mut self) -> Result<()> {
        unsafe {
            let buffer: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            self.device.CreateRenderTargetView(&buffer, None, Some(&mut self.target))?;
            let (w, h) = (self.size.0 as f32, self.size.1 as f32);
            let viewport = D3D11_VIEWPORT { Width: w, Height: h, MaxDepth: 1.0, ..Default::default() };
            self.context.RSSetViewports(Some(&[viewport]));
        }
        Ok(())
    }

    /// Fits the picture to the window and makes sure the next frame is drawn.
    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        self.shown = None;
        if size == self.size {
            return Ok(());
        }
        self.size = size;
        self.target = None;
        unsafe {
            // the old target must be let go of before the buffers can change size
            self.context.OMSetRenderTargets(None, None);
            self.swap_chain.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.make_target()
    }

    /// Draws one frame, or nothing if the picture would not change. An error means the graphics device is
    /// gone (a driver update, a GPU switch, waking from sleep) and has to be rebuilt.
    pub fn draw(&mut self, c: &Constants) -> Result<()> {
        if self.shown.as_ref() == Some(c) {
            return Ok(());
        }
        self.shown = Some(*c);
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.constants, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            mapped.pData.cast::<Constants>().write(*c);
            self.context.Unmap(&self.constants, 0);
            self.context.OMSetRenderTargets(Some(std::slice::from_ref(&self.target)), None);
            self.context.Draw(3, 0);
            // The engine keeps the pace, so no waiting here: a late frame is replaced by the next one instead of
            // queueing behind it. The compositor never shows half a frame.
            self.swap_chain.Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}

fn create_device(kind: D3D_DRIVER_TYPE) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;
    unsafe {
        D3D11CreateDevice(
            None,
            kind,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    Ok((device.expect("device was created"), context.expect("context was created")))
}
