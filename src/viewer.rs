//! Watching captures inside Nexora: the player, its buttons, and fullscreen.
use crate::files::Capture;
use crate::gfx::*;
use crate::panel::{Ease, Theme, clock};
use crate::{Reach, VIEW_EVENT, Win};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, HSTRING, Interface, Result, implement, w};

#[implement(IMFMediaEngineNotify)]
struct Ear(isize);

impl IMFMediaEngineNotify_Impl for Ear_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        // comes from other threads, so it's passed on to ours
        let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), VIEW_EVENT, WPARAM(event as usize), LPARAM(0)) };
        Ok(())
    }
}

pub struct Player {
    engine: IMFMediaEngineEx,
    d3d: ID3D11Device,
    /// only once the size is known
    chain: Option<(IDXGISwapChain1, u32, u32)>,
    shown: i64,
    again: bool,
    /// the next place to jump to, once the jump going on is done
    next: Option<f64>,
    /// where it's jumping, and since when
    aim: Option<(f64, Instant)>,
}

// made on another thread, and then only used on the main one. media foundation allows both
unsafe impl Send for Player {}

impl Player {
    /// takes a moment, so it's done ahead of time and used for every clip
    pub fn new(tell: HWND) -> Result<Self> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            // its own device: the decoder works on other threads, and mustn't get in the way of our drawing
            let d3d = device(None, true)?;
            let _ = d3d.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut token, mut mgr) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
            let mgr = mgr.unwrap();
            mgr.ResetDevice(&d3d, token)?;
            let mut a = None;
            MFCreateAttributes(&mut a, 3)?;
            let a = a.unwrap();
            let ear: IMFMediaEngineNotify = Ear(tell.0 as isize).into();
            a.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &ear)?;
            a.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &mgr)?;
            a.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
            let f: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_ALL)?;
            let engine: IMFMediaEngineEx = f.CreateInstance(0, &a)?.cast()?;
            Ok(Self { engine, d3d, chain: None, shown: -1, again: false, next: None, aim: None })
        }
    }

    pub fn load(&mut self, file: &Path) -> Result<()> {
        (self.shown, self.next, self.aim) = (-1, None, None);
        unsafe {
            // opened as a file and not as an address, so any character in the name is fine
            let bytes = MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, &HSTRING::from(file))?;
            self.engine.SetSourceFromByteStream(&bytes, &BSTR::from("clip.mp4"))
        }
    }

    /// keeps jumps going one after another: starting a new one before the last is done would show nothing.
    /// true while there's more to come
    pub fn settle(&mut self) -> bool {
        let Some((_, since)) = self.aim else { return false };
        if unsafe { self.engine.IsSeeking() }.as_bool() && since.elapsed() < Duration::from_secs(2) {
            return true;
        }
        if let Some(t) = self.next.take() {
            self.jump(t);
            return true;
        }
        // the picture comes a moment after
        if since.elapsed() < Duration::from_millis(250) {
            return true;
        }
        self.aim = None;
        false
    }

    fn jump(&mut self, to: f64) {
        self.aim = Some((to, Instant::now()));
        let _ = unsafe { self.engine.SetCurrentTimeEx(to, MF_MEDIA_ENGINE_SEEK_MODE_NORMAL) };
    }

    pub fn size(&self) -> Option<(f32, f32)> {
        let (mut w, mut h) = (0, 0);
        unsafe { self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h)) }.ok()?;
        (w > 0 && h > 0).then_some((w as f32, h as f32))
    }

    pub fn play(&self, on: bool) {
        unsafe {
            if on && self.engine.IsEnded().as_bool() {
                let _ = self.engine.SetCurrentTime(0.0);
            }
            let _ = if on { self.engine.Play() } else { self.engine.Pause() };
        }
    }

    /// quiet, while something else is looked at
    fn rest(&self) {
        let _ = unsafe { self.engine.Pause() };
    }

    pub fn playing(&self) -> bool {
        unsafe { !self.engine.IsPaused().as_bool() && !self.engine.IsEnded().as_bool() }
    }

    /// seconds: now, and all of it
    pub fn time(&self) -> (f64, f64) {
        let (t, d) = unsafe { (self.engine.GetCurrentTime(), self.engine.GetDuration()) };
        // while jumping, where it's going
        let busy = self.next.is_some() || unsafe { self.engine.IsSeeking() }.as_bool();
        (self.next.or(self.aim.filter(|_| busy).map(|a| a.0)).unwrap_or(t), if d.is_finite() { d } else { 0.0 })
    }

    pub fn seek(&mut self, to: f64) {
        let to = to.clamp(0.0, (self.time().1 - 0.05).max(0.0));
        if unsafe { self.engine.IsSeeking() }.as_bool() {
            self.next = Some(to);
        } else {
            self.next = None;
            self.jump(to);
        }
    }

    pub fn volume(&self, v: u32, mute: bool) {
        unsafe {
            let _ = self.engine.SetVolume(v.min(100) as f64 / 100.0);
            let _ = self.engine.SetMuted(mute);
        }
    }

    fn copy(&self, to: &ID3D11Texture2D, w: u32, h: u32) -> Result<()> {
        let all = MFVideoNormalizedRect { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 };
        let r = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let black = MFARGB { rgbAlpha: 255, ..Default::default() };
        unsafe { self.engine.TransferVideoFrame(to, Some(&all), &r, Some(&black)) }
    }

    /// makes the picture this many real pixels big
    pub fn fit(&mut self, v: &IDCompositionVisual2, w: u32, h: u32) -> Result<()> {
        if let Some((c, ..)) = self.chain.as_ref().filter(|c| (c.1, c.2) == (w, h)) {
            unsafe { v.SetContent(c)? };
            self.again = true;
            return Ok(());
        }
        unsafe {
            let f: IDXGIFactory2 = self.d3d.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let d = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let c = f.CreateSwapChainForComposition(&self.d3d, &d, None)?;
            v.SetContent(&c)?;
            self.chain = Some((c, w, h));
            self.again = true;
            Ok(())
        }
    }

    /// shows the next picture if it's time for one. waits for the screen then, which sets the pace
    pub fn show(&mut self) -> bool {
        let Ok(at) = (unsafe { self.engine.OnVideoStreamTick() }) else { return false };
        let Some((c, w, h)) = &self.chain else { return false };
        if at == self.shown && !self.again {
            return false;
        }
        let ok = unsafe { c.GetBuffer::<ID3D11Texture2D>(0) }.and_then(|t| self.copy(&t, *w, *h)).is_ok();
        if ok {
            let _ = unsafe { c.Present(1, DXGI_PRESENT(0)) };
            (self.shown, self.again) = (at, false);
        }
        ok
    }

    /// for tests: the picture it's at, as a file
    pub fn save_picture(&self, to: &Path) -> Result<()> {
        unsafe {
            let (w, h) = self.size().unwrap_or((16.0, 16.0));
            let d = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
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
            self.copy(&t, d.Width, d.Height)?;
            crate::shot::save_texture(&self.d3d, &t, to)
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // without this it would go on playing, and hold on to the file
        let _ = unsafe { self.engine.Shutdown() };
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Do {
    Nothing,
    /// the picture itself
    Play,
    PlayButton,
    Prev,
    Next,
    Seek,
    Volume,
    Mute,
    Full,
    Favorite,
    Folder,
    Other,
    Trash,
    Close,
}

type Box4 = (f32, f32, f32, f32);

/// what the painting needs to know
pub struct Face<'a> {
    pub name: &'a str,
    pub about: &'a str,
    pub video: bool,
    pub favorite: bool,
    pub armed: bool,
    pub playing: bool,
    pub ended: bool,
    pub time: (f64, f64),
    pub volume: u32,
    pub mute: bool,
    pub full: bool,
    pub trouble: &'a str,
    /// the mouse on the seek bar, 0 to 1
    pub peek: Option<f32>,
    /// how visible the buttons are
    pub show: f32,
}

const TOP: f32 = 56.0;
const LOW: f32 = 92.0;

/// where the picture goes, in a room this big
pub fn picture_box(size: (f32, f32), room: (f32, f32), full: bool, video: bool) -> Box4 {
    let (x, y, w, h) = if full {
        (0.0, 0.0, room.0, room.1)
    } else {
        let low = if video { LOW } else { 24.0 };
        (24.0, TOP + 8.0, room.0 - 48.0, room.1 - TOP - 8.0 - low - 8.0)
    };
    let k = (w / size.0).min(h / size.1);
    let (pw, ph) = ((size.0 * k).round(), (size.1 * k).round());
    ((x + (w - pw) / 2.0).round(), (y + (h - ph) / 2.0).round(), pw, ph)
}

/// every button, its symbol and its place
fn buttons(room: (f32, f32), f: &Face) -> Vec<(Do, char, Box4)> {
    let (w, h) = room;
    let b = |d, g, x, y| (d, g, (x, y, 40.0, 40.0));
    let mut v = vec![
        b(Do::Close, '\u{E8BB}', w - 52.0, 8.0),
        b(Do::Trash, '\u{E74D}', w - 100.0, 8.0),
        b(Do::Other, '\u{E8A7}', w - 148.0, 8.0),
        b(Do::Folder, '\u{E8B7}', w - 196.0, 8.0),
        b(Do::Favorite, if f.favorite { '\u{E735}' } else { '\u{E734}' }, w - 244.0, 8.0),
    ];
    if f.video {
        let y = h - 50.0;
        let play = if f.ended { '\u{E72C}' } else if f.playing { '\u{E769}' } else { '\u{E768}' };
        v.extend([
            b(Do::Prev, '\u{E892}', w / 2.0 - 68.0, y),
            b(Do::PlayButton, play, w / 2.0 - 20.0, y),
            b(Do::Next, '\u{E893}', w / 2.0 + 28.0, y),
            b(Do::Full, if f.full { '\u{E73F}' } else { '\u{E740}' }, w - 64.0, y),
            b(Do::Mute, if f.mute || f.volume == 0 { '\u{E74F}' } else { '\u{E767}' }, w - 234.0, y),
            (Do::Volume, ' ', (w - 190.0, y, 110.0, 40.0)),
            (Do::Seek, ' ', (24.0, h - 90.0, w - 48.0, 38.0)),
        ]);
    } else {
        v.extend([
            b(Do::Prev, '\u{E76B}', 12.0, h / 2.0 - 20.0),
            b(Do::Next, '\u{E76C}', w - 52.0, h / 2.0 - 20.0),
            b(Do::Full, if f.full { '\u{E73F}' } else { '\u{E740}' }, w - 292.0, 8.0),
        ]);
    }
    v
}

pub fn hit(room: (f32, f32), f: &Face, pic: Box4, x: f32, y: f32) -> Do {
    let inside = |b: &Box4| x >= b.0 && x < b.0 + b.2 && y >= b.1 && y < b.1 + b.3;
    if let Some((d, ..)) = buttons(room, f).into_iter().find(|(_, _, b)| inside(b)) {
        return d;
    }
    let low = if f.video { LOW } else { 0.0 };
    if y < TOP || y > room.1 - low {
        return Do::Nothing;
    }
    // beside the picture nothing happens: closing there is too easy to do by accident
    if f.full || inside(&pic) { Do::Play } else { Do::Nothing }
}

pub fn paint(p: &mut Painter, th: &Theme, room: (f32, f32), f: &Face, pic: Box4, still: Option<&RefCell<Thumb>>, lit: impl Fn(Do) -> f32) {
    let (w, h) = room;
    let (x, y, pw, ph) = pic;
    let dark = Col(0.0, 0.0, 0.0, if f.full { 1.0 } else { 0.86 });
    // the video is on a layer below, so its place is left open
    p.fill(0.0, 0.0, w, y, dark);
    p.fill(0.0, y + ph, w, h - y - ph, dark);
    p.fill(0.0, y, x, ph, dark);
    p.fill(x + pw, y, w - x - pw, ph, dark);
    if let Some(t) = still
        && !p.image(t, x, y, pw, ph)
    {
        p.fill(x, y, pw, ph, dark);
    }
    if !f.trouble.is_empty() {
        p.fill(x, y, pw, ph, dark);
        p.text(f.trouble, (0.0, h / 2.0 - 30.0, w, 30.0), 18.0, 600, Align::Center, Col::white(0.95));
        p.text("The button with the arrow opens it in another app", (0.0, h / 2.0, w, 26.0), 14.0, 400, Align::Center, Col::white(0.6));
    }
    let a = f.show;
    if a <= 0.0 {
        return;
    }
    if f.full {
        p.fill(0.0, 0.0, w, TOP, Col(0.0, 0.0, 0.0, 0.6 * a));
        if f.video {
            p.fill(0.0, h - LOW, w, LOW, Col(0.0, 0.0, 0.0, 0.6 * a));
        }
    }
    let name = w - 24.0 - 310.0;
    p.text(f.name, (24.0, 8.0, name, 22.0), 16.0, 600, Align::Left, Col::white(a));
    p.text(if f.armed { "Click the bin again to remove it" } else { f.about }, (24.0, 30.0, name, 18.0), 13.0, 400, Align::Left, Col::white(0.65 * a));
    // always on dark, so the white menu's dark accent wouldn't show
    let c = if th.light { Col::white(1.0) } else { th.accent };
    let accent = Col(c.0, c.1, c.2, a);
    for (d, g, (x, y, bw, bh)) in buttons(room, f) {
        let l = lit(d);
        let cy = y + bh / 2.0;
        match d {
            Do::Seek | Do::Volume => {
                let v = if d == Do::Volume { if f.mute { 0.0 } else { f.volume as f32 / 100.0 } } else { (f.time.0 / f.time.1.max(0.01)) as f32 };
                let v = v.clamp(0.0, 1.0);
                let t = 4.0 + 2.0 * l;
                p.round(x, cy - t / 2.0, bw, t, t / 2.0, Col::white(0.25 * a));
                p.round(x, cy - t / 2.0, bw * v, t, t / 2.0, accent);
                p.dot(x + bw * v, cy, 6.0 + 3.0 * l, accent);
            }
            _ => {
                let red = d == Do::Trash && f.armed;
                p.round(x, y, bw, bh, 6.0, if red { Col(0.94, 0.23, 0.23, a) } else { Col::white(0.16 * l * a) });
                let big = if d == Do::PlayButton { 22.0 } else { 18.0 };
                let c = if d == Do::Favorite && f.favorite { Col(1.0, 0.8, 0.2, a) } else { Col::white((0.75 + 0.25 * l) * a) };
                p.icon(g, x + (bw - big) / 2.0, y + (bh - big) / 2.0, big, c);
            }
        }
    }
    if let Some(at) = f.peek {
        let x = (24.0 + (w - 48.0) * at - 34.0).clamp(8.0, w - 76.0);
        p.round(x, h - 116.0, 68.0, 24.0, 4.0, Col(0.0, 0.0, 0.0, 0.8 * a));
        p.text(&clock((f.time.1 * at as f64) as i64), (x, h - 116.0, 68.0, 23.0), 13.0, 600, Align::Center, Col::white(a));
    }
    if f.video {
        let t = format!("{} / {}", clock(f.time.0 as i64), clock(f.time.1.round() as i64));
        p.text(&t, (24.0, h - 50.0, 200.0, 40.0), 14.0, 500, Align::Left, Col::white(0.8 * a));
    }
}

/// how far along a slider x is
fn along(b: Box4, x: f32) -> f32 {
    ((x - b.0) / b.2).clamp(0.0, 1.0)
}

/// what the click wants from the rest of the app
pub enum Ask {
    Nothing,
    Turn(i32),
    Favorite,
    Folder,
    Other,
    Trash,
    Close,
    /// remember the volume
    Volume(u32),
}

pub struct Viewer {
    pub win: Win,
    under: IDCompositionVisual2,
    ui: Option<Surface>,
    player: Option<Player>,
    /// ready for the next clip, or being made
    spare: Option<Player>,
    making: Option<Receiver<Result<Player>>>,
    /// a screenshot being opened
    coming: Option<Receiver<Result<Thumb>>>,
    still: RefCell<Thumb>,
    pub file: Option<PathBuf>,
    name: String,
    about: String,
    video: bool,
    pub favorite: bool,
    screen: RECT,
    k: f32,
    left: f32,
    pub full: bool,
    hover: Do,
    lit: Vec<(Do, Ease)>,
    show: Ease,
    moved: Instant,
    mouse: LPARAM,
    peek: Option<f32>,
    drag: Option<Do>,
    /// played on after the seek bar is let go
    resume: bool,
    clicked: Option<Instant>,
    pub armed: bool,
    volume: u32,
    mute: bool,
    trouble: String,
    dirty: bool,
    drawn: Instant,
    waiting: bool,
    pub theme: Theme,
}

impl Viewer {
    pub fn new(g: &Gfx, theme: Theme) -> Result<Self> {
        let win = Win::new(g, w!("NexoraView"), Reach::Clicks)?;
        let under = unsafe { g.comp.CreateVisual()? };
        unsafe { win.root.AddVisual(&under, false, None)? };
        Ok(Self {
            win,
            under,
            ui: None,
            player: None,
            spare: None,
            making: None,
            coming: None,
            still: RefCell::new(Thumb::None),
            file: None,
            name: String::new(),
            about: String::new(),
            video: false,
            favorite: false,
            screen: RECT::default(),
            k: 1.0,
            left: 0.0,
            full: false,
            hover: Do::Nothing,
            lit: vec![],
            show: Ease { now: 1.0, goal: 1.0 },
            moved: Instant::now(),
            mouse: LPARAM(-1),
            peek: None,
            drag: None,
            resume: false,
            clicked: None,
            armed: false,
            volume: 80,
            mute: std::env::var_os("NEXORA_TEST").is_some(),
            trouble: String::new(),
            dirty: false,
            drawn: Instant::now(),
            waiting: false,
            theme,
        })
    }

    pub fn is_open(&self) -> bool {
        self.file.is_some()
    }

    /// gets a player ready, because someone is about to click a clip
    pub fn warm(&mut self) {
        if self.player.is_some() || self.spare.is_some() || self.making.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let h = self.win.h.0 as isize;
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let _ = tx.send(Player::new(HWND(h as _)));
        });
        self.making = Some(rx);
    }

    /// gives back what warm took
    pub fn cool(&mut self) {
        (self.spare, self.making) = (None, None);
    }

    fn take_player(&mut self) -> Result<Player> {
        if let Some(p) = self.player.take().or(self.spare.take()) {
            return Ok(p);
        }
        match self.making.take().and_then(|r| r.recv().ok()) {
            Some(p) => p,
            None => Player::new(self.win.h),
        }
    }

    /// left: how much of the screen the menu takes
    pub fn open(&mut self, g: &Gfx, c: &Capture, favorite: bool, volume: u32, screen: RECT, k: f32, left: f32) -> Result<()> {
        let fresh = !self.is_open();
        (self.screen, self.k, self.left) = (screen, k, left);
        unsafe { self.under.SetContent(None)? };
        // the small picture right away, until the real one is there
        self.still = RefCell::new(c.thumb.borrow().same());
        self.coming = None;
        (self.file, self.name, self.about, self.video) = (Some(c.file.clone()), c.name.clone(), c.about.clone(), c.video);
        (self.favorite, self.volume, self.armed, self.trouble, self.waiting) = (favorite, volume, false, String::new(), true);
        (self.drag, self.resume) = (None, false);
        self.wake();
        if self.ui.is_none() {
            // as big as the screen, so going fullscreen needs nothing new
            let s = g.surface((screen.right - screen.left) as u32, (screen.bottom - screen.top) as u32, k)?;
            unsafe { self.win.root.AddVisual(&s.visual, true, &self.under)? };
            self.ui = Some(s);
        }
        if c.video {
            match self.take_player().and_then(|mut p| p.load(&c.file).map(|_| p)) {
                Ok(p) => {
                    p.volume(self.volume, self.mute);
                    p.play(true);
                    self.player = Some(p);
                }
                Err(_) => self.fail(),
            }
        } else {
            if let Some(p) = self.player.take() {
                p.rest();
                self.spare = Some(p);
            }
            let (tx, rx) = channel();
            let (f, h) = (c.file.clone(), self.win.h.0 as isize);
            std::thread::spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let _ = tx.send(crate::files::picture(&f));
                let _ = unsafe { PostMessageW(Some(HWND(h as _)), VIEW_EVENT, WPARAM(0), LPARAM(0)) };
            });
            self.coming = Some(rx);
        }
        self.place(g);
        if fresh {
            let v: IDCompositionVisual3 = self.win.root.cast()?;
            unsafe {
                v.SetOpacity(&glide(&g.comp, 0.0, 1.0, 0.0, 0.2, OPEN)?)?;
                g.comp.Commit()?;
            }
        }
        Ok(())
    }

    pub fn close(&mut self, g: &Gfx) {
        if !self.is_open() {
            return;
        }
        self.win.hide();
        (self.player, self.file, self.full, self.drag) = (None, None, false, None);
        (self.still, self.coming) = (RefCell::new(Thumb::None), None);
        // the big surfaces are only kept while watching
        if let Some(s) = self.ui.take() {
            let _ = unsafe { self.win.root.RemoveVisual(&s.visual) };
        }
        unsafe {
            let _ = self.under.SetContent(None);
            let _ = g.comp.Commit();
        }
    }

    fn fail(&mut self) {
        self.trouble = "This video can't be played here".into();
        self.waiting = false;
        self.player = None;
    }

    fn room(&self) -> (f32, f32) {
        let s = self.screen;
        let w = (s.right - s.left) as f32 / self.k - if self.full { 0.0 } else { self.left };
        (w, (s.bottom - s.top) as f32 / self.k)
    }

    fn pic(&self) -> Box4 {
        let size = match (&self.player, &*self.still.borrow()) {
            (Some(p), _) => p.size(),
            (_, Thumb::Pixels(w, h, _) | Thumb::Ready(_, w, h)) => Some((*w as f32, *h as f32)),
            _ => None,
        };
        picture_box(size.unwrap_or((1920.0, 1080.0)), self.room(), self.full, self.video)
    }

    fn place(&mut self, g: &Gfx) {
        let (s, k) = (self.screen, self.k);
        let x = s.left + if self.full { 0 } else { (self.left * k) as i32 };
        self.fit();
        self.dirty = true;
        self.draw();
        let _ = unsafe { g.comp.Commit() };
        self.win.place(x, s.top, s.right - x, s.bottom - s.top, true, false);
    }

    fn fit(&mut self) {
        let (b, k) = (self.pic(), self.k);
        if let Some(p) = &mut self.player
            && p.size().is_some()
        {
            let _ = p.fit(&self.under, (b.2 * k) as u32, (b.3 * k) as u32);
            unsafe {
                let _ = self.under.SetOffsetX2(b.0 * k);
                let _ = self.under.SetOffsetY2(b.1 * k);
            }
            p.show();
        }
    }

    pub fn set_full(&mut self, g: &Gfx, on: bool) {
        if self.is_open() && self.full != on {
            self.full = on;
            self.hover = Do::Nothing;
            self.wake();
            self.place(g);
        }
    }

    fn wake(&mut self) {
        self.moved = Instant::now();
        self.show.goal = 1.0;
    }

    fn face(&self) -> Face<'_> {
        let time = self.player.as_ref().map_or((0.0, 0.0), Player::time);
        let playing = self.player.as_ref().is_some_and(Player::playing);
        Face {
            name: &self.name,
            about: &self.about,
            video: self.video,
            favorite: self.favorite,
            armed: self.armed,
            playing: playing || self.resume,
            ended: self.player.as_ref().is_some_and(|p| unsafe { p.engine.IsEnded() }.as_bool()),
            time,
            volume: self.volume,
            mute: self.mute,
            full: self.full,
            trouble: &self.trouble,
            peek: self.peek,
            show: self.show.now,
        }
    }

    fn draw(&mut self) {
        let Some(mut ui) = self.ui.take() else { return };
        let th = self.theme;
        let still = (!self.video || self.waiting && self.trouble.is_empty()).then_some(&self.still);
        let (room, pic) = (self.room(), self.pic());
        let lit = |d| self.lit.iter().find(|(e, _)| *e == d).map_or(0.0, |(_, e)| e.now);
        let _ = ui.draw(false, |p| paint(p, &th, room, &self.face(), pic, still, lit));
        self.ui = Some(ui);
        self.dirty = false;
        self.drawn = Instant::now();
    }

    /// true while it needs to be called again soon
    pub fn tick(&mut self, dt: f32) -> bool {
        if !self.is_open() {
            return false;
        }
        let playing = self.player.as_ref().is_some_and(Player::playing);
        // the buttons get out of the way in fullscreen
        let idle = self.full && playing && self.drag.is_none() && self.moved.elapsed() > Duration::from_millis(2500);
        if idle && self.show.goal > 0.0 {
            let _ = unsafe { SetCursor(None) };
        }
        self.show.goal = if idle { 0.0 } else { 1.0 };
        let mut more = self.show.step(dt, 14.0, 0.01);
        if self.hover != Do::Nothing && !self.lit.iter().any(|(d, _)| *d == self.hover) {
            self.lit.push((self.hover, Ease::default()));
        }
        for (d, e) in &mut self.lit {
            e.goal = (*d == self.hover || Some(*d) == self.drag) as u8 as f32;
            more |= e.step(dt, 28.0, 0.01);
        }
        self.lit.retain(|(_, e)| e.now > 0.0 || e.goal > 0.0);
        let mut seeking = false;
        if let Some(p) = &mut self.player {
            seeking = p.settle();
            if p.show() && self.waiting {
                self.waiting = false;
                self.dirty = true;
            }
        }
        if let Some(t) = self.coming.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.coming, self.waiting, self.dirty) = (None, false, true);
            match t {
                Ok(t) => self.still = RefCell::new(t),
                Err(_) => self.trouble = "This picture can't be opened".into(),
            }
        }
        // the bar only needs painting once it has moved about a pixel
        let pixel = self.player.as_ref().map_or(0.0, |p| p.time().1) / self.room().0 as f64;
        let clock = playing && self.show.now > 0.0 && self.drawn.elapsed().as_secs_f64() > pixel.clamp(0.033, 0.25);
        if more || clock || self.dirty {
            self.draw();
        }
        more || playing || seeking || (self.waiting && self.video) || self.drag.is_some()
    }

    pub fn event(&mut self, g: &Gfx, e: i32) {
        let Some(p) = &self.player else { return };
        // one from the clip before doesn't count
        if e == MF_MEDIA_ENGINE_EVENT_ERROR.0 && unsafe { p.engine.GetError() }.is_ok() {
            self.fail();
        } else if e == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 {
            self.fit();
            let _ = unsafe { g.comp.Commit() };
        } else if e == MF_MEDIA_ENGINE_EVENT_ENDED.0 {
            self.wake();
        }
        self.dirty = true;
    }

    pub fn toggle(&mut self) {
        if let Some(p) = &self.player {
            p.play(!p.playing());
            self.wake();
            self.dirty = true;
        }
    }

    pub fn skip(&mut self, by: f64) {
        if let Some(p) = &mut self.player {
            p.seek(p.time().0 + by);
            self.wake();
            self.dirty = true;
        }
    }

    pub fn louder(&mut self, by: i32) -> u32 {
        self.volume = (self.volume as i32 + by).clamp(0, 100) as u32;
        self.mute = false;
        self.sound();
        self.volume
    }

    pub fn flip_mute(&mut self) {
        self.mute = !self.mute;
        self.sound();
    }

    fn sound(&mut self) {
        if let Some(p) = &self.player {
            p.volume(self.volume, self.mute);
        }
        self.wake();
        self.dirty = true;
    }

    fn at(&self, l: LPARAM) -> (f32, f32) {
        ((l.0 & 0xffff) as i16 as f32 / self.k, (l.0 >> 16 & 0xffff) as i16 as f32 / self.k)
    }

    fn slide(&mut self, d: Do, x: f32) {
        let Some(b) = buttons(self.room(), &self.face()).into_iter().find(|b| b.0 == d).map(|b| b.2) else { return };
        let v = along(b, x);
        match d {
            Do::Seek => {
                if let Some(p) = &mut self.player {
                    p.seek(p.time().1 * v as f64);
                }
            }
            _ => {
                (self.volume, self.mute) = ((v * 100.0).round() as u32, false);
                self.sound();
            }
        }
        self.dirty = true;
    }

    pub fn mouse(&mut self, m: u32, l: LPARAM) -> Ask {
        let (x, y) = self.at(l);
        if m == WM_MOUSEMOVE && l == self.mouse {
            // windows repeats this without the mouse having moved
            return Ask::Nothing;
        }
        self.mouse = l;
        self.wake();
        let over = hit(self.room(), &self.face(), self.pic(), x, y);
        let peek = (over == Do::Seek || self.drag == Some(Do::Seek)).then(|| along((24.0, 0.0, self.room().0 - 48.0, 0.0), x));
        if peek != self.peek {
            (self.peek, self.dirty) = (peek, true);
        }
        match m {
            WM_MOUSEMOVE => {
                if let Some(d) = self.drag {
                    self.slide(d, x);
                } else if over != self.hover {
                    self.hover = over;
                    self.dirty = true;
                }
            }
            WM_LBUTTONDOWN if matches!(over, Do::Seek | Do::Volume) => {
                self.drag = Some(over);
                if let (Do::Seek, Some(p)) = (over, &self.player) {
                    self.resume = p.playing();
                    p.play(false);
                }
                self.slide(over, x);
            }
            WM_LBUTTONUP => {
                if let Some(d) = self.drag.take() {
                    self.slide(d, x);
                    if std::mem::take(&mut self.resume)
                        && let Some(p) = &self.player
                    {
                        p.play(true);
                    }
                    return if d == Do::Volume { Ask::Volume(self.volume) } else { Ask::Nothing };
                }
                return self.click(over);
            }
            _ => {}
        }
        Ask::Nothing
    }

    fn click(&mut self, d: Do) -> Ask {
        self.dirty = true;
        if d != Do::Trash {
            self.armed = false;
        }
        match d {
            Do::Play => {
                // twice quickly: fullscreen, and the two clicks undo each other's pause
                if self.clicked.take().is_some_and(|t| t.elapsed() < Duration::from_millis(400)) {
                    self.toggle();
                    return Ask::Turn(0);
                }
                self.clicked = Some(Instant::now());
                self.toggle();
            }
            Do::PlayButton => self.toggle(),
            Do::Mute => self.flip_mute(),
            Do::Full => return Ask::Turn(0),
            Do::Prev => return Ask::Turn(-1),
            Do::Next => return Ask::Turn(1),
            Do::Favorite => return Ask::Favorite,
            Do::Folder => return Ask::Folder,
            Do::Other => return Ask::Other,
            Do::Trash => return Ask::Trash,
            Do::Close => return Ask::Close,
            _ => {}
        }
        Ask::Nothing
    }

    pub fn is_video(&self) -> bool {
        self.video
    }

    pub fn redraw(&mut self) {
        self.dirty = true;
        self.wake();
    }

    /// lets go of the file, so it can be removed
    pub fn release(&mut self) {
        (self.player, self.spare) = (None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn face(video: bool, full: bool) -> Face<'static> {
        Face {
            name: "", about: "", video, favorite: false, armed: false, playing: true, ended: false, time: (0.0, 10.0),
            volume: 50, mute: false, full, trouble: "", peek: None, show: 1.0,
        }
    }
    #[test]
    fn pictures_keep_their_shape_and_stay_inside() {
        for size in [(1920.0, 1080.0), (1080.0, 1920.0), (3440.0, 1440.0), (64.0, 64.0)] {
            for full in [true, false] {
                let (x, y, w, h) = picture_box(size, (1408.0, 1080.0), full, true);
                assert!((w / h - size.0 / size.1).abs() < 0.01, "{size:?}");
                assert!(x >= 0.0 && y >= 0.0 && x + w <= 1408.0 && y + h <= 1080.0);
                assert!(full || (y >= TOP && y + h <= 1080.0 - LOW), "covers the buttons");
            }
        }
    }
    #[test]
    fn buttons_are_where_they_look() {
        let room = (1408.0, 1080.0);
        let pic = picture_box((1920.0, 1080.0), room, false, true);
        let f = face(true, false);
        for (d, _, b) in buttons(room, &f) {
            assert_eq!(hit(room, &f, pic, b.0 + b.2 / 2.0, b.1 + b.3 / 2.0), d);
        }
        assert_eq!(hit(room, &f, pic, 700.0, 540.0), Do::Play);
        assert_eq!(hit(room, &f, pic, 700.0, TOP + 20.0), Do::Nothing, "beside the picture");
        assert_eq!(hit(room, &face(true, true), pic, 700.0, TOP + 20.0), Do::Play, "never by accident in fullscreen");
    }
}
