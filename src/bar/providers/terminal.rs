//! Windows Terminal profiles from the settings.json of the Store, Preview and unpackaged
//! installs. Files are read on a worker and cached by modified time.
//!
//! Launching: each package has its own `wt.exe` execution alias under
//! `%LOCALAPPDATA%\Microsoft\WindowsApps\<package family>\`, used when present so a Preview
//! profile opens in Preview; otherwise plain `wt.exe` from PATH. Enter runs `wt -p <profile>`
//! (the user's "new instance" setting decides the window); "Open in new tab" runs
//! `wt -w 0 nt -p <profile>`. Profiles are passed by GUID when they have one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index;

const ID: &str = "terminal";
const KEY: &str = "profiles";
/// Unscoped queries only show profiles that match this well.
const STRONG: i32 = 5_000;
const STABLE: &str = "Microsoft.WindowsTerminal_8wekyb3d8bbwe";
const PREVIEW: &str = "Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe";

#[derive(Clone, Debug, PartialEq)]
struct Profile {
    name: String,
    guid: Option<String>,
}

/// settings.json path → (modified, profiles).
type Cache = HashMap<PathBuf, (SystemTime, Vec<Profile>)>;
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

#[derive(Default)]
pub struct Terminal;

impl Provider for Terminal {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Terminal profiles"
    }

    fn icon(&self) -> &'static str {
        "terminal"
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let Some(items) = ready(cx) else { return };
        let strong = if q.scope == Some(ID) { 0 } else { STRONG };
        let mut hits: Vec<Item> = items.iter().filter_map(|it| index::score(&q.text, &it.title).filter(|s| *s >= strong).map(|s| it.clone().score(s))).collect();
        hits.sort_by_key(|i| std::cmp::Reverse(i.score));
        out.extend(hits.into_iter().take(limit));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope != Some(ID) {
            return;
        }
        if let Some(items) = ready(cx) {
            let n = items.len() as i32;
            out.extend(items.iter().take(limit).enumerate().map(|(i, it)| it.clone().score(n - i as i32)));
        }
    }

    fn warm(&mut self) {
        super::spawn(ID, KEY.into(), 0, load);
    }
}

/// The worker's profiles, or None (and a new load) when it has not finished.
fn ready<'a>(cx: &'a Cx) -> Option<&'a [Item]> {
    let r = cx.ready(ID, KEY);
    if r.is_none() {
        super::spawn(ID, KEY.into(), 0, load);
    }
    r
}

/// Runs on a worker: profiles of every install, from the cache when a file is unchanged.
fn load() -> Vec<Item> {
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else { return Vec::new() };
    let installs = [
        (local.join("Packages").join(STABLE).join(r"LocalState\settings.json"), Some(STABLE), "Terminal profile"),
        (local.join("Packages").join(PREVIEW).join(r"LocalState\settings.json"), Some(PREVIEW), "Terminal Preview profile"),
        (local.join(r"Microsoft\Windows Terminal\settings.json"), None, "Terminal profile"),
    ];
    let mut out = Vec::new();
    for (file, package, subtitle) in installs {
        let profiles = cached(&file);
        if profiles.is_empty() {
            continue;
        }
        let exe = package.map(|p| local.join(r"Microsoft\WindowsApps").join(p).join("wt.exe")).filter(|p| p.is_file());
        let exe = exe.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "wt.exe".into());
        let tag = package.map_or("wt", |p| if p == PREVIEW { "preview" } else { "stable" });
        out.extend(profiles.iter().filter_map(|p| item(p, &exe, tag, subtitle)));
    }
    out
}

fn cached(file: &Path) -> Vec<Profile> {
    let Some(modified) = std::fs::metadata(file).and_then(|m| m.modified()).ok() else { return Vec::new() };
    let Ok(mut guard) = CACHE.lock() else { return Vec::new() };
    let cache = guard.get_or_insert_with(HashMap::new);
    if let Some((t, v)) = cache.get(file) {
        if *t == modified {
            return v.clone();
        }
    }
    let small = std::fs::metadata(file).is_ok_and(|m| m.len() <= 4 * 1024 * 1024);
    let v = if small { std::fs::read_to_string(file).map(|s| parse_profiles(&s)).unwrap_or_default() } else { Vec::new() };
    cache.insert(file.to_path_buf(), (modified, v.clone()));
    v
}

fn item(p: &Profile, exe: &str, tag: &str, subtitle: &str) -> Option<Item> {
    let arg = profile_arg(p)?;
    Some(
        Item::new(format!("terminal:{tag}:{}", p.guid.as_deref().unwrap_or(&p.name)), p.name.clone(), subtitle, Icon::sym("terminal"), Action::run(exe, &format!("-p {arg}")))
            .learn()
            .more("Run as administrator", Some("Ctrl+Enter"), Action::Run { exe: exe.to_string(), args: format!("-p {arg}"), admin: true })
            .more("Open in new tab", None, Action::run(exe, &format!("-w 0 nt -p {arg}")))
            .detail("Profile", p.name.clone())
            .detail("Opens with", exe),
    )
}

/// The `-p` value: the GUID when it is well formed, else the quoted name with `;` (wt's
/// command separator) escaped. None for names that cannot be quoted safely.
fn profile_arg(p: &Profile) -> Option<String> {
    if let Some(g) = p.guid.as_deref().filter(|g| is_guid(g)) {
        return Some(g.to_string());
    }
    if p.name.is_empty() || p.name.chars().any(|c| c == '"' || c == '\\' || c.is_control()) {
        return None;
    }
    Some(format!("\"{}\"", p.name.replace(';', "\\;")))
}

/// "{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}" with hex digits.
fn is_guid(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else { return false };
    let groups: Vec<&str> = inner.split('-').collect();
    groups.len() == 5 && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Visible profiles of a settings.json: `profiles.list`, or `profiles` as an array.
fn parse_profiles(text: &str) -> Vec<Profile> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(text)) else { return Vec::new() };
    let list = match &v["profiles"] {
        serde_json::Value::Array(a) => a,
        p => match &p["list"] {
            serde_json::Value::Array(a) => a,
            _ => return Vec::new(),
        },
    };
    list.iter()
        .filter(|p| p["hidden"].as_bool() != Some(true))
        .filter_map(|p| {
            let name = p["name"].as_str()?.trim();
            (!name.is_empty()).then(|| Profile { name: name.to_string(), guid: p["guid"].as_str().map(str::to_string) })
        })
        .collect()
}

/// JSON with comments (`//`, `/* */`) and trailing commas → plain JSON. Strings (and their
/// escapes) are copied untouched.
fn strip_jsonc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    if c == '\\' {
                        if let Some(e) = chars.next() {
                            out.push(e);
                        }
                    } else if c == '"' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
                out.push(' ');
            }
            _ => out.push(c),
        }
    }
    drop_trailing_commas(&out)
}

/// Removes a `,` that only whitespace separates from the next `}` or `]` (outside strings).
fn drop_trailing_commas(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut in_str = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(e) = chars.get(i + 1) {
                    out.push(*e);
                    i += 1;
                }
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if c == ',' && matches!(chars[i + 1..].iter().find(|c| !c.is_whitespace()), Some('}' | ']')) {
            // Dropped.
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_comments_and_trailing_commas() {
        let src = "{\n // line\n \"a\": 1, /* block\n */ \"b\": [1, 2,],\n}";
        let v: serde_json::Value = serde_json::from_str(&strip_jsonc(src)).expect("valid json");
        assert_eq!(v["a"], 1);
        assert_eq!(v["b"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn keeps_strings_intact() {
        let src = r#"{"u": "http://x//y", "c": "/* no */", "q": "say \"hi\", ok,]", "e": "a\\"}"#;
        assert_eq!(strip_jsonc(src), src);
        let v: serde_json::Value = serde_json::from_str(&strip_jsonc(src)).expect("valid json");
        assert_eq!(v["u"], "http://x//y");
        assert_eq!(v["e"], "a\\");
    }

    #[test]
    fn parses_profile_list_and_array() {
        let list = r#"{ "profiles": { "defaults": {}, "list": [
            { "name": "PowerShell", "guid": "{574e775e-4f2a-5b96-ac1e-a2962a402336}" },
            { "name": "Hidden", "hidden": true },
            { "name": "  " },
            { "name": "Ubuntu", }, // WSL
        ] } }"#;
        let got = parse_profiles(list);
        assert_eq!(got.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["PowerShell", "Ubuntu"]);
        let arr = r#"{ "profiles": [ { "name": "cmd" } ] }"#;
        assert_eq!(parse_profiles(arr), [Profile { name: "cmd".into(), guid: None }]);
        assert!(parse_profiles("not json").is_empty());
    }

    #[test]
    fn profile_args_are_safe() {
        let g = Profile { name: "x".into(), guid: Some("{574e775e-4f2a-5b96-ac1e-a2962a402336}".into()) };
        assert_eq!(profile_arg(&g).as_deref(), Some("{574e775e-4f2a-5b96-ac1e-a2962a402336}"));
        let bad_guid = Profile { name: "My; shell".into(), guid: Some("{nope}".into()) };
        assert_eq!(profile_arg(&bad_guid).as_deref(), Some("\"My\\; shell\""));
        assert_eq!(profile_arg(&Profile { name: "a\"b".into(), guid: None }), None);
        assert_eq!(profile_arg(&Profile { name: "a\\".into(), guid: None }), None);
        assert!(!is_guid("574e775e-4f2a-5b96-ac1e-a2962a402336"));
    }

    #[test]
    fn items_run_wt_with_the_profile() {
        let p = Profile { name: "Ubuntu".into(), guid: None };
        let it = item(&p, "wt.exe", "stable", "Terminal profile").expect("item");
        assert_eq!(it.action, Action::run("wt.exe", "-p \"Ubuntu\""));
        assert_eq!(it.more[1].action, Action::run("wt.exe", "-w 0 nt -p \"Ubuntu\""));
    }

    /// Reads this machine's Terminal settings; prints only a count.
    #[test]
    #[ignore]
    fn live_profiles() {
        println!("profiles: {}", load().len());
    }
}
