//! Puts Nexora into Program Files and takes it out again. Runs as administrator, so everything a normal program could
//! have touched is treated with care: nothing outside Program Files is ever run with these rights.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Environment::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, GUID, HSTRING, Interface, PCWSTR, PWSTR, w};

/// what went wrong, in words for the person installing
pub type Res<T> = Result<T, String>;

const EXE: &str = "Nexora.exe";
const GONE: &str = "Uninstall.exe";
const APPS: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Nexora";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const TASK: &str = "Nexora-Frames-";

fn why<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> String {
    move |e| format!("{what}: {e}")
}

pub fn version() -> &'static str {
    include_str!("../../Cargo.toml").lines().find_map(|l| l.strip_prefix("version = \"")).unwrap_or("0").trim_end_matches('"')
}

fn known(id: &GUID, who: Option<HANDLE>) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, who).ok()?;
        let r = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0.cast()));
        r
    }
}

fn sid_text(s: PSID) -> Option<String> {
    unsafe {
        let mut p = PWSTR::null();
        ConvertSidToStringSidW(s, &mut p).ok()?;
        let r = p.to_string().ok();
        LocalFree(Some(HLOCAL(p.0.cast())));
        r
    }
}

/// whoever is signed in and sees the desktop. the administrator who allowed the installation can be someone else
pub struct Person {
    token: HANDLE,
    pub sid: String,
}

impl Person {
    pub fn at_the_desktop() -> Option<Self> {
        unsafe {
            for p in [w!("SeDebugPrivilege"), w!("SeIncreaseQuotaPrivilege"), w!("SeImpersonatePrivilege")] {
                privilege(p);
            }
            let mut pid = 0;
            GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid));
            Self::of(pid)
        }
    }

    fn of(pid: u32) -> Option<Self> {
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut t = HANDLE::default();
            let r = OpenProcessToken(p, TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_ASSIGN_PRIMARY, &mut t);
            let _ = CloseHandle(p);
            r.ok()?;
            let mut b = [0u64; 16];
            let mut n = 0;
            GetTokenInformation(t, TokenUser, Some(b.as_mut_ptr().cast()), size_of_val(&b) as u32, &mut n).ok()?;
            let sid = sid_text((*(b.as_ptr() as *const TOKEN_USER)).User.Sid)?;
            Some(Self { token: t, sid })
        }
    }

    /// does something with only the rights this person has
    fn as_them<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
        unsafe {
            ImpersonateLoggedOnUser(self.token).ok()?;
            let r = f();
            // going on with the wrong rights would be worse than stopping
            RevertToSelf().expect("couldn't go back to the installer's rights");
            Some(r)
        }
    }

    /// whether they're an administrator. someone who isn't doesn't get more rights from the task
    fn is_admin(&self) -> bool {
        let (mut kind, mut n) = (TOKEN_ELEVATION_TYPE::default(), 0);
        let r = unsafe { GetTokenInformation(self.token, TokenElevationType, Some((&raw mut kind).cast()), 4, &mut n) };
        r.is_ok() && kind != TokenElevationTypeDefault || self.as_them(is_admin) == Some(true)
    }

    /// starts a program as them, without administrator rights
    fn start(&self, exe: &Path, args: &str) -> Res<()> {
        unsafe {
            let mut token = HANDLE::default();
            let all = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
            DuplicateTokenEx(self.token, all, None, SecurityImpersonation, TokenPrimary, &mut token).map_err(why("Couldn't start Nexora"))?;
            let mut env = std::ptr::null_mut();
            let _ = CreateEnvironmentBlock(&mut env, Some(token), false);
            let mut line: Vec<u16> = format!("\"{}\" {args}", exe.display()).encode_utf16().chain([0]).collect();
            let mut desk: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
            let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desk.as_mut_ptr()), ..Default::default() };
            let mut pi = PROCESS_INFORMATION::default();
            let r = CreateProcessWithTokenW(
                token,
                LOGON_WITH_PROFILE,
                &HSTRING::from(exe),
                Some(PWSTR(line.as_mut_ptr())),
                CREATE_UNICODE_ENVIRONMENT,
                Some(env),
                &HSTRING::from(exe.parent().unwrap()),
                &si,
                &mut pi,
            );
            if !env.is_null() {
                let _ = DestroyEnvironmentBlock(env);
            }
            let _ = CloseHandle(token);
            r.map_err(why("Couldn't start Nexora"))?;
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            Ok(())
        }
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.token) };
    }
}

unsafe fn privilege(name: PCWSTR) {
    unsafe {
        let mut t = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut t).is_err() {
            return;
        }
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        if LookupPrivilegeValueW(None, name, &mut p.Privileges[0].Luid).is_ok() {
            let _ = AdjustTokenPrivileges(t, false, Some(&p), 0, None, None);
        }
        let _ = CloseHandle(t);
    }
}

/// a part of the registry
#[derive(Clone)]
pub struct Hive(pub HKEY, pub String);

impl Hive {
    fn key(&self, k: &str) -> HSTRING {
        HSTRING::from(format!("{}{k}", self.1))
    }
    fn text(&self, key: &str, name: &str, v: &str) -> Res<()> {
        let b: Vec<u16> = v.encode_utf16().chain([0]).collect();
        unsafe { RegSetKeyValueW(self.0, &self.key(key), &HSTRING::from(name), REG_SZ.0, Some(b.as_ptr().cast()), b.len() as u32 * 2) }
            .ok()
            .map_err(why("Couldn't write to the registry"))
    }
    fn number(&self, key: &str, name: &str, v: u32) -> Res<()> {
        unsafe { RegSetKeyValueW(self.0, &self.key(key), &HSTRING::from(name), REG_DWORD.0, Some((&raw const v).cast()), 4) }
            .ok()
            .map_err(why("Couldn't write to the registry"))
    }
    fn read(&self, key: &str, name: &str) -> Option<String> {
        let mut b = vec![0u16; 2048];
        let mut n = b.len() as u32 * 2;
        unsafe { RegGetValueW(self.0, &self.key(key), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr().cast()), Some(&mut n)) }.ok().ok()?;
        Some(String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)]))
    }
    fn forget(&self, key: &str, name: &str) {
        let _ = unsafe { RegDeleteKeyValueW(self.0, &self.key(key), &HSTRING::from(name)) };
    }
    fn remove(&self, key: &str) {
        let _ = unsafe { RegDeleteTreeW(self.0, &self.key(key)) };
    }
}

/// where everything goes. tests use a folder and a key of their own
pub struct Place {
    pub dir: PathBuf,
    pub start_menu: PathBuf,
    pub desktop: PathBuf,
    pub machine: Hive,
    pub user: Option<Hive>,
    /// their %APPDATA%\Nexora
    pub data: Option<PathBuf>,
    /// false in tests: only administrators can lock a folder, or make a task
    pub real: bool,
}

impl Place {
    pub fn real(who: Option<&Person>) -> Res<Self> {
        let find = |id| known(id, None).ok_or("Windows didn't say where programs go".to_string());
        Ok(Self {
            dir: find(&FOLDERID_ProgramFiles)?.join("Nexora"),
            start_menu: find(&FOLDERID_CommonPrograms)?,
            desktop: find(&FOLDERID_PublicDesktop)?,
            machine: Hive(HKEY_LOCAL_MACHINE, String::new()),
            user: who.map(|p| Hive(HKEY_USERS, format!("{}\\", p.sid))),
            data: who.and_then(|p| known(&FOLDERID_RoamingAppData, Some(p.token))).map(|d| d.join("Nexora")),
            real: true,
        })
    }

    pub fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }
    fn menu_link(&self) -> PathBuf {
        self.start_menu.join("Nexora.lnk")
    }
    fn desk_link(&self) -> PathBuf {
        self.desktop.join("Nexora.lnk")
    }
    pub fn installed(&self) -> bool {
        self.exe().exists()
    }
    /// what the boxes start on: what's already chosen, or a shortcut for a first installation
    pub fn chosen(&self) -> Choice {
        let startup = self.user.as_ref().is_some_and(|u| u.read(RUN, "Nexora").is_some());
        Choice { desktop: if self.installed() { self.desk_link().exists() } else { true }, startup }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Choice {
    pub desktop: bool,
    pub startup: bool,
}

fn as_person<T>(who: Option<&Person>, f: impl FnOnce() -> T) -> Option<T> {
    match who {
        Some(p) => p.as_them(f),
        None => Some(f()),
    }
}

/// returns what didn't work but isn't worth stopping for. close: ends a running Nexora with the program it's given
pub fn install(at: &Place, who: Option<&Person>, nexora: &[u8], uninstall: &[u8], c: Choice, close: impl FnOnce(&Path) -> Res<()>) -> Res<Vec<String>> {
    let mut notes = vec![];
    std::fs::create_dir_all(&at.dir).map_err(why("Couldn't make the folder"))?;
    if is_link(&at.dir) {
        return Err(format!("{} leads somewhere else, so it isn't safe to use", at.dir.display()));
    }
    if at.real {
        lock(&at.dir)?;
        if !only_admins(&at.dir) || !only_admins(at.dir.parent().unwrap()) {
            return Err(format!("Other programs could change {}, so it isn't safe to use", at.dir.display()));
        }
    }
    // everything is there and complete before anything old is touched
    let new = at.dir.join("Nexora.new.exe");
    let new_un = at.dir.join("Uninstall.new.exe");
    write(&new, nexora)?;
    write(&new_un, uninstall)?;
    if let Err(e) = close(&new) {
        let _ = std::fs::remove_file(&new);
        let _ = std::fs::remove_file(&new_un);
        return Err(e);
    }
    swap(&new, &at.exe())?;
    swap(&new_un, &at.dir.join(GONE))?;

    let m = &at.machine;
    let un = format!("\"{}\"", at.dir.join(GONE).display());
    m.text(APPS, "DisplayName", "Nexora")?;
    m.text(APPS, "DisplayVersion", version())?;
    m.text(APPS, "Publisher", "Nexora")?;
    m.text(APPS, "DisplayIcon", &at.exe().display().to_string())?;
    m.text(APPS, "InstallLocation", &at.dir.display().to_string())?;
    m.text(APPS, "UninstallString", &un)?;
    m.text(APPS, "QuietUninstallString", &format!("{un} /quiet"))?;
    m.number(APPS, "EstimatedSize", ((nexora.len() + uninstall.len()) / 1024) as u32)?;
    m.number(APPS, "NoModify", 1)?;
    m.number(APPS, "NoRepair", 1)?;

    if let Err(e) = link(&at.menu_link(), &at.exe()) {
        notes.push(e);
    }
    if c.desktop {
        if let Err(e) = link(&at.desk_link(), &at.exe()) {
            notes.push(e);
        }
    } else {
        let _ = std::fs::remove_file(at.desk_link());
    }
    if let Some(u) = &at.user {
        // in their part of the registry, so with their rights. the same entry Nexora's own switch uses
        let r = as_person(who, || {
            if c.startup {
                u.text(RUN, "Nexora", &format!("\"{}\"", at.exe().display()))
            } else {
                u.forget(RUN, "Nexora");
                Ok(())
            }
        });
        if !matches!(r, Some(Ok(()))) {
            notes.push("Starting with Windows couldn't be set. Nexora's settings have it too.".into());
        }
    }
    if at.real {
        let r = who.ok_or("nobody is signed in".into()).and_then(|p| {
            if p.is_admin() { add_task(&p.sid, &at.exe()) } else { Err("this account isn't an administrator".into()) }
        });
        if let Err(e) = r {
            notes.push(format!("The frame rate will still ask for permission ({e})"));
        }
    }
    Ok(notes)
}

pub fn uninstall(at: &Place, who: Option<&Person>, settings: bool, close: impl FnOnce(&Path) -> Res<()>) -> Res<()> {
    close(&at.exe())?;
    if at.real {
        let _ = remove_tasks();
    }
    let _ = std::fs::remove_file(at.menu_link());
    let _ = std::fs::remove_file(at.desk_link());
    let ours = at.dir.display().to_string().to_lowercase();
    if let Some(u) = &at.user {
        let _ = as_person(who, || {
            // it may start another copy of Nexora
            if u.read(RUN, "Nexora").is_some_and(|v| v.to_lowercase().contains(&ours)) {
                u.forget(RUN, "Nexora");
            }
        });
    }
    if settings && let Some(d) = &at.data {
        // with their own rights, so a folder that leads somewhere else can't do harm
        let _ = as_person(who, || {
            for f in ["settings.json", "settings.tmp"] {
                let _ = std::fs::remove_file(d.join(f));
            }
            let _ = std::fs::remove_dir_all(d.join("logs"));
            // only if nothing else is in there
            let _ = std::fs::remove_dir(d);
        });
    }
    let old = at.dir.join("Nexora.old.exe");
    for f in [at.exe(), old, at.dir.join("Nexora.new.exe"), at.dir.join("Uninstall.new.exe"), at.dir.join("Uninstall.old.exe")] {
        // the frame rate helper needs a moment to end
        let end = Instant::now() + Duration::from_secs(5);
        while f.exists() && std::fs::remove_file(&f).is_err() {
            if Instant::now() > end {
                return Err(format!("{} is still in use. Try again in a moment.", f.file_name().unwrap().to_string_lossy()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    at.machine.remove(APPS);
    Ok(())
}

/// a running program can't delete itself, so windows' own command line does it a moment later
pub fn remove_self(at: &Place) {
    use std::os::windows::process::CommandExt;
    let mut b = [0u16; 260];
    let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut b)) } as usize;
    let sys = PathBuf::from(String::from_utf16_lossy(&b[..n]));
    let line = format!(
        "/d /c \"\"{}\" -n 3 127.0.0.1 >nul & del /f /q \"{}\" & rmdir \"{}\"\"",
        sys.join("ping.exe").display(),
        at.dir.join(GONE).display(),
        at.dir.display()
    );
    let _ = std::process::Command::new(sys.join("cmd.exe")).raw_arg(line).current_dir(&sys).creation_flags(CREATE_NO_WINDOW.0).spawn();
}

fn write(f: &Path, data: &[u8]) -> Res<()> {
    let go = || -> std::io::Result<bool> {
        let _ = std::fs::remove_file(f);
        let mut o = std::fs::File::create_new(f)?;
        o.write_all(data)?;
        o.sync_all()?;
        drop(o);
        Ok(std::fs::read(f)? == data)
    };
    match go() {
        Ok(true) => Ok(()),
        Ok(false) => Err("The disk didn't keep what was written to it".into()),
        Err(e) => Err(format!("Couldn't write the files: {e}")),
    }
}

/// puts new where now is. a file that's still running can be renamed, just not deleted
fn swap(new: &Path, now: &Path) -> Res<()> {
    let old = now.with_extension("old.exe");
    if now.exists() {
        let _ = std::fs::remove_file(&old);
        std::fs::rename(now, &old).map_err(why("Couldn't replace the old version"))?;
    }
    if let Err(e) = std::fs::rename(new, now) {
        // back to how it was
        let _ = std::fs::rename(&old, now);
        return Err(format!("Couldn't put the new version in place: {e}"));
    }
    let _ = std::fs::remove_file(&old);
    Ok(())
}

fn link(at: &Path, to: &Path) -> Res<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let go = || -> windows::core::Result<()> {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(to))?;
            l.SetWorkingDirectory(&HSTRING::from(to.parent().unwrap()))?;
            l.SetDescription(w!("Record games, save replays, take screenshots"))?;
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
        };
        go().map_err(why("Couldn't make a shortcut"))
    }
}

// ---- closing a running Nexora

/// (window, process) of every Nexora on this desktop
fn running() -> Vec<(HWND, HANDLE)> {
    unsafe {
        let (mut v, mut w) = (vec![], None);
        while let Ok(next) = FindWindowExW(None, w, w!("NexoraMenu"), None) {
            w = Some(next);
            let mut pid = 0;
            GetWindowThreadProcessId(next, Some(&mut pid));
            if let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                v.push((next, p));
            }
        }
        v
    }
}

/// asks Nexora to quit and waits. it finishes a recording first, and is never killed
pub fn close_running(who: Option<&Person>, exe: &Path) -> Res<()> {
    let all = running();
    if all.is_empty() {
        return Ok(());
    }
    // as the person who runs it. the program is one from Program Files, whichever copy is running
    if who.is_none_or(|p| p.start(exe, "--quit").is_err()) {
        for (w, _) in &all {
            let _ = unsafe { PostMessageW(Some(*w), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
    let end = Instant::now() + Duration::from_secs(120);
    let mut ok = true;
    for (_, p) in all {
        let left = end.saturating_duration_since(Instant::now()).as_millis() as u32;
        ok &= unsafe { WaitForSingleObject(p, left) } == WAIT_OBJECT_0;
        let _ = unsafe { CloseHandle(p) };
    }
    if ok { Ok(()) } else { Err("Nexora is still finishing a recording. Nothing was changed, so try again in a moment.".into()) }
}

/// starts the installed Nexora the way the person would, never as administrator
pub fn start(at: &Place, who: Option<&Person>) -> Res<()> {
    who.ok_or("Start Nexora from the start menu".to_string())?.start(&at.exe(), "")
}

// ---- who may change the folder

/// only administrators and windows can change it, everyone can read and run it
const LOCKED: &str = "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;AC)";

fn is_link(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
}

fn lock(dir: &Path) -> Res<()> {
    lock_as(dir, LOCKED)
}

fn lock_as(dir: &Path, sddl: &str) -> Res<()> {
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), 1, &mut sd, None).map_err(why("Couldn't protect the folder"))?;
        let (mut there, mut acl, mut plain) = (Default::default(), std::ptr::null_mut(), Default::default());
        let r = GetSecurityDescriptorDacl(sd, &mut there, &mut acl, &mut plain).and_then(|_| {
            let what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
            SetNamedSecurityInfoW(&HSTRING::from(dir), SE_FILE_OBJECT, what, None, None, Some(acl), None).ok()
        });
        LocalFree(Some(HLOCAL(sd.0)));
        r.map_err(why("Couldn't protect the folder"))
    }
}

/// true if nobody but administrators and windows owns or can change what's in it
fn only_admins(dir: &Path) -> bool {
    unsafe {
        let (mut owner, mut acl, mut sd) = (PSID::default(), std::ptr::null_mut(), PSECURITY_DESCRIPTOR::default());
        let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        if GetNamedSecurityInfoW(&HSTRING::from(dir), SE_FILE_OBJECT, what, Some(&mut owner), None, Some(&mut acl), None, &mut sd).is_err() {
            return false;
        }
        let r = trusted(owner) && acl_is_safe(acl);
        LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

fn trusted(s: PSID) -> bool {
    // the system, administrators, and windows' own installer
    const ALL: [&str; 3] = ["S-1-5-18", "S-1-5-32-544", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"];
    sid_text(s).is_some_and(|s| ALL.contains(&s.as_str()))
}

unsafe fn acl_is_safe(acl: *const ACL) -> bool {
    unsafe {
        // no list at all means everyone can do everything
        let Some(a) = acl.as_ref() else { return false };
        let change = (FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES | FILE_DELETE_CHILD).0
            | (DELETE | WRITE_DAC | WRITE_OWNER).0
            | (GENERIC_WRITE | GENERIC_ALL).0;
        (0..a.AceCount as u32).all(|i| {
            let mut e = std::ptr::null_mut();
            if GetAce(acl, i, &mut e).is_err() {
                return false;
            }
            let h = &*(e as *const ACE_HEADER);
            match h.AceType {
                1 => true, // takes rights away
                0 => {
                    let e = &*(e as *const ACCESS_ALLOWED_ACE);
                    let who = PSID((&raw const e.SidStart) as *mut _);
                    // "whoever makes a file owns it": only counts for files that can't be made by others anyway
                    let creator = h.AceFlags as u32 & INHERIT_ONLY_ACE.0 != 0 && sid_text(who).is_some_and(|s| s == "S-1-3-0");
                    e.Mask & change == 0 || creator || trusted(who)
                }
                _ => false,
            }
        })
    }
}

// ---- the task that lets the frame rate helper start without a question

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn task_xml(sid: &str, exe: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Nexora</Author>
    <Description>Lets Nexora show the frame rate without asking for permission each time. It only runs while the frame rate is on.</Description>
  </RegistrationInfo>
  <Triggers />
  <Principals>
    <Principal id="Author">
      <UserId>{}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Queue</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
      <Arguments>--frames</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        escape(sid),
        escape(&exe.display().to_string())
    )
}

/// the person may see and run it, but not change it
fn task_rights(sid: &str) -> String {
    format!("D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;{sid})")
}

fn tasks() -> windows::core::Result<ITaskService> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let nil = VARIANT::default();
        s.Connect(&nil, &nil, &nil, &nil)?;
        Ok(s)
    }
}

fn add_task(sid: &str, exe: &Path) -> Res<()> {
    let go = || -> windows::core::Result<()> {
        unsafe {
            let nil = VARIANT::default();
            tasks()?.GetFolder(&BSTR::from("\\"))?.RegisterTask(
                &BSTR::from(format!("{TASK}{sid}")),
                &BSTR::from(task_xml(sid, exe)),
                TASK_CREATE_OR_UPDATE.0,
                &nil,
                &nil,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &VARIANT::from(BSTR::from(task_rights(sid))),
            )?;
            Ok(())
        }
    };
    go().map_err(|e| e.message())
}

/// everyone's, not only the one of who is uninstalling
fn remove_tasks() -> windows::core::Result<()> {
    unsafe {
        let f = tasks()?.GetFolder(&BSTR::from("\\"))?;
        let all = f.GetTasks(TASK_ENUM_HIDDEN.0)?;
        let names: Vec<BSTR> = (1..=all.Count()?).filter_map(|i| all.get_Item(&VARIANT::from(i)).ok()?.Name().ok()).collect();
        for n in names.iter().filter(|n| n.to_string().starts_with(TASK)) {
            f.DeleteTask(n, 0)?;
        }
        Ok(())
    }
}

/// call first in every program here
pub fn careful() {
    unsafe {
        use windows::Win32::System::LibraryLoader::*;
        // the folder this was downloaded to is no place to load from
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        let _ = SetDllDirectoryW(w!(""));
    }
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() }.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Test(Place);
    impl Test {
        fn new(n: &str) -> Self {
            let d = std::env::temp_dir().join(format!("nexora-setup-{n}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            let key = |k: &str| Hive(HKEY_CURRENT_USER, format!(r"Software\NexoraSetupTest-{n}-{}\{k}\", std::process::id()));
            for s in ["menu", "desk", "data/logs"] {
                std::fs::create_dir_all(d.join(s)).unwrap();
            }
            Self(Place {
                dir: d.join("Program Files").join("Nexora"), start_menu: d.join("menu"), desktop: d.join("desk"), machine: key("machine"),
                user: Some(key("user")), data: Some(d.join("data")), real: false,
            })
        }
    }
    impl Drop for Test {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.dir.parent().unwrap().parent().unwrap());
            let root = self.0.machine.1.strip_suffix("machine\\").unwrap().trim_end_matches('\\').to_string();
            assert!(root.contains("NexoraSetupTest"));
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(root)) };
        }
    }
    const YES: Choice = Choice { desktop: true, startup: true };

    #[test]
    fn install_update_and_uninstall() {
        let t = Test::new("all");
        let p = &t.0;
        assert_eq!(p.chosen(), Choice { desktop: true, startup: false });
        let notes = install(p, None, b"version one", b"un", YES, |new| {
            assert!(new.exists() && !p.installed(), "closed only once the new one is ready");
            Ok(())
        })
        .unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(std::fs::read(p.exe()).unwrap(), b"version one");
        assert!(p.menu_link().exists() && p.desk_link().exists());
        assert_eq!(p.machine.read(APPS, "DisplayVersion").unwrap(), version());
        assert_eq!(p.machine.read(APPS, "UninstallString").unwrap(), format!("\"{}\"", p.dir.join(GONE).display()));
        assert_eq!(p.user.as_ref().unwrap().read(RUN, "Nexora").unwrap(), format!("\"{}\"", p.exe().display()));
        assert_eq!(p.chosen(), YES);

        install(p, None, b"version two", b"un", Choice { desktop: false, startup: false }, |_| Ok(())).unwrap();
        assert_eq!(std::fs::read(p.exe()).unwrap(), b"version two");
        assert_eq!(p.chosen(), Choice { desktop: false, startup: false });
        assert_eq!(std::fs::read_dir(&p.dir).unwrap().count(), 2, "nothing left over");

        let data = p.data.clone().unwrap();
        for f in ["settings.json", "logs/nexora.log", "something else.txt"] {
            std::fs::write(data.join(f), "x").unwrap();
        }
        p.user.as_ref().unwrap().text(RUN, "Nexora", r#""D:\another\Nexora.exe""#).unwrap();
        uninstall(p, None, false, |_| Ok(())).unwrap();
        assert!(!p.exe().exists() && !p.menu_link().exists() && data.join("settings.json").exists());
        assert!(p.machine.read(APPS, "DisplayName").is_none());
        assert!(p.user.as_ref().unwrap().read(RUN, "Nexora").is_some(), "another copy's");
        uninstall(p, None, true, |_| Ok(())).unwrap();
        assert!(!data.join("settings.json").exists() && !data.join("logs").exists() && data.join("something else.txt").exists());

        remove_self(p);
        let end = Instant::now() + Duration::from_secs(15);
        while p.dir.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(!p.dir.exists(), "the folder goes too");
    }
    #[test]
    fn still_recording_changes_nothing() {
        let t = Test::new("busy");
        let p = &t.0;
        install(p, None, b"one", b"un", YES, |_| Ok(())).unwrap();
        assert!(install(p, None, b"two", b"un", YES, |_| Err("busy".into())).is_err());
        assert!(uninstall(p, None, true, |_| Err("busy".into())).is_err());
        assert_eq!(std::fs::read(p.exe()).unwrap(), b"one");
        assert_eq!(std::fs::read_dir(&p.dir).unwrap().count(), 2);
    }
    #[test]
    fn replaces_a_program_that_is_running() {
        let t = Test::new("inuse");
        let p = &t.0;
        let ping = std::fs::read(r"C:\Windows\System32\PING.EXE").unwrap();
        install(p, None, &ping, b"un", YES, |_| Ok(())).unwrap();
        let mut c = std::process::Command::new(p.exe()).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        install(p, None, b"new", b"un", YES, |_| Ok(())).unwrap();
        assert_eq!(std::fs::read(p.exe()).unwrap(), b"new");
        let _ = c.kill();
        let _ = c.wait();
    }
    #[test]
    fn knows_a_safe_folder() {
        assert!(only_admins(&known(&FOLDERID_ProgramFiles, None).unwrap()));
        assert!(!only_admins(&std::env::temp_dir()));
        let t = Test::new("lock");
        std::fs::create_dir_all(&t.0.dir).unwrap();
        let safe = |s: &str| unsafe {
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(s), 1, &mut sd, None).unwrap();
            let (mut a, mut acl, mut b) = (Default::default(), std::ptr::null_mut(), Default::default());
            GetSecurityDescriptorDacl(sd, &mut a, &mut acl, &mut b).unwrap();
            acl_is_safe(acl)
        };
        assert!(safe(LOCKED));
        assert!(!safe("D:(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)"), "users can change it");
        assert!(!safe("D:(A;;0x40000;;;BU)"), "users can change who can");
        assert!(!safe("D:NO_ACCESS_CONTROL"));
        // really applied. the folder is this user's, so it can still be cleaned up
        lock(&t.0.dir).unwrap();
        assert!(std::fs::write(t.0.dir.join("x"), "x").is_err(), "a normal program can't write there");
        lock_as(&t.0.dir, "D:AI(A;OICI;FA;;;WD)").unwrap();
    }
    #[test]
    fn task_is_understood_by_windows_and_only_runs_nexora() {
        let me = Person::of(std::process::id()).unwrap();
        let exe = Path::new(r"C:\Program Files\Nexora & Co\Nexora.exe");
        unsafe {
            // only read, never registered
            let d = tasks().unwrap().NewTask(0).unwrap();
            d.SetXmlText(&BSTR::from(task_xml(&me.sid, exe))).unwrap();
            let a = d.Actions().unwrap();
            let (mut n, mut path, mut args, mut user) = (0, BSTR::default(), BSTR::default(), BSTR::default());
            a.Count(&mut n).unwrap();
            let e: IExecAction = a.get_Item(1).unwrap().cast().unwrap();
            e.Path(&mut path).unwrap();
            e.Arguments(&mut args).unwrap();
            let p = d.Principal().unwrap();
            p.UserId(&mut user).unwrap();
            let mut level = Default::default();
            p.RunLevel(&mut level).unwrap();
            assert_eq!((n, path.to_string().as_str(), args.to_string().as_str()), (1, exe.to_str().unwrap(), "--frames"));
            assert_eq!(level, TASK_RUNLEVEL_HIGHEST);
            assert!(!user.is_empty());
            let mut t = 0;
            d.Triggers().unwrap().Count(&mut t).unwrap();
            assert_eq!(t, 0, "never by itself");
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(task_rights(&me.sid)), 1, &mut sd, None).unwrap();
        }
    }
    #[test]
    fn acting_as_someone_and_back() {
        let me = Person::of(std::process::id()).unwrap();
        assert_eq!(me.as_them(|| 5), Some(5));
        assert!(known(&FOLDERID_RoamingAppData, Some(me.token)).unwrap().is_dir());
    }
}
