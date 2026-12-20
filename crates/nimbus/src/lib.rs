#![cfg(target_os = "android")]

mod android_mic;
mod android_pip;
mod android_sensors;
#[path = "app.rs"]
mod app;
#[cfg(target_os = "android")]
pub use app::android_input;
pub use app::{
    adaptive, audio_in, audio_out, diagnostics, doctor, gamepad, pipeline, profiles, render,
    settings, shared, touch_gamepad, ui, update,
};

#[cfg(target_os = "android")]
pub(crate) fn init_tls(app: &winit::platform::android::activity::AndroidApp) {
    use jni::JavaVM;
    use jni::objects::JObject;

    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        rustls_platform_verifier::android::init_with_env(env, activity)
    });
    if let Err(error) = result {
        tracing::warn!("rustls platform verifier init failed: {error}");
        return;
    }
}

#[cfg(target_os = "android")]
pub(crate) fn init_sustained_performance(app: &winit::platform::android::activity::AndroidApp) {
    use jni::objects::{JObject, JValue};
    use jni::{JavaVM, jni_sig, jni_str};

    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        let window = env
            .call_method(
                &activity,
                jni_str!("getWindow"),
                jni_sig!("()Landroid/view/Window;"),
                &[],
            )?
            .l()?;
        match env.call_method(
            &window,
            jni_str!("setSustainedPerformanceMode"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(true)],
        ) {
            Ok(_) => Ok(()),
            Err(error) => {
                let _ = env.exception_clear();
                Err(error)
            }
        }
    });
    match result {
        Ok(()) => tracing::info!("sustained performance mode enabled"),
        Err(error) => tracing::warn!("sustained performance mode unavailable: {error}"),
    }
}

#[cfg(target_os = "android")]
static DISPLAY_HZ_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
#[cfg(target_os = "android")]
static DISPLAY_ROTATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(target_os = "android")]
pub(crate) fn display_hz() -> f32 {
    f32::from_bits(DISPLAY_HZ_BITS.load(std::sync::atomic::Ordering::Relaxed))
}

#[cfg(target_os = "android")]
pub(crate) fn display_rotation() -> u32 {
    DISPLAY_ROTATION.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(target_os = "android")]
pub(crate) fn init_display(app: &winit::platform::android::activity::AndroidApp) {
    use jni::objects::JObject;
    use jni::{JavaVM, jni_sig, jni_str};

    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<(f32, u32)> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        let window_manager = env
            .call_method(
                &activity,
                jni_str!("getWindowManager"),
                jni_sig!("()Landroid/view/WindowManager;"),
                &[],
            )?
            .l()?;
        let display = env
            .call_method(
                &window_manager,
                jni_str!("getDefaultDisplay"),
                jni_sig!("()Landroid/view/Display;"),
                &[],
            )?
            .l()?;
        let mode = env
            .call_method(
                &display,
                jni_str!("getMode"),
                jni_sig!("()Landroid/view/Display$Mode;"),
                &[],
            )?
            .l()?;
        let hz = env
            .call_method(&mode, jni_str!("getRefreshRate"), jni_sig!("()F"), &[])?
            .f()?;
        let rotation = env
            .call_method(&display, jni_str!("getRotation"), jni_sig!("()I"), &[])
            .ok()
            .and_then(|value| value.i().ok())
            .unwrap_or(0);
        Ok((hz, u32::try_from(rotation).unwrap_or(0)))
    });
    match result {
        Ok((hz, rotation)) => {
            if hz > 0.0 {
                DISPLAY_HZ_BITS.store(hz.to_bits(), std::sync::atomic::Ordering::Relaxed);
                tracing::info!(hz, "display refresh rate");
            }
            DISPLAY_ROTATION.store(rotation % 4, std::sync::atomic::Ordering::Relaxed);
        }
        Err(error) => tracing::warn!("display refresh rate unavailable: {error}"),
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_mic::init(&app);
    android_pip::init(&app);
    android_sensors::start();
    app::android_main(app);
}
