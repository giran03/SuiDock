//! Each widget's own settings: the rows of its popup and of the "Widget settings" page,
//! and what a pick or a switch there stores. Related switches share a row of chips, related
//! actions a row of buttons, and rows under a switch that is off are left out unless a
//! search is looking through them.

use super::*;
use crate::widgets::focus::style;
use crate::widgets::{reading, screentime, WHEEL_STEPS};

const POLL_SECS: [u32; 4] = [1, 2, 5, 10];
/// Focus, short break and long break minutes, and the rounds before a long break.
const POMODOROS: [(u32, u32, u32, u32); 3] = [(25, 5, 15, 4), (50, 10, 20, 3), (90, 20, 30, 2)];
const MEDIA_WIDTHS: [f32; 4] = [140.0, 200.0, 280.0, 340.0];
const ALERTS: [f32; 4] = [0.0, 70.0, 85.0, 95.0];
const FILE_ITEMS: [usize; 3] = [5, 15, 30];
const CLOCK_CLICKS: [crate::widgets::focus::ClickAction; 2] = [crate::widgets::focus::ClickAction::StartPause, crate::widgets::focus::ClickAction::Popup];
/// Focus rounds a day; 0 for no goal.
const GOALS: [u32; 5] = [0, 4, 6, 8, 10];
/// Screen time limits in minutes; 0 for none.
const SCREEN_LIMITS: [u32; 6] = [0, 120, 240, 360, 480, 600];
const TIMER_MINUTES: [u32; 4] = [5, 10, 25, 45];

/// A row of common values for one setting. Its last choice, Custom, brings out the sliders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Preset {
    Pomodoro,
    MediaWidth,
    Alert(Kind),
    FileItems(Kind),
    Timer,
}

impl Preset {
    pub fn labels(self) -> &'static [&'static str] {
        match self {
            Preset::Pomodoro => &["25 / 5", "50 / 10", "90 / 20", "Custom"],
            Preset::MediaWidth => &["Narrow", "Medium", "Wide", "Max", "Custom"],
            Preset::Alert(_) => &["Off", "70", "85", "95", "Custom"],
            Preset::FileItems(_) => &["5", "15", "30", "Custom"],
            Preset::Timer => &["5m", "10m", "25m", "45m", "Custom"],
        }
    }

    pub fn custom(self) -> usize {
        self.labels().len() - 1
    }

    /// The preset the settings now match, if any.
    pub fn matching(self, c: &Config) -> Option<usize> {
        match self {
            Preset::Pomodoro => {
                let p = &c.pomodoro;
                POMODOROS.iter().position(|&v| v == (p.focus_min, p.short_break_min, p.long_break_min, p.rounds_before_long))
            }
            Preset::MediaWidth => {
                let w = c.opt::<crate::widgets::media::Opts>(Kind::NowPlaying.id()).clamped_max_width();
                MEDIA_WIDTHS.iter().position(|&v| (v - w).abs() < 0.5)
            }
            Preset::Alert(k) => {
                let v = c.opt::<crate::widgets::monitors::Opts>(k.id()).warn_threshold;
                ALERTS.iter().position(|&a| (a - v).abs() < 0.5)
            }
            Preset::FileItems(k) => {
                let n = c.opt::<crate::widgets::files::Opts>(k.id()).clamped_max();
                FILE_ITEMS.iter().position(|&v| v == n)
            }
            Preset::Timer => TIMER_MINUTES.iter().position(|&v| v == c.timer_minutes),
        }
    }

    /// Stores preset `i`. Custom, and anything past it, stores nothing.
    pub fn apply(self, c: &mut Config, i: usize) {
        if i >= self.custom() {
            return;
        }
        match self {
            Preset::Pomodoro => {
                let p = &mut c.pomodoro;
                (p.focus_min, p.short_break_min, p.long_break_min, p.rounds_before_long) = POMODOROS[i];
            }
            Preset::MediaWidth => {
                let mut o: crate::widgets::media::Opts = c.opt(Kind::NowPlaying.id());
                o.max_width = MEDIA_WIDTHS[i];
                c.set_opt(Kind::NowPlaying.id(), &o);
            }
            Preset::Alert(k) => {
                let mut o: crate::widgets::monitors::Opts = c.opt(k.id());
                o.warn_threshold = ALERTS[i];
                c.set_opt(k.id(), &o);
            }
            Preset::FileItems(k) => {
                let mut o: crate::widgets::files::Opts = c.opt(k.id());
                o.max_items = FILE_ITEMS[i];
                c.set_opt(k.id(), &o);
            }
            Preset::Timer => c.timer_minutes = TIMER_MINUTES[i],
        }
    }

    /// The preset whose sliders include `id`.
    pub fn of_slider(id: Id) -> Option<Preset> {
        match id {
            Id::PomodoroFocus | Id::PomodoroShort | Id::PomodoroLong | Id::PomodoroRounds => Some(Preset::Pomodoro),
            Id::MediaMaxWidth => Some(Preset::MediaWidth),
            Id::MonitorWarnThreshold(k) => Some(Preset::Alert(k)),
            Id::FilesMaxItems(k) => Some(Preset::FileItems(k)),
            Id::TimerMinutes => Some(Preset::Timer),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn all() -> Vec<Preset> {
        let mut out = vec![Preset::Pomodoro, Preset::MediaWidth, Preset::Timer];
        out.extend([Kind::Cpu, Kind::Ram, Kind::Storage, Kind::Temperature].map(Preset::Alert));
        out.extend([Kind::Downloads, Kind::Screenshots, Kind::Recent, Kind::Stack].map(Preset::FileItems));
        out
    }
}

/// Stores a pick from the rows of [`reading_rows`]: style, icon, color and layout.
fn set_reading(row: u8, i: usize, look: &mut reading::Look) {
    match row {
        0 => look.style = reading::STYLES[i.min(reading::STYLES.len() - 1)],
        1 => look.icon = i as u8,
        2 => look.color = reading::INKS[i.min(reading::INKS.len() - 1)],
        _ => look.vertical = i == 1,
    }
}

/// The looks of an icon-and-value widget, in slots `base` to `base + 3`.
fn reading_rows(b: &mut Builder, k: Kind, base: u8, look: reading::Look, icons: Vec<&'static str>) {
    let at = |row| Some(Id::WidgetOptSeg(k, base + row));
    b.row(ROW_H, "Style", Some("Ring fills as the value goes"), Ctl::Seg(vec!["Icon", "Text", "2-line", "Pill", "Ring"], pos(&reading::STYLES, &look.style)), at(0));
    b.row(ROW_H, "Icon", None, Ctl::Seg(icons, Some(usize::from(look.icon))), at(1));
    b.row(ROW_H, "Color", None, Ctl::Seg(vec!["Default", "Accent", "Green", "Red"], pos(&reading::INKS, &look.color)), at(2));
    b.row(ROW_H, "Layout", Some("Vertical puts the value under the icon, on taller bars"), Ctl::Seg(vec!["Horizontal", "Vertical"], Some(usize::from(look.vertical))), at(3));
}

/// Stores a pick from the rows of [`look_rows`], which sit in slots 3 to 6.
fn set_look(slot: u8, i: usize, button: &mut style::ButtonLook, time: &mut style::TimeLook, tone: &mut style::Tone, vertical: &mut bool) {
    match slot {
        3 => *button = style::BUTTONS[i.min(style::BUTTONS.len() - 1)],
        4 => *time = style::TIMES[i.min(style::TIMES.len() - 1)],
        5 => *tone = style::TONES[i.min(style::TONES.len() - 1)],
        _ => *vertical = i == 1,
    }
}

/// The button, time, color and layout of the Pomodoro, Timer and Stopwatch.
fn look_rows(b: &mut Builder, k: Kind, (button, time, tone, vertical): (style::ButtonLook, style::TimeLook, style::Tone, bool), color_hint: &'static str) {
    b.row(ROW_H, "Button", Some("How the button and its progress look"), Ctl::Seg(vec!["Ring", "Solid", "Tile", "Icon"], pos(&style::BUTTONS, &button)), Some(Id::WidgetOptSeg(k, 3)));
    b.row(ROW_H, "Time style", None, Ctl::Seg(vec!["Mono", "Plain", "Large", "2-line", "Flip"], pos(&style::TIMES, &time)), Some(Id::WidgetOptSeg(k, 4)));
    b.row(ROW_H, "Color", Some(color_hint), Ctl::Seg(vec!["Accent", "Tomato", "Text"], pos(&style::TONES, &tone)), Some(Id::WidgetOptSeg(k, 5)));
    b.row(ROW_H, "Layout", Some("Vertical puts the time under the button"), Ctl::Seg(vec!["Horizontal", "Vertical"], Some(usize::from(vertical))), Some(Id::WidgetOptSeg(k, 6)));
}

pub(super) fn apply_widget_seg(c: &mut Config, k: Kind, slot: u8, i: usize) {
    match (k, slot) {
        (Kind::ScreenTime, 0..=5) => {
            let mut o: screentime::ScreenOpts = c.opt(k.id());
            match slot {
                0..=3 => set_reading(slot, i, &mut o.look),
                4 => o.format = screentime::FORMATS[i.min(screentime::FORMATS.len() - 1)],
                _ => o.limit = SCREEN_LIMITS[i.min(SCREEN_LIMITS.len() - 1)],
            }
            return c.set_opt(k.id(), &o);
        }
        (Kind::SunTimes, 1..=4) => {
            let mut o: crate::widgets::sun::SunCfg = c.opt(k.id());
            set_reading(slot - 1, i, &mut o.look);
            return c.set_opt(k.id(), &o);
        }
        (Kind::Timeline, 0..=4) => {
            let mut o: screentime::TimelineCfg = c.opt(k.id());
            match slot {
                0 => o.style = screentime::TIMELINE_STYLES[i.min(screentime::TIMELINE_STYLES.len() - 1)],
                1 => o.mono = i == 1,
                2 => o.length = i as u8,
                3 => o.thickness = i as u8,
                _ => o.active_only = i == 1,
            }
            return c.set_opt(k.id(), &o);
        }
        _ => {}
    }
    match (k, slot) {
        (Kind::SunTimes, 0) => {
            let mut o: crate::widgets::sun::SunCfg = c.opt(k.id());
            o.auto = Some(i == 0);
            // Typing starts from the time zone's city rather than from 0, 0.
            if i == 1 && !o.set {
                if let Some(city) = crate::sensors::location::time_zone() {
                    (o.lat, o.lon) = city.coords();
                    o.set = true;
                }
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::WorldClock, 0 | 1) => {
            use crate::widgets::worldclock::{WorldCfg, CYCLE_SECS};
            let mut o: WorldCfg = c.opt(k.id());
            if slot == 0 {
                o.cycle = i == 1;
            } else {
                o.cycle_secs = CYCLE_SECS[i.min(CYCLE_SECS.len() - 1)];
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 0) => {
            use crate::widgets::apps::{IndicatorStyle, Opts};
            let mut o: Opts = c.opt(k.id());
            o.indicator = [IndicatorStyle::Dot, IndicatorStyle::Pill, IndicatorStyle::Glow, IndicatorStyle::None][i.min(3)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 1) => {
            use crate::widgets::apps::{LabelMode, Opts};
            let mut o: Opts = c.opt(k.id());
            o.labels = [LabelMode::Never, LabelMode::Active, LabelMode::All][i.min(2)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 2) => {
            use crate::widgets::apps::{MiddleAction, Opts};
            let mut o: Opts = c.opt(k.id());
            o.middle_click = [MiddleAction::NewInstance, MiddleAction::CloseWindow][i.min(1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 3) => {
            use crate::widgets::apps::{AppSort, Opts};
            let mut o: Opts = c.opt(k.id());
            o.sort = [AppSort::Default, AppSort::Name, AppSort::Color, AppSort::RunningFirst, AppSort::Recent][i.min(4)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 5..=11) => {
            use crate::widgets::apps::{CountCorner, CountShape, CountShow, CountSize, CountStyle, IndicatorColor, Opts};
            let mut o: Opts = c.opt(k.id());
            let n = &mut o.count;
            match slot {
                5 => n.show = [CountShow::Off, CountShow::Multiple, CountShow::Always][i.min(2)],
                6 => n.style = [CountStyle::Solid, CountStyle::Soft, CountStyle::Outline][i.min(2)],
                7 => n.shape = [CountShape::Pill, CountShape::Square][i.min(1)],
                8 => n.corner = [CountCorner::TopRight, CountCorner::TopLeft, CountCorner::BottomRight, CountCorner::BottomLeft][i.min(3)],
                9 => n.size = [CountSize::Small, CountSize::Medium, CountSize::Large][i.min(2)],
                10 => n.color = [IndicatorColor::Accent, IndicatorColor::AppColor][i.min(1)],
                _ => n.cap = [9, 99][i.min(1)],
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 4) => {
            use crate::widgets::apps::{IndicatorColor, Opts};
            let mut o: Opts = c.opt(k.id());
            o.indicator_color = [IndicatorColor::Accent, IndicatorColor::AppColor][i.min(1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::NowPlaying, _) => media_settings::apply_seg(c, slot, i),
        (Kind::Cpu | Kind::Ram | Kind::Network | Kind::Storage | Kind::Temperature, 0..=7) => {
            use crate::widgets::monitors::{Dir, Opts};
            let mut o: Opts = c.opt(k.id());
            match slot {
                // A drive has no sparkline, the second view.
                0 => o.set_view_index(if k == Kind::Storage && i > 0 { i + 1 } else { i }),
                1 => o.poll_secs = POLL_SECS[i.min(POLL_SECS.len() - 1)],
                2 if k == Kind::Temperature => o.fahrenheit = i == 1,
                2 => o.net_mbps = i == 1,
                3 => o.dir = [Dir::Down, Dir::Up, Dir::Both][i.min(2)],
                5 => o.vertical = i == 1,
                6 => o.temp_source = temp_choices().into_iter().nth(i).map(|(key, _)| key).unwrap_or_default(),
                7 => {
                    use crate::widgets::monitors::TEMP_ICONS;
                    // The first tile follows the hardware.
                    o.temp_icon = i.checked_sub(1).map_or("", |n| TEMP_ICONS[n.min(TEMP_ICONS.len() - 1)]).into();
                    o.temp_image.clear();
                }
                _ => {
                    let Some(letter) = crate::sensors::perf::volumes().get(i).map(|v| v.letter) else { return };
                    o.drive = letter.to_string();
                }
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Battery, 0..=2) => {
            use crate::widgets::battery::{BatteryClick, Opts, CHARGE_LEVELS, LOW_LEVELS};
            let mut o: Opts = c.opt(k.id());
            // The first choice of an alert is "Off".
            let level = |all: &[u8]| i.checked_sub(1).map_or(0, |n| all[n.min(all.len() - 1)]);
            match slot {
                0 => o.click = if i == 1 { BatteryClick::Details } else { BatteryClick::Settings },
                1 => o.low_alert = level(&LOW_LEVELS),
                _ => o.charge_alert = level(&CHARGE_LEVELS),
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Wifi, 0) => {
            use crate::widgets::controls::wifi::{WifiClick, WifiOpts};
            let mut o: WifiOpts = c.opt(k.id());
            o.click = WifiClick::ALL[i.min(WifiClick::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Bluetooth, 0) => {
            use crate::widgets::controls::bluetooth::{BtClick, BtOpts};
            let mut o: BtOpts = c.opt(k.id());
            o.click = BtClick::ALL[i.min(BtClick::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Todos, 0..=2) => {
            use crate::widgets::todos::{model::Sort, Count, Lead, Opts};
            let mut o: Opts = c.opt(k.id());
            match slot {
                0 => o.count = [Count::Open, Count::Due][i.min(1)],
                1 => o.sort = [Sort::MyOrder, Sort::Due, Sort::Priority][i.min(2)],
                _ => o.remind = Lead::ALL[i.min(Lead::ALL.len() - 1)],
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Volume, 0) => {
            let mut o: crate::widgets::volume::Opts = c.opt(k.id());
            o.wheel_step = WHEEL_STEPS[i.min(WHEEL_STEPS.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Volume, 2) => {
            use crate::widgets::volume::{Opts, VolumeClick};
            let mut o: Opts = c.opt(k.id());
            o.click = VolumeClick::ALL[i.min(VolumeClick::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Microphone, 0) => {
            use crate::widgets::controls::sound::{MicClick, MicOpts};
            let mut o: MicOpts = c.opt(k.id());
            o.click = MicClick::ALL[i.min(MicClick::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Volume, 1) => {
            let mut o: crate::widgets::volume::Opts = c.opt(k.id());
            o.vertical_bar = i == 1;
            o.ring = i == 2;
            c.set_opt(k.id(), &o);
        }
        (Kind::Brightness, 0) => {
            let mut o: crate::widgets::controls::brightness::Opts = c.opt(k.id());
            o.wheel_step = WHEEL_STEPS[i.min(WHEEL_STEPS.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Clock, 0) => {
            use crate::widgets::calendar::{CalendarCfg, DateDisplay};
            let mut o: CalendarCfg = c.opt(k.id());
            o.set_date([DateDisplay::Off, DateDisplay::Short, DateDisplay::WeekdayDate, DateDisplay::Iso][i.min(3)]);
            c.set_opt(k.id(), &o);
        }
        (Kind::Clock, 1) => {
            use crate::widgets::calendar::{CalendarCfg, NextEvent};
            let mut o: CalendarCfg = c.opt(k.id());
            o.next_event = NextEvent::ALL[i.min(NextEvent::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Pomodoro, 0) => {
            use crate::widgets::focus::{PomodoroBarStyle, PomodoroOpts};
            let mut o: PomodoroOpts = c.opt(k.id());
            o.bar_style = [PomodoroBarStyle::None, PomodoroBarStyle::SlimBar, PomodoroBarStyle::CapsuleFill][i.min(2)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Pomodoro, 1..=2) => {
            use crate::widgets::focus::PomodoroOpts;
            let mut o: PomodoroOpts = c.opt(k.id());
            if slot == 1 { o.click = CLOCK_CLICKS[i.min(1)] } else { o.daily_goal = GOALS[i.min(GOALS.len() - 1)] }
            c.set_opt(k.id(), &o);
        }
        (Kind::Pomodoro, 3..=6) => {
            let mut o: crate::widgets::focus::PomodoroOpts = c.opt(k.id());
            set_look(slot, i, &mut o.button, &mut o.time, &mut o.tone, &mut o.vertical);
            c.set_opt(k.id(), &o);
        }
        (Kind::Timer, 0..=1 | 3..=6) => {
            use crate::widgets::focus::{PomodoroBarStyle, TimerOpts};
            let mut o: TimerOpts = c.opt(k.id());
            match slot {
                0 => o.click = CLOCK_CLICKS[i.min(1)],
                1 => o.bar_style = [PomodoroBarStyle::None, PomodoroBarStyle::SlimBar, PomodoroBarStyle::CapsuleFill][i.min(2)],
                _ => set_look(slot, i, &mut o.button, &mut o.time, &mut o.tone, &mut o.vertical),
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Stopwatch, 0 | 3..=6) => {
            let mut o: crate::widgets::focus::StopwatchOpts = c.opt(k.id());
            match slot {
                0 => o.click = CLOCK_CLICKS[i.min(1)],
                _ => set_look(slot, i, &mut o.button, &mut o.time, &mut o.tone, &mut o.vertical),
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Downloads | Kind::Screenshots | Kind::Recent | Kind::Stack, 0) => {
            use crate::widgets::files::{FileSort, Opts};
            let mut o: Opts = c.opt(k.id());
            o.sort = [FileSort::Newest, FileSort::Name, FileSort::Size][i.min(2)];
            c.set_opt(k.id(), &o);
        }
        (Kind::Start, 0) => {
            use crate::widgets::start_icon::{Opts, PRESETS};
            let mut o: Opts = c.opt(k.id());
            o.icon = PRESETS[i.min(PRESETS.len() - 1)].into();
            o.image.clear();
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 0) => {
            use crate::widgets::limits_styles::Style;
            let mut o = crate::limits::Opts::of(c);
            o.style = Style::ALL[i.min(Style::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 1) => {
            let mut o = crate::limits::Opts::of(c);
            o.vertical = i == 1;
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 2) => {
            use crate::limits::Pools;
            let mut o = crate::limits::Opts::of(c);
            o.pools = Pools::ALL[i.min(Pools::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 4) => {
            let mut o = crate::limits::Opts::of(c);
            o.alert_at = crate::limits::Opts::ALERTS[i.min(3)];
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 3) => {
            let mut o = crate::limits::Opts::of(c);
            o.color = if i == 0 { None } else { Some(o.color.unwrap_or(0x3ba7ff)) };
            c.set_opt(k.id(), &o);
        }
        (Kind::VirtualDesktops, 0) => {
            use crate::widgets::vdesktop::{Opts, VDesktopStyle};
            let mut o: Opts = c.opt(k.id());
            o.style = VDesktopStyle::ALL[i.min(VDesktopStyle::ALL.len() - 1)];
            c.set_opt(k.id(), &o);
        }
        (Kind::VirtualDesktops, 1) => {
            use crate::widgets::vdesktop::{Opts, PRESETS};
            let mut o: Opts = c.opt(k.id());
            o.icon = PRESETS[i.min(PRESETS.len() - 1)].into();
            o.image.clear();
            c.set_opt(k.id(), &o);
        }
        (Kind::VirtualDesktops, 2) => {
            let mut o: crate::widgets::vdesktop::Opts = c.opt(k.id());
            o.vertical = i == 1;
            c.set_opt(k.id(), &o);
        }
        (Kind::Tray | Kind::TrayPins, 0) => {
            use crate::widgets::tray::{Opts, TraySort};
            let mut o: Opts = c.opt(Kind::Tray.id());
            o.sort = [TraySort::Arrival, TraySort::Name, TraySort::Color, TraySort::PinnedFirst][i.min(3)];
            c.set_opt(Kind::Tray.id(), &o);
        }
        (Kind::Tray | Kind::TrayPins, 1) => {
            let mut o: crate::widgets::tray::Opts = c.opt(Kind::Tray.id());
            o.grid_cols = [5, 6, 7, 8, 9][i.min(4)];
            c.set_opt(Kind::Tray.id(), &o);
        }
        (Kind::Tray | Kind::TrayPins, 2) => {
            let mut o: crate::widgets::tray::Opts = c.opt(Kind::Tray.id());
            o.max_bar_pins = [0, 3, 6, 9, 12][i.min(4)];
            c.set_opt(Kind::Tray.id(), &o);
        }
        _ => {}
    }
}

/// The temperature sources as (stored key, chip label).
fn temp_choices() -> Vec<(String, String)> {
    use crate::sensors::temps;
    std::iter::once((String::new(), "Auto".to_string()))
        .chain(temps::sources().into_iter().map(|s| (s.key, s.name)))
        .chain(std::iter::once((temps::ZONE.to_string(), "System zone".to_string())))
        .collect()
}

pub(super) fn apply_widget_toggle(c: &mut Config, k: Kind, slot: u8) {
    match (k, slot) {
        (Kind::Start, 0) => {
            let mut o: crate::widgets::start_icon::Opts = c.opt(k.id());
            o.animate = !o.animate;
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 0) => {
            let mut o: crate::widgets::apps::Opts = c.opt(k.id());
            o.group_windows = !o.group_windows;
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 1) => {
            let mut o: crate::widgets::apps::Opts = c.opt(k.id());
            o.wheel_cycle = !o.wheel_cycle;
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 2) => {
            let mut o: crate::widgets::apps::Opts = c.opt(k.id());
            o.hover_preview = !o.hover_preview;
            c.set_opt(k.id(), &o);
        }
        (Kind::Apps, 3) => {
            let mut o: crate::widgets::apps::Opts = c.opt(k.id());
            o.keep_pinned_first = !o.keep_pinned_first;
            c.set_opt(k.id(), &o);
        }
        (Kind::NowPlaying, _) => media_settings::apply_toggle(c, slot),
        (Kind::Volume, 0) => {
            let mut o: crate::widgets::volume::Opts = c.opt(k.id());
            o.show_percent = !o.show_percent;
            c.set_opt(k.id(), &o);
        }
        (Kind::Volume, 1) => {
            let mut o: crate::widgets::volume::Opts = c.opt(k.id());
            o.middle_mute = !o.middle_mute;
            c.set_opt(k.id(), &o);
        }
        (Kind::Volume, 2) => {
            let mut o: crate::widgets::volume::Opts = c.opt(k.id());
            o.show_bar = !o.show_bar;
            c.set_opt(k.id(), &o);
        }
        (Kind::Brightness, slot) => {
            let mut o: crate::widgets::controls::brightness::Opts = c.opt(k.id());
            match slot {
                0 => o.show_percent = !o.show_percent,
                1 => o.wheel_enabled = !o.wheel_enabled,
                2 => o.invert_wheel = !o.invert_wheel,
                s if s >= 100 => {
                    if let Some(m) = crate::sensors::display::cached().get((s - 100) as usize) {
                        let next = !o.targets_monitor(&m.name);
                        o.set_target_monitor(&m.name, next);
                    }
                }
                _ => {}
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Wifi, 0..=3) => {
            let mut o: crate::widgets::controls::wifi::WifiOpts = c.opt(k.id());
            match slot {
                0 => o.show_label = !o.show_label,
                1 => o.signal_icon = !o.signal_icon,
                2 => o.middle_toggle = !o.middle_toggle,
                _ => o.airplane_button = !o.airplane_button,
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Bluetooth, 0..=6) => {
            let mut o: crate::widgets::controls::bluetooth::BtOpts = c.opt(k.id());
            match slot {
                0 => o.show_label = !o.show_label,
                1 => o.show_battery = !o.show_battery,
                2 => o.warn_low = !o.warn_low,
                3 => o.middle_toggle = !o.middle_toggle,
                4 => o.airplane_button = !o.airplane_button,
                5 => o.show_disconnected = !o.show_disconnected,
                _ => o.low_alert = !o.low_alert,
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::AudioOutput, 0) => {
            let mut o: crate::widgets::controls::ControlOpts = c.opt(k.id());
            o.show_label = !o.show_label;
            c.set_opt(k.id(), &o);
        }
        (Kind::Microphone, 0..=1) => {
            let mut o: crate::widgets::controls::sound::MicOpts = c.opt(k.id());
            if slot == 0 { o.level_ring = !o.level_ring } else { o.muted_pill = !o.muted_pill }
            c.set_opt(k.id(), &o);
        }
        (Kind::Clock, 0) => {
            let mut o: crate::widgets::calendar::CalendarCfg = c.opt(k.id());
            o.week_numbers = !o.week_numbers;
            c.set_opt(k.id(), &o);
        }
        (Kind::Clock, 1) => {
            let mut o: crate::widgets::calendar::CalendarCfg = c.opt(k.id());
            o.week_start_sunday = !o.week_start_sunday;
            c.set_opt(k.id(), &o);
        }
        (Kind::Clock, 2) => {
            let mut o: crate::widgets::calendar::CalendarCfg = c.opt(k.id());
            o.remind_imported = !o.remind_imported;
            c.set_opt(k.id(), &o);
            // The reminders move to their new list once this change is applied.
            crate::schedule::poke();
        }
        (Kind::AiLimits, 0) => {
            let mut o = crate::limits::Opts::of(c);
            o.still = !o.still;
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 1) => {
            let mut o = crate::limits::Opts::of(c);
            o.letters = !o.letters;
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 2) => {
            let mut o = crate::limits::Opts::of(c);
            o.remaining = !o.remaining;
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 4) => {
            let mut o = crate::limits::Opts::of(c);
            o.merged = !o.merged;
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 5..=7) => {
            let mut o = crate::limits::Opts::of(c);
            match slot {
                5 => o.no_short_label = !o.no_short_label,
                6 => o.no_week_label = !o.no_week_label,
                _ => o.no_percent = !o.no_percent,
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::AiLimits, 3) => {
            let mut o = crate::limits::Opts::of(c);
            o.sync_now_playing = !o.sync_now_playing;
            c.set_opt(k.id(), &o);
        }
        (Kind::WorldClock, 0) => {
            let mut o: crate::widgets::worldclock::WorldCfg = c.opt(k.id());
            o.show_offset = !o.show_offset;
            c.set_opt(k.id(), &o);
        }
        (Kind::SunTimes, 0) => {
            let mut o: crate::widgets::sun::SunCfg = c.opt(k.id());
            o.show_countdown = !o.show_countdown;
            c.set_opt(k.id(), &o);
        }
        (Kind::Pomodoro, 0..=4) => {
            let mut o: crate::widgets::focus::PomodoroOpts = c.opt(k.id());
            match slot {
                0 => o.show_time = !o.show_time,
                1 => o.auto_start_breaks = !o.auto_start_breaks,
                2 => o.auto_start_focus = !o.auto_start_focus,
                3 => o.chime = !o.chime,
                4 => o.round_dots = !o.round_dots,
                _ => {}
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Timer, 0) => {
            let mut o: crate::widgets::focus::TimerOpts = c.opt(k.id());
            o.show_time = !o.show_time;
            c.set_opt(k.id(), &o);
        }
        (Kind::Stopwatch, 0) => {
            let mut o: crate::widgets::focus::StopwatchOpts = c.opt(k.id());
            o.show_time = !o.show_time;
            c.set_opt(k.id(), &o);
        }
        (Kind::Todos, 0..=4) => {
            let mut o: crate::widgets::todos::Opts = c.opt(k.id());
            match slot {
                0 => o.ring = !o.ring,
                1 => o.show_badge = !o.show_badge,
                2 => o.hide_completed = !o.hide_completed,
                3 => o.show_next_task = !o.show_next_task,
                _ => o.morning = !o.morning,
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Notes, 0..=1) => {
            let mut o: crate::widgets::notes::Opts = c.opt(k.id());
            match slot {
                0 => o.icon_only = !o.icon_only,
                1 => o.show_badge = !o.show_badge,
                _ => {}
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::Clipboard, 0) => {
            let mut o: crate::widgets::clips::ClipsCfg = c.opt(k.id());
            o.clear_on_exit = !o.clear_on_exit;
            c.set_opt(k.id(), &o);
        }
        (Kind::Clipboard, 1) => {
            c.background_clipboard = !c.background_clipboard;
        }
        (Kind::Clipboard, 2) => {
            let mut o: crate::widgets::clips::ClipsCfg = c.opt(k.id());
            o.persist = !o.persist;
            // As in the popup: switching it off deletes the saved file at once.
            crate::shell::clips::set_persist(o.persist);
            c.set_opt(k.id(), &o);
        }
        (Kind::ScreenTime | Kind::Timeline, 0) => {
            c.background_screen_time = !c.background_screen_time;
        }
        (Kind::Timeline, 1..=3) => {
            let mut o: screentime::TimelineCfg = c.opt(k.id());
            match slot {
                1 => o.now_marker = !o.now_marker,
                2 => o.focus_bands = !o.focus_bands,
                _ => o.show_total = !o.show_total,
            }
            c.set_opt(k.id(), &o);
        }
        (Kind::RecycleBin, 0) => {
            let mut o: crate::widgets::files::Opts = c.opt(k.id());
            o.show_badge = !o.show_badge;
            c.set_opt(k.id(), &o);
        }
        (Kind::RecycleBin, 1) => {
            let mut o: crate::widgets::files::Opts = c.opt(k.id());
            o.confirm_empty = !o.confirm_empty;
            c.set_opt(k.id(), &o);
        }
        (Kind::VirtualDesktops, 0) => {
            let mut o: crate::widgets::vdesktop::Opts = c.opt(k.id());
            o.wheel_switch = !o.wheel_switch;
            c.set_opt(k.id(), &o);
        }
        (Kind::VirtualDesktops, 1) => {
            let mut o: crate::widgets::vdesktop::Opts = c.opt(k.id());
            o.active_capsule = !o.active_capsule;
            c.set_opt(k.id(), &o);
        }
        (Kind::VirtualDesktops, 2) => {
            let mut o: crate::widgets::vdesktop::Opts = c.opt(k.id());
            o.manage_button = !o.manage_button;
            c.set_opt(k.id(), &o);
        }
        (Kind::ShowDesktop, 0) => {
            let mut o: crate::widgets::system::ShowDesktopOpts = c.opt(k.id());
            o.peek_only = !o.peek_only;
            c.set_opt(k.id(), &o);
        }
        (Kind::Tray | Kind::TrayPins, 0..=6) => {
            let mut o: crate::widgets::tray::Opts = c.opt(Kind::Tray.id());
            match slot {
                0 => {
                    o.no_intercept = !o.no_intercept;
                    if o.no_intercept { crate::shell::tray::stop() } else { crate::shell::tray::start() }
                }
                1 => o.show_pin_dots = !o.show_pin_dots,
                2 => o.compact = !o.compact,
                3 => o.custom_style = !o.custom_style,
                4 => o.bar_pill = !o.bar_pill,
                5 => o.icon_tiles = !o.icon_tiles,
                _ => o.popup_glass = !o.popup_glass,
            }
            c.set_opt(Kind::Tray.id(), &o);
            if matches!(slot, 2 | 3 | 5 | 6) {
                crate::dock::panel::refresh();
            }
        }
        _ => {}
    }
}

/// True when `k` has a look or a behaviour that Reset can put back.
pub(super) fn resettable(k: Kind) -> bool {
    widget_has_settings(k)
}

/// Puts how `k` looks and behaves back to the defaults. What the user made or chose to keep
/// stays: cities, the location, folders, clipboard history and its recording switches, tray
/// capture and the Command Bar's own settings.
pub(super) fn reset_widget(c: &mut Config, k: Kind) {
    let new = Config::default();
    /// Stores the default options after `keep` has carried over what must stay.
    fn put<T: serde::Serialize + serde::de::DeserializeOwned + Default>(c: &mut Config, id: &str, keep: impl FnOnce(&T, &mut T)) {
        let old: T = c.opt(id);
        let mut fresh = T::default();
        keep(&old, &mut fresh);
        c.set_opt(id, &fresh);
    }
    match k {
        Kind::Apps => {
            put::<crate::widgets::apps::Opts>(c, k.id(), |_, _| {});
            c.app_badges = new.app_badges;
        }
        Kind::NowPlaying => put::<crate::widgets::media::Opts>(c, k.id(), |_, _| {}),
        Kind::Cpu | Kind::Ram | Kind::Network | Kind::Storage => put::<crate::widgets::monitors::Opts>(c, k.id(), |_, _| {}),
        Kind::Temperature => {
            crate::widgets::start_icon::clear_cache(k);
            put::<crate::widgets::monitors::Opts>(c, k.id(), |_, _| {});
        }
        Kind::Volume => put::<crate::widgets::volume::Opts>(c, k.id(), |_, _| {}),
        Kind::Brightness => put::<crate::widgets::controls::brightness::Opts>(c, k.id(), |_, _| {}),
        Kind::Wifi => put::<crate::widgets::controls::wifi::WifiOpts>(c, k.id(), |_, _| {}),
        // Names given to devices, and the hidden ones, are not a look.
        Kind::Bluetooth => put::<crate::widgets::controls::bluetooth::BtOpts>(c, k.id(), |old, fresh| {
            (fresh.names, fresh.hidden) = (old.names.clone(), old.hidden.clone());
        }),
        Kind::AudioOutput => put::<crate::widgets::controls::ControlOpts>(c, k.id(), |_, _| {}),
        Kind::Microphone => put::<crate::widgets::controls::sound::MicOpts>(c, k.id(), |_, _| {}),
        Kind::Clock => {
            put::<crate::widgets::calendar::CalendarCfg>(c, k.id(), |_, _| {});
            (c.clock_style, c.clock_24h, c.clock_seconds) = (new.clock_style, new.clock_24h, new.clock_seconds);
        }
        Kind::Battery => {
            put::<crate::widgets::battery::Opts>(c, k.id(), |_, _| {});
            c.battery_style = new.battery_style;
        }
        // Which accounts are connected is not a look.
        Kind::AiLimits => put::<crate::limits::Opts>(c, k.id(), |old, fresh| {
            (fresh.claude, fresh.codex, fresh.antigravity) = (old.claude, old.codex, old.antigravity);
        }),
        Kind::Pomodoro => {
            put::<crate::widgets::focus::PomodoroOpts>(c, k.id(), |_, _| {});
            c.pomodoro = new.pomodoro;
            c.focus_mode = new.focus_mode;
        }
        Kind::Timer => {
            put::<crate::widgets::focus::TimerOpts>(c, k.id(), |_, _| {});
            c.timer_minutes = new.timer_minutes;
        }
        Kind::Stopwatch => put::<crate::widgets::focus::StopwatchOpts>(c, k.id(), |_, _| {}),
        Kind::ScreenTime => put::<screentime::ScreenOpts>(c, k.id(), |_, _| {}),
        // Categories given to apps are not a look.
        Kind::Timeline => put::<screentime::TimelineCfg>(c, k.id(), |old, fresh| fresh.categories = old.categories.clone()),
        Kind::Todos => put::<crate::widgets::todos::Opts>(c, k.id(), |_, _| {}),
        Kind::Notes => put::<crate::widgets::notes::Opts>(c, k.id(), |_, _| {}),
        Kind::Clipboard => put::<crate::widgets::clips::ClipsCfg>(c, k.id(), |old, fresh| fresh.persist = old.persist),
        Kind::Downloads | Kind::Screenshots | Kind::Recent | Kind::Stack | Kind::RecycleBin => {
            put::<crate::widgets::files::Opts>(c, k.id(), |old, fresh| {
                fresh.folder = old.folder.clone();
                fresh.extra_folders = old.extra_folders.clone();
                fresh.seen = old.seen;
            });
        }
        Kind::WorldClock => put::<crate::widgets::worldclock::WorldCfg>(c, k.id(), |old, fresh| {
            *fresh = old.clone();
            let d = crate::widgets::worldclock::WorldCfg::default();
            (fresh.show_offset, fresh.cycle, fresh.cycle_secs) = (d.show_offset, d.cycle, d.cycle_secs);
        }),
        Kind::SunTimes => put::<crate::widgets::sun::SunCfg>(c, k.id(), |old, fresh| {
            *fresh = old.clone();
            fresh.show_countdown = crate::widgets::sun::SunCfg::default().show_countdown;
            fresh.look = Default::default();
        }),
        // The names and icons the user gave their desktops are not a look.
        Kind::VirtualDesktops => {
            crate::widgets::start_icon::clear_cache(k);
            put::<crate::widgets::vdesktop::Opts>(c, k.id(), |old, fresh| fresh.desks = old.desks.clone());
        }
        Kind::Start => {
            crate::widgets::start_icon::clear_cache(k);
            put::<crate::widgets::start_icon::Opts>(c, k.id(), |_, _| {});
        }
        Kind::ShowDesktop => {
            put::<crate::widgets::system::ShowDesktopOpts>(c, k.id(), |_, _| {});
            c.desktop_peek = new.desktop_peek;
        }
        Kind::Tray | Kind::TrayPins => put::<crate::widgets::tray::Opts>(c, Kind::Tray.id(), |old, fresh| fresh.no_intercept = old.no_intercept),
        Kind::Search => {
            let mut o = BarOpts::read(c);
            o.pill = BarOpts::default().pill;
            c.set_opt(crate::bar::opts::KEY, &o);
        }
        _ => {}
    }
    c.set_look(k, Default::default());
}

impl Customize {
    /// A preset row. True when its sliders are to be laid out.
    pub(super) fn preset_row(&self, b: &mut Builder, label: &'static str, hint: Option<&'static str>, p: Preset, cfg: &Config) -> bool {
        let shown = if self.custom_open.contains(&p) { p.custom() } else { p.matching(cfg).unwrap_or(p.custom()) };
        b.row(ROW_H, label, hint, Ctl::Seg(p.labels().to_vec(), Some(shown)), Some(Id::WidgetPreset(p)));
        self.searching() || shown == p.custom()
    }

    /// `label`, or what the button says while it waits for the click that confirms it.
    pub(super) fn armed_label(&self, id: Id, label: &'static str, confirm: &'static str) -> &'static str {
        if self.is_armed(id) { confirm } else { label }
    }

    /// The local fixed drives, read once and only when a Storage setting asks.
    pub(super) fn drive_letters(&self) -> &[char] {
        self.drives.get_or_init(|| crate::sensors::perf::volumes().iter().map(|v| v.letter).collect())
    }

    pub(super) fn append_widget_settings(&self, b: &mut Builder, k: Kind, env: &Env) {
        let cfg = env.cfg;
        let searching = self.searching();
        let frac = |v: f32, min: f32, max: f32| ((v - min) / (max - min)).clamp(0.0, 1.0);
        match k {
            Kind::Apps => {
                use crate::widgets::apps::{AppSort, CountShow, IndicatorColor, IndicatorStyle, LabelMode, MiddleAction, Opts};
                let o: Opts = cfg.opt(k.id());
                let ind = match o.indicator { IndicatorStyle::Dot => 0, IndicatorStyle::Pill => 1, IndicatorStyle::Glow => 2, IndicatorStyle::None => 3 };
                let ind_c = match o.indicator_color { IndicatorColor::Accent => 0, IndicatorColor::AppColor => 1 };
                let lbl = match o.labels { LabelMode::Never => 0, LabelMode::Active => 1, LabelMode::All => 2 };
                let mid = match o.middle_click { MiddleAction::NewInstance => 0, MiddleAction::CloseWindow => 1 };
                let sort = match o.sort { AppSort::Default => 0, AppSort::Name => 1, AppSort::Color => 2, AppSort::RunningFirst => 3, AppSort::Recent => 4 };
                b.row(ROW_H, "Running indicator", None, Ctl::Seg(vec!["Dot", "Pill", "Glow", "None"], Some(ind)), Some(Id::WidgetOptSeg(k, 0)));
                if o.indicator != IndicatorStyle::None || searching {
                    b.row_disabled(ROW_H, "Indicator color", Some("Accent color or each app's own icon color"), Ctl::Seg(vec!["Accent", "App color"], Some(ind_c)), Some(Id::WidgetOptSeg(k, 4)), (o.indicator == IndicatorStyle::None).then_some("Enable running indicator first"));
                }
                b.row(ROW_H, "Window labels", None, Ctl::Seg(vec!["Never", "Active", "All"], Some(lbl)), Some(Id::WidgetOptSeg(k, 1)));
                b.row(ROW_H, "Sort apps", Some("Order of the app icons"), Ctl::Seg(vec!["Default", "Name", "Color", "Running", "Recent"], Some(sort)), Some(Id::WidgetOptSeg(k, 3)));
                b.row(ROW_H, "Middle-click", None, Ctl::Seg(vec!["New app", "Close"], Some(mid)), Some(Id::WidgetOptSeg(k, 2)));
                let mut chips = vec![
                    chip("Group by app", "Group windows by app, under one icon", o.group_windows, Id::WidgetOptToggle(k, 0)),
                    chip("Wheel cycles windows", "Scroll over an app to switch between its windows", o.wheel_cycle, Id::WidgetOptToggle(k, 1)),
                    chip("Hover previews", "Pointing at an app shows its windows", o.hover_preview, Id::WidgetOptToggle(k, 2)),
                    chip("App badges", "Unread counts and progress bars on app icons", cfg.app_badges, Id::AppBadges),
                ];
                let unsorted = o.sort == AppSort::Default;
                if !unsorted || searching {
                    chips.push(chip("Pinned apps first", "Sort pinned and running apps separately", o.keep_pinned_first, Id::WidgetOptToggle(k, 3)).off_if(unsorted.then_some("Pick a sort order first")));
                }
                b.group(env, "Options", "How app icons and their windows behave", chips);
                let n = o.count;
                let pos = |v: usize| Some(v);
                b.row(ROW_H, "Window count", Some("A number badge for how many windows an app has open"), Ctl::Seg(vec!["Off", "2 or more", "Always"], pos(n.show as usize)), Some(Id::WidgetOptSeg(k, 5)));
                if n.show != CountShow::Off || searching {
                    let off = (n.show == CountShow::Off).then_some("Turn on the window count first");
                    b.row_disabled(ROW_H, "Count style", None, Ctl::Seg(vec!["Solid", "Soft", "Outline"], pos(n.style as usize)), Some(Id::WidgetOptSeg(k, 6)), off);
                    b.row_disabled(ROW_H, "Count shape", None, Ctl::Seg(vec!["Pill", "Square"], pos(n.shape as usize)), Some(Id::WidgetOptSeg(k, 7)), off);
                    b.row_disabled(ROW_H, "Count size", None, Ctl::Seg(vec!["Small", "Medium", "Large"], pos(n.size as usize)), Some(Id::WidgetOptSeg(k, 9)), off);
                    b.row_disabled(ROW_H, "Count color", Some("The accent, or each app's own icon color"), Ctl::Seg(vec!["Accent", "App color"], pos(n.color as usize)), Some(Id::WidgetOptSeg(k, 10)), off);
                    b.row_disabled(ROW_H, "Count limit", Some("Larger counts read 9+ or 99+"), Ctl::Seg(vec!["9+", "99+"], pos(usize::from(n.cap >= 99))), Some(Id::WidgetOptSeg(k, 11)), off);
                    pulse_page::chips(b, env, "Count corner", None, ["Top right", "Top left", "Bottom right", "Bottom left"].into_iter().map(str::to_string).collect(), pos(n.corner as usize), Id::WidgetOptSeg(k, 8));
                }
            }
            Kind::NowPlaying => self.append_media_settings(b, env),
            Kind::Cpu | Kind::Ram | Kind::Network | Kind::Storage | Kind::Temperature => {
                use crate::widgets::monitors::{Dir, Opts};
                let o: Opts = cfg.opt(k.id());
                let drive = k == Kind::Storage;
                let views: Vec<&'static str> = if drive {
                    vec!["Value", "Bar", "Icon", "Ring", "2-line"]
                } else if k == Kind::Cpu {
                    vec!["Value", "Sparkline", "Bar", "Icon", "Ring", "2-line", "Cores"]
                } else {
                    vec!["Value", "Sparkline", "Bar", "Icon", "Ring", "2-line"]
                };
                pulse_page::chips(b, env, "View style", None, views.iter().map(|v| v.to_string()).collect(), Some(match o.view_index() {
                    i if drive && i > 1 => i - 1,
                    i => i,
                }), Id::WidgetOptSeg(k, 0));
                if drive || k == Kind::Temperature {
                    let hint = if drive { "Vertical stacks the widget and stands the drives side by side" } else { "Vertical stacks the widget and stands the gauge upright" };
                    b.row(ROW_H, "Layout", Some(hint), Ctl::Seg(vec!["Horizontal", "Vertical"], Some(usize::from(o.vertical))), Some(Id::WidgetOptSeg(k, 5)));
                }
                // Drives are read once a minute, whatever the setting.
                if k != Kind::Storage {
                    let poll = POLL_SECS.iter().position(|&s| s == o.poll_secs);
                    b.row(ROW_H, "Refresh interval", None, Ctl::Seg(vec!["1s", "2s", "5s", "10s"], poll), Some(Id::WidgetOptSeg(k, 1)));
                }
                if k == Kind::Network {
                    let dir = match o.dir { Dir::Down => 0, Dir::Up => 1, Dir::Both => 2 };
                    b.row(ROW_H, "Direction", None, Ctl::Seg(vec!["Download", "Upload", "Both"], Some(dir)), Some(Id::WidgetOptSeg(k, 3)));
                    b.row(ROW_H, "Unit", Some("Bytes or bits per second"), Ctl::Seg(vec!["MB/s", "Mbps"], Some(usize::from(o.net_mbps))), Some(Id::WidgetOptSeg(k, 2)));
                }
                if k == Kind::Temperature {
                    let choices = temp_choices();
                    let sel = choices.iter().position(|(key, _)| *key == o.temp_source).unwrap_or(0);
                    let labels = choices.into_iter().map(|(_, label)| label).collect();
                    pulse_page::chips(b, env, "Source", Some("The CPU's own sensor needs a driver, so it is not listed"), labels, Some(sel), Id::WidgetOptSeg(k, 6));
                    self.temp_icon_rows(b, k, &o);
                    b.row(ROW_H, "Unit", None, Ctl::Seg(vec!["°C", "°F"], Some(usize::from(o.fahrenheit))), Some(Id::WidgetOptSeg(k, 2)));
                }
                if k == Kind::Storage {
                    let letters = self.drive_letters();
                    if letters.len() > 1 {
                        let system = std::env::var("SystemDrive").ok().and_then(|s| s.chars().next());
                        let find = |want: Option<char>| want.and_then(|w| letters.iter().position(|l| l.eq_ignore_ascii_case(&w)));
                        let sel = find(o.drive.chars().next()).or_else(|| find(system)).or(Some(0));
                        pulse_page::chips(b, env, "Drive", None, letters.iter().map(|l| format!("{l}:")).collect(), sel, Id::WidgetOptSeg(k, 4));
                    }
                }
                // Network speed has no level to warn about.
                if k != Kind::Network && self.preset_row(b, "Warn at", Some("Colors from this level"), Preset::Alert(k), cfg) {
                    let v = o.warn_threshold;
                    b.row(ROW_H, "Custom warning level", Some("0 = off"), Ctl::Slider { value: frac(v, 0.0, 100.0), readout: if v <= 0.0 { "Off".into() } else { format!("{}", v.round() as i32) } }, Some(Id::MonitorWarnThreshold(k)));
                }
            }
            Kind::Volume => {
                let o: crate::widgets::volume::Opts = cfg.opt(k.id());
                let chips = vec![
                    chip("Percentage", "The volume as a number", o.show_percent, Id::WidgetOptToggle(k, 0)),
                    chip("Level bar", "A volume bar beside the speaker icon", o.show_bar, Id::WidgetOptToggle(k, 2)),
                ];
                b.group(env, "Show", "What the widget shows beside its icon", chips);
                if o.show_bar || searching {
                    let bar_dir = if o.ring { 2 } else if o.vertical_bar { 1 } else { 0 };
                    b.row_disabled(ROW_H, "Bar style", Some("Orientation or ring around the speaker"), Ctl::Seg(vec!["Horizontal", "Vertical", "Ring"], Some(bar_dir)), Some(Id::WidgetOptSeg(k, 1)), (!o.show_bar).then_some("Enable level bar first"));
                }
                let step = WHEEL_STEPS.iter().position(|&x| x == o.wheel_step);
                b.row(ROW_H, "Wheel step", None, Ctl::Seg(vec!["1%", "2%", "4%", "5%", "10%"], step), Some(Id::WidgetOptSeg(k, 0)));
                b.row(ROW_H, "Left click", Some("The mixer is also in the right-click menu"), Ctl::Seg(vec!["Mute", "Open the mixer"], Some(o.click.index())), Some(Id::WidgetOptSeg(k, 2)));
                b.group(env, "Mouse", "Clicks on the speaker", vec![chip("Middle-click mutes", "Middle-click the widget to mute", o.middle_mute, Id::WidgetOptToggle(k, 1))]);
            }
            Kind::Brightness => {
                let o: crate::widgets::controls::brightness::Opts = cfg.opt(k.id());
                b.group(env, "Show", "What the widget shows beside its icon", vec![chip("Percentage", "The brightness as a number", o.show_percent, Id::WidgetOptToggle(k, 0))]);
                b.row(ROW_H, "Scroll wheel adjusts brightness", Some("Scroll over the widget icon to change display brightness"), Ctl::Toggle(o.wheel_enabled), Some(Id::WidgetOptToggle(k, 1)));
                if o.wheel_enabled {
                    let step = WHEEL_STEPS.iter().position(|&x| x == o.wheel_step);
                    b.row(ROW_H, "Wheel step", None, Ctl::Seg(vec!["1%", "2%", "4%", "5%", "10%"], step), Some(Id::WidgetOptSeg(k, 0)));
                    b.row(ROW_H, "Invert scroll direction", Some("Flip which scroll direction increases or decreases brightness"), Ctl::Toggle(o.invert_wheel), Some(Id::WidgetOptToggle(k, 2)));
                    let mons = crate::sensors::display::cached();
                    for (mi, m) in mons.iter().take(150).enumerate() {
                        b.row(
                            ROW_H,
                            format!("Adjust {}", m.name),
                            Some("Include this monitor when scrolling the widget"),
                            Ctl::Toggle(o.targets_monitor(&m.name)),
                            Some(Id::WidgetOptToggle(k, 100 + mi as u8)),
                        );
                    }
                }
            }
            Kind::Wifi => {
                use crate::widgets::controls::wifi::WifiOpts;
                let o: WifiOpts = cfg.opt(k.id());
                b.row(ROW_H, "Left click", Some("What a click on the icon does"), Ctl::Seg(vec!["Network list", "Switch on/off", "Settings"], Some(o.click.index())), Some(Id::WidgetOptSeg(k, 0)));
                let chips = vec![
                    chip("Name", "The network name on the dock", o.show_label, Id::WidgetOptToggle(k, 0)),
                    chip("Signal strength", "The icon shows how strong the signal is", o.signal_icon, Id::WidgetOptToggle(k, 1)),
                ];
                b.group(env, "Show", "What the widget shows", chips);
                let chips = vec![
                    chip("Middle-click switches", "Middle-click the icon to turn Wi-Fi on or off", o.middle_toggle, Id::WidgetOptToggle(k, 2)),
                    chip("Airplane button", "An airplane-mode switch in the network list", o.airplane_button, Id::WidgetOptToggle(k, 3)),
                ];
                b.group(env, "Behavior", "Shortcuts and extras", chips);
                b.actions("Windows", None, vec![action("Windows settings", "open_in_new", Id::WindowsSettings(k))]);
            }
            Kind::Bluetooth => {
                use crate::widgets::controls::bluetooth::BtOpts;
                let o: BtOpts = cfg.opt(k.id());
                b.row(ROW_H, "Left click", Some("What a click on the icon does"), Ctl::Seg(vec!["Device list", "Switch on/off", "Settings"], Some(o.click.index())), Some(Id::WidgetOptSeg(k, 0)));
                let chips = vec![
                    chip("Name", "The connected device's name on the dock", o.show_label, Id::WidgetOptToggle(k, 0)),
                    chip("Battery", "Its battery level, if the device reports one", o.show_battery, Id::WidgetOptToggle(k, 1)),
                    chip("Low battery color", "The icon changes color at 20% and 10%", o.warn_low, Id::WidgetOptToggle(k, 2)),
                    chip("Low battery alert", "A card once when a connected device falls to 20%", o.low_alert, Id::WidgetOptToggle(k, 6)),
                    chip("Paired devices", "List devices that are not connected too", o.show_disconnected, Id::WidgetOptToggle(k, 5)),
                ];
                b.group(env, "Show", "What the widget and its list show", chips);
                let chips = vec![
                    chip("Middle-click switches", "Middle-click the icon to turn Bluetooth on or off", o.middle_toggle, Id::WidgetOptToggle(k, 3)),
                    chip("Airplane button", "An airplane-mode switch in the device list", o.airplane_button, Id::WidgetOptToggle(k, 4)),
                ];
                b.group(env, "Behavior", "Shortcuts and extras", chips);
                b.actions("Windows", None, vec![action("Windows settings", "open_in_new", Id::WindowsSettings(k))]);
            }
            Kind::AudioOutput => {
                let o: crate::widgets::controls::ControlOpts = cfg.opt(k.id());
                b.group(env, "Show", "What the widget shows beside its icon", vec![chip("Name", "The network or device name on the dock", o.show_label, Id::WidgetOptToggle(k, 0))]);
                b.actions("Windows", None, vec![action("Windows settings", "open_in_new", Id::WindowsSettings(k))]);
            }
            Kind::Microphone => {
                let o: crate::widgets::controls::sound::MicOpts = cfg.opt(k.id());
                let chips = vec![
                    chip("Live level ring", "Show input level around the icon while the microphone is in use", o.level_ring, Id::WidgetOptToggle(k, 0)),
                    chip("Muted pill", "Tint the button red while the microphone is muted", o.muted_pill, Id::WidgetOptToggle(k, 1)),
                ];
                b.group(env, "Display", "How the microphone state is shown", chips);
                b.row(ROW_H, "Left click", Some("With controls, middle-click mutes"), Ctl::Seg(vec!["Mute", "Open controls"], Some(o.click.index())), Some(Id::WidgetOptSeg(k, 0)));
                b.actions("Windows", None, vec![action("Sound settings", "open_in_new", Id::WindowsSettings(k))]);
            }
            Kind::Clock => {
                use crate::widgets::calendar::{CalendarCfg, DateDisplay, NextEvent};
                let cal: CalendarCfg = cfg.opt(k.id());
                let date = match cal.date_in(cfg.clock_style) { DateDisplay::Off => 0, DateDisplay::Short => 1, DateDisplay::WeekdayDate => 2, DateDisplay::Iso => 3 };
                pulse_page::chips(
                    b,
                    env,
                    "Style",
                    None,
                    ["Digital", "Flip", "Analog", "Minimal", "Stacked", "Wide"].into_iter().map(str::to_string).collect(),
                    pos(&CLOCKS, &cfg.clock_style),
                    Id::ClockStyle,
                );
                b.row(ROW_H, "Show date", None, Ctl::Seg(vec!["Off", "Short", "Weekday", "ISO"], Some(date)), Some(Id::WidgetOptSeg(k, 0)));
                b.row_disabled(ROW_H, "Time format", Some("12-hour or 24 hour time"), Ctl::Seg(vec!["12-hour", "24-hour"], Some(usize::from(cfg.clock_24h))), Some(Id::Clock24), (cfg.clock_style == ClockStyle::Analog).then_some("Analog clock has no AM/PM indicator"));
                let chips = vec![
                    chip("Seconds", "Show seconds on the clock", cfg.clock_seconds, Id::ClockSeconds).off_if((cfg.clock_style == ClockStyle::Flip).then_some("Flip clock shows hours and minutes only")),
                    chip("Week numbers", "Number the weeks in the calendar", cal.week_numbers, Id::WidgetOptToggle(k, 0)),
                    chip("Week starts Sunday", "Off starts the calendar's weeks on Monday", cal.week_start_sunday, Id::WidgetOptToggle(k, 1)),
                    chip("Remind imported", "Remind me of imported events, at their own alarm or 10 minutes before", cal.remind_imported, Id::WidgetOptToggle(k, 2)),
                ];
                b.group(env, "Options", "Extras for the clock and its calendar", chips);
                let next = NextEvent::ALL.iter().position(|n| *n == cal.next_event).unwrap_or(0);
                b.row(ROW_H, "Next event", Some("Named beside the clock this long before it starts"), Ctl::Seg(vec!["Off", "15 min", "30 min", "1 hour", "All day"], Some(next)), Some(Id::WidgetOptSeg(k, 1)));
                let remove = self.armed_label(Id::CalendarClear, "Remove events", "Confirm remove");
                b.actions("Imported events", Some("From .ics files. Your own events stay."), vec![
                    action("Import file", "folder_open", Id::CalendarImport),
                    action(remove, "delete", Id::CalendarClear).danger(),
                ]);
            }
            Kind::WorldClock => {
                let o: crate::widgets::worldclock::WorldCfg = cfg.opt(k.id());
                b.row(ROW_H, "Style", Some("Cycle shows one clock at a time; hover holds it and the wheel steps through"), Ctl::Seg(vec!["Side by side", "Cycle"], Some(usize::from(o.cycle))), Some(Id::WidgetOptSeg(k, 0)));
                let secs = crate::widgets::worldclock::CYCLE_SECS.iter().position(|s| *s == o.cycle_secs);
                let off = (!o.cycle).then_some("Set Style to Cycle first");
                b.row_disabled(ROW_H, "Change every", None, Ctl::Seg(vec!["5 s", "10 s", "30 s", "1 min"], secs), Some(Id::WidgetOptSeg(k, 1)), off);
                b.group(env, "Show", "What each clock shows", vec![chip("Time offset", "Show +Xh / -Xh beside each city", o.show_offset, Id::WidgetOptToggle(k, 0))]);
                Self::popup_row(b, "Cities", "Add or remove them in the widget's popup", "Edit cities", k, cfg);
            }
            Kind::SunTimes => {
                let o: crate::widgets::sun::SunCfg = cfg.opt(k.id());
                b.group(env, "Show", "What the widget shows", vec![chip("Countdown", "Time until the next sunrise or sunset", o.show_countdown, Id::WidgetOptToggle(k, 0))]);
                reading_rows(b, k, 1, o.look, vec!["Horizon", "Sun", "Moon"]);
                b.row(ROW_H, "Location", Some("Automatic uses Windows location, else your time zone's main city"), Ctl::Seg(vec!["Automatic", "Manual"], Some(usize::from(!o.automatic()))), Some(Id::WidgetOptSeg(k, 0)));
                Self::popup_row(b, "Today", "Sunrise, sunset and daylight in the widget's popup", "Show", k, cfg);
                if !o.automatic() || searching {
                    let off = o.automatic().then_some("Set Location to Manual first");
                    let frac = |v: f64, max: f64| ((v + max) / (2.0 * max)).clamp(0.0, 1.0) as f32;
                    let hint = Some("Drag, or click the number to type it");
                    b.row_disabled(ROW_H, "Latitude", hint, Ctl::Slider { value: frac(o.lat, 90.0), readout: format!("{:.2}\u{b0}", o.lat) }, Some(Id::SunLat), off);
                    b.row_disabled(ROW_H, "Longitude", hint, Ctl::Slider { value: frac(o.lon, 180.0), readout: format!("{:.2}\u{b0}", o.lon) }, Some(Id::SunLon), off);
                }
            }
            Kind::AiLimits => {
                use crate::widgets::limits_styles::Style;
                let o = crate::limits::Opts::of(cfg);
                pulse_page::chips(
                    b,
                    env,
                    "Style",
                    Some("How usage is drawn on the dock and in the popup"),
                    Style::ALL.into_iter().map(|s| s.name().to_string()).collect(),
                    pos(&Style::ALL, &o.style),
                    Id::WidgetOptSeg(k, 0),
                );
                let round = (!o.style.can_stand()).then_some("Bars, Liquid, Blocks and Chomp only");
                if o.style.can_stand() || searching {
                    b.row_disabled(ROW_H, "Direction", None, Ctl::Seg(vec!["Horizontal", "Vertical"], Some(usize::from(o.vertical))), Some(Id::WidgetOptSeg(k, 1)), round);
                }
                use crate::limits::Pools;
                b.row(ROW_H, "Antigravity limits", Some("Shown on the dock"), Ctl::Seg(Pools::ALL.into_iter().map(Pools::name).collect(), pos(&Pools::ALL, &o.pools)), Some(Id::WidgetOptSeg(k, 2)));
                let chips = vec![
                    chip("Merged", "Both windows in one shape: 5h on the left, week on the right", o.merged, Id::WidgetOptToggle(k, 4)),
                    chip("5h label", "The short window's name beside its number", !o.no_short_label, Id::WidgetOptToggle(k, 5)),
                    chip("Week label", "The weekly window's name beside its number", !o.no_week_label, Id::WidgetOptToggle(k, 6)),
                    chip("Percentages", "How much of each window, as a number", !o.no_percent, Id::WidgetOptToggle(k, 7)),
                    chip("App icons", "Mark each provider with its app's icon instead of letters", !o.letters, Id::WidgetOptToggle(k, 1)),
                    chip("Animate", "Liquid, Chomp, Orbs, Orbit and Hourglass move", !o.still, Id::WidgetOptToggle(k, 0)),
                ];
                b.group(env, "Options", "How the widget looks", chips);
                b.row(ROW_H, "Alert", Some("A card beside the dock when a limit reaches this level"), Ctl::Seg(vec!["Off", "75%", "90%", "95%"], pos(&crate::limits::Opts::ALERTS, &o.alert_at)), Some(Id::WidgetOptSeg(k, 4)));
                b.row(ROW_H, "Show remaining", Some("Display remaining quota instead of used percentage"), Ctl::Toggle(o.remaining), Some(Id::WidgetOptToggle(k, 2)));
                b.row(ROW_H, "Sync with Now Playing", Some("Use the playing song's colors for bars, liquids, and dials"), Ctl::Toggle(o.sync_now_playing), Some(Id::WidgetOptToggle(k, 3)));
                let sync_reason = o.sync_now_playing.then_some("Turn off Sync with Now Playing to pick a preset or custom color");
                b.row_disabled(
                    ROW_H,
                    "Bar & liquid color",
                    Some("Follow your theme accent or pick a preset or custom color"),
                    Ctl::Seg(vec!["Accent", "Custom"], Some(usize::from(o.color.is_some()))),
                    Some(Id::WidgetOptSeg(k, 3)),
                    sync_reason,
                );
                let sw_sel = TINT_SWATCHES.iter().position(|&h| o.color == Some(h));
                b.row_disabled(
                    68.0,
                    "Color presets",
                    Some("Pick a preset swatch or + for a custom color"),
                    Ctl::Swatches(TINT_SWATCHES.iter().map(|&h| C::rgb(h)).collect(), sw_sel),
                    Some(Id::AiLimitsSwatch),
                    sync_reason,
                );
                if !o.sync_now_playing && self.color_picker == Some(ColorTarget::AiLimits) {
                    let (h, s, v) = self.picker_hsv
                        .filter(|p| p.0 == ColorTarget::AiLimits)
                        .map(|p| (p.1, p.2, p.3))
                        .unwrap_or_else(|| crate::dock::pulse::color::to_hsv(ColorTarget::AiLimits.read(cfg)));
                    let preview = crate::dock::pulse::color::from_hsv(h, s, v);
                    b.row(156.0, "", None, Ctl::ColorPicker { h, s, v, hex: pulse_page::hex_of(preview) }, Some(Id::PickerSv(ColorTarget::AiLimits)));
                }
                Self::popup_row(b, "Accounts", "Connect or disconnect in the widget's popup", "Open popup", k, cfg);
            }
            Kind::Battery => {
                b.row(ROW_H, "Style", None, Ctl::Seg(vec!["Battery", "Ring", "Core", "Dots", "Gauge"], pos(&BATTERIES, &cfg.battery_style)), Some(Id::BatteryStyle));
                use crate::widgets::battery::{BatteryClick, Opts, CHARGE_LEVELS, LOW_LEVELS};
                let o: Opts = cfg.opt(k.id());
                let chosen = |level: Option<u8>, all: &[u8]| match level {
                    None => Some(0),
                    Some(v) => all.iter().position(|&a| a == v).map(|n| n + 1),
                };
                let click = usize::from(o.click == BatteryClick::Details);
                b.row(ROW_H, "Click", Some("Details are also in the right-click menu"), Ctl::Seg(vec!["Windows settings", "Battery details"], Some(click)), Some(Id::WidgetOptSeg(k, 0)));
                b.row(ROW_H, "Low battery alert", Some("A card when the level drops to this"), Ctl::Seg(vec!["Off", "10%", "15%", "20%", "25%", "30%"], chosen(o.low_level(), &LOW_LEVELS)), Some(Id::WidgetOptSeg(k, 1)));
                b.row(ROW_H, "Charge limit reminder", Some("A card to unplug at this level"), Ctl::Seg(vec!["Off", "80%", "85%", "90%", "95%", "100%"], chosen(o.charge_level(), &CHARGE_LEVELS)), Some(Id::WidgetOptSeg(k, 2)));
            }
            Kind::Pomodoro => {
                let p = &cfg.pomodoro;
                let o: crate::widgets::focus::PomodoroOpts = cfg.opt(k.id());
                let bar_idx = match o.bar_style {
                    crate::widgets::focus::PomodoroBarStyle::None => 0,
                    crate::widgets::focus::PomodoroBarStyle::SlimBar => 1,
                    crate::widgets::focus::PomodoroBarStyle::CapsuleFill => 2,
                };
                b.row(ROW_H, "Left click", Some("What a click does. The popup is also in the right-click menu"), Ctl::Seg(vec!["Start and pause", "Open the popup"], pos(&CLOCK_CLICKS, &o.click)), Some(Id::WidgetOptSeg(k, 1)));
                b.row(ROW_H, "Daily goal", Some("Focus rounds to reach each day, shown in the popup"), Ctl::Seg(vec!["Off", "4", "6", "8", "10"], pos(&GOALS, &o.daily_goal)), Some(Id::WidgetOptSeg(k, 2)));
                b.row(ROW_H, "Progress bar", Some("Extra progress indicator on the dock"), Ctl::Seg(vec!["None", "Slim bar", "Capsule"], Some(bar_idx)), Some(Id::WidgetOptSeg(k, 0)));
                look_rows(b, k, (o.button, o.time, o.tone, o.vertical), "Tomato and Text override synced colors. Breaks stay green on Tomato");
                if self.preset_row(b, "Rhythm", Some("Focus and break minutes"), Preset::Pomodoro, cfg) {
                    b.row(ROW_H, "Focus duration", Some("Length of each focus session"), Ctl::Slider { value: frac(p.focus_min as f32, 5.0, 90.0), readout: format!("{}m", p.focus_min) }, Some(Id::PomodoroFocus));
                    b.row(ROW_H, "Short break", None, Ctl::Slider { value: frac(p.short_break_min as f32, 1.0, 30.0), readout: format!("{}m", p.short_break_min) }, Some(Id::PomodoroShort));
                    b.row(ROW_H, "Long break", None, Ctl::Slider { value: frac(p.long_break_min as f32, 5.0, 60.0), readout: format!("{}m", p.long_break_min) }, Some(Id::PomodoroLong));
                    b.row(ROW_H, "Rounds before long", None, Ctl::Slider { value: frac(p.rounds_before_long as f32, 1.0, 8.0), readout: format!("{}", p.rounds_before_long) }, Some(Id::PomodoroRounds));
                }
                let chips = vec![
                    chip("Timer on dock", "Show the time left on the dock", o.show_time, Id::WidgetOptToggle(k, 0)),
                    chip("Round dots", "A dot for each round finished today", o.round_dots, Id::WidgetOptToggle(k, 4)),
                    chip("Auto-start breaks", "A break starts when a focus round ends", o.auto_start_breaks, Id::WidgetOptToggle(k, 1)),
                    chip("Auto-start focus", "The next focus round starts when a break ends", o.auto_start_focus, Id::WidgetOptToggle(k, 2)),
                    chip("Chime", "Play a sound when a round ends", o.chime, Id::WidgetOptToggle(k, 3)),
                    chip("Focus mode", "Hide distractions and tint glass during focus rounds", cfg.focus_mode, Id::FocusMode),
                ];
                b.group(env, "Options", "How the timer behaves", chips);
            }
            Kind::Timer => {
                let o: crate::widgets::focus::TimerOpts = cfg.opt(k.id());
                b.row(ROW_H, "Left click", Some("What a click does. The popup is also in the right-click menu"), Ctl::Seg(vec!["Start and pause", "Open the popup"], pos(&CLOCK_CLICKS, &o.click)), Some(Id::WidgetOptSeg(k, 0)));
                let bar_idx = match o.bar_style {
                    crate::widgets::focus::PomodoroBarStyle::None => 0,
                    crate::widgets::focus::PomodoroBarStyle::SlimBar => 1,
                    crate::widgets::focus::PomodoroBarStyle::CapsuleFill => 2,
                };
                b.row(ROW_H, "Progress bar", Some("Extra progress indicator on the dock"), Ctl::Seg(vec!["None", "Slim bar", "Capsule"], Some(bar_idx)), Some(Id::WidgetOptSeg(k, 1)));
                look_rows(b, k, (o.button, o.time, o.tone, o.vertical), "Tomato and Text override synced colors");
                b.group(env, "Show", "What the widget shows", vec![chip("Timer on dock", "Show the time left on the dock", o.show_time, Id::WidgetOptToggle(k, 0))]);
                if self.preset_row(b, "Default duration", Some("Starting length for new timers"), Preset::Timer, cfg) {
                    b.row(ROW_H, "Custom duration", None, Ctl::Slider { value: frac(cfg.timer_minutes as f32, 1.0, 120.0), readout: format!("{}m", cfg.timer_minutes) }, Some(Id::TimerMinutes));
                }
            }
            Kind::Stopwatch => {
                let o: crate::widgets::focus::StopwatchOpts = cfg.opt(k.id());
                b.row(ROW_H, "Left click", Some("What a click does. The popup is also in the right-click menu"), Ctl::Seg(vec!["Start and pause", "Open the popup"], pos(&CLOCK_CLICKS, &o.click)), Some(Id::WidgetOptSeg(k, 0)));
                look_rows(b, k, (o.button, o.time, o.tone, o.vertical), "Tomato and Text override synced colors");
                b.group(env, "Show", "What the widget shows", vec![chip("Time on dock", "Show the elapsed time on the dock", o.show_time, Id::WidgetOptToggle(k, 0))]);
            }
            Kind::Todos => {
                let o: crate::widgets::todos::Opts = cfg.opt(k.id());
                let chips = vec![
                    chip("Progress ring", "Show progress as a ring", o.ring, Id::WidgetOptToggle(k, 0)),
                    chip("Count badge", "Show how many are open", o.show_badge, Id::WidgetOptToggle(k, 1)),
                    chip("Hide completed", "Leave finished todos out of the list", o.hide_completed, Id::WidgetOptToggle(k, 2)),
                    chip("Next task on dock", "Show the next open task beside the icon when space allows", o.show_next_task, Id::WidgetOptToggle(k, 3)),
                ];
                b.group(env, "Display", "How todos are shown", chips);
                b.row(ROW_H, "Count", Some("What the number on the dock counts"), Ctl::Seg(vec!["Open todos", "Due today and overdue"], Some(o.count as usize)), Some(Id::WidgetOptSeg(k, 0)));
                b.row(ROW_H, "Sort", Some("Order of the list"), Ctl::Seg(vec!["My order", "By due time", "By priority"], Some(o.sort as usize)), Some(Id::WidgetOptSeg(k, 1)));
                pulse_page::chips(b, env, "Remind me", None, ["At the time", "10 min before", "1 hour before", "Never"].map(str::to_string).to_vec(), Some(o.remind as usize), Id::WidgetOptSeg(k, 2));
                b.row(ROW_H, "Morning reminder for dated todos", Some("At 09:00, for todos with a day but no time"), Ctl::Toggle(o.morning), Some(Id::WidgetOptToggle(k, 4)));
            }
            Kind::Notes => {
                let o: crate::widgets::notes::Opts = cfg.opt(k.id());
                let chips = vec![
                    chip("Icon only", "Leave the note's text off the dock", o.icon_only, Id::WidgetOptToggle(k, 0)),
                    chip("Count badge", "Show how many notes there are", o.show_badge, Id::WidgetOptToggle(k, 1)),
                ];
                b.group(env, "Display", "How notes are shown", chips);
            }
            Kind::Clipboard => {
                let o: crate::widgets::clips::ClipsCfg = cfg.opt(k.id());
                let chips = vec![
                    chip("Record in background", "Keep history while SuiDock runs, even off the dock", cfg.background_clipboard, Id::WidgetOptToggle(k, 1)),
                    chip("Save text history", "Keep copied text on this PC between restarts; off deletes the saved file", o.persist, Id::WidgetOptToggle(k, 2)),
                    chip("Clear on exit", "Drop unpinned entries when SuiDock closes", o.clear_on_exit, Id::WidgetOptToggle(k, 0)),
                ];
                b.group(env, "History", "What is recorded and kept", chips);
                b.row(ROW_H, "Max history items", None, Ctl::Slider { value: frac(o.clamped_max() as f32, 10.0, 100.0), readout: format!("{}", o.clamped_max()) }, Some(Id::ClipsMaxItems));
                // There is a history to clear only while something is recording it.
                if cfg.background_clipboard || on_any_dock(cfg, k) || searching {
                    let clear = self.armed_label(Id::ClipsClear, "Clear history", "Click to confirm");
                    b.actions("Unpinned entries", None, vec![action(clear, "delete_sweep", Id::ClipsClear).danger()]);
                }
            }
            Kind::ScreenTime | Kind::Timeline => {
                if k == Kind::ScreenTime {
                    let o: screentime::ScreenOpts = cfg.opt(k.id());
                    reading_rows(b, k, 0, o.look, vec!["Hourglass", "Chart", "Eye", "Devices"]);
                    b.row(ROW_H, "Time format", None, Ctl::Seg(vec!["3 h 12 m", "3:12", "3.2 h"], pos(&screentime::FORMATS, &o.format)), Some(Id::WidgetOptSeg(k, 4)));
                    b.row(ROW_H, "Daily limit", Some("The widget turns amber past it. Without one, the ring fills over 8 h"), Ctl::Seg(vec!["Off", "2h", "4h", "6h", "8h", "10h"], pos(&SCREEN_LIMITS, &o.limit)), Some(Id::WidgetOptSeg(k, 5)));
                } else {
                    use screentime::{TimelineStyle, TIMELINE_STYLES};
                    let o: screentime::TimelineCfg = cfg.opt(k.id());
                    b.row(ROW_H, "Style", None, Ctl::Seg(vec!["Strip", "Hours", "Dial", "Share"], pos(&TIMELINE_STYLES, &o.style)), Some(Id::WidgetOptSeg(k, 0)));
                    b.row(ROW_H, "Color", Some("A color per category, or all in your accent"), Ctl::Seg(vec!["Categories", "Accent"], Some(usize::from(o.mono))), Some(Id::WidgetOptSeg(k, 1)));
                    if o.style != TimelineStyle::Ring || searching {
                        b.row(ROW_H, "Length", None, Ctl::Seg(vec!["Short", "Normal", "Long"], Some(usize::from(o.length))), Some(Id::WidgetOptSeg(k, 2)));
                    }
                    if matches!(o.style, TimelineStyle::Strip | TimelineStyle::Breakdown) || searching {
                        b.row(ROW_H, "Thickness", None, Ctl::Seg(vec!["Thin", "Medium", "Thick"], Some(usize::from(o.thickness))), Some(Id::WidgetOptSeg(k, 3)));
                    }
                    if matches!(o.style, TimelineStyle::Strip | TimelineStyle::Hours) || searching {
                        b.row(ROW_H, "Range", Some("The whole day, or from your first use until now"), Ctl::Seg(vec!["All day", "Since first use"], Some(usize::from(o.active_only))), Some(Id::WidgetOptSeg(k, 4)));
                    }
                    let chips = vec![
                        chip("Now marker", "A mark at the current time", o.now_marker, Id::WidgetOptToggle(k, 1)),
                        chip("Focus rounds", "Mark finished Pomodoro rounds", o.focus_bands, Id::WidgetOptToggle(k, 2)),
                        chip("Total", "Today's screen time beside the timeline", o.show_total, Id::WidgetOptToggle(k, 3)),
                    ];
                    b.group(env, "Show", "What the widget shows", chips);
                }
                b.row(ROW_H, "Count in background", Some("Track screen time & day timeline while SuiDock runs, even off-dock or fullscreen. Fully offline on this PC"), Ctl::Toggle(cfg.background_screen_time), Some(Id::WidgetOptToggle(k, 0)));
            }
            Kind::Downloads | Kind::Screenshots | Kind::Recent | Kind::Stack => {
                use crate::widgets::files::{FileSort, Opts};
                let o: Opts = cfg.opt(k.id());
                let sort = match o.sort { FileSort::Newest => 0, FileSort::Name => 1, FileSort::Size => 2 };
                b.row(ROW_H, "Sort order", None, Ctl::Seg(vec!["Newest", "Name", "Size"], Some(sort)), Some(Id::WidgetOptSeg(k, 0)));
                if self.preset_row(b, "Popup items", Some("The most the popup lists"), Preset::FileItems(k), cfg) {
                    b.row(ROW_H, "Custom item count", None, Ctl::Slider { value: frac(o.clamped_max() as f32, 5.0, 30.0), readout: format!("{}", o.clamped_max()) }, Some(Id::FilesMaxItems(k)));
                }
                if k == Kind::Downloads {
                    let hint = if o.folder.is_empty() {
                        crate::shell::folders::known_dir(Kind::Downloads)
                            .map(|p| format!("Default: {}", p.to_string_lossy()))
                            .unwrap_or_else(|| "Default Windows Downloads folder".to_string())
                    } else {
                        o.folder.clone()
                    };
                    let mut actions = vec![action("Choose", "folder_open", Id::DownloadsFolderPick)];
                    if !o.folder.is_empty() {
                        actions.push(action("Use default", "restart_alt", Id::DownloadsFolderReset));
                    }
                    actions.push(action("Open", "open_in_new", Id::FolderOpen(k)));
                    b.row_dyn(ROW_H, "Watched folder", Some(hint), Ctl::Buttons(actions), Some(Id::DownloadsFolderPick));
                }
                if k == Kind::Stack {
                    let mut actions = vec![action("Choose", "folder_open", Id::StackFolderPick)];
                    if !o.folder.is_empty() {
                        actions.push(action("Open", "open_in_new", Id::FolderOpen(k)));
                    }
                    actions.push(action("Add folder", "create_new_folder", Id::StackExtraAdd));
                    if !o.extra_folders.is_empty() {
                        actions.push(action("Clear extra", "close", Id::StackExtraClear).danger());
                    }
                    let hint = if o.folder.is_empty() {
                        "No folder chosen yet".to_string()
                    } else if o.extra_folders.is_empty() {
                        o.folder.clone()
                    } else {
                        format!("{} (+{} extra)", o.folder, o.extra_folders.len())
                    };
                    b.row_dyn(ROW_H, "Folder", Some(hint), Ctl::Buttons(actions), Some(Id::StackFolderPick));
                }
            }
            Kind::RecycleBin => {
                let o: crate::widgets::files::Opts = cfg.opt(k.id());
                let chips = vec![
                    chip("Count badge", "Show how many items are in the bin", o.show_badge, Id::WidgetOptToggle(k, 0)),
                    chip("Confirm before emptying", "Windows asks before the bin is emptied", o.confirm_empty, Id::WidgetOptToggle(k, 1)),
                ];
                b.group(env, "Options", "The badge and emptying", chips);
                let empty = self.armed_label(Id::BinEmpty, "Empty", "Confirm empty");
                b.actions("Recycle Bin", None, vec![
                    action("Open", "open_in_new", Id::BinOpen),
                    action(empty, "delete_sweep", Id::BinEmpty).danger(),
                ]);
            }
            Kind::VirtualDesktops => {
                use crate::widgets::start_icon::{self, State};
                use crate::widgets::vdesktop::{Opts, VDesktopStyle, PRESETS};
                let o: Opts = cfg.opt(k.id());
                let style = VDesktopStyle::ALL.iter().position(|s| *s == o.style);
                b.row(ROW_H, "Style", Some("Tiles switch desktops with one click"), Ctl::Seg(vec!["Dots", "Numbers", "Names", "Tiles", "Icon"], style), Some(Id::WidgetOptSeg(k, 0)));
                if o.style != VDesktopStyle::Icon || searching {
                    b.row(ROW_H, "Layout", Some("Vertical stacks dots, tiles, or the icon and text"), Ctl::Seg(vec!["Horizontal", "Vertical"], Some(o.vertical as usize)), Some(Id::WidgetOptSeg(k, 2)));
                }
                if o.style.has_icon() || searching {
                    let image = o.image_name();
                    let selected = image.is_none().then(|| PRESETS.iter().position(|p| *p == o.preset())).flatten();
                    b.row(pulse_page::icon_row_height(b, PRESETS.len()), "Icon", None, Ctl::Icons(&PRESETS, selected), Some(Id::WidgetOptSeg(k, 1)));
                    let hint = match image.map(|name| start_icon::state(k, name).0) {
                        None => "PNG, JPG, GIF, WebP, BMP, ICO or TIFF, up to 8 MB".to_string(),
                        Some(State::Loading) => "Loading your image...".to_string(),
                        Some(State::Failed(e)) => format!("Could not show your image: {e}"),
                        Some(State::Ready(_)) => "Showing your image".to_string(),
                    };
                    let mut actions = vec![action("Choose", "folder_open", Id::DesktopsImagePick)];
                    if image.is_some() {
                        actions.push(action("Use a preset", "close", Id::DesktopsImageReset));
                    }
                    b.row_dyn(ROW_H, "Custom image", Some(hint), Ctl::Buttons(actions), Some(Id::DesktopsImagePick));
                }
                let mut chips = vec![
                    chip("Wheel switches desktops", "Scroll over the widget to change desktop", o.wheel_switch, Id::WidgetOptToggle(k, 0)),
                    chip("Manage button", "A button on the widget to rename, re-icon or close desktops", o.manage_button, Id::WidgetOptToggle(k, 2)),
                ];
                if o.style == VDesktopStyle::Dots || searching {
                    chips.push(chip("Active capsule", "Stretch the active desktop dot into a pill", o.active_capsule, Id::WidgetOptToggle(k, 1)).off_if((o.style != VDesktopStyle::Dots).then_some("Dots style only")));
                }
                b.group(env, "Options", "How the widget looks and answers the mouse", chips);
                Self::popup_row(b, "Desktops", "Switch, create, rename or close", "Manage", k, cfg);
                b.actions("Windows", None, vec![action("Task View", "open_in_new", Id::TaskViewOpen)]);
            }
            Kind::Start => {
                use crate::widgets::start_icon::{self, State, PRESETS};
                let o: start_icon::Opts = cfg.opt(k.id());
                let image = o.image_name();
                let selected = image.is_none().then(|| PRESETS.iter().position(|p| *p == o.preset())).flatten();
                b.row(pulse_page::icon_row_height(b, PRESETS.len()), "Icon", None, Ctl::Icons(&PRESETS, selected), Some(Id::WidgetOptSeg(k, 0)));
                let mut animated = false;
                let hint = match image.map(|name| start_icon::state(k, name).0) {
                    None => "PNG, JPG, GIF, WebP, BMP, ICO or TIFF, up to 8 MB".to_string(),
                    Some(State::Loading) => "Loading your image...".to_string(),
                    Some(State::Failed(e)) => format!("Could not show your image: {e}"),
                    Some(State::Ready(a)) => {
                        animated = a.animated();
                        if animated { format!("Showing your animation ({} frames)", a.frames.len()) } else { "Showing your image".to_string() }
                    }
                };
                let mut actions = vec![action("Choose", "folder_open", Id::StartImagePick)];
                if image.is_some() {
                    actions.push(action("Use a preset", "close", Id::StartImageReset));
                }
                b.row_dyn(ROW_H, "Custom image", Some(hint), Ctl::Buttons(actions), Some(Id::StartImagePick));
                if animated {
                    b.row(ROW_H, "Play animation", Some("Off shows the first frame. Stays still when Windows animation effects are off"), Ctl::Toggle(o.animate), Some(Id::WidgetOptToggle(k, 0)));
                }
            }
            Kind::ShowDesktop => {
                let o: crate::widgets::system::ShowDesktopOpts = cfg.opt(k.id());
                let chips = vec![
                    chip("Click peeks", "A click shows the desktop for a moment instead of minimizing windows", o.peek_only, Id::WidgetOptToggle(k, 0)),
                    chip("Hover peeks", "Point at Show desktop to see the desktop", cfg.desktop_peek, Id::DesktopPeek),
                ];
                b.group(env, "Desktop peek", "When the widget peeks at the desktop", chips);
            }
            Kind::Tray | Kind::TrayPins => {
                use crate::widgets::tray::{Opts, TraySort};
                let o: Opts = cfg.opt(Kind::Tray.id());
                let sort = match o.sort { TraySort::Arrival => 0, TraySort::Name => 1, TraySort::Color => 2, TraySort::PinnedFirst => 3 };
                let cols = [5usize, 6, 7, 8, 9].iter().position(|&c| c == o.clamped_cols());
                let pins = [0usize, 3, 6, 9, 12].iter().position(|&p| p == o.clamped_max_bar_pins());
                b.row(ROW_H, "Sort tray icons", None, Ctl::Seg(vec!["Default", "Name", "Color", "Pinned"], Some(sort)), Some(Id::WidgetOptSeg(k, 0)));
                b.row(ROW_H, "Max icons left of chevron", Some("Icons right of it have no limit"), Ctl::Seg(vec!["0", "3", "6", "9", "12"], pins), Some(Id::WidgetOptSeg(k, 2)));
                let chips = vec![
                    chip("Intercept tray icons", "Capture Windows notification icons into the dock", !o.no_intercept, Id::WidgetOptToggle(k, 0)),
                    chip("Pin indicators", "A dot or bar under pinned icons in the popup", o.show_pin_dots, Id::WidgetOptToggle(k, 1)),
                    chip("Compact spacing", "Less padding in the tray bar, pins and popup", o.compact, Id::WidgetOptToggle(k, 2)),
                    chip("Custom styling", "Your own tray bar, pin and popup appearance", o.custom_style, Id::WidgetOptToggle(k, 3)),
                ];
                b.group(env, "Options", "Which icons are captured and how they are shown", chips);
                if o.custom_style {
                    let chips = vec![
                        chip("Bar backdrop", "A rounded pill behind the tray icons on the dock", o.bar_pill, Id::WidgetOptToggle(k, 4)),
                        chip("Icon tiles", "A rounded tile behind each popup icon", o.icon_tiles, Id::WidgetOptToggle(k, 5)),
                        chip("Popup glass", "Glass behind the tray popup", o.popup_glass, Id::WidgetOptToggle(k, 6)),
                    ];
                    b.group(env, "Backgrounds", "What is drawn behind the icons and popup", chips);
                }
                let about = if o.custom_style { "Popup columns, icon sizes and popup glass" } else { "Popup columns" };
                if self.fine_tuning(b, More::Tray, about) {
                    b.row(ROW_H, "Popup grid columns", None, Ctl::Seg(vec!["5", "6", "7", "8", "9"], cols), Some(Id::WidgetOptSeg(k, 1)));
                    if o.custom_style {
                        let bar_px = o.clamped_bar_icon_size();
                        let pop_px = o.clamped_popup_icon_size();
                        let frost = o.clamped_popup_frost();
                        let tint = o.clamped_popup_tint_opacity();
                        let rad = o.clamped_popup_radius();
                        b.row(ROW_H, "Bar icon size", Some("Icon size in the tray bar and pins"), Ctl::Slider { value: frac(bar_px, 12.0, 28.0), readout: format!("{} px", bar_px.round() as i32) }, Some(Id::TrayBarIconSize));
                        b.row(ROW_H, "Popup icon size", Some("Icon size inside the tray popup grid"), Ctl::Slider { value: frac(pop_px, 14.0, 32.0), readout: format!("{} px", pop_px.round() as i32) }, Some(Id::TrayPopupIconSize));
                        if o.popup_glass || searching {
                            let glass_reason = if !cfg.panel_glass {
                                Some("Dock panel glass is off")
                            } else if !o.popup_glass {
                                Some("Popup glass is off")
                            } else {
                                None
                            };
                            b.row_disabled(ROW_H, "Popup frosting", Some("Backdrop blur strength on the tray popup"), Ctl::Slider { value: frac(frost, 0.0, 5.0), readout: format!("{:.1}", frost) }, Some(Id::TrayPopupFrost), glass_reason);
                            b.row_disabled(ROW_H, "Popup tint opacity", Some("Surface tint strength over the frosted backdrop"), Ctl::Slider { value: frac(tint, 0.0, 0.85), readout: format!("{}%", (tint * 100.0).round() as i32) }, Some(Id::TrayPopupTintOpacity), glass_reason);
                        }
                        b.row(ROW_H, "Popup corner radius", Some("Roundness of the tray popup window"), Ctl::Slider { value: frac(rad, 4.0, 24.0), readout: format!("{} px", rad.round() as i32) }, Some(Id::TrayPopupRadius));
                    }
                }
            }
            Kind::Search => {
                let pill = BarOpts::read(cfg).pill;
                b.group(env, "Show", "How the widget looks on the dock", vec![chip("Search box", "A search box on the dock instead of the icon", pill, Id::WidgetMenu(k, 1))]);
                b.actions("Command Bar", Some("Shortcut, placement and what it searches"), vec![action("All settings", "settings", Id::OpenBarSettings)]);
            }
            _ => {}
        }
    }

    /// The temperature widget's symbol, or the user's own picture.
    fn temp_icon_rows(&self, b: &mut Builder, k: Kind, o: &crate::widgets::monitors::Opts) {
        use crate::widgets::monitors::TEMP_ICONS;
        use crate::widgets::start_icon::{self, State};
        const TILES: [&str; 11] = [
            "auto_awesome", "thermostat", "device_thermostat", "local_fire_department", "developer_board", "memory",
            "hard_drive", "ac_unit", "mode_fan", "speed", "bolt",
        ];
        let image = start_icon::picture_name(k, &o.temp_image);
        let selected = image.is_none().then(|| TEMP_ICONS.iter().position(|i| *i == o.temp_icon).map_or(0, |n| n + 1));
        b.row(pulse_page::icon_row_height(b, TILES.len()), "Icon", None, Ctl::Icons(&TILES, selected), Some(Id::WidgetOptSeg(k, 7)));
        let hint = match image.map(|name| start_icon::state(k, name).0) {
            None => "The first icon above follows the hardware being read".to_string(),
            Some(State::Loading) => "Loading your image...".to_string(),
            Some(State::Failed(e)) => format!("Could not show your image: {e}"),
            Some(State::Ready(_)) => "Showing your image".to_string(),
        };
        let mut actions = vec![action("Choose", "folder_open", Id::TempImagePick)];
        if image.is_some() {
            actions.push(action("Use an icon", "close", Id::TempImageReset));
        }
        b.row_dyn(ROW_H, "Custom image", Some(hint), Ctl::Buttons(actions), Some(Id::TempImagePick));
    }

    /// A button that opens the popup where `k` keeps a list or a form of its own. The popup
    /// belongs to the widget on the dock, so there is none to open without one.
    fn popup_row(b: &mut Builder, label: &'static str, hint: &'static str, button: &'static str, k: Kind, cfg: &Config) {
        if on_any_dock(cfg, k) {
            b.actions(label, Some(hint), vec![action(button, "open_in_new", Id::WidgetPopup(k))]);
        } else {
            b.row(ROW_H, label, Some("Add this widget to the dock to change this"), Ctl::Detail(String::new()), None);
        }
    }

    pub(super) fn append_widget_style(&self, b: &mut Builder, k: Kind, env: &Env) {
        use crate::dock::widget_look::{BackdropStyle, LookColor, StylePreset, WidthMode};
        let look = env.cfg.look(k);
        let frac = |v: f32, lo: f32, hi: f32| ((v - lo) / (hi - lo)).clamp(0.0, 1.0);

        let preset = StylePreset::matching(&look);
        pulse_page::chips(
            b,
            env,
            "Style preset",
            Some("Quick visual treatment for this widget"),
            StylePreset::labels().iter().map(|s| (*s).to_string()).collect(),
            preset,
            Id::WidgetStylePreset(k),
        );

        let wm = match look.width_mode.unwrap_or(WidthMode::Auto) {
            WidthMode::Auto => 0,
            WidthMode::Roomy => 1,
            WidthMode::Wide => 2,
            WidthMode::Custom => 3,
        };
        b.row(
            ROW_H,
            "Width",
            Some("Minimum slot width with content centered"),
            Ctl::Seg(vec!["Auto", "Roomy", "Wide", "Custom"], Some(wm)),
            Some(Id::WidgetStyleWidth(k)),
        );
        if wm == 3 {
            let cw = look.custom_width.unwrap_or(80.0);
            b.row(
                ROW_H,
                "Custom width",
                None,
                Ctl::Slider { value: frac(cw, 24.0, 480.0), readout: format!("{} px", cw.round() as i32) },
                Some(Id::WidgetStyleCustomW(k)),
            );
        }

        let bd = match look.backdrop.unwrap_or(BackdropStyle::None) {
            BackdropStyle::None => 0,
            BackdropStyle::Pill => 1,
            BackdropStyle::Tile => 2,
            BackdropStyle::Outline => 3,
            BackdropStyle::Underline => 4,
            BackdropStyle::GlassChip => 5,
        };
        pulse_page::chips(
            b,
            env,
            "Backdrop",
            None,
            ["None", "Pill", "Tile", "Outline", "Underline", "Glass"].into_iter().map(str::to_string).collect(),
            Some(bd),
            Id::WidgetStyleBackdrop(k),
        );

        let iscale = look.icon_scale.unwrap_or(1.0);
        let is_sel = match look.icon_scale {
            None => 1,
            Some(s) if (s - 0.8).abs() < 0.03 => 0,
            Some(s) if (s - 1.0).abs() < 0.03 => 1,
            Some(s) if (s - 1.25).abs() < 0.03 => 2,
            Some(_) => 3,
        };
        b.row(
            ROW_H,
            "Icon scale",
            None,
            Ctl::Seg(vec!["S", "M", "L", "Custom"], Some(is_sel)),
            Some(Id::WidgetStyleIconScale(k)),
        );
        if is_sel == 3 {
            b.row(
                ROW_H,
                "Custom icon scale",
                None,
                Ctl::Slider { value: frac(iscale, 0.6, 1.6), readout: format!("{}%", (iscale * 100.0).round() as i32) },
                Some(Id::WidgetStyleIconScaleVal(k)),
            );
        }

        let color_idx = |c: Option<&LookColor>| match c {
            None | Some(LookColor::Theme) => Some(0),
            Some(LookColor::Muted) => Some(1),
            Some(LookColor::Accent) => Some(2),
            Some(LookColor::Custom(_)) => None,
        };
        b.row(
            ROW_H,
            "Icon color",
            None,
            Ctl::Seg(vec!["Theme", "Muted", "Accent"], color_idx(look.icon_color.as_ref())),
            Some(Id::WidgetStyleIconColor(k)),
        );
        b.row(
            ROW_H,
            "Text color",
            None,
            Ctl::Seg(vec!["Theme", "Muted", "Accent"], color_idx(look.text_color.as_ref())),
            Some(Id::WidgetStyleTextColor(k)),
        );

        b.group(
            env,
            "Dividers",
            "Vertical hairlines beside this widget",
            vec![
                chip("Line before", "Draw a thin divider before this widget", look.divider_before == Some(true), Id::WidgetStyleDivBefore(k)),
                chip("Line after", "Draw a thin divider after this widget", look.divider_after == Some(true), Id::WidgetStyleDivAfter(k)),
            ],
        );

        if self.fine_tuning(b, More::WidgetStyle, "Padding, outer spacing, backdrop opacity, radius and border") {
            let pad = look.pad.unwrap_or(0.0);
            let mb = look.margin_before.unwrap_or(0.0);
            let ma = look.margin_after.unwrap_or(0.0);
            let shape = look.backdrop_shape((env.cfg.bar_height() - 8.0).max(4.0), env.t);
            let (op, rad, bw) = (shape.opacity, shape.radius.min(24.0), shape.border);
            let backdrop = look.backdrop.unwrap_or_default();
            // Without a backdrop there is nothing to shape, and a line has no corners.
            let shaped = self.searching() || backdrop != BackdropStyle::None;
            let corners = self.searching() || !matches!(backdrop, BackdropStyle::None | BackdropStyle::Underline);
            b.row(ROW_H, "Inner padding", None, Ctl::Slider { value: frac(pad, 0.0, 32.0), readout: format!("{} px", pad.round() as i32) }, Some(Id::WidgetStylePad(k)));
            b.row(ROW_H, "Space before", None, Ctl::Slider { value: frac(mb, 0.0, 48.0), readout: format!("{} px", mb.round() as i32) }, Some(Id::WidgetStyleMarginBefore(k)));
            b.row(ROW_H, "Space after", None, Ctl::Slider { value: frac(ma, 0.0, 48.0), readout: format!("{} px", ma.round() as i32) }, Some(Id::WidgetStyleMarginAfter(k)));
            if shaped {
                b.row(ROW_H, "Backdrop opacity", None, Ctl::Slider { value: frac(op, 0.0, 1.0), readout: format!("{}%", (op * 100.0).round() as i32) }, Some(Id::WidgetStyleOpacity(k)));
            }
            if corners {
                b.row(ROW_H, "Corner radius", None, Ctl::Slider { value: frac(rad, 0.0, 24.0), readout: format!("{} px", rad.round() as i32) }, Some(Id::WidgetStyleRadius(k)));
            }
            if shaped {
                b.row(ROW_H, "Border width", None, Ctl::Slider { value: frac(bw, 0.0, 4.0), readout: format!("{:.1} px", bw) }, Some(Id::WidgetStyleBorder(k)));
            }
        }

        b.actions(
            "Apply style",
            Some("Copy this style to other widgets or clear it"),
            vec![
                action("Copy group", "content_copy", Id::WidgetStyleCopyGroup(k)),
                action("Apply all", "select_all", Id::WidgetStyleApplyAll(k)),
                action("Reset", "restart_alt", Id::WidgetStyleReset(k)).danger(),
            ],
        );
    }
}
