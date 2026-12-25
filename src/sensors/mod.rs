//! Shared system samplers for P1 widgets (CPU, RAM, network, disk, temperature).
//! Each sampler runs only while a visible widget asks for it.

pub mod activity;
pub mod audio;
pub mod battery;
pub mod spectrum;
pub mod display;
pub mod dnd;
pub mod input;
pub mod location;
pub mod mixer;
pub mod perf;
pub mod power;
pub mod bluetooth;
pub mod radios;
pub mod temps;
pub mod wlan;
pub mod wmi;
