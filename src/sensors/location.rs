//! Where this PC is, for sunrise and sunset. Windows' own location (its sensors, or the
//! default location set in Settings) when Windows allows it; otherwise the main city of
//! the PC's time zone, which is built in and needs nothing.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Devices::Geolocation::Geolocator;
use windows::Foundation::TimeSpan;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Time::{GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION};

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// What Windows reports.
    Windows { lat: f64, lon: f64 },
    /// The main city of the time zone.
    TimeZone { city: &'static str, lat: f64, lon: f64 },
}

impl Place {
    pub fn coords(&self) -> (f64, f64) {
        match *self {
            Place::Windows { lat, lon } | Place::TimeZone { lat, lon, .. } => (lat, lon),
        }
    }
}

/// How long an answer from Windows is used before asking again.
const FRESH: Duration = Duration::from_secs(3600);

struct Cache {
    fix: Option<(f64, f64)>,
    asked: Option<Instant>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache { fix: None, asked: None });

/// The best place known right now, without waiting.
pub fn current() -> Option<Place> {
    if let Some((lat, lon)) = CACHE.lock().ok().and_then(|c| c.fix) {
        return Some(Place::Windows { lat, lon });
    }
    time_zone()
}

/// The main city of the PC's time zone.
pub fn time_zone() -> Option<Place> {
    let (city, lat, lon) = zone_city(&zone_id())?;
    Some(Place::TimeZone { city, lat, lon })
}

/// Asks Windows on a worker if the last answer is old; `done` runs there once it has one.
pub fn refresh(done: impl FnOnce() + Send + 'static) {
    {
        let Ok(mut c) = CACHE.lock() else { return };
        if c.asked.is_some_and(|at| at.elapsed() < FRESH) {
            return;
        }
        c.asked = Some(Instant::now());
    }
    std::thread::spawn(move || {
        let fix = ask_windows();
        if let Err(e) = &fix {
            crate::log(&format!("location: Windows gave none, using the time zone ({e})"));
        }
        if let Ok(mut c) = CACHE.lock() {
            c.fix = fix.ok();
        }
        done();
    });
}

fn ask_windows() -> windows::core::Result<(f64, f64)> {
    // A second, in 100 ns ticks.
    const SEC: i64 = 10_000_000;
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let fix = (|| {
        let locator = Geolocator::new()?;
        let found = locator.GetGeopositionAsyncWithAgeAndTimeout(TimeSpan { Duration: 3600 * SEC }, TimeSpan { Duration: 20 * SEC })?.get()?;
        let at = found.Coordinate()?.Point()?.Position()?;
        Ok((at.Latitude, at.Longitude))
    })();
    if init.is_ok() {
        unsafe { CoUninitialize() };
    }
    fix
}

/// The Windows id of the PC's time zone ("Tokyo Standard Time").
fn zone_id() -> String {
    let mut tz = DYNAMIC_TIME_ZONE_INFORMATION::default();
    unsafe { GetDynamicTimeZoneInformation(&mut tz) };
    let n = tz.TimeZoneKeyName.iter().position(|c| *c == 0).unwrap_or(tz.TimeZoneKeyName.len());
    String::from_utf16_lossy(&tz.TimeZoneKeyName[..n])
}

/// The main city of a Windows time zone. Plain UTC offsets name no place.
fn zone_city(id: &str) -> Option<(&'static str, f64, f64)> {
    // "Tokyo Standard Time", but "Central Standard Time (Mexico)".
    let short = id.replace(" Standard Time", "");
    CITIES.iter().find(|c| c.0.eq_ignore_ascii_case(&short)).map(|c| (c.1, c.2, c.3))
}

/// (zone id without the words "Standard Time", city, latitude, longitude)
const CITIES: &[(&str, &str, f64, f64)] = &[
    ("Hawaiian", "Honolulu", 21.31, -157.86),
    ("Aleutian", "Adak", 51.88, -176.66),
    ("Marquesas", "Taiohae", -8.91, -140.10),
    ("Alaskan", "Anchorage", 61.22, -149.90),
    ("Pacific", "Los Angeles", 34.05, -118.24),
    ("Pacific (Mexico)", "Tijuana", 32.51, -117.04),
    ("US Mountain", "Phoenix", 33.45, -112.07),
    ("Mountain", "Denver", 39.74, -104.99),
    ("Mountain (Mexico)", "Mazatlan", 23.25, -106.41),
    ("Yukon", "Whitehorse", 60.72, -135.06),
    ("Alberta", "Edmonton", 53.55, -113.49),
    ("British Columbia", "Vancouver", 49.28, -123.12),
    ("Manitoba", "Winnipeg", 49.90, -97.14),
    ("Central", "Chicago", 41.88, -87.63),
    ("Central (Mexico)", "Mexico City", 19.43, -99.13),
    ("Canada Central", "Regina", 50.45, -104.62),
    ("Central America", "Guatemala City", 14.63, -90.51),
    ("Easter Island", "Easter Island", -27.11, -109.35),
    ("Eastern", "New York", 40.71, -74.01),
    ("US Eastern", "Indianapolis", 39.77, -86.16),
    ("Eastern (Mexico)", "Cancun", 21.16, -86.85),
    ("SA Pacific", "Bogota", 4.71, -74.07),
    ("Haiti", "Port-au-Prince", 18.54, -72.34),
    ("Cuba", "Havana", 23.11, -82.37),
    ("Turks And Caicos", "Grand Turk", 21.47, -71.14),
    ("Atlantic", "Halifax", 44.65, -63.58),
    ("Venezuela", "Caracas", 10.48, -66.90),
    ("Central Brazilian", "Cuiaba", -15.60, -56.10),
    ("SA Western", "La Paz", -16.50, -68.15),
    ("Pacific SA", "Santiago", -33.45, -70.67),
    ("Paraguay", "Asuncion", -25.26, -57.58),
    ("Newfoundland", "St. John's", 47.56, -52.71),
    ("E. South America", "Sao Paulo", -23.55, -46.63),
    ("Argentina", "Buenos Aires", -34.60, -58.38),
    ("SA Eastern", "Cayenne", 4.92, -52.31),
    ("Greenland", "Nuuk", 64.18, -51.69),
    ("Montevideo", "Montevideo", -34.90, -56.16),
    ("Magallanes", "Punta Arenas", -53.16, -70.91),
    ("Saint Pierre", "Saint-Pierre", 46.78, -56.18),
    ("Bahia", "Salvador", -12.97, -38.50),
    ("Tocantins", "Araguaina", -7.19, -48.21),
    ("Azores", "Ponta Delgada", 37.74, -25.66),
    ("Cape Verde", "Praia", 14.93, -23.51),
    ("GMT", "London", 51.51, -0.13),
    ("Greenwich", "Reykjavik", 64.15, -21.94),
    ("Sao Tome", "Sao Tome", 0.34, 6.73),
    ("Morocco", "Casablanca", 33.57, -7.59),
    ("W. Europe", "Berlin", 52.52, 13.41),
    ("Central Europe", "Budapest", 47.50, 19.04),
    ("Romance", "Paris", 48.86, 2.35),
    ("Central European", "Warsaw", 52.23, 21.01),
    ("W. Central Africa", "Lagos", 6.52, 3.38),
    ("GTB", "Bucharest", 44.43, 26.10),
    ("Middle East", "Beirut", 33.89, 35.50),
    ("Egypt", "Cairo", 30.04, 31.24),
    ("E. Europe", "Chisinau", 47.01, 28.86),
    ("Syria", "Damascus", 33.51, 36.29),
    ("West Bank", "Hebron", 31.53, 35.10),
    ("South Africa", "Johannesburg", -26.20, 28.05),
    ("FLE", "Kyiv", 50.45, 30.52),
    ("Israel", "Jerusalem", 31.77, 35.21),
    ("South Sudan", "Juba", 4.85, 31.58),
    ("Kaliningrad", "Kaliningrad", 54.71, 20.51),
    ("Sudan", "Khartoum", 15.50, 32.56),
    ("Libya", "Tripoli", 32.89, 13.19),
    ("Namibia", "Windhoek", -22.56, 17.08),
    ("Jordan", "Amman", 31.95, 35.93),
    ("Arabic", "Baghdad", 33.31, 44.37),
    ("Turkey", "Istanbul", 41.01, 28.98),
    ("Arab", "Riyadh", 24.71, 46.68),
    ("Belarus", "Minsk", 53.90, 27.57),
    ("Russian", "Moscow", 55.76, 37.62),
    ("E. Africa", "Nairobi", -1.29, 36.82),
    ("Volgograd", "Volgograd", 48.71, 44.51),
    ("Iran", "Tehran", 35.69, 51.39),
    ("Arabian", "Dubai", 25.20, 55.27),
    ("Astrakhan", "Astrakhan", 46.35, 48.04),
    ("Azerbaijan", "Baku", 40.41, 49.87),
    ("Russia Time Zone 3", "Samara", 53.20, 50.15),
    ("Mauritius", "Port Louis", -20.16, 57.50),
    ("Saratov", "Saratov", 51.53, 46.03),
    ("Georgian", "Tbilisi", 41.72, 44.78),
    ("Caucasus", "Yerevan", 40.18, 44.51),
    ("Afghanistan", "Kabul", 34.56, 69.21),
    ("West Asia", "Tashkent", 41.30, 69.24),
    ("Ekaterinburg", "Yekaterinburg", 56.84, 60.61),
    ("Pakistan", "Karachi", 24.86, 67.01),
    ("Qyzylorda", "Qyzylorda", 44.85, 65.51),
    ("India", "Kolkata", 22.57, 88.36),
    ("Sri Lanka", "Colombo", 6.93, 79.86),
    ("Nepal", "Kathmandu", 27.72, 85.32),
    ("Central Asia", "Bishkek", 42.87, 74.59),
    ("Bangladesh", "Dhaka", 23.81, 90.41),
    ("Omsk", "Omsk", 54.99, 73.37),
    ("Myanmar", "Yangon", 16.87, 96.20),
    ("SE Asia", "Bangkok", 13.76, 100.50),
    ("Altai", "Barnaul", 53.35, 83.78),
    ("W. Mongolia", "Hovd", 48.01, 91.64),
    ("North Asia", "Krasnoyarsk", 56.02, 92.87),
    ("N. Central Asia", "Novosibirsk", 55.01, 82.94),
    ("Tomsk", "Tomsk", 56.50, 84.97),
    ("China", "Shanghai", 31.23, 121.47),
    ("North Asia East", "Irkutsk", 52.29, 104.28),
    ("Singapore", "Singapore", 1.35, 103.82),
    ("W. Australia", "Perth", -31.95, 115.86),
    ("Taipei", "Taipei", 25.03, 121.57),
    ("Ulaanbaatar", "Ulaanbaatar", 47.89, 106.91),
    ("Aus Central W.", "Eucla", -31.68, 128.89),
    ("Transbaikal", "Chita", 52.03, 113.50),
    ("Tokyo", "Tokyo", 35.68, 139.69),
    ("North Korea", "Pyongyang", 39.04, 125.76),
    ("Korea", "Seoul", 37.57, 126.98),
    ("Yakutsk", "Yakutsk", 62.03, 129.73),
    ("Cen. Australia", "Adelaide", -34.93, 138.60),
    ("AUS Central", "Darwin", -12.46, 130.84),
    ("E. Australia", "Brisbane", -27.47, 153.03),
    ("AUS Eastern", "Sydney", -33.87, 151.21),
    ("West Pacific", "Port Moresby", -9.44, 147.18),
    ("Tasmania", "Hobart", -42.88, 147.33),
    ("Vladivostok", "Vladivostok", 43.12, 131.89),
    ("Lord Howe", "Lord Howe Island", -31.55, 159.08),
    ("Bougainville", "Arawa", -6.23, 155.57),
    ("Russia Time Zone 10", "Srednekolymsk", 67.45, 153.71),
    ("Magadan", "Magadan", 59.57, 150.80),
    ("Norfolk", "Kingston", -29.06, 167.96),
    ("Sakhalin", "Yuzhno-Sakhalinsk", 46.96, 142.74),
    ("Central Pacific", "Honiara", -9.43, 159.96),
    ("Russia Time Zone 11", "Petropavlovsk", 53.04, 158.65),
    ("New Zealand", "Auckland", -36.85, 174.76),
    ("Fiji", "Suva", -18.14, 178.44),
    ("Chatham Islands", "Waitangi", -43.95, -176.56),
    ("Tonga", "Nuku'alofa", -21.14, -175.20),
    ("Samoa", "Apia", -13.85, -171.75),
    ("Line Islands", "Kiritimati", 1.87, -157.43),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_find_their_city() {
        assert_eq!(zone_city("Tokyo Standard Time").map(|c| c.0), Some("Tokyo"));
        assert_eq!(zone_city("Russia Time Zone 3").map(|c| c.0), Some("Samara"));
        assert_eq!(zone_city("Central Standard Time (Mexico)").map(|c| c.0), Some("Mexico City"));
        assert_eq!(zone_city("UTC+12"), None);
        assert!(CITIES.iter().all(|c| c.2.abs() <= 90.0 && c.3.abs() <= 180.0));
    }

    /// Every zone this Windows knows has a city, bar the plain offsets.
    #[test]
    fn every_windows_zone_has_a_city() {
        use windows::Win32::System::Time::EnumDynamicTimeZoneInformation;
        let mut missing = Vec::new();
        for i in 0..512 {
            let mut tz = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if unsafe { EnumDynamicTimeZoneInformation(i, &mut tz) } != 0 {
                break;
            }
            let n = tz.TimeZoneKeyName.iter().position(|c| *c == 0).unwrap_or(0);
            let id = String::from_utf16_lossy(&tz.TimeZoneKeyName[..n]);
            let offset_only = id.starts_with("UTC") || id.starts_with("Dateline") || id.starts_with("Mid-Atlantic") || id.starts_with("Kamchatka");
            if !id.is_empty() && !offset_only && zone_city(&id).is_none() {
                missing.push(id);
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
    }

    /// Says where the answer comes from on this PC, never the place itself.
    #[test]
    #[ignore]
    fn location_on_this_pc() {
        println!("windows location: {}", match ask_windows() {
            Ok(_) => "answered".to_string(),
            Err(e) => format!("none ({e})"),
        });
        println!("time zone known: {}", zone_city(&zone_id()).is_some());
    }
}
