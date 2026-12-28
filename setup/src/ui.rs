//! The one window both programs have.
use std::sync::mpsc::{Receiver, channel};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const DONE: u32 = WM_APP + 1;
type Work = Box<dyn FnOnce(bool, bool) -> Result<String, String> + Send>;

pub struct Window {
    pub title: String,
    pub text: String,
    /// text, and whether it's on
    pub boxes: [Option<(String, bool)>; 2],
    pub button: &'static str,
    pub busy: &'static str,
    pub done: &'static str,
    pub work: Option<Work>,
    result: Option<Receiver<Result<String, String>>>,
    font: HFONT,
    ok: bool,
}

impl Window {
    pub fn new(title: String, text: String, button: &'static str, work: Work) -> Self {
        Self { title, text, boxes: [None, None], button, busy: "", done: "", work: Some(work), result: None, font: HFONT::default(), ok: false }
    }

    /// true if the work was done
    pub fn run(mut self) -> bool {
        unsafe {
            let me = GetModuleHandleW(None).unwrap_or_default();
            DialogBoxParamW(Some(me.into()), PCWSTR(1 as _), None, Some(on), LPARAM((&raw mut self) as isize));
            let _ = DeleteObject(self.font.into());
        }
        self.ok
    }
}

unsafe extern "system" fn on(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> isize {
    unsafe {
        let item = |i| GetDlgItem(Some(h), i).unwrap_or_default();
        let text = |i, t: &str| _ = SetWindowTextW(item(i), &HSTRING::from(t));
        if m == WM_INITDIALOG {
            SetWindowLongPtrW(h, GWLP_USERDATA, lp.0);
            let s = &mut *(lp.0 as *mut Window);
            text(101, &s.title);
            text(102, &s.text);
            text(1, s.button);
            for (i, b) in s.boxes.iter().enumerate() {
                let i = 103 + i as i32;
                match b {
                    Some((t, on)) => {
                        text(i, t);
                        SendMessageW(item(i), BM_SETCHECK, Some(WPARAM(*on as usize)), None);
                    }
                    None => _ = ShowWindow(item(i), SW_HIDE),
                }
            }
            // the title in the same font, bigger
            let mut f = LOGFONTW::default();
            let now = HFONT(SendMessageW(h, WM_GETFONT, None, None).0 as _);
            GetObjectW(now.into(), size_of::<LOGFONTW>() as i32, Some((&raw mut f).cast()));
            (f.lfHeight, f.lfWeight) = (f.lfHeight * 3 / 2, 600);
            s.font = CreateFontIndirectW(&f);
            SendMessageW(item(101), WM_SETFONT, Some(WPARAM(s.font.0 as usize)), None);
            if let Ok(i) = LoadImageW(Some(GetModuleHandleW(None).unwrap_or_default().into()), PCWSTR(1 as _), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE) {
                SendMessageW(h, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(i.0 as isize)));
            }
            return 1;
        }
        let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Window;
        let Some(s) = p.as_mut() else { return 0 };
        match m {
            WM_COMMAND if wp.0 & 0xffff == 1 => {
                let Some(work) = s.work.take() else {
                    let _ = EndDialog(h, 0);
                    return 1;
                };
                let on = |i| SendMessageW(item(i), BM_GETCHECK, None, None).0 == 1;
                let (a, b) = (on(103), on(104));
                for i in [1, 2, 103, 104] {
                    let _ = EnableWindow(item(i), false);
                }
                text(102, s.busy);
                let (tx, rx) = channel();
                s.result = Some(rx);
                let to = h.0 as isize;
                std::thread::spawn(move || {
                    let _ = tx.send(work(a, b));
                    let _ = PostMessageW(Some(HWND(to as _)), DONE, WPARAM(0), LPARAM(0));
                });
                1
            }
            // not in the middle of it
            WM_COMMAND if wp.0 & 0xffff == 2 => {
                if s.result.is_none() {
                    let _ = EndDialog(h, 0);
                }
                1
            }
            m if m == DONE => {
                let r = s.result.take().and_then(|r| r.recv().ok()).unwrap_or(Err("It stopped unexpectedly".into()));
                s.ok = r.is_ok();
                text(101, if s.ok { s.done } else { "That didn't work" });
                text(102, &r.unwrap_or_else(|e| e));
                for i in [2, 103, 104] {
                    let _ = ShowWindow(item(i), SW_HIDE);
                }
                text(1, "Close");
                let _ = EnableWindow(item(1), true);
                1
            }
            _ => 0,
        }
    }
}

/// for anything that goes wrong before there's a window
pub fn error(t: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(t), w!("Nexora"), MB_ICONWARNING) };
}
