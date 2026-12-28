#![windows_subsystem = "windows"]
//! NexoraSetup.exe [/quiet]. Leaves 0 when it worked and 1 when not.
use setup::*;
#[path = "../ui.rs"]
mod ui;

static NEXORA: &[u8] = include_bytes!(env!("NEXORA_EXE", "build with setup/make.ps1"));
static UNINSTALL: &[u8] = include_bytes!(env!("UNINSTALL_EXE", "build with setup/make.ps1"));

fn go(c: Choice) -> Result<String, String> {
    if !is_admin() {
        return Err("This needs an administrator. Start it again and allow it.".into());
    }
    let who = Person::at_the_desktop();
    let at = Place::real(who.as_ref())?;
    let mut notes = install(&at, who.as_ref(), NEXORA, UNINSTALL, c, |exe| close_running(who.as_ref(), exe))?;
    if let Err(e) = start(&at, who.as_ref()) {
        notes.push(e);
    }
    if notes.is_empty() {
        notes.push("It's running now, next to the clock. The frame rate won't ask for permission anymore.".into());
    }
    Ok(notes.join("\n"))
}

fn main() {
    careful();
    let who = Person::at_the_desktop();
    let at = match Place::real(who.as_ref()) {
        Ok(p) => p,
        Err(e) => return ui::error(&e),
    };
    let (update, mut c) = (at.installed(), at.chosen());
    if std::env::args().any(|a| a.eq_ignore_ascii_case("/quiet")) {
        // without a question, nothing is put on the desktop that wasn't there
        c.desktop &= update;
        std::process::exit(go(c).is_err() as i32);
    }
    let text = format!(
        "{}Allowing this once means Windows won't ask again when the frame rate is turned on.",
        if update { "A running Nexora is closed first, and finishes its recording. " } else { "" }
    );
    let title = format!("{} Nexora {}", if update { "Update to" } else { "Install" }, version());
    let mut w = ui::Window::new(title, text, if update { "Update" } else { "Install" }, Box::new(|a, b| go(Choice { desktop: a, startup: b })));
    w.boxes = [Some(("Shortcut on the desktop".into(), c.desktop)), Some(("Start with Windows".into(), c.startup))];
    (w.busy, w.done) = ("One moment...", "Nexora is installed");
    w.run();
}
