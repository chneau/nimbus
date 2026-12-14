use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use parking_lot::Mutex;
use winit::event_loop::EventLoopProxy;
use xcloud::stream::StreamHandle;

use crate::gamepad::PadEvent;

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
