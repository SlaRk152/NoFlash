//! NoFlash entry point: builds the services and starts the UI.
//! Owner: integration (reviewer). UI code lives in `ui/`.

// Hide the console window in release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod elevate;
mod services;
mod ui;

fn main() -> iced::Result {
    ui::run(services::AppServices::new())
}
