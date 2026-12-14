use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use jni::objects::{JIntArray, JObject, JString, JValue, JValueOwned};
use jni::{Env, JavaVM, jni_sig, jni_str};
use winit::event_loop::EventLoopProxy;
use xcloud::protocol::input::button;

use crate::gamepad::{PadAxis, PadEventKind};
use crate::shared::AppEvent;

const SOURCE_GAMEPAD: i32 = 0x0000_0401;
const SOURCE_JOYSTICK: i32 = 0x0100_0010;
const AXIS_X: i32 = 0;
const AXIS_Y: i32 = 1;
const AXIS_Z: i32 = 11;
const AXIS_RX: i32 = 12;
const AXIS_RY: i32 = 13;
const AXIS_RZ: i32 = 14;
const AXIS_HAT_X: i32 = 15;
const AXIS_HAT_Y: i32 = 16;
const AXIS_LTRIGGER: i32 = 17;
const AXIS_RTRIGGER: i32 = 18;
const KEY_A: i32 = 96;
const KEY_B: i32 = 97;
const KEY_X: i32 = 99;
const KEY_Y: i32 = 100;
const KEY_L1: i32 = 102;
const KEY_R1: i32 = 103;
const KEY_L2: i32 = 104;
const KEY_R2: i32 = 105;
const KEY_THUMBL: i32 = 106;
const KEY_THUMBR: i32 = 107;
const KEY_START: i32 = 108;
const KEY_SELECT: i32 = 109;
const KEY_MODE: i32 = 110;
const KEY_DPAD_UP: i32 = 19;
const KEY_DPAD_DOWN: i32 = 20;
const KEY_DPAD_LEFT: i32 = 21;
const KEY_DPAD_RIGHT: i32 = 22;

#[derive(Default, Clone, Copy, PartialEq)]
struct State {
    buttons: u16,
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
    lt: f32,
    rt: f32,
}

pub fn spawn_reader(proxy: EventLoopProxy<AppEvent>) {
    std::thread::Builder::new()
        .name("android-gamepads".into())
        .spawn(move || read_loop(proxy))
        .expect("spawn Android gamepad thread");
}

fn read_loop(proxy: EventLoopProxy<AppEvent>) {
    let context = ndk_context::android_context();
    if context.vm().is_null() {
        tracing::warn!("Android JavaVM is unavailable");
        return;
    }
    let vm = unsafe { JavaVM::from_raw(context.vm().cast()) };
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let class = env.find_class(jni_str!("android/view/InputDevice"))?;
        let mut connected = BTreeMap::<i32, State>::new();
        loop {
            let mut found = Vec::new();
            let polled = env.with_local_frame(32, |env| -> jni::errors::Result<()> {
                found = read_devices(env, &class)?;
                Ok(())
            });
            if let Err(error) = polled {
                env.exception_clear();
                tracing::warn!(%error, "Android gamepad poll failed; retrying");
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            let now = Instant::now();
            for (id, name, state) in &found {
                let previous = connected.get(id).copied().unwrap_or_default();
                if !connected.contains_key(id) {
                    send(
                        &proxy,
                        now,
                        PadEventKind::Connected {
                            id: *id as usize,
                            name: name.clone(),
                            slot: 0,
                        },
                    );
                }
                emit_diff(&proxy, now, *id as usize, previous, *state);
            }
            let present: std::collections::BTreeSet<i32> =
                found.iter().map(|(id, _, _)| *id).collect();
            let removed: Vec<i32> = connected
                .keys()
                .copied()
                .filter(|id| !present.contains(id))
                .collect();
            for id in removed {
                connected.remove(&id);
                send(&proxy, now, PadEventKind::Disconnected { id: id as usize });
            }
            for (id, _, state) in found {
                connected.insert(id, state);
            }
            let interval = if connected.is_empty() { 500 } else { 8 };
            std::thread::sleep(Duration::from_millis(interval));
        }
    });
    if let Err(error) = result {
        tracing::warn!(%error, "Android gamepad polling stopped");
    }
}

fn read_devices(
    env: &mut Env,
    class: &jni::objects::JClass,
) -> jni::errors::Result<Vec<(i32, String, State)>> {
    let value = env.call_static_method(class, jni_str!("getDeviceIds"), jni_sig!("()[I"), &[])?;
    let ids = unsafe {
        let object = value.l()?;
        if object.is_null() {
            return Ok(Vec::new());
        }
        JIntArray::from_raw(env, object.as_raw() as jni::sys::jarray)
    };
    let len = env.get_array_length(&ids)?;
    if len <= 0 {
        return Ok(Vec::new());
    }
    let mut ids_buf = vec![0i32; len as usize];
    env.get_int_array_region(&ids, 0, &mut ids_buf)?;
    let mut out = Vec::new();
    for id in ids_buf {
        let device = env
            .call_static_method(
                class,
                jni_str!("getDevice"),
                jni_sig!("(I)Landroid/view/InputDevice;"),
                &[JValue::Int(id)],
            )?
            .l()?;
        if device.is_null() {
            continue;
        }
        let sources = env
            .call_method(&device, jni_str!("getSources"), jni_sig!("()I"), &[])?
            .i()
            .unwrap_or(0);
        let gamepad = sources & SOURCE_GAMEPAD == SOURCE_GAMEPAD;
        let joystick = sources & SOURCE_JOYSTICK == SOURCE_JOYSTICK;
        if !gamepad && !joystick {
            continue;
        }
        let name = device_name(env, &device).unwrap_or_else(|| "Android controller".into());
        let state = read_state(env, &device);
        out.push((id, name, state));
    }
    Ok(out)
}

fn device_name(env: &mut Env, device: &JObject) -> Option<String> {
    let value = env
        .call_method(
            device,
            jni_str!("getName"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .ok()?;
    let JValueOwned::Object(name) = value else {
        return None;
    };
    if name.is_null() {
        return None;
    }
    let name = unsafe { JString::from_raw(env, name.as_raw()) };
    name.mutf8_chars(env).ok().map(String::from)
}

fn read_state(env: &mut Env, device: &JObject) -> State {
    let key = |env: &mut Env, code: i32| {
        env.call_method(
            device,
            jni_str!("getKeyCodeState"),
            jni_sig!("(I)I"),
            &[JValue::Int(code)],
        )
        .ok()
        .and_then(|value| value.i().ok())
        .is_some_and(|value| value != 0)
    };
    let axis = |env: &mut Env, code: i32| {
        env.call_method(
            device,
            jni_str!("getAxisValue"),
            jni_sig!("(I)F"),
            &[JValue::Int(code)],
        )
        .ok()
        .and_then(|value| value.f().ok())
        .unwrap_or(0.0)
    };
    let mut buttons = 0u16;
    for (code, bit) in [
        (KEY_A, button::A),
        (KEY_B, button::B),
        (KEY_X, button::X),
        (KEY_Y, button::Y),
        (KEY_L1, button::LEFT_SHOULDER),
        (KEY_R1, button::RIGHT_SHOULDER),
        (KEY_THUMBL, button::LEFT_THUMB),
        (KEY_THUMBR, button::RIGHT_THUMB),
        (KEY_START, button::MENU),
        (KEY_SELECT, button::VIEW),
        (KEY_MODE, button::NEXUS),
        (KEY_DPAD_UP, button::DPAD_UP),
        (KEY_DPAD_DOWN, button::DPAD_DOWN),
        (KEY_DPAD_LEFT, button::DPAD_LEFT),
        (KEY_DPAD_RIGHT, button::DPAD_RIGHT),
    ] {
        if key(env, code) {
            buttons |= bit;
        }
    }
    let hat_x = axis(env, AXIS_HAT_X);
    let hat_y = axis(env, AXIS_HAT_Y);
    if hat_x < -0.5 {
        buttons |= button::DPAD_LEFT;
    }
    if hat_x > 0.5 {
        buttons |= button::DPAD_RIGHT;
    }
    if hat_y > 0.5 {
        buttons |= button::DPAD_UP;
    }
    if hat_y < -0.5 {
        buttons |= button::DPAD_DOWN;
    }
    let (right_x, right_y) = {
        let z = axis(env, AXIS_Z);
        let rz = axis(env, AXIS_RZ);
        if z != 0.0 || rz != 0.0 {
            (z, -rz)
        } else {
            (axis(env, AXIS_RX), -axis(env, AXIS_RY))
        }
    };
    let lt = axis(env, AXIS_LTRIGGER).max(if key(env, KEY_L2) { 1.0 } else { 0.0 });
    let rt = axis(env, AXIS_RTRIGGER).max(if key(env, KEY_R2) { 1.0 } else { 0.0 });
    State {
        buttons,
        lx: axis(env, AXIS_X).clamp(-1.0, 1.0),
        ly: -axis(env, AXIS_Y).clamp(-1.0, 1.0),
        rx: right_x.clamp(-1.0, 1.0),
        ry: right_y.clamp(-1.0, 1.0),
        lt: lt.clamp(0.0, 1.0),
        rt: rt.clamp(0.0, 1.0),
    }
}

fn emit_diff(proxy: &EventLoopProxy<AppEvent>, at: Instant, id: usize, old: State, new: State) {
    let changed = old.buttons ^ new.buttons;
    for (bit, down) in [
        (button::A, new.buttons & button::A != 0),
        (button::B, new.buttons & button::B != 0),
        (button::X, new.buttons & button::X != 0),
        (button::Y, new.buttons & button::Y != 0),
        (
            button::LEFT_SHOULDER,
            new.buttons & button::LEFT_SHOULDER != 0,
        ),
        (
            button::RIGHT_SHOULDER,
            new.buttons & button::RIGHT_SHOULDER != 0,
        ),
        (button::LEFT_THUMB, new.buttons & button::LEFT_THUMB != 0),
        (button::RIGHT_THUMB, new.buttons & button::RIGHT_THUMB != 0),
        (button::MENU, new.buttons & button::MENU != 0),
        (button::VIEW, new.buttons & button::VIEW != 0),
        (button::NEXUS, new.buttons & button::NEXUS != 0),
        (button::DPAD_UP, new.buttons & button::DPAD_UP != 0),
        (button::DPAD_DOWN, new.buttons & button::DPAD_DOWN != 0),
        (button::DPAD_LEFT, new.buttons & button::DPAD_LEFT != 0),
        (button::DPAD_RIGHT, new.buttons & button::DPAD_RIGHT != 0),
    ] {
        if changed & bit != 0 {
            send(proxy, at, PadEventKind::Button { id, bit, down });
        }
    }
    for (axis, before, after) in [
        (PadAxis::LeftX, old.lx, new.lx),
        (PadAxis::LeftY, old.ly, new.ly),
        (PadAxis::RightX, old.rx, new.rx),
        (PadAxis::RightY, old.ry, new.ry),
        (PadAxis::LeftTrigger, old.lt, new.lt),
        (PadAxis::RightTrigger, old.rt, new.rt),
    ] {
        if (before - after).abs() > 0.01 {
            send(
                proxy,
                at,
                PadEventKind::Axis {
                    id,
                    axis,
                    value: after,
                },
            );
        }
    }
}

fn send(proxy: &EventLoopProxy<AppEvent>, at: Instant, kind: PadEventKind) {
    let _ = proxy.send_event(AppEvent::Pad(crate::gamepad::PadEvent { at, kind }));
}
