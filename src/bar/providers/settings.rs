//! Windows Settings pages and classic Control Panel tools, ranked a little below apps.
//! Each page has extra search keywords ("blue light" finds Night light); a keyword match
//! ranks below a name match.

use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index;

/// Keeps "Sound Recorder" above "Sound settings" when both match equally.
const PENALTY: i32 = 300;
/// A keyword match ranks this much below a name match of the same quality.
const KEYWORD_PENALTY: i32 = 1_500;
/// Keywords must match as a word start or substring, not as a loose subsequence.
const KEYWORD_MIN: i32 = 3_000;

/// (name, ms-settings page after the colon, extra keywords).
const PAGES: &[(&str, &str, &str)] = &[
    // System
    ("Display settings", "display", "resolution, scale, dpi, monitor, screen, brightness, orientation, refresh rate"),
    ("Night light", "nightlight", "blue light, warm, eye strain, color temperature"),
    ("Advanced display", "display-advanced", "refresh rate, hz, monitor information"),
    ("HDR", "display-hdr", "high dynamic range, auto hdr"),
    ("Graphics settings", "display-advancedgraphics", "gpu, graphics performance, high performance"),
    ("Screen rotation", "screenrotation", "orientation, portrait, landscape"),
    ("Sound settings", "sound", "volume, speakers, audio, output, input, microphone"),
    ("Sound devices", "sound-devices", "manage sound devices, output, input"),
    ("Volume mixer", "apps-volume", "app volume, per app audio"),
    ("Notifications", "notifications", "alerts, do not disturb, banners"),
    ("Focus", "focus", "do not disturb, focus session, timer"),
    ("Power & battery", "powersleep", "sleep, screen timeout, power mode, energy"),
    ("Battery saver", "batterysaver", "low battery, energy saver"),
    ("Battery usage", "batterysaver-usagedetails", "battery drain, app power use"),
    ("Storage", "storagesense", "disk space, free up space, cleanup, drives"),
    ("Storage management", "storagepolicies", "storage sense, temporary files, cleanup"),
    ("Disks & volumes", "disksandvolumes", "partitions, drives, format, drive letter"),
    ("Save locations", "savelocations", "default save, new content saves"),
    ("Multitasking", "multitasking", "snap windows, virtual desktops, alt tab"),
    ("Projecting to this PC", "project", "cast, miracast, wireless display"),
    ("Nearby sharing", "crossdevice", "share across devices, cdp"),
    ("Clipboard", "clipboard", "clipboard history, paste, sync"),
    ("Remote Desktop", "remotedesktop", "rdp, remote access, connect"),
    ("About this PC", "about", "device name, specs, version, build, processor, ram, rename pc"),
    ("Troubleshoot", "troubleshoot", "fix problems, diagnostics"),
    ("Recovery", "recovery", "reset this pc, advanced startup, restore"),
    ("Activation", "activation", "product key, license, genuine"),
    ("Tablet mode", "tabletmode", "touch, convertible"),
    // Bluetooth & devices
    ("Bluetooth & devices", "bluetooth", "pair, headphones, wireless, add device"),
    ("Printers & scanners", "printers", "print, add printer, scanner"),
    ("Mobile devices", "mobile-devices", "phone link, android, iphone"),
    ("Cameras", "camera", "webcam, video, default camera"),
    ("Mouse", "mousetouchpad", "pointer, cursor speed, scroll, buttons, touchpad"),
    ("Touchpad", "devices-touchpad", "gestures, tap, scroll, trackpad"),
    ("Pen & Windows Ink", "pen", "stylus, handwriting"),
    ("AutoPlay", "autoplay", "removable drives, memory card, usb prompts"),
    ("USB", "usb", "usb connection notifications, charging"),
    ("Mouse wheel", "wheel", "dial, surface dial"),
    // Network & internet
    ("Network & internet", "network", "connection, status, internet"),
    ("Network status", "network-status", "connection properties, data usage, reset network"),
    ("Wi-Fi settings", "network-wifi", "wireless, ssid, hotspot, connect"),
    ("Manage known networks", "network-wifisettings", "forget wifi, saved networks, wifi password"),
    ("Ethernet", "network-ethernet", "wired, lan, ip address, dns"),
    ("VPN", "network-vpn", "virtual private network, add vpn"),
    ("Airplane mode", "network-airplanemode", "flight mode, radios, wireless off"),
    ("Mobile hotspot", "network-mobilehotspot", "share internet, tethering"),
    ("Proxy", "network-proxy", "proxy server, manual proxy, setup script"),
    ("Dial-up", "network-dialup", "modem, dial"),
    ("Cellular", "network-cellular", "mobile data, sim, lte"),
    ("Advanced network settings", "network-advancedsettings", "adapters, network reset, sharing, hardware properties"),
    ("Data usage", "datausage", "bandwidth, metered connection, limit"),
    // Personalization
    ("Personalization", "personalization", "customize, themes, look and feel"),
    ("Background", "personalization-background", "wallpaper, desktop picture, slideshow"),
    ("Colors", "colors", "accent color, dark mode, light mode, transparency"),
    ("Themes", "themes", "desktop icon settings, mouse cursor, theme"),
    ("Lock screen", "lockscreen", "lock screen image, spotlight, status"),
    ("Start", "personalization-start", "start menu, recommended, pinned"),
    ("Start folders", "personalization-start-places", "folders next to power button"),
    ("Taskbar", "taskbar", "taskbar items, alignment, search, widgets, hide taskbar, corner icons"),
    ("Fonts", "fonts", "typeface, install font"),
    ("Device usage", "deviceusage", "tips, suggestions, personalised"),
    ("Touch keyboard", "personalization-touchkeyboard", "on-screen keyboard, theme, size"),
    // Apps
    ("Apps & features", "appsfeatures", "uninstall, installed apps, remove program, move app"),
    ("Default apps", "defaultapps", "default browser, file associations, open with"),
    ("Optional features", "optionalfeatures", "windows features, add feature, openssh"),
    ("Apps for websites", "appsforwebsites", "open links in app"),
    ("Startup apps", "startupapps", "autostart, run at login, boot programs"),
    ("Offline maps", "maps", "download maps, map storage"),
    ("Video playback", "videoplayback", "hdr video, auto process video"),
    // Accounts
    ("Accounts", "yourinfo", "profile, user, picture, account"),
    ("Email & accounts", "emailandaccounts", "add account, microsoft account, work account"),
    ("Sign-in options", "signinoptions", "password, pin, windows hello, fingerprint, face, security key"),
    ("Dynamic lock", "signinoptions-dynamiclock", "lock when away, bluetooth phone"),
    ("Other users", "otherusers", "family, add user, guest, kiosk"),
    ("Access work or school", "workplace", "organization, azure ad, mdm, join domain"),
    ("Windows backup", "backup", "onedrive backup, sync settings, back up files"),
    // Time & language
    ("Date & time", "dateandtime", "clock, time zone, set time, sync clock, calendar"),
    ("Language & region", "regionlanguage", "display language, install language, country, keyboard layout"),
    ("Regional format", "regionformatting", "date format, number format, first day of week"),
    ("Speech", "speech", "voice, text to speech, microphone language"),
    ("Typing", "typing", "autocorrect, spell check, text suggestions, emoji"),
    ("Keyboard", "keyboard", "shortcuts, key repeat, layout"),
    // Gaming
    ("Xbox Game Bar", "gaming-gamebar", "game bar, overlay, record, controller"),
    ("Game Mode", "gaming-gamemode", "gaming performance, game optimization"),
    ("Captures", "gaming-captures", "screen recording, screenshots, game clips"),
    // Accessibility
    ("Accessibility", "easeofaccess", "ease of access, assistive"),
    ("Text size", "easeofaccess-display", "bigger text, make text larger, scale text"),
    ("Mouse pointer & touch", "easeofaccess-mousepointer", "pointer size, pointer color, cursor"),
    ("Text cursor", "easeofaccess-cursor", "caret, cursor thickness, indicator"),
    ("Magnifier", "easeofaccess-magnifier", "zoom, enlarge screen"),
    ("Color filters", "easeofaccess-colorfilter", "color blind, grayscale, invert"),
    ("Contrast themes", "easeofaccess-highcontrast", "high contrast, themes"),
    ("Narrator", "easeofaccess-narrator", "screen reader, read aloud"),
    ("Audio accessibility", "easeofaccess-audio", "mono audio, sound alerts"),
    ("Captions", "easeofaccess-closedcaptioning", "closed captions, subtitles"),
    ("Keyboard accessibility", "easeofaccess-keyboard", "sticky keys, filter keys, toggle keys, on-screen keyboard"),
    ("Mouse accessibility", "easeofaccess-mouse", "mouse keys, numeric keypad pointer"),
    ("Eye control", "easeofaccess-eyecontrol", "eye tracker, gaze"),
    // Privacy & security
    ("Privacy & security", "privacy", "permissions, data, tracking"),
    ("General privacy", "privacy-general", "advertising id, tracking, language list"),
    ("Speech privacy", "privacy-speech", "online speech recognition"),
    ("Diagnostics & feedback", "privacy-feedback", "telemetry, diagnostic data, feedback frequency"),
    ("Activity history", "privacy-activityhistory", "timeline, clear history"),
    ("Search permissions", "search-permissions", "safe search, cloud content search, search history"),
    ("Location privacy", "privacy-location", "gps, location services, geolocation"),
    ("Camera privacy", "privacy-webcam", "webcam access, which apps use camera"),
    ("Microphone privacy", "privacy-microphone", "mic access, which apps use microphone"),
    ("Voice activation", "privacy-voiceactivation", "hey cortana, voice apps"),
    ("Notifications privacy", "privacy-notifications", "notification access"),
    ("Account info privacy", "privacy-accountinfo", "name, picture access"),
    ("Contacts privacy", "privacy-contacts", "address book access"),
    ("Calendar privacy", "privacy-calendar", "calendar access"),
    ("Phone calls privacy", "privacy-phonecalls", "call access"),
    ("Call history privacy", "privacy-callhistory", "call log access"),
    ("Email privacy", "privacy-email", "email access"),
    ("Messaging privacy", "privacy-messaging", "sms, text messages access"),
    ("Tasks privacy", "privacy-tasks", "to do access"),
    ("Radios privacy", "privacy-radios", "bluetooth control, wifi control access"),
    ("Background apps", "privacy-backgroundapps", "run in background, background permissions"),
    ("Other devices privacy", "privacy-customdevices", "sync with devices, trusted devices"),
    ("App diagnostics privacy", "privacy-appdiagnostics", "app info access"),
    ("Automatic file downloads", "privacy-automaticfiledownloads", "onedrive placeholder, download files"),
    ("Documents privacy", "privacy-documents", "documents library access"),
    ("Downloads folder privacy", "privacy-downloadsfolder", "downloads access"),
    ("Music library privacy", "privacy-musiclibrary", "music access"),
    ("Pictures privacy", "privacy-pictures", "photos library access"),
    ("Videos privacy", "privacy-videos", "videos library access"),
    ("File system privacy", "privacy-broadfilesystemaccess", "all files access"),
    ("Motion privacy", "privacy-motion", "sensors, accelerometer"),
    ("Eye tracker privacy", "privacy-eyetracker", "gaze access"),
    ("Windows Security", "windowsdefender", "antivirus, defender, virus, firewall, malware, protection"),
    ("Device encryption", "deviceencryption", "bitlocker, encrypt drive"),
    ("Find my device", "findmydevice", "locate, track laptop"),
    ("For developers", "developers", "developer mode, dev drive, sideload, terminal, powershell"),
    // Windows Update
    ("Windows Update", "windowsupdate", "updates, check for updates, patches, upgrade"),
    ("Update options", "windowsupdate-options", "pause updates, active hours, metered, get latest updates"),
    ("Update history", "windowsupdate-history", "installed updates, uninstall update, failed update"),
    ("Optional updates", "windowsupdate-optionalupdates", "driver updates, preview updates"),
    ("Restart options", "windowsupdate-restartoptions", "schedule restart, update restart"),
    ("Delivery optimization", "delivery-optimization", "peer to peer updates, download from other pcs"),
    ("Windows Insider Program", "windowsinsider", "preview builds, insider, dev channel, beta"),
];

/// (name, program, extra keywords). Programs `Open` directly through the shell.
const CONTROL_PANEL: &[(&str, &str, &str)] = &[
    ("Control Panel", "control.exe", "classic settings, legacy"),
    ("Device Manager", "devmgmt.msc", "drivers, hardware, update driver, disable device"),
    ("Programs and Features", "appwiz.cpl", "uninstall program, installed programs, windows features"),
    ("Network Connections", "ncpa.cpl", "adapters, change adapter options, ethernet, wifi adapter"),
    ("System Properties", "sysdm.cpl", "computer name, environment variables, advanced, remote, performance"),
    ("Power Options", "powercfg.cpl", "power plan, sleep, lid close, battery, high performance"),
    ("Services", "services.msc", "windows services, start service, stop service, daemon"),
    ("Event Viewer", "eventvwr.msc", "logs, errors, system log, application log"),
    ("Disk Management", "diskmgmt.msc", "partitions, format, drive letter, volumes, initialize disk"),
    ("Registry Editor", "regedit.exe", "regedit, registry, hive, keys"),
    ("Computer Management", "compmgmt.msc", "management console, shared folders, users, disk management"),
    ("Task Scheduler", "taskschd.msc", "scheduled tasks, cron, automate"),
    ("Performance Monitor", "perfmon.msc", "counters, perf, performance"),
    ("Resource Monitor", "resmon.exe", "cpu, memory, disk, network usage"),
    ("Local Users and Groups", "lusrmgr.msc", "accounts, administrators, add user"),
    ("Local Group Policy Editor", "gpedit.msc", "group policy, gpo, policies"),
    ("Local Security Policy", "secpol.msc", "security settings, password policy, audit"),
    ("Certificate Manager", "certmgr.msc", "certificates, certs, trusted root"),
    ("Shared Folders", "fsmgmt.msc", "shares, open files, sessions"),
    ("Windows Defender Firewall with Advanced Security", "wf.msc", "firewall rules, inbound, outbound, ports"),
    ("Firewall", "firewall.cpl", "windows firewall, allow app through firewall"),
    ("Sound (classic)", "mmsys.cpl", "playback devices, recording devices, sound control panel"),
    ("Mouse Properties", "main.cpl", "mouse buttons, pointers, pointer options"),
    ("Date and Time (classic)", "timedate.cpl", "additional clocks, internet time"),
    ("Region (classic)", "intl.cpl", "formats, location, administrative language"),
    ("Internet Options", "inetcpl.cpl", "proxy, security zones, ie, connections"),
    ("System Information", "msinfo32.exe", "msinfo, hardware, system summary, bios"),
    ("DirectX Diagnostic Tool", "dxdiag.exe", "graphics, directx, display info, gpu"),
    ("Disk Cleanup", "cleanmgr.exe", "free up space, temporary files, clean"),
    ("Windows Features", "optionalfeatures.exe", "turn windows features on or off, hyper-v, wsl, telnet"),
    ("User Accounts (classic)", "netplwiz.exe", "autologin, user accounts, passwords, auto login"),
];

struct Page {
    name: &'static str,
    target: String,
    subtitle: &'static str,
    keywords: Vec<&'static str>,
}

fn split_keywords(k: &'static str) -> Vec<&'static str> {
    k.split(',').map(str::trim).filter(|w| !w.is_empty()).collect()
}

fn build_pages() -> Vec<Page> {
    let settings = PAGES.iter().map(|(n, p, k)| Page { name: n, target: format!("ms-settings:{p}"), subtitle: "Settings", keywords: split_keywords(k) });
    let panel = CONTROL_PANEL.iter().map(|(n, t, k)| Page { name: n, target: t.to_string(), subtitle: "Control Panel", keywords: split_keywords(k) });
    settings.chain(panel).collect()
}

/// Name match, else the best keyword match ranked below it; None when neither matches.
fn page_score(page: &Page, query: &str) -> Option<i32> {
    let name = index::score(query, page.name);
    let keyword = page.keywords.iter().copied().chain(std::iter::once(page.target.as_str())).filter_map(|k| index::score(query, k)).filter(|s| *s >= KEYWORD_MIN).max().map(|s| s - KEYWORD_PENALTY);
    name.max(keyword)
}

pub struct Settings {
    pages: Vec<Page>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { pages: build_pages() }
    }
}

impl Provider for Settings {
    fn id(&self) -> &'static str {
        "settings"
    }

    fn name(&self) -> &'static str {
        "Windows Settings"
    }

    fn icon(&self) -> &'static str {
        "settings"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("$")
    }

    fn query(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let mut hits: Vec<(i32, usize)> = self.pages.iter().enumerate().filter_map(|(i, p)| page_score(p, &q.text).map(|s| (s, i))).collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        out.extend(hits.into_iter().take(limit).map(|(s, i)| {
            let p = &self.pages[i];
            let icon = if p.subtitle == "Settings" { "settings" } else { "tune" };
            Item::new(p.target.clone(), p.name, p.subtitle, Icon::sym(icon), Action::Open(p.target.clone()))
                .score(s - PENALTY)
                .learn()
                .more("Copy link", Some("Ctrl+Shift+C"), Action::Copy(p.target.clone()))
        }));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_some() {
            let all = Query { text: String::new(), ..q.clone() };
            self.query(&all, cx, limit, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(q: &str) -> Vec<&'static str> {
        let pages = build_pages();
        let mut hits: Vec<(i32, &Page)> = pages.iter().filter_map(|p| page_score(p, q).map(|s| (s, p))).collect();
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        hits.into_iter().map(|(_, p)| p.name).collect()
    }

    #[test]
    fn pages_are_unique_and_well_formed() {
        let mut seen = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for p in build_pages() {
            assert!(seen.insert(p.target.clone()), "duplicate {}", p.target);
            assert!(names.insert(p.name), "duplicate name {}", p.name);
            if p.subtitle == "Settings" {
                let page = &p.target["ms-settings:".len()..];
                assert!(!page.is_empty() && page.chars().all(|c| c.is_ascii_lowercase() || c == '-'), "{}", p.target);
            } else {
                assert!(p.target.ends_with(".msc") || p.target.ends_with(".cpl") || p.target.ends_with(".exe"), "{}", p.target);
            }
        }
        assert!(PAGES.len() >= 120 && CONTROL_PANEL.len() >= 25);
    }

    #[test]
    fn keywords_find_pages_below_name_matches() {
        assert_eq!(names("blue light")[0], "Night light");
        assert!(names("resolution").contains(&"Display settings"));
        assert!(names("dpi").contains(&"Display settings"));
        assert_eq!(names("night light")[0], "Night light");
        assert!(names("uninstall").contains(&"Apps & features"));
        assert!(names("uninstall").contains(&"Programs and Features"));
    }

    #[test]
    fn name_beats_keyword() {
        let pages = build_pages();
        let display = pages.iter().find(|p| p.name == "Display settings").map(|p| page_score(p, "display"));
        let hdr = pages.iter().find(|p| p.name == "HDR").map(|p| page_score(p, "display"));
        assert!(display > hdr);
    }

    #[test]
    fn control_panel_items() {
        assert_eq!(names("device manager")[0], "Device Manager");
        assert_eq!(names("regedit")[0], "Registry Editor");
        assert_eq!(names("devmgmt.msc")[0], "Device Manager");
        assert!(names("zzzzqqq").is_empty());
    }

    #[test]
    fn items_carry_subtitle_and_penalty() {
        let (store, opts, ready) = super::super::tests::cx_parts();
        let cfg = crate::config::Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let q = Query { raw: "$ services".into(), text: "services".into(), scope: Some("settings") };
        let mut out = Vec::new();
        Settings::default().query(&q, &cx, 5, &mut out);
        assert_eq!(out[0].title, "Services");
        assert_eq!(out[0].subtitle, "Control Panel");
        assert_eq!(out[0].action, Action::Open("services.msc".into()));
        assert_eq!(out[0].score, 10_000 - PENALTY);
        let mut home = Vec::new();
        Settings::default().home(&Query { raw: "$".into(), text: String::new(), scope: Some("settings") }, &cx, 10, &mut home);
        assert_eq!(home.len(), 10);
    }
}
