#![windows_subsystem = "windows"]
//! Nexora: an overlay for recording games. See README.md.
mod audio;
mod board;
mod crash;
mod files;
mod filter;
mod gfx;
mod mixer;
mod mp4;
mod panel;
mod recorder;
mod safe;
mod settings;
mod shot;
mod stats;
mod video;
mod viewer;

use files::*;
use gfx::*;
use panel::*;
use recorder::*;
use settings::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, PWSTR, Result, w};

const WAKE: u32 = WM_APP + 1;
const TRAY: u32 = WM_APP + 2;
const OPEN_AGAIN: u32 = WM_APP + 3;
pub const VIEW_EVENT: u32 = WM_APP + 5;
const STATS_NEW: u32 = WM_APP + 4;
const MIXER_NEW: u32 = WM_APP + 6;
const T_KEYS: usize = 1;
const T_CLOCK: usize = 2;
const T_TOAST: usize = 3;
const T_HIDE: usize = 4;
const SLIDE: f32 = 0.3;
const WARN: Col = Col::hex(0xef9100);

thread_local! {
    /// windows' messages, handled one after another by the main loop
    static INBOX: RefCell<VecDeque<(HWND, u32, WPARAM, LPARAM)>> = const { RefCell::new(VecDeque::new()) };
}

extern "system" fn on_message(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEWHEEL | WM_KEYDOWN | WM_SYSKEYDOWN | WM_ACTIVATE | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_TIMER
            | WAKE | STATS_NEW | MIXER_NEW | VIEW_EVENT | TRAY | OPEN_AGAIN | WM_CLOSE => {
                INBOX.with_borrow_mut(|q| q.push_back((h, m, w, l)));
                // some of these arrive outside the queue, and this makes the loop look
                let _ = PostMessageW(None, WM_NULL, WPARAM(0), LPARAM(0));
                LRESULT(0)
            }
            WM_ENDSESSION if w.0 != 0 => {
                // windows is shutting down: let a recording finish
                INBOX.with_borrow_mut(|q| q.push_back((h, WM_CLOSE, WPARAM(1), l)));
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let _ = SetCursor(LoadCursorW(None, IDC_ARROW).ok());
                LRESULT(1)
            }
            WM_ERASEBKGND => LRESULT(1),
            // a click on the player must not take the keyboard from the menu, which would close both
            WM_MOUSEACTIVATE if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0 => LRESULT(MA_NOACTIVATE as isize),
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

/// what clicks on a window do
#[derive(PartialEq)]
pub enum Reach {
    /// takes the keyboard too
    All,
    Clicks,
    /// they go to whatever is behind it
    Through,
}

/// a window with nothing of its own: only what the compositor puts there
pub struct Win {
    pub h: HWND,
    target: Option<IDCompositionTarget>,
    pub root: IDCompositionVisual2,
}

impl Win {
    fn new(g: &Gfx, class: PCWSTR, reach: Reach) -> Result<Self> {
        unsafe {
            let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
            if reach != Reach::All {
                ex |= WS_EX_NOACTIVATE;
            }
            if reach == Reach::Through {
                ex |= WS_EX_TRANSPARENT | WS_EX_LAYERED;
            }
            let me = GetModuleHandleW(None)?.into();
            let h = CreateWindowExW(ex, class, w!("Nexora"), WS_POPUP, 0, 0, 1, 1, None, None, Some(me), None)?;
            // stays out of recordings and screenshots, ours and everyone else's
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            let target = g.comp.CreateTargetForHwnd(h, true)?;
            let root = g.comp.CreateVisual()?;
            target.SetRoot(&root)?;
            Ok(Self { h, target: Some(target), root })
        }
    }

    fn place(&self, x: i32, y: i32, w: i32, h: i32, show: bool, focus: bool) {
        unsafe {
            let mut f = SWP_NOOWNERZORDER;
            if !focus {
                f |= SWP_NOACTIVATE;
            }
            if show {
                f |= SWP_SHOWWINDOW;
            }
            let _ = SetWindowPos(self.h, Some(HWND_TOPMOST), x, y, w, h, f);
        }
    }

    fn hide(&self) {
        let _ = unsafe { ShowWindow(self.h, SW_HIDE) };
    }
}

/// a slide that can be turned around halfway
struct Slide {
    from: f32,
    to: f32,
    at: Instant,
    curve: [f32; 4],
}

impl Slide {
    fn still(at: f32) -> Self {
        Self { from: at, to: at, at: Instant::now(), curve: OPEN }
    }
    fn now(&self) -> f32 {
        self.from + (self.to - self.from) * bezier(self.curve, self.at.elapsed().as_secs_f32() / SLIDE)
    }
    fn go(&mut self, g: &Gfx, v: &IDCompositionVisual2, to: f32, curve: [f32; 4], scale: f32) -> Result<()> {
        *self = Self { from: self.now(), to, at: Instant::now(), curve };
        unsafe { v.SetOffsetX(&glide(&g.comp, self.from * scale, to * scale, 0.0, SLIDE, curve)?) }
    }
}

/// one page on top of another. the first is the main menu and never leaves
struct Layer {
    face: Surface,
    view: View,
    slide: Slide,
}

/// main menu, settings, one of the settings pages
const LAYERS: usize = 3;

struct Menu {
    win: Win,
    layers: Vec<Layer>,
    depth: usize,
    open: bool,
    slide: Slide,
    before: HWND,
    moving: bool,
    last: Instant,
    mouse: LPARAM,
    drag: Option<Knob>,
}

struct Toast {
    win: Win,
    text: Surface,
    green: Surface,
    leaving: bool,
}

struct App {
    g: Gfx,
    set: Settings,
    rec: Recorder,
    news: Receiver<News>,
    tell: Sender<News>,
    menu: Menu,
    toast: Toast,
    sign: (Win, Surface),
    /// 0 not ours, 1 the real one, 2 the one with ctrl added
    keys: [u8; KEYS],
    screen: RECT,
    scale: f32,
    captures: Vec<Capture>,
    /// goes up when the gallery is opened again, so old picture loaders stop
    loading: Arc<AtomicU32>,
    kind: i32,
    armed: Option<usize>,
    binding: Option<usize>,
    startup: bool,
    board: (Win, Surface),
    /// how big its surface is, in real pixels
    board_size: (u32, u32),
    /// what the statistics thread has to read
    want: Arc<Mutex<Vec<stats::Stat>>>,
    lines: Arc<Mutex<Vec<stats::Line>>>,
    /// stops the thread that reads the statistics
    watching: Option<Arc<AtomicBool>>,
    frames: Arc<stats::Frames>,
    viewer: viewer::Viewer,
    viewed: Instant,
    viewing: bool,
    /// the gallery was already told about this capture
    fresh: bool,
    /// only while the mixer page is open
    mixer: Option<mixer::Mixer>,
    apps: Vec<mixer::App>,
    screens: Vec<(String, String)>,
    heights: Vec<u32>,
    crashed: Option<String>,
}

fn main_screen() -> (RECT, f32) {
    unsafe {
        let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut i);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (i.rcMonitor, x as f32 / 96.0)
    }
}

impl Menu {
    fn new(g: &Gfx, screen: RECT, k: f32) -> Result<Self> {
        let win = Win::new(g, w!("NexoraMenu"), Reach::All)?;
        unsafe { win.root.SetOffsetX2(-WIDTH * k)? };
        Ok(Self {
            layers: Self::layers(g, &win, screen, k)?,
            win,
            depth: 0,
            open: false,
            slide: Slide::still(-WIDTH),
            before: HWND::default(),
            moving: false,
            last: Instant::now(),
            mouse: LPARAM(-1),
            drag: None,
        })
    }

    fn layers(g: &Gfx, win: &Win, screen: RECT, k: f32) -> Result<Vec<Layer>> {
        let (w, h) = ((WIDTH * k) as u32, (screen.bottom - screen.top) as u32);
        let mut v: Vec<Layer> = vec![];
        for i in 0..LAYERS {
            let face = g.surface(w, h, k)?;
            let at = if i == 0 { 0.0 } else { -WIDTH };
            unsafe {
                match v.last() {
                    Some(l) => win.root.AddVisual(&face.visual, true, &l.face.visual)?,
                    None => win.root.AddVisual(&face.visual, false, None)?,
                }
                face.visual.SetOffsetX2(at * k)?;
            }
            v.push(Layer { face, view: View::new(Page::Main, h as f32 / k), slide: Slide::still(at) });
        }
        Ok(v)
    }

    fn top(&mut self) -> &mut View {
        &mut self.layers[self.depth].view
    }
}

impl Toast {
    fn new(g: &Gfx, k: f32) -> Result<Self> {
        unsafe {
            let win = Win::new(g, w!("NexoraToast"), Reach::Through)?;
            let (w, h) = ((TOAST.0 * k) as u32, (TOAST.1 * k) as u32);
            let (text, green) = (g.surface(w, h, k)?, g.surface(w, h, k)?);
            win.root.AddVisual(&text.visual, false, None)?;
            win.root.AddVisual(&green.visual, true, &text.visual)?;
            Ok(Self { win, text, green, leaving: false })
        }
    }

    /// green slides in, then pulls back to a thin edge and uncovers the text. leaving is the same backwards
    fn play(&mut self, g: &Gfx, k: f32, leaving: bool) -> Result<()> {
        const T: f32 = 0.25;
        let (w, edge) = (TOAST.0 * k, 5.0 * k);
        unsafe {
            let clip = g.comp.CreateRectangleClip()?;
            clip.SetLeft2(0.0)?;
            clip.SetTop2(0.0)?;
            clip.SetBottom2(TOAST.1 * k)?;
            if leaving {
                clip.SetRight(&glide(&g.comp, edge, w, 0.0, T, OPEN)?)?;
                self.win.root.SetOffsetX(&glide(&g.comp, 0.0, w, T, T, CLOSE)?)?;
            } else {
                clip.SetRight(&glide(&g.comp, w, edge, T, T, OPEN)?)?;
                self.win.root.SetOffsetX(&glide(&g.comp, w, 0.0, 0.0, T, OPEN)?)?;
            }
            self.green.visual.SetClip(&clip)?;
            g.comp.Commit()
        }
    }
}

fn timer(h: HWND, id: usize, ms: Option<u32>) {
    unsafe {
        match ms {
            Some(ms) => _ = SetTimer(Some(h), id, ms, None),
            None => _ = KillTimer(Some(h), id),
        }
    }
}

impl App {
    fn new() -> Result<Self> {
        let g = Gfx::new()?;
        let (screen, scale) = main_screen();
        let menu = Menu::new(&g, screen, scale)?;
        let toast = Toast::new(&g, scale)?;
        let sign = Self::small(&g, SIGN, scale)?;
        let board = Self::small(&g, (1.0, 1.0), scale)?;
        let (tell, news) = channel();
        let rec = Recorder::new(teller(tell.clone(), menu.win.h), false);
        let set = Settings::load();
        let viewer = viewer::Viewer::new(&g, Theme::of(&set))?;
        let mut a = App {
            viewer, viewed: Instant::now(), viewing: false, fresh: false, mixer: None, apps: vec![], screens: vec![], heights: vec![], crashed: None, g, set, rec, news, tell, menu, toast, sign, keys: [0; KEYS], screen, scale, captures: vec![],
            loading: Default::default(), kind: 0, armed: None, binding: None, startup: starts_with_windows(), board,
            board_size: (0, 0), want: Default::default(),
            lines: Default::default(), watching: None, frames: Arc::new(stats::Frames::new()?),
        };
        a.claim_keys();
        timer(a.menu.win.h, T_KEYS, Some(3000));
        a.tray(NIM_ADD);
        a.rec.apply(&a.set);
        a.show_filter();
        a.look(true);
        a.watch();
        a.refresh();
        Ok(a)
    }

    /// a little window that clicks go through
    fn small(g: &Gfx, size: (f32, f32), k: f32) -> Result<(Win, Surface)> {
        let w = Win::new(g, w!("NexoraToast"), Reach::Through)?;
        let s = g.surface((size.0 * k) as u32, (size.1 * k) as u32, k)?;
        unsafe { w.root.AddVisual(&s.visual, false, None)? };
        Ok((w, s))
    }

    fn theme(&self) -> Theme {
        Theme::of(&self.set)
    }

    fn all_keys(&self) -> [Key; KEYS] {
        self.set.keys.list()
    }

    fn drop_keys(&mut self) {
        for i in 0..KEYS as i32 {
            for id in [i, i + 100] {
                let _ = unsafe { UnregisterHotKey(Some(self.menu.win.h), id) };
            }
        }
        self.keys = [0; KEYS];
    }

    /// done waiting for new keys, or never mind
    fn unbind(&mut self) {
        if self.binding.take().is_some() {
            self.claim_keys();
            self.refresh();
        }
    }

    /// a key pressed while a shortcut waits for its new keys
    fn bind(&mut self, i: usize, vk: u32) {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let k = Key::new(down(VK_CONTROL), down(VK_MENU), down(VK_SHIFT), vk);
        let bare = !k.ctrl && !k.alt && !k.shift;
        match VIRTUAL_KEY(vk as u16) {
            // still holding down the first part of it
            VK_CONTROL | VK_MENU | VK_SHIFT | VK_LWIN | VK_RWIN | VK_CAPITAL => return,
            VK_ESCAPE if bare => return self.unbind(),
            // the menu keeps its shortcut, or there'd be no way in
            VK_DELETE | VK_BACK if bare && i == 0 => {
                return self.say('\u{E7BA}', "The menu needs a shortcut", "Pick other keys instead", WARN);
            }
            VK_DELETE | VK_BACK if bare => *self.set.keys.at(i) = Key::new(false, false, false, 0),
            _ if !k.ctrl && !k.alt && !(0x70..=0x87).contains(&vk) => {
                return self.say('\u{E7BA}', "Add Ctrl or Alt", "Or you'd set it off by typing", WARN);
            }
            _ if self.all_keys().iter().enumerate().any(|(j, o)| j != i && *o == k) => {
                return self.say('\u{E7BA}', "Already in use", &format!("{} does something else", k.label()), WARN);
            }
            _ => *self.set.keys.at(i) = k,
        }
        self.set.save();
        self.unbind();
    }

    /// another overlay may hold the real shortcuts. then use them with ctrl, and keep trying for the real ones
    fn claim_keys(&mut self) -> bool {
        let h = Some(self.menu.win.h);
        let mut new = false;
        // while picking new keys, the old ones have to stay quiet
        if self.binding.is_some() {
            return false;
        }
        for (i, k) in self.all_keys().into_iter().enumerate() {
            if k.vk == 0 {
                continue;
            }
            let reg = |id: i32, k: Key| unsafe {
                let mut m = MOD_NOREPEAT;
                for (on, f) in [(k.ctrl, MOD_CONTROL), (k.alt, MOD_ALT), (k.shift, MOD_SHIFT)] {
                    if on {
                        m |= f;
                    }
                }
                RegisterHotKey(h, id, m, k.vk).is_ok()
            };
            if self.keys[i] != 1 && reg(i as i32, k) {
                if self.keys[i] == 2 {
                    let _ = unsafe { UnregisterHotKey(h, i as i32 + 100) };
                }
                self.keys[i] = 1;
                new = true;
            }
            if self.keys[i] == 0 && reg(i as i32 + 100, k.fallback()) {
                self.keys[i] = 2;
                new = true;
            }
        }
        new
    }

    fn shown(&mut self) -> Shown {
        let all = self.all_keys();
        Shown {
            set: self.set.clone(),
            startup: self.startup,
            keys: std::array::from_fn(|i| match self.keys[i] {
                0 => None,
                1 => Some(all[i]),
                _ => Some(all[i].fallback()),
            }),
            recording: self.rec.recording().map(|t| t / 10_000_000),
            captures: std::mem::take(&mut self.captures),
            binding: self.binding,
            kind: self.kind,
            armed: self.armed,
            frames: self.frames.running(),
            apps: std::mem::take(&mut self.apps),
            screens: self.screens.clone(),
            crashed: self.crashed.clone(),
        }
    }

    /// runs f with what the menu shows
    fn with<T>(&mut self, f: impl FnOnce(&mut Self, &Shown) -> T) -> T {
        let mut s = self.shown();
        let r = f(self, &s);
        self.captures = std::mem::take(&mut s.captures);
        self.apps = std::mem::take(&mut s.apps);
        r
    }

    fn tray(&self, what: NOTIFY_ICON_MESSAGE) {
        unsafe {
            let me = GetModuleHandleW(None).unwrap_or_default();
            let mut d = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.menu.win.h,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: TRAY,
                hIcon: LoadIconW(Some(me.into()), PCWSTR(1 as _)).unwrap_or_default(),
                ..Default::default()
            };
            for (a, b) in d.szTip.iter_mut().zip("Nexora".encode_utf16()) {
                *a = b;
            }
            let _ = Shell_NotifyIconW(what, &d);
        }
    }

    fn tray_menu(&mut self) {
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(m, MF_STRING, 1, w!("Open"));
            let _ = AppendMenuW(m, MF_STRING, 2, w!("Quit Nexora"));
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            // without this the menu wouldn't close when clicking elsewhere
            let _ = SetForegroundWindow(self.toast.win.h);
            let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, self.toast.win.h, None);
            let _ = DestroyMenu(m);
            match r.0 {
                1 => self.open(),
                2 => PostQuitMessage(0),
                _ => {}
            }
        }
    }

    fn open(&mut self) {
        unsafe {
            let m = &mut self.menu;
            timer(m.win.h, T_HIDE, None);
            if m.open {
                return;
            }
            m.open = true;
            let f = GetForegroundWindow();
            if f != m.win.h {
                m.before = f;
            }
            m.last = Instant::now();
            self.screens = video::screens();
            self.load_gallery(STRIP);
            // painted before it moves, so the first frame is already the finished menu
            self.paint(false);
            let (k, s) = (self.scale, self.screen);
            let m = &mut self.menu;
            let _ = m.slide.go(&self.g, &m.win.root, 0.0, OPEN, k);
            m.win.place(s.left, s.top, (WIDTH * k) as i32, s.bottom - s.top, true, true);
            let _ = self.g.comp.Commit();
            let _ = SetForegroundWindow(m.win.h);
            // games lock the mouse to themselves
            let _ = ClipCursor(None);
            timer(m.win.h, T_CLOCK, Some(500));
        }
    }

    fn close(&mut self, give_back: bool) {
        let m = &mut self.menu;
        if !m.open {
            return;
        }
        m.open = false;
        self.mixer = None;
        self.viewer.close(&self.g);
        self.viewing = false;
        m.layers.iter_mut().for_each(|l| _ = l.view.point(Act::None));
        let _ = m.slide.go(&self.g, &m.win.root, -WIDTH, CLOSE, self.scale);
        unsafe {
            let _ = self.g.comp.Commit();
            timer(m.win.h, T_CLOCK, None);
            timer(m.win.h, T_HIDE, Some((SLIDE * 1000.0) as u32 + 20));
            if give_back && !m.before.is_invalid() {
                let _ = SetForegroundWindow(m.before);
            }
        }
        self.end_drag();
        self.unbind();
    }

    /// opens a page on top, or with None goes back one
    fn go(&mut self, p: Option<Page>) {
        if p == Some(Page::Gallery) {
            self.viewer.warm();
            self.load_gallery(usize::MAX);
        }
        // reads the volumes only while they can be seen
        self.mixer = (p == Some(Page::Mixer)).then(|| {
            let h = self.menu.win.h.0 as isize;
            mixer::Mixer::start(move || _ = unsafe { PostMessageW(Some(HWND(h as _)), MIXER_NEW, WPARAM(0), LPARAM(0)) })
        });
        let tall = (self.screen.bottom - self.screen.top) as f32 / self.scale;
        let m = &mut self.menu;
        m.top().point(Act::None);
        let (i, to, curve) = match p {
            Some(p) => {
                m.depth = (m.depth + 1).min(LAYERS - 1);
                m.layers[m.depth].view = View::new(p, tall);
                (m.depth, 0.0, OPEN)
            }
            None if m.depth == 0 => return,
            None => {
                m.depth -= 1;
                (m.depth + 1, -WIDTH, CLOSE)
            }
        };
        self.paint(false);
        let l = &mut self.menu.layers[i];
        let _ = l.slide.go(&self.g, &l.face.visual, to, curve, self.scale);
        let _ = unsafe { self.g.comp.Commit() };
    }

    /// wait: pace to the screen, for animations
    fn paint(&mut self, wait: bool) {
        self.with(|a, s| {
            let m = &mut a.menu;
            let dt = if m.moving { m.last.elapsed().as_secs_f32().min(0.05) } else { 0.003 };
            m.last = Instant::now();
            let depth = m.depth;
            // the pages underneath can still be seen until the top one has covered them
            if depth > 0 && m.layers[depth].slide.now() < 0.0 {
                for l in &mut m.layers[..depth] {
                    l.view.tick(s, 1.0);
                    let _ = l.face.draw(false, |p| l.view.paint(p, s));
                }
            }
            let l = &mut m.layers[depth];
            let more = l.view.tick(s, dt);
            m.moving = more && m.open;
            if let Err(e) = l.face.draw(wait, |p| l.view.paint(p, s)) {
                crate::crash::log(&format!("paint: {e}"));
                m.moving = false;
            }
        });
    }

    /// asks the graphics card what it can do, and at the start finishes what a crash left behind
    fn look(&self, first: bool) {
        let (s, tell, h) = (self.set.clone(), self.tell.clone(), self.menu.win.h.0 as isize);
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let send = |n| {
                let _ = tell.send(n);
                let _ = unsafe { PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0)) };
            };
            video::probe(&s);
            send(News::Heights(video::HEIGHTS[1..].iter().copied().filter(|v| video::can_encode(*v, &s)).collect()));
            if first {
                let found: Vec<_> = [s.folder.clone()].into_iter().chain(safe::fallbacks()).flat_map(|f| recorder::recover(&f)).collect();
                if !found.is_empty() {
                    send(News::Recovered(found));
                }
            }
        });
    }

    /// looks what's in the folder, away from the main thread, and gets small pictures of the first few
    fn load_gallery(&mut self, few: usize) {
        let mine = self.loading.fetch_add(1, AcqRel) + 1;
        let (loading, tell, h) = (self.loading.clone(), self.tell.clone(), self.menu.win.h.0 as isize);
        let (folder, loved) = (self.set.folder.clone(), self.set.favorites.clone());
        let have: Vec<PathBuf> = self.captures.iter().filter(|c| !matches!(*c.thumb.borrow(), Thumb::None)).map(|c| c.file.clone()).collect();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let send = |n| {
                let _ = tell.send(n);
                let _ = unsafe { PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0)) };
            };
            let all = captures(&folder, &loved);
            let list: Vec<(PathBuf, bool)> = all.iter().take(few).filter(|c| !have.contains(&c.file)).map(|c| (c.file.clone(), c.video)).collect();
            send(News::Captures(mine, all));
            for (f, video) in list {
                if loading.load(Acquire) != mine {
                    return;
                }
                if let Ok(t) = thumb(&f) {
                    let secs = if video { seconds(&f) } else { None };
                    send(News::Thumb(f, t, secs));
                }
            }
        });
    }

    fn got_captures(&mut self, mut new: Vec<Capture>) {
        // keep the pictures that were already loaded
        for old in self.captures.drain(..) {
            if let Some(c) = new.iter_mut().find(|c| c.file == old.file) {
                (c.thumb, c.secs) = (old.thumb, old.secs);
            }
        }
        self.captures = new;
        self.armed = None;
        self.menu.moving = self.menu.open;
    }

    /// shows a capture big, next to the menu
    fn view(&mut self, i: usize) {
        let Some(c) = self.captures.get(i) else { return };
        let loved = self.set.favorites.contains(&c.file);
        self.viewer.theme = Theme::of(&self.set);
        if let Err(e) = self.viewer.open(&self.g, c, loved, self.set.volume, self.screen, self.scale, WIDTH) {
            crate::crash::log(&format!("viewer: {e}"));
            self.viewer.close(&self.g);
        }
        self.viewed = Instant::now();
        self.viewing = self.viewer.is_open();
    }

    /// the one before or after, out of the ones the gallery shows
    fn view_next(&mut self, by: i32) {
        // the strip on the main page has everything
        let kind = if self.menu.layers[self.menu.depth].view.page == Page::Gallery { self.kind } else { 0 };
        let list: Vec<usize> = (0..self.captures.len()).filter(|i| in_kind(&self.captures[*i], &self.set, kind)).collect();
        let at = list.iter().position(|i| Some(&self.captures[*i].file) == self.viewer.file.as_ref());
        let next = match at {
            Some(n) => n as i32 + by,
            None => 0,
        };
        if next >= 0
            && let Some(i) = list.get(next as usize)
        {
            self.view(*i);
        }
    }

    fn love(&mut self, f: PathBuf) {
        let l = &mut self.set.favorites;
        match l.iter().position(|o| *o == f) {
            Some(i) => _ = l.remove(i),
            None => l.push(f.clone()),
        }
        if self.viewer.file.as_ref() == Some(&f) {
            self.viewer.favorite = l.contains(&f);
            self.viewer.redraw();
        }
        self.set.save();
        self.menu.moving = self.menu.open;
    }

    fn remove(&mut self, f: &Path) {
        if recycle(f) {
            self.captures.retain(|c| c.file != f);
            self.set.favorites.retain(|o| o != f);
            self.set.save();
            self.with(|a, s| a.menu.top().wheel(s, 0.0));
            let c = self.theme().ink(0.7);
            self.say('\u{E74D}', "Moved to the recycle bin", "", c);
        }
        self.menu.moving = self.menu.open;
    }

    fn view_ask(&mut self, q: viewer::Ask) {
        use viewer::Ask;
        let Some(f) = self.viewer.file.clone() else { return };
        match q {
            Ask::Nothing => {}
            Ask::Turn(0) => self.viewer.set_full(&self.g, !self.viewer.full),
            Ask::Turn(by) => self.view_next(by),
            Ask::Favorite => self.love(f),
            Ask::Folder => {
                self.close(false);
                point_at(&f);
            }
            Ask::Other => {
                self.close(false);
                launch(&f);
            }
            Ask::Trash if !self.viewer.armed => {
                self.viewer.armed = true;
                self.viewer.redraw();
            }
            Ask::Trash => {
                // on to a neighbor, so tidying up goes quickly
                self.viewer.release();
                self.view_next(1);
                if self.viewer.file.as_ref() == Some(&f) {
                    self.view_next(-1);
                }
                if self.viewer.file.as_ref() == Some(&f) {
                    self.viewer.close(&self.g);
                }
                self.remove(&f);
            }
            Ask::Close => self.viewer.close(&self.g),
            Ask::Volume(v) => {
                self.set.volume = v;
                self.set.save();
            }
        }
    }

    fn view_key(&mut self, k: VIRTUAL_KEY) {
        use viewer::Ask;
        let v = &mut self.viewer;
        let video = v.is_video();
        match k {
            VK_ESCAPE if v.full => v.set_full(&self.g, false),
            VK_ESCAPE | VK_BACK => v.close(&self.g),
            VK_SPACE => v.toggle(),
            VK_LEFT if video => v.skip(-5.0),
            VK_RIGHT if video => v.skip(5.0),
            VK_LEFT | VK_PRIOR => self.view_next(-1),
            VK_RIGHT | VK_NEXT => self.view_next(1),
            VK_UP | VK_DOWN => {
                let n = v.louder(if k == VK_UP { 5 } else { -5 });
                self.view_ask(Ask::Volume(n));
            }
            VK_F | VK_RETURN => self.view_ask(Ask::Turn(0)),
            VK_M => v.flip_mute(),
            VK_S => self.view_ask(Ask::Favorite),
            VK_DELETE => self.view_ask(Ask::Trash),
            _ => {}
        }
    }

    /// moves the player on. called for every turn of the main loop
    fn view_tick(&mut self) {
        let dt = self.viewed.elapsed().as_secs_f32().min(0.05);
        self.viewed = Instant::now();
        self.viewing = self.viewer.tick(dt);
    }

    fn show_filter(&mut self) {
        let f = self.set.filter_on.then_some(self.set.filter);
        if !filter::show(f) && f.is_some() {
            self.set.filter_on = false;
            self.say('\u{E7BA}', "Filter didn't work", "Is Windows Magnifier open?", WARN);
        }
    }

    /// starts or stops the statistics to match the settings
    fn watch(&mut self) {
        if *self.want.lock().unwrap() != self.set.stats_items {
            *self.want.lock().unwrap() = self.set.stats_items.clone();
        }
        if self.set.stats && self.watching.is_none() {
            if self.set.fps_on && !self.frames.running() && self.set.stats_items.iter().any(|t| t.from_frames()) {
                let f = self.frames.clone();
                std::thread::spawn(move || f.start_quietly());
            }
            let stop = Arc::new(AtomicBool::new(false));
            let h = self.menu.win.h.0 as isize;
            stats::watch(stop.clone(), self.lines.clone(), self.frames.clone(), self.want.clone(), move || {
                let _ = unsafe { PostMessageW(Some(HWND(h as _)), STATS_NEW, WPARAM(0), LPARAM(0)) };
            });
            self.watching = Some(stop);
        } else if !self.set.stats
            && let Some(s) = self.watching.take()
        {
            s.store(true, Release);
            self.board.0.hide();
        }
    }

    fn show_stats(&mut self) {
        let lines = self.lines.lock().unwrap().clone();
        if self.watching.is_none() || lines.is_empty() {
            return self.board.0.hide();
        }
        let (th, k) = (self.theme(), self.scale);
        let size = board::size(&lines, &self.set, (self.screen.right - self.screen.left) as f32 / k - 24.0);
        let px = ((size.0 * k).ceil() as u32, (size.1 * k).ceil() as u32);
        if self.board_size != px {
            let Ok(s) = self.g.surface(px.0, px.1, k) else { return };
            unsafe {
                let _ = self.board.0.root.RemoveAllVisuals();
                let _ = self.board.0.root.AddVisual(&s.visual, false, None);
            }
            (self.board.1, self.board_size) = (s, px);
        }
        let _ = self.board.1.draw(false, |p| board::paint(p, &th, &self.set, &lines, size));
        let _ = unsafe { self.g.comp.Commit() };
        // makes room for the indicator when they share a corner
        let sign = self.set.indicator && (self.set.replay_on || self.rec.recording().is_some()) && self.set.sign_place == self.set.stats_place;
        let at = self.corner(self.set.stats_place, size, if sign { 40.0 } else { 0.0 });
        self.board.0.place(at.0, at.1, at.2, at.3, true, false);
    }

    /// where something of this size goes in a corner, in real pixels
    fn corner(&self, c: usize, size: (f32, f32), aside: f32) -> (i32, i32, i32, i32) {
        let (k, s) = (self.scale, self.screen);
        let (w, h, gap, aside) = ((size.0 * k) as i32, (size.1 * k) as i32, (12.0 * k) as i32, (aside * k) as i32);
        let x = match c {
            0 | 3 => s.left + gap,
            4 | 5 => (s.left + s.right - w) / 2,
            _ => s.right - w - gap,
        };
        let y = if matches!(c, 0 | 1 | 4) { s.top + gap + aside } else { s.bottom - h - gap - aside };
        (x, y, w, h)
    }

    fn end_drag(&mut self) {
        if self.menu.drag.take().is_some() {
            let _ = unsafe { ReleaseCapture() };
            self.set.save();
        }
    }

    fn turn_knob(&mut self, k: Knob, v: f32) {
        if let Knob::Hear(i) = k {
            k.set(&mut self.set, &mut self.apps, v);
            if let (Some(m), Some(a)) = (&self.mixer, self.apps.get(i)) {
                m.set_volume((i > 0).then_some(a.exe.as_str()), a.vol);
            }
            self.menu.moving = self.menu.open;
            return;
        }
        let old = self.set.clone();
        k.set(&mut self.set, &mut self.apps, v);
        if self.set == old {
            return;
        }
        match k {
            Knob::SoundVol | Knob::MicVol | Knob::Rec(_) => self.rec.apply(&self.set),
            Knob::StatsBack | Knob::StatsSize => self.show_stats(),
            _ => {
                // so it can be seen while choosing
                self.set.filter_on = true;
                self.show_filter();
            }
        }
        self.menu.moving = self.menu.open;
    }

    /// brings the menu and the little sign up to date
    fn refresh(&mut self) {
        if self.menu.open {
            self.menu.moving = true;
        }
        let (replay, rec) = (self.set.replay_on, self.rec.recording().is_some());
        let th = self.theme();
        let at = self.corner(self.set.sign_place, SIGN, 0.0);
        let left = matches!(self.set.sign_place, 0 | 3);
        let (win, face) = &mut self.sign;
        if self.set.indicator && (replay || rec) {
            let _ = face.draw(false, |p| paint_sign(p, &th, replay, rec, left));
            let _ = unsafe { self.g.comp.Commit() };
            win.place(at.0, at.1, at.2, at.3, true, false);
        } else {
            win.hide();
        }
        self.show_stats();
    }

    fn say(&mut self, icon: char, text: &str, sub: &str, c: Col) {
        if !self.set.notifications {
            return;
        }
        let (k, s, th) = (self.scale, self.screen, self.theme());
        let t = &mut self.toast;
        t.leaving = false;
        let _ = t.green.draw(false, |p| p.fill(0.0, 0.0, TOAST.0, TOAST.1, th.accent));
        if t.text.draw(false, |p| paint_toast(p, &th, icon, text, sub, c)).and_then(|_| t.play(&self.g, k, false)).is_ok() {
            let (w, h) = ((TOAST.0 * k) as i32, (TOAST.1 * k) as i32);
            t.win.place(s.right - w, s.top + (105.0 * k) as i32, w, h, true, false);
            timer(t.win.h, T_TOAST, Some(3500));
        }
    }

    fn keys_label(&self, i: usize) -> String {
        let k = self.all_keys()[i];
        if self.keys[i] == 2 { k.fallback().label() } else { k.label() }
    }

    fn act(&mut self, a: Act) {
        let old = self.set.clone();
        let busy = self.rec.recording().is_some();
        let (accent, dim) = (self.theme().accent, self.theme().ink(0.7));
        self.unbind();
        let armed = self.armed.take();
        let s = &mut self.set;
        match a {
            Act::None => return,
            Act::Close => return self.close(true),
            Act::Back => return self.go(None),
            Act::Go(p) => return self.go(Some(p)),
            Act::Shot => return self.screenshot(),
            Act::Record => return self.record(),
            Act::Save => return self.save_replay(),
            Act::Folder => {
                let _ = std::fs::create_dir_all(&s.folder);
                let f = s.folder.clone();
                self.close(false);
                return launch(&f);
            }
            Act::Open(i) => return self.view(i),
            Act::Favorite(i) => {
                if let Some(f) = self.captures.get(i).map(|c| c.file.clone()) {
                    self.love(f);
                }
                return;
            }
            Act::Trash(i) => {
                if armed != Some(i) {
                    self.armed = Some(i);
                    self.menu.moving = self.menu.open;
                } else if let Some(f) = self.captures.get(i).map(|c| c.file.clone()) {
                    if self.viewer.file.as_ref() == Some(&f) {
                        self.viewer.close(&self.g);
                    }
                    self.remove(&f);
                }
                return;
            }
            Act::Strip(d) => {
                self.with(|a, s| a.menu.top().move_strip(s, d));
                self.menu.moving = self.menu.open;
                return;
            }
            Act::PickFolder => {
                let (now, tell, h) = (s.folder.clone(), self.tell.clone(), self.menu.win.h.0 as isize);
                self.close(false);
                std::thread::spawn(move || {
                    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                    if let Some(f) = pick_folder(&now) {
                        let _ = tell.send(News::Folder(f));
                        let _ = unsafe { PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0)) };
                    }
                });
                return;
            }
            Act::Frames => {
                if self.frames.running() {
                    self.frames.stop();
                    self.set.fps_on = false;
                    self.set.save();
                } else {
                    let (f, tell, h) = (self.frames.clone(), self.tell.clone(), self.menu.win.h.0 as isize);
                    std::thread::spawn(move || {
                        let _ = tell.send(News::Frames(f.start()));
                        let _ = unsafe { PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0)) };
                    });
                }
                return;
            }
            Act::Bind(i) => {
                self.drop_keys();
                self.binding = Some(i);
                self.menu.moving = self.menu.open;
                return;
            }
            Act::PlainKeys => {
                s.keys = Default::default();
                s.save();
                self.drop_keys();
                self.claim_keys();
                return self.refresh();
            }
            Act::Quiet(i) => {
                if let Some(a) = self.apps.get_mut(i) {
                    a.mute = !a.mute;
                    if let Some(m) = &self.mixer {
                        m.set_mute((i > 0).then_some(a.exe.as_str()), a.mute);
                    }
                }
                self.menu.moving = self.menu.open;
                return;
            }
            Act::CopyReport => {
                let ok = crash::copy(self.menu.win.h, &crash::report());
                self.crashed = None;
                crash::seen();
                self.menu.moving = self.menu.open;
                return if ok {
                    self.say('\u{E8C8}', "Report copied", "Paste it where you're asking for help", accent)
                } else {
                    self.say('\u{E7BA}', "That didn't work", "Another program is using the clipboard", WARN)
                };
            }
            Act::Logs => {
                self.close(false);
                let _ = std::fs::create_dir_all(crash::folder());
                return launch(&crash::folder());
            }
            Act::Kind(d) => {
                self.kind = d;
                self.menu.top().scroll = Ease::default();
                self.menu.moving = self.menu.open;
                return;
            }
            // dragging does this
            Act::Knob(_) => return,
            Act::Startup => {
                set_start_with_windows(!self.startup);
                self.startup = starts_with_windows();
            }
            Act::Light => s.light = !s.light,
            Act::Accent(i) => s.accent = i,
            Act::Stats => s.stats = !s.stats,
            Act::StatsPlace(d) => s.stats_place = (s.stats_place as i32 + d).rem_euclid(6) as usize,
            Act::SignPlace(d) => s.sign_place = (s.sign_place as i32 + d).rem_euclid(4) as usize,
            Act::Preset(d) => (s.filter, s.filter_on) = (s.filter.step(d), true),
            Act::Invert => (s.filter.invert, s.filter_on) = (!s.filter.invert, true),
            Act::StatsLayout(d) => s.stats_layout = (s.stats_layout as i32 + d).rem_euclid(3) as usize,
            Act::StatsColor(i) => s.stats_color = i,
            Act::StatsNames(i) => s.stats_name_color = i,
            Act::Stat(t) => {
                // always in the same order, however they were turned on
                let has = |o: &stats::Stat| s.stats_items.contains(o) != (*o == t);
                s.stats_items = stats::Stat::ALL.iter().copied().filter(has).collect();
            }
            Act::PlainFilter => (s.filter, s.filter_on) = (Default::default(), false),
            Act::Filter => {
                s.filter_on = !s.filter_on;
                // turning on nothing would look broken
                if s.filter_on && s.filter == Default::default() {
                    s.filter = s.filter.step(1);
                }
            }
            Act::Replay => s.replay_on = !s.replay_on,
            Act::Mic => s.mic = !s.mic,
            Act::Sound => s.sound = !s.sound,
            Act::Indicator => s.indicator = !s.indicator,
            Act::Notifications => s.notifications = !s.notifications,
            Act::Length(d) => s.replay_secs = next(&[15, 30, 60, 120, 180, 300, 600, 900, 1200], s.replay_secs, d),
            Act::Fps(_) | Act::Mbps(_) | Act::Format(_) | Act::Height(_) | Act::Source(_) if busy => {
                return self.say('\u{E7BA}', "Stop recording first", "Then this can be changed", WARN);
            }
            Act::Height(d) => {
                let list: Vec<u32> = [0].into_iter().chain(self.heights.iter().copied()).collect();
                let i = list.iter().position(|h| *h == s.video_height).unwrap_or(0) as i32;
                s.video_height = list[(i + d).rem_euclid(list.len() as i32) as usize];
                if s.video_height == 4320 {
                    s.fps = 30;
                }
                let shape = video::shape_at(s.video_height, s);
                s.mbps = video::suggested_mbps(shape.size, s.fps, shape.hevc);
            }
            Act::ShotHeight(d) => {
                const LIST: [u32; 6] = [0, 720, 1080, 1440, 2160, 4320];
                let i = LIST.iter().position(|h| *h == s.shot_height).unwrap_or(0) as i32;
                s.shot_height = LIST[(i + d).rem_euclid(6) as usize];
            }
            Act::Source(d) => {
                let mut list = vec![String::new(), "window".into()];
                // with one screen, it's the main one
                if self.screens.len() > 1 {
                    list.extend(self.screens.iter().map(|s| s.0.clone()));
                }
                let i = list.iter().position(|x| *x == s.source).unwrap_or(0) as i32;
                s.source = list.swap_remove((i + d).rem_euclid(list.len() as i32) as usize);
            }
            Act::Fps(d) => s.fps = next(&[30, 60, 120], s.fps, d),
            Act::Mbps(d) => s.mbps = next(&[10, 15, 20, 30, 50, 80, 100, 130, 180, 240, 300], s.mbps, d),
            Act::Format(_) => s.hevc = !s.hevc,
        }
        let s = self.set.clone();
        if s != old {
            s.save();
            if (s.filter, s.filter_on) != (old.filter, old.filter_on) {
                self.show_filter();
            }
            self.watch();
            if (s.fps, s.mbps, s.hevc, s.video_height, &s.source) != (old.fps, old.mbps, old.hevc, old.video_height, &old.source) {
                self.rec.restart(&s);
                self.look(false);
            }
            self.rec.apply(&s);
        }
        match a {
            Act::Replay if s.replay_on => {
                let sub = format!("{} saves the last {}", self.keys_label(3), length(s.replay_secs));
                self.say('\u{E777}', "Instant Replay is on", &sub, accent)
            }
            Act::Replay => self.say('\u{E777}', "Instant Replay is off", "", dim),
            Act::Mic if !self.menu.open => {
                self.say(if s.mic { '\u{E720}' } else { '\u{F781}' }, if s.mic { "Microphone is on" } else { "Microphone is off" }, "", dim)
            }
            Act::Filter if !self.menu.open => {
                let text = if self.set.filter_on { "Filter is on" } else { "Filter is off" };
                self.say('\u{E790}', text, if self.set.filter_on { self.set.filter.name() } else { "" }, accent)
            }
            _ => {}
        }
        self.refresh();
    }

    fn game(&self) -> String {
        program_name(if self.menu.open { self.menu.before } else { unsafe { GetForegroundWindow() } })
    }

    fn screenshot(&mut self) {
        let file = new_file(&self.set.folder, &self.game(), "", "png");
        let (source, height) = (self.set.source.clone(), self.set.shot_height);
        let (tell, wake) = (self.tell.clone(), self.menu.win.h.0 as isize);
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let r = shot::take(&file, &source, height);
            let _ = tell.send(match r {
                Ok((f, true)) => News::ShotSaved(f),
                Ok((f, false)) => News::SavedElsewhere(f),
                Err(e) => News::Failed(e),
            });
            let _ = unsafe { PostMessageW(Some(HWND(wake as _)), WAKE, WPARAM(0), LPARAM(0)) };
        });
    }

    fn record(&mut self) {
        if self.rec.stop_recording() {
            self.rec.apply(&self.set);
        } else {
            let f = new_file(&self.set.folder, &self.game(), "", "mp4");
            self.rec.start_recording(&self.set, f);
            let sub = format!("{} stops it", self.keys_label(2));
            self.say('\u{E7C8}', "Recording has started", &sub, Col::hex(0xfe3f3f));
        }
        self.refresh();
    }

    fn save_replay(&mut self) {
        if !self.set.replay_on {
            let sub = format!("{} turns it on", self.keys_label(4));
            return self.say('\u{E777}', "Instant Replay is off", &sub, self.theme().ink(0.7));
        }
        let f = new_file(&self.set.folder, &self.game(), ".Replay", "mp4");
        if !self.rec.save_replay(f, self.set.replay_secs) {
            self.say('\u{E777}', "Nothing to save yet", "Try again in a second", self.theme().ink(0.7));
        }
    }

    fn heard(&mut self, n: News) {
        let folder = |f: &Path| f.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let accent = self.theme().accent;
        match n {
            News::Captures(n, list) => {
                if n == self.loading.load(Acquire) {
                    self.got_captures(list);
                }
            }
            News::Thumb(f, t, secs) => {
                if let Some(c) = self.captures.iter_mut().find(|c| c.file == f) {
                    c.secs = secs;
                    *c.thumb.borrow_mut() = t;
                    self.menu.moving = self.menu.open;
                }
            }
            News::Heights(h) => {
                self.heights = h;
                self.menu.moving = self.menu.open;
            }
            News::Folder(f) => {
                self.say('\u{E8DE}', "New captures go to", &f.display().to_string(), accent);
                self.set.folder = f;
                self.set.save();
            }
            News::Frames(true) => {
                (self.set.stats, self.set.fps_on) = (true, true);
                self.set.save();
                self.watch();
                self.say('\u{E916}', "Frame rate is on", "It shows once a game is in front", accent);
            }
            News::Frames(false) => self.say('\u{E7BA}', "Frame rate stays off", "Windows didn't give permission", WARN),
            n @ (News::ReplaySaved(_) | News::RecordingSaved(_) | News::ShotSaved(_) | News::SavedElsewhere(_) | News::Recovered(_)) if self.menu.open && !self.fresh => {
                // shows up in the open menu right away
                self.load_gallery(STRIP);
                self.fresh = true;
                self.heard(n);
                self.fresh = false;
            }
            News::ReplaySaved(f) => self.say('\u{E777}', "Instant Replay saved", &folder(&f), accent),
            News::RecordingSaved(f) => self.say('\u{E7C8}', "Recording saved", &folder(&f), accent),
            News::Recovered(l) => self.say('\u{E777}', "Unfinished recording saved", &l.first().map(|f| folder(f)).unwrap_or_default(), accent),
            News::ShotSaved(f) => self.say('\u{E722}', "Screenshot saved", &folder(&f), accent),
            News::SavedElsewhere(f) => {
                self.say('\u{E7BA}', "Saved in another folder", &f.parent().unwrap_or(&f).display().to_string(), WARN)
            }
            News::RecordingEnded(f, why) => {
                self.rec.stop_recording();
                self.rec.apply(&self.set);
                self.say('\u{E7BA}', if f.as_os_str().is_empty() { "Not recording" } else { "Recording ended and was saved" }, &why, WARN);
                self.refresh();
            }
            News::Failed(e) => self.say('\u{E7BA}', "That didn't work", &e, WARN),
            News::Stopped(e) => {
                self.rec.clear();
                // only off for now: the choice stays saved, so it's back after a restart
                self.set.replay_on = false;
                self.say('\u{E7BA}', "Capture stopped", &e, WARN);
                self.refresh();
            }
        }
    }

    /// the screen changed size or scale
    fn rebuild(&mut self) -> Result<()> {
        let now = main_screen();
        if now == (self.screen, self.scale) {
            return Ok(());
        }
        (self.screen, self.scale) = now;
        self.viewer.close(&self.g);
        self.viewing = false;
        self.menu.open = false;
        self.menu.win.hide();
        self.toast.win.hide();
        // the windows are kept, only what's on them is new
        let (g, k) = (&self.g, self.scale);
        unsafe {
            let m = &mut self.menu;
            let _ = m.win.root.RemoveAllVisuals();
            m.layers = Menu::layers(g, &m.win, self.screen, k)?;
            m.win.root.SetOffsetX2(-WIDTH * k)?;
            (m.slide, m.depth) = (Slide::still(-WIDTH), 0);
            let t = &mut self.toast;
            let _ = t.win.root.RemoveAllVisuals();
            let (w, h) = ((TOAST.0 * k) as u32, (TOAST.1 * k) as u32);
            t.text = g.surface(w, h, k)?;
            t.green = g.surface(w, h, k)?;
            t.win.root.AddVisual(&t.text.visual, false, None)?;
            t.win.root.AddVisual(&t.green.visual, true, &t.text.visual)?;
            let _ = self.sign.0.root.RemoveAllVisuals();
            self.sign.1 = g.surface((SIGN.0 * k) as u32, (SIGN.1 * k) as u32, k)?;
            self.sign.0.root.AddVisual(&self.sign.1.visual, false, None)?;
            let _ = self.board.0.root.RemoveAllVisuals();
            // made again when it's next shown
            self.board_size = (0, 0);
            g.comp.Commit()?;
        }
        self.refresh();
        Ok(())
    }

    fn handle(&mut self, h: HWND, m: u32, wp: WPARAM, lp: LPARAM) {
        let menu = h == self.menu.win.h;
        let k = self.scale;
        let at = |l: LPARAM| ((l.0 & 0xffff) as i16 as f32 / k, (l.0 >> 16 & 0xffff) as i16 as f32 / k);
        if h == self.viewer.win.h && m != WM_CLOSE {
            match m {
                VIEW_EVENT => self.viewer.event(&self.g, wp.0 as i32),
                WM_MOUSEWHEEL => {
                    let n = self.viewer.louder(((wp.0 >> 16) as i16).signum() as i32 * 5);
                    self.view_ask(viewer::Ask::Volume(n));
                }
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP if self.viewer.is_open() => {
                    let q = self.viewer.mouse(m, lp);
                    unsafe {
                        match m {
                            // so a drag goes on outside the window
                            WM_LBUTTONDOWN => _ = SetCapture(h),
                            WM_LBUTTONUP => _ = ReleaseCapture(),
                            _ => {}
                        }
                    }
                    self.view_ask(q);
                }
                _ => {}
            }
            return;
        }
        match m {
            WM_MOUSEMOVE if menu && self.menu.open => {
                // windows repeats this when nothing moved, which would undo the arrow keys
                if self.menu.mouse == lp {
                    return;
                }
                self.menu.mouse = lp;
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut t) };
                let (x, y) = at(lp);
                if let Some(d) = self.menu.drag {
                    return self.turn_knob(d, slid(x));
                }
                self.with(|a, s| {
                    let v = a.menu.top();
                    v.keyboard = false;
                    let hit = v.hit(s, x, y);
                    if v.point(hit) {
                        a.menu.moving = true;
                    }
                    if matches!(hit, Act::Open(i) if s.captures.get(i).is_some_and(|c| c.video)) {
                        a.viewer.warm();
                    }
                });
            }
            WM_MOUSELEAVE if menu => {
                self.menu.mouse = LPARAM(-1);
                let v = self.menu.top();
                if !v.keyboard && v.point(Act::None) {
                    self.menu.moving = self.menu.open;
                }
            }
            WM_LBUTTONDOWN if menu && self.menu.open => {
                let (x, y) = at(lp);
                if let Act::Knob(k) = self.with(|a, s| a.menu.top().hit(s, x, y)) {
                    self.menu.drag = Some(k);
                    unsafe { SetCapture(h) };
                    self.turn_knob(k, slid(x));
                }
            }
            WM_LBUTTONUP if menu && self.menu.drag.is_some() => self.end_drag(),
            WM_LBUTTONUP if menu && self.menu.open => {
                let (x, y) = at(lp);
                let a = self.with(|a, s| a.menu.top().hit(s, x, y));
                self.act(a);
            }
            WM_MOUSEWHEEL if menu && self.menu.open => {
                let by = (wp.0 >> 16) as i16 as f32 / 120.0 * 96.0;
                self.with(|a, s| a.menu.top().wheel(s, by));
                self.menu.moving = true;
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if menu && self.menu.open && self.binding.is_some() => {
                // bit 30: held down since before
                if lp.0 >> 30 & 1 == 0 {
                    self.bind(self.binding.unwrap(), wp.0 as u32);
                }
            }
            WM_SYSKEYDOWN if menu && VIRTUAL_KEY(wp.0 as u16) == VK_F4 => self.close(true),
            WM_KEYDOWN if menu && self.menu.open && self.viewer.is_open() => self.view_key(VIRTUAL_KEY(wp.0 as u16)),
            WM_KEYDOWN if menu && self.menu.open => {
                let chosen = self.menu.top().chosen();
                match VIRTUAL_KEY(wp.0 as u16) {
                    VK_ESCAPE if self.menu.depth > 0 => self.go(None),
                    VK_ESCAPE => self.close(true),
                    VK_BACK if self.menu.depth > 0 => self.go(None),
                    v @ (VK_DOWN | VK_UP) => {
                        let grid = self.menu.top().page == Page::Gallery && matches!(chosen, Some(Act::Open(_)));
                        let by = if grid { 2 } else { 1 };
                        self.with(|a, s| a.menu.top().step(s, if v == VK_DOWN { by } else { -by }));
                        self.menu.moving = true;
                    }
                    v @ (VK_LEFT | VK_RIGHT) => {
                        let by = if v == VK_RIGHT { 1 } else { -1 };
                        match chosen {
                            Some(Act::Knob(k)) => {
                                self.turn_knob(k, k.get(&self.set, &self.apps) + by as f32 * 0.05);
                                self.set.save();
                            }
                            Some(Act::Accent(_)) => {
                                let i = (self.set.accent as i32 + by).rem_euclid(ACCENTS.len() as i32) as usize;
                                self.menu.top().point(Act::Accent(i));
                                self.act(Act::Accent(i));
                            }
                            Some(Act::StatsColor(_)) => self.act(Act::StatsColor((self.set.stats_color as i32 + by).rem_euclid(ACCENTS.len() as i32 + 1) as usize)),
                            Some(Act::StatsNames(_)) => self.act(Act::StatsNames((self.set.stats_name_color as i32 + by).rem_euclid(ACCENTS.len() as i32 + 1) as usize)),
                            Some(c) if turn(c, 1) != turn(c, -1) => self.act(turn(c, by)),
                            Some(Act::Open(_) | Act::Kind(_)) => {
                                self.with(|a, s| a.menu.top().step(s, by));
                                self.menu.moving = true;
                            }
                            _ => {}
                        }
                    }
                    VK_RETURN | VK_SPACE => self.act(chosen.unwrap_or(Act::None)),
                    _ => {}
                }
            }
            // clicked somewhere else
            WM_ACTIVATE if menu && wp.0 & 0xffff == 0 && self.menu.open => unsafe {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let over = WindowFromPoint(p);
                let ours = over == self.menu.win.h || over == self.viewer.win.h;
                if HWND(lp.0 as _) == self.viewer.win.h || (ours && GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0) {
                    // the click was on us, whatever else took the keyboard
                    let _ = SetForegroundWindow(self.menu.win.h);
                } else {
                    self.close(false);
                }
            },
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                if let Err(e) = self.rebuild() {
                    crate::crash::log(&format!("rebuild: {e}"));
                }
            }
            WM_TIMER => match wp.0 {
                T_KEYS => {
                    if self.claim_keys() {
                        self.refresh();
                    }
                }
                T_CLOCK if self.rec.recording().is_some() => self.menu.moving = true,
                T_TOAST => {
                    let t = &mut self.toast;
                    if t.leaving {
                        t.win.hide();
                        timer(h, T_TOAST, None);
                    } else {
                        t.leaving = true;
                        let _ = t.play(&self.g, k, true);
                        timer(h, T_TOAST, Some(530));
                    }
                }
                T_HIDE => {
                    timer(h, T_HIDE, None);
                    if !self.menu.open {
                        self.menu.win.hide();
                        // opens on the first page again
                        self.menu.depth = 0;
                        self.viewer.cool();
                        self.loading.fetch_add(1, AcqRel);
                        for l in &mut self.menu.layers[1..] {
                            l.slide = Slide::still(-WIDTH);
                            let _ = unsafe { l.face.visual.SetOffsetX2(-WIDTH * k) };
                        }
                        // the first few stay, so the menu opens with its pictures
                        self.captures.truncate(STRIP);
                        self.kind = 0;
                        let _ = unsafe { self.g.comp.Commit() };
                    }
                }
                _ => {}
            },
            STATS_NEW => {
                self.show_stats();
                self.menu.moving |= self.menu.open && self.menu.layers[self.menu.depth].view.page == Page::Stats;
            }
            MIXER_NEW => {
                // a list that changes under a drag would move the wrong one
                if let (Some(x), None) = (&self.mixer, self.menu.drag) {
                    let (all, each) = x.list();
                    self.apps = [all].into_iter().chain(each).collect();
                    self.menu.moving = self.menu.open;
                }
            }
            WAKE => {
                while let Ok(n) = self.news.try_recv() {
                    self.heard(n);
                }
            }
            TRAY => match lp.0 as u32 & 0xffff {
                WM_LBUTTONUP => self.open(),
                WM_RBUTTONUP => self.tray_menu(),
                _ => {}
            },
            OPEN_AGAIN => self.open(),
            WM_CLOSE => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }

    fn hotkey(&mut self, id: usize) {
        match id % 100 {
            0 if self.menu.open => self.close(true),
            0 => self.open(),
            1 => self.act(Act::Shot),
            2 => self.act(Act::Record),
            3 => self.act(Act::Save),
            4 => self.act(Act::Replay),
            5 => self.act(Act::Mic),
            6 => self.act(Act::Stats),
            _ => self.act(Act::Filter),
        }
    }
}

fn teller(tx: Sender<News>, h: HWND) -> Tell {
    let h = h.0 as isize;
    let tx = std::sync::Mutex::new(tx);
    std::sync::Arc::new(move |n| {
        let _ = tx.lock().unwrap().send(n);
        let _ = unsafe { PostMessageW(Some(HWND(h as _)), WAKE, WPARAM(0), LPARAM(0)) };
    })
}

/// the program a window belongs to, for naming files
fn program_name(h: HWND) -> String {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let name = (|| {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut b = [0u16; 1024];
            let mut n = b.len() as u32;
            let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
            let _ = CloseHandle(p);
            r.ok()?;
            Some(PathBuf::from(String::from_utf16_lossy(&b[..n as usize])).file_stem()?.to_string_lossy().into_owned())
        })();
        match name {
            Some(n) if !["explorer", "nexora"].contains(&n.to_lowercase().as_str()) => n,
            _ => "Desktop".into(),
        }
    }
}

/// a height for the tests, like 4320
fn number(args: &[String]) -> u32 {
    args.iter().skip(2).find_map(|a| a.parse().ok()).unwrap_or(0)
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--frames") => return stats::helper(args.get(2).and_then(|p| p.parse().ok()).unwrap_or(0)),
        Some("--crashtest") => std::process::exit(crash::test(args.get(2).map_or("", |a| a))),
        Some("--pictures") => return pictures(Path::new(&args[2])),
        Some("--selftest") => return selftest(Path::new(&args[2]), args.iter().any(|a| a == "hevc"), number(&args)),
        Some("--playtest") => return playtest(Path::new(&args[2]), Path::new(&args[3])),
        Some("--capture-speed") => return capture_speed(args.get(2).map_or("", String::as_str), number(&args)),
        Some("--recover") => {
            let l: Vec<_> = recorder::recover(Path::new(&args[2])).iter().map(|f| f.display().to_string()).collect();
            let _ = std::fs::write(Path::new(&args[2]).join("recovered.txt"), l.join("\n"));
            return Ok(());
        }
        _ => {}
    }
    unsafe {
        // a test copy may run next to the real one
        let test = std::env::var_os("NEXORA_TEST").is_some();
        let _one = CreateMutexW(None, true, if test { w!("NexoraTestIsRunning") } else { w!("NexoraIsRunning") })?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // a second start opens the menu of the first, or stops it with --quit
            if let Ok(h) = FindWindowW(w!("NexoraMenu"), None) {
                let m = if args.iter().any(|a| a == "--quit") { WM_CLOSE } else { OPEN_AGAIN };
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(Some(h), m, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        if args.iter().any(|a| a == "--quit") {
            return Ok(());
        }
        // not for the helper: with its rights, it shouldn't write where other programs can
        crash::init();
        for n in [w!("NexoraMenu"), w!("NexoraToast"), w!("NexoraView")] {
            let c = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: GetModuleHandleW(None)?.into(), lpszClassName: n, ..Default::default() };
            RegisterClassW(&c);
        }
        let mut a = App::new().inspect_err(|e| crash::log(&format!("couldn't start: {e}")))?;
        let accent = a.theme().accent;
        let hello = format!("{} opens the menu", a.keys_label(0));
        if let Some(c) = crash::last_crash() {
            a.crashed = Some(format!("{} - click to copy", c.file.file_stem().unwrap_or_default().to_string_lossy()));
            a.say('\u{E7BA}', "Nexora crashed last time", "Settings, Help has a report to send", WARN);
        } else {
            a.say('\u{E7C8}', "Nexora is ready", &hello, accent);
        }
        let mut m = MSG::default();
        'all: loop {
            // asleep unless something is moving
            if !a.menu.moving && !a.viewing {
                if GetMessageW(&mut m, None, 0, 0) == BOOL(0) {
                    break;
                }
                one(&mut a, &m);
            }
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    break 'all;
                }
                one(&mut a, &m);
            }
            if a.menu.moving {
                a.paint(true);
            }
            if a.viewer.is_open() {
                a.view_tick();
                if a.viewing && !a.menu.moving {
                    // until the next picture is due, or something happens
                    MsgWaitForMultipleObjectsEx(None, 3, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                }
            }
        }
        a.tray(NIM_DELETE);
        a.menu.win.target = None;
        a.menu.win.hide();
        a.sign.0.hide();
        a.board.0.hide();
        a.frames.stop();
        filter::show(None);
        a.toast.win.hide();
        a.viewer.close(&a.g);
        drop(a);
    }
    Ok(())
}

fn one(a: &mut App, m: &MSG) {
    unsafe {
        if m.message == WM_HOTKEY {
            a.hotkey(m.wParam.0);
        }
        DispatchMessageW(m);
    }
    while let Some((h, m, w, l)) = INBOX.with_borrow_mut(|q| q.pop_front()) {
        a.handle(h, m, w, l);
    }
}

/// saves what every part of the interface looks like, without opening a window
fn pictures(to: &Path) -> Result<()> {
    let _ = std::fs::create_dir_all(to);
    let g = Gfx::new()?;
    let cap = |n: &str, about: &str, video, c: u8| {
        let px = (0..288 * 162).flat_map(|i| [c, (i / 288) as u8, (i % 288 / 2) as u8, 255]).collect();
        let thumb = std::cell::RefCell::new(if c > 0 { Thumb::Pixels(288, 162, px) } else { Thumb::None });
        Capture { file: n.into(), name: n.into(), about: about.into(), day: if c == 77 { "Yesterday" } else { "Today" }.into(), video, thumb, secs: video.then_some(95) }
    };
    for light in [true, false] {
        let mut set = Settings { replay_on: true, mic: true, stats: true, light, folder: r"C:\Users\you\Videos\Nexora".into(), ..Default::default() };
        set.accent = if light { 0 } else { 8 };
        set.filter = filter::PRESETS[5].1;
        set.filter_on = true;
        let mut s = Shown {
            keys: set.keys.list().map(Some),
            set,
            startup: false,
            binding: Some(2),
            recording: Some(83),
            captures: vec![
                cap("RobloxPlayerBeta", "Replay, 8:14 PM, 214 MB", true, 200),
                cap("Desktop", "Screenshot, 7:02 PM, 2.4 MB", false, 90),
                cap("Minecraft", "Recording, 6:40 PM, 812 MB", true, 0),
                cap("Fortnite", "Replay, 9:12 PM, 310 MB", true, 77),
            ],
            kind: 0,
            armed: Some(2),
            frames: true,
            apps: [("", "Everything", 64, false, 0.5), ("discord.exe", "Discord", 80, false, 0.2), ("robloxplayerbeta.exe", "Roblox", 100, false, 0.6), ("spotify.exe", "Spotify", 35, true, 0.0)]
                .map(|(e, n, vol, mute, peak)| mixer::App { exe: e.into(), name: n.into(), vol, mute, peak }).into(),
            screens: vec![],
            crashed: Some("December 27, 9:41 PM".into()),
        };
        s.set.app_vols.insert("discord.exe".into(), 0);
        s.set.stats_color = 2;
        s.set.favorites = vec!["Desktop".into()];
        s.keys[3] = Some(s.set.keys.save.fallback());
        let name = |n: &str| to.join(format!("{n}-{}.png", if light { "white" } else { "dark" }));
        for (page, on) in [
            (Page::Main, Act::Shot),
            (Page::Settings, Act::Go(Page::Keys)),
            (Page::Video, Act::Fps(1)),
            (Page::Sound, Act::Knob(Knob::MicVol)),
            (Page::Filters, Act::Knob(Knob::Vivid)),
            (Page::Stats, Act::Frames),
            (Page::Keys, Act::Bind(5)),
            (Page::Look, Act::Accent(2)),
            (Page::Gallery, Act::Open(0)),
            (Page::Mixer, Act::Knob(Knob::Hear(2))),
            (Page::Help, Act::CopyReport),
        ] {
            let mut v = View::new(page, 1080.0);
            v.point(on);
            v.tick(&s, 1.0);
            g.picture(512, 1080, 1.0, &name(&format!("{page:?}").to_lowercase()), |p| v.paint(p, &s))?;
        }
        let th = Theme::of(&s.set);
        g.picture(600, 180, 2.0, &name("toast"), |p| paint_toast(p, &th, '\u{E777}', "Instant Replay saved", "RobloxPlayerBeta", th.accent))?;
        for (full, video) in [(false, true), (true, true), (false, false)] {
            let room = if full { (1920.0, 1080.0) } else { (1408.0, 1080.0) };
            let f = viewer::Face {
                name: "RobloxPlayerBeta", about: "Replay, 8:14 PM, 214 MB", video, favorite: true, armed: false, playing: true, ended: false,
                time: (41.0, 95.0), volume: 80, mute: false, full, trouble: "", peek: Some(0.7), show: 1.0,
            };
            let pic = viewer::picture_box((1920.0, 1080.0), room, full, video);
            g.picture(room.0 as u32, 1080, 1.0, &name(&format!("viewer{}{}", full as u8, video as u8)), |p| {
                p.fill(0.0, 0.0, room.0, room.1, Col::hex(0x557799));
                viewer::paint(p, &th, room, &f, pic, None, |d| (d == viewer::Do::Seek) as u8 as f32)
            })?;
        }
        let l: Vec<stats::Line> = ["287", "201", "3.5 ms", "64%", "58 °C", "71 °C", "2610 MHz", "10501 MHz", "143 W", "38%", "4.2/12 GB", "21%", "63 °C", "5.10 GHz", "14.8/32 GB", "1.2 MB/s", "12.4 MB/s", "310 KB/s", "<1 ms", "82%", "9:41 PM"]
            .iter()
            .zip(stats::Stat::ALL)
            .map(|(v, stat)| stats::Line { stat, name: stat.name(), value: v.to_string() })
            .collect();
        let few: Vec<_> = l.iter().filter(|l| stats::Stat::usual().contains(&l.stat)).cloned().collect();
        for i in 0..12 {
            let (layout, back, dark) = (i % 3, [0, 75][i / 3 % 2], i < 6);
            let set = Settings { stats_layout: layout, stats_back: back, stats_color: if back > 0 && !light { 1 } else { 0 }, ..s.set.clone() };
            let l = if layout == 2 { &l } else { &few };
            let size = board::size(l, &set, 1896.0);
            g.picture(size.0 as u32 + 1, size.1 as u32 + 1, 1.0, &name(&format!("board{layout}-{back}-{}", dark as u8)), |p| {
                p.fill(0.0, 0.0, size.0 + 1.0, size.1 + 1.0, Col::hex(if dark { 0x1b2a1f } else { 0xd8e2e8 }));
                board::paint(p, &th, &set, l, size)
            })?;
        }
    }
    Ok(())
}

/// makes a replay and a recording out of a made up picture and tone
fn selftest(to: &Path, hevc: bool, height: u32) -> Result<()> {
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let l2 = log.clone();
    let mut r = Recorder::new(std::sync::Arc::new(move |n| l2.lock().unwrap().push(match n {
        News::ReplaySaved(_) => "replay saved".to_string(),
        News::RecordingSaved(_) => "recording saved".to_string(),
        News::Failed(e) | News::Stopped(e) => format!("FAILED {e}"),
        _ => String::new(),
    })), true);
    let s = Settings { replay_on: true, replay_secs: 5, fps: 60, mbps: video::suggested_mbps(video::scaled((1920, 1080), height), 60, hevc), hevc, video_height: height, ..Default::default() };
    r.apply(&s);
    std::thread::sleep(Duration::from_secs(8));
    let t = Instant::now();
    let saving = r.save_replay(to.join("replay.mp4"), 5);
    let took = t.elapsed();
    r.start_recording(&s, to.join("recording.mp4"));
    std::thread::sleep(Duration::from_secs(4));
    r.stop_recording();
    let c = r.counts();
    drop(r);
    let text = format!("saving: {saving}, held up for {took:?}\nframes: {}, skipped: {}\n{}\n", c.0, c.1, log.lock().unwrap().join("\n"));
    let _ = std::fs::write(to.join("log.txt"), text);
    Ok(())
}

/// plays a clip without a window or sound, and saves the picture it's at after a pause and a jump
fn playtest(clip: &Path, to: &Path) -> Result<()> {
    let g = Gfx::new()?;
    let v = unsafe { g.comp.CreateVisual()? };
    let ms = |t: Instant| t.elapsed().as_secs_f32() * 1000.0;
    // until its first picture is there
    let open = |p: &mut viewer::Player| -> Result<f32> {
        let t = Instant::now();
        p.load(clip)?;
        p.volume(0, true);
        p.play(true);
        while t.elapsed() < Duration::from_secs(5) {
            if let Some((w, h)) = p.size() {
                p.fit(&v, w as u32, h as u32)?;
                if p.show() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(ms(t))
    };
    let t = Instant::now();
    let mut p = viewer::Player::new(HWND::default())?;
    let made = ms(t);
    let (first, second) = (open(&mut p)?, open(&mut p)?);
    std::thread::sleep(Duration::from_millis(1500));
    let (t1, long) = p.time();
    let size = p.size();
    p.save_picture(&to.join("playing.png"))?;
    p.play(false);
    std::thread::sleep(Duration::from_millis(300));
    let (t2, _) = p.time();
    // dragging along the bar for a second, like a mouse does
    let (mut pictures, t) = (0, Instant::now());
    while t.elapsed() < Duration::from_secs(1) {
        p.seek(long * t.elapsed().as_secs_f64());
        p.settle();
        pictures += p.show() as u32;
        std::thread::sleep(Duration::from_millis(4));
    }
    p.seek(3.0);
    let (t, mut landed) = (Instant::now(), 0.0);
    while p.settle() {
        if p.show() {
            landed = ms(t);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let (t3, _) = p.time();
    p.save_picture(&to.join("jumped.png"))?;
    let _ = std::fs::write(to.join("play.txt"), format!(
        "size {size:?}, length {long:.2}, played to {t1:.2}, paused at {t2:.2}, jumped to {t3:.2}, still playing {}\nplayer made in {made:.0} ms, first clip {first:.0} ms, next clip {second:.0} ms\n{pictures} pictures while dragging for a second, last one {landed:.0} ms after letting go", p.playing()));
    Ok(())
}

/// runs the real screen through the encoder for five seconds. nothing is looked at or saved
fn capture_speed(source: &str, height: u32) -> Result<()> {
    let busy = || unsafe {
        let mut t = [FILETIME::default(); 4];
        let [a, b, k, u] = &mut t;
        let _ = GetProcessTimes(GetCurrentProcess(), a, b, k, u);
        t[2..].iter().map(|f| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64).sum::<u64>()
    };
    let (sum, text) = video::try_screen(source, height, Duration::from_secs(5), busy)?;
    let _ = std::fs::write(std::env::temp_dir().join("nexora-speed.txt"), format!("{text}, processor time {:.2}% of one core", sum as f64 / 5e7 * 100.0));
    Ok(())
}
