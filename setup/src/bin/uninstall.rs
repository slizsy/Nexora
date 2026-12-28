#![windows_subsystem = "windows"]
//! Uninstall.exe [/quiet]. Quiet keeps the settings.
use setup::*;
#[path = "../ui.rs"]
mod ui;

fn go(settings: bool) -> Result<String, String> {
    if !is_admin() {
        return Err("This needs an administrator. Start it again and allow it.".into());
    }
    let who = Person::at_the_desktop();
    let at = Place::real(who.as_ref())?;
    uninstall(&at, who.as_ref(), settings, |exe| close_running(who.as_ref(), exe))?;
    Ok("Your videos and screenshots are still where they were.".into())
}

fn main() {
    careful();
    let ok = if std::env::args().any(|a| a.eq_ignore_ascii_case("/quiet")) {
        go(false).is_ok()
    } else {
        let text = "Your videos and screenshots stay. A recording that's still running is finished first.".into();
        let mut w = ui::Window::new("Remove Nexora".into(), text, "Remove", Box::new(|a, _| go(a)));
        w.boxes[0] = Some(("Also remove my settings and logs".into(), false));
        (w.busy, w.done) = ("One moment...", "Nexora is gone");
        w.run()
    };
    if ok && let Ok(at) = Place::real(None) {
        remove_self(&at);
    }
    std::process::exit(!ok as i32);
}
