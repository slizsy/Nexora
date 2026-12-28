//! The performance display: graphics card, processor, memory and frame rate.
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HSTRING, PCSTR, PCWSTR, PWSTR, Result, s, w};

/// everything that can be shown. the names in the settings file, so don't rename them
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Stat {
    Fps, Low, FrameTime, Gpu, GpuTemp, GpuHot, GpuClock, GpuMemClock, GpuPower, GpuFan, Vram, Cpu, CpuTemp, CpuClock, Ram, Disk, Down, Up, Ping, Battery, Clock,
}
use Stat::*;

impl Stat {
    /// in the order the menu lists them
    pub const ALL: [Self; 21] = [
        Fps, Low, FrameTime, Gpu, GpuTemp, GpuHot, GpuClock, GpuMemClock, GpuPower, GpuFan, Vram, Cpu, CpuTemp, CpuClock, Ram, Disk, Down, Up, Ping, Battery, Clock,
    ];

    pub fn usual() -> Vec<Self> {
        vec![Fps, Low, Gpu, GpuTemp, GpuPower, Vram, Cpu, CpuTemp, Ram]
    }

    /// on the display itself: short name, menu title, what it is, and the widest it gets
    fn words(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Fps => ("FPS", "Frame rate", "Frames per second", "9999"),
            Low => ("1% low", "1% low", "How far the frame rate drops at its worst", "9999"),
            FrameTime => ("Frame", "Frame time", "How long one frame takes", "99.9 ms"),
            Gpu => ("GPU", "Graphics card", "How busy it is", "100%"),
            GpuTemp => ("GPU temp", "Graphics card temperature", "", "100 °C"),
            GpuHot => ("Hot spot", "Graphics card hot spot", "Needs HWiNFO or MSI Afterburner running", "100 °C"),
            GpuClock => ("GPU clock", "Graphics card speed", "", "9999 MHz"),
            GpuMemClock => ("VRAM clock", "Video memory speed", "", "99999 MHz"),
            GpuPower => ("GPU power", "Graphics card power", "", "999 W"),
            GpuFan => ("GPU fan", "Graphics card fan", "", "100%"),
            Vram => ("VRAM", "Video memory", "Used, and all of it", "99.9/99 GB"),
            Cpu => ("CPU", "Processor", "How busy it is", "100%"),
            CpuTemp => ("CPU temp", "Processor temperature", "Needs HWiNFO, Core Temp or MSI Afterburner running", "100 °C"),
            CpuClock => ("CPU clock", "Processor speed", "", "9.99 GHz"),
            Ram => ("RAM", "Memory", "Used, and all of it", "99.9/99 GB"),
            Disk => ("Disk", "Disk", "Reading and writing", "9999 MB/s"),
            Down => ("Down", "Download", "", "9999 MB/s"),
            Up => ("Up", "Upload", "", "9999 MB/s"),
            Ping => ("Router", "Router ping", "From this PC to your router, not to a game", "999 ms"),
            Battery => ("Battery", "Battery", "", "100%"),
            Clock => ("Time", "Time", "", "12:59 PM"),
        }
    }
    /// for the display
    pub fn name(self) -> &'static str {
        self.words().0
    }
    /// for the menu
    pub fn title(self) -> &'static str {
        self.words().1
    }
    pub fn about(self) -> &'static str {
        self.words().2
    }
    /// the longest value it's expected to have, so the display keeps its width
    pub fn widest(self) -> &'static str {
        self.words().3
    }
    /// needs the helper that Windows asks permission for
    pub fn from_frames(self) -> bool {
        matches!(self, Fps | Low | FrameTime)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub stat: Stat,
    pub name: &'static str,
    pub value: String,
}

/// NVIDIA's own readings, from the file that comes with the driver. other cards go without
struct Card {
    lib: HMODULE,
    dev: *mut c_void,
}

impl Card {
    fn new() -> Option<Self> {
        unsafe {
            let lib = LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let mut c = Self { lib, dev: std::ptr::null_mut() };
            let init: extern "C" fn() -> i32 = std::mem::transmute(GetProcAddress(lib, s!("nvmlInit_v2"))?);
            if init() != 0 {
                return None;
            }
            let get: extern "C" fn(u32, *mut *mut c_void) -> i32 = std::mem::transmute(GetProcAddress(lib, s!("nvmlDeviceGetHandleByIndex_v2"))?);
            (get(0, &mut c.dev) == 0).then_some(c)
        }
    }

    /// N numbers from a reading that takes the card and a place to write
    fn ask<T: Copy + Default, const N: usize>(&self, name: PCSTR) -> Option<[T; N]> {
        unsafe {
            let f: extern "C" fn(*mut c_void, *mut T) -> i32 = std::mem::transmute(GetProcAddress(self.lib, name)?);
            let mut out = [T::default(); N];
            (f(self.dev, out.as_mut_ptr()) == 0).then_some(out)
        }
    }

    /// the same for the ones that also want to know which
    fn which(&self, name: PCSTR, i: i32) -> Option<u32> {
        unsafe {
            let f: extern "C" fn(*mut c_void, i32, *mut u32) -> i32 = std::mem::transmute(GetProcAddress(self.lib, name)?);
            let mut out = 0;
            (f(self.dev, i, &mut out) == 0).then_some(out)
        }
    }

    fn read(&self, s: Stat) -> Option<String> {
        Some(match s {
            Gpu => format!("{}%", self.ask::<u32, 2>(s!("nvmlDeviceGetUtilizationRates"))?[0]),
            GpuTemp => format!("{} °C", self.which(s!("nvmlDeviceGetTemperature"), 0)?),
            GpuClock => format!("{} MHz", self.which(s!("nvmlDeviceGetClockInfo"), 0)?),
            GpuMemClock => format!("{} MHz", self.which(s!("nvmlDeviceGetClockInfo"), 2)?),
            GpuPower => format!("{} W", self.ask::<u32, 1>(s!("nvmlDeviceGetPowerUsage"))?[0] / 1000),
            GpuFan => format!("{}%", self.ask::<u32, 1>(s!("nvmlDeviceGetFanSpeed"))?[0]),
            Vram => {
                let [all, _, used] = self.ask::<u64, 3>(s!("nvmlDeviceGetMemoryInfo"))?;
                of(used, all)
            }
            _ => return None,
        })
    }
}

const GB: f64 = 1073741824.0;

/// memory used, of all there is
fn of(used: u64, all: u64) -> String {
    format!("{:.1}/{:.0} GB", used as f64 / GB, all as f64 / GB)
}

/// bytes in a second
fn speed(b: f64) -> String {
    match b {
        b if b < 999_500.0 => format!("{:.0} KB/s", b / 1e3),
        b if b < 99.95e6 => format!("{:.1} MB/s", b / 1e6),
        b => format!("{:.0} MB/s", b / 1e6),
    }
}

/// one of Windows' own performance counters
struct Counter(PDH_HQUERY, PDH_HCOUNTER);

impl Counter {
    fn new(path: PCWSTR) -> Option<Self> {
        unsafe {
            let mut c = Self(Default::default(), Default::default());
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut c.0) != 0 {
                return None;
            }
            // the first look only sets the starting point. dropping c closes it
            (PdhAddEnglishCounterW(c.0, path, 0, &mut c.1) == 0 && PdhCollectQueryData(c.0) == 0).then_some(c)
        }
    }
    fn read(&self) -> Option<f64> {
        unsafe {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            // without the last part it stops at 100%, and a processor goes above its base speed
            const NOCAP100: u32 = 0x8000;
            let ok = PdhCollectQueryData(self.0) == 0 && PdhGetFormattedCounterValue(self.1, PDH_FMT(PDH_FMT_DOUBLE.0 | NOCAP100), None, &mut v) == 0;
            ok.then(|| v.Anonymous.doubleValue)
        }
    }
    /// for a path with a star in it, everything added up
    fn sum(&self) -> Option<f64> {
        unsafe {
            if PdhCollectQueryData(self.0) != 0 {
                return None;
            }
            let (mut size, mut n) = (0, 0);
            PdhGetFormattedCounterArrayW(self.1, PDH_FMT_DOUBLE, &mut size, &mut n, None);
            if size == 0 {
                return None;
            }
            // items first, their names after, so it has to be lined up for the items
            let mut b = vec![0u64; (size as usize).div_ceil(8)];
            let p = b.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(self.1, PDH_FMT_DOUBLE, &mut size, &mut n, Some(p)) != 0 {
                return None;
            }
            Some(std::slice::from_raw_parts(p, n as usize).iter().filter(|i| i.FmtValue.CStatus == 0).map(|i| i.FmtValue.Anonymous.doubleValue).sum())
        }
    }
}

impl Drop for Counter {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.0) };
    }
}

/// opened when it's first asked for, and not tried again if this PC doesn't have it
#[derive(Default)]
struct Lazy(Option<Option<Counter>>);

impl Lazy {
    fn get(&mut self, path: PCWSTR) -> Option<&Counter> {
        self.0.get_or_insert_with(|| Counter::new(path)).as_ref()
    }
}

/// the way to the internet. looked up in Windows' own table, nothing is sent
fn way_out() -> Option<MIB_IPFORWARDROW> {
    let mut r = MIB_IPFORWARDROW::default();
    (unsafe { GetBestRoute(u32::from_ne_bytes([8, 8, 8, 8]), Some(0), &mut r) } == 0).then_some(r)
}

/// received and sent since the start, and when
fn traffic() -> Option<(u64, u64, Instant)> {
    let mut r = MIB_IF_ROW2 { InterfaceIndex: way_out()?.dwForwardIfIndex, ..Default::default() };
    (unsafe { GetIfEntry2(&mut r) }.0 == 0).then(|| (r.InOctets, r.OutOctets, Instant::now()))
}

/// milliseconds to the router and back
fn ping() -> Option<u32> {
    let to = way_out()?.dwForwardNextHop;
    // only ever inside this network
    if !std::net::Ipv4Addr::from(to.to_ne_bytes()).is_private() {
        return None;
    }
    unsafe {
        let h = IcmpCreateFile().ok()?;
        let data = [0u8; 32];
        let mut back = [0u64; 32];
        let n = IcmpSendEcho(h, to, data.as_ptr().cast(), 32, None, back.as_mut_ptr().cast(), size_of_val(&back) as u32, 300);
        let _ = IcmpCloseHandle(h);
        let r = &*back.as_ptr().cast::<ICMP_ECHO_REPLY>();
        (n > 0 && r.Status == 0).then_some(r.RoundTripTime)
    }
}

/// megahertz the processor is sold as
fn base_mhz() -> Option<u32> {
    let (mut v, mut n) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"), w!("~MHz"), RRF_RT_REG_DWORD, None, Some((&raw mut v).cast()), Some(&mut n))
    };
    (r.is_ok() && v > 0).then_some(v)
}

fn cpu_times() -> (u64, u64) {
    let (mut i, mut k, mut u) = Default::default();
    let _ = unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)) };
    let n = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    // what windows calls kernel time has the idle time in it
    (n(i), n(k) + n(u))
}

/// what sensor programs share. Windows itself has no real processor temperature without a driver:
/// the one it calls a thermal zone is a made up number on most PCs, so that's never shown
mod shared {
    use super::*;

    #[derive(Default, Clone, Copy, PartialEq, Debug)]
    pub struct Temps {
        pub cpu: Option<f32>,
        pub hot: Option<f32>,
    }

    fn u32_at(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
    }
    fn f32_at(b: &[u8], at: usize) -> Option<f32> {
        u32_at(b, at).map(f32::from_bits)
    }
    fn text(b: &[u8]) -> String {
        b.iter().take_while(|c| **c != 0).map(|c| c.to_ascii_lowercase() as char).collect()
    }
    fn sane(t: f32) -> Option<f32> {
        (t.is_finite() && t > 1.0 && t < 130.0).then_some(t)
    }

    /// Core Temp: fixed places, no signature, so every number has to make sense
    pub fn core_temp(b: &[u8]) -> Option<Temps> {
        let (cores, cpus) = (u32_at(b, 1536)? as usize, u32_at(b, 1540)? as usize);
        if b.len() < 2686 || !(1..=128).contains(&cpus) || !(1..=256).contains(&cores) || cores * cpus > 256 {
            return None;
        }
        let (fahrenheit, below_max) = (b[2684], b[2685]);
        if fahrenheit > 1 || below_max > 1 {
            return None;
        }
        let mut top: Option<f32> = None;
        for i in 0..cores * cpus {
            let mut t = f32_at(b, 1544 + 4 * i)?;
            if below_max == 1 {
                t = u32_at(b, 1024 + 4 * (i / cores))? as f32 - t;
            }
            if fahrenheit == 1 {
                t = (t - 32.0) / 1.8;
            }
            if let Some(t) = sane(t) {
                top = Some(top.map_or(t, |o| o.max(t)));
            }
        }
        top.map(|t| Temps { cpu: Some(t), hot: None })
    }

    /// HWiNFO, when "Shared Memory Support" is on
    pub fn hwinfo(b: &[u8]) -> Option<Temps> {
        if b.get(..4)? != b"HWiS" {
            return None;
        }
        let (from, size, n) = (u32_at(b, 32)? as usize, u32_at(b, 36)? as usize, u32_at(b, 40)? as usize);
        if size < 292 || size > 4096 || n > 20_000 {
            return None;
        }
        // the best name wins, whatever order they're in
        const CPU: [&str; 5] = ["cpu package", "cpu (tctl/tdie)", "cpu die (average)", "core max", "cpu"];
        let (mut cpu, mut hot) = (None, None);
        for i in 0..n {
            let Some(e) = from.checked_add(i * size).and_then(|a| b.get(a..a.checked_add(size)?)) else { break };
            // 1 is a temperature
            if u32_at(e, 0) != Some(1) {
                continue;
            }
            let mut t = f64::from_le_bytes(e[284..292].try_into().unwrap()) as f32;
            // set to fahrenheit there. the degree sign is one byte or two
            if text(&e[268..284]).ends_with('f') {
                t = (t - 32.0) / 1.8;
            }
            let (Some(t), name) = (sane(t), text(&e[12..140])) else { continue };
            if let Some(rank) = CPU.iter().position(|c| *c == name)
                && cpu.is_none_or(|(r, _)| rank < r)
            {
                cpu = Some((rank, t));
            }
            if name.starts_with("gpu hot spot") && hot.is_none() {
                hot = Some(t);
            }
        }
        Some(Temps { cpu: cpu.map(|c| c.1), hot })
    }

    /// MSI Afterburner's monitoring
    pub fn afterburner(b: &[u8]) -> Option<Temps> {
        if u32_at(b, 0)? != 0x4D41_484D || u32_at(b, 4)? < 0x2_0000 {
            return None;
        }
        let (from, n, size) = (u32_at(b, 8)? as usize, u32_at(b, 12)? as usize, u32_at(b, 16)? as usize);
        if size < 1304 || size > 65536 || n > 4096 {
            return None;
        }
        let mut out = Temps::default();
        for i in 0..n {
            let Some(e) = from.checked_add(i * size).and_then(|a| b.get(a..a.checked_add(size)?)) else { break };
            let name = text(&e[..260]);
            let place = if name == "cpu temperature" {
                &mut out.cpu
            } else if name.starts_with("gpu") && name.contains("hot") && name.contains("spot") {
                &mut out.hot
            } else {
                continue;
            };
            let mut t = f32_at(e, 1300)?;
            if text(&e[260..520]).ends_with('f') {
                t = (t - 32.0) / 1.8;
            }
            *place = place.or(sane(t));
        }
        Some(out)
    }

    /// a copy of what another program shares under this name
    fn open(name: PCWSTR) -> Option<Vec<u8>> {
        unsafe {
            let m = OpenFileMappingW(FILE_MAP_READ.0, false, name).ok()?;
            let p = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
            let _ = CloseHandle(m);
            if p.Value.is_null() {
                return None;
            }
            let mut i = MEMORY_BASIC_INFORMATION::default();
            VirtualQuery(Some(p.Value), &mut i, size_of::<MEMORY_BASIC_INFORMATION>());
            let n = i.RegionSize.min(16 << 20);
            // byte for byte, because the other program keeps writing
            let v = (0..n).step_by(8).flat_map(|o| p.Value.cast::<u8>().add(o).cast::<u64>().read_volatile().to_le_bytes()).collect();
            let _ = UnmapViewOfFile(p);
            Some(v)
        }
    }

    type Parse = fn(&[u8]) -> Option<Temps>;
    const FROM: [(&str, PCWSTR, Parse); 4] = [
        ("HWiNFO", w!("Global\\HWiNFO_SENS_SM2"), hwinfo),
        ("Core Temp", w!("CoreTempMappingObjectEx"), core_temp),
        ("Core Temp", w!("CoreTempMappingObject"), core_temp),
        ("MSI Afterburner", w!("MAHMSharedMemory"), afterburner),
    ];

    /// and who has the processor's
    pub fn read() -> (Temps, Option<&'static str>) {
        let (mut all, mut who) = (Temps::default(), None);
        for (name, map, parse) in FROM {
            if let Some(t) = open(map).and_then(|b| parse(&b)) {
                if all.cpu.is_none() && t.cpu.is_some() {
                    (all.cpu, who) = (t.cpu, Some(name));
                }
                all.hot = all.hot.or(t.hot);
            }
        }
        (all, who)
    }
}

/// the running program the processor's temperature comes from. None: there is none, so it's left out.
/// remembers the answer for two seconds, so a menu can ask on every paint
pub fn cpu_temp_source() -> Option<&'static str> {
    static LAST: Mutex<Option<(Instant, Option<&'static str>)>> = Mutex::new(None);
    let mut l = LAST.lock().unwrap();
    match *l {
        Some((t, who)) if t.elapsed() < Duration::from_secs(2) => who,
        _ => {
            let who = shared::read().1;
            *l = Some((Instant::now(), who));
            who
        }
    }
}

struct Reader {
    card: Option<Card>,
    looked: bool,
    cpu: (u64, u64),
    net: Option<(u64, u64, Instant)>,
    perf: Lazy,
    disk: Lazy,
    gpu: Lazy,
    vram: Lazy,
    mhz: Option<u32>,
    /// answers missed in a row, and rounds left to wait
    lost: (u32, u32),
}

impl Reader {
    fn new() -> Self {
        let (cpu, net) = (cpu_times(), None);
        Self { card: None, looked: false, cpu, net, perf: Lazy::default(), disk: Lazy::default(), gpu: Lazy::default(), vram: Lazy::default(), mhz: base_mhz(), lost: (0, 0) }
    }

    fn read(&mut self, want: &[Stat], frames: &Frames) -> Vec<Line> {
        let any = |l: &[Stat]| want.iter().any(|s| l.contains(s));
        let rate = (any(&[Fps, Low, FrameTime]) && frames.running()).then(|| frames.rates());
        let temps = if any(&[CpuTemp, GpuHot]) { shared::read().0 } else { Default::default() };
        let now = cpu_times();
        let was = std::mem::replace(&mut self.cpu, now);
        let (idle, all) = (now.0.saturating_sub(was.0), now.1.saturating_sub(was.1).max(1));
        let busy = 100.0 * (1.0 - idle as f64 / all as f64).max(0.0);
        let net = if any(&[Down, Up]) {
            let now = traffic();
            let was = std::mem::replace(&mut self.net, now);
            was.zip(now).map(|(a, b)| {
                let secs = (b.2 - a.2).as_secs_f64().max(0.01);
                // after switching to another network the count can start over
                (b.0.saturating_sub(a.0) as f64 / secs, b.1.saturating_sub(a.1) as f64 / secs)
            })
        } else {
            self.net = None;
            None
        };
        if !self.looked && any(&[Gpu, GpuTemp, GpuClock, GpuMemClock, GpuPower, GpuFan, Vram]) {
            (self.card, self.looked) = (Card::new(), true);
        }
        want.iter().filter_map(|s| Some(Line { stat: *s, name: s.name(), value: self.one(*s, rate, temps, busy, net)? })).collect()
    }

    fn one(&mut self, s: Stat, rate: Option<Option<(f32, f32)>>, temps: shared::Temps, busy: f64, net: Option<(f64, f64)>) -> Option<String> {
        let show = |v: Option<f32>| v.map_or("--".into(), |v| format!("{:.0}", v.min(9999.0)));
        Some(match s {
            Fps => show(rate?.map(|r| r.0)),
            Low => show(rate?.map(|r| r.1)),
            FrameTime => rate?.map_or("--".into(), |r| format!("{:.1} ms", 1000.0 / r.0.max(1.0))),
            GpuHot => format!("{:.0} °C", temps.hot?),
            CpuTemp => format!("{:.0} °C", temps.cpu?),
            // what Windows counts itself, for cards from others
            Gpu if self.card.is_none() => format!("{:.0}%", self.gpu.get(w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"))?.sum()?.min(100.0)),
            Vram if self.card.is_none() => format!("{:.1} GB", self.vram.get(w!("\\GPU Adapter Memory(*)\\Dedicated Usage"))?.sum()? / GB),
            Gpu | GpuTemp | GpuClock | GpuMemClock | GpuPower | GpuFan | Vram => self.card.as_ref()?.read(s)?,
            Cpu => format!("{busy:.0}%"),
            CpuClock => {
                let k = self.perf.get(w!("\\Processor Information(_Total)\\% Processor Performance"))?.read()?;
                format!("{:.2} GHz", self.mhz? as f64 * k / 1e5)
            }
            Ram => {
                let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
                unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
                of(m.ullTotalPhys - m.ullAvailPhys, m.ullTotalPhys)
            }
            Disk => speed(self.disk.get(w!("\\PhysicalDisk(_Total)\\Disk Bytes/sec"))?.read()?),
            Down => speed(net?.0),
            Up => speed(net?.1),
            Ping => {
                // some routers never answer, and waiting for them each time would be a waste
                if self.lost.1 > 0 {
                    self.lost.1 -= 1;
                    return None;
                }
                let r = ping();
                self.lost.0 = if r.is_some() { 0 } else { self.lost.0 + 1 };
                if self.lost.0 >= 3 {
                    self.lost.1 = 30;
                }
                match r? {
                    0 => "<1 ms".into(),
                    n => format!("{n} ms"),
                }
            }
            Battery => {
                let mut p = SYSTEM_POWER_STATUS::default();
                unsafe { GetSystemPowerStatus(&mut p) }.ok()?;
                // 128: there is none, 255: Windows doesn't know
                if p.BatteryFlag & 128 != 0 || p.BatteryLifePercent > 100 {
                    return None;
                }
                format!("{}%", p.BatteryLifePercent)
            }
            Clock => {
                let t = unsafe { GetLocalTime() };
                format!("{}:{:02} {}", (t.wHour + 11) % 12 + 1, t.wMinute, if t.wHour < 12 { "AM" } else { "PM" })
            }
        })
    }
}

/// keeps the lines up to date once a second until stop, in the order of want. what this PC can't tell is left out
pub fn watch(stop: Arc<AtomicBool>, out: Arc<Mutex<Vec<Line>>>, frames: Arc<Frames>, want: Arc<Mutex<Vec<Stat>>>, told: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut r = Reader::new();
        while !stop.load(Acquire) {
            let start = Instant::now();
            let now = want.lock().unwrap().clone();
            let l = r.read(&now, &frames);
            *out.lock().unwrap() = l;
            told();
            // sooner when something else is wanted, so the menu's switches feel right away
            while start.elapsed() < Duration::from_secs(1) && !stop.load(Acquire) && *want.lock().unwrap() == now {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

const RING: usize = 4096;

/// shared with the helper that has permission to see when games show a frame
#[repr(C)]
struct Shared {
    /// the game being watched, set by the overlay
    pid: AtomicU32,
    quit: AtomicU32,
    /// 1 once the helper is listening
    up: AtomicU32,
    count: AtomicU32,
    at: [AtomicI64; RING],
}

pub struct Frames(*const Shared);
// only atomics behind it, and it's never unmapped
unsafe impl Send for Frames {}
unsafe impl Sync for Frames {}

const NAME: PCWSTR = w!("Local\\NexoraFrames");

impl Frames {
    pub fn new() -> Result<Self> {
        unsafe {
            let m = CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, size_of::<Shared>() as u32, NAME)?;
            Self::map(m)
        }
    }
    unsafe fn map(m: HANDLE) -> Result<Self> {
        let p = unsafe { MapViewOfFile(m, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Shared>()) };
        if p.Value.is_null() { Err(windows::core::Error::from_thread()) } else { Ok(Self(p.Value.cast())) }
    }
    fn s(&self) -> &Shared {
        unsafe { &*self.0 }
    }
    pub fn running(&self) -> bool {
        self.s().up.load(Acquire) == 1
    }
    pub fn stop(&self) {
        self.s().quit.store(1, Release);
    }

    fn rates(&self) -> Option<(f32, f32)> {
        let s = self.s();
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
        // keep showing the game while our own menu is open
        if pid != unsafe { GetCurrentProcessId() } && s.pid.swap(pid, AcqRel) != pid {
            s.count.store(0, Release);
            return None;
        }
        let n = s.count.load(Acquire) as usize;
        let have = n.min(RING - 64);
        let t: Vec<i64> = (n - have..n).map(|i| s.at[i % RING].load(Relaxed)).collect();
        let now = unsafe { GetSystemTimePreciseAsFileTime() };
        rates(&t, (now.dwHighDateTime as i64) << 32 | now.dwLowDateTime as i64)
    }

    /// starts the helper: through the installer's task without a question, or else Windows asks for permission.
    /// waits for the answer, so not for the main thread
    pub fn start(&self) -> bool {
        self.s().quit.store(0, Release);
        if self.running() || (run_task().is_ok() && self.wait(5000)) {
            return true;
        }
        let Ok(exe) = std::env::current_exe() else { return false };
        let (exe, arg) = (HSTRING::from(exe.as_path()), HSTRING::from(format!("--frames {}", std::process::id())));
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(arg.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut i) }.is_ok() && self.wait(5000)
    }

    /// only if Windows won't ask anything
    pub fn start_quietly(&self) -> bool {
        self.s().quit.store(0, Release);
        self.running() || (run_task().is_ok() && self.wait(5000))
    }

    fn wait(&self, ms: u32) -> bool {
        (0..ms / 50).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            self.running()
        })
    }
}

/// the installer leaves a task that starts the helper with administrator rights. only trusted if it starts this very
/// program, and this program is in Program Files, where only administrators can change it
fn run_task() -> Result<()> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::TaskScheduler::*;
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{BSTR, Error, Interface};
    unsafe {
        let no = |why: &str| Error::new(E_FAIL, why);
        let exe = std::env::current_exe().map_err(|e| no(&e.to_string()))?;
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
        let files = std::path::PathBuf::from(p.to_string().unwrap_or_default());
        CoTaskMemFree(Some(p.0.cast()));
        if exe != files.join("Nexora").join("Nexora.exe") {
            return Err(no("not installed"));
        }
        // the task is made for one person
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t)?;
        let (mut b, mut kind, mut n) = ([0u64; 16], TOKEN_ELEVATION_TYPE::default(), 0);
        let a = GetTokenInformation(t, TokenUser, Some(b.as_mut_ptr().cast()), size_of_val(&b) as u32, &mut n);
        let c = GetTokenInformation(t, TokenElevationType, Some((&raw mut kind).cast()), 4, &mut n);
        let _ = CloseHandle(t);
        a.and(c)?;
        // someone who isn't an administrator wouldn't get the rights from the task either
        if kind == TokenElevationTypeDefault && !IsUserAnAdmin().as_bool() {
            return Err(no("not an administrator"));
        }
        let mut s = PWSTR::null();
        ConvertSidToStringSidW((*(b.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s)?;
        let name = format!("Nexora-Frames-{}", s.to_string().unwrap_or_default());
        LocalFree(Some(HLOCAL(s.0.cast())));

        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let ts: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let nil = VARIANT::default();
        ts.Connect(&nil, &nil, &nil, &nil)?;
        let task = ts.GetFolder(&BSTR::from("\\"))?.GetTask(&BSTR::from(name))?;
        let act = task.Definition()?.Actions()?.get_Item(1)?.cast::<IExecAction>()?;
        let mut path = BSTR::default();
        act.Path(&mut path)?;
        if !path.to_string().trim_matches('"').eq_ignore_ascii_case(&exe.to_string_lossy()) {
            return Err(no("the task is for another copy"));
        }
        task.Run(&nil).map(|_| ())
    }
}

/// the overlay this helper is for. it has fewer rights than the helper, so what it says is checked: it has to be this same
/// program, in the same session. pid 0 looks for it by its menu window
fn overlay(pid: u32) -> Result<HANDLE> {
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    unsafe {
        let path = |p: HANDLE| {
            let mut b = [0u16; 1024];
            let mut n = b.len() as u32;
            QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).map(|_| String::from_utf16_lossy(&b[..n as usize]).to_lowercase())
        };
        let session = |pid| {
            let mut s = 0;
            ProcessIdToSessionId(pid, &mut s).map(|_| s)
        };
        let (me, mine) = (path(GetCurrentProcess())?, session(GetCurrentProcessId())?);
        let check = |pid: u32| -> Option<HANDLE> {
            if pid == GetCurrentProcessId() {
                return None;
            }
            // while it's open, the number can't go to another program
            let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            if path(h).is_ok_and(|p| p == me) && session(pid).is_ok_and(|s| s == mine) {
                return Some(h);
            }
            let _ = CloseHandle(h);
            None
        };
        let found = if pid != 0 {
            check(pid)
        } else {
            let mut w = None;
            loop {
                let Ok(next) = FindWindowExW(None, w, w!("NexoraMenu"), None) else { break None };
                let mut pid = 0;
                GetWindowThreadProcessId(next, Some(&mut pid));
                if let Some(h) = check(pid) {
                    break Some(h);
                }
                w = Some(next);
            }
        };
        found.ok_or_else(|| windows::core::Error::new(E_ACCESSDENIED, "No Nexora to help"))
    }
}

/// frames per second over the last second, and the average of the slowest 1% of the last ten. times are in 100 ns
fn rates(t: &[i64], now: i64) -> Option<(f32, f32)> {
    let end = *t.last()?;
    if now - end > 25_000_000 {
        return None;
    }
    let from = |span: i64| &t[t.partition_point(|v| *v < end - span)..];
    let sec = from(10_000_000);
    if sec.len() < 3 {
        return None;
    }
    let fps = (sec.len() - 1) as f32 * 1e7 / (end - sec[0]).max(1) as f32;
    let mut gaps: Vec<i64> = from(100_000_000).windows(2).map(|w| w[1] - w[0]).collect();
    gaps.sort_unstable_by(|a, b| b.cmp(a));
    let n = gaps.len().div_ceil(100);
    Some((fps, 1e7 * n as f32 / gaps[..n].iter().sum::<i64>().max(1) as f32))
}

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);

unsafe extern "system" fn on_event(e: *mut EVENT_RECORD) {
    unsafe {
        let (e, s) = (&*e, &*((*e).UserContext as *const Shared));
        let h = &e.EventHeader;
        // a program handing over a finished frame
        let frame = (h.ProviderId == DXGI && matches!(h.EventDescriptor.Id, 42 | 55)) || (h.ProviderId == D3D9 && h.EventDescriptor.Id == 1);
        if frame && h.ProcessId == s.pid.load(Relaxed) {
            let n = s.count.load(Relaxed);
            s.at[n as usize % RING].store(h.TimeStamp, Relaxed);
            s.count.store(n.wrapping_add(1), Release);
        }
    }
}

/// the helper. it only listens to Windows' own log of finished frames, and goes away with the overlay
pub fn helper(parent: u32) -> Result<()> {
    unsafe {
        let parent = overlay(parent)?;
        // fails if it's smaller than it should be
        let f = Frames::map(OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, NAME)?)?;
        #[repr(C)]
        struct Props(EVENT_TRACE_PROPERTIES, [u16; 64]);
        let fresh = || {
            let mut p: Props = std::mem::zeroed();
            p.0.Wnode.BufferSize = size_of::<Props>() as u32;
            p.0.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            p.0.Wnode.ClientContext = 1;
            p.0.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
            p.0.FlushTimer = 1;
            p.0.LoggerNameOffset = std::mem::offset_of!(Props, 1) as u32;
            p
        };
        let name = w!("NexoraFrames");
        // one may be left over from a crash
        let _ = ControlTraceW(CONTROLTRACE_HANDLE::default(), name, &mut fresh().0, EVENT_TRACE_CONTROL_STOP);
        let mut h = CONTROLTRACE_HANDLE::default();
        StartTraceW(&mut h, name, &mut fresh().0).ok()?;
        for p in [&DXGI, &D3D9] {
            let _ = EnableTraceEx2(h, p, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, 0, 0, 0, None);
        }
        let mut log = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(name.0 as _), Context: f.0 as *mut c_void, ..Default::default() };
        log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        log.Anonymous2.EventRecordCallback = Some(on_event);
        let t = OpenTraceW(&mut log);
        let reader = std::thread::spawn(move || _ = ProcessTrace(&[t], None, None));
        f.s().up.store(1, Release);
        while f.s().quit.load(Acquire) == 0 && WaitForSingleObject(parent, 250) == WAIT_TIMEOUT && !reader.is_finished() {}
        f.s().up.store(0, Release);
        let _ = ControlTraceW(h, name, &mut fresh().0, EVENT_TRACE_CONTROL_STOP);
        let _ = reader.join();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helper_only_helps_nexora() {
        assert!(overlay(std::process::id()).is_err(), "itself");
        // another program of the same user
        let mut c = std::process::Command::new("ping").args(["-n", "5", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        assert!(overlay(c.id()).is_err());
        let _ = c.kill();
        assert!(overlay(4).is_err());
        assert!(run_task().is_err(), "this isn't the installed one");
        // the same program in the same session is the real thing
        let me = std::env::current_exe().unwrap();
        let mut c = std::process::Command::new(me).args(["--ignored", "--exact", "stats::tests::sleeper"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        assert!(overlay(c.id()).is_ok());
        let _ = c.kill();
    }
    #[test]
    #[ignore = "a stand-in for the overlay, started by the test above"]
    fn sleeper() {
        std::thread::sleep(Duration::from_secs(5));
    }
    #[test]
    fn frame_rates() {
        // 100 fps for five seconds, with one 100 ms hitch
        let mut t: Vec<i64> = (0..500).map(|i| i * 100_000).collect();
        t.iter_mut().skip(250).for_each(|v| *v += 900_000);
        let end = *t.last().unwrap();
        let (fps, low) = rates(&t, end).unwrap();
        assert!((fps - 100.0).abs() < 1.0, "{fps}");
        assert!((20.0..50.0).contains(&low), "{low}");
        assert!(rates(&t, end + 30_000_000).is_none(), "the game stopped showing frames");
        assert!(rates(&[], 0).is_none());
    }
    fn put(b: &mut [u8], at: usize, v: &[u8]) {
        b[at..at + v.len()].copy_from_slice(v);
    }
    fn n(b: &mut [u8], at: usize, v: u32) {
        put(b, at, &v.to_le_bytes());
    }
    #[test]
    fn core_temp_memory() {
        let mut b = vec![0u8; 4096];
        assert_eq!(shared::core_temp(&b), None, "nothing in it");
        n(&mut b, 1536, 8);
        n(&mut b, 1540, 1);
        n(&mut b, 1024, 100);
        for i in 0..8 {
            put(&mut b, 1544 + 4 * i, &(50.0 + i as f32).to_le_bytes());
        }
        assert_eq!(shared::core_temp(&b).unwrap().cpu, Some(57.0), "the hottest core");
        b[2685] = 1;
        assert_eq!(shared::core_temp(&b).unwrap().cpu, Some(50.0), "counted down from the limit");
        n(&mut b, 1536, 200);
        n(&mut b, 1540, 3);
        assert_eq!(shared::core_temp(&b), None, "more cores than fit");
        assert_eq!(shared::core_temp(&b[..1000]), None);
    }
    #[test]
    fn hwinfo_memory() {
        let mut b = vec![0u8; 60 + 460 * 3];
        put(&mut b, 0, b"HWiS");
        for (at, v) in [(32, 60), (36, 460), (40, 3)] {
            n(&mut b, at, v);
        }
        for (i, (kind, name, unit, v)) in [(1, "Core Max", "\u{b0}C", 71.0f64), (1, "GPU Hot Spot Temperature", "\u{b0}C", 66.0), (1, "CPU Package", "\u{b0}F", 158.0)].into_iter().enumerate() {
            let e = 60 + 460 * i;
            n(&mut b, e, kind);
            put(&mut b, e + 12, name.as_bytes());
            put(&mut b, e + 268, unit.as_bytes());
            put(&mut b, e + 284, &v.to_le_bytes());
        }
        let t = shared::hwinfo(&b).unwrap();
        assert!((t.cpu.unwrap() - 70.0).abs() < 0.1, "the package, turned into celsius: {t:?}");
        assert_eq!(t.hot, Some(66.0));
        n(&mut b, 40, 9999);
        assert!(shared::hwinfo(&b).is_some(), "says it has more than there is");
        n(&mut b, 32, u32::MAX);
        assert_eq!(shared::hwinfo(&b).unwrap().cpu, None);
        n(&mut b, 36, 8);
        assert_eq!(shared::hwinfo(&b), None);
        put(&mut b, 0, b"DEAD");
        assert_eq!(shared::hwinfo(&b), None);
    }
    #[test]
    fn afterburner_memory() {
        let mut b = vec![0u8; 32 + 1324 * 2];
        for (at, v) in [(0, 0x4D41_484D), (4, 0x2_0000), (8, 32), (12, 2), (16, 1324)] {
            n(&mut b, at, v);
        }
        put(&mut b, 32, b"GPU temperature");
        put(&mut b, 32 + 1300, &44.0f32.to_le_bytes());
        put(&mut b, 32 + 1324, b"CPU temperature");
        put(&mut b, 32 + 1324 + 1300, &63.0f32.to_le_bytes());
        assert_eq!(shared::afterburner(&b), Some(shared::Temps { cpu: Some(63.0), hot: None }));
        put(&mut b, 32 + 1324 + 1300, &f32::MAX.to_le_bytes());
        assert_eq!(shared::afterburner(&b).unwrap().cpu, None, "it writes this when it doesn't know");
        n(&mut b, 0, 0xDEAD);
        assert_eq!(shared::afterburner(&b), None);
        assert_eq!(shared::afterburner(&[]), None);
    }
    #[test]
    fn every_stat_once_and_words_fit() {
        for (i, s) in Stat::ALL.iter().enumerate() {
            assert_eq!(*s as usize, i, "ALL is missing one or out of order");
            assert!(!s.name().is_empty() && !s.title().is_empty());
        }
        assert_eq!([speed(500.0), speed(999_600.0), speed(99.96e6)], ["0 KB/s", "1.0 MB/s", "100 MB/s"]);
        assert_eq!(of(4_509_715_660, 12_878_610_432), "4.2/12 GB");
    }
    #[test]
    #[ignore = "depends on the PC"]
    fn readings() {
        let out = Arc::new(Mutex::new(vec![]));
        let stop = Arc::new(AtomicBool::new(false));
        let want = Arc::new(Mutex::new(Stat::ALL.to_vec()));
        watch(stop.clone(), out.clone(), Arc::new(Frames::new().unwrap()), want.clone(), || ());
        std::thread::sleep(Duration::from_millis(3500));
        out.lock().unwrap().iter().for_each(|l| println!("{}: {}", l.name, l.value));
        *want.lock().unwrap() = vec![Clock, Cpu];
        std::thread::sleep(Duration::from_millis(400));
        stop.store(true, Release);
        assert_eq!(out.lock().unwrap().iter().map(|l| l.stat).collect::<Vec<_>>(), [Clock, Cpu], "changes while it runs");
        println!("temperature from {:?}", cpu_temp_source());
        // the way cards from others are read
        let mut r = Reader::new();
        (r.looked, r.card) = (true, None);
        let f = Frames::new().unwrap();
        r.read(&[Gpu, Vram], &f);
        std::thread::sleep(Duration::from_secs(1));
        println!("without NVIDIA's file: {:?}", r.read(&[Gpu, Vram], &f));
    }
    /// how much of one core a second's work takes
    #[test]
    #[ignore = "depends on the PC"]
    fn cost() {
        let f = Frames::new().unwrap();
        let busy = || unsafe {
            let mut c = 0u64;
            windows_core::link!("kernel32.dll" "system" fn QueryThreadCycleTime(h: HANDLE, c: *mut u64) -> i32);
            QueryThreadCycleTime(GetCurrentThread(), &mut c);
            c as f64
        };
        // cycles of a core that does nothing else, for comparison
        let (c, t) = (busy(), Instant::now());
        while t.elapsed() < Duration::from_millis(300) {}
        let whole = (busy() - c) / 0.3;
        for (name, want, other) in [("usual", Stat::usual(), false), ("everything", Stat::ALL.to_vec(), false), ("another card's", vec![Gpu, Vram], true)] {
            let mut r = Reader::new();
            r.looked = other;
            let c = busy();
            r.read(&want, &f);
            let first = (busy() - c) / whole * 1000.0;
            let c = busy();
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(300));
                r.read(&want, &f);
            }
            println!("{name}: first {first:.1} ms, then {:.3}% of one core", (busy() - c) / 5.0 / whole * 100.0);
        }
    }
}
