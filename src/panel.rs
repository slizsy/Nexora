//! What the menu shows and where. Sizes follow NVIDIA's overlay: 512 wide, a 56 high bar, 24 px icons.
use crate::files::Capture;
use crate::gfx::{Align, Col, Painter};
use crate::mixer::App;
use crate::settings::{Key, Settings};
use crate::stats::Stat;

pub const WIDTH: f32 = 512.0;
const BAR: f32 = 56.0;
const RED: Col = Col::hex(0xf03a3a);

pub const ACCENTS: [(&str, u32); 9] = [
    ("Green", 0x76b900),
    ("Teal", 0x00b8a0),
    ("Blue", 0x2f8cff),
    ("Purple", 0x8f5bff),
    ("Pink", 0xff4fa3),
    ("Red", 0xf04438),
    ("Orange", 0xff8a1f),
    ("Gold", 0xe0b000),
    ("White", 0xffffff),
];

#[derive(Clone, Copy)]
pub struct Theme {
    pub light: bool,
    pub accent: Col,
    back: Col,
    bar: Col,
}

impl Theme {
    pub fn of(s: &Settings) -> Self {
        let accent = Col::hex(ACCENTS[s.accent % ACCENTS.len()].1);
        if s.light {
            // white on white can't be seen, so there it's black
            let accent = if ACCENTS[s.accent % ACCENTS.len()].0 == "White" { Col::hex(0x202020) } else { accent };
            Self { light: true, accent, back: Col::hex(0xffffff), bar: Col::hex(0xf1f1f1) }
        } else {
            Self { light: false, accent, back: Col::hex(0x0c0c0c), bar: Col::hex(0x1f1f1f) }
        }
    }
    /// text and icons, at a strength from 0 to 1
    pub fn ink(&self, a: f32) -> Col {
        if self.light { Col(0.08, 0.08, 0.08, (a * 1.08).min(1.0)) } else { Col::white(a) }
    }
    /// the accent for text, darker on white so it can be read
    fn accent_text(&self) -> Col {
        if self.light { self.accent.mix(Col(0.0, 0.0, 0.0, 1.0), 0.3) } else { self.accent }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Main,
    Settings,
    Video,
    Sound,
    Filters,
    Stats,
    Keys,
    Look,
    Gallery,
    Mixer,
    Help,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Main => "Nexora",
            Page::Settings => "Settings",
            Page::Video => "Video capture",
            Page::Sound => "Audio",
            Page::Filters => "Filters",
            Page::Stats => "Statistics",
            Page::Keys => "Shortcuts",
            Page::Look => "Look and notifications",
            Page::Gallery => "Gallery",
            Page::Mixer => "Volume mixer",
            Page::Help => "Help",
        }
    }
}

/// things set with a slider
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Knob {
    Bright,
    Contrast,
    Vivid,
    Warm,
    Tint,
    Vintage,
    Hue,
    Red,
    Green,
    Blue,
    Fade,
    Strength,
    SoundVol,
    MicVol,
    StatsBack,
    StatsSize,
    /// how loud a program in the mixer is for you, and in recordings
    Hear(usize),
    Rec(usize),
}

impl Knob {
    /// where the slider stands, 0 to 1
    pub fn get(self, s: &Settings, apps: &[App]) -> f32 {
        let f = &s.filter;
        match self {
            Knob::Bright => (f.bright + 1.0) / 2.0,
            Knob::Contrast => (f.contrast + 1.0) / 2.0,
            Knob::Vivid => (f.vivid + 1.0) / 2.0,
            Knob::Warm => (f.warm + 1.0) / 2.0,
            Knob::Tint => (f.tint + 1.0) / 2.0,
            Knob::Vintage => f.vintage,
            Knob::Hue => (f.hue + 1.0) / 2.0,
            Knob::Red => (f.red + 1.0) / 2.0,
            Knob::Green => (f.green + 1.0) / 2.0,
            Knob::Blue => (f.blue + 1.0) / 2.0,
            Knob::Fade => f.fade,
            Knob::Strength => 1.0 - f.less,
            Knob::StatsBack => s.stats_back as f32 / 100.0,
            Knob::StatsSize => (s.stats_size as f32 - 60.0) / 140.0,
            Knob::Hear(i) => apps.get(i).map_or(0.0, |a| a.vol as f32 / 100.0),
            Knob::Rec(i) => apps.get(i).map_or(0.0, |a| s.app_vols.get(&a.exe).copied().unwrap_or(100) as f32 / 200.0),
            Knob::SoundVol => s.sound_vol as f32 / 200.0,
            Knob::MicVol => s.mic_vol as f32 / 200.0,
        }
    }

    /// in steps of 5, so the middle is easy to hit
    pub fn set(self, s: &mut Settings, apps: &mut [App], v: f32) {
        let v = v.clamp(0.0, 1.0);
        let two = (v * 40.0).round() / 20.0 - 1.0;
        let f = &mut s.filter;
        match self {
            Knob::Bright => f.bright = two,
            Knob::Contrast => f.contrast = two,
            Knob::Vivid => f.vivid = two,
            Knob::Warm => f.warm = two,
            Knob::Tint => f.tint = two,
            Knob::Vintage => f.vintage = (v * 20.0).round() / 20.0,
            Knob::Hue => f.hue = two,
            Knob::Red => f.red = two,
            Knob::Green => f.green = two,
            Knob::Blue => f.blue = two,
            Knob::Fade => f.fade = (v * 20.0).round() / 20.0,
            Knob::Strength => f.less = 1.0 - (v * 20.0).round() / 20.0,
            Knob::StatsBack => s.stats_back = (v * 20.0).round() as u32 * 5,
            Knob::StatsSize => s.stats_size = 60 + (v * 14.0).round() as u32 * 10,
            Knob::Hear(i) => _ = apps.get_mut(i).map(|a| a.vol = (v * 100.0).round() as u32),
            Knob::Rec(i) => {
                if let Some(a) = apps.get(i) {
                    // only the ones that aren't normal are kept
                    match (v * 40.0).round() as u32 * 5 {
                        100 => _ = s.app_vols.remove(&a.exe),
                        n => _ = s.app_vols.insert(a.exe.clone(), n),
                    }
                }
            }
            Knob::SoundVol => s.sound_vol = (v * 40.0).round() as u32 * 5,
            Knob::MicVol => s.mic_vol = (v * 40.0).round() as u32 * 5,
        }
    }

    fn label(self, s: &Settings, apps: &[App]) -> String {
        let v = self.get(s, apps);
        match self {
            Knob::Rec(_) if v == 0.0 => "Left out".into(),
            Knob::Rec(_) => format!("{:.0}%", v * 200.0),
            Knob::Hear(_) | Knob::StatsBack | Knob::Strength => format!("{:.0}%", v * 100.0),
            Knob::StatsSize => format!("{}%", s.stats_size),
            Knob::SoundVol | Knob::MicVol => format!("{:.0}%", v * 200.0),
            Knob::Vintage | Knob::Fade => format!("{:.0}", v * 100.0),
            _ => match ((v * 2.0 - 1.0) * 100.0).round() as i32 {
                0 => "0".into(),
                n => format!("{n:+}"),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    None,
    Close,
    Back,
    Go(Page),
    Shot,
    Record,
    Replay,
    Save,
    Mic,
    Sound,
    Indicator,
    Notifications,
    Startup,
    Folder,
    PickFolder,
    Open(usize),
    Favorite(usize),
    Trash(usize),
    /// the row of small pictures on the main page, back or on
    Strip(i32),
    Length(i32),
    Fps(i32),
    Mbps(i32),
    Format(i32),
    SignPlace(i32),
    StatsPlace(i32),
    Preset(i32),
    Kind(i32),
    Light,
    Accent(usize),
    Stats,
    Frames,
    Filter,
    PlainFilter,
    Bind(usize),
    PlainKeys,
    Knob(Knob),
    /// video and screenshot size
    Height(i32),
    ShotHeight(i32),
    Source(i32),
    StatsLayout(i32),
    StatsColor(usize),
    StatsNames(usize),
    Stat(Stat),
    Invert,
    /// mutes a program in the mixer
    Quiet(usize),
    CopyReport,
    Logs,
}

pub const KEYS: usize = 8;
/// in the order the shortcuts are numbered
const KEY_NAMES: [(char, &str); KEYS] = [
    ('\u{E700}', "Open or close the menu"),
    ('\u{E722}', "Take a screenshot"),
    ('\u{E7C8}', "Start or stop recording"),
    ('\u{E74E}', "Save the replay"),
    ('\u{E777}', "Instant Replay on or off"),
    ('\u{E720}', "Microphone on or off"),
    ('\u{E9D9}', "Statistics on or off"),
    ('\u{E790}', "Filter on or off"),
];

pub struct Shown {
    pub set: Settings,
    pub startup: bool,
    /// the shortcuts that work right now
    pub keys: [Option<Key>; KEYS],
    /// the one waiting for new keys
    pub binding: Option<usize>,
    /// seconds
    pub recording: Option<i64>,
    pub captures: Vec<Capture>,
    /// gallery: 0 everything, 1 videos, 2 screenshots, 3 favorites
    pub kind: i32,
    /// clicked the bin once
    pub armed: Option<usize>,
    /// the frame rate helper is running
    pub frames: bool,
    /// the mixer: everything together first, then each program
    pub apps: Vec<App>,
    /// screens to record from, id and name
    pub screens: Vec<(String, String)>,
    /// when it last crashed, if that wasn't looked at yet
    pub crashed: Option<String>,
}

enum Side {
    Nothing,
    More,
    Switch(bool),
    Pick(String),
    Slide(Knob),
    /// which one is chosen, and what each does
    Colors(usize, fn(usize) -> Act),
    Keys(String, bool),
    /// a symbol for what clicking does
    Sign(char),
}

struct Row {
    icon: char,
    title: String,
    sub: String,
    side: Side,
    act: Act,
    hot: Option<Col>,
    off: bool,
    /// lower, for sliders that belong to the row above
    slim: bool,
}

enum Item {
    Head(&'static str),
    Day(String),
    Row(Row),
    /// a thin line
    Line,
    /// pushes the rest to the bottom
    Fill,
    /// small pictures side by side
    Strip,
    Tabs,
    Cards([Option<usize>; 2]),
}

/// how many captures the main page shows
pub const STRIP: usize = 12;
const STRIP_X: f32 = 52.0;
const STRIP_W: f32 = 408.0;
const SMALL: (f32, f32) = (124.0, 70.0);
const SMALL_STEP: f32 = SMALL.0 + 18.0;
/// a card's picture in the gallery
const CARD: (f32, f32) = (226.0, 127.0);

fn card_x(i: usize) -> f32 {
    24.0 + (CARD.0 + 12.0) * i as f32
}

const TABS: [&str; 4] = ["All", "Videos", "Screenshots", "Favorites"];
const TAB_W: f32 = 116.0;

pub fn in_kind(c: &Capture, set: &Settings, kind: i32) -> bool {
    match kind {
        0 => true,
        3 => set.favorites.contains(&c.file),
        k => c.video == (k == 1),
    }
}

pub fn length(s: u32) -> String {
    match (s / 60, s % 60) {
        (0, s) => format!("{s} seconds"),
        (1, 0) => "1 minute".into(),
        (m, 0) => format!("{m} minutes"),
        (m, s) => format!("{m} min {s} s"),
    }
}

pub fn clock(s: i64) -> String {
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

fn row(icon: char, title: &str, sub: impl Into<String>, side: Side, act: Act) -> Item {
    Item::Row(Row { icon, title: title.into(), sub: sub.into(), side, act, hot: None, off: false, slim: false })
}

fn stat_icon(t: Stat) -> char {
    use Stat::*;
    match t {
        Fps | Low | FrameTime => '\u{E916}',
        GpuTemp | GpuHot | CpuTemp => '\u{E9CA}',
        GpuPower | Battery => '\u{E945}',
        Gpu | GpuClock | GpuMemClock | GpuFan | Vram => '\u{E7F4}',
        Cpu | CpuClock => '\u{E950}',
        Ram | Disk => '\u{EDA2}',
        Down | Up | Ping => '\u{E968}',
        Clock => '\u{E823}',
    }
}

const CORNERS: [&str; 6] = ["Top left", "Top right", "Bottom right", "Bottom left", "Top middle", "Bottom middle"];

pub fn size_name(h: u32) -> String {
    match h {
        0 => "Same as screen".into(),
        2160 => "4K".into(),
        4320 => "8K".into(),
        h => format!("{h}p"),
    }
}

/// what's recorded, in words
pub fn source_name(source: &str, screens: &[(String, String)]) -> String {
    match source {
        "" => "Main screen".into(),
        "window" => "Game only".into(),
        s => screens.iter().find(|(id, _)| id == s).map_or("Unplugged".into(), |(_, n)| n.clone()),
    }
}

fn items(page: Page, s: &Shown) -> Vec<Item> {
    let set = &s.set;
    let th = Theme::of(set);
    let key = |i: usize, what: &str| match s.keys[i] {
        Some(k) => format!("{} - {what}", k.label()),
        None => what.into(),
    };
    let on = |b| if b { "On" } else { "Off" };
    let go = |i, t, sub: &str, p| row(i, t, sub, Side::More, Act::Go(p));
    let slide = |i, t, k| row(i, t, "", Side::Slide(k), Act::Knob(k));
    match page {
        Page::Main => {
            let mut rec = row('\u{E7C8}', "Record", key(2, "Start"), Side::Sign('\u{E768}'), Act::Record);
            if let (Item::Row(r), Some(t)) = (&mut rec, s.recording) {
                r.title = "Stop recording".into();
                r.sub = key(2, &clock(t));
                r.hot = Some(RED);
                r.side = Side::Sign('\u{E71A}');
            }
            let lit = |mut i: Item, on: bool| {
                if let Item::Row(r) = &mut i {
                    r.hot = on.then_some(th.accent);
                }
                i
            };
            let save = row('\u{E74E}', "Save the replay", key(3, &format!("Last {}", length(set.replay_secs))), Side::Nothing, Act::Save);
            let save_it = if set.replay_on { vec![save] } else { vec![] };
            let mut v = vec![go('\u{E8B9}', "Gallery", "", Page::Gallery), Item::Strip, Item::Line, rec];
            v.push(lit(row('\u{E777}', "Instant Replay", key(4, "Toggle on/off"), Side::Switch(set.replay_on), Act::Replay), set.replay_on));
            v.extend(save_it);
            v.extend([
                row('\u{E91B}', "Screenshot", key(1, "Save a screenshot"), Side::Sign('\u{E722}'), Act::Shot),
                lit(go('\u{E790}', "Filter", &key(7, &format!("Edit filters ({})", if set.filter_on { set.filter.name() } else { "None" })), Page::Filters), set.filter_on),
                Item::Line,
                lit(row(if set.mic { '\u{E720}' } else { '\u{F781}' }, "Microphone", key(5, "Toggle on/off"), Side::Pick(on(set.mic).into()), Act::Mic), set.mic),
                go('\u{E9E9}', "Volume mixer", "Discord, games and music, one by one", Page::Mixer),
                Item::Fill,
                Item::Line,
                lit(go('\u{E9D9}', "Statistics", &key(6, "Toggle statistics on/off"), Page::Stats), set.stats),
            ]);
            v
        }
        Page::Settings => vec![
            go('\u{E714}', "Video capture", "What to record, size, quality, folder", Page::Video),
            go('\u{E767}', "Audio", "PC sound, microphone, volumes", Page::Sound),
            go('\u{E765}', "Shortcuts", "Click one and press new keys", Page::Keys),
            go('\u{E790}', "Filters", "Colors for the whole screen", Page::Filters),
            go('\u{E9D9}', "Statistics", "Frame rate, graphics card, processor", Page::Stats),
            go('\u{E771}', "Look and notifications", "Black or white, colors, start with Windows", Page::Look),
            go('\u{E897}', "Help", "Copy a report to send when something's wrong", Page::Help),
        ],
        Page::Video => {
            // bits to bytes, plus the sound
            let mb = set.replay_secs as u64 * (set.mbps as u64 * 1000 + 192) / 8000;
            let hevc = if set.hevc { ("HEVC", "Smaller files, but some apps can't play it") } else { ("H.264", "Plays everywhere") };
            let what = match set.source.as_str() {
                "" => "Everything on it, like the desktop",
                "window" => "Only the window in front",
                _ => "Everything on that screen",
            };
            vec![
                row('\u{E7F4}', "Record", what, Side::Pick(source_name(&set.source, &s.screens)), Act::Source(1)),
                row('\u{E740}', "Video size", if set.video_height == 4320 { "8K works best at 30 FPS" } else { "For recordings and replays" }, Side::Pick(size_name(set.video_height)), Act::Height(1)),
                row('\u{E722}', "Screenshot size", "", Side::Pick(size_name(set.shot_height)), Act::ShotHeight(1)),
                row('\u{E777}', "Replay length", format!("Uses up to {mb} MB of memory"), Side::Pick(length(set.replay_secs)), Act::Length(1)),
                row('\u{E916}', "Frame rate", "", Side::Pick(format!("{} FPS", set.fps)), Act::Fps(1)),
                row('\u{E9E9}', "Quality", "Higher means bigger files", Side::Pick(format!("{} Mbps", set.mbps)), Act::Mbps(1)),
                row('\u{E8B2}', "Format", hevc.1, Side::Pick(hevc.0.into()), Act::Format(1)),
                Item::Head("Files"),
                row('\u{E8DE}', "Save to", set.folder.display().to_string(), Side::More, Act::PickFolder),
                row('\u{E8B7}', "Open the folder", "", Side::Nothing, Act::Folder),
            ]
        }
        Page::Sound => vec![
            row('\u{E767}', "PC sound", "Games, music and calls", Side::Switch(set.sound), Act::Sound),
            slide('\u{E9E9}', "PC volume", Knob::SoundVol),
            row('\u{E720}', "Microphone", "Mixed in with the PC sound", Side::Switch(set.mic), Act::Mic),
            slide('\u{E9E9}', "Mic volume", Knob::MicVol),
            Item::Head("Only changes your recordings, not what you hear"),
            go('\u{E9E9}', "Volume mixer", "Each program by itself", Page::Mixer),
        ],
        Page::Filters => vec![
            row('\u{E790}', "Filter", key(7, on(set.filter_on)), Side::Switch(set.filter_on), Act::Filter),
            row('\u{E771}', "Preset", "", Side::Pick(set.filter.name().into()), Act::Preset(1)),
            Item::Head("Make your own"),
            slide('\u{E706}', "Brightness", Knob::Bright),
            slide('\u{E793}', "Contrast", Knob::Contrast),
            slide('\u{E790}', "Saturation", Knob::Vivid),
            slide('\u{E9CA}', "Warmth", Knob::Warm),
            slide('\u{EB42}', "Tint", Knob::Tint),
            slide('\u{E777}', "Hue", Knob::Hue),
            slide('\u{E8B2}', "Vintage", Knob::Vintage),
            slide('\u{E753}', "Fade", Knob::Fade),
            slide('\u{E790}', "Red", Knob::Red),
            slide('\u{E790}', "Green", Knob::Green),
            slide('\u{E790}', "Blue", Knob::Blue),
            row('\u{E793}', "Invert", "", Side::Switch(set.filter.invert), Act::Invert),
            slide('\u{E9E9}', "Strength", Knob::Strength),
            row('\u{E7A7}', "Reset", "Back to normal colors", Side::Nothing, Act::PlainFilter),
            Item::Head("Colors the whole screen. Works with any game."),
        ],
        Page::Stats => {
            const LAYOUTS: [&str; 3] = ["List", "Row", "Full width"];
            let color = |n: usize| if n == 0 { "Same as the menu" } else { ACCENTS[n - 1].0 };
            let mut v = vec![
                row('\u{E9D9}', "Statistics", key(6, on(set.stats)), Side::Switch(set.stats), Act::Stats),
                row('\u{E8A9}', "Layout", "", Side::Pick(LAYOUTS[set.stats_layout].into()), Act::StatsLayout(1)),
                row('\u{E7C4}', "Place", "", Side::Pick(CORNERS[set.stats_place].into()), Act::StatsPlace(1)),
                slide('\u{E8E9}', "Size", Knob::StatsSize),
                slide('\u{E7B3}', "Backdrop", Knob::StatsBack),
                row('\u{E771}', "Numbers", color(set.stats_color), Side::Colors(set.stats_color, Act::StatsColor), Act::StatsColor(set.stats_color)),
                row('\u{E771}', "Names", color(set.stats_name_color), Side::Colors(set.stats_name_color, Act::StatsNames), Act::StatsNames(set.stats_name_color)),
                Item::Head("What it shows"),
                row('\u{E916}', "Read the frame rate", if s.frames { "On" } else { "Needed for the first three" }, Side::Switch(s.frames), Act::Frames),
            ];
            v.extend(Stat::ALL.iter().map(|t| {
                let sub = match t {
                    Stat::CpuTemp if crate::stats::cpu_temp_source().is_none() => "Needs HWiNFO, Core Temp or Afterburner running",
                    _ => t.about(),
                };
                row(stat_icon(*t), t.title(), sub, Side::Switch(set.stats_items.contains(t)), Act::Stat(*t))
            }));
            v
        }
        Page::Mixer => {
            let mut v = vec![Item::Head("\u{201C}Recording\u{201D} only changes your clips. Drag it to 0 to leave a program out.")];
            for (i, a) in s.apps.iter().enumerate() {
                if i > 0 {
                    v.push(Item::Line);
                }
                let slim = |t, k| {
                    let mut r = slide(' ', t, k);
                    if let Item::Row(r) = &mut r {
                        r.slim = true;
                    }
                    r
                };
                let icon = if a.mute { '\u{E74F}' } else if i == 0 { '\u{E7F5}' } else { '\u{E767}' };
                v.push(row(icon, &a.name, if a.mute { "Muted" } else { "" }, Side::Switch(!a.mute), Act::Quiet(i)));
                v.push(slim("You hear", Knob::Hear(i)));
                if i > 0 && a.exe != crate::mixer::SYSTEM {
                    v.push(slim("Recording", Knob::Rec(i)));
                }
            }
            if s.apps.len() < 2 {
                v.push(Item::Head("Programs show up here once they play something"));
            }
            v
        }
        Page::Help => {
            let mut v = vec![];
            if let Some(t) = &s.crashed {
                let mut r = row('\u{E7BA}', "Nexora crashed", t.clone(), Side::Nothing, Act::CopyReport);
                if let Item::Row(r) = &mut r {
                    r.hot = Some(RED);
                }
                v.push(r);
            }
            v.extend([
                row('\u{E8C8}', "Copy report", "Paste it where you're asking for help", Side::Nothing, Act::CopyReport),
                row('\u{E8B7}', "Open the logs folder", "Crash reports are in there too", Side::Nothing, Act::Logs),
                Item::Head("Reports leave out your name, windows and files."),
                row('\u{E946}', "Version", env!("CARGO_PKG_VERSION"), Side::Nothing, Act::None),
            ]);
            v
        }
        Page::Keys => {
            let mut v = vec![Item::Head("Click one, then press the new keys. Esc cancels, Delete clears.")];
            let k = &set.keys.list();
            v.extend(KEY_NAMES.iter().enumerate().map(|(i, (g, n))| {
                let wait = s.binding == Some(i);
                let sub = match s.keys[i] {
                    _ if wait || k[i].vk == 0 => "",
                    Some(now) if now == k[i] => "",
                    Some(_) => "In use elsewhere, so a key is added",
                    None => "In use by another program",
                };
                let label = if wait { "Press keys...".into() } else { s.keys[i].unwrap_or(k[i]).label() };
                row(*g, n, sub, Side::Keys(label, wait), Act::Bind(i))
            }));
            v.push(row('\u{E7A7}', "Reset", "Back to the usual shortcuts", Side::Nothing, Act::PlainKeys));
            v
        }
        Page::Look => vec![
            Item::Head("Colors"),
            row('\u{E706}', "White menu", "Turn off for black", Side::Switch(set.light), Act::Light),
            row('\u{E771}', "Color", ACCENTS[set.accent].0, Side::Colors(set.accent, Act::Accent), Act::Accent(set.accent)),
            Item::Head("On screen"),
            row('\u{E7E7}', "Notifications", "", Side::Switch(set.notifications), Act::Notifications),
            row('\u{E7B3}', "Status indicator", "While recording or replay is on", Side::Switch(set.indicator), Act::Indicator),
            row('\u{E7C4}', "Indicator place", "", Side::Pick(CORNERS[set.sign_place].into()), Act::SignPlace(1)),
            Item::Head("Windows"),
            row('\u{E7E8}', "Start with Windows", "", Side::Switch(s.startup), Act::Startup),
        ],
        Page::Gallery => {
            let mut v = vec![Item::Tabs];
            let mut day = "";
            for (i, c) in s.captures.iter().enumerate().filter(|(_, c)| in_kind(c, set, s.kind)) {
                if c.day != day {
                    day = &c.day;
                    v.push(Item::Day(c.day.clone()));
                }
                match v.last_mut() {
                    Some(Item::Cards([_, two @ None])) => *two = Some(i),
                    _ => v.push(Item::Cards([Some(i), None])),
                }
            }
            if v.len() == 1 {
                v.push(Item::Head(if s.kind == 3 { "Click the star on a clip to keep it here" } else { "Nothing here yet" }));
            }
            v
        }
    }
}

const HEAD_H: f32 = 44.0;
const ROW_H: f32 = 64.0;
const LINE_H: f32 = 17.0;
const STRIP_H: f32 = 90.0;
const TABS_H: f32 = 60.0;
const CARD_H: f32 = CARD.1 + 58.0;
const PICK_X: f32 = WIDTH - 196.0;
/// a slider's track
const TRACK: (f32, f32) = (220.0, 212.0);
/// the menu's own color has one less, because it can't follow itself
fn dots(a: Act) -> (f32, usize) {
    let n = ACCENTS.len() + !matches!(a, Act::Accent(_)) as usize;
    let step = if n > ACCENTS.len() { 26.0 } else { 30.0 };
    (step, n)
}
fn dots_x(a: Act) -> f32 {
    let (step, n) = dots(a);
    WIDTH - 24.0 - step * n as f32
}

fn height(i: &Item) -> f32 {
    match i {
        Item::Head(_) => HEAD_H,
        Item::Day(_) => HEAD_H,
        Item::Row(r) if r.slim => 40.0,
        Item::Row(_) => ROW_H,
        Item::Line => LINE_H,
        Item::Fill => 0.0,
        Item::Strip => STRIP_H,
        Item::Tabs => TABS_H,
        Item::Cards(_) => CARD_H,
    }
}

/// what the slider's value is with the mouse at x
pub fn slid(x: f32) -> f32 {
    ((x - TRACK.0) / TRACK.1).clamp(0.0, 1.0)
}

/// eases towards a goal at the same speed at any frame rate
#[derive(Clone, Copy, Default)]
pub struct Ease {
    pub now: f32,
    pub goal: f32,
}

impl Ease {
    pub fn step(&mut self, dt: f32, speed: f32, close: f32) -> bool {
        self.now += (self.goal - self.now) * (1.0 - (-dt * speed).exp());
        if (self.goal - self.now).abs() < close {
            self.now = self.goal;
        }
        self.now != self.goal
    }
}

/// one page: its scroll place, and what's lit up
pub struct View {
    pub page: Page,
    pub scroll: Ease,
    /// how many small pictures the strip has moved on
    strip: Ease,
    height: f32,
    hover: Option<Act>,
    /// moved with the arrow keys, so show where it is
    pub keyboard: bool,
    lit: Vec<(Act, Ease)>,
    switches: Vec<(Act, Ease)>,
}

impl View {
    pub fn new(page: Page, height: f32) -> Self {
        Self { page, scroll: Ease::default(), strip: Ease::default(), height, hover: None, keyboard: false, lit: vec![], switches: vec![] }
    }

    fn buttons(&self) -> &'static [(char, Act)] {
        match self.page {
            Page::Main => &[('\u{E8BB}', Act::Close), ('\u{E713}', Act::Go(Page::Settings))],
            _ => &[('\u{E8BB}', Act::Close)],
        }
    }

    /// everything on the page with its place from the top, and how tall it all is
    fn laid(&self, s: &Shown) -> (Vec<(Item, f32, f32)>, f32) {
        let list = items(self.page, s);
        let all: f32 = list.iter().map(height).sum();
        let spare = (self.height - BAR - 8.0 - all).max(0.0);
        let mut y = 0.0;
        let list = list
            .into_iter()
            .map(|i| {
                let h = if matches!(i, Item::Fill) { spare } else { height(&i) };
                y += h;
                (i, y - h, h)
            })
            .collect();
        (list, y)
    }

    pub fn move_strip(&mut self, s: &Shown, by: i32) {
        let most = (s.captures.len().min(STRIP) as f32 - 3.0).max(0.0);
        self.strip.goal = (self.strip.goal + 3.0 * by as f32).clamp(0.0, most);
    }

    pub fn hit(&self, s: &Shown, x: f32, y: f32) -> Act {
        if !(0.0..WIDTH).contains(&x) {
            return Act::None;
        }
        if y < BAR {
            if self.page != Page::Main && x < 56.0 {
                return Act::Back;
            }
            return self.buttons().iter().enumerate().find(|(i, _)| (x - bar_x(*i) - 12.0).abs() < 20.0).map_or(Act::None, |(_, b)| b.1);
        }
        for (i, top, h) in self.laid(s).0 {
            let top = top + BAR - self.scroll.now;
            if y >= top && y < top + h {
                return match i {
                    Item::Row(r) if !r.off => match r.side {
                        Side::Pick(_) if x > PICK_X => turn(r.act, if x < PICK_X + 90.0 { -1 } else { 1 }),
                        Side::Pick(_) => Act::None,
                        Side::Slide(_) if x < TRACK.0 - 12.0 || x > TRACK.0 + TRACK.1 + 12.0 => Act::None,
                        Side::Colors(..) if x < dots_x(r.act) => Act::None,
                        Side::Colors(_, f) => f((((x - dots_x(r.act)) / dots(r.act).0) as usize).min(dots(r.act).1 - 1)),
                        _ => r.act,
                    },
                    Item::Strip if x < STRIP_X => Act::Strip(-1),
                    Item::Strip if x > STRIP_X + STRIP_W => Act::Strip(1),
                    Item::Strip => {
                        let at = (x - STRIP_X) / SMALL_STEP + self.strip.now;
                        let i = at as usize;
                        if i < s.captures.len().min(STRIP) && at.fract() * SMALL_STEP < SMALL.0 { Act::Open(i) } else { Act::None }
                    }
                    Item::Tabs if x >= 24.0 && x < 24.0 + TAB_W * 4.0 => Act::Kind(((x - 24.0) / TAB_W) as i32),
                    Item::Cards(two) => {
                        let Some(n) = (0..2).find(|n| x >= card_x(*n) && x < card_x(*n) + CARD.0) else { return Act::None };
                        let (x, y) = (x - card_x(n), y - top);
                        match two[n] {
                            Some(i) if x > CARD.0 - 40.0 && y < 40.0 => Act::Favorite(i),
                            Some(i) if x > CARD.0 - 36.0 && y > CARD.1 => Act::Trash(i),
                            Some(i) if y < CARD.1 + 46.0 => Act::Open(i),
                            _ => Act::None,
                        }
                    }
                    _ => Act::None,
                };
            }
        }
        Act::None
    }

    /// true when something has to be painted again
    pub fn point(&mut self, a: Act) -> bool {
        let a = (a != Act::None).then_some(a);
        let new = a != self.hover;
        self.hover = a;
        new
    }

    pub fn wheel(&mut self, s: &Shown, by: f32) {
        let all = self.laid(s).1;
        self.scroll.goal = (self.scroll.goal - by).clamp(0.0, (all + BAR + 16.0 - self.height).max(0.0));
    }

    /// arrow keys. returns what's now chosen
    pub fn step(&mut self, s: &Shown, by: i32) {
        let mut rows: Vec<(Act, f32, f32)> = vec![];
        for (i, y, h) in self.laid(s).0 {
            match i {
                Item::Row(r) if !r.off => rows.push((r.act, y, h)),
                Item::Strip => rows.extend((0..s.captures.len().min(STRIP)).map(|i| (Act::Open(i), y, h))),
                Item::Tabs => rows.extend((0..4).map(|i| (Act::Kind(i), y, h))),
                Item::Cards(two) => rows.extend(two.into_iter().flatten().map(|i| (Act::Open(i), y, h))),
                _ => {}
            }
        }
        if rows.is_empty() {
            return;
        }
        let at = rows.iter().position(|(a, _, _)| Some(same_row(*a)) == self.hover.map(same_row));
        let i = match at {
            Some(i) => (i as i32 + by).rem_euclid(rows.len() as i32) as usize,
            None if by > 0 => 0,
            None => rows.len() - 1,
        };
        self.hover = Some(rows[i].0);
        self.keyboard = true;
        if let (Page::Main, Act::Open(n)) = (self.page, rows[i].0) {
            let n = n as f32;
            self.strip.goal = self.strip.goal.clamp((n - 2.0).max(0.0), n);
        }
        let (y, tall, room) = (rows[i].1, rows[i].2, self.height - BAR);
        if y < self.scroll.goal + HEAD_H {
            self.wheel(s, self.scroll.goal - (y - HEAD_H));
        } else if y + tall > self.scroll.goal + room {
            self.wheel(s, self.scroll.goal - (y + tall + 16.0 - room));
        }
    }

    pub fn chosen(&self) -> Option<Act> {
        self.hover
    }

    /// moves the small animations on. true while there's more to come
    pub fn tick(&mut self, s: &Shown, dt: f32) -> bool {
        let mut more = self.scroll.step(dt, 22.0, 0.2) | self.strip.step(dt, 14.0, 0.002);
        if let Some(h) = self.hover
            && !self.lit.iter().any(|(a, _)| *a == h)
        {
            self.lit.push((h, Ease::default()));
        }
        for (a, e) in &mut self.lit {
            e.goal = (Some(*a) == self.hover) as u8 as f32;
            more |= e.step(dt, 28.0, 0.01);
        }
        self.lit.retain(|(_, e)| e.now > 0.0 || e.goal > 0.0);
        for i in items(self.page, s) {
            if let Item::Row(Row { side: Side::Switch(on), act, .. }) = i {
                let goal = on as u8 as f32;
                match self.switches.iter_mut().find(|(a, _)| *a == act) {
                    Some((_, e)) => {
                        e.goal = goal;
                        more |= e.step(dt, 20.0, 0.005);
                    }
                    None => self.switches.push((act, Ease { now: goal, goal })),
                }
            }
        }
        more
    }

    fn lit(&self, a: Act) -> f32 {
        self.lit.iter().find(|(b, _)| *b == a).map_or(0.0, |(_, e)| e.now)
    }

    pub fn paint(&self, p: &mut Painter, s: &Shown) {
        let th = Theme::of(&s.set);
        p.fill(0.0, 0.0, WIDTH, self.height, th.back);
        let (list, all) = self.laid(s);
        for (i, y, h) in list {
            let y = y + BAR - self.scroll.now;
            if y + h <= BAR || y >= self.height {
                continue;
            }
            match i {
                Item::Head(t) => p.text(t, (24.0, y + 10.0, WIDTH - 48.0, h - 10.0), 13.0, 600, Align::Left, th.ink(0.55)),
                Item::Day(t) => p.text(&t, (24.0, y + 6.0, WIDTH - 48.0, h - 10.0), 15.0, 600, Align::Left, th.ink(0.85)),
                Item::Row(r) => self.row(p, &th, s, &r, y, h),
                Item::Line => p.fill(16.0, y + 8.0, WIDTH - 32.0, 1.0, th.ink(0.24)),
                Item::Fill => {}
                Item::Strip => self.strip(p, &th, s, y),
                Item::Tabs => {
                    for (n, t) in TABS.iter().enumerate() {
                        let (x, on, l) = (24.0 + TAB_W * n as f32, s.kind == n as i32, self.lit(Act::Kind(n as i32)));
                        p.round(x + 2.0, y + 14.0, TAB_W - 4.0, 34.0, 17.0, if on { th.accent } else { th.ink(0.08 + 0.1 * l) });
                        // the text has to stand out on every accent
                        let c = th.accent;
                        let bright = 0.3 * c.0 + 0.59 * c.1 + 0.11 * c.2 > 0.55;
                        let ink = if on { if bright { Col(0.0, 0.0, 0.0, 1.0) } else { Col::white(1.0) } } else { th.ink(0.8 + 0.2 * l) };
                        p.text(t, (x, y + 14.0, TAB_W, 33.0), 13.0, 600, Align::Center, ink);
                    }
                }
                Item::Cards(two) => {
                    for (n, i) in two.into_iter().enumerate() {
                        if let Some(i) = i {
                            self.card(p, &th, s, i, card_x(n), y);
                        }
                    }
                }
            }
        }
        let room = self.height - BAR;
        if all > room {
            let all = all + 16.0;
            let (h, at) = (room * room / all, room * self.scroll.now / all);
            p.round(WIDTH - 6.0, BAR + at + 2.0, 4.0, h - 4.0, 2.0, th.ink(0.25));
        }
        // painted last, so rows scroll away under it
        p.fill(0.0, 0.0, WIDTH, BAR, th.bar);
        if self.page == Page::Main {
            p.fill(16.0, 18.0, 4.0, 20.0, th.accent);
        } else {
            self.bar_button(p, &th, '\u{E72B}', 16.0, Act::Back);
        }
        let x = if self.page == Page::Main { 32.0 } else { 56.0 };
        p.text(self.page.title(), (x, 0.0, 300.0, BAR), 20.0, 600, Align::Left, th.ink(1.0));
        for (i, (g, a)) in self.buttons().iter().enumerate() {
            self.bar_button(p, &th, *g, bar_x(i), *a);
        }
    }

    /// a capture's picture, with how long it is
    fn shot(&self, p: &mut Painter, th: &Theme, c: &Capture, b: (f32, f32, f32, f32), l: f32) {
        let (x, y, w, h) = b;
        p.fill(x, y, w, h, th.ink(0.1));
        let there = p.image(&c.thumb, x, y, w, h);
        let (cx, cy, r) = (x + w / 2.0, y + h / 2.0, h * 0.17);
        if c.video {
            p.dot(cx, cy, r * (1.0 + 0.15 * l), Col(0.0, 0.0, 0.0, 0.5 + 0.2 * l));
            p.icon('\u{E768}', cx - r / 2.0, cy - r / 2.0, r, Col::white(1.0));
        } else if !there {
            p.icon('\u{E8B9}', cx - 12.0, cy - 12.0, 24.0, th.ink(0.5));
        }
        if let Some(t) = c.secs {
            let t = clock(t as i64);
            let tw = 10.0 + 7.0 * t.len() as f32;
            p.round(x + w - tw - 5.0, y + h - 23.0, tw, 18.0, 3.0, Col(0.0, 0.0, 0.0, 0.7));
            p.text(&t, (x + w - tw - 5.0, y + h - 23.0, tw, 17.0), 12.0, 600, Align::Center, Col::white(0.95));
        }
        if l > 0.0 {
            let c = Col(th.accent.0, th.accent.1, th.accent.2, l);
            for (x, y, w, h) in [(x, y, w, 2.0), (x, y + h - 2.0, w, 2.0), (x, y, 2.0, h), (x + w - 2.0, y, 2.0, h)] {
                p.fill(x, y, w, h, c);
            }
        }
    }

    fn strip(&self, p: &mut Painter, th: &Theme, s: &Shown, y: f32) {
        let n = s.captures.len().min(STRIP);
        if n == 0 {
            return p.text("Your clips and screenshots show up here", (64.0, y, WIDTH - 88.0, 40.0), 13.0, 400, Align::Left, th.ink(0.55));
        }
        p.clip(STRIP_X, y, STRIP_W, STRIP_H);
        for (i, c) in s.captures.iter().take(n).enumerate() {
            let x = STRIP_X + SMALL_STEP * (i as f32 - self.strip.now);
            if x + SMALL.0 > STRIP_X && x < STRIP_X + STRIP_W {
                self.shot(p, th, c, (x, y + 6.0, SMALL.0, SMALL.1), self.lit(Act::Open(i)));
            }
        }
        p.unclip();
        for (by, g, x, more) in [(-1, '\u{E76B}', 22.0, self.strip.goal > 0.0), (1, '\u{E76C}', WIDTH - 38.0, self.strip.goal + 3.0 < n as f32)] {
            p.icon(g, x, y + 33.0, 16.0, th.ink(if more { 0.65 + 0.35 * self.lit(Act::Strip(by)) } else { 0.25 }));
        }
    }

    fn card(&self, p: &mut Painter, th: &Theme, s: &Shown, i: usize, x: f32, y: f32) {
        let c = &s.captures[i];
        let (star, bin, open) = (self.lit(Act::Favorite(i)), self.lit(Act::Trash(i)), self.lit(Act::Open(i)));
        let l = star.max(bin).max(open);
        self.shot(p, th, c, (x, y, CARD.0, CARD.1), l);
        let loved = s.set.favorites.contains(&c.file);
        if loved || l > 0.0 {
            let a = if loved { 1.0 } else { l };
            p.dot(x + CARD.0 - 20.0, y + 20.0, 15.0, Col(0.0, 0.0, 0.0, (0.5 + 0.25 * star) * a));
            let c = if loved { Col(1.0, 0.8, 0.2, 1.0) } else { Col::white(a) };
            p.icon(if loved { '\u{E735}' } else { '\u{E734}' }, x + CARD.0 - 28.0, y + 12.0, 16.0, c);
        }
        let armed = s.armed == Some(i);
        let w = CARD.0 - 40.0;
        p.text(&c.name, (x, y + CARD.1 + 5.0, w, 20.0), 14.0, 600, Align::Left, th.ink(1.0));
        p.text(if armed { "Click again to remove" } else { &c.about }, (x, y + CARD.1 + 24.0, w, 18.0), 12.0, 400, Align::Left, th.ink(0.6));
        if armed || l > 0.0 {
            let (bx, by) = (x + CARD.0 - 32.0, y + CARD.1 + 8.0);
            p.round(bx, by, 32.0, 32.0, 4.0, if armed { RED } else { th.ink(0.12 * bin) });
            p.icon('\u{E74D}', bx + 8.0, by + 8.0, 16.0, if armed { Col::white(1.0) } else { th.ink((0.55 + 0.4 * bin) * l) });
        }
    }

    fn bar_button(&self, p: &mut Painter, th: &Theme, g: char, x: f32, a: Act) {
        let l = self.lit(a);
        if l > 0.0 {
            p.round(x - 6.0, 10.0, 36.0, 36.0, 4.0, th.ink(0.12 * l));
        }
        p.icon(g, x + 3.0, 19.0, 18.0, th.ink(0.7 + 0.3 * l));
    }

    fn row(&self, p: &mut Painter, th: &Theme, s: &Shown, r: &Row, y: f32, h: f32) {
        // the row is lit by any of its parts
        let l = self.lit.iter().filter(|(a, _)| same_row(*a) == same_row(r.act)).map(|(_, e)| e.now).fold(0.0, f32::max);
        let a = if r.off { 0.38 } else { 1.0 };
        p.fill(0.0, y, WIDTH, h, th.ink(0.07 * l));
        if l > 0.0 {
            // the edge grows out of the middle of the row
            p.fill(0.0, y + h / 2.0 * (1.0 - l), 4.0, h * l, th.accent);
        }
        let cy = y + h / 2.0;
        let x = 64.0;
        let c = r.hot.unwrap_or(th.ink(0.7 + 0.3 * l));
        p.icon(r.icon, 24.0, cy - 12.0, 24.0, Col(c.0, c.1, c.2, c.3 * a));
        let end = match r.side {
            Side::Nothing => WIDTH - 24.0,
            Side::More | Side::Sign(_) => WIDTH - 56.0,
            Side::Switch(_) => WIDTH - 88.0,
            Side::Pick(_) => PICK_X - 8.0,
            Side::Slide(_) => TRACK.0 - 12.0,
            Side::Colors(..) => dots_x(r.act) - 8.0,
            Side::Keys(..) => WIDTH - 176.0,
        };
        if r.sub.is_empty() {
            p.text(&r.title, (x, y, end - x, h), 16.0, 500, Align::Left, th.ink(a));
        } else {
            p.text(&r.title, (x, cy - 23.0, end - x, 24.0), 16.0, 500, Align::Left, th.ink(a));
            p.text(&r.sub, (x, cy + 1.0, end - x, 20.0), 13.0, 400, Align::Left, th.ink(0.62 * a));
        }
        match &r.side {
            Side::Nothing => {}
            Side::Sign(g) => p.icon(*g, WIDTH - 42.0, cy - 9.0, 18.0, th.ink(0.8 + 0.2 * l)),
            Side::More => p.icon('\u{E76C}', WIDTH - 40.0, cy - 7.0, 14.0, th.ink(0.5 + 0.4 * l)),
            Side::Switch(on) => {
                let t = self.switches.iter().find(|(b, _)| *b == r.act).map_or(*on as u8 as f32, |(_, e)| e.now);
                let x = WIDTH - 64.0;
                let c = th.accent;
                p.round(x, cy - 7.0, 36.0, 14.0, 7.0, th.ink(0.28).mix(Col(c.0, c.1, c.2, 0.5), t));
                let knob = Col::hex(if th.light { 0x8a8a8a } else { 0x808080 });
                p.dot(x + 8.0 + 20.0 * t, cy, 10.0, knob.mix(c, t));
            }
            Side::Pick(v) => {
                for (d, g, x) in [(-1, '\u{E76B}', PICK_X), (1, '\u{E76C}', WIDTH - 48.0)] {
                    let l = self.lit(turn(r.act, d));
                    p.round(x, cy - 16.0, 32.0, 32.0, 4.0, th.ink(0.06 + 0.12 * l));
                    p.icon(g, x + 10.0, cy - 6.0, 12.0, th.ink(0.7 + 0.3 * l));
                }
                p.text(v, (PICK_X + 34.0, y, WIDTH - 48.0 - PICK_X - 36.0, h), 14.0, 500, Align::Center, th.accent_text());
            }
            Side::Slide(k) => {
                let v = k.get(&s.set, &s.apps);
                let at = TRACK.0 + TRACK.1 * v;
                // filled from the value that changes nothing
                let zero = TRACK.0 + if matches!(k, Knob::Vintage | Knob::Fade | Knob::Strength | Knob::Hear(_) | Knob::StatsBack | Knob::StatsSize) { 0.0 } else { TRACK.1 / 2.0 };
                p.round(TRACK.0, cy - 2.0, TRACK.1, 4.0, 2.0, th.ink(0.2));
                p.fill(zero.min(at), cy - 2.0, (at - zero).abs(), 4.0, th.accent);
                if let Knob::Hear(i) = k {
                    // how loud it is right now
                    let peak = s.apps.get(*i).map_or(0.0, |a| if a.mute { 0.0 } else { a.peak.clamp(0.0, 1.0).sqrt() });
                    p.round(TRACK.0, cy + 9.0, TRACK.1, 3.0, 1.5, th.ink(0.1));
                    p.round(TRACK.0, cy + 9.0, TRACK.1 * peak, 3.0, 1.5, th.ink(0.55));
                }
                p.dot(at, cy, 8.0 + 2.0 * l, th.accent);
                p.text(&k.label(&s.set, &s.apps), (WIDTH - 76.0, y, 52.0, h), 14.0, 500, Align::Right, th.ink(0.8));
            }
            Side::Colors(chosen, f) => {
                let (step, n) = dots(r.act);
                for i in 0..n {
                    let x = dots_x(r.act) + step / 2.0 + step * i as f32;
                    // the first one of the longer list follows the menu
                    let same = n > ACCENTS.len() && i == 0;
                    let c = if same { th.accent } else { Col::hex(ACCENTS[i + ACCENTS.len() - n].1) };
                    let big = step * 0.3;
                    if i == *chosen {
                        p.dot(x, cy, big + 4.0, th.ink(0.9));
                        p.dot(x, cy, big + 2.0, th.back);
                    }
                    p.dot(x, cy, big + self.lit(f(i)), c);
                    if same {
                        p.dot(x, cy, big - 3.0, th.back);
                    }
                }
            }
            Side::Keys(label, wait) => {
                let (x, w) = (WIDTH - 168.0, 144.0);
                let c = if *wait { th.accent } else { th.ink(0.35 + 0.3 * l) };
                p.round(x, cy - 16.0, w, 32.0, 4.0, c);
                p.round(x + 1.0, cy - 15.0, w - 2.0, 30.0, 3.0, th.back);
                p.text(label, (x + 6.0, cy - 16.0, w - 12.0, 32.0), 13.0, 600, Align::Center, if *wait { th.accent_text() } else { th.ink(0.9) });
            }
        }
    }
}

fn bar_x(i: usize) -> f32 {
    WIDTH - 40.0 - 44.0 * i as f32
}

pub fn turn(a: Act, by: i32) -> Act {
    match a {
        Act::Length(_) => Act::Length(by),
        Act::Fps(_) => Act::Fps(by),
        Act::Mbps(_) => Act::Mbps(by),
        Act::Format(_) => Act::Format(by),
        Act::SignPlace(_) => Act::SignPlace(by),
        Act::StatsPlace(_) => Act::StatsPlace(by),
        Act::Preset(_) => Act::Preset(by),
        Act::Height(_) => Act::Height(by),
        Act::ShotHeight(_) => Act::ShotHeight(by),
        Act::Source(_) => Act::Source(by),
        Act::StatsLayout(_) => Act::StatsLayout(by),
        a => a,
    }
}

/// one answer for all the parts of a row
fn same_row(a: Act) -> Act {
    match a {
        Act::Accent(_) => Act::Accent(0),
        Act::StatsColor(_) => Act::StatsColor(0),
        Act::StatsNames(_) => Act::StatsNames(0),
        Act::Favorite(i) | Act::Trash(i) => Act::Open(i),
        a => turn(a, 1),
    }
}

/// the next choice in a list, stopping at the ends
pub fn next(list: &[u32], now: u32, by: i32) -> u32 {
    if by > 0 {
        list.iter().copied().find(|v| *v > now).unwrap_or(now)
    } else {
        list.iter().rev().copied().find(|v| *v < now).unwrap_or(now)
    }
}

pub const TOAST: (f32, f32) = (300.0, 90.0);

pub fn paint_toast(p: &mut Painter, th: &Theme, icon: char, text: &str, sub: &str, c: Col) {
    p.fill(0.0, 0.0, TOAST.0, TOAST.1, if th.light { th.back } else { Col::hex(0x0c0c0c) });
    p.icon(icon, 26.0, 27.0, 36.0, c);
    let w = TOAST.0 - 84.0 - 14.0;
    if sub.is_empty() {
        p.text(text, (84.0, 0.0, w, TOAST.1), 16.0, 500, Align::Left, th.ink(1.0));
    } else {
        p.text(text, (84.0, 20.0, w, 26.0), 16.0, 500, Align::Left, th.ink(1.0));
        p.text(sub, (84.0, 46.0, w, 22.0), 13.0, 400, Align::Left, th.ink(0.65));
    }
}

pub const SIGN: (f32, f32) = (64.0, 32.0);

/// left: it sits in a left corner, so it grows from there
pub fn paint_sign(p: &mut Painter, th: &Theme, replay: bool, recording: bool, left: bool) {
    let w = 32.0 * (replay as u8 + recording as u8) as f32;
    let x = if left { 0.0 } else { SIGN.0 - w };
    p.round(x, 0.0, w, 32.0, 6.0, Col(0.0, 0.0, 0.0, 0.45));
    if replay {
        p.icon('\u{E777}', x + w - 24.0, 8.0, 16.0, th.accent);
    }
    if recording {
        p.dot(x + 16.0, 16.0, 6.0, RED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn shown() -> Shown {
        Shown {
            set: Settings::default(), startup: false, keys: [None; KEYS], binding: None, recording: None,
            captures: vec![], kind: 0, armed: None, frames: false, apps: vec![], screens: vec![], crashed: None,
        }
    }
    /// the middle of the row that does this
    fn y_of(v: &View, s: &Shown, a: Act) -> f32 {
        for (i, y, h) in v.laid(s).0 {
            if matches!(&i, Item::Row(r) if same_row(r.act) == same_row(a)) {
                return BAR + y + h / 2.0;
            }
        }
        panic!("{a:?} isn't on {:?}", v.page)
    }
    #[test]
    fn clicks_land_on_what_is_drawn() {
        let mut s = shown();
        let v = View::new(Page::Main, 1080.0);
        for a in [Act::Shot, Act::Record, Act::Replay, Act::Go(Page::Stats), Act::Go(Page::Filters), Act::Go(Page::Gallery)] {
            assert_eq!(v.hit(&s, 200.0, y_of(&v, &s, a)), a);
        }
        s.set.replay_on = true;
        assert_eq!(v.hit(&s, 200.0, y_of(&v, &s, Act::Save)), Act::Save);
        assert_eq!(v.hit(&s, WIDTH - 28.0, 28.0), Act::Close);
        let v = View::new(Page::Video, 1080.0);
        let y = y_of(&v, &s, Act::Length(1));
        assert_eq!((v.hit(&s, PICK_X + 10.0, y), v.hit(&s, WIDTH - 30.0, y), v.hit(&s, 10.0, 20.0)), (Act::Length(-1), Act::Length(1), Act::Back));
        let v = View::new(Page::Look, 1080.0);
        let y = y_of(&v, &s, Act::Accent(0));
        assert_eq!((v.hit(&s, dots_x(Act::Accent(0)) + 15.0, y), v.hit(&s, dots_x(Act::Accent(0)) + 45.0, y)), (Act::Accent(0), Act::Accent(1)));
    }
    #[test]
    fn everything_fits_on_a_1080_screen_or_scrolls() {
        let s = shown();
        let v = View::new(Page::Main, 1080.0);
        let (list, all) = v.laid(&s);
        assert_eq!(all + BAR + 8.0, 1080.0, "statistics sit at the bottom");
        assert!(matches!(&list.last().unwrap().0, Item::Row(r) if r.act == Act::Go(Page::Stats)));
        assert!(View::new(Page::Main, 500.0).laid(&s).1 > 500.0);
    }
    fn capture(day: &str, video: bool) -> Capture {
        Capture {
            file: format!("{day}{video}").into(), name: String::new(), about: String::new(), day: day.into(), video,
            thumb: std::cell::RefCell::new(crate::gfx::Thumb::None), secs: None,
        }
    }
    #[test]
    fn gallery_cards_strip_and_favorites() {
        let mut s = shown();
        s.captures = vec![capture("Today", true), capture("Today", false), capture("Today", true), capture("Yesterday", true)];
        let v = View::new(Page::Gallery, 1080.0);
        let y = BAR + TABS_H + HEAD_H;
        assert_eq!((v.hit(&s, 60.0, y + 60.0), v.hit(&s, card_x(1) + 60.0, y + 60.0), v.hit(&s, 60.0, y + CARD_H + 60.0)), (Act::Open(0), Act::Open(1), Act::Open(2)));
        assert_eq!(v.hit(&s, card_x(1) + 60.0, y + CARD_H + 60.0), Act::None, "an empty half");
        assert_eq!(v.hit(&s, 60.0, y + CARD_H * 2.0 + HEAD_H + 60.0), Act::Open(3), "a day starts a new row");
        assert_eq!((v.hit(&s, card_x(0) + CARD.0 - 10.0, y + 10.0), v.hit(&s, card_x(0) + CARD.0 - 10.0, y + CARD.1 + 20.0)), (Act::Favorite(0), Act::Trash(0)));
        assert_eq!(v.hit(&s, 24.0 + TAB_W * 3.5, BAR + 30.0), Act::Kind(3));
        s.set.favorites = vec![s.captures[3].file.clone()];
        s.kind = 3;
        assert_eq!(v.hit(&s, 60.0, y + 60.0), Act::Open(3), "keeps its number when others are left out");
        let mut v = View::new(Page::Main, 1080.0);
        let y = BAR + ROW_H + 40.0;
        assert_eq!((v.hit(&s, STRIP_X + 10.0, y), v.hit(&s, 20.0, y), v.hit(&s, WIDTH - 20.0, y)), (Act::Open(0), Act::Strip(-1), Act::Strip(1)));
        v.move_strip(&s, 1);
        v.strip.now = v.strip.goal;
        assert_eq!(v.hit(&s, STRIP_X + 10.0, y), Act::Open(1), "stops at the last one");
    }
    #[test]
    fn arrow_keys_go_round_and_stay_in_sight() {
        let s = shown();
        let mut v = View::new(Page::Look, 300.0);
        let mut seen = vec![];
        for _ in 0..6 {
            v.step(&s, 1);
            seen.push(v.chosen().unwrap());
        }
        assert_eq!((seen[0], seen[5]), (Act::Light, Act::Startup));
        assert!(v.scroll.goal > 0.0);
        v.step(&s, 1);
        assert_eq!((v.chosen().unwrap(), v.scroll.goal), (Act::Light, 0.0));
    }
    #[test]
    fn sliders_reach_both_ends_and_rest_in_the_middle() {
        let mut s = Settings::default();
        for k in [Knob::Bright, Knob::Contrast, Knob::Vivid, Knob::Warm, Knob::Tint, Knob::Vintage, Knob::SoundVol, Knob::MicVol] {
            for v in [0.0, 1.0, 0.5] {
                k.set(&mut s, &mut [], slid(TRACK.0 + TRACK.1 * v));
                assert!((k.get(&s, &[]) - v).abs() < 0.001, "{k:?} {v}");
            }
        }
        assert_eq!((s.sound_vol, s.filter.bright), (100, 0.0));
    }
    #[test]
    fn choices_stop_at_the_ends() {
        assert_eq!((next(&[30, 60, 120], 60, 1), next(&[30, 60, 120], 120, 1), next(&[30, 60, 120], 30, -1)), (120, 120, 30));
        assert_eq!(next(&[120, 180], 150, 1), 180);
    }
}
