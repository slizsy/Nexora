//! The graphics card side of the interface: one Direct2D painter, and surfaces that Windows' compositor moves around.
use std::collections::HashMap;
use std::path::Path;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

pub fn device(adapter: Option<&IDXGIAdapter>, video: bool) -> Result<ID3D11Device> {
    let mut dev = None;
    let mut flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    if video {
        flags |= D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    }
    let kind = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
    unsafe { D3D11CreateDevice(adapter, kind, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, None)? };
    Ok(dev.unwrap())
}

#[derive(Clone, Copy)]
pub struct Col(pub f32, pub f32, pub f32, pub f32);

impl Col {
    pub const fn hex(v: u32) -> Self {
        Self((v >> 16 & 255) as f32 / 255.0, (v >> 8 & 255) as f32 / 255.0, (v & 255) as f32 / 255.0, 1.0)
    }
    pub const fn white(a: f32) -> Self {
        Self(1.0, 1.0, 1.0, a)
    }
    pub fn mix(self, o: Self, t: f32) -> Self {
        let f = |a: f32, b: f32| a + (b - a) * t;
        Self(f(self.0, o.0), f(self.1, o.1), f(self.2, o.2), f(self.3, o.3))
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 }
    }
}

pub struct Gfx {
    pub d3d: ID3D11Device,
    pub comp: IDCompositionDesktopDevice,
    factory: IDXGIFactory2,
    d2d: ID2D1Device,
    text: IDWriteFactory,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d3d = device(None, false)?;
            let dxgi: IDXGIDevice1 = d3d.cast()?;
            dxgi.SetMaximumFrameLatency(1)?;
            let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = f.CreateDevice(&dxgi)?;
            Ok(Self {
                comp: DCompositionCreateDevice2(&d2d)?,
                factory: dxgi.GetAdapter()?.GetParent()?,
                text: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                d3d,
                d2d,
            })
        }
    }

    pub fn painter(&self, scale: f32) -> Result<Painter> {
        unsafe {
            let dc = self.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = dc.CreateSolidColorBrush(&Col::white(1.0).d2d(), None)?;
            Ok(Painter { dc, brush, text: self.text.clone(), formats: HashMap::new(), scale })
        }
    }

    /// width and height are in real pixels
    pub fn surface(&self, w: u32, h: u32, scale: f32) -> Result<Surface> {
        unsafe {
            let d = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.max(1),
                Height: h.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let chain = self.factory.CreateSwapChainForComposition(&self.d3d, &d, None)?;
            let visual = self.comp.CreateVisual()?;
            visual.SetContent(&chain)?;
            Ok(Surface { chain, visual, paint: self.painter(scale)? })
        }
    }

    /// paints into a picture file instead of the screen, to look at the design
    pub fn picture(&self, w: u32, h: u32, scale: f32, file: &Path, f: impl FnOnce(&mut Painter)) -> Result<()> {
        unsafe {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut t = None;
            self.d3d.CreateTexture2D(&d, None, Some(&mut t))?;
            let t = t.unwrap();
            let mut p = self.painter(scale)?;
            p.frame(&t.cast()?, f)?;
            crate::shot::save_texture(&self.d3d, &t, file)
        }
    }
}

pub struct Surface {
    chain: IDXGISwapChain1,
    pub visual: IDCompositionVisual2,
    pub paint: Painter,
}

impl Surface {
    /// wait: hold until the screen has taken the frame, which paces an animation
    pub fn draw(&mut self, wait: bool, f: impl FnOnce(&mut Painter)) -> Result<()> {
        unsafe {
            let back: IDXGISurface = self.chain.GetBuffer(0)?;
            self.paint.frame(&back, f)?;
            self.chain.Present(wait as u32, DXGI_PRESENT(0)).ok()
        }
    }
}

pub struct Painter {
    dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    text: IDWriteFactory,
    formats: HashMap<(u32, i32, bool, i32), IDWriteTextFormat>,
    scale: f32,
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

/// a small picture: first as sent by another thread, then on the graphics card
pub enum Thumb {
    None,
    Pixels(u32, u32, Vec<u8>),
    Ready(ID2D1Bitmap1, u32, u32),
}

impl Thumb {
    /// the same picture for somewhere else. free once it's on the graphics card
    pub fn same(&self) -> Self {
        match self {
            Self::None => Self::None,
            Self::Pixels(w, h, p) => Self::Pixels(*w, *h, p.clone()),
            Self::Ready(b, w, h) => Self::Ready(b.clone(), *w, *h),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Painter {
    fn frame(&mut self, to: &IDXGISurface, f: impl FnOnce(&mut Painter)) -> Result<()> {
        unsafe {
            let p = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self.dc.CreateBitmapFromDxgiSurface(to, Some(&p))?;
            self.dc.SetTarget(&bmp);
            self.dc.BeginDraw();
            self.dc.SetTransform(&Matrix3x2 { M11: self.scale, M22: self.scale, ..Default::default() });
            self.dc.Clear(None);
            f(self);
            let r = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None);
            r
        }
    }

    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, c: Col) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.dc.FillRectangle(&rect(x, y, w, h), &self.brush);
        }
    }

    pub fn round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Col) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r }, &self.brush);
        }
    }

    pub fn dot(&self, x: f32, y: f32, r: f32, c: Col) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.dc.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: r, radiusY: r }, &self.brush);
        }
    }

    /// fills the box, cutting off what sticks out. false when there's no picture yet
    pub fn image(&self, t: &std::cell::RefCell<Thumb>, x: f32, y: f32, w: f32, h: f32) -> bool {
        unsafe {
            let mut t = t.borrow_mut();
            if let Thumb::Pixels(pw, ph, px) = &*t {
                let p = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let size = D2D_SIZE_U { width: *pw, height: *ph };
                let b = self.dc.CreateBitmap(size, Some(px.as_ptr().cast()), pw * 4, &p);
                *t = b.map_or(Thumb::None, |b| Thumb::Ready(b, *pw, *ph));
            }
            let Thumb::Ready(b, pw, ph) = &*t else { return false };
            let (pw, ph) = (*pw as f32, *ph as f32);
            let k = (w / pw).max(h / ph);
            let from = rect((pw - w / k) / 2.0, (ph - h / k) / 2.0, w / k, h / k);
            self.dc.DrawBitmap(b, Some(&rect(x, y, w, h)), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&from), None);
            true
        }
    }

    /// until unclip, only this part is painted on
    pub fn clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { self.dc.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) }
    }
    pub fn unclip(&self) {
        unsafe { self.dc.PopAxisAlignedClip() }
    }

    /// one line, centered on height h, ending in "..." if it doesn't fit
    pub fn text(&mut self, s: &str, b: (f32, f32, f32, f32), size: f32, weight: i32, al: Align, c: Col) {
        self.write(s, b, size, weight, al, c, false)
    }

    /// a symbol from the icon font that comes with Windows
    pub fn icon(&mut self, g: char, x: f32, y: f32, size: f32, c: Col) {
        self.write(g.encode_utf8(&mut [0; 4]), (x - 8.0, y - 8.0, size + 16.0, size + 16.0), size, 400, Align::Center, c, true)
    }

    fn write(&mut self, s: &str, b: (f32, f32, f32, f32), size: f32, weight: i32, al: Align, c: Col, icon: bool) {
        unsafe {
            let key = ((size * 10.0) as u32, weight, icon, al as i32);
            if !self.formats.contains_key(&key) {
                let Ok(f) = self.format(size, weight, al, icon) else { return };
                self.formats.insert(key, f);
            }
            let s: Vec<u16> = s.encode_utf16().collect();
            self.brush.SetColor(&c.d2d());
            let opts = D2D1_DRAW_TEXT_OPTIONS_CLIP;
            self.dc.DrawText(&s, &self.formats[&key], &rect(b.0, b.1, b.2, b.3), &self.brush, opts, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    unsafe fn format(&self, size: f32, weight: i32, al: Align, icon: bool) -> Result<IDWriteTextFormat> {
        unsafe {
            let mut fonts = None;
            self.text.GetSystemFontCollection(&mut fonts, false)?;
            let fonts = fonts.unwrap();
            let has = |n| {
                let (mut i, mut e) = (0, Default::default());
                fonts.FindFamilyName(n, &mut i, &mut e).is_ok() && e.as_bool()
            };
            // the first of each pair is Windows 11's, the second Windows 10's
            let name = match icon {
                true if has(w!("Segoe Fluent Icons")) => w!("Segoe Fluent Icons"),
                true => w!("Segoe MDL2 Assets"),
                false if has(w!("Segoe UI Variable Text")) => w!("Segoe UI Variable Text"),
                false => w!("Segoe UI"),
            };
            let f = self.text.CreateTextFormat(
                name, None, DWRITE_FONT_WEIGHT(weight), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"),
            )?;
            f.SetTextAlignment(match al {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if !icon {
                let dots = self.text.CreateEllipsisTrimmingSign(&f)?;
                f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &dots)?;
            }
            Ok(f)
        }
    }
}

/// the overlay's movement curves
pub const OPEN: [f32; 4] = [0.0, 0.0, 0.2, 1.0];
pub const CLOSE: [f32; 4] = [0.4, 0.0, 1.0, 1.0];

/// height of a css-style curve at time t (0 to 1)
pub fn bezier(c: [f32; 4], t: f32) -> f32 {
    if t <= 0.0 || t >= 1.0 {
        return t.clamp(0.0, 1.0);
    }
    let at = |a: f32, b: f32, s: f32| 3.0 * (1.0 - s).powi(2) * s * a + 3.0 * (1.0 - s) * s * s * b + s * s * s;
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let m = (lo + hi) / 2.0;
        if at(c[0], c[2], m) < t { lo = m } else { hi = m }
    }
    at(c[1], c[3], (lo + hi) / 2.0)
}

/// a movement that Windows' compositor plays by itself at the screen's full speed, however busy we are
pub fn glide(comp: &IDCompositionDesktopDevice, from: f32, to: f32, delay: f32, secs: f32, curve: [f32; 4]) -> Result<IDCompositionAnimation> {
    const N: usize = 24;
    unsafe {
        let a = comp.CreateAnimation()?;
        if delay > 0.0 {
            a.AddCubic(0.0, from, 0.0, 0.0, 0.0)?;
        }
        let v = |i: usize| from + (to - from) * bezier(curve, i as f32 / N as f32);
        let step = secs / N as f32;
        for i in 0..N {
            a.AddCubic((delay + step * i as f32) as f64, v(i), (v(i + 1) - v(i)) / step, 0.0, 0.0)?;
        }
        a.End((delay + secs) as f64, to)?;
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn curves_start_and_end_right() {
        for c in [OPEN, CLOSE] {
            assert_eq!((bezier(c, 0.0), bezier(c, 1.0)), (0.0, 1.0));
            let v: Vec<f32> = (0..=50).map(|i| bezier(c, i as f32 / 50.0)).collect();
            assert!(v.windows(2).all(|w| w[1] >= w[0]), "goes backwards");
        }
        // opening is fast first, closing slow first
        assert!(bezier(OPEN, 0.3) > 0.5 && bezier(CLOSE, 0.3) < 0.2);
    }
}
