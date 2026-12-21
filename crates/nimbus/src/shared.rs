use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use parking_lot::Mutex;
use winit::event_loop::EventLoopProxy;
use xcloud::stream::StreamHandle;

use crate::gamepad::PadEvent;
use crate::touch_gamepad::TouchOverlay;

#[derive(Debug)]
pub enum UiMsg {
    Input(UiInput),
    OpenMenu,
    AndroidBack,
    SurfaceLost {
        ack: std::sync::mpsc::Sender<()>,
    },
    NewSurface {
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        scale: f32,
    },
    Resize {
        width: u32,
        height: u32,
        scale: f32,
    },
    Nav(NavAction),
    Scroll {
        dx: f32,
        dy: f32,
    },
    ToggleMenu,
    ToggleStats,
    AppResumed,
    Gamepads(Vec<(u8, String)>),
    TouchOverlay(Option<Box<TouchOverlay>>),
    KeyCaptured(String),
    KeyCaptureCancelled,
    Quit,
}

#[derive(Debug, Clone)]
pub enum UiInput {
    PointerMoved(egui::Pos2),
    PointerButton {
        pos: egui::Pos2,
        button: egui::PointerButton,
        pressed: bool,
    },
    PointerGone,
    Touch {
        id: u64,
        pos: egui::Pos2,
        phase: egui::TouchPhase,
    },
    Scroll {
        delta: egui::Vec2,
        unit: egui::MouseWheelUnit,
    },
    Key {
        key: egui::Key,
        pressed: bool,
        modifiers: egui::Modifiers,
    },
    Text(String),
    Focus(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavAction {
    Up,
    Down,
    Left,
    Right,
    Activate,
    Back,
    PrevTab,
    NextTab,
    Secondary,
}

#[derive(Debug, Clone)]
pub enum MainMsg {
    SetFullscreen(bool),
    ToggleFullscreen,
    TextInput(bool),
    ShowCursor(bool),
    PressNexus,
    EnterPip,
    ExitCompactOverlay,
    Fatal(String),
    Quit,
}

pub enum AppEvent {
    Main(MainMsg),
    Pad(PadEvent),
}

#[derive(Clone)]
pub struct MainTx(pub EventLoopProxy<AppEvent>);

impl MainTx {
    pub fn send(&self, msg: MainMsg) -> bool {
        self.0.send_event(AppEvent::Main(msg)).is_ok()
    }
}

pub struct Shared {
    pub stream: Mutex<Option<StreamHandle>>,
    pub menu_open: AtomicBool,
    pub suspend_pending: AtomicBool,
    deadzone_bits: AtomicU32,
    present_fps: AtomicU32,
    keyboard_mouse: AtomicBool,
    keyboard_native: AtomicBool,
    key_capture: AtomicBool,
    mouse_mode: AtomicU32,
    mouse_sensitivity_bits: AtomicU32,
    touch_gamepad: AtomicBool,
    pip_on_leave: AtomicBool,
    gyro_mode: AtomicU32,
    gyro_sensitivity_bits: AtomicU32,
    touchpad_mode: AtomicU32,
    touch_layout: AtomicU32,
    touch_scale_bits: AtomicU32,
    touch_opacity_bits: AtomicU32,
    voice_chat: AtomicBool,
}

impl Shared {
    pub fn new(deadzone: f32) -> Self {
        Self {
            stream: Mutex::new(None),
            menu_open: AtomicBool::new(false),
            suspend_pending: AtomicBool::new(false),
            deadzone_bits: AtomicU32::new(deadzone.to_bits()),
            present_fps: AtomicU32::new(0),
            keyboard_mouse: AtomicBool::new(false),
            keyboard_native: AtomicBool::new(false),
            key_capture: AtomicBool::new(false),
            mouse_mode: AtomicU32::new(0),
            mouse_sensitivity_bits: AtomicU32::new(1.0f32.to_bits()),
            touch_gamepad: AtomicBool::new(false),
            pip_on_leave: AtomicBool::new(false),
            gyro_mode: AtomicU32::new(0),
            gyro_sensitivity_bits: AtomicU32::new(1.0f32.to_bits()),
            touchpad_mode: AtomicU32::new(0),
            touch_layout: AtomicU32::new(0),
            touch_scale_bits: AtomicU32::new(1.0f32.to_bits()),
            touch_opacity_bits: AtomicU32::new(1.0f32.to_bits()),
            voice_chat: AtomicBool::new(false),
        }
    }

    pub fn deadzone(&self) -> f32 {
        f32::from_bits(self.deadzone_bits.load(Ordering::Relaxed))
    }

    pub fn set_deadzone(&self, v: f32) {
        self.deadzone_bits.store(v.to_bits(), Ordering::Relaxed);
    }

    pub fn present_fps(&self) -> u32 {
        self.present_fps.load(Ordering::Relaxed)
    }

    pub fn set_present_fps(&self, v: u32) {
        self.present_fps.store(v, Ordering::Relaxed);
    }

    pub fn keyboard_mouse(&self) -> bool {
        self.keyboard_mouse.load(Ordering::Relaxed)
    }

    pub fn mouse_sensitivity(&self) -> f32 {
        f32::from_bits(self.mouse_sensitivity_bits.load(Ordering::Relaxed))
    }

    pub fn keyboard_native(&self) -> bool {
        self.keyboard_native.load(Ordering::Relaxed)
    }

    pub fn key_capture(&self) -> bool {
        self.key_capture.load(Ordering::Relaxed)
    }

    pub fn set_key_capture(&self, enabled: bool) {
        self.key_capture.store(enabled, Ordering::Relaxed);
    }

    pub fn mouse_mode(&self) -> u32 {
        self.mouse_mode.load(Ordering::Relaxed)
    }

    pub fn touch_gamepad(&self) -> bool {
        self.touch_gamepad.load(Ordering::Relaxed)
    }

    pub fn pip_on_leave(&self) -> bool {
        self.pip_on_leave.load(Ordering::Relaxed)
    }

    pub fn gyro_mode(&self) -> u32 {
        self.gyro_mode.load(Ordering::Relaxed)
    }

    pub fn gyro_sensitivity(&self) -> f32 {
        f32::from_bits(self.gyro_sensitivity_bits.load(Ordering::Relaxed))
    }

    pub fn touchpad_mode(&self) -> u32 {
        self.touchpad_mode.load(Ordering::Relaxed)
    }

    pub fn touch_layout(&self) -> u32 {
        self.touch_layout.load(Ordering::Relaxed)
    }

    pub fn touch_scale(&self) -> f32 {
        f32::from_bits(self.touch_scale_bits.load(Ordering::Relaxed))
    }

    pub fn touch_opacity(&self) -> f32 {
        f32::from_bits(self.touch_opacity_bits.load(Ordering::Relaxed))
    }

    pub fn set_touch_layout(&self, preset: u32, scale: f32, opacity: f32) {
        self.touch_layout.store(preset, Ordering::Relaxed);
        self.touch_scale_bits
            .store(scale.clamp(0.7, 1.3).to_bits(), Ordering::Relaxed);
        self.touch_opacity_bits
            .store(opacity.clamp(0.2, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn voice_chat(&self) -> bool {
        self.voice_chat.load(Ordering::Relaxed)
    }

    pub fn set_features(
        &self,
        touch_gamepad: bool,
        pip_on_leave: bool,
        gyro_mode: u32,
        gyro_sensitivity: f32,
        touchpad_mode: u32,
        voice_chat: bool,
    ) {
        self.touch_gamepad.store(touch_gamepad, Ordering::Relaxed);
        self.pip_on_leave.store(pip_on_leave, Ordering::Relaxed);
        self.gyro_mode.store(gyro_mode, Ordering::Relaxed);
        self.gyro_sensitivity_bits.store(
            gyro_sensitivity.clamp(0.1, 5.0).to_bits(),
            Ordering::Relaxed,
        );
        self.touchpad_mode.store(touchpad_mode, Ordering::Relaxed);
        self.voice_chat.store(voice_chat, Ordering::Relaxed);
    }

    pub fn set_keyboard_mouse(&self, enabled: bool, native: bool, mode: u32, sensitivity: f32) {
        self.keyboard_mouse.store(enabled, Ordering::Relaxed);
        self.keyboard_native.store(native, Ordering::Relaxed);
        self.mouse_mode.store(mode, Ordering::Relaxed);
        self.mouse_sensitivity_bits
            .store(sensitivity.clamp(0.1, 5.0).to_bits(), Ordering::Relaxed);
    }

    pub fn menu_open(&self) -> bool {
        self.menu_open.load(Ordering::Relaxed)
    }

    pub fn game_input(&self) -> Option<StreamHandle> {
        if self.menu_open() {
            return None;
        }
        self.stream.lock().clone()
    }

    pub fn is_streaming(&self) -> bool {
        self.stream.lock().is_some()
    }
}
