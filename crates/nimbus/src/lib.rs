#![cfg(target_os = "android")]

#[path = "app.rs"]
mod app;
#[cfg(target_os = "android")]
pub use app::android_input;
pub use app::{
    audio_out, diagnostics, doctor, gamepad, pipeline, profiles, render, settings, shared, ui,
    update,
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
#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: winit::platform::android::activity::AndroidApp) {
    app::android_main(app);
}
