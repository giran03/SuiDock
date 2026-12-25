//! Productivity: "todo <text>" adds a task, "todos" lists open ones (Enter marks one done),
//! "note <text>" saves a new note, "timer 5m" starts the Timer widget, "pomodoro" starts a
//! focus round and "stopwatch" starts or pauses the Stopwatch. Tasks and notes use the
//! widgets' own files; the focus widgets get their command as an event (`focus::send`).

use std::time::Duration;

use chrono::NaiveDateTime;

use super::dock::{strong, trigger};
use super::{Cx, Provider};
use crate::app;
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::config::{Config, Profile};
use crate::shell::index;
use crate::widgets::focus::{self, service, Cmd};
use crate::widgets::todos::model::{self, Line, Todo};
use crate::widgets::todos::parse::{self, Skip};
use crate::widgets::todos::Opts;
use crate::widgets::{notes, Kind};

const ID: &str = "productivity";
/// First word typed exactly ("todo ", "timer ").
const TRIGGER_SCORE: i32 = 9_500;
/// Longest timer, as the Timer widget's own minutes setting allows.
const MAX_TIMER_SECS: u64 = 600 * 60;

/// "5m", "90s", "1h30m", "1h 30 min", "1:30" (m:s), "1:02:03" (h:m:s), "25" (minutes) →
/// seconds. None for anything else, zero, or more than ten hours.
pub fn parse_duration(text: &str) -> Option<u64> {
    let t: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let secs = if t.contains(':') {
        clock_secs(&t)?
    } else if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        t.parse::<u64>().ok()?.checked_mul(60)?
    } else {
        unit_secs(&t)?
    };
    (secs > 0 && secs <= MAX_TIMER_SECS).then_some(secs)
}

/// "m:ss" or "h:mm:ss"; every part after the first is below 60.
fn clock_secs(t: &str) -> Option<u64> {
    let parts: Vec<u64> = t.split(':').map(|p| if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) { None } else { p.parse().ok() }).collect::<Option<_>>()?;
    if parts.len() > 3 || parts.len() < 2 || parts[1..].iter().any(|p| *p >= 60) {
        return None;
    }
    Some(parts.iter().fold(0u64, |acc, p| acc.saturating_mul(60).saturating_add(*p)))
}

/// A run of "<number><unit>" pairs, each unit used once, largest first.
fn unit_secs(t: &str) -> Option<u64> {
    let mut rest = t;
    let mut total = 0u64;
    let mut last = u64::MAX;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if digits == 0 {
            return None;
        }
        let n: u64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let letters = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let unit = match &rest[..letters] {
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            _ => return None,
        };
        if unit >= last {
            return None;
        }
        last = unit;
        rest = &rest[letters..];
        total = total.checked_add(n.checked_mul(unit)?)?;
    }
    Some(total)
}

/// "1 h 30 min", "5 min", "1 min 30 s", "45 s".
pub fn fmt_duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(format!("{h} h"));
    }
    if m > 0 {
        parts.push(format!("{m} min"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(format!("{s} s"));
    }
    parts.join(" ")
}

/// The widgets the dock shows for these settings (the active profile's preset, if any).
fn shown(cfg: &Config, k: Kind) -> bool {
    let id = k.id();
    match cfg.profile.zones() {
        Some(z) => z.iter().flatten().any(|w| w == id),
        None => [&cfg.left, &cfg.center, &cfg.right].iter().any(|z| z.iter().any(|w| w == id)),
    }
}

/// Subtitle for a focus command: whether its widget is there to receive it.
fn widget_note(cfg: &Config, k: Kind, ok: &str) -> String {
    if shown(cfg, k) {
        ok.to_string()
    } else if cfg.profile == Profile::Default {
        format!("Adds the {} widget to the dock", k.name())
    } else {
        format!("The {} widget is not in the {} profile", k.name(), cfg.profile.name())
    }
}

/// Puts `k` on the dock first when it is missing (and the dock uses its own layout), then
/// sends `cmd`. The widget is created when the settings change lands, before the event.
fn command(cfg: &Config, k: Kind, cmd: Cmd) {
    show_widget(cfg, k);
    focus::send(k, cmd);
}

fn show_widget(cfg: &Config, k: Kind) {
    if !shown(cfg, k) && cfg.profile == Profile::Default {
        app::update_config(move |c| crate::dock::customize::add_widget(c, k));
    }
}

/// Open tasks in the order the widget shows them.
fn open_todos(cfg: &Config, now: NaiveDateTime) -> Vec<Todo> {
    let sort = cfg.opt::<Opts>(Kind::Todos.id()).sort;
    model::read(|list| {
        model::view(list, sort, true, now)
            .into_iter()
            .filter_map(|l| match l {
                Line::Task(i) => list.get(i).cloned(),
                Line::Group(_) => None,
            })
            .collect()
    })
}

/// The wall clock time at `secs` (Unix seconds).
fn wall(secs: i64) -> NaiveDateTime {
    chrono::DateTime::from_timestamp(secs, 0).unwrap_or_default().with_timezone(&chrono::Local).naive_local()
}

/// The "Add todo" row for `rest`, saying what was understood.
fn add_item(rest: &str, cx: &Cx) -> Item {
    let now = wall(cx.now);
    let day_first = parse::day_first();
    let new = parse::parse(rest, now, day_first, Skip::default());
    let mut said = vec!["Todos".to_string()];
    if let Some(d) = new.due {
        said.push(model::due_label(d, now.date(), day_first, cx.cfg.clock_24h));
    }
    if new.repeat != model::Repeat::None {
        said.push(new.repeat.name().to_string());
    }
    if new.priority != model::Priority::None {
        said.push(format!("{} priority", new.priority.name()));
    }
    let understood = said.len() > 1;
    let item = Item::new(format!("{ID}:todo-add"), format!("Add todo: {}", new.text), said.join(" · "), Icon::sym("add_task"), Action::call(ID, &format!("add:{rest}")));
    if understood {
        item.more("Add as typed", None, Action::call(ID, &format!("add-typed:{rest}")))
    } else {
        item
    }
}

#[derive(Default)]
pub struct Productivity;

impl Productivity {
    fn todo_items(&self, cx: &Cx, filter: &str, base: i32, limit: usize, out: &mut Vec<Item>) {
        let now = wall(cx.now);
        let day_first = parse::day_first();
        let open = open_todos(cx.cfg, now);
        let hits = open.iter().filter(|t| filter.is_empty() || index::score(filter, &t.text).is_some_and(|s| s >= 4_000));
        out.extend(hits.take(limit).enumerate().map(|(i, t)| {
            let due = t.due.map(|d| {
                let late = if model::overdue(t, now) { "Overdue · " } else { "" };
                format!("{late}{} · ", model::due_label(d, now.date(), day_first, cx.cfg.clock_24h))
            });
            let under = format!("Todo · {}Enter marks it done", due.unwrap_or_default());
            Item::new(format!("{ID}:todo:{}", t.id), t.text.clone(), under, Icon::sym("radio_button_unchecked"), Action::call(ID, &format!("toggle:{}", t.id)))
                .score(base - i as i32)
                .more("Delete", Some("Ctrl+Delete"), Action::confirm("Delete this todo?", Action::call(ID, &format!("delete:{}", t.id))))
        }));
    }

    /// Items for a first word typed exactly; None when the text starts with no trigger.
    fn triggered(&self, text: &str, cx: &Cx, limit: usize, out: &mut Vec<Item>) -> bool {
        if let Some(rest) = trigger(text, &["todo"]) {
            if rest.is_empty() {
                self.todo_items(cx, "", TRIGGER_SCORE - 1, limit, out);
                out.push(Item::new(format!("{ID}:todo-add"), "Add a todo", "Type the task after \"todo\"", Icon::sym("add_task"), Action::SetQuery("todo ".into())).score(TRIGGER_SCORE));
            } else {
                out.push(add_item(rest, cx).score(TRIGGER_SCORE));
            }
            return true;
        }
        if let Some(rest) = trigger(text, &["todos"]) {
            self.todo_items(cx, rest, TRIGGER_SCORE, limit, out);
            if model::unread() {
                out.push(Item::new(format!("{ID}:todo-none"), model::UNREAD, "Try again in a moment", Icon::sym("warning"), Action::SetQuery("todos".into())).score(TRIGGER_SCORE));
            } else if open_todos(cx.cfg, wall(cx.now)).is_empty() {
                out.push(Item::new(format!("{ID}:todo-none"), "No open todos", "Type \"todo\" and a task to add one", Icon::sym("task_alt"), Action::SetQuery("todo ".into())).score(TRIGGER_SCORE));
            }
            return true;
        }
        if let Some(rest) = trigger(text, &["note"]) {
            let item = if rest.is_empty() {
                Item::new(format!("{ID}:note"), "New note", "Type the text after \"note\"", Icon::sym("sticky_note_2"), Action::SetQuery("note ".into()))
            } else {
                Item::new(format!("{ID}:note"), format!("New note: {rest}"), "Saved to Notes", Icon::sym("sticky_note_2"), Action::call(ID, &format!("note:{rest}")))
            };
            out.push(item.score(TRIGGER_SCORE));
            return true;
        }
        if let Some(rest) = trigger(text, &["timer"]) {
            let secs = if rest.is_empty() { Some(u64::from(cx.cfg.timer_minutes.max(1)) * 60) } else { parse_duration(rest) };
            // With a name, or for a time of day.
            let line = if secs.is_none() { service::parse_line(rest, chrono::Local::now()) } else { None };
            if let Some((ms, name, at_time)) = line {
                let what = if at_time { format!("Set an alarm for {}", service::hour_minute(crate::schedule::now_ms() + ms)) } else { format!("Start a {} timer", fmt_duration(ms as u64 / 1000)) };
                let title = if name.is_empty() { what } else { format!("{what}: {name}") };
                let note = widget_note(cx.cfg, Kind::Timer, "Timer");
                out.push(Item::new(format!("{ID}:timer"), title, note, Icon::sym("hourglass_top"), Action::call(ID, &format!("timer-line:{rest}"))).score(TRIGGER_SCORE));
                return true;
            }
            let item = match secs {
                Some(s) => Item::new(format!("{ID}:timer"), format!("Start a {} timer", fmt_duration(s)), widget_note(cx.cfg, Kind::Timer, "Timer"), Icon::sym("hourglass_top"), Action::call(ID, &format!("timer:{s}"))),
                None => Item::new(format!("{ID}:timer"), "Start a timer", "Type a time like 5m, 1h30m tea or at 16:30", Icon::sym("hourglass_top"), Action::SetQuery("timer ".into())),
            };
            out.push(item.score(TRIGGER_SCORE));
            return true;
        }
        false
    }

    /// Fixed commands found by name: Pomodoro, stopwatch, timer reset.
    fn fixed(cfg: &Config) -> Vec<(Item, &'static [&'static str])> {
        let focus_min = cfg.pomodoro.focus_min;
        vec![
            (
                Item::new(format!("{ID}:pomodoro"), "Start a focus session", widget_note(cfg, Kind::Pomodoro, &format!("Pomodoro · {focus_min} min focus")), Icon::sym("timer"), Action::call(ID, "pomodoro:start")),
                &["Pomodoro", "Focus session", "Start pomodoro"],
            ),
            (Item::new(format!("{ID}:pomodoro-reset"), "Reset Pomodoro", widget_note(cfg, Kind::Pomodoro, "Back to the first focus round"), Icon::sym("restart_alt"), Action::confirm("Reset Pomodoro?", Action::call(ID, "pomodoro:reset"))), &["Stop pomodoro"]),
            (
                Item::new(format!("{ID}:stopwatch"), "Start or pause the stopwatch", widget_note(cfg, Kind::Stopwatch, "Stopwatch"), Icon::sym("avg_pace"), Action::call(ID, "stopwatch:toggle")),
                &["Stopwatch", "Start stopwatch", "Pause stopwatch"],
            ),
            (Item::new(format!("{ID}:stopwatch-reset"), "Reset the stopwatch", widget_note(cfg, Kind::Stopwatch, "Clears the time and laps"), Icon::sym("restart_alt"), Action::confirm("Reset the stopwatch and its laps?", Action::call(ID, "stopwatch:reset"))), &["Reset stopwatch"]),
            (Item::new(format!("{ID}:timer-reset"), "Reset the timer", widget_note(cfg, Kind::Timer, "Timer"), Icon::sym("restart_alt"), Action::confirm("Reset the timer?", Action::call(ID, "timer:reset"))), &["Stop timer", "Cancel timer"]),
        ]
    }
}

impl Provider for Productivity {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Productivity"
    }

    fn icon(&self) -> &'static str {
        "checklist"
    }

    fn warm(&mut self) {
        model::reload();
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope == Some(ID);
        if self.triggered(&q.text, cx, limit, out) {
            return;
        }
        for (item, also) in Self::fixed(cx.cfg) {
            let names: Vec<&str> = std::iter::once(item.title.as_str()).chain(also.iter().copied()).collect();
            if let Some(s) = strong(&q.text, scoped, &names) {
                out.push(item.score(s).learn());
            }
        }
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope == Some(ID) {
            self.todo_items(cx, "", 0, limit, out);
            self.query(q, cx, limit, out);
        }
    }

    fn act(&mut self, op: &str, cx: &Cx) -> Done {
        let Some((what, arg)) = op.split_once(':') else { return Done::Close };
        match what {
            "add" | "add-typed" => {
                let new = if what == "add" { parse::parse(arg, wall(cx.now), parse::day_first(), Skip::default()) } else { arg.into() };
                let (added, trouble) = model::edit(|l| model::add(l, new, cx.now));
                if let Some(message) = trouble {
                    alert(message);
                } else if !added {
                    alert("The list is full. Clear completed tasks first.");
                }
            }
            "toggle" | "delete" => {
                let Ok(id) = arg.parse::<u64>() else { return Done::Close };
                let (_, trouble) = model::edit(|l| if what == "toggle" { model::toggle(l, id, wall(cx.now)) } else { model::remove(l, id) });
                if let Some(message) = trouble {
                    alert(message);
                }
                return Done::Refresh;
            }
            "note" => save_note(arg.to_string()),
            "timer-line" => {
                if let Some((ms, name, at_time)) = service::parse_line(arg, chrono::Local::now()) {
                    show_widget(cx.cfg, Kind::Timer);
                    app::defer(move || service::start_or_say(ms, &name, at_time));
                }
            }
            "timer" if arg == "reset" => focus::send(Kind::Timer, Cmd::Reset),
            "timer" => {
                if let Some(s) = arg.parse::<u64>().ok().filter(|s| *s > 0 && *s <= MAX_TIMER_SECS) {
                    command(cx.cfg, Kind::Timer, Cmd::Timer(Duration::from_secs(s)));
                }
            }
            "pomodoro" if arg == "start" => command(cx.cfg, Kind::Pomodoro, Cmd::Focus),
            "pomodoro" => focus::send(Kind::Pomodoro, Cmd::Reset),
            "stopwatch" if arg == "toggle" => command(cx.cfg, Kind::Stopwatch, Cmd::Toggle),
            "stopwatch" => focus::send(Kind::Stopwatch, Cmd::Reset),
            _ => {}
        }
        Done::Close
    }
}

fn alert(message: &str) {
    crate::events::post(crate::events::Event::Alert { title: "Todos", message: message.into(), icon: "warning" });
}

/// Writes `text` as a new note on a worker, then has the Notes widget re-list the folder.
fn save_note(text: String) {
    let now = chrono::Local::now();
    let _ = std::thread::Builder::new().name("suidock-bar-note".into()).spawn(move || {
        let name = notes::new_name(now, &notes::list_notes());
        if notes::write_note(&name, &text) {
            notes::spawn_list();
        } else {
            crate::log("command bar: could not save a note");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("5m"), Some(300));
        assert_eq!(parse_duration("90s"), Some(90));
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("1h 30 min"), Some(5400));
        assert_eq!(parse_duration("2 minutes"), Some(120));
        assert_eq!(parse_duration("1:30"), Some(90));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("25"), Some(1500));
        assert_eq!(parse_duration("10H"), Some(36_000));
    }

    #[test]
    fn bad_durations_rejected() {
        for t in ["", "0", "0m", "abc", "5x", "m5", "1:60", "1:", ":30", "1:2:3:4", "30m1h", "5m5m", "11h", "99999999999999999999", "-5"] {
            assert_eq!(parse_duration(t), None, "{t:?}");
        }
    }

    #[test]
    fn durations_format() {
        assert_eq!(fmt_duration(300), "5 min");
        assert_eq!(fmt_duration(90), "1 min 30 s");
        assert_eq!(fmt_duration(5400), "1 h 30 min");
        assert_eq!(fmt_duration(45), "45 s");
        assert_eq!(fmt_duration(3600), "1 h");
    }

    #[test]
    fn shown_follows_profile() {
        let mut c = Config::default();
        assert!(shown(&c, Kind::Pomodoro));
        assert!(!shown(&c, Kind::Timer));
        c.profile = Profile::Work;
        assert!(shown(&c, Kind::Todos));
        assert!(!shown(&c, Kind::Volume));
        assert!(widget_note(&c, Kind::Timer, "x").contains("Work profile"));
    }

    #[test]
    fn triggers_score_high() {
        let (store, opts, ready) = super::super::tests::cx_parts();
        let cfg = Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        model::seed(vec![Todo { id: 1, text: "Buy milk".into(), ..Todo::default() }, Todo { id: 2, text: "Old".into(), done: true, ..Todo::default() }]);
        let mut p = Productivity;
        let run = |p: &mut Productivity, text: &str| {
            let mut out = Vec::new();
            p.query(&Query { raw: text.into(), text: text.into(), scope: None }, &cx, 8, &mut out);
            out
        };
        let out = run(&mut p, "todo call bob");
        assert_eq!(out[0].title, "Add todo: call bob");
        assert!(out[0].score >= 9_000);
        let out = run(&mut p, "todo call bob tomorrow !high");
        assert_eq!(out[0].title, "Add todo: call bob");
        assert!(out[0].subtitle.ends_with("High priority"), "{}", out[0].subtitle);
        let out = run(&mut p, "todos");
        assert_eq!(out.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["Buy milk"]);
        assert!(out[0].score >= 9_000);
        assert_eq!(run(&mut p, "timer 5m")[0].title, "Start a 5 min timer");
        assert_eq!(run(&mut p, "timer")[0].title, "Start a 10 min timer");
        assert_eq!(run(&mut p, "pomodoro")[0].title, "Start a focus session");
        assert!(run(&mut p, "p").is_empty());
        assert!(run(&mut p, "todolist").is_empty());
    }
}
