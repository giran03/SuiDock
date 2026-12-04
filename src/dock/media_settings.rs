//! The Now playing widget's settings: one card for each group of its styling, and what a
//! pick or a switch there stores.

use super::*;
use crate::widgets::media::opts::{
    ArtStyle, Background, ButtonStyle, MediaLayout, Overflow, Paint, Progress, Record, Size, Spin, Strength, TextAlign, Transition, Visualizer, LOOKS,
};
use crate::widgets::media::Opts;

// Segments and rows of choices. Saved ids: keep the numbers.
const LAYOUT: u8 = 0;
const LOOK: u8 = 1;
const TEXT_SIZE: u8 = 2;
const ALIGN: u8 = 3;
const FONT: u8 = 4;
const OVERFLOW: u8 = 5;
const TITLE_COLOR: u8 = 6;
const DETAIL_COLOR: u8 = 7;
const ART: u8 = 8;
const ART_SIZE: u8 = 9;
const SPIN: u8 = 10;
const RECORD: u8 = 11;
const BACKGROUND: u8 = 12;
const STRENGTH: u8 = 13;
const PROGRESS: u8 = 14;
const VISUALIZER: u8 = 15;
const VIZ_PLACE: u8 = 16;
const BUTTONS: u8 = 17;
const TRANSITION: u8 = 18;

// Switches.
const CONTROLS: u8 = 0;
const HIDE_IDLE: u8 = 1;
const PLACEHOLDER: u8 = 3;
const TITLE: u8 = 4;
const ARTIST: u8 = 5;
const SUBTITLE: u8 = 6;
const ALBUM: u8 = 7;
const ALBUM_ARTIST: u8 = 8;
const GENRE: u8 = 9;
const TRACK: u8 = 10;
const PLAYER: u8 = 11;
const TIME: u8 = 12;
const UPPERCASE: u8 = 13;
const KARAOKE: u8 = 14;
const DRIFT: u8 = 15;
const TONEARM: u8 = 16;
const GLOW: u8 = 17;
const CLICK_SEEK: u8 = 18;
const REAL_SOUND: u8 = 19;
const PREV: u8 = 20;
const PLAY: u8 = 21;
const NEXT: u8 = 22;
const SWITCH: u8 = 23;
const HOVER: u8 = 24;
const DIM: u8 = 25;
const MOTION: u8 = 26;

const SIZES: [&str; 3] = ["S", "M", "L"];
const SURPRISE: &str = "Surprise me";

fn stored(c: &Config) -> Opts {
    c.opt(Kind::NowPlaying.id())
}

pub(super) fn apply_seg(c: &mut Config, slot: u8, i: usize) {
    let mut o = stored(c);
    match slot {
        LAYOUT => o.layout = MediaLayout::at(i),
        LOOK if i < LOOKS.len() => o = o.with_look(i),
        LOOK => {
            let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
            o = o.surprise(seed);
        }
        TEXT_SIZE => o.text_size = Size::at(i),
        ALIGN => o.align = TextAlign::at(i),
        FONT => o.mono = i == 1,
        OVERFLOW => o.overflow = Overflow::at(i),
        TITLE_COLOR => o.title_color = Paint::at(i),
        DETAIL_COLOR => o.detail_color = Paint::at(i),
        ART => o.art = ArtStyle::at(i),
        ART_SIZE => o.art_size = Size::at(i),
        SPIN => o.spin = Spin::at(i),
        RECORD => o.record = Record::at(i),
        BACKGROUND => o.set_backdrop(Background::at(i)),
        STRENGTH => o.strength = Strength::at(i),
        PROGRESS => o.progress = Progress::at(i),
        VISUALIZER => o.visualizer = Visualizer::at(i),
        VIZ_PLACE => o.viz_behind = i == 1,
        BUTTONS => o.buttons = ButtonStyle::at(i),
        TRANSITION => o.transition = Transition::at(i),
        _ => return,
    }
    c.set_opt(Kind::NowPlaying.id(), &o);
}

fn switch(o: &mut Opts, slot: u8) -> Option<&mut bool> {
    let f = &mut o.fields;
    Some(match slot {
        CONTROLS => &mut o.show_controls,
        HIDE_IDLE => &mut o.hide_idle,
        PLACEHOLDER => &mut o.placeholder_preview,
        TITLE => &mut f.title,
        ARTIST => &mut f.artist,
        SUBTITLE => &mut f.subtitle,
        ALBUM => &mut f.album,
        ALBUM_ARTIST => &mut f.album_artist,
        GENRE => &mut f.genre,
        TRACK => &mut f.track,
        PLAYER => &mut f.player,
        TIME => &mut f.time,
        UPPERCASE => &mut o.uppercase,
        KARAOKE => &mut o.karaoke,
        DRIFT => &mut o.drift,
        TONEARM => &mut o.tonearm,
        GLOW => &mut o.glow,
        CLICK_SEEK => &mut o.click_seek,
        REAL_SOUND => &mut o.viz_real,
        PREV => &mut o.show_prev,
        PLAY => &mut o.show_play,
        NEXT => &mut o.show_next,
        SWITCH => &mut o.show_switch,
        HOVER => &mut o.hover_controls,
        DIM => &mut o.dim_paused,
        MOTION => &mut o.motion,
        _ => return None,
    })
}

pub(super) fn apply_toggle(c: &mut Config, slot: u8) {
    let mut o = stored(c);
    let Some(on) = switch(&mut o, slot) else { return };
    *on = !*on;
    c.set_opt(Kind::NowPlaying.id(), &o);
}

fn toggle(slot: u8) -> Id {
    Id::WidgetOptToggle(Kind::NowPlaying, slot)
}

fn pick(slot: u8) -> Id {
    Id::WidgetOptSeg(Kind::NowPlaying, slot)
}

fn seg(b: &mut Builder, label: &'static str, hint: Option<&'static str>, labels: Vec<&'static str>, sel: usize, slot: u8) {
    b.row(ROW_H, label, hint, Ctl::Seg(labels, Some(sel)), Some(pick(slot)));
}

fn choices(b: &mut Builder, env: &Env, label: &str, hint: Option<&'static str>, labels: Vec<&'static str>, sel: Option<usize>, slot: u8) {
    pulse_page::chips(b, env, label, hint, labels.into_iter().map(String::from).collect(), sel, pick(slot));
}

fn card(b: &mut Builder, title: &'static str, icon: &'static str) {
    b.end();
    b.section(title, Some(icon));
    b.card();
}

impl Customize {
    /// The cards of the Now playing settings; the first goes into the card already open.
    pub(super) fn append_media_settings(&self, b: &mut Builder, env: &Env) {
        let cfg = env.cfg;
        let o = stored(cfg);
        let searching = self.searching();
        let layout = o.layout.index();
        // About the settings preview just above, not the dock: first, and in a card of its own.
        b.row(ROW_H, "Placeholder preview", Some("Style with a sample track instead of what is playing"), Ctl::Toggle(o.placeholder_preview), Some(toggle(PLACEHOLDER)));

        card(b, "Looks", "wb_twilight");
        let looks = LOOKS.iter().copied().chain([SURPRISE]).collect();
        choices(b, env, "Look", Some("A starting point: everything below stays adjustable"), looks, o.look(), LOOK);

        card(b, "Layout", "grid_view");
        seg(b, "Layout", None, MediaLayout::labels(), layout, LAYOUT);
        if self.preset_row(b, "Max width", None, Preset::MediaWidth, cfg) {
            let w = o.clamped_max_width();
            let value = ((w - 100.0) / 240.0).clamp(0.0, 1.0);
            b.row(ROW_H, "Custom width", None, Ctl::Slider { value, readout: format!("{} px", w.round() as i32) }, Some(Id::MediaMaxWidth));
        }

        card(b, "Text", "description");
        let f = o.fields;
        let fields = [
            ("Title", "The track's name", f.title, TITLE),
            ("Artist", "Who plays it", f.artist, ARTIST),
            ("Subtitle", "Shown by some players and videos", f.subtitle, SUBTITLE),
            ("Album", "The album's name", f.album, ALBUM),
            ("Album artist", "Who the album is by", f.album_artist, ALBUM_ARTIST),
            ("Genre", "When the player reports one", f.genre, GENRE),
            ("Track number", "Place on the album", f.track, TRACK),
            ("Player", "The app that is playing", f.player, PLAYER),
            ("Time", "Elapsed and total", f.time, TIME),
        ];
        let fields = fields.into_iter().map(|(label, about, on, slot)| chip(label, about, on, toggle(slot))).collect();
        b.group(env, "Show", "The first one with something to say is the top line", fields);
        seg(b, "Text size", None, SIZES.to_vec(), o.text_size.index(), TEXT_SIZE);
        seg(b, "Alignment", None, TextAlign::labels(), o.align.index(), ALIGN);
        seg(b, "Font", None, vec!["Standard", "Mono"], usize::from(o.mono), FONT);
        seg(b, "Long text", Some("Scroll rests at each round; Endless never stops"), Overflow::labels(), o.overflow.index(), OVERFLOW);
        b.row(ROW_H, "Uppercase", None, Ctl::Toggle(o.uppercase), Some(toggle(UPPERCASE)));

        card(b, "Colors", "palette");
        choices(b, env, "Title color", Some("From cover follows each song's art"), Paint::labels(), o.title_color.index(), TITLE_COLOR);
        choices(b, env, "Details color", None, Paint::labels(), o.detail_color.index(), DETAIL_COLOR);
        let effects = vec![
            chip("Karaoke sweep", "The title fills with color as the song plays", o.karaoke, toggle(KARAOKE)),
            chip("Color drift", "Cover colors sway from one to the other", o.drift, toggle(DRIFT)),
        ];
        b.group(env, "Effects", "Color that moves with the music", effects);

        if o.layout != MediaLayout::TitleControls || searching {
            card(b, "Artwork", "music_note");
            choices(b, env, "Style", None, ArtStyle::labels(), Some(o.art.index()), ART);
            let shown = o.art != ArtStyle::Hidden || searching;
            if shown {
                seg(b, "Art size", Some("Large needs a tall dock"), SIZES.to_vec(), o.art_size.index(), ART_SIZE);
                if matches!(o.art, ArtStyle::Vinyl | ArtStyle::Cd | ArtStyle::Sleeve | ArtStyle::Cassette) || searching {
                    seg(b, "Spin speed", Some("Turns per minute while music plays"), Spin::labels(), o.spin.index(), SPIN);
                }
                if matches!(o.art, ArtStyle::Vinyl | ArtStyle::Sleeve) || searching {
                    seg(b, "Record", None, Record::labels(), o.record.index(), RECORD);
                }
                let mut extras = vec![chip("Glow", "A halo in the cover's color", o.glow, toggle(GLOW))];
                if o.art == ArtStyle::Vinyl || searching {
                    extras.push(chip("Tonearm", "An arm that swings onto the record", o.tonearm, toggle(TONEARM)));
                }
                b.group(env, "Extras", "Details around the art", extras);
            }
        }

        card(b, "Background", "wb_sunny");
        choices(b, env, "Background", None, Background::labels(), Some(o.backdrop().index()), BACKGROUND);
        if o.backdrop() != Background::None || searching {
            seg(b, "Strength", None, Strength::labels(), o.strength.index(), STRENGTH);
        }

        card(b, "Progress", "schedule");
        choices(b, env, "Song progress", None, Progress::labels(), Some(o.progress.index()), PROGRESS);
        let shown = o.progress_shown(o.layout == MediaLayout::Wide);
        if matches!(shown, Progress::Line | Progress::Wave) || searching {
            b.row(ROW_H, "Click to seek", Some("Click the line or waveform to jump there"), Ctl::Toggle(o.click_seek), Some(toggle(CLICK_SEEK)));
        }

        card(b, "Visualizer", "graphic_eq");
        seg(b, "Visualizer", None, Visualizer::labels(), o.visualizer.index(), VISUALIZER);
        if o.visualizer != Visualizer::Off || searching {
            seg(b, "Placement", None, vec!["Beside text", "Behind text"], usize::from(o.viz_behind), VIZ_PLACE);
            b.row(ROW_H, "React to real sound", Some("Reads the levels of what this PC plays; nothing is stored"), Ctl::Toggle(o.viz_real), Some(toggle(REAL_SOUND)));
        }

        card(b, "Controls", "tune");
        b.row(ROW_H, "Playback controls", Some("Buttons on the dock"), Ctl::Toggle(o.show_controls), Some(toggle(CONTROLS)));
        if o.show_controls || searching {
            let buttons = vec![
                chip("Previous", "The previous track button", o.show_prev, toggle(PREV)),
                chip("Play / pause", "The play button", o.show_play, toggle(PLAY)),
                chip("Next", "The next track button", o.show_next, toggle(NEXT)),
                chip("Switch player", "Move between players while two or more are open", o.show_switch, toggle(SWITCH)),
                chip("Only on hover", "Buttons appear when the pointer is on the widget", o.hover_controls, toggle(HOVER)),
            ];
            b.group(env, "Buttons", "Which buttons, and when", buttons);
            seg(b, "Play button", None, ButtonStyle::labels(), o.buttons.index(), BUTTONS);
        }

        card(b, "Motion", "bolt");
        seg(b, "Track change", None, Transition::labels(), o.transition.index(), TRANSITION);
        let behaviour = vec![
            chip("Animations", "Spinning, scrolling and transitions; follows Windows' own setting too", o.motion, toggle(MOTION)),
            chip("Dim when paused", "Fade the widget back while nothing plays", o.dim_paused, toggle(DIM)),
            chip("Hide when idle", "Leave the dock while nothing is playing", o.hide_idle, toggle(HIDE_IDLE)),
        ];
        b.group(env, "Behaviour", "How the widget moves and rests", behaviour);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_switch_flips_one_option_and_back() {
        for slot in (0..=MOTION).filter(|s| *s != 2) {
            let mut c = Config::default();
            apply_toggle(&mut c, slot);
            assert_ne!(stored(&c), Opts::default(), "{slot}");
            apply_toggle(&mut c, slot);
            assert_eq!(stored(&c), Opts::default(), "{slot}");
        }
    }

    #[test]
    fn picks_store_what_was_picked_and_a_surprise_never_listens() {
        let mut c = Config::default();
        apply_seg(&mut c, ART, ArtStyle::Vinyl.index());
        apply_seg(&mut c, TITLE_COLOR, 1);
        assert_eq!((stored(&c).art, stored(&c).title_color), (ArtStyle::Vinyl, Paint::Cover));
        apply_seg(&mut c, LOOK, 0);
        assert_eq!(stored(&c).look(), Some(0));
        for _ in 0..20 {
            apply_seg(&mut c, LOOK, LOOKS.len());
            assert!(!stored(&c).viz_real);
        }
        let before = stored(&c);
        apply_seg(&mut c, 200, 1);
        assert_eq!(stored(&c), before);
    }
}
