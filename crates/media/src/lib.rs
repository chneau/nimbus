#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "windows", target_arch = "x86_64"),
    all(
        target_os = "android",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ),
)))]
compile_error!(
    "Nimbus supports Apple Silicon Macs, x86_64/arm64 Linux, x86_64 Windows, and arm64 Android."
);

pub mod audio;
pub mod video;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("decoder init: {0}")]
    Init(String),
    #[error("decode: {0}")]
    Decode(String),
    #[error("encode: {0}")]
    Encode(String),
}

#[cfg(target_os = "linux")]
pub(crate) fn init_ffmpeg() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        ffmpeg_sys_next::av_log_set_level(ffmpeg_sys_next::AV_LOG_ERROR);
    });
}
