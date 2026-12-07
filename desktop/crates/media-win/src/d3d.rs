//! The graphics card that shows the primary display, and a Direct3D 11 device on it.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_OUTPUT_DESC, IDXGIFactory1, IDXGIOutput5,
};
use windows::core::Interface;

/// A device on the card driving the primary display, and that display.
#[derive(Debug, Clone)]
pub(crate) struct Gpu {
    /// The device.
    pub device: ID3D11Device,
    /// Its immediate context. Everything in this crate runs on one thread, the picture
    /// thread, so one context serves capture, scaling and NVENC.
    pub context: ID3D11DeviceContext,
    /// The primary display.
    pub output: IDXGIOutput5,
    /// The display's description when it was opened.
    pub desc: DXGI_OUTPUT_DESC,
}

impl Gpu {
    /// Opens a device on the card driving the primary display: the output attached to the
    /// desktop whose top-left corner is the desktop's origin.
    ///
    /// Which display to send when there are several is not settled in protocol v1; this
    /// sends the primary one.
    pub fn primary() -> Result<Gpu, String> {
        // SAFETY: a plain constructor with no arguments; the returned interface is owned.
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
        for a in 0.. {
            // SAFETY: `a` is any index; past the last adapter the call fails with
            // DXGI_ERROR_NOT_FOUND, which ends the loop.
            let adapter = match unsafe { factory.EnumAdapters1(a) } {
                Ok(adapter) => adapter,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(format!("EnumAdapters1: {e}")),
            };
            for o in 0.. {
                // SAFETY: as above, for outputs of this adapter.
                let output = match unsafe { adapter.EnumOutputs(o) } {
                    Ok(output) => output,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(format!("EnumOutputs: {e}")),
                };
                // SAFETY: GetDesc fills and returns a plain struct.
                let desc = unsafe { output.GetDesc() }.map_err(|e| format!("GetDesc: {e}"))?;
                let r = desc.DesktopCoordinates;
                if !desc.AttachedToDesktop.as_bool() || r.left != 0 || r.top != 0 {
                    continue;
                }
                let output: IDXGIOutput5 = output
                    .cast()
                    .map_err(|e| format!("the display has no IDXGIOutput5: {e}"))?;
                let (mut device, mut context) = (None, None);
                // SAFETY: every pointer passed is to a local that outlives the call; the
                // adapter is a live interface; HMODULE is null as the driver type is not
                // SOFTWARE.
                unsafe {
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                        Some(&[D3D_FEATURE_LEVEL_11_0]),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                }
                .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
                let (Some(device), Some(context)) = (device, context) else {
                    return Err("D3D11CreateDevice returned no device".into());
                };
                return Ok(Gpu {
                    device,
                    context,
                    output,
                    desc,
                });
            }
        }
        Err("no display is attached to the desktop at its origin".into())
    }
}
