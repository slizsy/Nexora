//! What the user can change, kept in %APPDATA%\Nexora\settings.json.
//! The first start copies the choices already made in NVIDIA's overlay.
use crate::filter::Filter;
use crate::stats::Stat;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Key {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub vk: u32,
}

impl Key {
    pub const fn new(ctrl: bool, alt: bool, shift: bool, vk: u32) -> Self {
        Self { ctrl, alt, shift, vk }
    }
    /// used while another program holds the real shortcut
    pub fn fallback(self) -> Self {
        if self.ctrl { Self { shift: true, ..self } } else { Self { ctrl: true, ..self } }
    }
    pub fn label(self) -> String {
        if self.vk == 0 {
            return "Not set".into();
        }
        let mut s = String::new();
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if on {
                s += name;
            }
        }
        match self.vk {
            0x70..=0x87 => s += &format!("F{}", self.vk - 0x6F),
            0x30..=0x39 | 0x41..=0x5A => s.push(self.vk as u8 as char),
            0xDC => s.push('\\'),
            0xC0 => s.push('`'),
            0x2C => s += "PrtSc",
            v => {
                // whatever this keyboard calls it
                let mut b = [0u16; 32];
                let n = unsafe {
                    let ext = matches!(v, 0x21..=0x2E | 0x6F) as u32;
                    GetKeyNameTextW(((MapVirtualKeyW(v, MAPVK_VK_TO_VSC) | ext << 8) << 16) as i32, &mut b)
                };
                s += &if n > 0 { String::from_utf16_lossy(&b[..n as usize]) } else { format!("key {v}") };
            }
        }
        s
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Keys {
    pub menu: Key,
    pub shot: Key,
    pub record: Key,
    pub save: Key,
    pub replay: Key,
    pub mic: Key,
    pub stats: Key,
    pub filter: Key,
}

impl Keys {
    /// in the order they're numbered everywhere
    pub fn list(&self) -> [Key; 8] {
        [self.menu, self.shot, self.record, self.save, self.replay, self.mic, self.stats, self.filter]
    }
    pub fn at(&mut self, i: usize) -> &mut Key {
        [&mut self.menu, &mut self.shot, &mut self.record, &mut self.save, &mut self.replay, &mut self.mic, &mut self.stats, &mut self.filter]
            .into_iter()
            .nth(i)
            .unwrap()
    }
}

impl Default for Keys {
    fn default() -> Self {
        Self {
            menu: Key::new(false, true, false, 0x5A),
            shot: Key::new(false, true, false, 0x70),
            record: Key::new(false, true, false, 0x78),
            save: Key::new(false, true, false, 0x79),
            replay: Key::new(false, true, true, 0x79),
            mic: Key::new(true, true, false, 0x4D),
            stats: Key::new(false, true, false, 0x52),
            filter: Key::new(false, true, false, 0x72),
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub replay_on: bool,
    pub replay_secs: u32,
    pub fps: u32,
    pub mbps: u32,
    pub hevc: bool,
    pub sound: bool,
    pub mic: bool,
    pub indicator: bool,
    pub notifications: bool,
    pub folder: PathBuf,
    pub keys: Keys,
    pub sound_vol: u32,
    pub mic_vol: u32,
    pub light: bool,
    pub accent: usize,
    pub stats: bool,
    /// start the frame rate helper by itself, when the installer made that possible without a question
    pub fps_on: bool,
    /// corners: 0 top left, 1 top right, 2 bottom right, 3 bottom left. the statistics also have 4 top middle, 5 bottom middle
    pub stats_place: usize,
    /// what they show, in this order
    pub stats_items: Vec<Stat>,
    /// 0 a list, 1 a row, 2 a row spread over the whole width
    pub stats_layout: usize,
    /// how solid what's behind them is, in percent. 0 is none
    pub stats_back: u32,
    /// numbers and names: 0 follows the menu's color, others are ACCENTS + 1
    pub stats_color: usize,
    pub stats_name_color: usize,
    /// percent
    pub stats_size: u32,
    pub sign_place: usize,
    /// height of videos and screenshots, 0 is the same as the screen
    pub video_height: u32,
    pub shot_height: u32,
    /// "" the main screen, "window" only the program in front, or a screen's name like \\\\.\\DISPLAY2
    pub source: String,
    /// how loud a program is in recordings, in percent, by its file name in small letters. missing is 100
    pub app_vols: BTreeMap<String, u32>,
    pub filter_on: bool,
    pub filter: Filter,
    pub favorites: Vec<PathBuf>,
    /// of the built in player
    pub volume: u32,
}

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
        Self {
            replay_on: false,
            replay_secs: 120,
            fps: 60,
            mbps: 30,
            hevc: false,
            sound: true,
            mic: false,
            indicator: true,
            notifications: true,
            folder: home.join("Videos").join("Nexora"),
            keys: Keys::default(),
            sound_vol: 100,
            mic_vol: 100,
            light: false,
            accent: 8,
            stats: false,
            fps_on: true,
            stats_place: 0,
            stats_items: Stat::usual(),
            stats_layout: 0,
            stats_back: 75,
            stats_color: 0,
            stats_name_color: 9,
            stats_size: 100,
            sign_place: 1,
            video_height: 0,
            shot_height: 0,
            source: String::new(),
            app_vols: BTreeMap::new(),
            filter_on: false,
            filter: Filter::default(),
            favorites: vec![],
            volume: 80,
        }
    }
}

fn file() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join("Nexora").join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let read = |f: PathBuf| std::fs::read(f).ok().map(|b| serde_json::from_slice::<Self>(&b).unwrap_or_default());
        if let Some(s) = read(file()) {
            return s.checked();
        }
        // it was called Kestrel before, or else the first start copies NVIDIA's. kept right away, so
        // removing NVIDIA's app later doesn't lose them
        let old = file().parent().and_then(|p| Some(p.parent()?.join("Kestrel").join("settings.json")));
        let s = old.and_then(read).map(Self::renamed).unwrap_or_else(Self::from_shadowplay).checked();
        s.save();
        s
    }

    /// captures move on to the folder with the new name, unless there are some in the old one
    fn renamed(mut self) -> Self {
        let new = Self::default().folder;
        let empty = |p: &PathBuf| std::fs::read_dir(p).into_iter().flatten().flatten().all(|e| std::fs::read_dir(e.path()).is_ok_and(|mut d| d.next().is_none()));
        if self.folder == new.with_file_name("Kestrel") && empty(&self.folder) {
            self.folder = new;
        }
        self
    }

    fn checked(mut self) -> Self {
        self.replay_secs = self.replay_secs.clamp(15, 1200);
        self.fps = self.fps.clamp(30, 120);
        self.mbps = self.mbps.clamp(5, 300);
        self.sound_vol = self.sound_vol.min(200);
        self.mic_vol = self.mic_vol.min(200);
        self.volume = self.volume.min(100);
        self.accent %= crate::panel::ACCENTS.len();
        self.stats_place %= 6;
        self.stats_layout %= 3;
        self.stats_back = self.stats_back.min(100);
        self.stats_size = self.stats_size.clamp(60, 250);
        let colors = crate::panel::ACCENTS.len() + 1;
        self.stats_color %= colors;
        self.stats_name_color %= colors;
        for h in [&mut self.video_height, &mut self.shot_height] {
            if ![0, 480, 720, 1080, 1440, 2160, 4320].contains(h) {
                *h = 0;
            }
        }
        self.app_vols.values_mut().for_each(|v| *v = (*v).min(200));
        self.sign_place %= 4;
        let f = &mut self.filter;
        for v in [&mut f.bright, &mut f.contrast, &mut f.vivid, &mut f.warm, &mut f.tint, &mut f.vintage, &mut f.hue, &mut f.red, &mut f.green, &mut f.blue, &mut f.fade, &mut f.less] {
            *v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
        }
        (f.vintage, f.fade, f.less) = (f.vintage.max(0.0), f.fade.max(0.0), f.less.max(0.0));
        self
    }

    pub fn save(&self) {
        let f = file();
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        // written next to it first, so a crash can't leave half a file
        let tmp = f.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap()).is_ok() {
            let _ = std::fs::rename(tmp, f);
        }
    }

    fn from_shadowplay() -> Self {
        let mut s = Self::default();
        if let Some(v) = sp("DVRBufferLen") {
            s.replay_secs = v;
        }
        if let Some(v) = sp("RecordingFPS") {
            s.fps = f32::from_bits(v) as u32;
        }
        if let Some(v) = sp("0ec8bedc-956e-4d84-862c-b96a02ae2e2e").map(f32::from_bits).filter(|v| (5.0..=150.0).contains(v)) {
            s.mbps = v as u32;
        }
        let k = &mut s.keys;
        for (name, key) in [
            ("GFEOverlayHKeyV2", &mut k.menu),
            ("ScreenshotHKey", &mut k.shot),
            ("ManualHKey", &mut k.record),
            ("DVRHKey", &mut k.save),
            ("IRToggleHKey", &mut k.replay),
            ("MicToggleHKey", &mut k.mic),
            ("PMOCOverlayHKey", &mut k.stats),
            ("FSUIHKeyV1", &mut k.filter),
        ] {
            if let Some(v) = sp_key(name) {
                *key = v;
            }
        }
        s
    }
}

fn sp(name: &str) -> Option<u32> {
    let mut out = [0u8; 4];
    let mut len = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\NVIDIA Corporation\\Global\\ShadowPlay\\NVSPCAPS"),
            &HSTRING::from(name),
            RRF_RT_ANY,
            None,
            Some(out.as_mut_ptr().cast()),
            Some(&mut len),
        )
    }
    .ok()
    .ok()?;
    (len == 4).then(|| u32::from_le_bytes(out))
}

fn sp_key(name: &str) -> Option<Key> {
    let n = sp(&format!("{name}Count"))?;
    let mut k = Key::new(false, false, false, 0);
    for i in 0..n.min(4) {
        match sp(&format!("{name}{i}"))? {
            0x11 => k.ctrl = true,
            0x12 => k.alt = true,
            0x10 => k.shift = true,
            vk => k.vk = vk,
        }
    }
    (k.vk != 0 && (k.ctrl || k.alt || k.shift)).then_some(k)
}

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn starts_with_windows() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("Nexora"), RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

pub fn set_start_with_windows(on: bool) {
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let v: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("Nexora"), REG_SZ.0, Some(v.as_ptr().cast()), v.len() as u32 * 2);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Nexora"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captures_folder_follows_the_name() {
        let mine = Settings { folder: r"D:\clips".into(), fps: 120, ..Default::default() }.renamed();
        assert_eq!((mine.folder, mine.fps), (r"D:\clips".into(), 120), "a chosen folder stays");
        assert!(Settings::default().folder.ends_with("Nexora"));
    }
    #[test]
    #[ignore = "writes the real settings if there are none"]
    fn first_start() {
        Settings::load();
    }
    /// shows what the first start would copy: cargo test -- --ignored --nocapture shadowplay
    #[test]
    #[ignore = "depends on the PC"]
    fn shadowplay() {
        let s = Settings::from_shadowplay().checked();
        println!("{} s, {} fps, {} Mbps", s.replay_secs, s.fps, s.mbps);
        let k = s.keys;
        println!("{:?}", [k.menu, k.shot, k.record, k.save, k.replay, k.mic, k.stats, k.filter].map(Key::label));
    }
}
