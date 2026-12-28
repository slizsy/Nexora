//! Screenshots: one frame from the screen, saved as png.
use crate::video::{Pick, Screen, scaled};
use crate::{mp4, safe};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::core::{HSTRING, Result};

/// height: 0 for the size it has. true: it's where it was meant to go
pub fn take(file: &Path, source: &str, height: u32) -> std::result::Result<(PathBuf, bool), String> {
    let pick = Pick::of(source);
    let grab = || -> Result<Picture> {
        let dev = pick.device(false)?;
        let screen = Screen::new(&dev, 60, pick)?;
        let f = screen.first(std::time::Duration::from_secs(1))?;
        read(&dev, &f.texture()?)
    };
    let p = grab().map_err(|e| e.message())?;
    safe::somewhere(file, |f| save(&p, height, f))
}

/// under another name until it's complete, and never on top of another picture
fn save(p: &Picture, height: u32, file: &Path) -> std::io::Result<PathBuf> {
    // more than a png of it ever is
    let (w, h) = if height == 0 { (p.w, p.h) } else { scaled((p.w, p.h), height) };
    safe::room(file, w as u64 * h as u64 * 3 + 20_000_000)?;
    let (f, part) = mp4::new_part(file)?;
    // the encoder opens it by itself
    drop(f);
    let r = write(p, (w, h), &part).map_err(std::io::Error::from).and_then(|_| {
        std::fs::OpenOptions::new().write(true).open(&part)?.sync_all()?;
        mp4::give_name(&part, file)
    });
    r.inspect_err(|_| _ = std::fs::remove_file(&part))
}

/// rows of blue, green, red
struct Picture {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

pub fn save_texture(dev: &ID3D11Device, t: &ID3D11Texture2D, file: &Path) -> Result<()> {
    if let Some(p) = file.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let p = read(dev, t)?;
    write(&p, (p.w, p.h), file)
}

fn read(dev: &ID3D11Device, t: &ID3D11Texture2D) -> Result<Picture> {
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        t.GetDesc(&mut d);
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.MiscFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut copy = None;
        dev.CreateTexture2D(&d, None, Some(&mut copy))?;
        let copy = copy.unwrap();
        let ctx = dev.GetImmediateContext()?;
        ctx.CopyResource(&copy, t);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        // the screen's alpha means nothing, so it's left out
        let (w, h) = (d.Width as usize, d.Height as usize);
        let mut px = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), w * 4);
            px.extend(row.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
        }
        ctx.Unmap(&copy, 0);

        Ok(Picture { w: d.Width, h: d.Height, px })
    }
}

fn write(p: &Picture, size: (u32, u32), file: &Path) -> Result<()> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let out = wic.CreateStream()?;
        out.InitializeFromFilename(&HSTRING::from(file), GENERIC_WRITE.0)?;
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&out, WICBitmapEncoderNoCache)?;
        let mut f = None;
        enc.CreateNewFrame(&mut f, std::ptr::null_mut())?;
        let f = f.unwrap();
        f.Initialize(None)?;
        f.SetSize(size.0, size.1)?;
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        f.SetPixelFormat(&mut fmt)?;
        if size != (p.w, p.h) {
            let from = wic.CreateBitmapFromMemory(p.w, p.h, &fmt, p.w * 3, &p.px)?;
            let s = wic.CreateBitmapScaler()?;
            s.Initialize(&from, size.0, size.1, WICBitmapInterpolationModeHighQualityCubic)?;
            f.WriteSource(&s, std::ptr::null())?;
        } else {
            f.WritePixels(p.h, p.w * 3, &p.px)?;
        }
        f.Commit()?;
        enc.Commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn other_sizes_and_no_leftovers() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let d = std::env::temp_dir().join(format!("nexora-shot-{}", std::process::id()));
        let f = d.join("a.png");
        let p = Picture { w: 65, h: 33, px: [10, 200, 90].repeat(65 * 33) };
        assert_eq!(save(&p, 0, &f).unwrap(), f);
        assert_eq!(save(&p, 720, &f).unwrap(), d.join("a (2).png"), "the first one stays");
        let size = |n: &str| match crate::files::picture(&d.join(n)).unwrap() {
            crate::gfx::Thumb::Pixels(w, h, px) => (w, h, [px[0], px[1], px[2]]),
            _ => panic!(),
        };
        assert_eq!(size("a.png"), (65, 33, [10, 200, 90]));
        assert_eq!(size("a (2).png"), (1418, 720, [10, 200, 90]));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(d);
    }
}
