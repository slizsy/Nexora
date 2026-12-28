//! How loud every program is, for what you hear, like the volume mixer in Windows. Also knows which programs make sound.
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::core::{HSTRING, Interface, PWSTR, Result, w};

/// the name for Windows' own beeps, which belong to no program
pub const SYSTEM: &str = "system sounds";

#[derive(Clone, PartialEq, Debug, Default)]
pub struct App {
    /// file name in small letters, the key of Settings::app_vols
    pub exe: String,
    pub name: String,
    /// percent
    pub vol: u32,
    pub mute: bool,
    /// how loud it is this moment, 0 to 1
    pub peak: f32,
}

/// parent, file name in small letters
pub type Procs = HashMap<u32, (u32, String)>;

pub fn procs() -> Procs {
    let mut all = Procs::new();
    unsafe {
        let Ok(s) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return all };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(s, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            all.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase()));
            ok = Process32NextW(s, &mut e).is_ok();
        }
        let _ = CloseHandle(s);
    }
    all
}

/// everything that has a way to make sound right now, on any speakers or headphones, and whose it is. 0 is Windows itself
pub fn sessions(list: &IMMDeviceEnumerator) -> Vec<(u32, IAudioSessionControl2)> {
    let mut all = vec![];
    unsafe {
        let Ok(devs) = list.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return all };
        for i in 0..devs.GetCount().unwrap_or(0) {
            // a device can vanish halfway, and then the others still count
            let _ = (|| -> Result<()> {
                let m: IAudioSessionManager2 = devs.Item(i)?.Activate(CLSCTX_ALL, None)?;
                let e = m.GetSessionEnumerator()?;
                for j in 0..e.GetCount()? {
                    let c: IAudioSessionControl2 = e.GetSession(j)?.cast()?;
                    if c.GetState()? == AudioSessionStateExpired {
                        continue;
                    }
                    let pid = if c.IsSystemSoundsSession() == S_OK { 0 } else { c.GetProcessId().unwrap_or(0) };
                    if pid != GetCurrentProcessId() {
                        all.push((pid, c));
                    }
                }
                Ok(())
            })();
        }
    }
    all
}

/// what the program calls itself, or else its file name
fn nice_name(pid: u32, exe: &str) -> String {
    let own = || unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        let path = HSTRING::from_wide(&b[..n as usize]);
        let mut info = vec![0u8; GetFileVersionInfoSizeW(&path, None) as usize];
        if info.is_empty() {
            return None;
        }
        GetFileVersionInfoW(&path, None, info.len() as u32, info.as_mut_ptr().cast()).ok()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        if !VerQueryValueW(info.as_ptr().cast(), w!("\\VarFileInfo\\Translation"), &mut p, &mut n).as_bool() || n < 4 {
            return None;
        }
        let lang = *(p as *const [u16; 2]);
        let what = HSTRING::from(format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", lang[0], lang[1]));
        if !VerQueryValueW(info.as_ptr().cast(), &what, &mut p, &mut n).as_bool() || n == 0 {
            return None;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p as *const u16, n as usize));
        let s = s.trim_matches(['\0', ' ']).to_string();
        (!s.is_empty()).then_some(s)
    };
    own().unwrap_or_else(|| {
        let s = exe.strip_suffix(".exe").unwrap_or(exe);
        let mut c = s.chars();
        c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
    })
}

enum Ask {
    Volume(Option<String>, u32),
    Mute(Option<String>, bool),
}

type Now = Arc<Mutex<(App, Vec<App>)>>;

/// runs from start until it's dropped, on a thread of its own, so nothing here ever waits for Windows
pub struct Mixer {
    ask: Sender<Ask>,
    now: Now,
}

impl Mixer {
    /// told is called, from another thread, whenever list has something new
    pub fn start(told: impl Fn() + Send + 'static) -> Self {
        let (ask, asked) = channel();
        let now = Now::default();
        let n = now.clone();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Err(e) = follow(&asked, &n, &told) {
                crate::crash::log(&format!("mixer: {e}"));
            }
        });
        Self { ask, now }
    }

    /// everything together, and every program
    pub fn list(&self) -> (App, Vec<App>) {
        self.now.lock().unwrap().clone()
    }

    /// percent. None is everything together
    pub fn set_volume(&self, exe: Option<&str>, vol: u32) {
        // right away in the list too, so a slider doesn't jump back while it's dragged
        self.change(exe, |a| a.vol = vol.min(100));
        let _ = self.ask.send(Ask::Volume(exe.map(Into::into), vol.min(100)));
    }

    pub fn set_mute(&self, exe: Option<&str>, on: bool) {
        self.change(exe, |a| a.mute = on);
        let _ = self.ask.send(Ask::Mute(exe.map(Into::into), on));
    }

    fn change(&self, exe: Option<&str>, f: impl FnOnce(&mut App)) {
        let mut n = self.now.lock().unwrap();
        match exe {
            None => f(&mut n.0),
            Some(e) => _ = n.1.iter_mut().find(|a| a.exe == e).map(f),
        }
    }
}

/// one stream of a program: its volume and how loud it is
struct Part {
    exe: String,
    name: String,
    vol: ISimpleAudioVolume,
    meter: Option<IAudioMeterInformation>,
}

fn percent(v: f32) -> u32 {
    (v * 100.0).round() as u32
}

fn follow(asked: &Receiver<Ask>, now: &Now, told: &impl Fn()) -> Result<()> {
    unsafe {
        let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let mut names: HashMap<String, String> = HashMap::new();
        let mut main: Option<(IAudioEndpointVolume, Option<IAudioMeterInformation>)> = None;
        let mut parts: Vec<Part> = vec![];
        let mut looked: Option<Instant> = None;
        loop {
            // new programs, and other headphones
            if looked.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                looked = Some(Instant::now());
                main = list.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| Some((d.Activate(CLSCTX_ALL, None).ok()?, d.Activate(CLSCTX_ALL, None).ok())));
                let ses = sessions(&list);
                let all = if ses.is_empty() { Procs::new() } else { procs() };
                parts = ses
                    .into_iter()
                    .filter_map(|(pid, c)| {
                        let exe = if pid == 0 { SYSTEM.into() } else { all.get(&pid)?.1.clone() };
                        // another copy, like the frame rate helper
                        if exe == "nexora.exe" {
                            return None;
                        }
                        let name = names.entry(exe.clone()).or_insert_with(|| if pid == 0 { "System sounds".into() } else { nice_name(pid, &exe) });
                        Some(Part { name: name.clone(), exe, vol: c.cast().ok()?, meter: c.cast().ok() })
                    })
                    .collect();
            }
            let apps = gather(parts.iter().map(|p| App {
                exe: p.exe.clone(),
                name: p.name.clone(),
                vol: percent(p.vol.GetMasterVolume().unwrap_or(1.0)),
                mute: p.vol.GetMute().is_ok_and(|m| m.as_bool()),
                peak: p.meter.as_ref().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0),
            }));
            let all = main.as_ref().map_or(App { name: "No speakers".into(), ..Default::default() }, |(v, m)| App {
                exe: String::new(),
                name: "Everything".into(),
                vol: percent(v.GetMasterVolumeLevelScalar().unwrap_or(1.0)),
                mute: v.GetMute().is_ok_and(|m| m.as_bool()),
                peak: m.as_ref().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0),
            });
            // what was asked goes first, or the list would show the old volume for a moment
            let mut next = asked.try_recv();
            if matches!(next, Err(std::sync::mpsc::TryRecvError::Empty)) {
                let new = (all, apps);
                let mut n = now.lock().unwrap();
                if differs(&n, &new) {
                    *n = new;
                    drop(n);
                    told();
                } else {
                    drop(n);
                }
                next = asked.recv_timeout(Duration::from_millis(50)).map_err(|e| match e {
                    std::sync::mpsc::RecvTimeoutError::Timeout => std::sync::mpsc::TryRecvError::Empty,
                    std::sync::mpsc::RecvTimeoutError::Disconnected => std::sync::mpsc::TryRecvError::Disconnected,
                });
            }
            loop {
                match next {
                    Ok(Ask::Volume(None, v)) => _ = main.as_ref().map(|m| m.0.SetMasterVolumeLevelScalar(v as f32 / 100.0, std::ptr::null())),
                    Ok(Ask::Mute(None, on)) => _ = main.as_ref().map(|m| m.0.SetMute(on, std::ptr::null())),
                    Ok(Ask::Volume(Some(e), v)) => parts.iter().filter(|p| p.exe == e).for_each(|p| _ = p.vol.SetMasterVolume(v as f32 / 100.0, std::ptr::null())),
                    Ok(Ask::Mute(Some(e), on)) => parts.iter().filter(|p| p.exe == e).for_each(|p| _ = p.vol.SetMute(on, std::ptr::null())),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
                next = asked.try_recv();
            }
        }
    }
}

/// whether it's worth painting again. levels wobble by amounts nobody can see
fn differs(a: &(App, Vec<App>), b: &(App, Vec<App>)) -> bool {
    let flat = |a: &App| App { peak: (a.peak.clamp(0.0, 1.0).sqrt() * 100.0).round(), ..a.clone() };
    flat(&a.0) != flat(&b.0) || a.1.len() != b.1.len() || a.1.iter().zip(&b.1).any(|(a, b)| flat(a) != flat(b))
}

/// one entry per program, by name, with Windows' own sounds last
fn gather(parts: impl Iterator<Item = App>) -> Vec<App> {
    let mut v: Vec<App> = vec![];
    for p in parts {
        match v.iter_mut().find(|a| a.exe == p.exe) {
            Some(a) => {
                a.vol = a.vol.max(p.vol);
                a.mute &= p.mute;
                a.peak = a.peak.max(p.peak);
            }
            None => v.push(p),
        }
    }
    v.sort_by_key(|a| (a.exe == SYSTEM, a.name.to_lowercase()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_entry_per_program() {
        let a = |exe: &str, vol, mute, peak| App { exe: exe.into(), name: exe.to_uppercase(), vol, mute, peak };
        let v = gather([a(SYSTEM, 100, false, 0.0), a("discord.exe", 40, true, 0.1), a("browser.exe", 100, false, 0.0), a("discord.exe", 50, false, 0.3)].into_iter());
        assert_eq!(v.iter().map(|a| a.exe.as_str()).collect::<Vec<_>>(), ["browser.exe", "discord.exe", SYSTEM]);
        assert_eq!((v[1].vol, v[1].mute, v[1].peak), (50, false, 0.3), "muted only when all of it is");
    }

    /// only ever changes the volume of a tone of our own
    #[test]
    #[ignore = "plays a tone too quiet to hear"]
    fn changes_one_program() {
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        let tone = crate::audio::tests::Tone::new("21000");
        std::thread::sleep(Duration::from_millis(1200));
        let told = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let t = told.clone();
        let m = Mixer::start(move || _ = t.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        std::thread::sleep(Duration::from_millis(700));
        let (all, before) = m.list();
        let mine = |l: &[App]| l.iter().find(|a| a.exe == me).cloned();
        println!("{} programs, everything at {}%, ours {:?}, named: {:?}", before.len(), all.vol, mine(&before), before.iter().map(|a| &a.name).collect::<Vec<_>>());
        assert_eq!(mine(&before).unwrap().vol, 100);
        assert!(mine(&before).unwrap().peak > 0.0);
        m.set_volume(Some(&me), 35);
        m.set_mute(Some(&me), true);
        std::thread::sleep(Duration::from_millis(300));
        let (all2, after) = m.list();
        let a = mine(&after).unwrap();
        assert_eq!((a.vol, a.mute), (35, true));
        // back to how it was: Windows remembers volumes by program
        m.set_mute(Some(&me), false);
        m.set_volume(Some(&me), 100);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(mine(&m.list().1).map(|a| (a.vol, a.mute)), Some((100, false)));
        assert_eq!(all.vol, all2.vol);
        for b in before.iter().filter(|b| b.exe != me) {
            assert!(after.iter().all(|a| a.exe != b.exe || (a.vol, a.mute) == (b.vol, b.mute)), "{} changed", b.name);
        }
        drop(tone);
        std::thread::sleep(Duration::from_millis(900));
        assert!(mine(&m.list().1).is_none(), "gone once it stopped");
        let n = told.load(std::sync::atomic::Ordering::Relaxed);
        drop(m);
        std::thread::sleep(Duration::from_millis(200));
        let end = told.load(std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        assert!(n > 0 && end == told.load(std::sync::atomic::Ordering::Relaxed), "still running");
    }
}
