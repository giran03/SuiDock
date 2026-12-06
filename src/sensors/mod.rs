//! Shared system samplers for P1 widgets (CPU, RAM, network, disk, temperature).
//! Each sampler runs only while a visible widget asks for it.

pub mod activity;
pub mod audio;
pub mod spectrum;
pub mod display;
pub mod input;
pub mod perf;
pub mod power;
pub mod radios;
pub mod wlan;
pub mod wmi;
