#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[path = "app.rs"]
mod app;
#[cfg(target_os = "android")]
pub use app::android_input;
pub use app::{
    audio_out, diagnostics, doctor, gamepad, pipeline, render, settings, shared, ui, update,
};

fn main() -> anyhow::Result<()> {
    app::desktop_main()
}
