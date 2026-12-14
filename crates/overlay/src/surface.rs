//! Where the panel's picture goes: a small swap chain shown through DirectComposition.
//!
//! The classic way (`UpdateLayeredWindow`) makes the desktop compositor redraw the panel on
//! its own schedule, and a game that is composed too then lost a finished frame for about one
//! update in three: 4 a second in Forza Horizon 6, measured with PresentMon, with the frame
//! rate and the frame times unchanged. Presented from a swap chain, 10 updates a second cost
//! no more frames than no panel at all (0.05 a second in the same game at 115 fps). At
//! 30 fps, below the monitor's variable refresh range, some are still lost.

use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result};

pub struct Surface {
    context: ID3D11DeviceContext,
    chain: IDXGISwapChain1,
    size: (i32, i32),
    // Alive as long as the picture is to be seen.
    _composition: (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual),
}

impl Surface {
    /// `hwnd` needs `WS_EX_NOREDIRECTIONBITMAP`.
    pub fn new(hwnd: HWND, (w, h): (i32, i32)) -> Result<Surface> {
        unsafe {
            let (mut device, mut context) = (None, None);
            let mut made = Ok(());
            // Without a usable GPU Windows' software renderer does as well.
            for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                made = D3D11CreateDevice(None, driver, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context));
                if made.is_ok() {
                    break;
                }
            }
            made?;
            let (Some(device), Some(context)) = (device, context) else { return Err(DXGI_ERROR_NOT_FOUND.into()) };
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w as u32,
                Height: h as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let chain = factory.CreateSwapChainForComposition(&device, &desc, None)?;
            let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = composition.CreateTargetForHwnd(hwnd, true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&chain)?;
            target.SetRoot(&visual)?;
            composition.Commit()?;
            Ok(Surface { context, chain, size: (w, h), _composition: (composition, target, visual) })
        }
    }

    /// Shows `px` (premultiplied BGRA, `w` × `h`). An error means the device is gone (the
    /// driver was updated or restarted): make a new surface.
    pub fn show(&mut self, px: &[u32], w: i32, h: i32) -> Result<()> {
        debug_assert_eq!(px.len(), (w * h) as usize);
        unsafe {
            if self.size != (w, h) {
                self.chain.ResizeBuffers(0, w as u32, h as u32, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
                self.size = (w, h);
            }
            let buffer: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            self.context.UpdateSubresource(&buffer, 0, None, px.as_ptr() as *const _, w as u32 * 4, 0);
            drop(buffer);
            self.chain.Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}
