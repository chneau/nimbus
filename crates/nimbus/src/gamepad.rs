#[cfg(not(target_os = "android"))]
use std::collections::HashSet;
#[cfg(not(target_os = "android"))]
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[cfg(not(target_os = "android"))]
use crossbeam_channel::{Receiver, Sender};
#[cfg(target_os = "linux")]
use gilrs::LinuxGamepadExt;
#[cfg(all(not(target_os = "android"), not(target_os = "linux")))]
use gilrs::ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Replay, Ticks};
#[cfg(not(target_os = "android"))]
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs, GilrsBuilder};
#[cfg(target_os = "linux")]
use std::fs::{File, OpenOptions};
#[cfg(target_os = "linux")]
use std::io::Write;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use winit::event_loop::EventLoopProxy;
use winit::keyboard::KeyCode;
use xcloud::protocol::input::{GamepadState, Vibration, button, stick, trigger};
use xcloud::stream::Command;

use crate::settings::{GyroMode, KeyAction, Keybinds, TouchpadMode};
use crate::shared::{AppEvent, NavAction, Shared, UiMsg};

#[cfg(target_os = "android")]
#[path = "android_rumble.rs"]
mod android_rumble;

const MAX_SLOTS: u8 = 4;
#[cfg(not(target_os = "android"))]
const SLOTS: usize = MAX_SLOTS as usize;
#[cfg(not(target_os = "android"))]
const RUMBLE_POLL: Duration = Duration::from_millis(16);
const NAV_REPEAT_DELAY: Duration = Duration::from_millis(400);
const NAV_REPEAT_RATE: Duration = Duration::from_millis(110);
const STICK_NAV_THRESHOLD: f32 = 0.6;
const SCROLL_SPEED: f32 = 1200.0;
const SCROLL_TICK: Duration = Duration::from_millis(16);
const GYRO_STICK_SCALE: f32 = 0.25;
const GYRO_MOUSE_SCALE: f32 = 1000.0;
const TOUCHPAD_MOUSE_SCALE: f32 = 960.0;

#[cfg(not(target_os = "android"))]
#[derive(Debug, Clone, Copy)]
struct RumbleCommand {
    slot: u8,
    left: u8,
    right: u8,
    duration_ms: u16,
}

#[cfg(not(target_os = "android"))]
static RUMBLE: OnceLock<Sender<RumbleCommand>> = OnceLock::new();

#[cfg(target_os = "linux")]
const EV_FF: u16 = 0x15;
#[cfg(target_os = "linux")]
const FF_RUMBLE: u16 = 0x50;
#[cfg(target_os = "linux")]
const EVIOCSFF: libc::Ioctl = libc::_IOW::<libc::ff_effect>(b'E' as u32, 0x80);
#[cfg(target_os = "linux")]
const EVIOCRMFF: libc::Ioctl = libc::_IOW::<libc::c_int>(b'E' as u32, 0x81);

#[cfg(target_os = "linux")]
struct RumbleHandle {
    file: File,
    effect: i16,
}

#[cfg(target_os = "linux")]
impl RumbleHandle {
    fn open(gilrs: &Gilrs, id: GamepadId) -> Option<Self> {
        let file = OpenOptions::new()
            .write(true)
            .open(gilrs.gamepad(id).devpath())
            .ok()?;
        let mut effect = libc::ff_effect {
            type_: FF_RUMBLE,
            id: -1,
            direction: 0,
            trigger: libc::ff_trigger {
                button: 0,
                interval: 0,
            },
            replay: libc::ff_replay {
                length: 0,
                delay: 0,
            },
            u: [0; 4],
        };
        let result = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCSFF, &mut effect) };
        (result == 0).then(|| Self {
            file,
            effect: effect.id,
        })
    }

    fn play(&mut self, left: u8, right: u8, duration_ms: u16) -> bool {
        let mut effect = libc::ff_effect {
            type_: FF_RUMBLE,
            id: self.effect,
            direction: 0,
            trigger: libc::ff_trigger {
                button: 0,
                interval: 0,
            },
            replay: libc::ff_replay {
                length: duration_ms,
                delay: 0,
            },
            u: [0; 4],
        };
        let rumble = libc::ff_rumble_effect {
            strong_magnitude: rumble_magnitude(left),
            weak_magnitude: rumble_magnitude(right),
        };
        unsafe {
            std::ptr::write(std::ptr::addr_of_mut!(effect.u).cast(), rumble);
        }
        let result = unsafe { libc::ioctl(self.file.as_raw_fd(), EVIOCSFF, &mut effect) };
        result == 0 && self.send(1)
    }

    fn send(&mut self, value: i32) -> bool {
        let event = libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: EV_FF,
            code: self.effect as u16,
            value,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                std::ptr::addr_of!(event).cast(),
                std::mem::size_of::<libc::input_event>(),
            )
        };
        self.file.write_all(bytes).is_ok()
    }

    fn stop(&mut self) {
        self.send(0);
    }
}

#[cfg(target_os = "linux")]
impl Drop for RumbleHandle {
    fn drop(&mut self) {
        self.stop();
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), EVIOCRMFF, self.effect as libc::c_int);
        }
    }
}

#[cfg(all(not(target_os = "android"), not(target_os = "linux"), not(windows)))]
struct RumbleHandle(Effect);

#[cfg(all(not(target_os = "android"), not(target_os = "linux"), not(windows)))]
impl RumbleHandle {
    fn gilrs(effect: Effect) -> Self {
        Self(effect)
    }

    fn stop(&mut self) {
        let _ = self.0.stop();
    }
}

#[cfg(windows)]
enum RumbleHandle {
    Gilrs(Effect),
    XInput(u32),
}

#[cfg(windows)]
impl RumbleHandle {
    fn gilrs(effect: Effect) -> Self {
        Self::Gilrs(effect)
    }

    fn set_xinput(&mut self, left: u8, right: u8) -> bool {
        let Self::XInput(index) = self else {
            return false;
        };
        xinput_set(*index, left, right);
        true
    }

    fn stop(&mut self) {
        match self {
            Self::Gilrs(effect) => {
                let _ = effect.stop();
            }
            Self::XInput(index) => xinput_set(*index, 0, 0),
        }
    }
}

#[cfg(windows)]
fn xinput_set(index: u32, left: u8, right: u8) {
    use windows::Win32::UI::Input::XboxController::{XINPUT_VIBRATION, XInputSetState};
    let vibration = XINPUT_VIBRATION {
        wLeftMotorSpeed: rumble_magnitude(left),
        wRightMotorSpeed: rumble_magnitude(right),
    };
    let _ = unsafe { XInputSetState(index, &vibration) };
}

#[derive(Debug, Clone)]
pub struct PadEvent {
    pub at: Instant,
    pub kind: PadEventKind,
}

#[derive(Debug, Clone)]
pub enum PadEventKind {
    Connected {
        id: usize,
        name: String,
        slot: u8,
    },
    Disconnected {
        id: usize,
    },
    Button {
        id: usize,
        bit: u16,
        down: bool,
    },
    Axis {
        id: usize,
        axis: PadAxis,
        value: f32,
    },
    Gyro {
        x: f32,
        y: f32,
    },
    TouchpadClick {
        down: bool,
    },
    TouchpadRelease,
}

#[derive(Debug, Clone, Copy)]
pub enum PadAxis {
    LeftX,
    LeftY,
    RightX,
    RightY,
    LeftTrigger,
    RightTrigger,
    TouchpadX,
    TouchpadY,
}

#[cfg(not(target_os = "android"))]
pub fn spawn_reader(proxy: EventLoopProxy<AppEvent>) {
    std::thread::Builder::new()
        .name("gamepads".into())
        .spawn(move || reader(proxy))
        .expect("spawn gamepad thread");
}

#[cfg(target_os = "android")]
pub fn spawn_reader(proxy: EventLoopProxy<AppEvent>) {
    crate::android_input::spawn_reader(proxy);
}

#[derive(Default)]
#[cfg(not(target_os = "android"))]
struct IgnoreList {
    ignore: Vec<(u16, u16)>,
    only: Vec<(u16, u16)>,
}

#[cfg(not(target_os = "android"))]
fn parse_device_list(list: &str) -> Vec<(u16, u16)> {
    let hex = |s: &str| {
        let s = s.trim();
        let s = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);
        u16::from_str_radix(s, 16).ok()
    };
    list.split(',')
        .filter_map(|e| {
            let (v, p) = e.split_once('/')?;
            Some((hex(v)?, hex(p)?))
        })
        .collect()
}

#[cfg(not(target_os = "android"))]
impl IgnoreList {
    fn from_env() -> Self {
        let var = |name: &str| parse_device_list(&std::env::var(name).unwrap_or_default());
        Self {
            ignore: var("SDL_GAMECONTROLLER_IGNORE_DEVICES"),
            only: var("SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT"),
        }
    }

    fn ignores(&self, vid: u16, pid: u16) -> bool {
        self.ignore.contains(&(vid, pid))
            || (!self.only.is_empty() && !self.only.contains(&(vid, pid)))
    }
}

#[cfg(not(target_os = "android"))]
fn button_bit(b: Button) -> u16 {
    match b {
        Button::South => button::A,
        Button::East => button::B,
        Button::West => button::X,
        Button::North => button::Y,
        Button::Select => button::VIEW,
        Button::Start => button::MENU,
        Button::Mode => button::NEXUS,
        Button::LeftThumb => button::LEFT_THUMB,
        Button::RightThumb => button::RIGHT_THUMB,
        Button::LeftTrigger => button::LEFT_SHOULDER,
        Button::RightTrigger => button::RIGHT_SHOULDER,
        Button::DPadUp => button::DPAD_UP,
        Button::DPadDown => button::DPAD_DOWN,
        Button::DPadLeft => button::DPAD_LEFT,
        Button::DPadRight => button::DPAD_RIGHT,
        _ => 0,
    }
}

#[cfg(not(target_os = "android"))]
fn send_pad(proxy: &EventLoopProxy<AppEvent>, at: Instant, kind: PadEventKind) -> bool {
    proxy
        .send_event(AppEvent::Pad(PadEvent { at, kind }))
        .is_ok()
}

#[cfg(not(target_os = "android"))]
fn reader(proxy: EventLoopProxy<AppEvent>) {
    let (rumble_tx, rumble_rx) = crossbeam_channel::bounded::<RumbleCommand>(64);
    let _ = RUMBLE.set(rumble_tx);
    let mut gilrs = match GilrsBuilder::new().with_default_filters(false).build() {
        Ok(g) => g,
        Err(e) => {
            tracing::warn!("controllers unavailable: {e}");
            return;
        }
    };
    let ignore = IgnoreList::from_env();
    let mut ignored: HashSet<usize> = HashSet::new();
    let mut slots = [None; SLOTS];
    let mut effects: Vec<(GamepadId, Instant, RumbleHandle)> = Vec::new();

    let initial: Vec<GamepadId> = gilrs.gamepads().map(|(id, _)| id).collect();
    for id in initial {
        if let Some(PadEventKind::Connected {
            id: pad_id, name, ..
        }) = connect(&gilrs, id, &ignore, &mut ignored)
        {
            let slot = assign_slot(&mut slots, id).unwrap_or(0);
            if !send_pad(
                &proxy,
                Instant::now(),
                PadEventKind::Connected {
                    id: pad_id,
                    name,
                    slot,
                },
            ) {
                return;
            }
        }
    }

    loop {
        #[cfg(target_os = "linux")]
        service_rumble(&gilrs, &rumble_rx, &slots, &mut effects);
        #[cfg(not(target_os = "linux"))]
        service_rumble(&mut gilrs, &rumble_rx, &slots, &mut effects);
        let Some(ev) = gilrs.next_event_blocking(Some(RUMBLE_POLL)) else {
            continue;
        };
        let at = Instant::now();
        let id: usize = ev.id.into();
        let axis = |axis, value| PadEventKind::Axis { id, axis, value };
        let btn = |bit, down| PadEventKind::Button { id, bit, down };
        let send = |kind| send_pad(&proxy, at, kind);
        let changed = match ev.event {
            EventType::Connected => match connect(&gilrs, ev.id, &ignore, &mut ignored) {
                Some(PadEventKind::Connected {
                    id: pad_id, name, ..
                }) => {
                    let slot = assign_slot(&mut slots, ev.id).unwrap_or(0);
                    send(PadEventKind::Connected {
                        id: pad_id,
                        name,
                        slot,
                    })
                }
                Some(kind) => send(kind),
                None => true,
            },
            EventType::Disconnected => {
                release_slot(&mut slots, ev.id);
                stop_rumble(&mut effects, ev.id);
                if ignored.remove(&id) {
                    true
                } else {
                    send(PadEventKind::Disconnected { id })
                }
            }
            _ if ignored.contains(&id) => true,
            EventType::ButtonPressed(b, _) | EventType::ButtonReleased(b, _) => {
                let bit = button_bit(b);
                bit == 0 || send(btn(bit, matches!(ev.event, EventType::ButtonPressed(..))))
            }
            EventType::ButtonChanged(Button::LeftTrigger2, v, _) => {
                send(axis(PadAxis::LeftTrigger, v))
            }
            EventType::ButtonChanged(Button::RightTrigger2, v, _) => {
                send(axis(PadAxis::RightTrigger, v))
            }
            EventType::AxisChanged(a, v, _) => match a {
                Axis::LeftStickX => send(axis(PadAxis::LeftX, v)),
                Axis::LeftStickY => send(axis(PadAxis::LeftY, v)),
                Axis::RightStickX => send(axis(PadAxis::RightX, v)),
                Axis::RightStickY => send(axis(PadAxis::RightY, v)),
                Axis::DPadX => {
                    send(btn(button::DPAD_LEFT, v < -0.5)) && send(btn(button::DPAD_RIGHT, v > 0.5))
                }
                Axis::DPadY => {
                    send(btn(button::DPAD_UP, v > 0.5)) && send(btn(button::DPAD_DOWN, v < -0.5))
                }
                _ => true,
            },
            _ => true,
        };
        if !changed {
            return;
        }
    }
}

#[cfg(not(target_os = "android"))]
fn assign_slot(slots: &mut [Option<GamepadId>; SLOTS], id: GamepadId) -> Option<u8> {
    let (index, slot) = slots
        .iter_mut()
        .enumerate()
        .find(|(_, slot)| slot.is_none())?;
    *slot = Some(id);
    u8::try_from(index).ok()
}

#[cfg(not(target_os = "android"))]
fn release_slot(slots: &mut [Option<GamepadId>; SLOTS], id: GamepadId) {
    if let Some(slot) = slots.iter_mut().find(|slot| **slot == Some(id)) {
        *slot = None;
    }
}

#[cfg(not(target_os = "android"))]
fn rumble_magnitude(value: u8) -> u16 {
    u16::try_from(u32::from(value) * 65_535 / 100).unwrap_or(u16::MAX)
}

#[cfg(target_os = "linux")]
fn service_rumble(
    gilrs: &Gilrs,
    rx: &Receiver<RumbleCommand>,
    slots: &[Option<GamepadId>; SLOTS],
    effects: &mut Vec<(GamepadId, Instant, RumbleHandle)>,
) {
    let now = Instant::now();
    effects.retain_mut(|(_, until, handle)| {
        if *until > now {
            return true;
        }
        handle.stop();
        false
    });
    while let Ok(command) = rx.try_recv() {
        let Some(id) = slots.get(usize::from(command.slot)).copied().flatten() else {
            continue;
        };
        if command.left == 0 && command.right == 0 {
            stop_rumble(effects, id);
            continue;
        }
        let duration_ms = command.duration_ms.clamp(20, 10_000);
        let until = now + Duration::from_millis(u64::from(duration_ms));
        if let Some((_, playing_until, handle)) = effects
            .iter_mut()
            .find(|(effect_id, _, _)| *effect_id == id)
        {
            if handle.play(command.left, command.right, duration_ms) {
                *playing_until = until;
            }
            continue;
        }
        if let Some(mut handle) = RumbleHandle::open(gilrs, id)
            && handle.play(command.left, command.right, duration_ms)
        {
            effects.push((id, until, handle));
        }
    }
}

#[cfg(all(not(target_os = "android"), not(target_os = "linux")))]
fn service_rumble(
    gilrs: &mut Gilrs,
    rx: &Receiver<RumbleCommand>,
    slots: &[Option<GamepadId>; SLOTS],
    effects: &mut Vec<(GamepadId, Instant, RumbleHandle)>,
) {
    let now = Instant::now();
    effects.retain_mut(|(_, until, handle)| {
        if *until > now {
            return true;
        }
        handle.stop();
        false
    });
    while let Ok(command) = rx.try_recv() {
        let Some(id) = slots.get(usize::from(command.slot)).copied().flatten() else {
            continue;
        };
        if command.left == 0 && command.right == 0 {
            stop_rumble(effects, id);
            continue;
        }
        let duration_ms = u32::from(command.duration_ms).clamp(20, 10_000);
        let until = now + Duration::from_millis(u64::from(duration_ms) + 20);
        if gilrs.gamepad(id).is_ff_supported() {
            effects.retain(|(effect_id, _, _)| *effect_id != id);
            let ticks = Ticks::from_ms(duration_ms);
            let effect = EffectBuilder::new()
                .add_effect(BaseEffect {
                    kind: BaseEffectType::Strong {
                        magnitude: rumble_magnitude(command.left),
                    },
                    scheduling: Replay {
                        play_for: ticks,
                        ..Default::default()
                    },
                    envelope: Default::default(),
                })
                .add_effect(BaseEffect {
                    kind: BaseEffectType::Weak {
                        magnitude: rumble_magnitude(command.right),
                    },
                    scheduling: Replay {
                        play_for: ticks,
                        ..Default::default()
                    },
                    envelope: Default::default(),
                })
                .gamepads(&[id])
                .finish(gilrs);
            if let Ok(effect) = effect
                && effect.play().is_ok()
            {
                effects.push((id, until, RumbleHandle::gilrs(effect)));
                continue;
            }
        }
        #[cfg(windows)]
        {
            if let Some((_, playing_until, handle)) = effects
                .iter_mut()
                .find(|(effect_id, _, _)| *effect_id == id)
                && handle.set_xinput(command.left, command.right)
            {
                *playing_until = until;
                continue;
            }
            effects.retain(|(effect_id, _, _)| *effect_id != id);
            xinput_set(u32::from(command.slot), command.left, command.right);
            effects.push((id, until, RumbleHandle::XInput(u32::from(command.slot))));
        }
        #[cfg(not(windows))]
        effects.retain(|(effect_id, _, _)| *effect_id != id);
    }
}

#[cfg(not(target_os = "android"))]
fn stop_rumble(effects: &mut Vec<(GamepadId, Instant, RumbleHandle)>, id: GamepadId) {
    if let Some(index) = effects
        .iter()
        .position(|(effect_id, _, _)| *effect_id == id)
    {
        let (_, _, mut handle) = effects.remove(index);
        handle.stop();
    }
}

#[cfg(not(target_os = "android"))]
fn connect(
    gilrs: &Gilrs,
    id: GamepadId,
    ignore: &IgnoreList,
    ignored: &mut HashSet<usize>,
) -> Option<PadEventKind> {
    let pad = gilrs.gamepad(id);
    let (vid, pid) = (pad.vendor_id().unwrap_or(0), pad.product_id().unwrap_or(0));
    if ignore.ignores(vid, pid) {
        tracing::info!(
            name = pad.name(),
            "ignoring controller {vid:04x}:{pid:04x} (exposed through Steam Input)"
        );
        ignored.insert(id.into());
        return None;
    }
    tracing::debug!(
        name = pad.name(),
        os_name = pad.os_name(),
        mapping = ?pad.mapping_source(),
        "controller {vid:04x}:{pid:04x}"
    );
    Some(PadEventKind::Connected {
        id: id.into(),
        name: pad.name().to_owned(),
        slot: 0,
    })
}

#[derive(Default, Clone, Copy, PartialEq)]
struct RawState {
    buttons: u16,
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
    lt: f32,
    rt: f32,
}

struct Pad {
    id: usize,
    slot: u8,
    raw: RawState,
    dirty: bool,
    at: Option<Instant>,
    name: String,
}

pub struct Gamepads {
    pads: Vec<Pad>,
    keyboard: RawState,
    keyboard_dirty: bool,
    keyboard_at: Option<Instant>,
    touch: RawState,
    touch_dirty: bool,
    touch_at: Option<Instant>,
    nav_held: Option<(NavAction, Instant, Instant)>,
    menu_combo_armed: bool,
    routed_to_game: bool,
    nexus_until: Option<Instant>,
    scroll_active: bool,
    scroll_at: Instant,
    mouse_stick: (f32, f32),
    mouse_buttons: u8,
    mouse_active: bool,
    mouse_dirty: bool,
    gyro_mode: GyroMode,
    gyro_sensitivity: f32,
    gyro: (f32, f32),
    gyro_at: Option<Instant>,
    touchpad_mode: TouchpadMode,
    touchpad_pos: (f32, f32),
    touchpad_prev: (f32, f32),
    touchpad_click: bool,
    mouse_motion: (f32, f32),
    motion_dirty: bool,
    motion_at: Option<Instant>,
}

impl Default for Gamepads {
    fn default() -> Self {
        Self::new()
    }
}

impl Gamepads {
    pub fn rumble(vibration: &Vibration) {
        #[cfg(not(target_os = "android"))]
        if let Some(tx) = RUMBLE.get() {
            let _ = tx.try_send(RumbleCommand {
                slot: vibration.gamepad_index,
                left: vibration.left_motor,
                right: vibration.right_motor,
                duration_ms: vibration.duration_ms,
            });
        }
        #[cfg(target_os = "android")]
        android_rumble::rumble(vibration);
    }

    pub fn new() -> Self {
        Self {
            pads: Vec::new(),
            keyboard: RawState::default(),
            keyboard_dirty: false,
            keyboard_at: None,
            touch: RawState::default(),
            touch_dirty: false,
            touch_at: None,
            nav_held: None,
            menu_combo_armed: true,
            routed_to_game: false,
            nexus_until: None,
            scroll_active: false,
            scroll_at: Instant::now(),
            mouse_stick: (0.0, 0.0),
            mouse_buttons: 0,
            mouse_active: false,
            mouse_dirty: false,
            gyro_mode: GyroMode::Off,
            gyro_sensitivity: 1.0,
            gyro: (0.0, 0.0),
            gyro_at: None,
            touchpad_mode: TouchpadMode::Off,
            touchpad_pos: (0.0, 0.0),
            touchpad_prev: (0.0, 0.0),
            touchpad_click: false,
            mouse_motion: (0.0, 0.0),
            motion_dirty: false,
            motion_at: None,
        }
    }

    pub fn names(&self) -> Vec<(u8, String)> {
        let mut v: Vec<_> = self
            .pads
            .iter()
            .map(|p| (p.slot, format!("P{} · {}", p.slot + 1, p.name)))
            .collect();
        v.sort();
        v
    }

    fn free_slot(&self) -> Option<u8> {
        (0..MAX_SLOTS).find(|s| !self.pads.iter().any(|p| p.slot == *s))
    }

    pub fn handle_event(&mut self, ev: PadEvent, shared: &Shared) -> bool {
        let at = ev.at;
        match ev.kind {
            PadEventKind::Connected { id, name, slot } => {
                if self.pads.iter().any(|p| p.id == id) {
                    return false;
                }
                let slot = if slot < MAX_SLOTS && !self.pads.iter().any(|p| p.slot == slot) {
                    slot
                } else {
                    let Some(slot) = self.free_slot() else {
                        return false;
                    };
                    slot
                };
                tracing::info!(%name, slot, "controller connected");
                self.pads.push(Pad {
                    id,
                    slot,
                    raw: RawState::default(),
                    dirty: true,
                    at: Some(at),
                    name,
                });
                if let Some(h) = shared.stream.lock().clone() {
                    h.send(Command::GamepadConnected(slot, true));
                }
                return true;
            }
            PadEventKind::Disconnected { id } => {
                if let Some(i) = self.pads.iter().position(|p| p.id == id) {
                    let p = self.pads.remove(i);
                    tracing::info!(name = %p.name, "controller disconnected");
                    self.touchpad_pos = (0.0, 0.0);
                    self.touchpad_prev = (0.0, 0.0);
                    self.touchpad_click = false;
                    self.mark_motion_dirty(at);
                    if let Some(h) = shared.stream.lock().clone() {
                        h.gamepad(p.slot, GamepadState::default());
                        if p.slot != 0 {
                            h.send(Command::GamepadConnected(p.slot, false));
                        }
                    }
                    return true;
                }
            }
            PadEventKind::Button { id, bit, down } => {
                if let Some(p) = self.pads.iter_mut().find(|p| p.id == id) {
                    let before = p.raw.buttons;
                    if down {
                        p.raw.buttons |= bit;
                    } else {
                        p.raw.buttons &= !bit;
                    }
                    if p.raw.buttons != before {
                        p.at = Some(p.at.map_or(at, |t| t.min(at)));
                        p.dirty = true;
                    }
                }
            }
            PadEventKind::Axis { id, axis, value } => match axis {
                PadAxis::TouchpadX => self.touchpad_axis(Some(value), None, at),
                PadAxis::TouchpadY => self.touchpad_axis(None, Some(value), at),
                _ => {
                    if let Some(p) = self.pads.iter_mut().find(|p| p.id == id) {
                        let v = match axis {
                            PadAxis::LeftX => &mut p.raw.lx,
                            PadAxis::LeftY => &mut p.raw.ly,
                            PadAxis::RightX => &mut p.raw.rx,
                            PadAxis::RightY => &mut p.raw.ry,
                            PadAxis::LeftTrigger => &mut p.raw.lt,
                            PadAxis::RightTrigger => &mut p.raw.rt,
                            PadAxis::TouchpadX | PadAxis::TouchpadY => unreachable!(),
                        };
                        if *v != value {
                            *v = value;
                            p.at = Some(p.at.map_or(at, |t| t.min(at)));
                            p.dirty = true;
                        }
                    }
                }
            },
            PadEventKind::Gyro { x, y } => self.apply_gyro(x, y, at),
            PadEventKind::TouchpadClick { down } => {
                self.touchpad_click = down;
                if self.touchpad_mode == TouchpadMode::RightStick {
                    self.mark_motion_dirty(at);
                }
            }
            PadEventKind::TouchpadRelease => {
                self.touchpad_pos = (0.0, 0.0);
                self.touchpad_prev = (0.0, 0.0);
                self.touchpad_click = false;
                self.mark_motion_dirty(at);
            }
        }
        false
    }

    pub fn configure_gyro(&mut self, mode: GyroMode, sensitivity: f32) {
        let changed = self.gyro_mode != mode;
        self.gyro_mode = mode;
        self.gyro_sensitivity = sensitivity.clamp(0.1, 5.0);
        self.gyro_at = None;
        #[cfg(target_os = "android")]
        crate::android_sensors::set_enabled(mode != GyroMode::Off);
        if mode == GyroMode::Off {
            self.gyro = (0.0, 0.0);
            self.mark_motion_dirty(Instant::now());
        } else if changed {
            self.mark_motion_dirty(Instant::now());
        }
    }

    pub fn configure_touchpad(&mut self, mode: TouchpadMode) {
        if self.touchpad_mode == mode {
            return;
        }
        self.touchpad_mode = mode;
        self.touchpad_pos = (0.0, 0.0);
        self.touchpad_prev = (0.0, 0.0);
        self.touchpad_click = false;
        self.mark_motion_dirty(Instant::now());
    }

    pub fn set_gyro(&mut self, x: f32, y: f32) {
        self.apply_gyro(x, y, Instant::now());
    }

    pub fn set_touchpad(&mut self, x: f32, y: f32) {
        let at = Instant::now();
        self.touchpad_axis(Some(x), Some(y), at);
    }

    pub fn take_mouse_motion(&mut self) -> (i32, i32) {
        let x = self.mouse_motion.0.round() as i32;
        let y = self.mouse_motion.1.round() as i32;
        self.mouse_motion.0 -= x as f32;
        self.mouse_motion.1 -= y as f32;
        (x, y)
    }

    pub fn touchpad_click(&self) -> bool {
        self.touchpad_click
    }

    pub fn set_touch_state(&mut self, state: Option<GamepadState>) {
        let next = state.map_or_else(RawState::default, |s| RawState {
            buttons: s.buttons,
            lx: s.left_x as f32 / 32767.0,
            ly: s.left_y as f32 / 32767.0,
            rx: s.right_x as f32 / 32767.0,
            ry: s.right_y as f32 / 32767.0,
            lt: s.left_trigger as f32 / 65535.0,
            rt: s.right_trigger as f32 / 65535.0,
        });
        if next != self.touch {
            self.touch = next;
            self.touch_dirty = true;
            self.touch_at = Some(Instant::now());
        }
    }

    fn mark_motion_dirty(&mut self, at: Instant) {
        self.motion_dirty = true;
        self.motion_at = Some(self.motion_at.map_or(at, |t| t.min(at)));
        if let Some(p) = self.pads.iter_mut().find(|p| p.slot == 0) {
            p.dirty = true;
            p.at = Some(p.at.map_or(at, |t| t.min(at)));
        }
    }

    fn apply_gyro(&mut self, x: f32, y: f32, at: Instant) {
        if self.gyro_mode == GyroMode::Off {
            return;
        }
        let dt = self.gyro_at.map_or(0.0, |t| {
            at.saturating_duration_since(t)
                .as_secs_f32()
                .clamp(0.0, 0.1)
        });
        self.gyro = (x, y);
        self.gyro_at = Some(at);
        match self.gyro_mode {
            GyroMode::Off => {}
            GyroMode::RightStick => self.mark_motion_dirty(at),
            GyroMode::Mouse => {
                let gain = self.gyro_sensitivity * GYRO_MOUSE_SCALE * dt;
                self.mouse_motion.0 += x * gain;
                self.mouse_motion.1 += y * gain;
            }
        }
    }

    fn touchpad_axis(&mut self, x: Option<f32>, y: Option<f32>, at: Instant) {
        if let Some(x) = x {
            let x = x.clamp(-1.0, 1.0);
            let dx = x - self.touchpad_prev.0;
            self.touchpad_prev.0 = x;
            self.touchpad_pos.0 = x;
            if self.touchpad_mode == TouchpadMode::Mouse {
                self.mouse_motion.0 += dx * TOUCHPAD_MOUSE_SCALE;
            }
        }
        if let Some(y) = y {
            let y = y.clamp(-1.0, 1.0);
            let dy = y - self.touchpad_prev.1;
            self.touchpad_prev.1 = y;
            self.touchpad_pos.1 = y;
            if self.touchpad_mode == TouchpadMode::Mouse {
                self.mouse_motion.1 += dy * TOUCHPAD_MOUSE_SCALE;
            }
        }
        if self.touchpad_mode == TouchpadMode::RightStick {
            self.mark_motion_dirty(at);
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyCode,
        down: bool,
        at: Instant,
        keybinds: &Keybinds,
    ) -> bool {
        let name = format!("{key:?}");
        let Some(action) = keybinds.action_for(&name) else {
            return false;
        };
        let before = self.keyboard;
        let amount = |v: f32| if down { v } else { 0.0 };
        let k = &mut self.keyboard;
        let bit = match action {
            KeyAction::MoveUp => {
                k.ly = amount(1.0);
                0
            }
            KeyAction::MoveDown => {
                k.ly = amount(-1.0);
                0
            }
            KeyAction::MoveLeft => {
                k.lx = amount(-1.0);
                0
            }
            KeyAction::MoveRight => {
                k.lx = amount(1.0);
                0
            }
            KeyAction::DpadUp => button::DPAD_UP,
            KeyAction::DpadDown => button::DPAD_DOWN,
            KeyAction::DpadLeft => button::DPAD_LEFT,
            KeyAction::DpadRight => button::DPAD_RIGHT,
            KeyAction::RightStickUp => {
                k.ry = amount(1.0);
                0
            }
            KeyAction::RightStickDown => {
                k.ry = amount(-1.0);
                0
            }
            KeyAction::RightStickLeft => {
                k.rx = amount(-1.0);
                0
            }
            KeyAction::RightStickRight => {
                k.rx = amount(1.0);
                0
            }
            KeyAction::A => button::A,
            KeyAction::B => button::B,
            KeyAction::X => button::X,
            KeyAction::Y => button::Y,
            KeyAction::LeftBumper => button::LEFT_SHOULDER,
            KeyAction::RightBumper => button::RIGHT_SHOULDER,
            KeyAction::LeftTrigger => {
                k.lt = amount(1.0);
                0
            }
            KeyAction::RightTrigger => {
                k.rt = amount(1.0);
                0
            }
            KeyAction::Menu => button::MENU,
            KeyAction::View => button::VIEW,
            KeyAction::Nexus => button::NEXUS,
            KeyAction::LeftStick => button::LEFT_THUMB,
            KeyAction::RightStick => button::RIGHT_THUMB,
        };
        if down {
            k.buttons |= bit;
        } else {
            k.buttons &= !bit;
        }
        if self.keyboard != before {
            self.keyboard_at = Some(self.keyboard_at.map_or(at, |t| t.min(at)));
            self.keyboard_dirty = true;
        }
        true
    }

    pub fn pulse_nexus(&mut self) {
        let now = Instant::now();
        self.nexus_until = Some(now + Duration::from_millis(150));
        self.keyboard_at = Some(self.keyboard_at.map_or(now, |t| t.min(now)));
        self.keyboard_dirty = true;
    }

    pub fn release_keyboard(&mut self) {
        self.keyboard = RawState::default();
        self.keyboard_at = Some(Instant::now());
        self.keyboard_dirty = true;
    }

    fn to_state(raw: &RawState, deadzone: f32) -> GamepadState {
        let (lx, ly) = stick(raw.lx, raw.ly, deadzone);
        let (rx, ry) = stick(raw.rx, raw.ry, deadzone);
        GamepadState {
            buttons: raw.buttons,
            left_x: lx,
            left_y: ly,
            right_x: rx,
            right_y: ry,
            left_trigger: trigger(raw.lt),
            right_trigger: trigger(raw.rt),
        }
    }

    fn merged(&self, slot: u8) -> RawState {
        let mut raw = self
            .pads
            .iter()
            .find(|p| p.slot == slot)
            .map(|p| p.raw)
            .unwrap_or_default();
        if slot == 0 {
            let k = self.keyboard;
            raw.buttons |= k.buttons;
            if self.nexus_until.is_some() {
                raw.buttons |= button::NEXUS;
            }
            let pick = |a: f32, b: f32| if b != 0.0 { b } else { a };
            raw.lx = pick(raw.lx, k.lx);
            raw.ly = pick(raw.ly, k.ly);
            raw.lt = raw.lt.max(k.lt);
            raw.rt = raw.rt.max(k.rt);
            let t = self.touch;
            raw.buttons |= t.buttons;
            raw.lx = pick(raw.lx, t.lx);
            raw.ly = pick(raw.ly, t.ly);
            raw.rx = pick(raw.rx, t.rx);
            raw.ry = pick(raw.ry, t.ry);
            raw.lt = raw.lt.max(t.lt);
            raw.rt = raw.rt.max(t.rt);
        }
        if slot == 0 {
            if self.gyro_mode == GyroMode::RightStick {
                let gain = self.gyro_sensitivity * GYRO_STICK_SCALE;
                raw.rx = (raw.rx + self.gyro.0 * gain).clamp(-1.0, 1.0);
                raw.ry = (raw.ry + self.gyro.1 * gain).clamp(-1.0, 1.0);
            }
            if self.touchpad_mode == TouchpadMode::RightStick {
                raw.rx = (raw.rx + self.touchpad_pos.0).clamp(-1.0, 1.0);
                raw.ry = (raw.ry - self.touchpad_pos.1).clamp(-1.0, 1.0);
                if self.touchpad_click {
                    raw.buttons |= button::RIGHT_THUMB;
                }
            }
            if self.mouse_active || self.mouse_dirty {
                raw.rx = self.mouse_stick.0;
                raw.ry = self.mouse_stick.1;
            }
            if self.mouse_buttons & 1 != 0 {
                raw.rt = 1.0;
            }
            if self.mouse_buttons & 2 != 0 {
                raw.lt = 1.0;
            }
        }
        raw
    }

    pub fn set_mouse_buttons(&mut self, buttons: u8) {
        if self.mouse_buttons == buttons {
            return;
        }
        self.mouse_buttons = buttons;
        self.mouse_dirty = true;
        for pad in &mut self.pads {
            if pad.slot == 0 {
                pad.dirty = true;
                pad.at = Some(Instant::now());
            }
        }
    }

    pub fn set_mouse_stick(&mut self, x: f32, y: f32) {
        let x = x.clamp(-1.0, 1.0);
        let y = y.clamp(-1.0, 1.0);
        let active = x.abs() > 0.001 || y.abs() > 0.001;
        if self.mouse_stick == (x, y) && self.mouse_active == active {
            return;
        }
        self.mouse_stick = (x, y);
        self.mouse_active = active;
        self.mouse_dirty = true;
        for pad in &mut self.pads {
            if pad.slot == 0 {
                pad.dirty = true;
                pad.at = Some(Instant::now());
            }
        }
    }

    pub fn flush(&mut self, shared: &Shared, ui: &crossbeam_channel::Sender<UiMsg>) {
        let combo = self
            .pads
            .iter()
            .map(|p| p.raw.buttons)
            .chain([self.keyboard.buttons])
            .any(|b| b & button::VIEW != 0 && b & button::MENU != 0);
        if combo && self.menu_combo_armed {
            self.menu_combo_armed = false;
            let _ = ui.send(UiMsg::ToggleMenu);
            if let Some(h) = shared.stream.lock().clone() {
                for s in 0..MAX_SLOTS {
                    if self.pads.iter().any(|p| p.slot == s) || s == 0 {
                        h.gamepad(s, GamepadState::default());
                    }
                }
            }
            for p in &mut self.pads {
                p.dirty = false;
                p.at = None;
            }
            self.keyboard_dirty = false;
            self.keyboard_at = None;
            self.motion_dirty = false;
            self.motion_at = None;
            self.touch_dirty = false;
            self.touch_at = None;
            return;
        }
        if !combo {
            self.menu_combo_armed = true;
        }

        if let Some(t) = self.nexus_until
            && Instant::now() >= t
        {
            self.nexus_until = None;
            self.keyboard_at = Some(Instant::now());
            self.keyboard_dirty = true;
        }
        if let Some(handle) = shared.game_input() {
            let now = Instant::now();
            if !self.routed_to_game {
                self.routed_to_game = true;
                for p in &mut self.pads {
                    p.dirty = true;
                    p.at = Some(now);
                }
                self.keyboard_at = Some(now);
                self.keyboard_dirty = true;
            }
            let deadzone = shared.deadzone();
            let mut slots = [0u8; MAX_SLOTS as usize];
            let mut ats = [None; MAX_SLOTS as usize];
            let mut count = 0;
            for p in &mut self.pads {
                if p.dirty && count < slots.len() {
                    slots[count] = p.slot;
                    ats[count] = p.at.take();
                    count += 1;
                }
            }
            if (self.mouse_active || self.mouse_dirty || self.mouse_buttons != 0)
                && !slots[..count].contains(&0)
            {
                slots[count] = 0;
                ats[count] = Some(now);
                count += 1;
            }
            let motion_at = std::mem::take(&mut self.motion_at);
            if std::mem::take(&mut self.motion_dirty) {
                if let Some(i) = slots[..count].iter().position(|s| *s == 0) {
                    ats[i] = match (ats[i], motion_at) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                } else if count < slots.len() {
                    slots[count] = 0;
                    ats[count] = motion_at;
                    count += 1;
                }
            }
            let keyboard_at = std::mem::take(&mut self.keyboard_at);
            if std::mem::take(&mut self.keyboard_dirty) {
                if let Some(i) = slots[..count].iter().position(|s| *s == 0) {
                    ats[i] = match (ats[i], keyboard_at) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                } else if count < slots.len() {
                    slots[count] = 0;
                    ats[count] = keyboard_at;
                    count += 1;
                }
            }
            let touch_at = std::mem::take(&mut self.touch_at);
            if std::mem::take(&mut self.touch_dirty) {
                if let Some(i) = slots[..count].iter().position(|s| *s == 0) {
                    ats[i] = match (ats[i], touch_at) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                } else if count < slots.len() {
                    slots[count] = 0;
                    ats[count] = touch_at;
                    count += 1;
                }
            }
            for i in 0..count {
                let slot = slots[i];
                handle.gamepad_at(
                    slot,
                    Self::to_state(&self.merged(slot), deadzone),
                    ats[i].unwrap_or(now),
                );
            }
            self.mouse_dirty = false;
            self.nav_held = None;
            self.scroll_active = false;
        } else {
            self.routed_to_game = false;
            for p in &mut self.pads {
                p.dirty = false;
                p.at = None;
            }
            self.keyboard_dirty = false;
            self.keyboard_at = None;
            self.motion_dirty = false;
            self.motion_at = None;
            self.touch_dirty = false;
            self.touch_at = None;
            self.ui_navigation(ui, !shared.is_streaming(), shared.deadzone());
        }
    }

    fn ui_navigation(
        &mut self,
        ui: &crossbeam_channel::Sender<UiMsg>,
        allow_scroll: bool,
        deadzone: f32,
    ) {
        let mut buttons = 0u16;
        let (mut lx, mut ly) = (0f32, 0f32);
        let (mut rx, mut ry) = (0f32, 0f32);
        for p in &self.pads {
            buttons |= p.raw.buttons;
            if p.raw.lx.abs() > lx.abs() {
                lx = p.raw.lx;
            }
            if p.raw.ly.abs() > ly.abs() {
                ly = p.raw.ly;
            }
            if p.raw.rx.abs() > rx.abs() {
                rx = p.raw.rx;
            }
            if p.raw.ry.abs() > ry.abs() {
                ry = p.raw.ry;
            }
        }
        let now = Instant::now();
        let scroll_deadzone = deadzone.clamp(0.08, 0.5);
        let scroll_speed = |v: f32| {
            let amount = ((v.abs() - scroll_deadzone) / (1.0 - scroll_deadzone)).clamp(0.0, 1.0);
            v.signum() * amount * amount * SCROLL_SPEED
        };
        let (vx, vy) = (scroll_speed(rx), scroll_speed(ry));
        let scrolling = allow_scroll && (vx != 0.0 || vy != 0.0);
        if scrolling {
            let dt = if self.scroll_active {
                now.saturating_duration_since(self.scroll_at)
                    .as_secs_f32()
                    .clamp(1.0 / 240.0, 1.0 / 20.0)
            } else {
                1.0 / 60.0
            };
            let _ = ui.send(UiMsg::Scroll {
                dx: -vx * dt,
                dy: vy * dt,
            });
        }
        self.scroll_active = scrolling;
        self.scroll_at = now;
        let action = if buttons & button::DPAD_UP != 0 || ly > STICK_NAV_THRESHOLD {
            Some(NavAction::Up)
        } else if buttons & button::DPAD_DOWN != 0 || ly < -STICK_NAV_THRESHOLD {
            Some(NavAction::Down)
        } else if buttons & button::DPAD_LEFT != 0 || lx < -STICK_NAV_THRESHOLD {
            Some(NavAction::Left)
        } else if buttons & button::DPAD_RIGHT != 0 || lx > STICK_NAV_THRESHOLD {
            Some(NavAction::Right)
        } else if buttons & button::A != 0 {
            Some(NavAction::Activate)
        } else if buttons & button::B != 0 {
            Some(NavAction::Back)
        } else if buttons & button::LEFT_SHOULDER != 0 {
            Some(NavAction::PrevTab)
        } else if buttons & button::RIGHT_SHOULDER != 0 {
            Some(NavAction::NextTab)
        } else if buttons & button::Y != 0 {
            Some(NavAction::Secondary)
        } else {
            None
        };
        let now = Instant::now();
        match (action, self.nav_held) {
            (None, _) => self.nav_held = None,
            (Some(a), Some((held, since, last))) if held == a => {
                let repeatable = matches!(
                    a,
                    NavAction::Up | NavAction::Down | NavAction::Left | NavAction::Right
                );
                if repeatable
                    && now.duration_since(since) > NAV_REPEAT_DELAY
                    && now.duration_since(last) > NAV_REPEAT_RATE
                {
                    let _ = ui.send(UiMsg::Nav(a));
                    self.nav_held = Some((a, since, now));
                }
            }
            (Some(a), _) => {
                let _ = ui.send(UiMsg::Nav(a));
                self.nav_held = Some((a, now, now));
            }
        }
    }

    pub fn next_tick(&self) -> Option<Instant> {
        let nav = self.nav_held.map(|(_, since, last)| {
            (since + NAV_REPEAT_DELAY).max(last + NAV_REPEAT_RATE) + Duration::from_millis(1)
        });
        let scroll = self.scroll_active.then(|| Instant::now() + SCROLL_TICK);
        match (nav, self.nexus_until, scroll) {
            (Some(a), Some(b), Some(c)) => Some(a.min(b).min(c)),
            (Some(a), Some(b), None) => Some(a.min(b)),
            (Some(a), None, Some(c)) => Some(a.min(c)),
            (None, Some(b), Some(c)) => Some(b.min(c)),
            (a, b, c) => a.or(b).or(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_input_device_lists() {
        assert_eq!(
            parse_device_list("045e/028e, 0x1234/0X5678"),
            vec![(0x045e, 0x028e), (0x1234, 0x5678)]
        );
        assert_eq!(parse_device_list("bad,045e"), Vec::new());
    }

    #[test]
    fn ignore_list_prefers_only_filter() {
        let ignore = IgnoreList {
            ignore: vec![(0x045e, 0x028e)],
            only: vec![(0x054c, 0x09cc)],
        };
        assert!(ignore.ignores(0x045e, 0x028e));
        assert!(ignore.ignores(0x1234, 0x5678));
        assert!(!ignore.ignores(0x054c, 0x09cc));
    }
}
