use std::sync::OnceLock;

use jni::objects::JObject;
use jni::{JavaVM, jni_sig, jni_str};
use parking_lot::Mutex;
use winit::platform::android::activity::AndroidApp;

static APP: OnceLock<Mutex<Option<AndroidApp>>> = OnceLock::new();

pub(crate) fn init(app: &AndroidApp) {
    *APP.get_or_init(|| Mutex::new(None)).lock() = Some(app.clone());
}

fn activity() -> Option<AndroidApp> {
    APP.get()?.lock().clone()
}

pub(crate) fn has_mic_permission() -> bool {
    let Some(app) = activity() else {
        return false;
    };
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        env.call_method(
            &activity,
            jni_str!("hasMicPermission"),
            jni_sig!("()Z"),
            &[],
        )?
        .z()
    });
    match result {
        Ok(granted) => granted,
        Err(error) => {
            tracing::warn!(%error, "microphone permission check failed");
            false
        }
    }
}

pub(crate) fn request_mic_permission() {
    let Some(app) = activity() else {
        return;
    };
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        env.call_method(
            &activity,
            jni_str!("requestMicPermission"),
            jni_sig!("()V"),
            &[],
        )?;
        Ok(())
    });
    if let Err(error) = result {
        tracing::warn!(%error, "microphone permission request failed");
    }
}

pub(crate) fn ensure_mic_permission() -> bool {
    if has_mic_permission() {
        return true;
    }
    request_mic_permission();
    false
}
