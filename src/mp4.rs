//! Writes mp4 files that survive a crash. While it's being written a file is made of finished pieces of about a second,
//! each playable by itself ("fragmented mp4"). At the end one index for everything is added and the pieces are hidden inside
//! it, so it's a normal mp4 without having been written twice. Nothing is encoded again.
use crate::recorder::Packet;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::core::HSTRING;

const VIDEO: u32 = 90_000;
const SOUND: u32 = 48_000;
/// samples of sound in a packet
const BLOCK: i64 = 1024;
/// a packet of silence, for when the sound starts later than the picture
const SILENCE: [u8; 6] = [0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];
const KEY: u32 = 0x0200_0000;
const NOT_KEY: u32 = 0x0101_0000;

fn bad(s: &str) -> Error {
    Error::new(ErrorKind::InvalidData, s)
}

fn put(b: &mut Vec<u8>, name: &[u8; 4], f: impl FnOnce(&mut Vec<u8>)) {
    let at = b.len();
    b.extend([0; 4]);
    b.extend(name);
    f(b);
    let n = (b.len() - at) as u32;
    b[at..at + 4].copy_from_slice(&n.to_be_bytes());
}

trait Big {
    fn u16(&mut self, v: u16);
    fn u32(&mut self, v: u32);
    fn u64(&mut self, v: u64);
}
impl Big for Vec<u8> {
    fn u16(&mut self, v: u16) {
        self.extend(v.to_be_bytes())
    }
    fn u32(&mut self, v: u32) {
        self.extend(v.to_be_bytes())
    }
    fn u64(&mut self, v: u64) {
        self.extend(v.to_be_bytes())
    }
}

/// the pieces between start codes
fn nals(d: &[u8]) -> Vec<&[u8]> {
    let mut starts = vec![];
    let mut i = 0;
    while i + 3 <= d.len() {
        match d[i + 2] {
            0 => i += 1,
            1 if d[i] == 0 && d[i + 1] == 0 => {
                starts.push(i);
                i += 3;
            }
            _ => i += 3,
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, s)| {
            let end = starts.get(n + 1).copied().unwrap_or(d.len());
            let mut v = &d[s + 3..end];
            // zeros here belong to the next start code
            while let [rest @ .., 0] = v {
                v = rest;
            }
            v
        })
        .filter(|v| !v.is_empty())
        .collect()
}

/// what players need to know before the first picture
#[derive(Clone)]
pub struct Format {
    hevc: bool,
    size: (u32, u32),
    /// parameter sets
    sets: Vec<Vec<u8>>,
}

impl Format {
    /// first: a full picture, which has the header in it if the encoder doesn't say it separately
    pub fn of(t: &IMFMediaType, first: &[u8]) -> Result<Self> {
        unsafe {
            let hevc = t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_HEVC;
            let s = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let mut head = vec![0; t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0) as usize];
            if !head.is_empty() {
                t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut head, None)?;
            }
            Self::from(hevc, ((s >> 32) as u32, s as u32), &head, first)
        }
    }

    fn from(hevc: bool, size: (u32, u32), head: &[u8], first: &[u8]) -> Result<Self> {
        let mut f = Self { hevc, size, sets: vec![] };
        for d in [head, first] {
            for n in nals(d) {
                if f.is_set(n) && !f.sets.iter().any(|s| s == n) {
                    f.sets.push(n.to_vec());
                }
            }
            if f.kinds().iter().all(|k| f.sets.iter().any(|s| f.kind(s) == *k)) {
                return Ok(f);
            }
            f.sets.clear();
        }
        Err(bad("The encoder didn't describe its video"))
    }

    fn kind(&self, n: &[u8]) -> u8 {
        if self.hevc { n[0] >> 1 & 63 } else { n[0] & 31 }
    }
    fn kinds(&self) -> &'static [u8] {
        if self.hevc { &[32, 33, 34] } else { &[7, 8] }
    }
    fn is_set(&self, n: &[u8]) -> bool {
        self.kinds().contains(&self.kind(n))
    }

    /// the way a picture is kept in an mp4: lengths in place of start codes, header left out
    fn pack(&self, d: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(d.len() + 16);
        for n in nals(d) {
            // 9 and 35 only mark where a picture begins
            if !self.is_set(n) && self.kind(n) != if self.hevc { 35 } else { 9 } {
                v.u32(n.len() as u32);
                v.extend(n);
            }
        }
        v
    }

    fn entry(&self, b: &mut Vec<u8>) {
        let of = |k: u8| self.sets.iter().filter(move |s| self.kind(s) == k).collect::<Vec<_>>();
        put(b, if self.hevc { b"hvc1" } else { b"avc1" }, |b| {
            b.extend([0, 0, 0, 0, 0, 0, 0, 1]);
            b.extend([0; 16]);
            b.u16(self.size.0 as u16);
            b.u16(self.size.1 as u16);
            b.u32(72 << 16);
            b.u32(72 << 16);
            b.u32(0);
            b.u16(1);
            b.extend([0; 32]);
            b.extend([0, 24, 0xff, 0xff]);
            if self.hevc {
                put(b, b"hvcC", |b| {
                    // profile and level sit in the same place in every header
                    let sps = unescape(of(33)[0]);
                    b.push(1);
                    b.extend(sps.iter().copied().chain([0; 16]).skip(3).take(12));
                    b.extend([0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
                    for k in [32, 33, 34] {
                        let l = of(k);
                        b.push(0x80 | k);
                        b.u16(l.len() as u16);
                        for s in l {
                            b.u16(s.len() as u16);
                            b.extend(s.iter());
                        }
                    }
                });
            } else {
                put(b, b"avcC", |b| {
                    let (sps, pps) = (of(7), of(8));
                    b.extend([1, sps[0][1], sps[0][2], sps[0][3], 0xff, 0xe0 | sps.len() as u8]);
                    for s in sps.iter() {
                        b.u16(s.len() as u16);
                        b.extend(s.iter());
                    }
                    b.push(pps.len() as u8);
                    for s in pps {
                        b.u16(s.len() as u16);
                        b.extend(s.iter());
                    }
                    if matches!(sps[0][1], 100 | 110 | 122 | 244) {
                        b.extend([0xfd, 0xf8, 0xf8, 0]);
                    }
                });
            }
            // normal HD colors, in the range video uses
            put(b, b"colr", |b| {
                b.extend(b"nclx");
                b.extend([0, 1, 0, 1, 0, 1, 0]);
            });
        });
    }
}

/// takes out the 3 in 0 0 3
fn unescape(d: &[u8]) -> Vec<u8> {
    let mut v = vec![];
    let mut zeros = 0;
    for &x in d {
        if zeros >= 2 && x == 3 {
            zeros = 0;
            continue;
        }
        zeros = if x == 0 { zeros + 1 } else { 0 };
        v.push(x);
    }
    v
}

/// always the same: aac, 48000, stereo
fn sound_entry(b: &mut Vec<u8>) {
    put(b, b"mp4a", |b| {
        b.extend([0, 0, 0, 0, 0, 0, 0, 1]);
        b.extend([0; 8]);
        b.u16(2);
        b.u16(16);
        b.u32(0);
        b.u32(SOUND << 16);
        put(b, b"esds", |b| {
            b.u32(0);
            b.extend([3, 25, 0, 2, 0, 4, 17, 0x40, 0x15, 0, 0, 0]);
            b.u32(192_000);
            b.u32(192_000);
            b.extend([5, 2, 0x11, 0x90, 6, 1, 2]);
        });
    });
}

/// one picture, or one packet of sound
#[derive(Clone, Copy)]
struct Unit {
    /// how long until the next one, and how much later than that it's shown
    long: u32,
    late: i32,
    size: u32,
    key: bool,
}

#[derive(Default)]
struct Track {
    scale: u32,
    entry: Vec<u8>,
    units: Vec<Unit>,
    /// where runs of units are in the file, and how many
    runs: Vec<(u64, u32)>,
    /// when the first one is, and where the next one goes
    start: i64,
    next: i64,
}

impl Track {
    fn total(&self) -> u64 {
        self.units.iter().map(|u| u.long as u64).sum()
    }
}

/// equal neighbors become one entry
fn runs(b: &mut Vec<u8>, all: impl Iterator<Item = u32>) {
    let at = b.len();
    b.u32(0);
    let (mut n, mut last) = (0u32, None);
    for v in all {
        match &mut last {
            Some((count, w)) if *w == v => *count += 1,
            l => {
                if let Some((c, w)) = l.replace((1u32, v)) {
                    b.u32(c);
                    b.u32(w);
                    n += 1;
                }
            }
        }
    }
    if let Some((c, w)) = last {
        b.u32(c);
        b.u32(w);
        n += 1;
    }
    b[at..at + 4].copy_from_slice(&n.to_be_bytes());
}

const PLAIN: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];

/// the index. without tracks' units it's the start of a file in pieces
fn moov(tracks: &[Track; 2], size: (u32, u32), pieces: bool) -> Vec<u8> {
    let ms = |t: &Track| ((t.total() + t.start.max(0) as u64) * 1000).div_ceil(t.scale as u64);
    let all = tracks.iter().map(ms).max().unwrap();
    // 64 bit only for days of video, since some programs can't read it
    let long = |b: &mut Vec<u8>, v: u64, big: bool| if big { b.u64(v) } else { b.u32(v as u32) };
    let mut b = vec![];
    put(&mut b, b"moov", |b| {
        put(b, b"mvhd", |b| {
            let big = all > u32::MAX as u64;
            b.u32((big as u32) << 24);
            long(b, 0, big);
            long(b, 0, big);
            b.u32(1000);
            long(b, all, big);
            b.u32(0x10000);
            b.u32(0x0100_0000);
            b.u64(0);
            PLAIN.iter().for_each(|v| b.u32(*v));
            b.extend([0; 24]);
            b.u32(3);
        });
        for (i, t) in tracks.iter().enumerate() {
            if t.units.is_empty() && !pieces {
                continue;
            }
            let video = i == 0;
            put(b, b"trak", |b| {
                put(b, b"tkhd", |b| {
                    let big = ms(t) > u32::MAX as u64;
                    b.u32((big as u32) << 24 | 3);
                    long(b, 0, big);
                    long(b, 0, big);
                    b.u32(i as u32 + 1);
                    b.u32(0);
                    long(b, ms(t), big);
                    b.u64(0);
                    b.u16(0);
                    b.u16(i as u16);
                    b.u16(if video { 0 } else { 0x100 });
                    b.u16(0);
                    PLAIN.iter().for_each(|v| b.u32(*v));
                    b.u32(if video { size.0 << 16 } else { 0 });
                    b.u32(if video { size.1 << 16 } else { 0 });
                });
                let wait = t.start.max(0) as u64 * 1000 / t.scale as u64;
                if wait > 0 && !pieces && all < i32::MAX as u64 {
                    put(b, b"edts", |b| {
                        put(b, b"elst", |b| {
                            b.u32(0);
                            b.u32(2);
                            for v in [wait as u32, u32::MAX, 0x10000, (ms(t) - wait) as u32, 0, 0x10000] {
                                b.u32(v);
                            }
                        })
                    });
                }
                put(b, b"mdia", |b| {
                    put(b, b"mdhd", |b| {
                        let big = t.total() > u32::MAX as u64;
                        b.u32((big as u32) << 24);
                        long(b, 0, big);
                        long(b, 0, big);
                        b.u32(t.scale);
                        long(b, t.total(), big);
                        b.u32(0x55c4_0000);
                    });
                    put(b, b"hdlr", |b| {
                        b.u64(0);
                        b.extend(if video { b"vide" } else { b"soun" });
                        b.extend([0; 12]);
                        b.extend(if video { b"Video\0" } else { b"Sound\0" });
                    });
                    put(b, b"minf", |b| {
                        if video {
                            put(b, b"vmhd", |b| b.extend([0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]));
                        } else {
                            put(b, b"smhd", |b| b.extend([0; 8]));
                        }
                        put(b, b"dinf", |b| {
                            put(b, b"dref", |b| {
                                b.u32(0);
                                b.u32(1);
                                put(b, b"url ", |b| b.u32(1));
                            })
                        });
                        put(b, b"stbl", |b| {
                            put(b, b"stsd", |b| {
                                b.u32(0);
                                b.u32(1);
                                b.extend(&t.entry);
                            });
                            put(b, b"stts", |b| {
                                b.u32(0);
                                runs(b, t.units.iter().map(|u| u.long));
                            });
                            if t.units.iter().any(|u| u.late != 0) {
                                put(b, b"ctts", |b| {
                                    b.u32(1 << 24);
                                    runs(b, t.units.iter().map(|u| u.late as u32));
                                });
                            }
                            if video && !pieces {
                                put(b, b"stss", |b| {
                                    b.u32(0);
                                    b.u32(t.units.iter().filter(|u| u.key).count() as u32);
                                    t.units.iter().enumerate().filter(|(_, u)| u.key).for_each(|(i, _)| b.u32(i as u32 + 1));
                                });
                            }
                            put(b, b"stsc", |b| {
                                b.u32(0);
                                let mut l = vec![];
                                for (i, r) in t.runs.iter().enumerate() {
                                    if l.last().is_none_or(|(_, n)| *n != r.1) {
                                        l.push((i as u32 + 1, r.1));
                                    }
                                }
                                b.u32(l.len() as u32);
                                for (i, n) in l {
                                    b.u32(i);
                                    b.u32(n);
                                    b.u32(1);
                                }
                            });
                            put(b, b"stsz", |b| {
                                b.u32(0);
                                b.u32(0);
                                b.u32(t.units.len() as u32);
                                t.units.iter().for_each(|u| b.u32(u.size));
                            });
                            let far = t.runs.last().is_some_and(|r| r.0 > u32::MAX as u64);
                            put(b, if far { b"co64" } else { b"stco" }, |b| {
                                b.u32(0);
                                b.u32(t.runs.len() as u32);
                                t.runs.iter().for_each(|r| long(b, r.0, far));
                            });
                        });
                    });
                });
            });
        }
        if pieces {
            put(b, b"mvex", |b| {
                for i in 1..=2 {
                    put(b, b"trex", |b| [0, i, 1, 0, 0, 0].iter().for_each(|v| b.u32(*v)));
                }
            });
        }
    });
    b
}

const HEAD: &[u8; 32] = b"\0\0\0\x20ftypisom\0\0\x02\0isomiso6mp41mp42";
/// right after HEAD: 16 bytes that become the wrapper around all pieces at the end
const WRAP: u64 = 32;

/// "clip.mp4" is written as "clip.mp4.nexora-part", which the gallery doesn't show
pub fn part_of(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".nexora-part");
    s.into()
}

/// file, or "file (2)" and so on
fn nth(file: &Path, n: u32) -> PathBuf {
    if n < 2 {
        return file.into();
    }
    let part = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    file.with_file_name(format!("{} ({n}).{}", part(file.file_stem()), part(file.extension())))
}

/// gives a finished file its real name, never on top of another one
pub fn give_name(part: &Path, file: &Path) -> Result<PathBuf> {
    for n in 1..1000 {
        let to = nth(file, n);
        match unsafe { MoveFileExW(&HSTRING::from(part), &HSTRING::from(to.as_path()), MOVEFILE_WRITE_THROUGH) } {
            Ok(()) => return Ok(to),
            Err(_) if to.exists() => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(bad("Too many files with that name"))
}

/// a file others can read, but not change or move while it's being written
pub fn new_part(file: &Path) -> Result<(File, PathBuf)> {
    if let Some(p) = file.parent() {
        std::fs::create_dir_all(p)?;
    }
    for n in 1..1000 {
        let p = part_of(&nth(file, n));
        match OpenOptions::new().read(true).write(true).create_new(true).share_mode(FILE_SHARE_READ.0).open(&p) {
            Ok(f) => return Ok((f, p)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(bad("Too many files with that name"))
}

pub struct Mp4 {
    out: File,
    pub part: PathBuf,
    /// everything before this is complete
    end: u64,
    count: u32,
    size: (u32, u32),
    format: Option<Format>,
    /// the moment that becomes 0:00
    zero: i64,
    tracks: [Track; 2],
    video: Vec<Packet>,
    sound: Vec<Packet>,
    synced: std::time::Instant,
}

impl Mp4 {
    pub fn new(file: &Path, format: Format, zero: i64) -> Result<Self> {
        let (out, part) = new_part(file)?;
        let mut v = vec![];
        format.entry(&mut v);
        let mut s = vec![];
        sound_entry(&mut s);
        let tracks = [Track { scale: VIDEO, entry: v, ..Default::default() }, Track { scale: SOUND, entry: s, ..Default::default() }];
        let mut m = Self {
            out, part, end: 0, count: 0, size: format.size, format: Some(format), zero, tracks, video: vec![], sound: vec![], synced: std::time::Instant::now(),
        };
        let mut b = HEAD.to_vec();
        put(&mut b, b"free", |b| b.extend([0; 8]));
        b.extend(moov(&m.tracks, m.size, true));
        if let Err(e) = m.add(&b) {
            let Self { out, part, .. } = m;
            drop(out);
            let _ = std::fs::remove_file(part);
            return Err(e);
        }
        Ok(m)
    }

    /// adds a whole piece or nothing
    fn add(&mut self, b: &[u8]) -> Result<()> {
        self.out.seek(SeekFrom::Start(self.end))?;
        if let Err(e) = self.out.write_all(b) {
            let _ = self.out.set_len(self.end);
            return Err(e);
        }
        self.end += b.len() as u64;
        Ok(())
    }

    /// true when a piece was finished with this
    pub fn write(&mut self, sound: bool, p: &Packet) -> Result<bool> {
        if p.at < self.zero {
            return Ok(false);
        }
        if sound {
            self.sound.push(p.clone());
            return Ok(false);
        }
        let full = p.key && !self.video.is_empty();
        if full {
            self.piece(Some(p.at))?;
        }
        self.video.push(p.clone());
        Ok(full)
    }

    /// how much is waiting for its piece to be complete
    pub fn waiting(&self) -> usize {
        self.video.iter().chain(&self.sound).map(|p| p.data.len()).sum()
    }

    fn piece(&mut self, next: Option<i64>) -> Result<()> {
        if self.video.is_empty() && self.sound.is_empty() {
            return Ok(());
        }
        let ticks = |at: i64, scale: u32| ((at - self.zero) as i128 * scale as i128 + 5_000_000).div_euclid(10_000_000) as i64;
        let f = self.format.as_ref().unwrap();
        let mut data: [Vec<Vec<u8>>; 2] = [self.video.iter().map(|p| f.pack(&p.data)).collect(), vec![]];
        let mut units = [vec![], vec![]];
        // pictures are usually in order. if an encoder looks ahead, they're stored in its order and shown later
        let shown: Vec<i64> = self.video.iter().map(|p| ticks(p.at, VIDEO)).collect();
        let mut order = shown.clone();
        order.sort_unstable();
        let mut begin = [order.first().copied().unwrap_or(self.tracks[0].next), self.tracks[1].next];
        for (i, p) in self.video.iter().enumerate() {
            let end = match order.get(i + 1) {
                Some(t) => *t,
                None => next.map_or(order[i] + ((p.long * VIDEO as i64 + 5_000_000) / 10_000_000).max(1), |n| ticks(n, VIDEO)),
            };
            units[0].push(Unit { long: (end - order[i]).max(1) as u32, late: (shown[i] - order[i]) as i32, size: data[0][i].len() as u32, key: p.key });
        }
        if let Some(first) = self.sound.first() {
            if self.tracks[1].units.is_empty() {
                let at = ticks(first.at, SOUND);
                begin[1] = at % BLOCK;
                data[1].extend((0..at / BLOCK).map(|_| SILENCE.to_vec()));
            }
            data[1].extend(self.sound.iter().map(|p| p.data.to_vec()));
            units[1].extend(data[1].iter().map(|d| Unit { long: BLOCK as u32, late: 0, size: d.len() as u32, key: true }));
        }
        let sizes: [usize; 2] = std::array::from_fn(|i| data[i].iter().map(Vec::len).sum());
        let mut b = vec![];
        let mut fix = [0; 2];
        put(&mut b, b"moof", |b| {
            put(b, b"mfhd", |b| {
                b.u32(0);
                b.u32(self.count + 1);
            });
            for i in 0..2 {
                if units[i].is_empty() {
                    continue;
                }
                put(b, b"traf", |b| {
                    put(b, b"tfhd", |b| {
                        b.u32(0x02_0000);
                        b.u32(i as u32 + 1);
                    });
                    put(b, b"tfdt", |b| {
                        b.u32(1 << 24);
                        b.u64(begin[i] as u64);
                    });
                    put(b, b"trun", |b| {
                        b.u32(1 << 24 | 0xf01);
                        b.u32(units[i].len() as u32);
                        fix[i] = b.len();
                        b.u32(0);
                        for u in &units[i] {
                            b.u32(u.long);
                            b.u32(u.size);
                            b.u32(if u.key { KEY } else { NOT_KEY });
                            b.u32(u.late as u32);
                        }
                    });
                });
            }
        });
        let body = b.len() + 8;
        let at = [body, body + sizes[0]];
        for i in 0..2 {
            if fix[i] > 0 {
                b[fix[i]..fix[i] + 4].copy_from_slice(&(at[i] as u32).to_be_bytes());
            }
        }
        b.u32((8 + sizes[0] + sizes[1]) as u32);
        b.extend(b"mdat");
        data.iter().flatten().for_each(|d| b.extend(d));
        let from = self.end;
        self.add(&b)?;
        self.count += 1;
        for i in 0..2 {
            self.tracks[i].take(from + at[i] as u64, begin[i], &units[i]);
        }
        self.video.clear();
        self.sound.clear();
        if self.synced.elapsed().as_secs_f32() > 1.9 {
            self.out.sync_data()?;
            self.synced = std::time::Instant::now();
        }
        Ok(())
    }

    /// makes it a normal mp4. the file keeps its unfinished name. gives the length in seconds
    pub fn finish(mut self) -> Result<(PathBuf, f64)> {
        // even when the last second doesn't fit anymore, the rest should become a video
        let last = self.piece(None);
        if self.tracks[0].units.is_empty() {
            last?;
        }
        self.close()
    }

    fn close(mut self) -> Result<(PathBuf, f64)> {
        if self.tracks[0].units.is_empty() {
            return Err(bad("There's no video in it"));
        }
        let long = self.tracks.iter().map(|t| (t.start.max(0) as f64 + t.total() as f64) / t.scale as f64).fold(0.0, f64::max);
        let wrap = self.end - WRAP;
        let index = moov(&self.tracks, self.size, false);
        self.add(&index)?;
        self.out.sync_all()?;
        // from here on it's a normal file. before, it's still one in pieces
        self.out.seek(SeekFrom::Start(WRAP))?;
        let mut b = vec![];
        b.u32(1);
        b.extend(b"mdat");
        b.u64(wrap);
        self.out.write_all(&b)?;
        self.out.sync_all()?;
        Ok((self.part, long))
    }
}

impl Track {
    fn take(&mut self, at: u64, begin: i64, units: &[Unit]) {
        if units.is_empty() {
            return;
        }
        if self.units.is_empty() {
            self.start = begin;
        } else if let Some(u) = self.units.last_mut() {
            // a pause between pieces belongs to the picture before it
            u.long = (u.long as i64 + begin - self.next).max(1) as u32;
        }
        self.next = begin + units.iter().map(|u| u.long as i64).sum::<i64>();
        self.units.extend(units);
        self.runs.push((at, units.len() as u32));
    }
}

fn boxes(b: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut v = vec![];
    let mut i = 0;
    while let Some(h) = b.get(i..i + 8) {
        let n = u32::from_be_bytes(h[..4].try_into().unwrap()) as usize;
        let Some(d) = b.get(i + 8..i.saturating_add(n)) else { break };
        v.push((&h[4..], d));
        i += n;
    }
    v
}

fn inside<'a>(mut b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    for p in path {
        b = boxes(b).into_iter().find(|(n, _)| n == p)?.1;
    }
    Some(b)
}

fn n32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// turns what a crash left behind into a normal mp4, keeping every complete piece. None if it's in use
pub fn repair(part: &Path) -> Result<Option<(PathBuf, f64)>> {
    // fails while a running Nexora is still writing it
    let mut f = match OpenOptions::new().read(true).write(true).share_mode(0).open(part) {
        Ok(f) => f,
        Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    let mut tracks: [Track; 2] = Default::default();
    let (mut at, mut size, mut count) = (0, (0, 0), 0);
    let mut piece: Option<(u64, Vec<u8>)> = None;
    let mut h = [0; 16];
    while at + 16 <= len {
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut h)?;
        let mut n = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        if n == 1 {
            n = u64::from_be_bytes(h[8..].try_into().unwrap());
        }
        if n < 8 || at + n > len {
            break;
        }
        let mut body = || -> Result<Vec<u8>> {
            f.seek(SeekFrom::Start(at + 8))?;
            let mut b = vec![0; n as usize - 8];
            f.read_exact(&mut b)?;
            Ok(b)
        };
        match &h[4..8] {
            b"mdat" if at == WRAP => {
                // it was finished, only the name is missing
                let index = {
                    f.seek(SeekFrom::Start(at + n))?;
                    let mut b = vec![];
                    f.read_to_end(&mut b)?;
                    b
                };
                let m = inside(&index, &[b"moov", b"mvhd"]).ok_or_else(|| bad("The index is missing"))?;
                let big = m[0] == 1;
                let ms = if big { n32(m, 28) } else { n32(m, 16) }.unwrap_or(0);
                return Ok(Some((part.into(), ms as f64 / 1000.0)));
            }
            b"moov" if size.0 == 0 => {
                let b = body()?;
                for (i, (_, t)) in boxes(&b).into_iter().filter(|(n, _)| *n == b"trak").take(2).enumerate() {
                    let e = inside(t, &[b"mdia", b"minf", b"stbl", b"stsd"]).and_then(|e| e.get(8..)).ok_or_else(|| bad("The start is damaged"))?;
                    tracks[i].entry = e.to_vec();
                    tracks[i].scale = [VIDEO, SOUND][i];
                    if i == 0 {
                        let k = inside(t, &[b"tkhd"]).ok_or_else(|| bad("The start is damaged"))?;
                        size = (n32(k, k.len() - 8).unwrap_or(0) >> 16, n32(k, k.len() - 4).unwrap_or(0) >> 16);
                    }
                }
            }
            b"moof" if size.0 > 0 => piece = Some((at, body()?)),
            b"mdat" => {
                let Some((from, m)) = piece.take() else { break };
                for (_, t) in boxes(&m).into_iter().filter(|(n, _)| *n == b"traf") {
                    let read = || -> Option<(usize, i64, u32, Vec<Unit>)> {
                        let i = n32(inside(t, &[b"tfhd"])?, 4)? as usize;
                        let begin = u64::from_be_bytes(inside(t, &[b"tfdt"])?.get(4..12)?.try_into().ok()?) as i64;
                        let r = inside(t, &[b"trun"])?;
                        let units = r.get(12..)?.chunks_exact(16).map(|u| {
                            Unit { long: n32(u, 0).unwrap(), size: n32(u, 4).unwrap(), key: n32(u, 8).unwrap() == KEY, late: n32(u, 12).unwrap() as i32 }
                        });
                        Some((i, begin, n32(r, 8)?, units.collect()))
                    };
                    if let Some((i @ 1..=2, begin, off, units)) = read() {
                        tracks[i - 1].take(from + off as u64, begin, &units);
                    }
                }
                count += 1;
            }
            b"ftyp" | b"free" => {}
            _ => break,
        }
        at += n;
    }
    // a piece without its data
    let end = piece.map_or(at, |(from, _)| from);
    if count == 0 {
        return Err(bad("Nothing was finished before it stopped"));
    }
    // an index from an interrupted finish comes off too
    let last = tracks.iter().filter_map(|t| t.runs.last().map(|r| r.0 + t.units[t.units.len() - r.1 as usize..].iter().map(|u| u.size as u64).sum::<u64>())).max().unwrap_or(0);
    let end = end.min(last);
    f.set_len(end)?;
    let m = Mp4 {
        out: f, part: part.into(), end, count, size, format: None, zero: 0, tracks, video: vec![], sound: vec![], synced: std::time::Instant::now(),
    };
    m.close().map(Some)
}

/// opens a finished file like a player would, and looks whether it has its whole length
pub fn check(file: &Path, long: f64) -> Result<()> {
    unsafe {
        let s = MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, &HSTRING::from(file))?;
        // it can't go by the unfinished name
        windows::core::Interface::cast::<IMFAttributes>(&s)?.SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"))?;
        let r = MFCreateSourceReaderFromByteStream(&s, None)?;
        let d = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
        let d = u64::try_from(&d).unwrap_or(0) as f64 / 1e7;
        if (d - long).abs() > 0.5 {
            return Err(bad(&format!("The file is {d:.1} s long, and should be {long:.1} s")));
        }
        // and the last second is really there
        let near = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(((d - 1.0).max(0.0) * 1e7) as i64);
        r.SetCurrentPosition(&windows::core::GUID::zeroed(), &near)?;
        let (mut flags, mut sample) = (0, None);
        r.ReadSample(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0, None, Some(&mut flags), None, Some(&mut sample))?;
        if sample.is_none() {
            return Err(bad("The file has no pictures in it"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn format() -> Format {
        Format::from(false, (64, 48), &[0, 0, 0, 1, 0x67, 100, 0, 10, 1, 0, 0, 1, 0x68, 1, 2], &[]).unwrap()
    }
    fn video(n: i64) -> Packet {
        let key = n % 10 == 0;
        Packet { data: Arc::from([0, 0, 0, 1, if key { 0x65 } else { 0x41 }, n as u8, 7, 7]), at: n * 1_000_000, long: 1_000_000, key }
    }
    fn sound(n: i64) -> Packet {
        Packet { data: Arc::from([n as u8 | 1; 9]), at: n * BLOCK * 10_000_000 / 48000, long: 213_333, key: true }
    }
    fn folder(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexora-mp4-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }
    fn fill(m: &mut Mp4, n: i64) {
        for i in 0..n {
            m.write(false, &video(i)).unwrap();
            for s in i * 5..i * 5 + 5 {
                m.write(true, &sound(s)).unwrap();
            }
        }
    }
    #[test]
    fn start_codes() {
        assert_eq!(nals(&[0, 0, 0, 1, 9, 1, 0, 0, 1, 5, 0, 3, 0, 0, 0, 1, 6]), [&[9u8, 1][..], &[5, 0, 3], &[6]]);
        // the header goes to the index and the marker away
        assert_eq!(format().pack(&[0, 0, 0, 1, 9, 1, 0, 0, 1, 0x67, 3, 0, 0, 1, 0x65, 8]), [0, 0, 0, 2, 0x65, 8]);
    }
    #[test]
    fn index_points_at_the_right_bytes() {
        let d = folder("index");
        let mut m = Mp4::new(&d.join("a.mp4"), format(), 0).unwrap();
        fill(&mut m, 35);
        let (p, long) = m.finish().unwrap();
        assert!((long - 175.0 * 1024.0 / 48000.0).abs() < 0.001, "the sound is a little longer here");
        let b = std::fs::read(&p).unwrap();
        let top = boxes(&b[..32]);
        assert_eq!(top[0].0, b"ftyp");
        let wrap = u64::from_be_bytes(b[40..48].try_into().unwrap()) as usize;
        let stbl = inside(&b[32 + wrap..], &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]).unwrap();
        let (co, sz) = (inside(stbl, &[b"stco"]).unwrap(), inside(stbl, &[b"stsz"]).unwrap());
        assert_eq!((n32(co, 4), n32(sz, 8)), (Some(4), Some(35)));
        let second = n32(co, 12).unwrap() as usize;
        assert_eq!(b[second..second + 8], [0, 0, 0, 4, 0x65, 10, 7, 7], "the tenth picture");
        let _ = std::fs::remove_dir_all(d);
    }
    #[test]
    fn cut_off_anywhere_keeps_the_whole_pieces() {
        let d = folder("cut");
        let mut m = Mp4::new(&d.join("a.mp4"), format(), 0).unwrap();
        fill(&mut m, 35);
        assert!(repair(&m.part).unwrap().is_none(), "still being written");
        let part = m.part.clone();
        drop(m);
        let whole = std::fs::read(&part).unwrap();
        for lost in [0, 1, 30, 200] {
            std::fs::write(&part, &whole[..whole.len() - lost]).unwrap();
            let (_, long) = repair(&part).unwrap().unwrap();
            assert!((long - if lost == 0 { 3.2 } else { 2.133 }).abs() < 0.01, "{lost}: {long}");
            // again finds it finished
            assert!((repair(&part).unwrap().unwrap().1 - long).abs() < 0.002);
        }
        // zeros at the end, like after a power cut
        std::fs::write(&part, [&whole[..], &[0; 500]].concat()).unwrap();
        assert!((repair(&part).unwrap().unwrap().1 - 3.2).abs() < 0.01);
        // the power went while the index was written
        std::fs::write(&part, [&whole[..], b"\0\0\x10\0moov1234567890"].concat()).unwrap();
        assert!((repair(&part).unwrap().unwrap().1 - 3.2).abs() < 0.01);
        std::fs::write(&part, &whole[..100]).unwrap();
        assert!(repair(&part).is_err());
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 100, "left alone");
        let _ = std::fs::remove_dir_all(d);
    }
    #[test]
    fn names_never_replace_anything() {
        let d = folder("names");
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.mp4");
        std::fs::write(&f, "old").unwrap();
        std::fs::write(d.join("new"), "new").unwrap();
        assert_eq!(give_name(&d.join("new"), &f).unwrap(), d.join("a (2).mp4"));
        assert_eq!(std::fs::read(&f).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(d);
    }
}
