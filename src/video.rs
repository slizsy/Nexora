//! Getting frames from the screen, and turning them into video on the graphics card.
//! Nothing is put inside a game: Windows hands over what the screen shows.
use crate::recorder::{Kind, Packet, Store};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, GUID, Interface, Result, w};

/// the clock everything is timed by, in 100 ns steps
pub fn now() -> i64 {
    static F: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    unsafe {
        let f = *F.get_or_init(|| {
            let mut f = 0;
            let _ = QueryPerformanceFrequency(&mut f);
            f
        });
        let mut t = 0;
        let _ = QueryPerformanceCounter(&mut t);
        (t as i128 * 10_000_000 / f as i128) as i64
    }
}

pub struct Frame(Direct3D11CaptureFrame);

impl Frame {
    pub fn texture(&self) -> Result<ID3D11Texture2D> {
        unsafe { self.0.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface() }
    }
}

pub struct Screen {
    dev: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: std::cell::Cell<windows::Graphics::SizeInt32>,
}

const FMT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

/// what gets recorded
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pick {
    Screen(isize),
    /// the program in front, whichever that is
    Window,
    /// a moving pattern, so tests never have to look at the real screen
    Pattern,
}

fn main_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }
}

fn monitors() -> Vec<(HMONITOR, String, RECT)> {
    unsafe extern "system" fn one(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        unsafe {
            let mut i = MONITORINFOEXW::default();
            i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(m, (&raw mut i).cast()).as_bool() {
                let n = i.szDevice.iter().position(|c| *c == 0).unwrap_or(i.szDevice.len());
                (*(l.0 as *mut Vec<_>)).push((m, String::from_utf16_lossy(&i.szDevice[..n]), i.monitorInfo.rcMonitor));
            }
            true.into()
        }
    }
    let mut v: Vec<(HMONITOR, String, RECT)> = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(one), LPARAM(&raw mut v as isize)) };
    v
}

/// every screen: what Settings::source calls it, and a name for people
pub fn screens() -> Vec<(String, String)> {
    let main = main_monitor();
    let mut all = monitors();
    all.sort_by_key(|m| (m.0 != main, m.2.left, m.2.top));
    all.into_iter()
        .enumerate()
        .map(|(i, (_, id, r))| (id, format!("Screen {} ({} x {})", i + 1, r.right - r.left, r.bottom - r.top)))
        .collect()
}

impl Pick {
    pub fn of(source: &str) -> Self {
        if source == "window" {
            return Pick::Window;
        }
        // a screen that was unplugged becomes the main one
        let m = monitors().into_iter().find(|m| m.1 == source).map_or_else(main_monitor, |m| m.0);
        Pick::Screen(m.0 as isize)
    }

    pub fn size(self) -> (u32, u32) {
        let m = match self {
            Pick::Pattern => return (1920, 1080),
            Pick::Screen(m) => HMONITOR(m as _),
            Pick::Window => main_monitor(),
        };
        unsafe {
            let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(m, &mut i);
            let r = i.rcMonitor;
            (((r.right - r.left) as u32) & !1, ((r.bottom - r.top) as u32) & !1)
        }
    }

    /// the graphics card this screen is plugged into
    fn adapter(self) -> Option<IDXGIAdapter> {
        let m = match self {
            Pick::Pattern => return None,
            Pick::Screen(m) => HMONITOR(m as _),
            Pick::Window => main_monitor(),
        };
        unsafe {
            let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            (0..).map_while(|i| f.EnumAdapters(i).ok()).find(|a| {
                (0..).map_while(|i| a.EnumOutputs(i).ok()).any(|o| o.GetDesc().is_ok_and(|d| d.Monitor == m))
            })
        }
    }

    pub fn device(self, video: bool) -> Result<ID3D11Device> {
        let a = self.adapter();
        crate::gfx::device(a.as_ref(), video).or_else(|_| crate::gfx::device(None, video))
    }
}

/// a window worth recording, and not a part of Windows or Nexora
fn is_program(h: HWND) -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if h.is_invalid() || pid == GetCurrentProcessId() || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return false;
        }
        let mut b = [0u16; 64];
        let n = GetClassNameW(h, &mut b).max(0) as usize;
        let class = String::from_utf16_lossy(&b[..n]);
        const NOT: [&str; 9] = [
            "Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "XamlExplorerHostIslandWindow", "ForegroundStaging",
            "MultitaskingViewFrame", "TopLevelWindowForOverflowXamlIsland", "NexoraMenu",
        ];
        if NOT.contains(&class.as_str()) || GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        let mut hidden = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut hidden).cast(), 4);
        let mut r = RECT::default();
        let _ = GetClientRect(h, &mut r);
        // splash screens and little tools aren't what's meant
        hidden == 0 && r.right >= 320 && r.bottom >= 200
    }
}

/// the window to record now. was: the one so far, which stays while something unimportant is in front
fn program_in_front(was: HWND) -> Option<HWND> {
    unsafe {
        let f = GetForegroundWindow();
        if is_program(f) {
            return Some(f);
        }
        if IsWindow(Some(was)).as_bool() {
            return Some(was);
        }
        unsafe extern "system" fn one(h: HWND, l: LPARAM) -> BOOL {
            if is_program(h) {
                unsafe { *(l.0 as *mut Option<HWND>) = Some(h) };
                return false.into();
            }
            true.into()
        }
        // the next one, from front to back
        let mut found: Option<HWND> = None;
        let _ = EnumWindows(Some(one), LPARAM(&raw mut found as isize));
        found
    }
}

impl Screen {
    /// a window or screen, or the program in front
    pub fn new(d3d: &ID3D11Device, fps: u32, pick: Pick) -> Result<Self> {
        match pick {
            Pick::Screen(m) => Self::of_monitor(d3d, fps, HMONITOR(m as _)),
            _ => match program_in_front(HWND::default()).map(|h| Self::of_window(d3d, fps, h)) {
                Some(Ok(s)) => Ok(s),
                _ => Self::of_monitor(d3d, fps, main_monitor()),
            },
        }
    }

    fn of_monitor(d3d: &ID3D11Device, fps: u32, m: HMONITOR) -> Result<Self> {
        unsafe { Self::start(d3d, fps, windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForMonitor(m)?) }
    }

    fn of_window(d3d: &ID3D11Device, fps: u32, h: HWND) -> Result<Self> {
        unsafe { Self::start(d3d, fps, windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForWindow(h)?) }
    }

    fn start(d3d: &ID3D11Device, fps: u32, item: GraphicsCaptureItem) -> Result<Self> {
        unsafe {
            let dev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&d3d.cast::<IDXGIDevice>()?)?.cast()?;
            let size = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&dev, FMT, 3, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            // both are newer than the oldest Windows 10 this runs on
            let _ = session.SetIsBorderRequired(false);
            // on a 300 Hz screen most frames aren't needed, so don't have them copied at all
            let _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: 5_000_000 / fps as i64 });
            session.StartCapture()?;
            Ok(Self { dev, pool, session, size: size.into() })
        }
    }

    /// the newest frame, if the screen changed
    pub fn newest(&self) -> Option<Frame> {
        let mut last = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            last = Some(f);
        }
        let f = last?;
        if let Ok(s) = f.ContentSize()
            && s != self.size.get()
            && s.Width > 0
            && s.Height > 0
        {
            // the resolution changed
            self.size.set(s);
            let _ = self.pool.Recreate(&self.dev, FMT, 3, s);
            return None;
        }
        Some(Frame(f))
    }

    pub fn first(&self, wait: Duration) -> Result<Frame> {
        let end = Instant::now() + wait;
        while Instant::now() < end {
            if let Some(f) = self.newest() {
                return Ok(f);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(Error::new(E_FAIL, "The screen didn't send a picture"))
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// where the pictures come from
enum Source {
    Screen(Screen),
    Follow(Follow),
    Pattern(ID3D11Texture2D),
}

/// goes along with the program in front
struct Follow {
    screen: Screen,
    /// none while there's only the screen to show
    at: HWND,
    looked: i64,
}

impl Follow {
    fn new(d3d: &ID3D11Device, fps: u32) -> Result<Self> {
        let at = program_in_front(HWND::default()).unwrap_or_default();
        match Screen::of_window(d3d, fps, at) {
            Ok(screen) if !at.is_invalid() => Ok(Self { screen, at, looked: now() }),
            _ => Ok(Self { screen: Screen::of_monitor(d3d, fps, main_monitor())?, at: HWND::default(), looked: now() }),
        }
    }

    fn look(&mut self, d3d: &ID3D11Device, fps: u32) {
        if now() - self.looked < 2_500_000 {
            return;
        }
        self.looked = now();
        let to = program_in_front(self.at).unwrap_or_default();
        if to == self.at {
            return;
        }
        let new = if to.is_invalid() { Screen::of_monitor(d3d, fps, main_monitor()) } else { Screen::of_window(d3d, fps, to) };
        // some windows can't be captured. then what's there goes on
        if let Ok(s) = new {
            self.screen = s;
        }
        self.at = to;
    }
}

/// the biggest box of one shape inside another, on even pixels: x, y, width, height
pub fn fit(from: (u32, u32), to: (u32, u32)) -> (u32, u32, u32, u32) {
    let k = (to.0 as f64 / from.0.max(1) as f64).min(to.1 as f64 / from.1.max(1) as f64);
    let side = |v: u32, most: u32| {
        let n = (v as f64 * k).round() as u32;
        // a pixel of black at the edge would only look like a mistake
        if n + 4 > most { most } else { (n & !1).max(2) }
    };
    let (w, h) = (side(from.0, to.0), side(from.1, to.1));
    ((to.0 - w) / 2 & !1, (to.1 - h) / 2 & !1, w, h)
}

/// turns the screen's colors into what video uses, resizing if needed
struct Convert {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    list: ID3D11VideoProcessorEnumerator,
    proc: ID3D11VideoProcessor,
    from: (u32, u32),
    /// the same few textures come round again and again, so what's made for them is kept
    inputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    outputs: Vec<(ID3D11Texture2D, u32, ID3D11VideoProcessorOutputView)>,
}

impl Convert {
    fn new(d3d: &ID3D11Device, from: (u32, u32), to: (u32, u32), fps: u32) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = d3d.cast()?;
            let vctx: ID3D11VideoContext1 = d3d.GetImmediateContext()?.cast()?;
            let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
            let list = vdev.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: from.0,
                InputHeight: from.1,
                OutputFrameRate: rate,
                OutputWidth: to.0,
                OutputHeight: to.1,
                // the better scaling costs a little, so only when something is scaled
                Usage: if from == to { D3D11_VIDEO_USAGE_OPTIMAL_SPEED } else { D3D11_VIDEO_USAGE_OPTIMAL_QUALITY },
            })?;
            let proc = vdev.CreateVideoProcessor(&list, 0)?;
            vctx.VideoProcessorSetStreamColorSpace1(&proc, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            vctx.VideoProcessorSetOutputColorSpace1(&proc, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            // stops the driver from "improving" the picture
            vctx.VideoProcessorSetStreamAutoProcessingMode(&proc, 0, false);
            // keeps its shape, with black beside it if the video's is different
            let (x, y, w, h) = fit(from, to);
            let r = RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 };
            vctx.VideoProcessorSetStreamDestRect(&proc, 0, true, Some(&r));
            let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { YCbCr: D3D11_VIDEO_COLOR_YCbCrA { Y: 16.0 / 255.0, Cb: 0.5, Cr: 0.5, A: 1.0 } } };
            vctx.VideoProcessorSetOutputBackgroundColor(&proc, true, &black);
            Ok(Self { vdev, vctx, list, proc, from, inputs: vec![], outputs: vec![] })
        }
    }

    fn input(&mut self, from: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorInputView> {
        if let Some((_, v)) = self.inputs.iter().find(|(t, _)| t == from) {
            return Ok(v.clone());
        }
        let mut v = None;
        let d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
        unsafe { self.vdev.CreateVideoProcessorInputView(from, &self.list, &d, Some(&mut v))? };
        // more than a few means they come from somewhere new, and the old ones aren't coming back
        if self.inputs.len() >= 8 {
            self.inputs.clear();
        }
        self.inputs.push((from.clone(), v.clone().unwrap()));
        Ok(v.unwrap())
    }

    fn output(&mut self, to: &ID3D11Texture2D, slice: u32) -> Result<ID3D11VideoProcessorOutputView> {
        if let Some((.., v)) = self.outputs.iter().find(|(t, s, _)| t == to && *s == slice) {
            return Ok(v.clone());
        }
        let mut v = None;
        unsafe {
            let mut td = D3D11_TEXTURE2D_DESC::default();
            to.GetDesc(&mut td);
            let mut d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
            if td.ArraySize > 1 {
                d.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2DARRAY;
                d.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 };
            }
            self.vdev.CreateVideoProcessorOutputView(to, &self.list, &d, Some(&mut v))?;
        }
        if self.outputs.len() >= 32 {
            self.outputs.clear();
        }
        self.outputs.push((to.clone(), slice, v.clone().unwrap()));
        Ok(v.unwrap())
    }

    fn run(&mut self, from: &ID3D11Texture2D, to: &ID3D11Texture2D, slice: u32) -> Result<()> {
        let (input, output) = (self.input(from)?, self.output(to, slice)?);
        let mut s = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), ..Default::default() };
        s.pInputSurface = std::mem::ManuallyDrop::new(Some(input));
        unsafe {
            let r = self.vctx.VideoProcessorBlt(&self.proc, &output, 0, std::slice::from_ref(&s));
            std::mem::ManuallyDrop::drop(&mut s.pInputSurface);
            r
        }
    }
}

/// how many frames the encoder has asked for
#[derive(Default)]
struct Wanted(Mutex<u32>, Condvar);

struct Free<T>(T);
// the encoder's events are made to be read on another thread
unsafe impl<T> Send for Free<T> {}

struct Encoder {
    mft: IMFTransform,
    pool: IMFVideoSampleAllocatorEx,
    wanted: Arc<Wanted>,
    reader: Option<std::thread::JoinHandle<()>>,
    broken: Arc<AtomicBool>,
}

fn pair(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub size: (u32, u32),
    pub fps: u32,
    pub mbps: u32,
    pub hevc: bool,
}

/// a size with this height and the same shape. 0 changes nothing
pub fn scaled((w, h): (u32, u32), height: u32) -> (u32, u32) {
    if height == 0 || h == 0 {
        return (w & !1, h & !1);
    }
    (((w as f64 * height as f64 / h as f64 / 2.0).round() as u32 * 2).max(2), height & !1)
}

/// what graphics cards can do: H.264 up to 4096 on a side, HEVC up to 8192
const H264_MOST: u32 = 4096;
const HEVC_MOST: u32 = 8192;

/// a good quality for this size, in Mbps
pub fn suggested_mbps(size: (u32, u32), fps: u32, hevc: bool) -> u32 {
    let k = (size.0 as f64 * size.1 as f64 / (1920.0 * 1080.0)).powf(0.75) * (fps as f64 / 60.0).powf(0.6);
    let n = 30.0 * k * if hevc { 0.75 } else { 1.0 };
    ((n / 5.0).round() as u32 * 5).clamp(5, 300)
}

/// what's needed to record at this height with these settings
pub fn shape_at(height: u32, s: &crate::settings::Settings) -> Shape {
    Shape::new(Pick::of(&s.source).size(), &crate::settings::Settings { video_height: height, ..s.clone() })
}

static CAN: Mutex<Vec<((u32, u32, bool), bool)>> = Mutex::new(vec![]);

/// asks the graphics card about every size once. takes a moment, so not for the main thread
pub fn probe(s: &crate::settings::Settings) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        let Ok(d3d) = Pick::of(&s.source).device(true) else { return };
        if let Ok(m) = d3d.cast::<ID3D11Multithread>() {
            let _ = m.SetMultithreadProtected(true);
        }
        for h in HEIGHTS {
            let shape = shape_at(h, s);
            let key = (shape.size.0, shape.size.1, shape.hevc);
            if !CAN.lock().unwrap().iter().any(|c| c.0 == key) {
                let ok = Encoder::new(&d3d, shape, Arc::new(Store::new(0))).is_ok();
                CAN.lock().unwrap().push((key, ok));
            }
        }
    }
}

/// what the menu offers. 0 is the same as the screen
pub const HEIGHTS: [u32; 6] = [0, 720, 1080, 1440, 2160, 4320];

/// whether this card can record at this height. quick. before probe is done it's a guess
pub fn can_encode(height: u32, s: &crate::settings::Settings) -> bool {
    let shape = shape_at(height, s);
    let key = (shape.size.0, shape.size.1, shape.hevc);
    CAN.lock().unwrap().iter().find(|c| c.0 == key).map_or(shape.size.1 <= 2160, |c| c.1)
}

impl Shape {
    pub fn new(from: (u32, u32), s: &crate::settings::Settings) -> Self {
        let mut size = scaled(from, s.video_height);
        let hevc = s.hevc || size.0.max(size.1) > H264_MOST;
        if size.0.max(size.1) > HEVC_MOST {
            let (_, _, w, h) = fit(size, (HEVC_MOST, HEVC_MOST));
            size = (w, h);
        }
        Self { size, fps: s.fps, mbps: s.mbps, hevc }
    }

    fn media_type(&self, sub: &GUID) -> Result<IMFMediaType> {
        unsafe {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, sub)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pair(self.size.0, self.size.1))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, pair(self.fps, 1))?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            Ok(t)
        }
    }
}

fn find_encoder(d3d: &ID3D11Device, sub: GUID) -> Result<IMFTransform> {
    unsafe {
        let out = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: sub };
        let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
        // with two graphics cards, it has to be the encoder on the one that has the screen
        let luid = d3d.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, std::slice::from_raw_parts((&raw const luid).cast(), size_of::<LUID>()))?;
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(&out), &attrs, &mut list, &mut n)?;
        let found: Vec<IMFActivate> = (0..n as usize).filter_map(|i| list.add(i).read()).collect();
        CoTaskMemFree(Some(list.cast()));
        for a in found {
            if let Ok(m) = a.ActivateObject() {
                return Ok(m);
            }
        }
        Err(Error::new(E_FAIL, "This graphics card has no video encoder Nexora can use"))
    }
}

impl Encoder {
    fn new(d3d: &ID3D11Device, s: Shape, store: Arc<Store>) -> Result<Self> {
        unsafe {
            let (mut token, mut mgr) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
            let mgr = mgr.unwrap();
            mgr.ResetDevice(d3d, token)?;

            let sub = if s.hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 };
            let mft = find_encoder(d3d, sub)?;
            mft.GetAttributes()?.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)?;

            if let Ok(api) = mft.cast::<ICodecAPI>() {
                // not every card knows every one of these, and video still works without
                let set = |k: &GUID, v: u32| _ = api.SetValue(k, &VARIANT::from(v));
                set(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32);
                set(&CODECAPI_AVEncCommonMeanBitRate, s.mbps * 1_000_000);
                set(&CODECAPI_AVEncCommonMaxBitRate, s.mbps * 1_500_000);
                // a full picture every second: a replay can only start on one of these
                set(&CODECAPI_AVEncMPVGOPSize, s.fps);
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0);
            }
            let out = s.media_type(&sub)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, s.mbps * 1_000_000)?;
            if !s.hevc {
                out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            }
            mft.SetOutputType(0, &out, 0)?;
            let input = s.media_type(&MFVideoFormat_NV12)?;
            mft.SetInputType(0, &input, 0)?;

            let mut pool = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut pool)?;
            let pool = IMFVideoSampleAllocatorEx::from_raw(pool);
            pool.SetDirectXManager(&mgr)?;
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            let a = a.unwrap();
            a.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
            // 50 MB each at 8K, so there not as many
            let most = if s.size.0 * s.size.1 > 4096 * 2304 { 8 } else { 24 };
            pool.InitializeSampleAllocatorEx(4, most, &a, &input)?;

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let wanted = Arc::new(Wanted::default());
            let broken = Arc::new(AtomicBool::new(false));
            let pass = Free((mft.clone(), mft.cast::<IMFMediaEventGenerator>()?));
            let (w2, b2) = (wanted.clone(), broken.clone());
            let reader = std::thread::spawn(move || {
                let pass = pass;
                let Free((mft, events)) = pass;
                if let Err(e) = read_encoder(&mft, &events, &w2, &store) {
                    crate::crash::log(&format!("encoder: {e}"));
                    b2.store(true, Release);
                }
                w2.1.notify_all();
            });
            Ok(Self { mft, pool, wanted, reader: Some(reader), broken })
        }
    }

    /// false when the encoder is still busy, and the frame has to be skipped
    fn ready(&self, wait: Duration) -> bool {
        let g = self.wanted.0.lock().unwrap();
        let (mut g, _) = self.wanted.1.wait_timeout_while(g, wait, |n| *n == 0).unwrap();
        if *g > 0 {
            *g -= 1;
            return true;
        }
        false
    }

    fn give_back(&self) {
        *self.wanted.0.lock().unwrap() += 1;
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let drained = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).is_ok();
            let r = self.reader.take().unwrap();
            let end = Instant::now() + Duration::from_secs(2);
            while drained && !r.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(2));
            }
            // this also wakes the reader up if it's still waiting
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
            let _ = self.pool.UninitializeSampleAllocator();
        }
    }
}

fn read_encoder(mft: &IMFTransform, events: &IMFMediaEventGenerator, wanted: &Wanted, store: &Store) -> Result<()> {
    unsafe {
        let mut told = false;
        loop {
            let e = events.GetEvent(MF_EVENT_FLAG_NONE)?;
            let kind = e.GetType()? as i32;
            if kind == METransformNeedInput.0 {
                *wanted.0.lock().unwrap() += 1;
                wanted.1.notify_one();
            } else if kind == METransformDrainComplete.0 {
                return Ok(());
            } else if kind == MEError.0 {
                e.GetStatus()?.ok()?;
            } else if kind == METransformHaveOutput.0 {
                let mut o = [MFT_OUTPUT_DATA_BUFFER::default()];
                let mut st = 0;
                let r = mft.ProcessOutput(0, &mut o, &mut st);
                let sample = std::mem::ManuallyDrop::take(&mut o[0].pSample);
                drop(std::mem::ManuallyDrop::take(&mut o[0].pEvents));
                if let Err(e) = r {
                    if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                        let t = mft.GetOutputAvailableType(0, 0)?;
                        mft.SetOutputType(0, &t, 0)?;
                        continue;
                    }
                    return Err(e);
                }
                let Some(s) = sample else { continue };
                let p = packet(&s, s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0)?;
                if !told {
                    // now it knows the header that players need
                    store.set_type(Kind::Video, mft.GetOutputCurrentType(0)?);
                    told = true;
                }
                store.push(Kind::Video, p);
            }
        }
    }
}

pub fn packet(s: &IMFSample, key: bool) -> Result<Packet> {
    unsafe {
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut len))?;
        let data = Arc::from(std::slice::from_raw_parts(p, len as usize));
        b.Unlock()?;
        Ok(Packet { data, at: s.GetSampleTime()?, long: s.GetSampleDuration().unwrap_or(0), key })
    }
}

#[derive(Default)]
pub struct Counts {
    pub sent: AtomicU32,
    pub skipped: AtomicU32,
}

/// runs until stop is set
pub fn run(shape: Shape, from: Pick, start: i64, store: Arc<Store>, stop: &AtomicBool, counts: &Counts, ready: impl FnOnce()) -> Result<()> {
    unsafe {
        let open = |d3d: ID3D11Device| -> Result<(ID3D11Device, Encoder)> {
            let _ = d3d.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let e = Encoder::new(&d3d, shape, store.clone())?;
            Ok((d3d, e))
        };
        // the card with the screen may have no encoder, and then the other one does it
        let (d3d, enc) = open(from.device(true)?).or_else(|e| open(crate::gfx::device(None, true)?).map_err(|_| e))?;
        // lets the few small jobs here go ahead of a game that has the card fully busy
        let _ = d3d.cast::<IDXGIDevice>()?.SetGPUThreadPriority(5);
        let ctx = d3d.GetImmediateContext()?;

        let mut source = match from {
            Pick::Pattern => Source::Pattern(pattern_texture(&d3d, from.size())?),
            Pick::Window => Source::Follow(Follow::new(&d3d, shape.fps)?),
            _ => Source::Screen(Screen::new(&d3d, shape.fps, from)?),
        };
        let mut conv = Convert::new(&d3d, from.size(), shape.size, shape.fps)?;
        ready();

        let mut task = 0;
        let boost = AvSetMmThreadCharacteristicsW(w!("Capture"), &mut task);
        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)?;
        let step = |n: i64| start + n * 10_000_000 / shape.fps as i64;
        let mut n = (now() - start) * shape.fps as i64 / 10_000_000 + 1;
        let mut held: Option<Frame> = None;

        let mut go = || -> Result<()> {
            while !stop.load(Acquire) {
                if enc.broken.load(Acquire) {
                    return Err(Error::new(E_FAIL, "The video encoder stopped"));
                }
                let left = step(n) - now();
                if left > 0 {
                    SetWaitableTimer(timer, &-left, 0, None, None, false)?;
                    WaitForSingleObject(timer, 1000);
                }
                if let Source::Follow(f) = &mut source {
                    f.look(&d3d, shape.fps);
                }
                let tex = match &source {
                    Source::Screen(s) | Source::Follow(Follow { screen: s, .. }) => {
                        // a still screen sends nothing, and then the last picture is used again
                        if let Some(f) = s.newest() {
                            held = Some(f);
                        }
                        held.as_ref().map(Frame::texture).transpose()?
                    }
                    Source::Pattern(t) => {
                        move_pattern(&ctx, t, from.size(), n);
                        Some(t.clone())
                    }
                };
                if let Some(tex) = tex {
                    if enc.ready(Duration::from_millis(4)) {
                        let mut d = D3D11_TEXTURE2D_DESC::default();
                        tex.GetDesc(&mut d);
                        if conv.from != (d.Width, d.Height) {
                            conv = Convert::new(&d3d, (d.Width, d.Height), shape.size, shape.fps)?;
                        }
                        match enc.pool.AllocateSample() {
                            Ok(sample) => {
                                let buf: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
                                let mut to: Option<ID3D11Texture2D> = None;
                                buf.GetResource(&ID3D11Texture2D::IID, (&raw mut to).cast())?;
                                conv.run(&tex, to.as_ref().unwrap(), buf.GetSubresourceIndex()?)?;
                                sample.SetSampleTime(step(n) - start)?;
                                sample.SetSampleDuration(10_000_000 / shape.fps as i64)?;
                                enc.mft.ProcessInput(0, &sample, 0)?;
                                counts.sent.fetch_add(1, Relaxed);
                            }
                            Err(_) => {
                                enc.give_back();
                                counts.skipped.fetch_add(1, Relaxed);
                            }
                        }
                    } else {
                        counts.skipped.fetch_add(1, Relaxed);
                    }
                }
                let due = (now() - start) * shape.fps as i64 / 10_000_000;
                if due > n {
                    counts.skipped.fetch_add((due - n) as u32, Relaxed);
                }
                n = due.max(n) + 1;
            }
            Ok(())
        };
        let r = go();
        let _ = CloseHandle(timer);
        if let Ok(b) = boost {
            let _ = AvRevertMmThreadCharacteristics(b);
        }
        r
    }
}

/// for measuring: returns the processor time used once it was running
pub fn try_screen(source: &str, height: u32, long: Duration, busy: impl Fn() -> u64) -> Result<(u64, String)> {
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE)? };
    let from = if source == "pattern" { Pick::Pattern } else { Pick::of(source) };
    let shape = Shape::new(from.size(), &crate::settings::Settings { video_height: height, ..Default::default() });
    let (stop, counts, store) = (AtomicBool::new(false), Counts::default(), Arc::new(Store::new(0)));
    std::thread::scope(|s| {
        let t = s.spawn(|| run(shape, from, now(), store.clone(), &stop, &counts, || ()).map_err(|e| e.message()));
        std::thread::sleep(Duration::from_secs(1));
        let (was, sent, skipped) = (busy(), counts.sent.load(Relaxed), counts.skipped.load(Relaxed));
        std::thread::sleep(long);
        let used = busy() - was;
        let text = format!("{} frames in {long:?}, {} skipped", counts.sent.load(Relaxed) - sent, counts.skipped.load(Relaxed) - skipped);
        stop.store(true, Release);
        Ok((used, format!("{text}, {:?}", t.join().unwrap())))
    })
}

fn pattern_texture(d3d: &ID3D11Device, (w, h): (u32, u32)) -> Result<ID3D11Texture2D> {
    unsafe {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            ..Default::default()
        };
        let mut t = None;
        d3d.CreateTexture2D(&d, None, Some(&mut t))?;
        Ok(t.unwrap())
    }
}

/// pure red, with a white bar that crosses once a second
fn move_pattern(ctx: &ID3D11DeviceContext, t: &ID3D11Texture2D, (w, h): (u32, u32), n: i64) {
    let x = (n as u32 * 16) % (w - 64);
    let row: Vec<u8> = (0..w).flat_map(|i| if i >= x && i < x + 64 { [255, 255, 255, 255] } else { [0, 0, 255, 255] }).collect();
    let all = row.repeat(h as usize);
    unsafe { ctx.UpdateSubresource(t, 0, None, all.as_ptr().cast(), w * 4, 0) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    #[test]
    fn sizes() {
        let hd = (1920, 1080);
        assert_eq!([0, 720, 1080, 1440, 2160, 4320].map(|h| scaled(hd, h).0), [1920, 1280, 1920, 2560, 3840, 7680]);
        assert_eq!(scaled((3440, 1440), 1080), (2580, 1080));
        assert_eq!(scaled((1365, 767), 0), (1364, 766));
        let at = |h, size| Shape::new(size, &Settings { video_height: h, ..Default::default() });
        assert!(!at(2160, hd).hevc && at(4320, hd).hevc, "H.264 can't go above 4096");
        let wide = at(4320, (3440, 1440)).size;
        assert_eq!(wide.0, 8192);
        assert!((wide.0 as f32 / wide.1 as f32 - 3440.0 / 1440.0).abs() < 0.01);
    }
    #[test]
    fn nothing_is_stretched() {
        assert_eq!(fit((1920, 1080), (1280, 720)), (0, 0, 1280, 720));
        assert_eq!(fit((800, 600), (1920, 1080)), (240, 0, 1440, 1080));
        assert_eq!(fit((1000, 200), (1920, 1080)), (0, 348, 1920, 384));
        assert_eq!(fit((1366, 768), (1920, 1080)), (0, 0, 1920, 1080), "no thin black edge");
    }
    #[test]
    fn quality() {
        assert_eq!(suggested_mbps((1920, 1080), 60, false), 30);
        assert!(suggested_mbps((1280, 720), 60, false) < 30);
        assert!((150..=300).contains(&suggested_mbps((7680, 4320), 60, true)));
    }
    /// cargo test --release -- --ignored --nocapture card
    #[test]
    #[ignore = "depends on the PC"]
    fn card() {
        println!("{:?}", screens());
        let s = Settings::default();
        let t = Instant::now();
        probe(&s);
        println!("asked in {:?}", t.elapsed());
        for h in HEIGHTS {
            let x = shape_at(h, &s);
            println!("{h}: {x:?} works {}, {} Mbps", can_encode(h, &s), suggested_mbps(x.size, 60, x.hevc));
        }
        // sizes no card should take, to see that no is ever the answer
        let d = Pick::of("").device(true).unwrap();
        for (size, hevc) in [((7680, 4320), false), ((16384, 8640), true)] {
            let x = Shape { size, fps: 60, mbps: 100, hevc };
            println!("{x:?}: {:?}", Encoder::new(&d, x, Arc::new(Store::new(0))).map(|_| ()).map_err(|e| e.message()));
        }
    }
}
