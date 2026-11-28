//! App index for the Command Bar: every app the Start menu knows (the `shell:AppsFolder`
//! virtual folder lists desktop shortcuts and Store apps alike). Built on a worker when the
//! bar first opens, then reused; fuzzy matching is pure and tested.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::core::{Interface, PWSTR};
use windows::Win32::Storage::EnhancedStorage::PKEY_Link_TargetParsingPath;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::*;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    /// `shell:AppsFolder\<parsing name>` for apps, an `ms-settings:` URI for settings.
    pub target: String,
    /// The program file behind a desktop app; None for Store apps.
    pub path: Option<String>,
    /// File name of `path` ("Code.exe"), empty without one. Typing "code" finds the app by it.
    pub exe: String,
}

/// Runs on a worker: enumerates the Apps folder (COM, can take ~100 ms).
pub fn build() -> Vec<Entry> {
    let mut out = apps().unwrap_or_default();
    out.sort_by_key(|a| a.name.to_lowercase());
    out.dedup_by(|a, b| a.name == b.name && a.target == b.target);
    out
}

fn apps() -> Option<Vec<Entry>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None).ok()?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems).ok()?;
        let mut out = Vec::new();
        loop {
            let mut got = [None];
            let mut n = 0;
            if items.Next(&mut got, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(item) = got[0].take() else { break };
            let (Some(name), Some(parse)) = (display(&item, SIGDN_NORMALDISPLAY), display(&item, SIGDN_PARENTRELATIVEPARSING)) else {
                continue;
            };
            if name.is_empty() || is_noise(&name) {
                continue;
            }
            let path = target_path(&item);
            let exe = path.as_deref().map(file_name).unwrap_or_default();
            out.push(Entry { name, target: format!(r"shell:AppsFolder\{parse}"), path, exe });
            if out.len() >= 4000 {
                break;
            }
        }
        Some(out)
    }
}

unsafe fn display(item: &IShellItem, form: SIGDN) -> Option<String> {
    let p: PWSTR = item.GetDisplayName(form).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// The file a Start menu shortcut points to, when it is a local absolute path.
unsafe fn target_path(item: &IShellItem) -> Option<String> {
    let item2: IShellItem2 = item.cast().ok()?;
    let p = item2.GetString(&PKEY_Link_TargetParsingPath).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s.filter(|s| is_local_path(s))
}

/// "C:\..." style paths only (not URLs, `shell:` names or empty strings).
fn is_local_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or_default().to_string()
}

/// Uninstallers, readmes and help links clutter results.
fn is_noise(name: &str) -> bool {
    let l = name.to_lowercase();
    ["uninstall", "readme", "read me", "release notes", "help and support", "website"].iter().any(|w| l.contains(w))
}

/// Fuzzy score of `query` against `name` (higher is better), None when it does not match.
/// Ranking: exact > prefix > word-start prefix > substring > in-order subsequence.
pub fn score(query: &str, name: &str) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let n = name.to_lowercase();
    let short = -(n.chars().count() as i32).min(60);
    if n == q {
        return Some(10_000);
    }
    if n.starts_with(&q) {
        return Some(8_000 + short);
    }
    let words: Vec<&str> = n.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.iter().any(|w| w.starts_with(&q)) {
        return Some(6_000 + short);
    }
    // Initials: "vsc" → "Visual Studio Code".
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if q.chars().count() >= 2 && initials.starts_with(&q) {
        return Some(5_000 + short);
    }
    if let Some(pos) = n.find(&q) {
        return Some(4_000 - pos as i32 + short);
    }
    // Subsequence with a penalty for gaps.
    let mut gaps = 0;
    let mut it = n.chars();
    for qc in q.chars() {
        let mut found = false;
        for c in it.by_ref() {
            if c == qc {
                found = true;
                break;
            }
            gaps += 1;
        }
        if !found {
            return None;
        }
    }
    Some(2_000 - gaps * 10 + short)
}

/// How much less an executable-name match counts than the same match on the display name.
const EXE_PENALTY: i32 = 400;
/// Executable names only count for prefix, word and substring matches, never loose subsequences.
const EXE_MIN: i32 = 4_000;

/// Score of an entry: its display name, or its executable's stem a little lower
/// ("code" finds Visual Studio Code through Code.exe).
pub fn score_entry(query: &str, e: &Entry) -> Option<i32> {
    let by_name = score(query, &e.name);
    let stem = e.exe.rsplit_once('.').map_or(e.exe.as_str(), |(s, _)| s);
    let by_exe = if stem.is_empty() { None } else { score(query, stem).filter(|s| *s >= EXE_MIN).map(|s| s - EXE_PENALTY) };
    by_name.max(by_exe)
}

/// Best `limit` matches with their scores, best first; ties keep index order.
pub fn scored<'a>(entries: &'a [Entry], query: &str, limit: usize) -> Vec<(i32, &'a Entry)> {
    let mut hits: Vec<(i32, usize)> = entries.iter().enumerate().filter_map(|(i, e)| score_entry(query, e).map(|s| (s, i))).collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    hits.into_iter().take(limit).map(|(s, i)| (s, &entries[i])).collect()
}

/// The Start Menu program folders (per user, all users) that exist.
pub fn start_menu_dirs() -> Vec<PathBuf> {
    ["APPDATA", "PROGRAMDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| Path::new(&d).join(r"Microsoft\Windows\Start Menu\Programs"))
        .filter(|p| p.is_dir())
        .collect()
}

/// A fingerprint of the folder trees (every modified time and the entry count): it
/// changes when a shortcut is added, removed or replaced. Runs on a worker.
pub fn tree_stamp(roots: &[PathBuf]) -> u64 {
    let mut acc = 0u64;
    let mut stack: Vec<(PathBuf, u32)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        acc = mix(acc, modified(&dir));
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            seen += 1;
            if seen > 20_000 {
                return acc;
            }
            let Ok(meta) = entry.metadata() else { continue };
            acc = mix(acc, meta.modified().ok().map_or(0, nanos));
            if meta.is_dir() && depth < 6 {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    acc
}

fn modified(p: &Path) -> u64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().map_or(0, nanos)
}

fn nanos(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
}

/// Order-independent mix (a sum of scrambled values), so directory order does not matter.
fn mix(acc: u64, v: u64) -> u64 {
    acc.wrapping_add((v ^ 0xA5A5).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(n: &str) -> Entry {
        Entry { name: n.into(), ..Default::default() }
    }

    fn with_exe(n: &str, exe: &str) -> Entry {
        Entry { name: n.into(), exe: exe.into(), ..Default::default() }
    }

    #[test]
    fn ranking() {
        let list = vec![e("Notepad++"), e("Notepad"), e("Microsoft Edge"), e("Visual Studio Code"), e("OneNote")];
        let names = |q: &str| scored(&list, q, 3).iter().map(|(_, e)| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("notepad")[0], "Notepad");
        assert_eq!(names("vsc")[0], "Visual Studio Code");
        assert_eq!(names("edge")[0], "Microsoft Edge");
        assert!(names("note").contains(&"OneNote".to_string()));
        assert!(score("zzz", "Notepad").is_none());
        assert!(score("ntpd", "Notepad").is_some());
    }

    #[test]
    fn exe_stem_finds_the_app() {
        let list = vec![with_exe("Visual Studio Code", "Code.exe"), e("Calculator"), with_exe("Notes", "")];
        assert_eq!(scored(&list, "code", 3)[0].1.name, "Visual Studio Code");
        // A loose subsequence of the exe name does not count.
        assert!(score_entry("cde", &with_exe("Notes", "Code.exe")).is_none());
    }

    #[test]
    fn name_match_beats_the_same_exe_match() {
        let by_name = with_exe("Code Editor", "other.exe");
        let by_exe = with_exe("Visual Studio", "Code Editor.exe");
        assert!(score_entry("code editor", &by_name) > score_entry("code editor", &by_exe));
        assert!(score_entry("zzzz", &by_exe).is_none());
    }

    #[test]
    fn path_helpers() {
        assert!(is_local_path(r"C:\Program Files\App\app.exe"));
        assert!(!is_local_path(r"shell:AppsFolder\x"));
        assert!(!is_local_path("https://x.org/a"));
        assert_eq!(file_name(r"C:\a\b\Code.exe"), "Code.exe");
    }

    #[test]
    fn stamp_changes_with_the_tree() {
        let dir = std::env::temp_dir().join(format!("suidock-stamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        if std::fs::create_dir_all(dir.join("sub")).is_err() {
            return;
        }
        let roots = vec![dir.clone()];
        let a = tree_stamp(&roots);
        assert_eq!(a, tree_stamp(&roots));
        if std::fs::write(dir.join("sub").join("x.lnk"), b"x").is_ok() {
            assert_ne!(a, tree_stamp(&roots));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
