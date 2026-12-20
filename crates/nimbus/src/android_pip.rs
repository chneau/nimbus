use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use jni::objects::{JObject, JValue};
use jni::{Env, JavaVM, jni_sig, jni_str};
use parking_lot::Mutex;
use winit::platform::android::activity::AndroidApp;

static APP: OnceLock<Mutex<Option<AndroidApp>>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn init(app: &AndroidApp) {
    ENABLED.store(false, Ordering::Relaxed);
    *APP.get_or_init(|| Mutex::new(None)).lock() = Some(app.clone());
}

pub(crate) fn set_enabled(enabled: bool) {
    if ENABLED.swap(enabled, Ordering::Relaxed) == enabled {
        return;
    }
    with_activity(move |env, activity| {
        env.call_method(
            activity,
            jni_str!("setPipEnabled"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(enabled)],
        )?;
        Ok(())
    });
}

pub(crate) fn enter() {
    with_activity(|env, activity| {
        env.call_method(activity, jni_str!("enterPip"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

fn with_activity<F>(f: F)
where
    F: FnOnce(&mut Env, &JObject) -> jni::errors::Result<()> + Send + 'static,
{
    let Some(app) = APP.get().and_then(|cell| cell.lock().clone()) else {
        tracing::warn!("PiP unavailable: Android activity not initialized");
        return;
    };
    app.clone().run_on_java_main_thread(Box::new(move || {
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
        let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            env.with_local_frame(16, |env| {
                let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
                f(env, &activity)
            })
        });
        if let Err(error) = result {
            tracing::warn!(%error, "PiP JNI call failed");
        }
    }));
}
