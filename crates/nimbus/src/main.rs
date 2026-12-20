#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(not(target_os = "android"))]
#[path = "app.rs"]
mod app;
#[cfg(not(target_os = "android"))]
pub use app::{
    adaptive, audio_in, audio_out, diagnostics, doctor, gamepad, pipeline, profiles, render,
    settings, shared, touch_gamepad, ui, update,
};

#[cfg(not(target_os = "android"))]
fn main() -> anyhow::Result<()> {
    app::desktop_main()
}

#[cfg(target_os = "android")]
fn main() {}
