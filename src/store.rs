//! Local personal data (todos, notes, laps, screen time) under %APPDATA%\SuiDock\store.
//! JSON files written atomically through `config::save_json`.

#[allow(dead_code)]
pub fn path(name: &str) -> String {
    format!("store/{name}")
}

#[allow(dead_code)]
pub fn load<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    let _ = std::fs::create_dir_all(crate::config::data_dir().join("store"));
    crate::config::load_json(&path(name))
}

#[allow(dead_code)]
/// False when nothing could be written.
pub fn save<T: serde::Serialize>(name: &str, value: &T) -> bool {
    let _ = std::fs::create_dir_all(crate::config::data_dir().join("store"));
    crate::config::save_json(&path(name), value)
}
