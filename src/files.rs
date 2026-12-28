//! The captures folder: what's in it, small pictures of it, and removing things.
use crate::gfx::Thumb;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, HSTRING, PCWSTR, Result, w};

pub struct Capture {
    pub file: PathBuf,
    pub name: String,
    pub about: String,
    /// "Today", "December 20"
    pub day: String,
    pub video: bool,
    pub thumb: RefCell<Thumb>,
    pub secs: Option<u32>,
}

// only sent to the main thread before it has a picture, and never back
unsafe impl Send for Capture {}

pub fn new_file(folder: &Path, game: &str, end: &str, kind: &str) -> PathBuf {
    let t = unsafe { GetLocalTime() };
    let base = format!(
        "{game} {:04}.{:02}.{:02} - {:02}.{:02}.{:02}.{:02}{end}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds / 10
    );
    folder.join(game).join(format!("{base}.{kind}"))
}

const DAY: i64 = 864_000_000_000;
const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// the day a file is from, and the time
fn when(t: SystemTime) -> (String, String) {
    unsafe {
        // Windows counts from 1601
        let since = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as i64 / 100 + 116_444_736_000_000_000;
        let ft = |v: i64| FILETIME { dwLowDateTime: v as u32, dwHighDateTime: (v >> 32) as u32 };
        let num = |f: FILETIME| (f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64;
        let (mut utc, mut at, mut now, mut now_ft) = Default::default();
        let _ = FileTimeToSystemTime(&ft(since), &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut at);
        let _ = SystemTimeToFileTime(&at, &mut now);
        let _ = SystemTimeToFileTime(&GetLocalTime(), &mut now_ft);
        let day = match num(now_ft) / DAY - num(now) / DAY {
            0 => "Today".into(),
            1 => "Yesterday".into(),
            n => {
                let year = if n > 300 { format!(" {}", at.wYear) } else { String::new() };
                format!("{} {}{year}", MONTHS[(at.wMonth as usize + 11) % 12], at.wDay)
            }
        };
        let h = at.wHour;
        (day, format!("{}:{:02} {}", (h + 11) % 12 + 1, at.wMinute, if h < 12 { "AM" } else { "PM" }))
    }
}

/// the newest two hundred from the folder and the ones in it, and favorites however old
pub fn captures(folder: &Path, favorites: &[PathBuf]) -> Vec<Capture> {
    let list = |p: &Path| std::fs::read_dir(p).into_iter().flatten().flatten().collect::<Vec<_>>();
    let mut all = vec![];
    for e in list(folder) {
        if e.path().is_dir() { all.extend(list(&e.path()).iter().map(|e| e.path())) } else { all.push(e.path()) }
    }
    // also ones from a folder that was used before
    all.extend(favorites.iter().filter(|f| !all.contains(f)).cloned().collect::<Vec<_>>());
    let mut all: Vec<_> = all
        .into_iter()
        .filter_map(|p| {
            let kind = p.extension()?.to_string_lossy().to_lowercase();
            if !["mp4", "png"].contains(&kind.as_str()) {
                return None;
            }
            let m = std::fs::metadata(&p).ok()?;
            Some((m.modified().unwrap_or(UNIX_EPOCH), m.len(), kind == "mp4", p))
        })
        .collect();
    all.sort_by(|a, b| b.0.cmp(&a.0));
    let mut n = 0;
    all.retain(|f| {
        n += 1;
        n <= 200 || favorites.contains(&f.3)
    });
    all.into_iter()
        .map(|(t, size, video, file)| {
            let (day, time) = when(t);
            let mb = size as f64 / 1e6;
            // files are named "game date - time"
            let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let game = file.parent().filter(|p| *p != folder).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
            let what = if !video { "Screenshot" } else if stem.ends_with(".Replay") { "Replay" } else { "Recording" };
            Capture {
                name: game.unwrap_or(stem),
                about: if mb < 10.0 { format!("{what}, {time}, {mb:.1} MB") } else { format!("{what}, {time}, {mb:.0} MB") },
                day,
                video,
                file,
                thumb: RefCell::new(Thumb::None),
                secs: None,
            }
        })
        .collect()
}

/// how long a video is, as File Explorer knows it
pub fn seconds(file: &Path) -> Option<u32> {
    const LONG: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x64440490_4c8b_11d1_8b70_080036b11a03), pid: 3 };
    unsafe {
        let s: IPropertyStore = SHGetPropertyStoreFromParsingName(&HSTRING::from(file), None, GPS_DEFAULT).ok()?;
        let v = u64::try_from(&s.GetValue(&LONG).ok()?).ok()?;
        (v > 0).then_some((v as f64 / 1e7).round() as u32)
    }
}

/// a whole screenshot
pub fn picture(file: &Path) -> Result<Thumb> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let d = wic.CreateDecoderFromFilename(&HSTRING::from(file), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let c = wic.CreateFormatConverter()?;
        c.Initialize(&d.GetFrame(0)?, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        c.GetSize(&mut w, &mut h)?;
        let mut px = vec![0; w as usize * h as usize * 4];
        c.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        Ok(Thumb::Pixels(w, h, px))
    }
}

/// the same small picture File Explorer shows
pub fn thumb(file: &Path) -> Result<Thumb> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        let b = f.GetImage(SIZE { cx: 288, cy: 162 }, SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY)?;
        let mut d = BITMAP::default();
        GetObjectW(b.into(), size_of::<BITMAP>() as i32, Some((&raw mut d).cast()));
        let (w, h) = (d.bmWidth.max(1), d.bmHeight.abs().max(1));
        let mut i = BITMAPINFO::default();
        i.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let n = GetDIBits(dc, b, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut i, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(b.into());
        if n == 0 {
            return Err(E_FAIL.into());
        }
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        Ok(Thumb::Pixels(w as u32, h as u32, px))
    }
}

pub fn launch(p: &Path) {
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(p), None, None, SW_SHOWNORMAL) };
}

/// opens the folder with the file selected
pub fn point_at(p: &Path) {
    let a = HSTRING::from(format!("/select,\"{}\"", p.display()));
    unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &a, None, SW_SHOWNORMAL) };
}

/// to the recycle bin. windows asks first if the file is too big for it
pub fn recycle(p: &Path) -> bool {
    let from: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

pub fn pick_folder(now: &Path) -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(now), None) {
            let _ = d.SetFolder(&i);
        }
        d.Show(None).ok()?;
        let n = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = n.to_string().ok();
        CoTaskMemFree(Some(n.0.cast()));
        s.map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "puts a file in the recycle bin"]
    fn bin_and_thumbnail() {
        let d = std::env::temp_dir().join("nexora-bin-test").join("Game");
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("Nexora test picture.png");
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        std::fs::copy(std::env::var("NEXORA_PNG").unwrap(), &f).unwrap();
        let c = captures(d.parent().unwrap(), &[]);
        assert_eq!((c.len(), c[0].name.as_str(), c[0].video), (1, "Game", false));
        assert_eq!(c[0].day, "Today");
        assert!(matches!(picture(&f).unwrap(), Thumb::Pixels(600, 180, _)));
        assert!(matches!(thumb(&f).unwrap(), Thumb::Pixels(w, h, p) if w > 1 && p.len() == (w * h * 4) as usize));
        assert!(recycle(&f) && !f.exists());
    }
}
