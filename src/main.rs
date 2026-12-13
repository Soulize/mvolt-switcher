#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod config;
#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod profiles;
#[cfg(windows)]
mod startup;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    ui::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("mVolt Profile Switcher requires Windows.");
}
