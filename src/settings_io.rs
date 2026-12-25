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

/// Parses an exported file; unknown or invalid values fall back to defaults. A file without
/// a single SuiDock setting is refused: it would only reset everything.
/// The count is of settings that could not be read.
pub fn parse(bytes: &[u8]) -> Result<(Config, usize), String> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("file is larger than 4 MB".into());
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| "this is not a settings file".to_string())?;
    let known = serde_json::to_value(Config::default()).map_err(|e| e.to_string())?;
    let ours = value.as_object().map_or(0, |m| m.keys().filter(|k| *k != "version" && known.get(k).is_some()).count());
    if ours == 0 {
        return Err("this file has no SuiDock settings".into());
    }
    match crate::config::salvage(value) {
        Some((cfg, lost)) if lost < ours => Ok((cfg.sanitized(), lost)),
        _ => Err("the settings in it are not readable".into()),
    }
}

const MEDIA: crate::widgets::Kind = crate::widgets::Kind::NowPlaying;
const CLIPS: crate::widgets::Kind = crate::widgets::Kind::Clipboard;

fn listens(cfg: &Config) -> bool {
    let o = cfg.opt::<crate::widgets::media::Opts>(MEDIA.id());
    o.viz_real && o.visualizer != crate::widgets::media::opts::Visualizer::Off
}

/// Where `consents` has "Save text history".
pub const SAVED_CLIPS: usize = 6;

/// What the user allowed: AI accounts, connecting them by itself, capturing played audio
/// (Pulse, visualizer) and keeping copied text on disk.
pub fn consents(cfg: &Config) -> [bool; 7] {
    let ai = crate::limits::Opts::of(cfg);
    let saved = cfg.opt::<crate::widgets::clips::ClipsCfg>(CLIPS.id()).persist;
    [ai.claude, ai.codex, ai.antigravity, ai.auto, cfg.pulse.reaction.captures(), listens(cfg), saved]
}

/// Goes back to `old`, except that what is not allowed now stays that way.
fn go_back(current: &mut Config, old: Config) {
    let now = std::mem::replace(current, old);
    let [claude, codex, antigravity, auto, captures, listening, saved] = consents(&now);
    let was = crate::limits::Opts::of(current);
    let skipped = crate::limits::Opts::of(&now).skipped;
    let ai = crate::limits::Opts {
        claude: was.claude && claude,
        codex: was.codex && codex,
        antigravity: was.antigravity && antigravity,
        auto: was.auto && auto,
        skipped: std::array::from_fn(|i| was.skipped[i] || skipped[i]),
        ..was
    };
    if ai != was {
        current.set_opt(crate::widgets::Kind::AiLimits.id(), &ai);
    }
    if !captures {
        current.pulse.reaction = now.pulse.reaction;
    }
    let media = current.opt::<crate::widgets::media::Opts>(MEDIA.id());
    if media.viz_real && !listening {
        current.set_opt(MEDIA.id(), &crate::widgets::media::Opts { viz_real: false, ..media });
    }
    let clips = current.opt::<crate::widgets::clips::ClipsCfg>(CLIPS.id());
    if clips.persist && !saved {
        current.set_opt(CLIPS.id(), &crate::widgets::clips::ClipsCfg { persist: false, ..clips });
    }
}

/// Takes on imported settings. Whether played audio is captured, which AI accounts are
/// connected, and whether copied text is kept on disk stay as the user chose them here: that
/// consent does not travel in a file.
fn replace(current: &mut Config, new: Config) {
    let reaction = current.pulse.reaction;
    let mine = crate::limits::Opts::of(current);
    // A consent left behind a visualizer that is off must not come back with a file.
    let listens = listens(current);
    let saved = current.opt::<crate::widgets::clips::ClipsCfg>(CLIPS.id()).persist;
    *current = new;
    current.pulse.reaction = reaction;
    // The widget's look does travel.
    let theirs = crate::limits::Opts::of(current);
    let kept = crate::limits::Opts { style: theirs.style, still: theirs.still, vertical: theirs.vertical, letters: theirs.letters, pools: theirs.pools, hidden: theirs.hidden, ..mine };
    let theirs = current.opt::<crate::widgets::media::Opts>(MEDIA.id());
    if theirs.viz_real != listens {
        current.set_opt(MEDIA.id(), &crate::widgets::media::Opts { viz_real: listens, ..theirs });
    }
    let theirs = current.opt::<crate::widgets::clips::ClipsCfg>(CLIPS.id());
    if theirs.persist != saved {
        current.set_opt(CLIPS.id(), &crate::widgets::clips::ClipsCfg { persist: saved, ..theirs });
    }
    let id = crate::widgets::Kind::AiLimits.id();
    if kept == crate::limits::Opts::default() {
        current.widgets.remove(id);
    } else {
        current.set_opt(id, &kept);
    }
}

/// Runs a change that replaces the settings, keeping the present ones for `undo`. Without
/// that copy it does not run. Plain defaults do not take the place of an earlier copy, unless
/// `swap`: a second reset would leave nothing to go back to.
fn change_all(swap: bool, change: impl FnOnce(&mut Config) + 'static) {
    let Some(kept) = app::with(|a| (!swap && crate::config::has_before_change() && is_default(&a.cfg)) || crate::config::keep_before_change(&a.cfg)) else {
        return;
    };
    if kept {
        app::update_config(change);
    } else {
        warn("Nothing was changed: a copy of your present settings could not be saved first.");
    }
}

fn is_default(cfg: &Config) -> bool {
    let value = |c: &Config| serde_json::to_value(c).ok();
    value(cfg) == value(&Config::default().sanitized())
}

/// Back to the defaults. Run from `app::defer`.
pub fn reset() {
    crate::limits::login::cancel();
    change_all(false, |c| *c = Config::default());
}

/// Goes back to the settings from before the last import or reset. The present ones take
/// their place, so doing it again returns to them. Neither way switches a consent on. Run from `app::defer`.
pub fn undo() {
    match crate::config::before_change() {
        Some(old) => change_all(true, move |c| go_back(c, old)),
        None => warn("The earlier settings could not be read."),
    }
}

pub fn import() {
    let Some(path) = pick(false) else { return };
    let parsed = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| parse(&b));
    match parsed {
        Ok((new, lost)) => {
            change_all(false, move |c| replace(c, new));
            if lost > 0 {
                warn("Some settings in this file could not be read. They are at their defaults.");
            }
        }
        Err(e) => warn(&format!("Could not import settings: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Result<Config, String> {
        super::parse(bytes).map(|(cfg, _)| cfg)
    }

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

    #[test]
    fn a_file_that_is_not_ours_is_refused_and_a_bad_value_costs_only_itself() {
        for other in [&br#"{"name":"x","version":"1.0","dependencies":{}}"#[..], b"{}", b"[1]", b"3", br#"{"minimal":"x"}"#] {
            assert!(parse(other).is_err());
        }
        let c = parse(br#"{"minimal":true,"timer_minutes":"soon"}"#).unwrap();
        assert!(c.minimal);
        assert_eq!(c.timer_minutes, Config::default().timer_minutes);
    }

    #[test]
    fn an_imported_file_cannot_save_copied_text() {
        let mut current = Config::default();
        replace(&mut current, parse(br#"{"widgets":{"clipboard":{"persist":true,"max_items":70}}}"#).unwrap());
        let o: crate::widgets::clips::ClipsCfg = current.opt(CLIPS.id());
        assert!(!o.persist && o.max_items == 70);
    }

    #[test]
    fn going_back_keeps_what_was_withdrawn_since() {
        use crate::limits::Opts;
        use crate::pulse_config::Reaction;
        let mut old = Config { minimal: true, ..Config::default() };
        old.set_opt("limits", &Opts { claude: true, codex: true, auto: true, ..Default::default() });
        old.set_opt(CLIPS.id(), &crate::widgets::clips::ClipsCfg { persist: true, ..Default::default() });
        old.set_opt(MEDIA.id(), &crate::widgets::media::Opts { viz_real: true, visualizer: crate::widgets::media::opts::Visualizer::Bars, ..Default::default() });
        old.pulse.reaction = Reaction::Bass;
        assert_eq!(consents(&old), [true, true, false, true, true, true, true]);

        let mut same = old.clone();
        go_back(&mut same, old.clone());
        assert_eq!(consents(&same), consents(&old));

        let mut now = old.clone();
        now.minimal = false;
        now.set_opt("limits", &Opts { codex: true, auto: true, skipped: [true, false, false], ..Default::default() });
        now.set_opt(CLIPS.id(), &crate::widgets::clips::ClipsCfg::default());
        now.set_opt(MEDIA.id(), &crate::widgets::media::Opts::default());
        now.pulse.reaction = Reaction::Loudness;
        go_back(&mut now, old);
        assert!(now.minimal);
        assert_eq!(consents(&now), [false, true, false, true, false, false, false]);
        assert!(Opts::of(&now).skipped[0]);
    }

    #[test]
    fn defaults_are_told_from_changed_settings() {
        assert!(is_default(&Config::default().sanitized()));
        assert!(!is_default(&Config { minimal: true, ..Config::default() }.sanitized()));
    }
}
