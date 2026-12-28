//! Instant Replay and recording. One encoder feeds both, so using them together costs nothing extra.
use crate::audio::{self, Switches};
use crate::mp4::{self, Format, Mp4};
use crate::safe;
use crate::settings::Settings;
use crate::video::{self, Counts, Pick, Shape};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Video,
    Audio,
}

#[derive(Clone)]
pub struct Packet {
    pub data: Arc<[u8]>,
    /// both in 100 ns
    pub at: i64,
    pub long: i64,
    pub key: bool,
}

/// the last minutes, already encoded, in memory
#[derive(Default)]
struct Past {
    video: VecDeque<Packet>,
    audio: VecDeque<Packet>,
    types: [Option<Type>; 2],
    /// a recording that's being written
    live: Option<Sender<(Kind, Packet)>>,
}

#[derive(Clone)]
struct Type(IMFMediaType);
// media types are plain data behind a lock of their own
unsafe impl Send for Type {}

impl Past {
    /// drops what's too old, but never the full picture the rest builds on
    fn trim(&mut self, keep: i64) {
        let Some(end) = self.video.back().map(|p| p.at + p.long) else { return };
        while let Some(next) = self.video.iter().skip(1).position(|p| p.key).map(|i| i + 1) {
            if self.video[next].at > end - keep {
                break;
            }
            self.video.drain(..next);
        }
        let first = self.video[0].at;
        while self.audio.front().is_some_and(|p| p.at < first) {
            self.audio.pop_front();
        }
    }
}

pub struct Store {
    past: Mutex<Past>,
    keep: AtomicI64,
}

impl Store {
    pub fn new(keep: i64) -> Self {
        Self { past: Default::default(), keep: keep.into() }
    }

    pub fn set_type(&self, k: Kind, t: IMFMediaType) {
        self.past.lock().unwrap().types[k as usize] = Some(Type(t));
    }

    pub fn push(&self, k: Kind, p: Packet) {
        let mut s = self.past.lock().unwrap();
        if s.live.as_ref().is_some_and(|l| l.send((k, p.clone())).is_err()) {
            // that recording is done
            s.live = None;
        }
        match k {
            Kind::Audio => s.audio.push_back(p),
            Kind::Video => {
                let key = p.key;
                s.video.push_back(p);
                if key {
                    s.trim(self.keep.load(Relaxed));
                }
            }
        }
    }
}

const SEC: i64 = 10_000_000;

fn mf() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
    }
}

/// what the interface gets told
pub enum News {
    ReplaySaved(PathBuf),
    RecordingSaved(PathBuf),
    ShotSaved(PathBuf),
    /// a list, and which request it answers
    Captures(u32, Vec<crate::files::Capture>),
    /// small picture, and seconds for a video
    Thumb(PathBuf, crate::gfx::Thumb, Option<u32>),
    Folder(PathBuf),
    /// recordings that a crash had left unfinished, and that work again
    Recovered(Vec<PathBuf>),
    /// video sizes the graphics card can do
    Heights(Vec<u32>),
    /// a video or screenshot that couldn't go to the chosen folder
    SavedElsewhere(PathBuf),
    /// a recording that ended by itself: where it is, and why
    RecordingEnded(PathBuf, String),
    /// whether the frame rate helper got its permission
    Frames(bool),
    Failed(String),
    /// the encoder or the screen capture gave up
    Stopped(String),
}

pub type Tell = Arc<dyn Fn(News) + Send + Sync>;

struct Running {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    store: Arc<Store>,
    switches: Arc<Switches>,
    counts: Arc<Counts>,
    /// when packets' time began
    zero: i64,
}

struct Live {
    since: i64,
    /// when it was stopped, in packets' time
    end: Arc<AtomicI64>,
}

pub struct Recorder {
    run: Option<Running>,
    live: Option<Live>,
    tell: Tell,
    /// made up pictures and sound, for tests
    pretend: bool,
    /// files still being finished
    work: Mutex<Vec<JoinHandle<()>>>,
    /// a recording that just stopped still needs its last sound until then
    busy: i64,
}

impl Recorder {
    pub fn new(tell: Tell, pretend: bool) -> Self {
        Self { run: None, live: None, tell, pretend, work: Mutex::default(), busy: 0 }
    }

    /// 100 ns since the recording began
    pub fn recording(&self) -> Option<i64> {
        self.live.as_ref().map(|l| video::now() - l.since)
    }

    pub fn counts(&self) -> (u32, u32) {
        self.run.as_ref().map_or((0, 0), |r| (r.counts.sent.load(Relaxed), r.counts.skipped.load(Relaxed)))
    }

    /// starts, stops or adjusts things to match the settings
    pub fn apply(&mut self, s: &Settings) {
        let keep = if s.replay_on { s.replay_secs as i64 * SEC } else { SEC };
        if !s.replay_on && self.live.is_none() {
            self.halt();
        } else if let Some(r) = &self.run {
            r.store.keep.store(keep, Relaxed);
            r.switches.sound.store(s.sound, Release);
            r.switches.mic.store(s.mic, Release);
            r.switches.sound_vol.store(s.sound_vol, Relaxed);
            r.switches.mic_vol.store(s.mic_vol, Relaxed);
            *r.switches.apps.lock().unwrap() = s.app_vols.clone();
        } else {
            self.start(s, keep);
        }
    }

    /// for changes that need a new encoder. what the replay held is lost
    pub fn restart(&mut self, s: &Settings) {
        if self.live.is_none() && self.run.is_some() {
            self.halt();
            self.apply(s);
        }
    }

    fn start(&mut self, s: &Settings, keep: i64) {
        let store = Arc::new(Store::new(keep));
        let stop = Arc::new(AtomicBool::new(false));
        let counts = Arc::new(Counts::default());
        let switches = Arc::new(Switches { sound: s.sound.into(), mic: s.mic.into(), sound_vol: s.sound_vol.into(), mic_vol: s.mic_vol.into(), apps: s.app_vols.clone().into() });
        let from = if self.pretend { Pick::Pattern } else { Pick::of(&s.source) };
        let shape = Shape::new(from.size(), s);
        let (zero, pretend) = (video::now(), self.pretend);
        let v = {
            let (store, stop, counts, tell) = (store.clone(), stop.clone(), counts.clone(), self.tell.clone());
            std::thread::spawn(move || {
                mf();
                if let Err(e) = video::run(shape, from, zero, store, &stop, &counts, || ()) {
                    stop.store(true, Release);
                    tell(News::Stopped(e.message()));
                }
            })
        };
        let a = {
            let (store, stop, on) = (store.clone(), stop.clone(), switches.clone());
            std::thread::spawn(move || {
                mf();
                let quit = AtomicBool::new(false);
                std::thread::scope(|sc| {
                    // sound failing must not take the video down with it
                    sc.spawn(|| {
                        while !stop.load(Acquire) && !quit.load(Acquire) {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                        quit.store(true, Release);
                    });
                    if let Err(e) = audio::run(zero, pretend, on, &store, &quit) {
                        crate::crash::log(&format!("sound: {e}"));
                        quit.store(true, Release);
                    }
                });
            })
        };
        self.run = Some(Running { stop, threads: vec![v, a], store, switches, counts, zero });
    }

    fn halt(&mut self) {
        if let Some(r) = self.run.take() {
            let wait = self.busy - video::now();
            let end = move || {
                if wait > 0 {
                    std::thread::sleep(Duration::from_nanos(wait as u64 * 100));
                }
                r.stop.store(true, Release);
                for t in r.threads {
                    let _ = t.join();
                }
            };
            if wait > 0 { self.later(std::thread::spawn(end)) } else { end() }
        }
    }

    fn later(&self, t: JoinHandle<()>) {
        let mut w = self.work.lock().unwrap();
        w.retain(|t| !t.is_finished());
        w.push(t);
    }

    /// until every file is finished
    pub fn wait(&self) {
        let all = std::mem::take(&mut *self.work.lock().unwrap());
        for t in all {
            let _ = t.join();
        }
    }

    /// after News::Stopped
    pub fn clear(&mut self) {
        self.stop_recording();
        self.halt();
    }

    /// false when there's nothing to save yet
    pub fn save_replay(&self, file: PathBuf, secs: u32) -> bool {
        let Some(r) = &self.run else { return false };
        // copies only pointers, so recording isn't held up
        let (v, a, types) = {
            let p = r.store.past.lock().unwrap();
            let Some(end) = p.video.back().map(|x| x.at + x.long) else { return false };
            let from = p.video.iter().rposition(|x| x.key && x.at <= end - secs as i64 * SEC).unwrap_or(0);
            (p.video.range(from..).cloned().collect::<Vec<_>>(), p.audio.iter().cloned().collect::<Vec<_>>(), p.types.clone())
        };
        let [Some(vt), _] = types else { return false };
        let (tell, store) = (self.tell.clone(), r.store.clone());
        self.later(std::thread::spawn(move || {
            mf();
            let vt = vt;
            // sound comes out a moment after its picture, so wait for the end of it
            std::thread::sleep(Duration::from_millis(300));
            let mut a = a;
            let (got, end) = (a.last().map_or(i64::MIN, |x| x.at), v[v.len() - 1].at);
            a.extend(store.past.lock().unwrap().audio.iter().filter(|x| x.at > got && x.at <= end).cloned());
            let size = v.iter().chain(&a).map(|p| p.data.len() as u64 + 40).sum::<u64>();
            // it's still in memory, so a folder that fails only means trying the next one
            let mut tried = vec![];
            let r = safe::somewhere(&file, |f| {
                safe::room(f, size + safe::SPARE)?;
                let m = Mp4::new(f, Format::of(&vt.0, &v[0].data)?, v[0].at)?;
                tried.push(m.part.clone());
                write_all(m, &v, &a, f)
            });
            // if every place failed, the unfinished files stay: the next start may still get something out of them
            if r.is_ok() {
                tried.iter().for_each(|p| _ = std::fs::remove_file(p));
            }
            tell(match r {
                Ok((f, true)) => News::ReplaySaved(f),
                Ok((f, false)) => News::SavedElsewhere(f),
                Err(e) => News::Failed(e),
            });
        }));
        true
    }

    pub fn start_recording(&mut self, s: &Settings, file: PathBuf) {
        if self.live.is_some() {
            return;
        }
        if self.run.is_none() {
            self.start(s, SEC);
        }
        let r = self.run.as_ref().unwrap();
        let (tx, rx) = channel();
        {
            let mut p = r.store.past.lock().unwrap();
            // with a replay running, start from its latest full picture so nothing is missed
            if let Some(i) = p.video.iter().rposition(|x| x.key) {
                let first = p.video[i].at;
                for x in p.audio.iter().filter(|x| x.at >= first) {
                    let _ = tx.send((Kind::Audio, x.clone()));
                }
                for x in p.video.range(i..) {
                    let _ = tx.send((Kind::Video, x.clone()));
                }
            }
            p.live = Some(tx);
        }
        let end = Arc::new(AtomicI64::new(i64::MAX));
        let (store, tell, zero, stop) = (r.store.clone(), self.tell.clone(), r.zero, end.clone());
        self.later(std::thread::spawn(move || {
            mf();
            record(&rx, &store, &file, &stop, zero, &tell, safe::free);
        }));
        self.live = Some(Live { since: video::now(), end });
    }

    /// false if there was none. the file is finished in the background, and then News::RecordingSaved comes
    pub fn stop_recording(&mut self) -> bool {
        let Some(l) = self.live.take() else { return false };
        let now = video::now();
        l.end.store(now - self.run.as_ref().map_or(0, |r| r.zero), Release);
        self.busy = now + LATE + SEC / 10;
        true
    }
}

/// how long the last sound may take to arrive
const LATE: i64 = SEC * 7 / 10;

impl Drop for Recorder {
    fn drop(&mut self) {
        // quitting while recording still has to leave a file that plays
        self.stop_recording();
        self.halt();
        self.wait();
    }
}

fn write_all(mut m: Mp4, video: &[Packet], sound: &[Packet], file: &Path) -> std::io::Result<PathBuf> {
    let mut sound = sound.iter().peekable();
    for p in video {
        while let Some(s) = sound.next_if(|s| s.at <= p.at) {
            m.write(true, s)?;
        }
        m.write(false, p)?;
    }
    for s in sound {
        m.write(true, s)?;
    }
    finish(m, file)
}

/// closes a video, looks whether it's good, and gives it its name
fn finish(m: Mp4, file: &Path) -> std::io::Result<PathBuf> {
    let (part, long) = m.finish()?;
    mp4::check(&part, long)?;
    mp4::give_name(&part, file)
}

/// writes one recording until it's stopped, going on in another folder if this one fails
fn record(rx: &Receiver<(Kind, Packet)>, store: &Store, file: &Path, stop: &AtomicI64, zero: i64, tell: &Tell, free: fn(&Path) -> Option<u64>) {
    let mut out: Option<(Mp4, PathBuf)> = None;
    let mut early: Vec<Packet> = vec![];
    // from the last full picture on, in case the disk goes away
    let mut recent: Vec<(Kind, Packet)> = vec![];
    let mut done = [false; 2];
    let mut why: Option<String> = None;
    let mut parts = 0;
    let close = |out: (Mp4, PathBuf), why: Option<String>| {
        let (m, name) = out;
        let part = m.part.clone();
        tell(match (finish(m, &name), why) {
            (Ok(f), Some(w)) => News::RecordingEnded(f, w),
            (Ok(f), None) if f.parent() == file.parent() => News::RecordingSaved(f),
            (Ok(f), None) => News::SavedElsewhere(f),
            // never removed: the next start tries to repair it
            (Err(_), _) if part.exists() => News::Failed(format!("Kept as {}", part.display())),
            (Err(e), _) => News::Failed(safe::plain(&e)),
        });
    };
    while why.is_none() && done != [true; 2] {
        let (k, p) = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(x) => x,
            Err(RecvTimeoutError::Timeout) if video::now() - zero < stop.load(Acquire).saturating_add(LATE) => continue,
            Err(_) => break,
        };
        if p.at >= stop.load(Acquire) {
            done[k as usize] = true;
            continue;
        }
        if out.is_none() {
            if k == Kind::Audio || !p.key {
                if k == Kind::Audio && early.len() < 500 {
                    early.push(p);
                }
                continue;
            }
            let Some(vt) = store.past.lock().unwrap().types[0].clone() else { continue };
            let began = safe::somewhere(file, |f| {
                if free(f).is_some_and(|n| n < safe::START) {
                    return Err(std::io::ErrorKind::StorageFull.into());
                }
                Ok((Mp4::new(f, Format::of(&vt.0, &p.data)?, p.at)?, f.to_path_buf()))
            });
            match began {
                Ok((x, _)) => out = Some(x),
                Err(e) => return tell(News::RecordingEnded(PathBuf::new(), e)),
            }
            parts += 1;
            for a in early.drain(..) {
                let _ = out.as_mut().unwrap().0.write(true, &a);
            }
        }
        let (m, _) = out.as_mut().unwrap();
        let r = m.write(k == Kind::Audio, &p);
        if matches!(r, Ok(true)) {
            recent.clear();
        }
        let (full, low) = (matches!(r, Ok(true)), m.waiting() as u64 * 2 + safe::LEAST);
        recent.push((k, p));
        if let Err(e) = r {
            let was = out.take().unwrap();
            let full = e.kind() == std::io::ErrorKind::StorageFull;
            if full || parts >= 5 {
                return close(was, Some(safe::plain(&e)));
            }
            // the drive may be gone. what was written stays there, and this goes on somewhere else
            let why = safe::plain(&e);
            close(was, None);
            let Some(vt) = store.past.lock().unwrap().types[0].clone() else { return };
            let Some(first) = recent.iter().find(|(k, p)| *k == Kind::Video && p.key).map(|(_, p)| p.clone()) else { return };
            let again = safe::others(file).into_iter().find_map(|f| {
                let mut m = Mp4::new(&f, Format::of(&vt.0, &first.data).ok()?, first.at).ok()?;
                recent.iter().try_for_each(|(k, p)| m.write(*k == Kind::Audio, p).map(|_| ())).ok()?;
                Some((m, f))
            });
            parts += 1;
            match again {
                Some(x) => out = Some(x),
                None => return tell(News::RecordingEnded(PathBuf::new(), why)),
            }
            continue;
        }
        if full {
            if free(&out.as_ref().unwrap().0.part).is_some_and(|n| n < low) {
                why = Some("The disk is almost full".into());
            }
        }
    }
    match out {
        Some(o) => close(o, why),
        None => tell(News::Failed("Nothing was recorded".into())),
    }
}

/// finishes videos that a crash or power cut left behind. ones that are being written right now stay alone
pub fn recover(folder: &Path) -> Vec<PathBuf> {
    mf();
    let mut out = vec![];
    for part in safe::parts(folder) {
        let name = part.with_extension("");
        if name.extension().is_some_and(|e| e == "png") {
            // half a screenshot is nothing
            if std::fs::OpenOptions::new().write(true).open(&part).is_ok() {
                let _ = std::fs::remove_file(&part);
            }
            continue;
        }
        let r = match mp4::repair(&part) {
            Ok(None) => continue,
            Ok(Some((p, long))) => mp4::check(&p, long).and_then(|_| mp4::give_name(&p, &name)),
            Err(e) => Err(e),
        };
        match r {
            Ok(f) => out.push(f),
            Err(e) => {
                crate::crash::log(&format!("recover: {e}"));
                // kept, but not tried again at every start
                if !matches!(e.kind(), std::io::ErrorKind::StorageFull | std::io::ErrorKind::PermissionDenied) {
                    let mut to = part.clone().into_os_string();
                    to.push(".damaged");
                    if !Path::new(&to).exists() {
                        let _ = std::fs::rename(&part, to);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(at: i64, key: bool) -> Packet {
        Packet { data: Arc::from([0u8; 4]), at, long: 1, key }
    }
    #[test]
    fn replay_keeps_enough_and_starts_on_a_full_picture() {
        let s = Store::new(100);
        for i in 0..1000 {
            s.push(Kind::Audio, p(i, true));
            s.push(Kind::Video, p(i, i % 10 == 0));
        }
        let q = s.past.lock().unwrap();
        assert!(q.video[0].key);
        assert!((100..=120).contains(&q.video.len()), "{}", q.video.len());
        assert_eq!(q.audio[0].at, q.video[0].at);
    }

    /// records n made up seconds with this much free space, and gives what was told
    fn pretend(file: &Path, secs: i64, free: fn(&Path) -> Option<u64>) -> Vec<News> {
        mf();
        let store = Store::new(SEC);
        let t = unsafe {
            let t = MFCreateMediaType().unwrap();
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).unwrap();
            t.SetUINT64(&MF_MT_FRAME_SIZE, 64 << 32 | 48).unwrap();
            t.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &[0, 0, 1, 0x67, 100, 0, 10, 1, 0, 0, 1, 0x68, 1, 2]).unwrap();
            t
        };
        store.set_type(Kind::Video, t);
        let (tx, rx) = channel();
        for i in 0..secs * 10 {
            let data = Arc::from([0, 0, 1, if i % 10 == 0 { 0x65 } else { 0x41 }, 7, 7]);
            tx.send((Kind::Video, Packet { data, at: i * SEC / 10, long: SEC / 10, key: i % 10 == 0 })).unwrap();
        }
        drop(tx);
        let told = Arc::new(Mutex::new(vec![]));
        let t2 = told.clone();
        let tell: Tell = Arc::new(move |n| t2.lock().unwrap().push(n));
        record(&rx, &store, file, &AtomicI64::new(i64::MAX), 0, &tell, free);
        drop(tell);
        std::mem::take(&mut *told.lock().unwrap())
    }
    #[test]
    fn a_full_disk_ends_it_with_a_playable_file() {
        let d = std::env::temp_dir().join(format!("nexora-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        thread_local!(static LEFT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
        LEFT.set(safe::START + 1);
        let n = pretend(&d.join("a.mp4"), 20, |_| {
            // everything else on the PC fills it up
            LEFT.set(LEFT.get() - 60_000_000);
            Some(LEFT.get() + 60_000_000)
        });
        let [News::RecordingEnded(f, why)] = &n[..] else { panic!("{}", n.len()) };
        assert!(f.exists() && why.contains("full"));
        let long = mp4::repair(f).unwrap().unwrap().1;
        assert!((2.0..12.0).contains(&long), "{long}");

        let n = pretend(&d.join("b.mp4"), 3, |_| Some(1000));
        assert!(matches!(&n[..], [News::RecordingEnded(f, w)] if f.as_os_str().is_empty() && w.contains("space")));
        // a folder that can't be made
        std::fs::write(d.join("file"), "x").unwrap();
        let n = pretend(&d.join("file").join("c.mp4"), 3, |_| None);
        let [News::SavedElsewhere(f)] = &n[..] else { panic!("{}", n.len()) };
        assert!(f.exists());
        let _ = std::fs::remove_file(f);
        let _ = std::fs::remove_dir_all(d);
    }
}
