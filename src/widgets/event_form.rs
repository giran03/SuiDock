//! The calendar popup's form for adding or changing one of the user's own events.
//!
//! Tab moves between the fields, arrows change the focused one, Enter saves and Esc cancels.
//! It takes the grid's place, so the popup stays small.

use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP};

use super::calendar::{Event, Repeat, MAX_PLACE, MAX_SUMMARY};
use super::reminders::clock_time;
use super::ui::{self, SegPill, TextField};
use super::{Env, Mods};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};

const ROW_H: f32 = 28.0;
const FIELD_H: f32 = 32.0;
const GAP: f32 = 6.0;
/// Minutes per step of a time, and with Shift.
const STEP: i64 = 15;
const FINE: i64 = 1;
const LAST_MINUTE: i64 = 24 * 60 - 1;
const REPEATS: [(Repeat, &str); 5] = [(Repeat::None, "Never"), (Repeat::Daily, "Day"), (Repeat::Weekly, "Week"), (Repeat::Monthly, "Month"), (Repeat::Yearly, "Year")];
const REMINDERS: [(Option<u32>, &str); 7] = [
    (None, "No reminder"),
    (Some(0), "At start"),
    (Some(5), "5 min before"),
    (Some(10), "10 min before"),
    (Some(30), "30 min before"),
    (Some(60), "1 hour before"),
    (Some(1440), "1 day before"),
];
const NEW_REMINDER: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Title,
    AllDay,
    Date,
    Start,
    End,
    Place,
    Repeat,
    Remind,
    Delete,
    Cancel,
    Save,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Redraw,
    Save,
    Cancel,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    /// A field's own area.
    At(Field),
    Less(Field),
    More(Field),
    Segment(usize),
}

pub struct Form {
    /// The event being changed; its series settings are kept.
    base: Option<Event>,
    pub title: TextField,
    place: TextField,
    date: NaiveDate,
    all_day: bool,
    /// Minutes after midnight.
    start: i64,
    end: i64,
    repeat: usize,
    remind: usize,
    focus: Field,
    hover: Option<Hit>,
    /// "Delete" was clicked once and asks to be clicked again.
    armed: bool,
    pub error: Option<&'static str>,
}

fn minutes(t: NaiveDateTime) -> i64 {
    i64::from(t.hour() * 60 + t.minute())
}

fn field(multiline: bool, max: usize, text: &str) -> TextField {
    let mut f = TextField::new(multiline);
    f.max_len = max;
    f.set(text);
    f
}

impl Form {
    /// A new event on `date`: the next full hour today, else 9:00, for an hour.
    pub fn new(date: NaiveDate, now: NaiveDateTime) -> Self {
        let start = if date == now.date() { i64::from((now.hour() + 1).min(23)) * 60 } else { 9 * 60 };
        Form {
            base: None,
            title: field(false, MAX_SUMMARY, ""),
            place: field(false, MAX_PLACE, ""),
            date,
            all_day: false,
            start,
            end: (start + 60).min(LAST_MINUTE),
            repeat: 0,
            remind: NEW_REMINDER,
            focus: Field::Title,
            hover: None,
            armed: false,
            error: None,
        }
    }

    pub fn edit(e: Event) -> Self {
        let end = if e.end.date() > e.start.date() { LAST_MINUTE } else { minutes(e.end) };
        Form {
            title: field(false, MAX_SUMMARY, &e.summary),
            place: field(false, MAX_PLACE, &e.location),
            date: e.start.date(),
            all_day: e.all_day,
            start: if e.all_day { 9 * 60 } else { minutes(e.start) },
            end: if e.all_day { 10 * 60 } else { end },
            repeat: REPEATS.iter().position(|r| r.0 == e.repeat).unwrap_or(0),
            remind: REMINDERS.iter().position(|r| r.0 == e.remind).unwrap_or(NEW_REMINDER),
            focus: Field::Title,
            hover: None,
            armed: false,
            error: None,
            base: Some(e),
        }
    }

    /// The id of the event being changed, 0 for a new one.
    pub fn id(&self) -> u64 {
        self.base.as_ref().map_or(0, |e| e.id)
    }

    /// The event as filled in, or what is wrong with it.
    pub fn build(&self) -> Result<Event, &'static str> {
        let summary = self.title.text.trim().to_string();
        if summary.is_empty() {
            return Err("Give the event a title.");
        }
        if !self.all_day && self.end < self.start {
            return Err("The end is before the start.");
        }
        let at = |day: NaiveDate, m: i64| day.and_time(NaiveTime::MIN) + Duration::minutes(m);
        let (start, end) = if self.all_day {
            let start = at(self.date, 0);
            (start, start.checked_add_signed(Duration::days(1)).ok_or("That date is out of range.")?)
        } else {
            (at(self.date, self.start), at(self.date, self.end))
        };
        let repeat = REPEATS[self.repeat].0;
        let mut e = self.base.clone().unwrap_or(Event {
            start,
            end,
            all_day: false,
            summary: String::new(),
            repeat: Repeat::None,
            interval: 1,
            count: None,
            until: None,
            byday: Vec::new(),
            exdates: Vec::new(),
            own: true,
            id: 0,
            location: String::new(),
            link: String::new(),
            remind: None,
        });
        if e.repeat != repeat {
            e.exdates.clear();
        }
        (e.start, e.end, e.all_day, e.repeat) = (start, end, self.all_day, repeat);
        e.summary = summary;
        e.location = self.place.text.trim().to_string();
        e.remind = REMINDERS[self.remind].0;
        Ok(e)
    }

    /// The fields shown, in Tab order, with their tops and heights.
    fn layout(&self) -> Vec<(Field, f32, f32)> {
        let mut out = Vec::new();
        let mut y = 26.0;
        let mut put = |f: Field, h: f32| {
            out.push((f, y, h));
            y += h + GAP;
        };
        put(Field::Title, FIELD_H);
        put(Field::AllDay, ROW_H);
        put(Field::Date, ROW_H);
        if !self.all_day {
            put(Field::Start, ROW_H);
            put(Field::End, ROW_H);
        }
        put(Field::Place, FIELD_H);
        // Room for the label over the segments.
        put(Field::Repeat, ROW_H + 18.0);
        put(Field::Remind, ROW_H);
        out
    }

    fn buttons_top(&self) -> f32 {
        let below = self.layout().last().map_or(0.0, |&(_, y, h)| y + h);
        below + if self.error.is_some() || self.all_day { 22.0 } else { 8.0 }
    }

    pub fn height(&self) -> f32 {
        self.buttons_top() + FIELD_H + 12.0
    }

    fn rect(&self, area: Rect, f: Field) -> Option<Rect> {
        let top = area.y + self.buttons_top();
        let save = Rect::new(area.right() - 80.0, top, 80.0, FIELD_H);
        match f {
            Field::Save => Some(save),
            Field::Cancel => Some(Rect::new(save.x - 86.0, top, 80.0, FIELD_H)),
            Field::Delete => self.base.is_some().then(|| Rect::new(area.x, top, 92.0, FIELD_H)),
            _ => self.layout().into_iter().find(|l| l.0 == f).map(|(_, y, h)| Rect::new(area.x, area.y + y, area.w, h)),
        }
    }

    fn order(&self) -> Vec<Field> {
        let mut v: Vec<Field> = self.layout().into_iter().map(|l| l.0).collect();
        if self.base.is_some() {
            v.push(Field::Delete);
        }
        v.extend([Field::Cancel, Field::Save]);
        v
    }

    /// The minus and plus buttons of a stepper row.
    fn steps(r: Rect) -> (Rect, Rect) {
        let more = Rect::new(r.right() - 26.0, r.y + 2.0, 24.0, 24.0);
        (Rect::new(more.x - 136.0, more.y, 24.0, 24.0), more)
    }

    fn segments(r: Rect) -> Rect {
        Rect::new(r.x, r.y + 18.0, r.w, ROW_H)
    }

    fn hit(&self, at: Pt, area: Rect) -> Option<Hit> {
        let f = self.order().into_iter().find(|&f| self.rect(area, f).is_some_and(|r| r.contains(at)))?;
        let r = self.rect(area, f)?;
        Some(match f {
            Field::Date | Field::Start | Field::End | Field::Remind => {
                let (less, more) = Self::steps(r);
                if less.contains(at) {
                    Hit::Less(f)
                } else if more.contains(at) {
                    Hit::More(f)
                } else {
                    Hit::At(f)
                }
            }
            Field::Repeat => ui::segmented_hit(Self::segments(r), REPEATS.len(), at).map_or(Hit::At(f), Hit::Segment),
            _ => Hit::At(f),
        })
    }

    /// Steps the value of `f` by `by` (-1 or 1).
    fn step(&mut self, f: Field, by: i64, fine: bool) {
        let minute = by * if fine { FINE } else { STEP };
        let cycle = |i: usize, n: usize| (i as i64 + by).clamp(0, n as i64 - 1) as usize;
        match f {
            Field::AllDay => self.all_day = !self.all_day,
            Field::Date => {
                if let Some(d) = self.date.checked_add_signed(Duration::days(by)) {
                    self.date = d;
                }
            }
            // The end moves along, keeping the length.
            Field::Start => {
                let length = (self.end - self.start).max(0);
                self.start = (self.start + minute).clamp(0, LAST_MINUTE);
                self.end = (self.start + length).min(LAST_MINUTE);
            }
            Field::End => self.end = (self.end + minute).clamp(0, LAST_MINUTE),
            Field::Repeat => self.repeat = cycle(self.repeat, REPEATS.len()),
            Field::Remind => self.remind = cycle(self.remind, REMINDERS.len()),
            _ => return,
        }
        self.error = None;
    }

    fn press(&mut self, f: Field) -> Action {
        match f {
            Field::Cancel => Action::Cancel,
            Field::Delete if self.armed => Action::Delete,
            Field::Delete => {
                self.armed = true;
                Action::Redraw
            }
            _ => Action::Save,
        }
    }

    fn text_field(&mut self) -> Option<&mut TextField> {
        match self.focus {
            Field::Title => Some(&mut self.title),
            Field::Place => Some(&mut self.place),
            _ => None,
        }
    }

    pub fn key(&mut self, vk: u16, mods: Mods) -> Action {
        if vk == VK_ESCAPE.0 {
            return Action::Cancel;
        }
        if vk == VK_RETURN.0 {
            return self.press(self.focus);
        }
        if vk == VK_SHIFT.0 {
            return Action::None;
        }
        if vk == VK_TAB.0 {
            let order = self.order();
            let at = order.iter().position(|&f| f == self.focus).unwrap_or(0);
            let next = if mods.shift { at + order.len() - 1 } else { at + 1 };
            self.focus = order[next % order.len()];
            self.armed = false;
            return Action::Redraw;
        }
        let focus = self.focus;
        if let Some(t) = self.text_field() {
            return if t.key(vk, mods) { Action::Redraw } else { Action::None };
        }
        let by = if vk == VK_RIGHT.0 || vk == VK_UP.0 {
            1
        } else if vk == VK_LEFT.0 || vk == VK_DOWN.0 {
            -1
        } else if vk == VK_SPACE.0 && focus == Field::AllDay {
            1
        } else {
            return Action::None;
        };
        self.step(focus, by, mods.shift);
        Action::Redraw
    }

    pub fn char(&mut self, c: char) -> bool {
        let changed = self.text_field().is_some_and(|t| t.char(c));
        if changed {
            self.error = None;
        }
        changed
    }

    pub fn click(&mut self, at: Pt, area: Rect, env: &Env) -> Action {
        let Some(hit) = self.hit(at, area) else { return Action::None };
        let armed = std::mem::take(&mut self.armed);
        match hit {
            Hit::Less(f) => {
                self.focus = f;
                self.step(f, -1, false);
            }
            Hit::More(f) => {
                self.focus = f;
                self.step(f, 1, false);
            }
            Hit::Segment(i) => {
                self.focus = Field::Repeat;
                self.repeat = i;
            }
            Hit::At(f @ (Field::Save | Field::Cancel | Field::Delete)) => {
                self.armed = armed;
                return self.press(f);
            }
            Hit::At(f) => {
                self.focus = f;
                if f == Field::AllDay {
                    self.step(f, 1, false);
                }
                let r = self.rect(area, f);
                if let (Some(t), Some(r)) = (self.text_field(), r) {
                    let i = t.index_at(r, at.x, |s| env.measure(s, Font::Text, ui::BODY, 400));
                    t.move_to(i, false);
                }
            }
        }
        Action::Redraw
    }

    pub fn hover(&mut self, at: Option<Pt>, area: Rect) -> bool {
        let hit = at.and_then(|p| self.hit(p, area));
        let changed = hit != self.hover;
        self.hover = hit;
        changed
    }

    /// The wheel changes the stepper under the pointer.
    pub fn wheel(&mut self, delta: f32, at: Pt, area: Rect) -> bool {
        let Some(Hit::At(f) | Hit::Less(f) | Hit::More(f)) = self.hit(at, area) else { return false };
        if !matches!(f, Field::Date | Field::Start | Field::End | Field::Remind) {
            return false;
        }
        self.step(f, if delta > 0.0 { 1 } else { -1 }, false);
        true
    }

    pub fn draw(&self, cv: &Canvas, area: Rect, env: &Env) {
        let t = env.t;
        let heading = match &self.base {
            None => "New event",
            Some(e) if e.repeat != Repeat::None => "Edit event, all repeats",
            Some(_) => "Edit event",
        };
        ui::caption(cv, Rect::new(area.x, area.y + 2.0, area.w, 20.0), heading, env);
        let time = |m: i64| clock_time(self.date.and_time(NaiveTime::MIN) + Duration::minutes(m), env.cfg.clock_24h);
        let stepper = |r: Rect, f: Field, label: &str, value: &str| {
            let (less, more) = Self::steps(r);
            cv.text(label, Rect::new(r.x + 4.0, r.y, 80.0, r.h), ui::BODY, 400, t.text, Align::Leading);
            cv.text(value, Rect::new(less.right(), r.y, more.x - less.right(), r.h), ui::BODY, 500, t.text, Align::Center);
            ui::icon_button(cv, less, if f == Field::Remind || f == Field::Date { "chevron_left" } else { "remove" }, false, self.hover == Some(Hit::Less(f)), env);
            ui::icon_button(cv, more, if f == Field::Remind || f == Field::Date { "chevron_right" } else { "add" }, false, self.hover == Some(Hit::More(f)), env);
        };
        for f in self.order() {
            let Some(r) = self.rect(area, f) else { continue };
            let focused = self.focus == f;
            let hovered = self.hover == Some(Hit::At(f));
            match f {
                Field::Title => self.title.draw(cv, r, "Title", focused, env),
                Field::Place => self.place.draw(cv, r, "Location or link (optional)", focused, env),
                Field::AllDay => {
                    cv.text("All day", Rect::new(r.x + 4.0, r.y, 80.0, r.h), ui::BODY, 400, t.text, Align::Leading);
                    ui::toggle(cv, Rect { w: r.w - 2.0, ..r }, self.all_day, env);
                }
                Field::Date => stepper(r, f, "Date", &self.date.format("%a %-d %b %Y").to_string()),
                Field::Start => stepper(r, f, "Starts", &time(self.start)),
                Field::End => stepper(r, f, "Ends", &time(self.end)),
                Field::Remind => stepper(r, f, "Remind", REMINDERS[self.remind].1),
                Field::Repeat => {
                    ui::caption(cv, Rect::new(r.x + 4.0, r.y, r.w, 16.0), "Repeat", env);
                    let over = match self.hover {
                        Some(Hit::Segment(i)) => Some(i),
                        _ => None,
                    };
                    ui::segmented(cv, Self::segments(r), &REPEATS.map(|r| r.1), Some(SegPill::at(self.repeat, None, env)), over, env);
                }
                Field::Delete => ui::button(cv, r, if self.armed { "Confirm" } else { "Delete" }, Some("delete"), false, hovered, env),
                Field::Cancel => ui::button(cv, r, "Cancel", None, false, hovered, env),
                Field::Save => ui::button(cv, r, "Save", None, true, hovered, env),
            }
            // The text fields show their own focus.
            if focused && !matches!(f, Field::Title | Field::Place) {
                let ring = if f == Field::Repeat { Self::segments(r) } else { r };
                let radius = if matches!(f, Field::Delete | Field::Cancel | Field::Save) { ring.h / 2.0 } else { crate::theme::RADIUS_SM };
                cv.stroke_rrect(ring, radius, t.accent, 1.5);
            }
        }
        let note = Rect::new(area.x + 4.0, area.y + self.buttons_top() - 20.0, area.w - 4.0, 18.0);
        if let Some(why) = self.error {
            cv.text(why, note, ui::SMALL, 500, t.danger, Align::Leading);
        } else if self.all_day {
            cv.text("All-day reminders count from 9:00.", note, ui::SMALL, 400, t.text3, Align::Leading);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 25).unwrap()
    }

    fn form() -> Form {
        let mut f = Form::new(day(), day().and_hms_opt(13, 20, 0).unwrap());
        f.title.set("  Standup ");
        f
    }

    #[test]
    fn new_events_start_at_the_next_hour() {
        let e = form().build().unwrap();
        assert_eq!((e.summary.as_str(), e.start, e.end), ("Standup", day().and_hms_opt(14, 0, 0).unwrap(), day().and_hms_opt(15, 0, 0).unwrap()));
        assert!(e.own && e.id == 0 && e.remind == Some(10) && e.repeat == Repeat::None);
        let other = Form::new(day().succ_opt().unwrap(), day().and_hms_opt(23, 50, 0).unwrap());
        assert_eq!(other.start, 9 * 60);
        assert_eq!(Form::new(day(), day().and_hms_opt(23, 50, 0).unwrap()).end, LAST_MINUTE);
    }

    #[test]
    fn a_title_and_an_end_after_the_start_are_needed() {
        let mut f = form();
        f.title.set("   ");
        assert!(f.build().is_err());
        let mut f = form();
        f.end = f.start - 1;
        assert!(f.build().is_err());
        f.all_day = true;
        let e = f.build().unwrap();
        assert_eq!((e.start, e.end - e.start), (day().and_time(NaiveTime::MIN), Duration::days(1)));
    }

    #[test]
    fn steps_keep_the_length_and_stay_in_the_day() {
        let mut f = form();
        f.step(Field::Start, 1, false);
        assert_eq!((f.start, f.end), (855, 915));
        f.step(Field::End, -1, true);
        assert_eq!(f.end, 914);
        for _ in 0..100 {
            f.step(Field::Start, 1, false);
        }
        assert_eq!((f.start, f.end), (LAST_MINUTE, LAST_MINUTE));
        for _ in 0..9 {
            f.step(Field::Repeat, 1, false);
            f.step(Field::Remind, -1, false);
        }
        assert_eq!((f.repeat, f.remind), (4, 0));
    }

    #[test]
    fn editing_keeps_the_id_and_series_settings() {
        let mut saved = form().build().unwrap();
        (saved.id, saved.repeat, saved.interval, saved.location) = (7, Repeat::Weekly, 2, "Room".into());
        let f = Form::edit(saved.clone());
        assert_eq!((f.id(), f.build().unwrap()), (7, saved));
    }

    #[test]
    fn keys_move_save_and_cancel() {
        let mods = |shift| Mods { shift, ctrl: false };
        let mut f = form();
        assert_eq!(f.key(VK_RETURN.0, mods(false)), Action::Save);
        assert_eq!(f.key(VK_ESCAPE.0, mods(false)), Action::Cancel);
        f.key(VK_TAB.0, mods(false));
        assert_eq!(f.focus, Field::AllDay);
        f.key(VK_SPACE.0, mods(false));
        assert!(f.all_day && !f.order().contains(&Field::Start));
        f.key(VK_TAB.0, mods(true));
        f.key(VK_TAB.0, mods(true));
        assert_eq!(f.focus, Field::Save, "Shift+Tab wraps");
        assert!(!f.order().contains(&Field::Delete), "a new event has nothing to delete");

        let mut f = Form::edit(f.build().unwrap());
        f.focus = Field::Delete;
        assert_eq!(f.key(VK_RETURN.0, mods(false)), Action::Redraw, "asks first");
        assert_eq!(f.key(VK_RETURN.0, mods(false)), Action::Delete);
    }

    #[test]
    fn what_is_drawn_is_what_is_hit() {
        let mut f = form();
        let area = Rect::new(16.0, 72.0, 268.0, f.height());
        for field in f.order() {
            let r = f.rect(area, field).unwrap();
            assert!(r.bottom() <= area.bottom(), "{field:?} fits");
            if matches!(field, Field::Date | Field::Start | Field::End | Field::Remind) {
                let (less, more) = Form::steps(r);
                assert_eq!(f.hit(Pt { x: less.cx(), y: less.cy() }, area), Some(Hit::Less(field)));
                assert_eq!(f.hit(Pt { x: more.cx(), y: more.cy() }, area), Some(Hit::More(field)));
            }
        }
        let seg = Form::segments(f.rect(area, Field::Repeat).unwrap());
        assert_eq!(f.hit(Pt { x: seg.right() - 10.0, y: seg.cy() }, area), Some(Hit::Segment(4)));
        f.all_day = true;
        assert!(f.height() < area.h);
    }
}
