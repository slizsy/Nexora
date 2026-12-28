//! The log, and what's written down when Nexora crashes. People post these, so nothing in them says who they are.
use std::cell::Cell;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// how big the log gets before a new one is started. the one before it is kept
const LOG_MAX: u64 = 256 * 1024;
const LINES: usize = 60;
const KEEP: usize = 10;
/// a loop that keeps crashing shouldn't fill the folder
const MOST: u32 = 3;

static WRITING: Mutex<()> = Mutex::new(());
static MADE: AtomicU32 = AtomicU32::new(0);

fn began() -> Instant {
    static T: OnceLock<Instant> = OnceLock::new();
    *T.get_or_init(Instant::now)
}

/// where the log and the crash reports are. for the "open folder" button
pub fn folder() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join("Nexora").join("logs")
}

/// from here on crashes are written down. not for the copy with administrator rights: it must not write where
/// normal programs could redirect it
pub fn init() {
    began();
    std::panic::set_hook(Box::new(|p| {
        let what = p.payload();
        let what = what.downcast_ref::<&str>().map(|s| s.to_string()).or(what.downcast_ref::<String>().cloned()).unwrap_or_default();
        let at = p.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("another").to_string();
        write_crash(&format!("Panic on the {thread} thread{at}: {what}"), &stack());
    }));
    unsafe { SetUnhandledExceptionFilter(Some(on_exception)) };
    log(&format!("started, version {}", env!("CARGO_PKG_VERSION")));
}

unsafe extern "system" fn on_exception(p: *const EXCEPTION_POINTERS) -> i32 {
    unsafe {
        // kept small: after a stack overflow there's almost no stack left
        static AT: Mutex<([usize; 63], usize)> = Mutex::new(([0; 63], 0));
        let r = &*(*p).ExceptionRecord;
        let (code, at) = (r.ExceptionCode.0 as u32, r.ExceptionAddress as usize);
        let info = [r.ExceptionInformation[0], r.ExceptionInformation[1]];
        if let Ok(mut s) = AT.try_lock() {
            s.0[0] = at;
            s.1 = 1 + RtlCaptureStackBackTrace(0, std::slice::from_raw_parts_mut(s.0[1..].as_mut_ptr().cast(), 62), None) as usize;
        }
        // on a thread of its own, which has a whole stack. never waits forever
        let t = std::thread::spawn(move || {
            let s = AT.lock().map(|s| s.0[..s.1].to_vec()).unwrap_or_default();
            let what = match code {
                0xC0000005 => format!("Access violation {} {:#x}", ["reading", "writing"].get(info[0]).unwrap_or(&"running"), info[1]),
                0xC00000FD => "Stack overflow".into(),
                0xC000001D => "Illegal instruction".into(),
                0xC0000094 => "Division by zero".into(),
                c => format!("Exception {c:#010x}"),
            };
            write_crash(&what, &s);
        });
        let end = Instant::now() + Duration::from_secs(5);
        while !t.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    // windows does the rest, as usual
    0
}

fn stack() -> Vec<usize> {
    let mut s = [std::ptr::null_mut::<c_void>(); 62];
    let n = unsafe { RtlCaptureStackBackTrace(0, &mut s, None) };
    s[..n as usize].iter().map(|p| *p as usize).collect()
}

/// "Nexora.exe+0x1234". with the .pdb of the same build this leads to the line
fn place(at: usize) -> String {
    unsafe {
        let mut m = HMODULE::default();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        if GetModuleHandleExW(flags, PCWSTR(at as _), &mut m).is_err() {
            return format!("{at:#x}");
        }
        let mut b = [0u16; 512];
        let n = GetModuleFileNameW(Some(m), &mut b) as usize;
        let name = String::from_utf16_lossy(&b[..n]);
        format!("{}+{:#x}", name.rsplit('\\').next().unwrap_or("?"), at - m.0 as usize)
    }
}

fn time() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

/// adds a line to the log. fine from any thread
pub fn log(text: &str) {
    // something that's tried again and again only needs to be there once
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut l = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *l == text {
        return;
    }
    *l = text.into();
    drop(l);
    log_to(&folder(), text);
}

fn log_to(dir: &Path, text: &str) {
    let t = time();
    let line = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}  {}\r\n", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, clean(text).replace(['\r', '\n'], " "));
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::create_dir_all(dir);
    let f = dir.join("nexora.log");
    if std::fs::metadata(&f).is_ok_and(|m| m.len() > LOG_MAX) {
        let _ = std::fs::rename(&f, dir.join("nexora.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn last_lines(dir: &Path) -> String {
    let read = |n| std::fs::read(dir.join(n)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let all = read("nexora.old.log") + &read("nexora.log");
    let l: Vec<&str> = all.lines().collect();
    l[l.len().saturating_sub(LINES)..].join("\r\n")
}

fn write_crash(what: &str, stack: &[usize]) {
    thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });
    // a crash while writing down a crash
    if BUSY.replace(true) || MADE.fetch_add(1, Relaxed) >= MOST {
        return;
    }
    log(&format!("CRASH {what}"));
    crash_to(&folder(), what, stack);
    BUSY.set(false);
}

fn crash_to(dir: &Path, what: &str, stack: &[usize]) {
    let list: String = stack.iter().map(|a| format!("  {}\r\n", place(*a))).collect();
    let text = clean(&format!("Nexora crashed\r\n\r\n{what}\r\n\r\n{list}")) + "\r\n" + &about(dir);
    let t = time();
    let name = format!("crash-{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    let _ = std::fs::create_dir_all(dir);
    let mut f = dir.join(format!("{name}.txt"));
    for n in 2..10 {
        if !f.exists() {
            break;
        }
        f = dir.join(format!("{name}-{n}.txt"));
    }
    if let Ok(mut f) = std::fs::File::create(f) {
        let _ = f.write_all(text.as_bytes());
        let _ = f.sync_all();
    }
    let all = crashes(dir);
    for old in &all[..all.len().saturating_sub(KEEP)] {
        let _ = std::fs::remove_file(old);
    }
}

/// oldest first
fn crashes(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("crash-")) && p.extension().is_some_and(|e| e == "txt"))
        .collect();
    v.sort_by_key(|p| p.file_stem().map(|s| s.to_owned()));
    v
}

pub struct Crash {
    pub file: PathBuf,
    #[allow(dead_code)]
    pub text: String,
}

/// the newest crash the user hasn't been told about
pub fn last_crash() -> Option<Crash> {
    last_in(&folder())
}

fn last_in(dir: &Path) -> Option<Crash> {
    let file = crashes(dir).pop()?;
    let seen = std::fs::read_to_string(dir.join("seen")).unwrap_or_default();
    if *seen.trim() == *file.file_stem()?.to_string_lossy() {
        return None;
    }
    Some(Crash { text: std::fs::read_to_string(&file).ok()?, file })
}

/// the user has been told
pub fn seen() {
    seen_in(&folder());
}

fn seen_in(dir: &Path) {
    if let Some(n) = crashes(dir).pop().and_then(|f| Some(f.file_stem()?.to_string_lossy().into_owned())) {
        let _ = std::fs::write(dir.join("seen"), n);
    }
}

/// everything someone needs to help, also when nothing crashed
pub fn report() -> String {
    report_in(&folder())
}

fn report_in(dir: &Path) -> String {
    let crash = crashes(dir).pop().and_then(|f| std::fs::read_to_string(f).ok());
    // the newest crash has its own list of settings from back then
    let crash = crash.map(|c| format!("\r\n\r\n---- Last crash ----\r\n{c}")).unwrap_or_default();
    format!("Nexora report\r\n\r\n{}{crash}", about(dir))
}

/// the settings that can matter. no folders, favorites or program names
const SETTINGS: [&str; 26] = [
    "replay_on", "replay_secs", "fps", "mbps", "hevc", "video_height", "shot_height", "sound", "mic", "sound_vol", "mic_vol", "indicator",
    "notifications", "light", "accent", "stats", "stats_place", "stats_layout", "stats_items", "stats_back", "stats_size", "filter_on",
    "filter", "volume", "keys", "sign_place",
];

fn about(dir: &Path) -> String {
    let t = time();
    let mut s = format!("Nexora {}, running for {} s\r\n", env!("CARGO_PKG_VERSION"), began().elapsed().as_secs());
    s += &format!("Time: {:04}-{:02}-{:02} {:02}:{:02}:{:02}\r\n", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    s += &format!("Windows: {}\r\n", windows_version());
    for (name, driver) in cards() {
        s += &format!("Graphics: {name}, driver {driver}\r\n");
    }
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    s += &format!("Main screen: {w}x{h}, screens: {}\r\n", unsafe { GetSystemMetrics(SM_CMONITORS) });
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
        s += &format!("Memory: {:.1} GB, {}% in use\r\n", m.ullTotalPhys as f64 / 1e9, m.dwMemoryLoad);
    }
    s += &format!("Settings: {}\r\n", settings(&dir.with_file_name("settings.json")));
    s += "\r\nLast lines of the log:\r\n";
    s += &last_lines(dir);
    s
}

fn settings(f: &Path) -> String {
    let v: serde_json::Value = std::fs::read(f).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut l: Vec<String> = SETTINGS.iter().filter(|k| **k != "keys").filter_map(|k| Some(format!("{k}={}", v.get(k)?))).collect();
    // which screen, but not its name
    match v.get("source").and_then(|s| s.as_str()) {
        Some("") => l.push("source=main screen".into()),
        Some("window") => l.push("source=window".into()),
        Some(_) => l.push("source=another screen".into()),
        None => {}
    }
    if let Some(a) = v.get("app_vols").and_then(|a| a.as_object()) {
        l.push(format!("app_vols={}", a.len()));
    }
    l.join(", ")
}

fn reg(key: &str, name: PCWSTR) -> Option<String> {
    let mut b = [0u16; 256];
    let mut n = size_of_val(&b) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(key), name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr().cast()), Some(&mut n)) };
    r.is_ok().then(|| String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)]))
}

fn windows_version() -> String {
    const K: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = reg(K, w!("CurrentBuild")).unwrap_or_default();
    let (mut ubr, mut n) = (0u32, 4);
    let _ = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(K), w!("UBR"), RRF_RT_REG_DWORD, None, Some((&raw mut ubr).cast()), Some(&mut n)) };
    // windows 11 still calls itself 10 in there
    let name = if build.parse::<u32>().unwrap_or(0) >= 22000 { 11 } else { 10 };
    format!("{name} {} ({build}.{ubr})", reg(K, w!("DisplayVersion")).unwrap_or_default())
}

/// from the registry, because asking the driver isn't safe in the middle of a crash
fn cards() -> Vec<(String, String)> {
    (0..10)
        .filter_map(|i| {
            let k = format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{i:04}");
            Some((reg(&k, w!("DriverDesc"))?, reg(&k, w!("DriverVersion")).unwrap_or_default()))
        })
        .collect()
}

fn clean(s: &str) -> String {
    let get = |n| std::env::var(n).unwrap_or_default();
    scrub(s, &get("USERPROFILE"), &get("USERNAME"), &get("COMPUTERNAME"))
}

/// takes out who and where: the home folder, any other home folder, names, and what captures are called
fn scrub(s: &str, home: &str, user: &str, pc: &str) -> String {
    let mut s = s.to_string();
    for h in [home.to_string(), home.replace('\\', "/"), home.replace('\\', "\\\\")] {
        s = replace(&s, &h, "%USERPROFILE%", false);
    }
    // someone else's home, like the one this was built in
    for users in [r":\Users\", ":/Users/", r":\\Users\\"] {
        while let Some(i) = find(&s, users, 0) {
            let from = i + users.len();
            let end = s[from..].find(['\\', '/', '"', '\'', '\r', '\n']).map_or(s.len(), |e| from + e);
            let start = s[..i].char_indices().next_back().map_or(i, |c| c.0);
            s.replace_range(start..end, "%USERPROFILE%");
        }
    }
    s = replace(&s, user, "<user>", true);
    s = replace(&s, pc, "<computer>", true);
    for ext in [".mp4", ".png"] {
        let mut from = 0;
        while let Some(i) = find(&s, ext, from) {
            let start = s[..i].rfind(['\\', '/', '"', '\'', '\n', '<']).map_or(0, |p| p + 1);
            s.replace_range(start..i, "<capture>");
            from = start + "<capture>".len() + ext.len();
        }
    }
    s
}

/// like find, but upper and lower case are the same
fn find(s: &str, what: &str, from: usize) -> Option<usize> {
    if what.is_empty() {
        return None;
    }
    (from..=s.len().checked_sub(what.len())?).find(|i| s.get(*i..i + what.len()).is_some_and(|p| p.eq_ignore_ascii_case(what)))
}

fn replace(s: &str, what: &str, with: &str, words: bool) -> String {
    let (mut out, mut at) = (String::new(), 0);
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut from = 0;
    while let Some(i) = find(s, what, from) {
        let end = i + what.len();
        if words && (letter(s[..i].chars().next_back()) || letter(s[end..].chars().next())) {
            from = i + s[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        out += &s[at..i];
        out += with;
        (at, from) = (end, end);
    }
    out + &s[at..]
}

/// puts text on the clipboard. h is any window of ours
pub fn copy(h: HWND, text: &str) -> bool {
    unsafe {
        // another program may have it open for a moment
        if !(0..10).any(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            OpenClipboard(Some(h)).is_ok()
        }) {
            return false;
        }
        let put = || -> windows::core::Result<()> {
            let t: Vec<u16> = text.encode_utf16().chain([0]).collect();
            EmptyClipboard()?;
            let m = GlobalAlloc(GMEM_MOVEABLE, t.len() * 2)?;
            let to = GlobalLock(m) as *mut u16;
            if to.is_null() {
                let _ = GlobalFree(Some(m));
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(t.as_ptr(), to, t.len());
            let _ = GlobalUnlock(m);
            const UNICODE_TEXT: u32 = 13;
            // from here it belongs to windows
            if let Err(e) = SetClipboardData(UNICODE_TEXT, Some(HANDLE(m.0))) {
                let _ = GlobalFree(Some(m));
                return Err(e);
            }
            Ok(())
        };
        let r = put();
        let _ = CloseClipboard();
        r.is_ok()
    }
}

/// for tests: really crashes, or copies on a clipboard nobody else can see
pub fn test(kind: &str) -> i32 {
    init();
    match kind {
        "panic" => panic!("a test in {}", std::env::var("USERPROFILE").unwrap_or_default()),
        "thread" => _ = std::thread::Builder::new().name("worker".into()).spawn(|| panic!("a test")).unwrap().join(),
        "access" => unsafe { std::ptr::write_volatile(8 as *mut u32, 1) },
        "overflow" => {
            #[allow(unconditional_recursion)]
            fn deep(n: u64) -> u64 {
                let a = std::hint::black_box([n; 64]);
                deep(a[3] + 1) + a[5]
            }
            deep(1);
        }
        "copy" => {
            // the main thread already has a window of its own
            let r = std::thread::spawn(copy_hidden).join().unwrap();
            log(&format!("copy: {r:?}"));
            return !matches!(r, Ok(true)) as i32;
        }
        _ => return 2,
    }
    0
}

fn copy_hidden() -> windows::core::Result<bool> {
    use windows::Win32::System::StationsAndDesktops::*;
    unsafe {
        // clipboards belong to a window station, so the real one isn't touched
        let real = GetProcessWindowStation()?;
        let s = CreateWindowStationW(None, 0, 0x37F, None)?;
        SetProcessWindowStation(s)?;
        if GetProcessWindowStation()? == real {
            return Ok(false);
        }
        let d = CreateDesktopW(w!("Hidden"), None, None, Default::default(), GENERIC_ALL.0, None)?;
        SetThreadDesktop(d)?;
        let h = CreateWindowExW(Default::default(), w!("Static"), None, Default::default(), 0, 0, 1, 1, None, None, None, None)?;
        let text = "line one\r\nüñí line two";
        if !copy(h, text) {
            return Ok(false);
        }
        OpenClipboard(Some(h))?;
        let p = GlobalLock(HGLOBAL(GetClipboardData(13)?.0)) as *const u16;
        let back = PCWSTR(p).to_string().unwrap_or_default();
        let _ = CloseClipboard();
        Ok(back == text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexora-crash-{n}-{}", std::process::id())).join("logs");
        let _ = std::fs::remove_dir_all(d.parent().unwrap());
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn nothing_says_who_it_is() {
        let s = |t: &str| scrub(t, r"C:\Users\Ann Lee", "Ann Lee", "ANNS-PC");
        assert_eq!(s(r"no file c:\users\ann lee\AppData\x.dll"), r"no file %USERPROFILE%\AppData\x.dll");
        assert_eq!(s("C:/Users/Ann Lee/a"), "%USERPROFILE%/a");
        assert_eq!(s(r#"{"a":"C:\\Users\\Ann Lee\\b"}"#), r#"{"a":"%USERPROFILE%\\b"}"#);
        assert_eq!(s(r"D:\Users\bob\.cargo\lib.rs:3"), r"%USERPROFILE%\.cargo\lib.rs:3");
        assert_eq!(s("ann lee on anns-pc"), "<user> on <computer>");
        assert_eq!(s(r"can't write D:\Clips\Secret game\My clip 1.mp4, full"), r"can't write D:\Clips\Secret game\<capture>.mp4, full");
        assert_eq!(scrub("an animal, An", "", "an", ""), "<user> animal, <user>");
        assert_eq!(scrub("héé ünï", "", "", ""), "héé ünï");
    }
    #[test]
    fn crashes_are_kept_told_once_and_not_forever() {
        let d = dir("keep");
        std::fs::write(d.with_file_name("settings.json"), r#"{"fps":60,"folder":"D:\\Private","favorites":["x"],"source":"\\\\.\\DISPLAY2","app_vols":{"secretapp.exe":5}}"#).unwrap();
        log_to(&d, "line before");
        for i in 0..14 {
            std::fs::write(d.join(format!("crash-20200101-0000{i:02}.txt")), "old").unwrap();
        }
        crash_to(&d, "It broke", &stack());
        assert_eq!(crashes(&d).len(), KEEP);
        let c = last_in(&d).unwrap();
        for want in ["It broke", "+0x", "line before", "fps=60", "source=another screen", "app_vols=1", "Windows: 1"] {
            assert!(c.text.contains(want), "{want} missing in {}", c.text);
        }
        for no in ["Private", "secretapp", "DISPLAY2"] {
            assert!(!c.text.contains(no), "{no}");
        }
        assert!(report_in(&d).contains("Last crash"));
        seen_in(&d);
        assert!(last_in(&d).is_none());
        crash_to(&d, "Again", &[]);
        assert!(last_in(&d).unwrap().text.contains("Again"));
        std::fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }
    #[test]
    fn log_rolls_over() {
        let d = dir("roll");
        std::fs::write(d.join("nexora.log"), vec![b'x'; LOG_MAX as usize + 1]).unwrap();
        log_to(&d, "two\nlines");
        assert!(std::fs::read_to_string(d.join("nexora.log")).unwrap().ends_with("two lines\r\n"));
        assert!(d.join("nexora.old.log").exists());
        std::fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }
}
