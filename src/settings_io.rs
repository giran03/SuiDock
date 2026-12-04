//! Settings export and import (the whole config.json, sanitized on the way in). Run from
//! `app::defer`: the file dialogs pump messages.

use windows::core::{w, PWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;

use crate::app;
use crate::config::Config;

const FILTER: [COMDLG_FILTERSPEC; 1] = [COMDLG_FILTERSPEC { pszName: w!("SuiDock settings"), pszSpec: w!("*.json") }];

fn pick(save: bool) -> Option<std::path::PathBuf> {
    unsafe {
        let owner = crate::events::target();
        let dlg: IFileDialog = if save {
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?
        } else {
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?
        };
        let _ = dlg.SetFileTypes(&FILTER);
        let _ = dlg.SetDefaultExtension(w!("json"));
        if save {
            let _ = dlg.SetFileName(w!("suidock-settings.json"));
        }
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(std::path::PathBuf::from)
    }
}

fn warn(text: &str) {
    crate::widgets::ui::alert_dialog("SuiDock", text, "warning");
}

pub fn export() {
    let Some(cfg) = app::with(|a| a.cfg.clone()) else { return };
    let Some(path) = pick(true) else { return };
    match serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string()).and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string())) {
        Ok(()) => crate::log(&format!("settings exported to {}", path.display())),
        Err(e) => warn(&format!("Could not export settings: {e}")),
    }
}

/// Parses an exported file; unknown or invalid values fall back to defaults.
pub fn parse(bytes: &[u8]) -> Result<Config, String> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("file is larger than 4 MB".into());
    }
    serde_json::from_slice::<Config>(bytes).map(Config::sanitized).map_err(|e| e.to_string())
}

/// Takes on imported settings. Whether played audio is captured, and which AI accounts are
/// connected, stay as the user chose them here: that consent does not travel in a file.
fn replace(current: &mut Config, new: Config) {
    let reaction = current.pulse.reaction;
    let mine = crate::limits::Opts::of(current);
    let media = crate::widgets::Kind::NowPlaying.id();
    let was = current.opt::<crate::widgets::media::Opts>(media);
    // A consent left behind a visualizer that is off must not come back with a file.
    let listens = was.viz_real && was.visualizer != crate::widgets::media::opts::Visualizer::Off;
    *current = new;
    current.pulse.reaction = reaction;
    // The widget's look does travel.
    let theirs = crate::limits::Opts::of(current);
    let kept = crate::limits::Opts { style: theirs.style, still: theirs.still, vertical: theirs.vertical, letters: theirs.letters, pools: theirs.pools, hidden: theirs.hidden, ..mine };
    let theirs = current.opt::<crate::widgets::media::Opts>(media);
    if theirs.viz_real != listens {
        current.set_opt(media, &crate::widgets::media::Opts { viz_real: listens, ..theirs });
    }
    let id = crate::widgets::Kind::AiLimits.id();
    if kept == crate::limits::Opts::default() {
        current.widgets.remove(id);
    } else {
        current.set_opt(id, &kept);
    }
}

pub fn import() {
    let Some(path) = pick(false) else { return };
    let parsed = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| parse(&b));
    match parsed {
        Ok(new) => app::update_config(move |c| replace(c, new)),
        Err(e) => warn(&format!("Could not import settings: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_imported_file_cannot_turn_audio_capture_on() {
        use crate::pulse_config::Reaction;
        let file = parse(br#"{"effects":{"music_pulse":true},"pulse":{"reaction":"spectrum","monitors":"primary"}}"#).unwrap();
        let mut current = Config::default();
        replace(&mut current, file.clone());
        assert!(current.effects.music_pulse && !current.pulse.reaction.captures());
        assert_eq!(current.pulse.monitors, crate::pulse_config::Monitors::Primary);
        current.pulse.reaction = Reaction::Bass;
        replace(&mut current, file);
        assert_eq!(current.pulse.reaction, Reaction::Bass);
    }

    #[test]
    fn an_imported_file_cannot_connect_or_disconnect_ai_accounts() {
        use crate::limits::Opts;
        let file = parse(br#"{"widgets":{"limits":{"claude":true,"codex":true}}}"#).unwrap();
        let mut current = Config::default();
        replace(&mut current, file);
        assert_eq!(Opts::of(&current), Opts::default());
        current.set_opt("limits", &Opts { codex: true, ..Default::default() });
        replace(&mut current, Config::default());
        assert_eq!(Opts::of(&current), Opts { codex: true, ..Default::default() });
        replace(&mut current, parse(br#"{"widgets":{"limits":{"claude":true,"style":"Orbit"}}}"#).unwrap());
        let style = crate::widgets::limits_styles::Style::Orbit;
        assert_eq!(Opts::of(&current), Opts { codex: true, style, ..Default::default() });
    }

    #[test]
    fn an_imported_file_cannot_make_the_visualizer_listen() {
        use crate::widgets::media::Opts;
        let id = crate::widgets::Kind::NowPlaying.id();
        let file = parse(format!(r#"{{"widgets":{{"{id}":{{"viz_real":true,"visualizer":"bars"}}}}}}"#).as_bytes()).unwrap();
        let mut current = Config::default();
        replace(&mut current, file);
        let o: Opts = current.opt(id);
        assert!(!o.viz_real && o.visualizer == crate::widgets::media::opts::Visualizer::Bars);
        current.set_opt(id, &Opts { viz_real: true, ..o });
        replace(&mut current, Config::default());
        assert!(current.opt::<Opts>(id).viz_real);
        current.set_opt(id, &Opts { viz_real: true, ..Default::default() });
        replace(&mut current, parse(format!(r#"{{"widgets":{{"{id}":{{"visualizer":"bars"}}}}}}"#).as_bytes()).unwrap());
        assert!(!current.opt::<Opts>(id).viz_real);
    }

    #[test]
    fn import_sanitizes() {
        let c = parse(br#"{"left":["start","nope","start"],"pomodoro":{"focus_min":0},"widgets":{"zzz":1,"cpu":{"a":1}}}"#).unwrap();
        assert_eq!(c.left, vec!["start".to_string()]);
        assert_eq!(c.pomodoro.focus_min, 1);
        assert!(c.widgets.contains_key("cpu") && !c.widgets.contains_key("zzz"));
        assert!(parse(b"not json").is_err());
    }
}
