use super::opts::{Fields, Overflow};
use super::*;
use crate::config::Config;
use crate::theme::Tokens;
use windows::Win32::Foundation::{HWND, RECT};

fn config(opts: &Opts) -> Config {
    let mut cfg = Config::default();
    cfg.set_opt(Kind::NowPlaying.id(), opts);
    cfg
}

fn env<'a>(t: &'a Tokens, cfg: &'a Config) -> Env<'a> {
    Env {
        t,
        cfg,
        now: chrono::Local::now(),
        hwnd: HWND::default(),
        scale: 1.0,
        bar: cfg.bar_height(),
        icon: cfg.icon_size(),
        edge: cfg.edge,
        monitor: RECT::default(),
        window: RECT::default(),
        primary: true,
        multi: false,
        dock: None,
    }
}

fn playing(info: MediaInfo) -> NowPlaying {
    NowPlaying { info: Some(info), ..NowPlaying::default() }
}

fn song() -> MediaInfo {
    MediaInfo { title: "Song".into(), artist: "Band".into(), playing: true, duration_ms: 100_000, sources: 2, ..Default::default() }
}

#[test]
fn the_placeholder_has_something_to_show_even_when_idle_ones_hide() {
    let sample = NowPlaying::placeholder();
    let opts = Opts { hide_idle: true, ..Default::default() };
    assert!(sample.visible(&opts).is_some());
    assert!(sample.art.as_ref().is_some_and(|a| a.pair().is_some() && a.blur.is_some()));
}

#[test]
fn nothing_moves_unless_music_plays_and_something_is_meant_to() {
    let t = crate::theme::DARK;
    let classic = config(&Opts::default());
    let spinning = config(&Opts { art: ArtStyle::Vinyl, ..Default::default() });
    let paused = playing(MediaInfo { playing: false, ..song() });
    assert_eq!(paused.frame_ms(&env(&t, &spinning)), None);
    assert_eq!(paused.tick_ms(&env(&t, &spinning)), None);
    assert_eq!(playing(song()).frame_ms(&env(&t, &classic)), None);
    assert_eq!(playing(song()).tick_ms(&env(&t, &classic)), None);
    let still = config(&Opts { art: ArtStyle::Vinyl, motion: false, ..Default::default() });
    assert_eq!(playing(song()).frame_ms(&env(&t, &still)), None);
    if crate::sys::animations_enabled() {
        assert!(playing(song()).frame_ms(&env(&t, &spinning)).is_some());
    }
}

#[test]
fn buttons_stay_inside_in_order_and_are_hit_where_they_are() {
    let t = crate::theme::DARK;
    for layout in MediaLayout::ALL.iter().copied() {
        let opts = Opts { layout, show_switch: true, ..Default::default() };
        let cfg = config(&opts);
        let env = env(&t, &cfg);
        let w = playing(song());
        let r = Rect::new(10.0, 0.0, w.width(&env, 600.0), env.bar);
        let parts = w.parts(r, &env, &opts, 2);
        let wanted: &[usize] = if layout == MediaLayout::Compact { &[PLAY, SWITCH] } else { &[PREVIOUS, PLAY, NEXT, SWITCH] };
        assert_eq!(parts.buttons.iter().map(|b| b.0).collect::<Vec<_>>(), wanted, "{layout:?}");
        for (id, b) in &parts.buttons {
            assert!(b.x >= parts.text.right() - 0.5 && b.right() <= r.right(), "{layout:?} {id}");
            assert_eq!(w.button_at(Pt { x: b.cx(), y: b.cy() }, r, &env, &opts), Some(*id));
        }
        assert_eq!(w.button_at(Pt { x: r.x + 2.0, y: r.cy() }, r, &env, &opts), None);
    }
    let one = Opts { show_prev: false, show_next: false, show_switch: true, ..Default::default() };
    assert_eq!(NowPlaying::button_ids(&one, 1), [PLAY]);
    assert!(NowPlaying::button_ids(&Opts { show_controls: false, ..one }, 3).is_empty());
}

#[test]
fn a_click_seeks_only_on_the_progress_strip_and_only_when_asked() {
    let t = crate::theme::DARK;
    let opts = Opts { progress: Progress::Line, click_seek: true, ..Default::default() };
    let cfg = config(&opts);
    let env = env(&t, &cfg);
    let w = playing(song());
    let r = Rect::new(0.0, 0.0, 300.0, env.bar);
    let strip = progress::seek_rect(Progress::Line, r, PAD).unwrap();
    let at = Pt { x: strip.cx(), y: strip.bottom() - 2.0 };
    assert_eq!(w.seek_at(at, r, &env, &opts), Some(50_000));
    assert_eq!(w.seek_at(Pt { x: strip.cx(), y: r.cy() }, r, &env, &opts), None);
    assert_eq!(w.seek_at(at, r, &env, &Opts { click_seek: false, ..opts.clone() }), None);
    assert_eq!(playing(MediaInfo { duration_ms: 0, ..song() }).seek_at(at, r, &env, &opts), None);
}

#[test]
fn width_keeps_to_its_room_for_every_style_and_any_words() {
    let t = crate::theme::DARK;
    let all = Fields { title: true, artist: true, subtitle: true, album: true, album_artist: true, genre: true, track: true, player: true, time: true };
    let long = MediaInfo { title: "ひとりごと ".repeat(40), artist: "W".repeat(300), ..song() };
    for style in ArtStyle::ALL.iter().copied() {
        for layout in MediaLayout::ALL.iter().copied() {
            let opts = Opts { art: style, layout, fields: all, overflow: Overflow::Scroll, visualizer: Visualizer::Bars, ..Default::default() };
            let cfg = config(&opts);
            let env = env(&t, &cfg);
            for info in [song(), long.clone(), MediaInfo { playing: true, ..Default::default() }] {
                for max in [120.0, 300.0, 600.0] {
                    let w = playing(info.clone()).width(&env, max);
                    assert!(w > 0.0 && w <= max, "{style:?} {layout:?} {max} {w}");
                }
            }
        }
    }
}

#[test]
fn an_endless_line_asks_for_smoother_frames_only_while_it_runs() {
    let t = crate::theme::DARK;
    let ms = |overflow, playing_now, scrolling| {
        let cfg = config(&Opts { overflow, ..Default::default() });
        let w = playing(MediaInfo { playing: playing_now, ..song() });
        w.scrolling.set(scrolling);
        w.frame_ms(&env(&t, &cfg))
    };
    assert_eq!(ms(Overflow::Endless, false, true), None);
    assert_eq!(ms(Overflow::Endless, true, false), None);
    if crate::sys::animations_enabled() {
        assert!(ms(Overflow::Endless, true, true) < ms(Overflow::Scroll, true, true));
    }
}

#[test]
fn nothing_listens_while_the_screen_is_out_of_sight() {
    let t = crate::theme::DARK;
    let opts = Opts { viz_real: true, visualizer: Visualizer::Bars, ..Default::default() };
    let cfg = config(&opts);
    let env = env(&t, &cfg);
    let mut w = playing(song());
    w.listener.replace(Some(Default::default()));
    w.unseen(true);
    assert!(w.listener.borrow().is_none());
    w.levels(&env, &opts, true);
    assert!(w.listener.borrow().is_none());
    w.unseen(false);
    away::set_locked(true);
    w.levels(&env, &opts, true);
    assert!(w.listener.borrow().is_none());
    away::set_locked(false);
}

#[test]
fn wider_art_and_a_visualizer_leave_the_words_their_room() {
    let t = crate::theme::DARK;
    let long = MediaInfo { title: "A very long song title that never fits".into(), ..song() };
    let text = |opts: Opts| {
        let cfg = config(&opts);
        let env = env(&t, &cfg);
        let w = playing(long.clone());
        let r = Rect::new(0.0, 0.0, w.width(&env, 600.0), env.bar);
        w.parts(r, &env, &opts, 1).text.w
    };
    let classic = text(Opts::default());
    for opts in [Opts { art: ArtStyle::Cassette, ..Default::default() }, Opts { art: ArtStyle::Sleeve, visualizer: Visualizer::Bars, ..Default::default() }] {
        assert!((text(opts) - classic).abs() < 0.5);
    }
}

#[test]
fn art_alone_has_the_same_gap_on_both_sides() {
    let t = crate::theme::DARK;
    let none = Fields { title: false, artist: false, ..Default::default() };
    for visualizer in [Visualizer::Off, Visualizer::Bars] {
        let opts = Opts { fields: none, show_controls: false, visualizer, ..Default::default() };
        let cfg = config(&opts);
        let env = env(&t, &cfg);
        let w = playing(song());
        let r = Rect::new(10.0, 0.0, w.width(&env, 600.0), env.bar);
        let parts = w.parts(r, &env, &opts, 1);
        let last = parts.beside.unwrap_or(parts.art);
        assert!((parts.art.x - r.x - (r.right() - last.right())).abs() < 0.5, "{visualizer:?}");
    }
}

#[test]
fn a_new_track_marks_a_change_and_drops_the_old_cover() {
    let t = crate::theme::DARK;
    let cfg = config(&Opts::default());
    let env = env(&t, &cfg);
    let mut w = NowPlaying::new();
    w.notify(&Note::Event(&Event::Media(Some(song()))), &env);
    assert!(w.changed.is_none());
    let art = Event::Artwork { key: song().track_key(), art: Some(Pixels::solid(8, 8, [0, 0, 255, 255])), colors: CoverColors::default() };
    w.notify(&Note::Event(&art), &env);
    assert!(w.cover(&song()).is_some());
    assert!(!w.notify(&Note::Event(&Event::Media(Some(MediaInfo { position_ms: 3000, ..song() }))), &env));
    w.notify(&Note::Event(&Event::Media(Some(MediaInfo { title: "Next".into(), ..song() }))), &env);
    assert!(w.changed.is_some() && w.art.is_none());
}

/// Every art style and look, drawn on a real device:
/// `SUIDOCK_FRAMES=<folder> cargo test media_frames -- --ignored --nocapture`
#[test]
#[ignore]
fn media_frames() {
    let Some(dir) = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from) else { return };
    let gpu = crate::render::Gpu::new(false).unwrap();
    let t = crate::theme::DARK;
    let mut cases: Vec<(String, Opts)> = ArtStyle::ALL.iter().map(|&art| (format!("art {art:?}"), Opts { art, tonearm: true, ..Default::default() })).collect();
    cases.extend((0..opts::LOOKS.len()).map(|i| (format!("look {}", opts::LOOKS[i]), Opts::default().with_look(i))));
    cases.extend(Progress::ALL.iter().map(|&progress| (format!("progress {progress:?}"), Opts { progress, buttons: ButtonStyle::Ring, ..Default::default() })));
    cases.extend(Visualizer::ALL.iter().map(|&visualizer| (format!("visualizer {visualizer:?}"), Opts { visualizer, karaoke: true, ..Default::default() })));
    let long = Fields { album: true, album_artist: true, genre: true, ..Default::default() };
    cases.extend([Overflow::Scroll, Overflow::Endless].map(|overflow| (format!("text {overflow:?}"), Opts { overflow, fields: long, ..Default::default() })));
    let (w, row) = (420u32, 56u32);
    let h = row * cases.len() as u32;
    let target = crate::dock::pulse::render_check::Target::new(&gpu, w, h, 1.0);
    let base = Config::default();
    // Long enough for a record to be out of its sleeve.
    NowPlaying::placeholder();
    std::thread::sleep(std::time::Duration::from_millis(600));
    target.paint(&gpu, None, &|_| {
        let mut cv = Canvas::new(&gpu, 1.0);
        cv.fill_rect(Rect::new(0.0, 0.0, w as f32, h as f32), t.surface_solid);
        for (i, (name, o)) in cases.iter().enumerate() {
            let cfg = config(o);
            let env = env(&t, &cfg);
            let sample = NowPlaying::placeholder();
            let width = sample.width(&env, 300.0);
            let r = Rect::new(120.0, i as f32 * row as f32 + (row as f32 - base.bar_height()) / 2.0, width, env.bar);
            cv.fill_rrect(r, crate::theme::RADIUS_MD, t.surface2);
            cv.text(name, Rect::new(8.0, r.y, 110.0, r.h), 11.0, 500, t.text2, crate::render::text::Align::Leading);
            sample.draw(&mut cv, r, &env);
        }
    });
    std::fs::write(dir.join(format!("media_{w}x{h}.bgra")), target.pixels(&gpu)).unwrap();
    // The device is left to the process exit: releasing it here can hang.
    std::mem::forget((target, gpu));
}
