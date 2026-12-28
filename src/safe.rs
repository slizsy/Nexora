//! Finding a place where a capture can really be saved.
use crate::settings::Settings;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::core::HSTRING;

/// kept free after a replay, so Windows has room to work
pub const SPARE: u64 = 100_000_000;
/// needed to begin a recording, and where one stops while there's still room to finish it
pub const START: u64 = 500_000_000;
pub const LEAST: u64 = 250_000_000;

/// bytes left where this file goes. None if Windows doesn't say
pub fn free(file: &Path) -> Option<u64> {
    let mut n = 0;
    let there = file.ancestors().skip(1).find(|p| p.is_dir())?;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(there), Some(&mut n), None, None) }.ok()?;
    Some(n)
}

pub fn room(file: &Path, need: u64) -> Result<()> {
    if free(file).is_some_and(|n| n < need) { Err(ErrorKind::StorageFull.into()) } else { Ok(()) }
}

/// folders to use when the chosen one doesn't work
pub fn fallbacks() -> Vec<PathBuf> {
    // tests keep out of the real ones
    if cfg!(test) || std::env::var_os("NEXORA_TEST").is_some() {
        return vec![std::env::temp_dir().join("nexora-test-saved")];
    }
    let mut v = vec![Settings::default().folder];
    v.extend(std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Nexora").join("Saved")));
    v
}

/// the same file in the folders that could stand in
pub fn others(file: &Path) -> Vec<PathBuf> {
    let mut p = file.components().rev();
    let (Some(name), Some(game)) = (p.next(), p.next()) else { return vec![] };
    fallbacks().into_iter().map(|f| f.join(game).join(name)).filter(|f| f != file).collect()
}

/// tries the chosen place and then the others. true: it's where it was meant to go
pub fn somewhere<T>(file: &Path, mut f: impl FnMut(&Path) -> Result<T>) -> std::result::Result<(T, bool), String> {
    let first = match f(file) {
        Ok(v) => return Ok((v, true)),
        Err(e) => e,
    };
    others(file).iter().find_map(|o| f(o).ok()).map(|v| (v, false)).ok_or_else(|| plain(&first))
}

/// something people can do something with
pub fn plain(e: &Error) -> String {
    match e.kind() {
        ErrorKind::StorageFull => "There isn't enough space on the disk".into(),
        ErrorKind::PermissionDenied => "Windows doesn't let Nexora write to that folder".into(),
        ErrorKind::NotFound => "The captures folder isn't there".into(),
        _ => e.to_string(),
    }
}

/// unfinished files in a folder and the ones in it
pub fn parts(folder: &Path) -> Vec<PathBuf> {
    let list = |p: &Path| std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let mut all = list(folder);
    all.extend(all.clone().iter().filter(|p| p.is_dir()).flat_map(|p| list(p)));
    let ours = |p: &PathBuf| {
        let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        n.ends_with(".mp4.nexora-part") || n.ends_with(".png.nexora-part")
    };
    all.retain(|p| ours(p) && p.is_file());
    all
}
