//! Foreground-app screen time. A WinEvent hook (installed on the UI thread, delivered by its
//! message loop) tracks the foreground exe stem; a once-a-minute `sample` credits the minute
//! that just ended to that app unless the user was idle (> 2 min without input). Only exe
//! stems are stored, never window titles. Locked sessions are covered by the idle cutoff
//! (widgets do not receive WM_WTSSESSION_CHANGE), and the lock screen's own processes are
//! ignored. Data is flushed to `store/screentime/YYYY-MM.json` every 5 minutes and when the
//! last user (ScreenTime / Timeline widget) lets go. One calendar month is kept; older days
//! are deleted on the first sample of each day.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Local, Months, NaiveDate};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS};
use windows::core::PWSTR;

/// No input for longer than this stops the clock.
pub const IDLE_LIMIT_MS: u64 = 2 * 60 * 1000;
const FLUSH_EVERY: Duration = Duration::from_secs(5 * 60);

/// A stretch of consecutive minutes spent in one app.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    /// First minute of the day (0..1440).
    pub s: u16,
    /// Length in minutes.
    pub n: u16,
    pub app: String,
}

/// One day: minutes per app plus the minute-by-minute runs (for the timeline).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DayData {
    pub apps: BTreeMap<String, u32>,
    pub runs: Vec<Run>,
}

impl DayData {
    /// Credits `minute` to `app`. Each minute counts once; minutes must not go backwards
    /// (a clock change simply drops the sample). Returns true when something was recorded.
    pub fn credit(&mut self, minute: u16, app: &str) -> bool {
        if minute >= 1440 || app.is_empty() {
            return false;
        }
        if let Some(last) = self.runs.last_mut() {
            let end = last.s + last.n;
            if minute < end {
                return false;
            }
            if minute == end && last.app == app {
                last.n += 1;
                *self.apps.entry(app.to_string()).or_insert(0) += 1;
                return true;
            }
        }
        self.runs.push(Run { s: minute, n: 1, app: app.to_string() });
        *self.apps.entry(app.to_string()).or_insert(0) += 1;
        true
    }

    pub fn total(&self) -> u32 {
        self.apps.values().sum()
    }

    /// Apps by minutes, most used first.
    pub fn top(&self, n: usize) -> Vec<(String, u32)> {
        let mut v: Vec<(String, u32)> = self.apps.iter().map(|(a, m)| (a.clone(), *m)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(n);
        v
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct MonthFile {
    days: BTreeMap<String, DayData>,
}

/// True while input is recent enough to count as using the computer.
pub fn counts_as_active(idle_ms: u64) -> bool {
    idle_ms <= IDLE_LIMIT_MS
}

/// Lower-case file stem of an exe path: `C:\\Apps\\Code.exe` -> `code`.
pub fn exe_stem(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    stem.to_lowercase()
}

/// Processes whose foreground time is not the user's (lock screen).
fn ignored(stem: &str) -> bool {
    matches!(stem, "lockapp" | "logonui" | "")
}

fn ym(d: NaiveDate) -> String {
    format!("{:04}-{:02}", d.year(), d.month())
}

fn month_name(ym: &str) -> String {
    format!("screentime/{ym}.json")
}

/// Oldest day still kept on `today`: one calendar month back, so 28 to 31 days with today.
pub fn first_kept(today: NaiveDate) -> NaiveDate {
    today.checked_sub_months(Months::new(1)).and_then(|d| d.succ_opt()).unwrap_or(today)
}

/// True for a month file name (`2026-10.json`) that holds only months before `first_month`.
fn expired_month(file: &str, first_month: &str) -> bool {
    let Some(month) = file.strip_suffix(".json") else { return false };
    NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").is_ok_and(|d| ym(d) == month) && month < first_month
}

/// Drops the days before `first`. Returns true when something was removed.
fn drop_days_before(m: &mut MonthFile, first: NaiveDate) -> bool {
    let (first, before) = (first.to_string(), m.days.len());
    m.days.retain(|day, _| *day >= first);
    m.days.len() != before
}

#[derive(Default)]
struct Ledger {
    months: BTreeMap<String, MonthFile>,
    dirty: BTreeSet<String>,
}

impl Ledger {
    fn month(&mut self, ym: &str) -> &mut MonthFile {
        self.months.entry(ym.to_string()).or_insert_with(|| {
            let _ = std::fs::create_dir_all(crate::config::data_dir().join("store").join("screentime"));
            crate::store::load(&month_name(ym))
        })
    }

    fn credit(&mut self, date: NaiveDate, minute: u16, app: &str) {
        let key = ym(date);
        let day = self.month(&key).days.entry(date.to_string()).or_default();
        if day.credit(minute, app) {
            self.dirty.insert(key);
        }
    }

    fn day(&mut self, date: NaiveDate) -> DayData {
        self.month(&ym(date)).days.get(&date.to_string()).cloned().unwrap_or_default()
    }

    /// Deletes everything older than the month kept on `today`, in memory and on disk.
    fn prune(&mut self, today: NaiveDate) {
        let first = first_kept(today);
        let first_month = ym(first);
        self.months.retain(|m, _| *m >= first_month);
        self.dirty.retain(|m| *m >= first_month);
        let dir = crate::config::data_dir().join("store").join("screentime");
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_name().to_str().is_some_and(|n| expired_month(n, &first_month)) {
                if let Err(e) = std::fs::remove_file(entry.path()) {
                    crate::log(&format!("screen time: remove old month: {e}"));
                }
            }
        }
        if drop_days_before(self.month(&first_month), first) {
            self.dirty.insert(first_month);
            self.flush();
        }
    }

    fn flush(&mut self) {
        for key in std::mem::take(&mut self.dirty) {
            if let Some(m) = self.months.get(&key) {
                crate::store::save(&month_name(&key), m);
            }
        }
    }
}

#[derive(Default)]
struct State {
    refs: usize,
    hook: isize,
    current: String,
    ledger: Ledger,
    last_flush: Option<Instant>,
    pruned: Option<NaiveDate>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Keeps the foreground hook alive while held (ref-counted, UI thread only).
pub struct Handle(());

pub fn acquire() -> Handle {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.refs += 1;
        if s.refs == 1 {
            install(&mut s);
        }
    });
    Handle(())
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = STATE.try_with(|s| {
            let mut s = s.borrow_mut();
            s.refs = s.refs.saturating_sub(1);
            if s.refs == 0 {
                s.ledger.flush();
                if s.hook != 0 {
                    unsafe {
                        let _ = UnhookWinEvent(HWINEVENTHOOK(s.hook as *mut _));
                    }
                    s.hook = 0;
                }
                s.current.clear();
            }
        });
    }
}

fn install(s: &mut State) {
    unsafe {
        let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        if hook.0.is_null() {
            crate::log("screen time: SetWinEventHook failed");
        } else {
            s.hook = hook.0 as isize;
        }
        s.current = stem_of(GetForegroundWindow());
    }
    s.last_flush = Some(Instant::now());
}

unsafe extern "system" fn on_foreground(_h: HWINEVENTHOOK, _event: u32, hwnd: HWND, _obj: i32, _child: i32, _t: u32, _ms: u32) {
    if hwnd.0.is_null() {
        return;
    }
    crate::shell::guard::contain("screen time", || {
        let stem = stem_of(hwnd);
        let _ = STATE.try_with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                s.current = stem;
            }
        });
    });
}

fn stem_of(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(p);
        if !ok {
            return String::new();
        }
        let stem = exe_stem(&String::from_utf16_lossy(&buf[..len as usize]));
        if ignored(&stem) { String::new() } else { stem }
    }
}

fn idle_ms() -> u64 {
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut info).as_bool() {
            return 0;
        }
        GetTickCount().wrapping_sub(info.dwTime) as u64
    }
}

/// Credits the minute that just ended. Call from the widgets' minute tick; repeated calls
/// within one minute are harmless.
pub fn sample(now: DateTime<Local>) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.refs == 0 {
            return;
        }
        let today = now.date_naive();
        if s.pruned != Some(today) {
            s.ledger.prune(today);
            s.pruned = Some(today);
        }
        if counts_as_active(idle_ms()) && !s.current.is_empty() {
            let at = (now - chrono::Duration::seconds(30)).naive_local();
            let minute = (chrono::Timelike::num_seconds_from_midnight(&at.time()) / 60) as u16;
            let app = s.current.clone();
            s.ledger.credit(at.date(), minute, &app);
        }
        if s.last_flush.is_none_or(|t| t.elapsed() >= FLUSH_EVERY) {
            s.ledger.flush();
            s.last_flush = Some(Instant::now());
        }
    });
}

/// One day's data (empty when nothing was recorded).
pub fn day(date: NaiveDate) -> DayData {
    STATE.with(|s| s.borrow_mut().ledger.day(date))
}

/// Minutes per day for the 7 days ending at `end` (oldest first).
pub fn week(end: NaiveDate) -> [u32; 7] {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let mut out = [0u32; 7];
        for (i, slot) in out.iter_mut().enumerate() {
            let d = end - chrono::Duration::days(6 - i as i64);
            *slot = s.ledger.day(d).total();
        }
        out
    })
}

pub fn flush() {
    STATE.with(|s| s.borrow_mut().ledger.flush());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_extend_runs_and_count_once() {
        let mut d = DayData::default();
        assert!(d.credit(540, "code"));
        assert!(d.credit(541, "code"));
        assert!(!d.credit(541, "code"), "same minute twice");
        assert!(!d.credit(500, "code"), "clock went backwards");
        assert!(d.credit(542, "chrome"));
        assert!(d.credit(545, "code"));
        assert_eq!(d.runs.len(), 3);
        assert_eq!(d.runs[0], Run { s: 540, n: 2, app: "code".into() });
        assert_eq!(d.apps["code"], 3);
        assert_eq!(d.total(), 4);
        assert_eq!(d.top(1), vec![("code".to_string(), 3)]);
    }

    #[test]
    fn rejects_bad_minutes_and_empty_app() {
        let mut d = DayData::default();
        assert!(!d.credit(1440, "x"));
        assert!(!d.credit(10, ""));
        assert_eq!(d.total(), 0);
    }

    #[test]
    fn idle_cutoff() {
        assert!(counts_as_active(0));
        assert!(counts_as_active(IDLE_LIMIT_MS));
        assert!(!counts_as_active(IDLE_LIMIT_MS + 1));
    }

    #[test]
    fn stems() {
        assert_eq!(exe_stem("C:\\Program Files\\Code\\Code.exe"), "code");
        assert_eq!(exe_stem("notepad"), "notepad");
        assert!(ignored("lockapp") && !ignored("code"));
    }

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn keeps_one_calendar_month() {
        for (today, first, days) in [("2026-12-03", "2026-11-04", 30), ("2027-01-15", "2026-12-16", 31), ("2027-03-31", "2027-03-01", 31), ("2027-03-15", "2027-02-16", 28)] {
            assert_eq!(first_kept(date(today)), date(first), "{today}");
            assert_eq!((date(today) - date(first)).num_days() + 1, days, "{today}");
        }
    }

    #[test]
    fn only_older_month_files_and_days_expire() {
        assert!(expired_month("2026-10.json", "2026-11"));
        assert!(expired_month("2025-12.json", "2026-11"));
        for keep in ["2026-11.json", "2026-12.json", "2026-10.json.tmp", "2026-10.bak", "notes.json", "2026-1.json"] {
            assert!(!expired_month(keep, "2026-11"), "{keep}");
        }
        let mut m = MonthFile::default();
        for d in ["2026-11-02", "2026-11-03", "2026-11-04", "2026-11-30"] {
            m.days.entry(d.into()).or_default().credit(1, "a");
        }
        assert!(drop_days_before(&mut m, date("2026-11-04")));
        assert_eq!(m.days.keys().collect::<Vec<_>>(), ["2026-11-04", "2026-11-30"]);
        assert!(!drop_days_before(&mut m, date("2026-11-04")));
    }

    #[test]
    fn month_file_round_trips() {
        let mut m = MonthFile::default();
        m.days.entry("2026-11-25".into()).or_default().credit(1, "a");
        let json = serde_json::to_string(&m).unwrap();
        let back: MonthFile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.days["2026-11-25"].total(), 1);
    }
}
