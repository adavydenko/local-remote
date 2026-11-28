//! Windows DXGI Desktop Duplication backend (scaffold: compile-checked only).
//!
//! Production path keeps the frame on the GPU (BGRA texture -> NV12 via a
//! compute/video-processor pass -> NVENC/QSV/AMF input). This scaffold maps a
//! staging texture to the CPU so it can feed the software encoder today.
//! Not handled yet: secure desktop (Winlogon / UAC / lock screen requires a
//! SYSTEM agent and `OpenInputDesktop` switching), DXGI_ERROR_ACCESS_LOST on
//! mode change, multi-monitor, pointer shape from `GetFramePointerShape`.

use anyhow::{Context, Result};
use windows::{
    Win32::Graphics::{
        Direct3D::D3D_DRIVER_TYPE_HARDWARE,
        Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
            D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
            ID3D11DeviceContext, ID3D11Texture2D,
        },
        Dxgi::{
            DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication,
        },
    },
    core::Interface,
};

use super::{Capturer, CursorState, Frame};

pub struct DxgiCapturer {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    buf: Vec<u8>,
}

// COM objects are used from the single capture thread only.
unsafe impl Send for DxgiCapturer {}

impl DxgiCapturer {
    pub fn new(output_index: u32) -> Result<Self> {
        unsafe {
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.context("no D3D11 device")?;
            let context = context.context("no D3D11 context")?;
            let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
            let output = adapter.EnumOutputs(output_index)?;
            let desc = output.GetDesc()?;
            let output: IDXGIOutput1 = output.cast()?;
            let r = desc.DesktopCoordinates;
            let dup = output.DuplicateOutput(&device)?;
            let (width, height) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
            Ok(Self { _device: device, context, dup, staging: None, width, height, buf: vec![0; (width * height * 4) as usize] })
        }
    }

    fn staging_for(&mut self, src: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        if let Some(t) = &self.staging {
            return Ok(t.clone());
        }
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut tex = None;
            self._device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.context("staging texture")?;
            self.staging = Some(tex.clone());
            Ok(tex)
        }
    }
}

impl Capturer for DxgiCapturer {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn capture(&mut self) -> Result<Option<Frame<'_>>> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match self.dup.AcquireNextFrame(16, &mut info, &mut resource) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                r => r?,
            }
            // LastPresentTime == 0 means only the pointer moved: no new desktop image.
            if info.LastPresentTime == 0 {
                self.dup.ReleaseFrame()?;
                return Ok(None);
            }
            let tex: ID3D11Texture2D = resource.context("no frame resource")?.cast()?;
            let staging = self.staging_for(&tex)?;
            self.context.CopyResource(&staging, &tex);
            self.dup.ReleaseFrame()?;

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let row = (self.width * 4) as usize;
            for y in 0..self.height as usize {
                let src = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), row);
                self.buf[y * row..(y + 1) * row].copy_from_slice(src);
            }
            self.context.Unmap(&staging, 0);
        }
        Ok(Some(Frame { width: self.width, height: self.height, bgra: &self.buf }))
    }

    fn cursor(&mut self) -> Result<Option<CursorState>> {
        // TODO: DXGI_OUTDUPL_FRAME_INFO.PointerPosition + GetFramePointerShape.
        Ok(None)
    }
}
