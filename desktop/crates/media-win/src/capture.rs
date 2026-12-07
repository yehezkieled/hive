//! Desktop duplication: the screen and the pointer, as the compositor hands them out.

use std::time::Duration;

use hive_desktop_media::cursor::{RawShape, ShapeKind};
use hive_desktop_media::{Bgra, Capture, CaptureError, Captured, PointerUpdate};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    ID3D11Device, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::Interface;

use crate::d3d::Gpu;

/// A captured picture, on the card. It is the capture's one texture: each new picture is
/// copied over it, so a frame the picture loop holds always shows the newest screen,
/// which is what "a newer frame replaces the waiting one" asks.
#[derive(Debug, Clone)]
pub struct GpuFrame {
    pub(crate) texture: ID3D11Texture2D,
    pub(crate) size: (u32, u32),
}

/// Desktop duplication of the primary display, frames kept on the card.
///
/// It captures the desktop the calling thread is attached to. When Windows switches
/// desktop (the lock screen, the sign-in screen, a UAC prompt) the duplication is lost:
/// [`Capture::next`] returns [`CaptureError::Lost`] and the caller attaches the thread to
/// the new input desktop and opens another. Each one opened has its own device, so the
/// frames and the encoder of the one before are not used with it.
///
/// The desktop's size it reports is the size of the picture it hands out, so a view
/// chosen inside the desktop is always inside the frame.
#[derive(Debug)]
pub struct DesktopCapture {
    gpu: Gpu,
    dupl: IDXGIOutputDuplication,
    size: (u16, u16),
    texture: Option<GpuFrame>,
    visible: Option<bool>,
    shape: Vec<u8>,
}

impl DesktopCapture {
    /// Opens a device on the primary display's card and starts duplicating the display.
    pub fn open() -> Result<DesktopCapture, CaptureError> {
        let gpu = Gpu::primary().map_err(CaptureError::Failed)?;
        let rotation = gpu.desc.Rotation;
        if rotation != DXGI_MODE_ROTATION_IDENTITY && rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
            // A rotated display hands out its picture unrotated; protocol v1 does not say
            // whether the agent rotates it. Refused rather than sent sideways.
            return Err(CaptureError::Failed(format!(
                "the display is rotated ({}); rotated displays are not handled",
                rotation.0
            )));
        }
        let r = gpu.desc.DesktopCoordinates;
        let side = |n: i32| u16::try_from(n).ok().filter(|&n| n > 0);
        let (Some(width), Some(height)) = (side(r.right - r.left), side(r.bottom - r.top)) else {
            return Err(CaptureError::Failed(format!(
                "the display's size is out of range: {r:?}"
            )));
        };
        // SAFETY: the device is a live interface on the output's adapter; the format list
        // is a local slice that outlives the call.
        let dupl = unsafe {
            gpu.output
                .DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])
        }
        .map_err(|e| lost_or_failed("DuplicateOutput1", &e))?;
        Ok(DesktopCapture {
            gpu,
            dupl,
            size: (width, height),
            texture: None,
            visible: None,
            shape: Vec::new(),
        })
    }

    pub(crate) fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    fn texture(&mut self, size: (u32, u32)) -> Result<GpuFrame, CaptureError> {
        if let Some(frame) = &self.texture
            && frame.size == size
        {
            return Ok(frame.clone());
        }
        // The video processor reads it, which some drivers allow only for textures that
        // can be bound.
        let texture = texture(
            &self.gpu.device,
            size,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            0,
        )?;
        let frame = GpuFrame { texture, size };
        self.texture = Some(frame.clone());
        Ok(frame)
    }

    fn pointer(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO) -> PointerUpdate {
        let mut update = PointerUpdate::default();
        if info.LastMouseUpdateTime != 0 {
            let visible = info.PointerPosition.Visible.as_bool();
            if self.visible != Some(visible) {
                self.visible = Some(visible);
                update.visible = Some(visible);
            }
        }
        if info.PointerShapeBufferSize == 0 {
            return update;
        }
        self.shape.resize(info.PointerShapeBufferSize as usize, 0);
        let mut needed = 0;
        let mut shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        // SAFETY: the buffer is `self.shape`, whose length is the size passed; the other
        // pointers are to locals. The frame is still held (its release guard is alive in
        // the caller), as the call requires.
        let read = unsafe {
            self.dupl.GetFramePointerShape(
                self.shape.len() as u32,
                self.shape.as_mut_ptr().cast(),
                &mut needed,
                &mut shape,
            )
        };
        let kind = match shape.Type as i32 {
            t if t == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 => ShapeKind::Monochrome,
            t if t == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 => ShapeKind::Color,
            t if t == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 => ShapeKind::MaskedColor,
            _ => return update,
        };
        if read.is_ok() {
            let len = (needed as usize).min(self.shape.len());
            update.shape = Some(RawShape {
                kind,
                width: shape.Width,
                height: shape.Height,
                pitch: shape.Pitch,
                hot: (shape.HotSpot.x.max(0) as u32, shape.HotSpot.y.max(0) as u32),
                data: self.shape[..len].to_vec(),
            });
        }
        update
    }
}

/// Releases the duplication's frame when dropped.
struct Held(IDXGIOutputDuplication);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: a frame was acquired (a `Held` is made only after AcquireNextFrame
        // succeeded) and is released once. A failure means the duplication is lost, which
        // the next AcquireNextFrame reports.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

impl Capture for DesktopCapture {
    type Frame = GpuFrame;

    fn next(&mut self, wait: Duration) -> Result<Captured<GpuFrame>, CaptureError> {
        let mut captured = Captured {
            frame: None,
            desktop_size: self.size,
            pointer: PointerUpdate::default(),
        };
        // Whole milliseconds, rounded up: a wait under one would return at once, before
        // the time the caller waits for.
        let ms = u32::try_from(wait.as_micros().div_ceil(1000))
            .unwrap_or(u32::MAX)
            .min(u32::MAX - 1);
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: both out-pointers are to locals that outlive the call; no frame is held
        // (each is released by `Held` before `next` returns).
        match unsafe { self.dupl.AcquireNextFrame(ms, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(captured),
            Err(e) => return Err(lost_or_failed("AcquireNextFrame", &e)),
        }
        let _held = Held(self.dupl.clone());
        captured.pointer = self.pointer(&info);
        // A frame with no present time carries only the pointer.
        if info.LastPresentTime != 0
            && let Some(resource) = resource
        {
            let source: ID3D11Texture2D = resource
                .cast()
                .map_err(|e| CaptureError::Failed(format!("the desktop is no texture: {e}")))?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: GetDesc fills the local struct.
            unsafe { source.GetDesc(&mut desc) };
            let side = |n: u32| u16::try_from(n).ok().filter(|&n| n > 0);
            let (Some(width), Some(height)) = (side(desc.Width), side(desc.Height)) else {
                return Err(CaptureError::Failed(format!(
                    "the desktop picture's size is out of range: {}x{}",
                    desc.Width, desc.Height
                )));
            };
            self.size = (width, height);
            captured.desktop_size = self.size;
            let frame = self.texture((desc.Width, desc.Height))?;
            // SAFETY: both are live textures of one size and format on this device; the
            // source is the held frame, released only after the copy is queued.
            unsafe { self.gpu.context.CopyResource(&frame.texture, &source) };
            captured.frame = Some(frame);
        }
        Ok(captured)
    }
}

/// Desktop duplication with each frame copied into memory, for the software encoder.
#[derive(Debug)]
pub struct CpuCapture {
    inner: DesktopCapture,
    staging: Option<(ID3D11Texture2D, (u32, u32))>,
}

impl CpuCapture {
    /// Opens the duplication as [`DesktopCapture::open`] does.
    pub fn open() -> Result<CpuCapture, CaptureError> {
        Ok(CpuCapture::from(DesktopCapture::open()?))
    }

    fn read(&mut self, frame: &GpuFrame) -> Result<Bgra, CaptureError> {
        let staging = match &self.staging {
            Some((t, size)) if *size == frame.size => t.clone(),
            _ => {
                let t = texture(
                    &self.inner.gpu.device,
                    frame.size,
                    D3D11_USAGE_STAGING,
                    0,
                    D3D11_CPU_ACCESS_READ.0 as u32,
                )?;
                self.staging = Some((t.clone(), frame.size));
                t
            }
        };
        let context = &self.inner.gpu.context;
        // SAFETY: two live textures of one size and format on this device.
        unsafe { context.CopyResource(&staging, &frame.texture) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging texture was made with CPU read access; `mapped` is a local.
        unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| lost_or_failed("Map", &e))?;
        let (w, h) = frame.size;
        let row = w as usize * 4;
        let pitch = mapped.RowPitch as usize;
        let mut data = vec![0; row * h as usize];
        let readable = pitch >= row && !mapped.pData.is_null();
        if readable {
            for (y, out) in data.chunks_exact_mut(row).enumerate() {
                // SAFETY: while mapped, `pData` points at `h` rows `RowPitch` bytes apart,
                // each at least `row` bytes (checked above); `y < h`.
                let src = unsafe {
                    std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(y * pitch), row)
                };
                out.copy_from_slice(src);
            }
        }
        // SAFETY: unmaps what was mapped above; `src` slices did not outlive the loop.
        unsafe { context.Unmap(&staging, 0) };
        if !readable {
            return Err(CaptureError::Failed(format!(
                "the mapped picture cannot be read: row pitch {pitch} for rows of {row}, data at {:?}",
                mapped.pData
            )));
        }
        let side = |n: u32| {
            u16::try_from(n).map_err(|_| CaptureError::Failed(format!("size {n} out of range")))
        };
        Bgra::new(side(w)?, side(h)?, row, data).map_err(|e| CaptureError::Failed(format!("{e:?}")))
    }
}

impl From<DesktopCapture> for CpuCapture {
    fn from(inner: DesktopCapture) -> CpuCapture {
        CpuCapture {
            inner,
            staging: None,
        }
    }
}

impl Capture for CpuCapture {
    type Frame = Bgra;

    fn next(&mut self, wait: Duration) -> Result<Captured<Bgra>, CaptureError> {
        let captured = self.inner.next(wait)?;
        let frame = match &captured.frame {
            Some(frame) => Some(self.read(frame)?),
            None => None,
        };
        Ok(Captured {
            frame,
            desktop_size: captured.desktop_size,
            pointer: captured.pointer,
        })
    }
}

/// A BGRA texture on `device`.
fn texture(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
    bind: u32,
    cpu: u32,
) -> Result<ID3D11Texture2D, CaptureError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: cpu,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: `desc` and `texture` are locals that outlive the call; no initial data.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(|e| lost_or_failed("CreateTexture2D", &e))?;
    texture.ok_or_else(|| CaptureError::Failed("CreateTexture2D returned nothing".into()))
}

/// Lost for the errors after which a new duplication may work: the desktop switched
/// (access lost or denied, as on the secure desktop), the device was removed or reset, or
/// the session was disconnected.
fn lost_or_failed(what: &str, e: &windows::core::Error) -> CaptureError {
    let code = e.code();
    if [
        DXGI_ERROR_ACCESS_LOST,
        E_ACCESSDENIED,
        DXGI_ERROR_DEVICE_REMOVED,
        DXGI_ERROR_DEVICE_RESET,
        DXGI_ERROR_SESSION_DISCONNECTED,
    ]
    .contains(&code)
    {
        CaptureError::Lost
    } else {
        CaptureError::Failed(format!("{what}: {e}"))
    }
}
