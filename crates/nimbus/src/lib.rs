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
    use jni::objects::JObject;
    use jni::{JavaVM, jni_sig, jni_str};

    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| {
        let application = env
            .find_class(jni_str!("android/app/ActivityThread"))
            .and_then(|class| {
                env.call_static_method(
                    class,
                    jni_str!("currentApplication"),
                    jni_sig!(() -> android.app.Application),
                    &[],
                )
            })
            .and_then(|value| value.l());
        let context = match application {
            Ok(context) if !context.is_null() => context,
            _ => unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) },
        };
        rustls_platform_verifier::android::init_with_env(env, context)
    });
    if let Err(error) = result {
        tracing::warn!("rustls platform verifier init failed: {error}");
        return;
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: winit::platform::android::activity::AndroidApp) {
    app::android_main(app);
}
