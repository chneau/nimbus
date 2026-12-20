use std::sync::LazyLock;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use jni::objects::{JObject, JValue};
use jni::{Env, JavaVM, jni_sig, jni_str};
use xcloud::protocol::input::Vibration;

const CHANNEL_CAPACITY: usize = 16;
const MIN_INTERVAL: Duration = Duration::from_millis(50);
const MIN_DURATION_MS: u32 = 20;
const MAX_DURATION_MS: u32 = 10_000;
const SDK_VIBRATOR_MANAGER: i32 = 31;
const LOCAL_FRAME_CAPACITY: usize = 64;

#[derive(Clone, Copy)]
struct Request {
    slot: u8,
    duration_ms: u16,
    magnitude: u8,
}

static RUMBLE: LazyLock<Sender<Request>> = LazyLock::new(|| {
    let (tx, rx) = crossbeam_channel::bounded(CHANNEL_CAPACITY);
    if let Err(error) = std::thread::Builder::new()
        .name("android-rumble".into())
        .spawn(move || worker(rx))
    {
        tracing::warn!(%error, "failed to start Android rumble thread");
    }
    tx
});

pub fn rumble(vibration: &Vibration) {
    let magnitude = vibration.left_motor.max(vibration.right_motor);
    let _ = RUMBLE.try_send(Request {
        slot: vibration.gamepad_index,
        duration_ms: vibration.duration_ms,
        magnitude,
    });
}

fn worker(rx: Receiver<Request>) {
    let android = ndk_context::android_context();
    if android.vm().is_null() || android.context().is_null() {
        tracing::warn!("Android vibration unavailable: missing Android context");
        return;
    }
    let vm = unsafe { JavaVM::from_raw(android.vm().cast()) };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let mut last_play: Option<Instant> = None;
        let mut warned = false;
        while let Ok(mut request) = rx.recv() {
            while let Ok(newer) = rx.try_recv() {
                request = newer;
            }
            let now = Instant::now();
            if request.magnitude > 0
                && last_play.is_some_and(|last| now.duration_since(last) < MIN_INTERVAL)
            {
                continue;
            }
            let context = android.context();
            let outcome = env.with_local_frame(LOCAL_FRAME_CAPACITY, |env| {
                let context = unsafe { JObject::from_raw(env, context.cast()) };
                apply(env, &context, request)
            });
            match outcome {
                Ok(()) => {
                    warned = false;
                    if request.magnitude > 0 {
                        last_play = Some(now);
                    }
                }
                Err(error) => {
                    env.exception_clear();
                    if !warned {
                        tracing::warn!(%error, "Android vibration failed");
                        warned = true;
                    }
                }
            }
        }
        Ok(())
    });
    if let Err(error) = result {
        tracing::warn!(%error, "Android vibration thread failed");
    }
}

fn apply<'local>(
    env: &mut Env<'local>,
    context: &JObject<'local>,
    request: Request,
) -> jni::errors::Result<()> {
    let build_version = env.find_class(jni_str!("android/os/Build$VERSION"))?;
    let sdk = env
        .get_static_field(build_version, jni_str!("SDK_INT"), jni_sig!("I"))?
        .i()?;
    let Some(vibrator) = resolve_vibrator(env, context, sdk, request.slot)? else {
        return Ok(());
    };
    if request.magnitude == 0 {
        env.call_method(&vibrator, jni_str!("cancel"), jni_sig!("()V"), &[])?
            .v()?;
        return Ok(());
    }
    let duration_ms = u32::from(request.duration_ms).clamp(MIN_DURATION_MS, MAX_DURATION_MS);
    let amplitude = i32::from(request.magnitude.clamp(1, u8::MAX));
    match vibrate_with_effect(env, &vibrator, duration_ms, amplitude) {
        Ok(()) => Ok(()),
        Err(error) => {
            env.exception_clear();
            tracing::debug!(%error, "Android VibrationEffect unavailable; using legacy vibrate");
            env.call_method(
                &vibrator,
                jni_str!("vibrate"),
                jni_sig!("(J)V"),
                &[JValue::Long(i64::from(duration_ms))],
            )?
            .v()?;
            Ok(())
        }
    }
}

fn resolve_vibrator<'local>(
    env: &mut Env<'local>,
    context: &JObject<'local>,
    sdk: i32,
    slot: u8,
) -> jni::errors::Result<Option<JObject<'local>>> {
    let devices = crate::android_input::slot_devices();
    if devices.iter().any(Option::is_some) {
        let Some(device_id) = devices.get(slot as usize).and_then(|id| *id) else {
            return Ok(None);
        };
        let class = env.find_class(jni_str!("android/view/InputDevice"))?;
        let device = env
            .call_static_method(
                &class,
                jni_str!("getDevice"),
                jni_sig!("(I)Landroid/view/InputDevice;"),
                &[JValue::Int(device_id)],
            )?
            .l()?;
        if device.is_null() {
            return Ok(None);
        }
        return device_vibrator(env, &device, sdk);
    }
    phone_vibrator(env, context, sdk)
}

fn device_vibrator<'local>(
    env: &mut Env<'local>,
    device: &JObject<'local>,
    sdk: i32,
) -> jni::errors::Result<Option<JObject<'local>>> {
    let vibrator = if sdk >= SDK_VIBRATOR_MANAGER {
        let manager = env
            .call_method(
                device,
                jni_str!("getVibratorManager"),
                jni_sig!("()Landroid/os/VibratorManager;"),
                &[],
            )?
            .l()?;
        if manager.is_null() {
            return Ok(None);
        }
        env.call_method(
            &manager,
            jni_str!("getDefaultVibrator"),
            jni_sig!("()Landroid/os/Vibrator;"),
            &[],
        )?
        .l()?
    } else {
        env.call_method(
            device,
            jni_str!("getVibrator"),
            jni_sig!("()Landroid/os/Vibrator;"),
            &[],
        )?
        .l()?
    };
    if vibrator.is_null() {
        return Ok(None);
    }
    if has_vibrator(env, &vibrator)? {
        Ok(Some(vibrator))
    } else {
        Ok(None)
    }
}

fn phone_vibrator<'local>(
    env: &mut Env<'local>,
    context: &JObject<'local>,
    sdk: i32,
) -> jni::errors::Result<Option<JObject<'local>>> {
    if sdk >= SDK_VIBRATOR_MANAGER {
        let manager = system_service(env, context, "vibrator_manager")?;
        if !manager.is_null() {
            let vibrator = env
                .call_method(
                    &manager,
                    jni_str!("getDefaultVibrator"),
                    jni_sig!("()Landroid/os/Vibrator;"),
                    &[],
                )?
                .l()?;
            if !vibrator.is_null() && has_vibrator(env, &vibrator)? {
                return Ok(Some(vibrator));
            }
        }
    }
    let vibrator = system_service(env, context, "vibrator")?;
    if vibrator.is_null() || !has_vibrator(env, &vibrator)? {
        return Ok(None);
    }
    Ok(Some(vibrator))
}

fn has_vibrator(env: &mut Env, vibrator: &JObject) -> jni::errors::Result<bool> {
    env.call_method(vibrator, jni_str!("hasVibrator"), jni_sig!("()Z"), &[])?
        .z()
}

fn system_service<'local>(
    env: &mut Env<'local>,
    context: &JObject<'local>,
    name: &str,
) -> jni::errors::Result<JObject<'local>> {
    let service = env.new_string(name)?;
    env.call_method(
        context,
        jni_str!("getSystemService"),
        jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
        &[JValue::Object(&service)],
    )?
    .l()
}

fn vibrate_with_effect(
    env: &mut Env,
    vibrator: &JObject,
    duration_ms: u32,
    amplitude: i32,
) -> jni::errors::Result<()> {
    let effect_class = env.find_class(jni_str!("android/os/VibrationEffect"))?;
    let effect = env
        .call_static_method(
            effect_class,
            jni_str!("createOneShot"),
            jni_sig!("(JI)Landroid/os/VibrationEffect;"),
            &[JValue::Long(i64::from(duration_ms)), JValue::Int(amplitude)],
        )?
        .l()?;
    env.call_method(
        vibrator,
        jni_str!("vibrate"),
        jni_sig!("(Landroid/os/VibrationEffect;)V"),
        &[JValue::Object(&effect)],
    )?
    .v()
}
