//! Registry browser (read-only): ": HKCU\Software\" lists the subkeys and values of a key.
//! Enter on a subkey descends into it; Enter on a value copies its data. Enumerating one
//! key is cheap, so it runs on the UI thread with capped counts.

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Registry::*;

use super::{Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index::score;

const ID: &str = "registry";
/// At most this many subkeys and this many values are listed.
const MAX_ROWS: usize = 50;
/// Names looked at while filtering a huge key (HKEY_CLASSES_ROOT has tens of thousands).
const MAX_SCAN: u32 = 5_000;
/// Value data shown in the row (characters) and copied (bytes of data read).
const SHOW_CHARS: usize = 200;
const COPY_BYTES: usize = 4_096;
/// Binary data is shown as this many bytes of hex.
const SHOW_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hive {
    LocalMachine,
    CurrentUser,
    ClassesRoot,
    Users,
    CurrentConfig,
}

/// (hive, full name, short name), in the order Regedit shows them.
const HIVES: [(Hive, &str, &str); 5] = [
    (Hive::ClassesRoot, "HKEY_CLASSES_ROOT", "HKCR"),
    (Hive::CurrentUser, "HKEY_CURRENT_USER", "HKCU"),
    (Hive::LocalMachine, "HKEY_LOCAL_MACHINE", "HKLM"),
    (Hive::Users, "HKEY_USERS", "HKU"),
    (Hive::CurrentConfig, "HKEY_CURRENT_CONFIG", "HKCC"),
];

impl Hive {
    fn from_name(s: &str) -> Option<Hive> {
        HIVES.iter().find(|(_, long, short)| s.eq_ignore_ascii_case(long) || s.eq_ignore_ascii_case(short)).map(|h| h.0)
    }

    fn long(self) -> &'static str {
        HIVES.iter().find(|h| h.0 == self).map_or("", |h| h.1)
    }

    fn root(self) -> HKEY {
        match self {
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
            Hive::CurrentUser => HKEY_CURRENT_USER,
            Hive::ClassesRoot => HKEY_CLASSES_ROOT,
            Hive::Users => HKEY_USERS,
            Hive::CurrentConfig => HKEY_CURRENT_CONFIG,
        }
    }
}

/// What the typed text asks for.
#[derive(Debug, PartialEq)]
enum Parsed {
    /// No complete hive yet: the hives whose name starts with this text.
    Hives(String),
    /// A key below a hive, as its parts ("Software", "Microsoft", ...).
    Key { hive: Hive, parts: Vec<String> },
}

/// Parses a typed key path: hive names in short or long form (any case), "\" or "/"
/// separators, a trailing separator, optional quotes, and Regedit's "Computer\" prefix.
fn parse(text: &str) -> Parsed {
    let t = text.trim().trim_matches('"').trim();
    let mut parts: Vec<&str> = t.split(['\\', '/']).map(str::trim).filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 && parts[0].eq_ignore_ascii_case("computer") {
        parts.remove(0);
    }
    let Some(first) = parts.first() else { return Parsed::Hives(String::new()) };
    match Hive::from_name(first) {
        Some(hive) => Parsed::Key { hive, parts: parts[1..].iter().map(|p| p.to_string()).collect() },
        None => Parsed::Hives(first.to_string()),
    }
}

/// "HKEY_CURRENT_USER\Software\Foo" for a hive and parts.
fn full_path(hive: Hive, parts: &[String]) -> String {
    std::iter::once(hive.long()).chain(parts.iter().map(String::as_str)).collect::<Vec<_>>().join("\\")
}

/// Shortens `s` to `max` characters with an ellipsis.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

/// UTF-16 text of a REG_SZ value, up to the first NUL.
fn wide_text(data: &[u8]) -> String {
    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units)
}

/// A value as shown and as copied.
#[derive(Debug, PartialEq)]
struct Shown {
    kind: &'static str,
    show: String,
    copy: String,
}

fn format_value(kind: u32, data: &[u8]) -> Shown {
    let data = &data[..data.len().min(COPY_BYTES)];
    let text = |kind: &'static str, s: String| Shown { kind, show: truncate(&s, SHOW_CHARS), copy: truncate(&s, COPY_BYTES) };
    match kind {
        1 => text("REG_SZ", wide_text(data)),
        2 => text("REG_EXPAND_SZ", wide_text(data)),
        7 => {
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let lines: Vec<String> = String::from_utf16_lossy(&units).split('\0').filter(|l| !l.is_empty()).map(str::to_string).collect();
            text("REG_MULTI_SZ", lines.join(" | "))
        }
        4 if data.len() >= 4 => {
            let v = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            text("REG_DWORD", format!("0x{v:08x} ({v})"))
        }
        11 if data.len() >= 8 => {
            let v = u64::from_le_bytes([data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7]]);
            text("REG_QWORD", format!("0x{v:016x} ({v})"))
        }
        _ => {
            let label = match kind {
                0 => "REG_NONE",
                3 => "REG_BINARY",
                4 => "REG_DWORD",
                11 => "REG_QWORD",
                _ => "Other type",
            };
            let more = if data.len() > SHOW_BYTES { " …" } else { "" };
            Shown { kind: label, show: format!("{}{more}", hex(&data[..data.len().min(SHOW_BYTES)])), copy: hex(data) }
        }
    }
}

/// An open key; predefined hives are not closed.
struct Key {
    h: HKEY,
    owned: bool,
}

impl Key {
    fn hive(hive: Hive) -> Key {
        Key { h: hive.root(), owned: false }
    }

    fn child(&self, name: &str) -> Option<Key> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut h = HKEY::default();
        (unsafe { RegOpenKeyExW(self.h, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut h) } == ERROR_SUCCESS).then_some(Key { h, owned: true })
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        if self.owned {
            unsafe {
                let _ = RegCloseKey(self.h);
            }
        }
    }
}

/// Opens as many leading `parts` as exist; returns the key and how many parts it covers.
fn deepest(hive: Hive, parts: &[String]) -> (Key, usize) {
    let mut key = Key::hive(hive);
    for (i, p) in parts.iter().enumerate() {
        match key.child(p) {
            Some(k) => key = k,
            None => return (key, i),
        }
    }
    (key, parts.len())
}

/// Subkey names of `key` matching `filter` (all when empty), best first, at most `MAX_ROWS`.
fn subkeys(key: &Key, filter: &str) -> Vec<String> {
    let mut hits: Vec<(i32, String)> = Vec::new();
    for i in 0..MAX_SCAN {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let r = unsafe { RegEnumKeyExW(key.h, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
        if r != ERROR_SUCCESS {
            break;
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if filter.is_empty() {
            hits.push((0, name));
            if hits.len() >= MAX_ROWS {
                break;
            }
        } else if let Some(s) = score(filter, &name) {
            hits.push((s, name));
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    hits.into_iter().take(MAX_ROWS).map(|h| h.1).collect()
}

struct Val {
    name: String,
    kind: u32,
    data: Vec<u8>,
}

/// Values of `key` whose name matches `filter` (all when empty), at most `MAX_ROWS`.
fn values(key: &Key, filter: &str) -> Vec<Val> {
    let mut out = Vec::new();
    for i in 0..MAX_ROWS as u32 * 4 {
        match read_value(key, i) {
            Ok(Some(v)) => {
                let shown = if v.name.is_empty() { "(Default)" } else { &v.name };
                if filter.is_empty() || score(filter, shown).is_some() {
                    out.push(v);
                    if out.len() >= MAX_ROWS {
                        break;
                    }
                }
            }
            Ok(None) => break,
            Err(()) => continue,
        }
    }
    out
}

/// Value number `i`: Ok(None) past the last one, Err when this one cannot be read.
fn read_value(key: &Key, i: u32) -> Result<Option<Val>, ()> {
    let mut size = COPY_BYTES;
    let mut longest = 0u32;
    // Value names are at most 16 383 characters; ask the key for its longest instead of always allocating that.
    unsafe {
        let _ = RegQueryInfoKeyW(key.h, None, None, None, None, None, None, None, Some(&mut longest), None, None, None);
    }
    let name_cap = (longest as usize + 1).clamp(256, 16_384);
    for _ in 0..2 {
        let mut name = vec![0u16; name_cap];
        let mut name_len = name.len() as u32;
        let mut data = vec![0u8; size];
        let mut data_len = size as u32;
        let mut kind = 0u32;
        let r = unsafe { RegEnumValueW(key.h, i, Some(PWSTR(name.as_mut_ptr())), &mut name_len, None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut data_len)) };
        if r == ERROR_SUCCESS {
            data.truncate(data_len as usize);
            return Ok(Some(Val { name: String::from_utf16_lossy(&name[..name_len as usize]), kind, data }));
        }
        if r != ERROR_MORE_DATA {
            return if r.0 == 259 { Ok(None) } else { Err(()) }; // 259 = ERROR_NO_MORE_ITEMS
        }
        size = (data_len as usize).min(65_536);
    }
    Err(())
}

/// The text to put in the bar to show `full` again, with the provider's alias in front.
fn descend(alias: &str, full: &str) -> String {
    format!("{alias} {full}\\")
}

fn key_item(alias: &str, hive: Hive, parts: &[String]) -> Item {
    let full = full_path(hive, parts);
    let title = parts.last().map_or(hive.long(), String::as_str).to_string();
    Item::new(format!("{ID}:key:{full}"), title, "Registry key", Icon::sym("folder"), Action::SetQuery(descend(alias, &full)))
        .more("Open in Registry Editor", Some("Ctrl+Enter"), Action::call(ID, &format!("regedit:{full}")))
        .more("Copy key path", Some("Ctrl+Shift+C"), Action::Copy(full.clone()))
        .detail("Key", full)
}

fn value_item(key_path: &str, v: &Val) -> Item {
    let shown = format_value(v.kind, &v.data);
    let name = if v.name.is_empty() { "(Default)" } else { v.name.as_str() };
    Item::new(format!("{ID}:value:{key_path}\\{}", v.name), format!("{name} = {}", shown.show), shown.kind, Icon::sym("data_object"), Action::Copy(shown.copy))
        .more("Copy value name", Some("Ctrl+Shift+C"), Action::Copy(v.name.clone()))
        .more("Copy key path", None, Action::Copy(key_path.to_string()))
        .detail("Key", key_path)
        .detail("Name", name)
        .detail("Type", shown.kind)
}

fn hive_items(alias: &str, filter: &str, out: &mut Vec<Item>) {
    for (i, (hive, long, short)) in HIVES.iter().enumerate() {
        if !filter.is_empty() && score(filter, long).max(score(filter, short)).is_none_or(|s| s < 4_000) {
            continue;
        }
        out.push(
            Item::new(format!("{ID}:hive:{long}"), *long, *short, Icon::sym("account_tree"), Action::SetQuery(descend(alias, long)))
                .score(1_000 - i as i32)
                .more("Open in Registry Editor", Some("Ctrl+Enter"), Action::call(ID, &format!("regedit:{}", hive.long())))
                .more("Copy key path", Some("Ctrl+Shift+C"), Action::Copy(long.to_string())),
        );
    }
}

/// The alias the user types, "registry" aliases may be overridden in the settings.
fn alias_of(cx: &Cx) -> String {
    cx.opts.aliases.get(ID).map_or(":", |a| a.trim()).to_string()
}

/// Sets the key Regedit opens on, so "Open in Registry Editor" lands on it.
fn set_last_key(full: &str) -> bool {
    let value: Vec<u8> = format!("Computer\\{full}").encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    unsafe {
        let mut hk = HKEY::default();
        let key = windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Applets\Regedit");
        if RegCreateKeyExW(HKEY_CURRENT_USER, key, None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut hk, None) != ERROR_SUCCESS {
            return false;
        }
        let ok = RegSetValueExW(hk, windows::core::w!("LastKey"), None, REG_SZ, Some(&value)) == ERROR_SUCCESS;
        let _ = RegCloseKey(hk);
        ok
    }
}

#[derive(Default)]
pub struct Registry;

impl Provider for Registry {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Registry"
    }

    fn icon(&self) -> &'static str {
        "account_tree"
    }

    fn alias(&self) -> Option<&'static str> {
        Some(":")
    }

    fn global(&self) -> bool {
        false
    }

    fn query(&mut self, q: &Query, cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        let alias = alias_of(cx);
        match parse(&q.text) {
            Parsed::Hives(filter) => hive_items(&alias, &filter, out),
            Parsed::Key { hive, parts } => {
                let (key, depth) = deepest(hive, &parts);
                // More than one missing part cannot match any subkey.
                if parts.len() - depth > 1 {
                    return;
                }
                let filter = parts.get(depth).map_or("", String::as_str);
                let here = full_path(hive, &parts[..depth]);
                if filter.is_empty() && depth > 0 {
                    out.push(current_key(&alias, hive, &parts[..depth]));
                }
                for (i, name) in subkeys(&key, filter).into_iter().enumerate() {
                    let mut sub = parts[..depth].to_vec();
                    sub.push(name);
                    out.push(key_item(&alias, hive, &sub).score(5_000 - i as i32));
                }
                for (i, v) in values(&key, filter).iter().enumerate() {
                    out.push(value_item(&here, v).score(2_000 - i as i32));
                }
            }
        }
    }

    fn home(&mut self, q: &Query, cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        if q.scope == Some(ID) {
            hive_items(&alias_of(cx), "", out);
        }
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        let Some(path) = op.strip_prefix("regedit:") else { return Done::Close };
        // Only a path that parses to a real hive goes into Regedit's settings.
        match parse(path) {
            Parsed::Key { hive, parts } => {
                // Regedit still opens when the setting cannot be written, just not on the key.
                let _ = set_last_key(&full_path(hive, &parts));
                Done::Then(Action::run("regedit.exe", ""))
            }
            Parsed::Hives(_) => Done::Close,
        }
    }
}

/// The key being browsed, first in the list: opens it in Regedit or copies its path.
fn current_key(alias: &str, hive: Hive, parts: &[String]) -> Item {
    let full = full_path(hive, parts);
    Item::new(format!("{ID}:here:{full}"), full.clone(), "This key", Icon::sym("folder_open"), Action::call(ID, &format!("regedit:{full}")))
        .score(10_000)
        .more("Copy key path", Some("Ctrl+Shift+C"), Action::Copy(full.clone()))
        .more("Go up", None, Action::SetQuery(go_up(alias, hive, parts)))
}

fn go_up(alias: &str, hive: Hive, parts: &[String]) -> String {
    descend(alias, &full_path(hive, &parts[..parts.len().saturating_sub(1)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(hive: Hive, parts: &[&str]) -> Parsed {
        Parsed::Key { hive, parts: parts.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn parses_hive_names_and_separators() {
        assert_eq!(parse("HKLM\\Software\\Microsoft"), key(Hive::LocalMachine, &["Software", "Microsoft"]));
        assert_eq!(parse("hkey_current_user/Software/Foo/"), key(Hive::CurrentUser, &["Software", "Foo"]));
        assert_eq!(parse("HKCR"), key(Hive::ClassesRoot, &[]));
        assert_eq!(parse("hku\\.DEFAULT"), key(Hive::Users, &[".DEFAULT"]));
        assert_eq!(parse("HKCC\\\\System"), key(Hive::CurrentConfig, &["System"]));
        assert_eq!(parse("HKEY_LOCAL_MACHINE\\SOFTWARE"), key(Hive::LocalMachine, &["SOFTWARE"]));
    }

    #[test]
    fn parses_quotes_and_the_computer_prefix() {
        assert_eq!(parse("\"HKCU\\Software\\Foo Bar\""), key(Hive::CurrentUser, &["Software", "Foo Bar"]));
        assert_eq!(parse("Computer\\HKEY_CURRENT_USER\\Software"), key(Hive::CurrentUser, &["Software"]));
        assert_eq!(parse("  HKLM \\ SOFTWARE  "), key(Hive::LocalMachine, &["SOFTWARE"]));
    }

    #[test]
    fn partial_or_empty_hives() {
        assert_eq!(parse(""), Parsed::Hives(String::new()));
        assert_eq!(parse("HKEY_C"), Parsed::Hives("HKEY_C".into()));
        assert_eq!(parse("hk\\Software"), Parsed::Hives("hk".into()));
        assert_eq!(parse("\\"), Parsed::Hives(String::new()));
    }

    #[test]
    fn paths_and_ascent() {
        let p = vec!["Software".to_string(), "Foo".to_string()];
        assert_eq!(full_path(Hive::CurrentUser, &p), "HKEY_CURRENT_USER\\Software\\Foo");
        assert_eq!(go_up(":", Hive::CurrentUser, &p), ": HKEY_CURRENT_USER\\Software\\");
        assert_eq!(descend(":", "HKEY_USERS"), ": HKEY_USERS\\");
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn formats_values() {
        assert_eq!(format_value(1, &utf16("hello")), Shown { kind: "REG_SZ", show: "hello".into(), copy: "hello".into() });
        assert_eq!(format_value(2, &utf16("%PATH%")).kind, "REG_EXPAND_SZ");
        assert_eq!(format_value(4, &255u32.to_le_bytes()).show, "0x000000ff (255)");
        assert_eq!(format_value(11, &1u64.to_le_bytes()).show, "0x0000000000000001 (1)");
        let mut multi = utf16("a");
        multi.extend(utf16("b"));
        multi.extend([0, 0]);
        assert_eq!(format_value(7, &multi).show, "a | b");
        assert_eq!(format_value(0, &[]).show, "");
    }

    #[test]
    fn long_and_binary_values_are_cut() {
        let long = "x".repeat(500);
        let s = format_value(1, &utf16(&long));
        assert_eq!(s.show.chars().count(), SHOW_CHARS + 1);
        assert_eq!(s.copy.chars().count(), 500);
        let bin: Vec<u8> = (0..100u8).collect();
        let b = format_value(3, &bin);
        assert_eq!(b.kind, "REG_BINARY");
        assert!(b.show.ends_with('…'));
        assert_eq!(b.show.split(' ').filter(|p| p.len() == 2).count(), SHOW_BYTES);
        assert_eq!(b.copy.split(' ').count(), 100);
        // Short DWORD data falls back to hex rather than panicking.
        assert_eq!(format_value(4, &[1, 2]).show, "01 02");
        let huge = vec![7u8; 10_000];
        assert_eq!(format_value(3, &huge).copy.split(' ').count(), COPY_BYTES);
    }

    #[test]
    fn hive_list_filters() {
        let mut out = Vec::new();
        hive_items(":", "", &mut out);
        assert_eq!(out.len(), 5);
        out.clear();
        hive_items(":", "hkcu", &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].action, Action::SetQuery(": HKEY_CURRENT_USER\\".into()));
    }

    #[test]
    fn browses_a_real_key() {
        // HKCU\Software exists for every user; skip where it somehow does not.
        let (key, depth) = deepest(Hive::CurrentUser, &["Software".to_string()]);
        if depth == 0 {
            return;
        }
        let subs = subkeys(&key, "");
        assert!(subs.len() <= MAX_ROWS);
        let (_, missing) = deepest(Hive::CurrentUser, &["Software".to_string(), "No\u{1}Such".to_string()]);
        assert_eq!(missing, 1);
    }

    #[test]
    fn key_items_descend_with_the_alias() {
        let it = key_item(":", Hive::LocalMachine, &["SOFTWARE".to_string()]);
        assert_eq!(it.title, "SOFTWARE");
        assert_eq!(it.action, Action::SetQuery(": HKEY_LOCAL_MACHINE\\SOFTWARE\\".into()));
        assert!(it.more.iter().any(|m| m.label == "Copy key path" && m.keys == Some("Ctrl+Shift+C")));
    }
}
