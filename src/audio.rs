//! What the PC plays and the microphone, mixed and turned into aac.
//!
//! Normally one stream has everything the PC plays. Once a program gets its own volume (Settings::app_vols), its sound is
//! captured apart from the rest. Windows hands that over after the volume mixer and at the same level as the normal stream
//! (measured, see the `probe` test), so 100% sounds the same either way. Taking one stream away from another isn't an
//! option: they can be some samples apart.
use crate::recorder::{Kind, Store};
use crate::video::now;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{Error, Interface, Result, implement, w};

const RATE: i64 = 48000;
const RING: i64 = RATE * 2;
/// samples it takes to go from one source to another
const FADE: i64 = RATE / 100;
/// samples in one aac packet
const BLOCK: i64 = 1024;
const FORMAT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: 3, // float
    nChannels: 2,
    nSamplesPerSec: RATE as u32,
    nAvgBytesPerSec: RATE as u32 * 8,
    nBlockAlign: 8,
    wBitsPerSample: 32,
    cbSize: 0,
};

/// two seconds of sound, addressed by when it was heard
struct Track {
    buf: Vec<[f32; 2]>,
    next: Option<i64>,
}

impl Track {
    fn new() -> Self {
        Self { buf: vec![[0.0; 2]; RING as usize], next: None }
    }

    fn add(&mut self, at: i64, s: &[[f32; 2]]) {
        // timestamps wobble a little. follow the count, and jump only after a real gap
        let mut i = match self.next {
            Some(n) if (n - at).abs() < RATE / 50 => n,
            _ => at,
        };
        for v in s {
            if i >= 0 {
                self.buf[(i % RING) as usize] = *v;
            }
            i += 1;
        }
        self.next = Some(i);
    }

    /// the same, but only what's between from and to, faded at both ends so nothing clicks
    fn take_part(&mut self, at: i64, mix: &mut [[f32; 2]], vol: f32, (from, to): (i64, i64)) {
        if at >= from.saturating_add(FADE) && at + mix.len() as i64 <= to {
            return self.take(at, mix, vol);
        }
        let ramp = |i: i64, start: i64| (i.saturating_sub(start) as f32 / FADE as f32).clamp(0.0, 1.0);
        for (k, m) in mix.iter_mut().enumerate() {
            let i = at + k as i64;
            let v = std::mem::take(&mut self.buf[(i % RING) as usize]);
            let vol = vol * ramp(i, from) * (1.0 - ramp(i, to));
            m[0] += v[0] * vol;
            m[1] += v[1] * vol;
        }
    }

    /// adds a block to the mix and leaves silence behind
    fn take(&mut self, at: i64, mix: &mut [[f32; 2]], vol: f32) {
        for (k, m) in mix.iter_mut().enumerate() {
            let v = std::mem::take(&mut self.buf[((at + k as i64) % RING) as usize]);
            m[0] += v[0] * vol;
            m[1] += v[1] * vol;
        }
    }
}

/// keeps listening, also when the headphones are swapped for others
fn listen(mic: bool, start: i64, to: &Source, on: &AtomicBool, stop: &AtomicBool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    while !stop.load(Acquire) {
        if on.load(Acquire)
            && let Err(e) = listen_once(mic, start, to, on, stop)
        {
            crate::crash::log(&format!("{}: {e}", if mic { "microphone" } else { "pc sound" }));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn listen_once(mic: bool, start: i64, to: &Source, on: &AtomicBool, stop: &AtomicBool) -> Result<()> {
    unsafe {
        let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let flow = if mic { eCapture } else { eRender };
        let dev = list.GetDefaultAudioEndpoint(flow, eConsole)?;
        let id = dev.GetId()?;
        let id_text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0.cast()));
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if !mic {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, &FORMAT, None)?;
        let mut looked = now();
        pump(&client, start, to, || {
            if stop.load(Acquire) || !on.load(Acquire) {
                return Ok(false);
            }
            if now() - looked > 10_000_000 {
                looked = now();
                let id = list.GetDefaultAudioEndpoint(flow, eConsole)?.GetId()?;
                let same = id.to_string().is_ok_and(|s| s == id_text);
                CoTaskMemFree(Some(id.0.cast()));
                return Ok(same);
            }
            Ok(true)
        })
    }
}

/// puts what a stream hands over in its track, for as long as go says so
fn pump(client: &IAudioClient, start: i64, to: &Source, mut go: impl FnMut() -> Result<bool>) -> Result<()> {
    unsafe {
        let event = CreateEventW(None, false, false, None)?;
        let mut run = || -> Result<()> {
            client.SetEventHandle(event)?;
            let cap: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            to.up.store(true, Release);
            while go()? {
                WaitForSingleObject(event, 200);
                while cap.GetNextPacketSize()? > 0 {
                    let (mut p, mut n, mut fl, mut at) = (std::ptr::null_mut(), 0, 0, 0);
                    cap.GetBuffer(&mut p, &mut n, &mut fl, None, Some(&mut at))?;
                    if fl & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                        let s = std::slice::from_raw_parts(p as *const [f32; 2], n as usize);
                        to.track.lock().unwrap().add((at as i64 - start) * RATE / 10_000_000, s);
                    }
                    cap.ReleaseBuffer(n)?;
                }
            }
            Ok(())
        };
        let r = run();
        to.up.store(false, Release);
        let _ = client.Stop();
        let _ = CloseHandle(event);
        r
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(std::sync::mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// the sound of one program and what it started, or of everything else. needs Windows 10 2004
fn open_program(pid: u32, only: bool) -> Result<IAudioClient> {
    unsafe {
        let mut p = AUDIOCLIENT_ACTIVATION_PARAMS { ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, ..Default::default() };
        p.Anonymous.ProcessLoopbackParams = AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
            TargetProcessId: pid,
            ProcessLoopbackMode: if only { PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE } else { PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE },
        };
        // points at p, so it must never be cleaned up as if it owned that
        let mut v = std::mem::ManuallyDrop::new(PROPVARIANT::default());
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB { cbSize: size_of_val(&p) as u32, pBlobData: (&raw mut p).cast() };
        let (tx, rx) = std::sync::mpsc::channel();
        let done: IActivateAudioInterfaceCompletionHandler = Done(tx).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*v), &done)?;
        rx.recv_timeout(Duration::from_secs(3)).map_err(|_| Error::new(E_FAIL, "Windows didn't answer"))?;
        let (mut hr, mut got) = (E_FAIL, None);
        op.GetActivateResult(&mut hr, &mut got)?;
        hr.ok()?;
        let client: IAudioClient = got.ok_or(Error::from(E_POINTER))?.cast()?;
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, &FORMAT, None)?;
        Ok(client)
    }
}

/// one stream that's being listened to
struct Source {
    track: Mutex<Track>,
    /// whose volume it follows
    exe: Option<String>,
    /// 1 is unchanged. an f32 in disguise
    gain: AtomicU32,
    up: AtomicBool,
    failed: AtomicBool,
    stop: AtomicBool,
}

impl Source {
    fn new(exe: Option<String>, gain: f32) -> Arc<Self> {
        let no = || AtomicBool::new(false);
        Arc::new(Self { track: Mutex::new(Track::new()), exe, gain: gain.to_bits().into(), up: no(), failed: no(), stop: no() })
    }
}

/// streams that together are the PC's sound, from one moment to another
struct Group {
    when: Mutex<(i64, i64)>,
    sources: Vec<Arc<Source>>,
}

impl Drop for Group {
    fn drop(&mut self) {
        self.sources.iter().for_each(|s| s.stop.store(true, Release));
    }
}

type Vols = std::collections::BTreeMap<String, u32>;

/// a stream that's needed: this program and what it started, or everything but that
#[derive(Clone, PartialEq, Debug)]
struct Want {
    pid: u32,
    only: bool,
    exe: Option<String>,
}

/// which streams give every program its own volume, never the same sound twice. None: the normal one will do.
/// `up` gives a program's parent
fn plan(playing: &[(u32, String)], parent: impl Fn(u32) -> Option<(u32, String)>, vols: &Vols) -> Option<Vec<Want>> {
    let vol = |exe: &str| vols.get(exe).copied().unwrap_or(100);
    if playing.iter().all(|p| vol(&p.1) == 100) {
        return None;
    }
    let within = |mut pid: u32, root: u32| {
        // broken family trees can go round in circles
        for _ in 0..64 {
            if pid == root {
                return true;
            }
            match parent(pid) {
                Some((p, _)) if p != 0 => pid = p,
                _ => return false,
            }
        }
        false
    };
    // from the program's own first process when that has nothing else in it, so sound from its other ones is caught too
    let same = |root: u32, v: u32| playing.iter().all(|p| !within(p.0, root) || vol(&p.1) == v);
    let root = |pid: u32, exe: &str| {
        let mut top = pid;
        while let Some((p, e)) = parent(top).filter(|(p, _)| *p != 0)
            && e == exe
            && p != pid
            && same(p, vol(exe))
        {
            top = p;
        }
        top
    };
    let mut tops: Vec<(u32, &str)> = vec![];
    for (pid, exe) in playing {
        // one that holds a program with another volume can't be captured without it. then its own sound is left out,
        // as the other one may be there to be kept private
        if same(*pid, vol(exe)) {
            let r = root(*pid, exe);
            if !tops.iter().any(|t| t.0 == r) {
                tops.push((r, exe));
            }
        }
    }
    let all = tops.clone();
    tops.retain(|t| !all.iter().any(|o| o.0 != t.0 && within(t.0, o.0)));
    let changed: Vec<_> = tops.iter().filter(|t| vol(t.1) != 100).collect();
    let want = |t: &(u32, &str)| Want { pid: t.0, only: true, exe: Some(t.1.to_string()) };
    // just one: everything else in one go, which can't miss programs that start later or Windows' own sounds
    if let [one] = changed[..]
        && playing.iter().all(|p| vol(&p.1) == 100 || within(p.0, one.0))
    {
        let mut v = vec![Want { pid: one.0, only: false, exe: None }];
        v.extend((vol(one.1) > 0).then(|| want(one)));
        return Some(v);
    }
    let mut v: Vec<Want> = tops.iter().filter(|t| vol(t.1) > 0).map(want).collect();
    v.sort_by_key(|w| w.pid);
    Some(v)
}

/// what the PC plays, from whichever streams are right at the moment
struct Pc {
    start: i64,
    /// the normal stream comes first and is always there
    groups: Mutex<Vec<Arc<Group>>>,
    /// whether the normal stream is wanted
    plain: AtomicBool,
}

impl Pc {
    fn new(start: i64, sound: bool) -> Self {
        let all = Group { when: Mutex::new((i64::MIN, i64::MAX)), sources: vec![Source::new(None, 1.0)] };
        Self { start, groups: Mutex::new(vec![Arc::new(all)]), plain: sound.into() }
    }

    fn normal(&self) -> Arc<Group> {
        self.groups.lock().unwrap()[0].clone()
    }

    fn mix(&self, at: i64, mix: &mut [[f32; 2]], vol: f32) {
        let groups = self.groups.lock().unwrap().clone();
        for g in &groups {
            let when = *g.when.lock().unwrap();
            for s in &g.sources {
                s.track.lock().unwrap().take_part(at, mix, vol * f32::from_bits(s.gain.load(Relaxed)), when);
            }
        }
    }

    /// starts the streams for a plan and waits until they run. None if Windows won't
    fn open(&self, want: &[Want], vols: &Vols, stop: &AtomicBool) -> Option<Arc<Group>> {
        let start = self.start;
        let g = Group {
            when: Mutex::new((i64::MAX, i64::MAX)),
            sources: want.iter().map(|w| Source::new(w.exe.clone(), gain(&w.exe, vols))).collect(),
        };
        for (w, s) in want.iter().zip(&g.sources) {
            let (w, s) = (w.clone(), s.clone());
            std::thread::spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                if let Err(e) = open_program(w.pid, w.only).and_then(|c| pump(&c, start, &s, || Ok(!s.stop.load(Acquire)))) {
                    crate::crash::log(&format!("sound of one program: {e}"));
                    s.failed.store(true, Release);
                }
            });
        }
        self.wait(&g, stop).then(|| Arc::new(g))
    }

    fn wait(&self, g: &Group, stop: &AtomicBool) -> bool {
        for _ in 0..200 {
            if g.sources.iter().all(|s| s.up.load(Acquire)) {
                return true;
            }
            if stop.load(Acquire) || g.sources.iter().any(|s| s.failed.load(Acquire)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// keeps the streams right for the volumes and the programs that are playing
    fn follow(&self, on: &Switches, stop: &AtomicBool) {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let list: Option<IMMDeviceEnumerator> = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
        let normal = self.normal();
        // None is the normal stream
        let mut now_on: Option<(Vec<Want>, Arc<Group>)> = None;
        // what's faded out, and when it can go
        let mut old: Vec<(i64, Option<Arc<Group>>)> = vec![];
        let (mut looked, mut changed) = (0, 0);
        let mut family: (Vec<u32>, crate::mixer::Procs) = Default::default();
        let sample = || (now() - self.start) * RATE / 10_000_000;
        while !stop.load(Acquire) {
            std::thread::sleep(Duration::from_millis(50));
            let sound = on.sound.load(Acquire);
            old.retain(|(when, g)| {
                let keep = sample() < *when;
                if !keep {
                    match g {
                        Some(g) => self.groups.lock().unwrap().retain(|o| !Arc::ptr_eq(o, g)),
                        None => self.plain.store(false, Release),
                    }
                }
                keep
            });
            let vols = on.apps.lock().unwrap().clone();
            if vols.values().any(|v| *v != 100) {
                changed = now();
            }
            if !sound {
                if let Some((_, g)) = now_on.take() {
                    self.groups.lock().unwrap().retain(|o| !Arc::ptr_eq(o, &g));
                    *normal.when.lock().unwrap() = (i64::MIN, i64::MAX);
                }
                old.retain(|o| o.1.is_some());
                self.plain.store(false, Release);
                continue;
            }
            if now_on.is_none() {
                self.plain.store(true, Release);
            }
            // moving a slider past 100% shouldn't switch back and forth
            let want = if now_on.is_some() && now() - changed < 20_000_000 && vols.values().all(|v| *v == 100) {
                now_on.as_ref().map(|n| n.0.clone())
            } else if vols.values().all(|v| *v == 100) {
                None
            } else {
                if now() - looked < 2_500_000 && !now_on.as_ref().is_some_and(|n| n.1.sources.iter().any(|s| s.failed.load(Acquire))) {
                    if let Some((_, g)) = &now_on {
                        turn(g, &vols);
                    }
                    continue;
                }
                looked = now();
                let Some(list) = &list else { continue };
                let mut pids: Vec<u32> = crate::mixer::sessions(list).iter().map(|s| s.0).filter(|p| *p != 0).collect();
                pids.sort_unstable();
                pids.dedup();
                if pids != family.0 {
                    family = (pids, crate::mixer::procs());
                }
                let all = &family.1;
                let playing: Vec<_> = family.0.iter().filter_map(|p| Some((*p, all.get(p)?.1.clone()))).collect();
                plan(&playing, |p| parent(all, p), &vols)
            };
            let dead = now_on.as_ref().is_some_and(|n| n.1.sources.iter().any(|s| s.failed.load(Acquire)));
            if want.as_ref() == now_on.as_ref().map(|n| &n.0) && !dead {
                if let Some((_, g)) = &now_on {
                    turn(g, &vols);
                }
                continue;
            }
            // the new streams run before the old ones stop, and all switch at the same sample
            let next = match &want {
                Some(w) => match self.open(w, &vols, stop) {
                    Some(g) => {
                        self.groups.lock().unwrap().push(g.clone());
                        g
                    }
                    None => {
                        // Windows is too old, or the program just went away
                        looked = now() + 10_000_000;
                        continue;
                    }
                },
                None => {
                    old.retain(|o| o.1.is_some());
                    self.plain.store(true, Release);
                    if !self.wait(&normal, stop) {
                        continue;
                    }
                    normal.clone()
                }
            };
            let cut = sample() + RATE / 50;
            let last = now_on.take().map(|n| n.1);
            last.as_ref().unwrap_or(&normal).when.lock().unwrap().1 = cut;
            *next.when.lock().unwrap() = (cut, i64::MAX);
            old.push((cut + RATE / 2, last));
            now_on = want.map(|w| (w, next));
        }
    }
}

fn gain(exe: &Option<String>, vols: &Vols) -> f32 {
    exe.as_ref().and_then(|e| vols.get(e)).map_or(1.0, |v| *v as f32 / 100.0)
}

fn turn(g: &Group, vols: &Vols) {
    g.sources.iter().for_each(|s| s.gain.store(gain(&s.exe, vols).to_bits(), Relaxed));
}

/// Windows gives numbers out again, so a "parent" that's younger than its child isn't one
fn parent(all: &crate::mixer::Procs, pid: u32) -> Option<(u32, String)> {
    let born = |pid| unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut t = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut t;
        let r = GetProcessTimes(p, a, b, c, d);
        let _ = CloseHandle(p);
        r.ok()?;
        Some((t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64)
    };
    let up = all.get(&pid)?.0;
    let exe = all.get(&up)?.1.clone();
    match (born(up), born(pid)) {
        (Some(a), Some(b)) if a > b => None,
        _ => Some((up, exe)),
    }
}

struct Aac(IMFTransform);

impl Aac {
    fn new() -> Result<Self> {
        unsafe {
            let m: IMFTransform = CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)?;
            let kind = |sub| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE as u32)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                Ok(t)
            };
            let i = kind(&MFAudioFormat_PCM)?;
            i.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            i.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE as u32 * 4)?;
            m.SetInputType(0, &i, 0)?;
            let o = kind(&MFAudioFormat_AAC)?;
            o.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24000)?;
            m.SetOutputType(0, &o, 0)?;
            m.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(Self(m))
        }
    }

    fn put(&self, at: i64, mix: &[[f32; 2]], store: &Store) -> Result<()> {
        unsafe {
            let pcm: Vec<i16> = mix.iter().flatten().map(|v| (limit(*v) * 32767.0) as i16).collect();
            let len = pcm.len() as u32 * 2;
            let b = MFCreateMemoryBuffer(len)?;
            let mut to = std::ptr::null_mut();
            b.Lock(&mut to, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr().cast(), to, len as usize);
            b.Unlock()?;
            b.SetCurrentLength(len)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(at * 10_000_000 / RATE)?;
            s.SetSampleDuration(BLOCK * 10_000_000 / RATE)?;
            self.0.ProcessInput(0, &s, 0)?;
            loop {
                let out = MFCreateSample()?;
                out.AddBuffer(&MFCreateMemoryBuffer(8192)?)?;
                let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: std::mem::ManuallyDrop::new(Some(out.clone())), ..Default::default() }];
                let mut st = 0;
                let r = self.0.ProcessOutput(0, &mut o, &mut st);
                drop(std::mem::ManuallyDrop::take(&mut o[0].pSample));
                drop(std::mem::ManuallyDrop::take(&mut o[0].pEvents));
                match r {
                    Ok(()) => store.push(Kind::Audio, crate::video::packet(&out, true)?),
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
        }
    }
}

/// leaves normal levels alone and rounds off what would clip when game and voice are loud together
fn limit(v: f32) -> f32 {
    let a = v.abs();
    if a <= 0.8 { v } else { v.signum() * (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh()) }
}

pub struct Switches {
    pub sound: AtomicBool,
    pub mic: AtomicBool,
    /// percent
    pub sound_vol: AtomicU32,
    pub mic_vol: AtomicU32,
    /// percent by program, see Settings::app_vols
    pub apps: Mutex<std::collections::BTreeMap<String, u32>>,
}

pub fn run(start: i64, tone: bool, on: Arc<Switches>, store: &Store, stop: &AtomicBool) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let aac = Aac::new()?;
    store.set_type(Kind::Audio, unsafe { aac.0.GetOutputCurrentType(0)? });
    let (pc, mic) = (Pc::new(start, on.sound.load(Acquire)), Source::new(None, 1.0));
    let normal = pc.normal();
    std::thread::scope(|s| {
        if !tone {
            s.spawn(|| listen(false, start, &normal.sources[0], &pc.plain, stop));
            s.spawn(|| pc.follow(&on, stop));
            s.spawn(|| listen(true, start, &mic, &on.mic, stop));
        }
        let mut task = 0;
        let _ = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task) };
        let mut at = ((now() - start) * RATE / 10_000_000).max(0);
        let mut mix = vec![[0.0f32; 2]; BLOCK as usize];
        while !stop.load(Acquire) {
            // a little behind, so late sound still makes it in
            let due = start + (at + BLOCK) * 10_000_000 / RATE + 1_200_000;
            let left = due - now();
            if left > 0 {
                std::thread::sleep(Duration::from_nanos(left as u64 * 100));
            }
            mix.fill([0.0; 2]);
            if tone {
                for (i, m) in mix.iter_mut().enumerate() {
                    *m = [((at + i as i64) as f32 % 48000.0 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 0.25; 2];
                }
            }
            pc.mix(at, &mut mix, on.sound_vol.load(Relaxed) as f32 / 100.0);
            mic.track.lock().unwrap().take(at, &mut mix, on.mic_vol.load(Relaxed) as f32 / 100.0);
            if let Err(e) = aac.put(at, &mix, store) {
                // the listeners have to go too, or this would wait for them forever
                stop.store(true, Release);
                return Err(e);
            }
            at += BLOCK;
        }
        // the program streams aren't part of the scope
        pc.groups.lock().unwrap().truncate(1);
        Ok(())
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    #[test]
    fn small_wobble_stays_joined_and_gaps_are_silent() {
        let mut t = Track::new();
        t.add(100, &[[1.0; 2]; 10]);
        t.add(113, &[[1.0; 2]; 10]); // 3 late: joined on
        t.add(5000, &[[1.0; 2]; 10]); // a real gap
        let mut m = vec![[0.0; 2]; 5100];
        t.take(0, &mut m, 1.0);
        assert_eq!((m[99][0], m[100][0], m[119][0], m[120][0]), (0.0, 1.0, 1.0, 0.0));
        assert_eq!((m[4999][0], m[5000][0], m[5010][0]), (0.0, 1.0, 0.0));
        let mut again = vec![[0.0; 2]; 200];
        t.take(0, &mut again, 1.0);
        assert!(again.iter().all(|v| v[0] == 0.0), "old sound would repeat");
    }
    #[test]
    fn limiter_never_clips() {
        assert_eq!(limit(0.5), 0.5);
        assert!(limit(4.0) <= 1.0 && limit(-4.0) >= -1.0);
    }

    /// plays very quiet tones until killed, for the measurements below. "440" or "440,880", where a child plays the second
    #[test]
    #[ignore = "started by the tests below"]
    fn tone_child() {
        let Ok(want) = std::env::var("NEXORA_TONE") else { return };
        let (hz, rest) = want.split_once(',').unwrap_or((&want, ""));
        let kid = (!rest.is_empty()).then(|| Tone::new(rest));
        let hz: f64 = hz.parse().unwrap();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let c: IAudioClient = list.GetDefaultAudioEndpoint(eRender, eConsole).unwrap().Activate(CLSCTX_ALL, None).unwrap();
            c.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 2_000_000, 0, &FORMAT, None).unwrap();
            // Windows remembers volumes by program, also from a test that was cut off
            let v: ISimpleAudioVolume = c.GetService().unwrap();
            v.SetMasterVolume(1.0, std::ptr::null()).unwrap();
            v.SetMute(false, std::ptr::null()).unwrap();
            let out: IAudioRenderClient = c.GetService().unwrap();
            let size = c.GetBufferSize().unwrap();
            let mut n = 0u64;
            let end = std::time::Instant::now() + Duration::from_secs(40);
            c.Start().unwrap();
            while std::time::Instant::now() < end {
                let free = size - c.GetCurrentPadding().unwrap();
                let p = out.GetBuffer(free).unwrap() as *mut [f32; 2];
                for i in 0..free as usize {
                    *p.add(i) = [(n as f64 * hz * std::f64::consts::TAU / RATE as f64).sin() as f32 * QUIET; 2];
                    n += 1;
                }
                out.ReleaseBuffer(free, 0).unwrap();
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        drop(kid);
    }

    /// so other sound doesn't drown it, the tests play above what music and games have
    const QUIET: f32 = 0.0005;

    pub struct Tone(std::process::Child);
    impl Tone {
        pub fn new(hz: &str) -> Self {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args(["--ignored", "--exact", "audio::tests::tone_child"]).env("NEXORA_TONE", hz).stdout(std::process::Stdio::null());
            Self(c.spawn().unwrap())
        }
    }
    impl Drop for Tone {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// (loudness, phase) of one tone, compared to how loud the test plays it
    fn heard(s: &[[f32; 2]], hz: f64) -> (f64, f64) {
        let (mut a, mut b) = (0.0, 0.0);
        for (i, v) in s.iter().enumerate() {
            // fades in and out, so other sounds don't leak into the measurement
            let win = 1.0 - (i as f64 * std::f64::consts::TAU / s.len() as f64).cos();
            let t = i as f64 * hz * std::f64::consts::TAU / RATE as f64;
            a += v[0] as f64 * win * t.cos();
            b += v[0] as f64 * win * t.sin();
        }
        (2.0 * a.hypot(b) / s.len() as f64 / QUIET as f64, a.atan2(b))
    }

    #[test]
    #[ignore = "plays a tone too quiet to hear"]
    fn probe() {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let t = Tone::new("21000,20500");
        std::thread::sleep(Duration::from_millis(1500));
        let procs = crate::mixer::procs();
        let kid = *procs.iter().find(|(_, p)| p.0 == t.0.id() && p.1.contains("nexora")).unwrap().0;
        let list: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap() };
        let ses = crate::mixer::sessions(&list);
        println!("{} sessions, ours: {}", ses.len(), ses.iter().filter(|s| s.0 == t.0.id() || s.0 == kid).count());
        let vol = |pid: u32, v: f32| for (_, c) in ses.iter().filter(|s| s.0 == pid) { unsafe { c.cast::<ISimpleAudioVolume>().unwrap().SetMasterVolume(v, std::ptr::null()).unwrap() } };
        for v in [1.0, 0.25, 1.0] {
            vol(t.0.id(), v);
            let start = now();
            let stop = AtomicBool::new(false);
            let on = AtomicBool::new(true);
            let tr: Vec<_> = (0..5).map(|_| Source::new(None, 1.0)).collect();
            std::thread::scope(|s| {
                s.spawn(|| listen(false, start, &tr[0], &on, &stop));
                for (i, (pid, only)) in [(t.0.id(), true), (kid, true), (t.0.id(), false), (std::process::id(), false)].into_iter().enumerate() {
                    let (tr, stop) = (&tr[i + 1], &stop);
                    s.spawn(move || { let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }; pump(&open_program(pid, only).unwrap(), start, tr, || Ok(!stop.load(Acquire))).unwrap() });
                }
                std::thread::sleep(Duration::from_millis(1700));
                stop.store(true, Release);
            });
            let mut got = vec![];
            for (n, t) in ["endpoint", "parent tree", "child only", "all but the tree", "all but this test"].iter().zip(&tr) {
                let mut m = vec![[0.0; 2]; 48000];
                t.track.lock().unwrap().take(28800, &mut m, 1.0);
                println!("volume {v} {n:18} 21 kHz {:.4?}  20.5 kHz {:.4?}", heard(&m, 21000.0), heard(&m, 20500.0));
                got.push(m);
            }
            let left: Vec<[f32; 2]> = got[1].iter().zip(&got[2]).map(|(a, b)| [a[0] - b[0], 0.0]).collect();
            println!("tree minus child, 20.5 kHz left: {:.5}", heard(&left, 20500.0).0);
        }
    }

    #[test]
    fn plans_never_have_a_sound_twice() {
        // 1 explorer started everything. discord is 10 with its sound in 11, 20 is steam that started game 21, 30 a browser
        let tree = [(1, 0, "explorer.exe"), (10, 1, "discord.exe"), (11, 10, "discord.exe"), (20, 1, "steam.exe"), (21, 20, "game.exe"), (30, 1, "browser.exe")];
        let up = |p: u32| {
            let t = tree.iter().find(|t| t.0 == p)?;
            tree.iter().find(|o| o.0 == t.1).map(|o| (o.0, o.2.to_string()))
        };
        let run = |pids: &[u32], vols: &[(&str, u32)]| {
            let playing: Vec<_> = pids.iter().map(|p| (*p, tree.iter().find(|t| t.0 == *p).unwrap().2.to_string())).collect();
            plan(&playing, up, &vols.iter().map(|v| (v.0.to_string(), v.1)).collect())
                .map(|v| v.iter().map(|w| (w.pid, w.only)).collect::<Vec<_>>())
        };
        assert_eq!(run(&[11, 21, 30], &[]), None);
        assert_eq!(run(&[21, 30], &[("discord.exe", 0)]), None, "not running");
        assert_eq!(run(&[11, 21, 30], &[("discord.exe", 0)]), Some(vec![(10, false)]), "all but the whole program");
        assert_eq!(run(&[11, 21, 30], &[("discord.exe", 50)]), Some(vec![(10, false), (10, true)]));
        assert_eq!(run(&[11, 21, 30], &[("discord.exe", 0), ("browser.exe", 50)]), Some(vec![(21, true), (30, true)]));
        assert_eq!(run(&[11, 20, 21, 30], &[("discord.exe", 0), ("browser.exe", 0)]), Some(vec![(20, true)]), "steam has the game in it");
        assert_eq!(run(&[20, 21], &[("game.exe", 0)]), Some(vec![(21, false)]));
        assert_eq!(run(&[20, 21], &[("steam.exe", 0), ("game.exe", 50)]), Some(vec![(21, true)]));
        assert_eq!(run(&[1, 11, 21, 30], &[("discord.exe", 0), ("browser.exe", 50)]), Some(vec![(21, true), (30, true)]), "explorer has everything in it");
    }
    #[test]
    fn switching_has_no_gap_and_nothing_twice() {
        let (mut a, mut b) = (Track::new(), Track::new());
        a.add(0, &vec![[1.0; 2]; 6000]);
        b.add(0, &vec![[1.0; 2]; 6000]);
        let mut all = vec![];
        for i in 0..5 {
            let mut m = vec![[0.0; 2]; 1024];
            a.take_part(i * 1024, &mut m, 1.0, (i64::MIN, 2500));
            b.take_part(i * 1024, &mut m, 1.0, (2500, i64::MAX));
            all.extend(m);
        }
        assert!(all.iter().all(|v| (v[0] - 1.0).abs() < 1e-5));
    }

    /// the real thing, on a tone from a program of our own: changing volumes while it records
    #[test]
    #[ignore = "plays a tone too quiet to hear"]
    fn volumes_per_program() {
        let exe = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        let mut tone = Some(Tone::new("21000"));
        std::thread::sleep(Duration::from_millis(1200));
        let on = Switches { sound: true.into(), mic: false.into(), sound_vol: 100.into(), mic_vol: 100.into(), apps: Default::default() };
        let (start, stop) = (now(), AtomicBool::new(false));
        let pc = Pc::new(start, true);
        let normal = pc.normal();
        let mut got: Vec<[f32; 2]> = vec![];
        // second: what changes then
        std::thread::scope(|s| {
            s.spawn(|| listen(false, start, &normal.sources[0], &pc.plain, &stop));
            s.spawn(|| pc.follow(&on, &stop));
            let mut at = 0;
            let mut done = 0;
            while at < 14 * RATE {
                let left = start + (at + BLOCK) * 10_000_000 / RATE + 1_200_000 - now();
                if left > 0 {
                    std::thread::sleep(Duration::from_nanos(left as u64 * 100));
                }
                let mut m = vec![[0.0; 2]; BLOCK as usize];
                pc.mix(at, &mut m, 1.0);
                got.extend(m);
                at += BLOCK;
                let set = |v: &[(&str, u32)]| *on.apps.lock().unwrap() = v.iter().map(|v| (v.0.to_string(), v.1)).collect();
                let sec = at / RATE;
                if sec > done {
                    done = sec;
                    match sec {
                        2 => set(&[(&exe, 50)]),
                        4 => set(&[(&exe, 0)]),
                        6 => set(&[(&exe, 200), ("not running.exe", 0)]),
                        8 => set(&[]),
                        12 => tone = None,
                        _ => {}
                    }
                }
            }
            stop.store(true, Release);
        });
        drop(tone);
        let level = |ms: usize| heard(&got[ms * 48..(ms + 500) * 48], 21000.0).0;
        for ms in (500..13500).step_by(500) {
            println!("{:4.1} s: {:.3}", ms as f64 / 1000.0, level(ms));
        }
        // in 10 ms steps, across both ways of switching
        for (from, to) in [(1500, 3000), (9300, 11300)] {
            let steps: Vec<f64> = (from..to).step_by(10).map(|ms| heard(&got[ms * 48..(ms + 10) * 48], 21000.0).0).collect();
            let gap = steps.split(|v| *v > 0.2).map(|g| g.len() * 10).max().unwrap();
            println!("{from} to {to} ms: longest quiet part {gap} ms");
            assert!(gap <= 30, "a gap while switching");
        }
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let list: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap() };
        let t = std::time::Instant::now();
        let n = (0..20).map(|_| crate::mixer::sessions(&list).len()).last();
        println!("looking up {n:?} sessions takes {:?}", t.elapsed() / 20);
        for (ms, want) in [(1300, 1.0), (3300, 0.5), (5300, 0.0), (7300, 2.0), (9000, 1.0), (11000, 1.0), (13000, 0.0)] {
            assert!((level(ms) - want).abs() < 0.12, "at {ms} ms: {} and not {want}", level(ms));
        }
    }
}
