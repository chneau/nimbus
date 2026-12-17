use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};

use jni::objects::{JIntArray, JObject, JString, JValue, JValueOwned};
use jni::{Env, JavaVM, jni_sig, jni_str};
use parking_lot::Mutex;
use winit::event_loop::EventLoopProxy;
use winit::platform::android::activity::input::{Axis, InputEvent, KeyAction};
use winit::platform::android::activity::{InputStatus, set_input_hook};
use xcloud::protocol::input::button;

use crate::gamepad::{PadAxis, PadEventKind};
use crate::shared::AppEvent;

const SOURCE_GAMEPAD: u32 = 0x0000_0400;
const SOURCE_JOYSTICK: u32 = 0x0100_0000;
const KEY_BACK: i32 = 4;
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

#[derive(Default, Clone, Copy)]
struct BridgeState {
    key_buttons: u16,
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
    lt_axis: f32,
    rt_axis: f32,
    key_l2: bool,
    key_r2: bool,
    hat_x: f32,
    hat_y: f32,
}

impl BridgeState {
    fn snapshot(&self) -> State {
        let mut buttons = self.key_buttons;
        if self.hat_x < -0.5 {
            buttons |= button::DPAD_LEFT;
        }
        if self.hat_x > 0.5 {
            buttons |= button::DPAD_RIGHT;
        }
        if self.hat_y < -0.5 {
            buttons |= button::DPAD_UP;
        }
        if self.hat_y > 0.5 {
            buttons |= button::DPAD_DOWN;
        }
        State {
            buttons,
            lx: self.lx.clamp(-1.0, 1.0),
            ly: self.ly.clamp(-1.0, 1.0),
            rx: self.rx.clamp(-1.0, 1.0),
            ry: self.ry.clamp(-1.0, 1.0),
            lt: self
                .lt_axis
                .clamp(0.0, 1.0)
                .max(if self.key_l2 { 1.0 } else { 0.0 }),
            rt: self
                .rt_axis
                .clamp(0.0, 1.0)
                .max(if self.key_r2 { 1.0 } else { 0.0 }),
        }
    }
}

#[derive(Default)]
struct PadBridge {
    internal: BridgeState,
    emitted: State,
}

#[derive(Default)]
struct Bridge {
    pads: BTreeMap<i32, PadBridge>,
}

static PROXY: OnceLock<Mutex<Option<EventLoopProxy<AppEvent>>>> = OnceLock::new();
static BRIDGE: LazyLock<Mutex<Bridge>> = LazyLock::new(|| Mutex::new(Bridge::default()));

fn set_proxy(proxy: EventLoopProxy<AppEvent>) {
    *PROXY.get_or_init(|| Mutex::new(None)).lock() = Some(proxy);
}

fn with_proxy(f: impl FnOnce(&EventLoopProxy<AppEvent>)) {
    if let Some(cell) = PROXY.get() {
        let proxy = cell.lock();
        if let Some(proxy) = proxy.as_ref() {
            f(proxy);
        }
    }
}

pub fn spawn_reader(proxy: EventLoopProxy<AppEvent>) {
    set_proxy(proxy.clone());
    set_input_hook(hook);
    std::thread::Builder::new()
        .name("android-gamepads".into())
        .spawn(move || read_loop(proxy))
        .expect("spawn Android gamepad thread");
}

fn hook(event: &InputEvent<'_>) -> Option<InputStatus> {
    match event {
        InputEvent::KeyEvent(key) => key_input(key),
        InputEvent::MotionEvent(motion) => motion_input(motion),
        _ => None,
    }
}

fn key_input(key: &winit::platform::android::activity::input::KeyEvent<'_>) -> Option<InputStatus> {
    let source: u32 = key.source().into();
    if source & SOURCE_GAMEPAD == 0 {
        return None;
    }
    let down = match key.action() {
        KeyAction::Down => true,
        KeyAction::Up => false,
        _ => return None,
    };
    let code = i32::try_from(u32::from(key.key_code())).ok()?;
    if !key_event(key.device_id(), code, down) {
        return None;
    }
    Some(InputStatus::Handled)
}

fn motion_input(
    motion: &winit::platform::android::activity::input::MotionEvent<'_>,
) -> Option<InputStatus> {
    let source: u32 = motion.source().into();
    if source & SOURCE_JOYSTICK == 0 {
        return None;
    }
    if motion.pointer_count() > 0 {
        let pointer = motion.pointer_at_index(0);
        let axis = |a| pointer.axis_value(a);
        let z = axis(Axis::Z);
        let rz = axis(Axis::Rz);
        let (rx, ry) = if z != 0.0 || rz != 0.0 {
            (z, -rz)
        } else {
            (axis(Axis::Rx), -axis(Axis::Ry))
        };
        motion_event(
            motion.device_id(),
            axis(Axis::X),
            -axis(Axis::Y),
            rx,
            ry,
            axis(Axis::Ltrigger).max(axis(Axis::Brake)),
            axis(Axis::Rtrigger).max(axis(Axis::Gas)),
            axis(Axis::HatX),
            axis(Axis::HatY),
        );
    }
    Some(InputStatus::Handled)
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
        let mut connected = BTreeSet::<i32>::new();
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
            for (id, name) in &found {
                if connected.insert(*id) {
                    forget_bridge(*id);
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
            }
            let present: BTreeSet<i32> = found.iter().map(|(id, _)| *id).collect();
            let removed: Vec<i32> = connected
                .iter()
                .copied()
                .filter(|id| !present.contains(id))
                .collect();
            for id in removed {
                connected.remove(&id);
                forget_bridge(id);
                send(&proxy, now, PadEventKind::Disconnected { id: id as usize });
            }
            let interval = if connected.is_empty() { 500 } else { 100 };
            std::thread::sleep(Duration::from_millis(interval));
        }
    });
    if let Err(error) = result {
        tracing::warn!(%error, "Android gamepad polling stopped");
    }
}

fn forget_bridge(id: i32) {
    BRIDGE.lock().pads.remove(&id);
}

fn read_devices(
    env: &mut Env,
    class: &jni::objects::JClass,
) -> jni::errors::Result<Vec<(i32, String)>> {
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
        let gamepad = sources & 0x0000_0401 == 0x0000_0401;
        let joystick = sources & 0x0100_0010 == 0x0100_0010;
        if !gamepad && !joystick {
            continue;
        }
        let name = device_name(env, &device).unwrap_or_else(|| "Android controller".into());
        out.push((id, name));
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

fn update_pad(device_id: i32, update: impl FnOnce(&mut BridgeState)) {
    let now = Instant::now();
    let mut bridge = BRIDGE.lock();
    let pad = bridge.pads.entry(device_id).or_default();
    update(&mut pad.internal);
    let next = pad.internal.snapshot();
    let previous = pad.emitted;
    pad.emitted = next;
    drop(bridge);
    if next != previous {
        with_proxy(|proxy| emit_diff(proxy, now, device_id as usize, previous, next));
    }
}

fn key_event(device_id: i32, key_code: i32, down: bool) -> bool {
    let bit = match key_code {
        KEY_A => Some(button::A),
        KEY_B | KEY_BACK => Some(button::B),
        KEY_X => Some(button::X),
        KEY_Y => Some(button::Y),
        KEY_L1 => Some(button::LEFT_SHOULDER),
        KEY_R1 => Some(button::RIGHT_SHOULDER),
        KEY_THUMBL => Some(button::LEFT_THUMB),
        KEY_THUMBR => Some(button::RIGHT_THUMB),
        KEY_START => Some(button::MENU),
        KEY_SELECT => Some(button::VIEW),
        KEY_MODE => Some(button::NEXUS),
        KEY_DPAD_UP => Some(button::DPAD_UP),
        KEY_DPAD_DOWN => Some(button::DPAD_DOWN),
        KEY_DPAD_LEFT => Some(button::DPAD_LEFT),
        KEY_DPAD_RIGHT => Some(button::DPAD_RIGHT),
        KEY_L2 | KEY_R2 => None,
        _ => return false,
    };
    let trigger = key_code == KEY_L2 || key_code == KEY_R2;
    update_pad(device_id, |state| {
        if let Some(bit) = bit {
            if down {
                state.key_buttons |= bit;
            } else {
                state.key_buttons &= !bit;
            }
        }
        if trigger {
            if key_code == KEY_L2 {
                state.key_l2 = down;
            } else {
                state.key_r2 = down;
            }
        }
    });
    true
}

fn motion_event(
    device_id: i32,
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
    lt: f32,
    rt: f32,
    hat_x: f32,
    hat_y: f32,
) {
    update_pad(device_id, |state| {
        state.lx = lx;
        state.ly = ly;
        state.rx = rx;
        state.ry = ry;
        state.lt_axis = lt;
        state.rt_axis = rt;
        state.hat_x = hat_x;
        state.hat_y = hat_y;
    });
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
