pub mod adaptive;
#[cfg(target_os = "android")]
pub mod android_input;
pub mod audio_in;
pub mod audio_out;
pub mod diagnostics;
pub mod doctor;
pub mod gamepad;
pub mod pipeline;
pub mod profiles;
pub mod render;
pub mod settings;
pub mod shared;
pub mod touch_gamepad;
pub mod ui;
pub mod update;

use std::collections::VecDeque;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, unbounded};
use winit::application::ApplicationHandler;
#[cfg(not(target_os = "android"))]
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{
    DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, PhysicalKey};
#[cfg(not(target_os = "android"))]
use winit::window::WindowLevel;
use winit::window::{CursorGrabMode, Window, WindowAttributes, WindowId};
#[cfg(not(target_os = "android"))]
use winit::window::{Fullscreen, Icon};
use xcloud::protocol::input::{KeyEvent as StreamKeyEvent, MouseEvent};
use xcloud::stream::{Command, StreamHandle};

use crate::gamepad::Gamepads;
use crate::settings::{GyroMode, Paths, Settings, TouchpadMode};
use crate::shared::{AppEvent, MainMsg, MainTx, Shared, UiInput, UiMsg};
use crate::touch_gamepad::{
    MenuRequest, Point, TouchLayout, TouchLayoutPreset, TouchPhase, TouchTracker,
};

fn set_deck_scale() {
    if !cfg!(target_os = "linux") || std::env::var_os("WINIT_X11_SCALE_FACTOR").is_some() {
        return;
    }
    let is =
        |key: &str, value: &str| std::env::var(key).is_ok_and(|v| v.eq_ignore_ascii_case(value));
    let gamescope = std::env::var_os("SteamDeck").is_some()
        || std::env::var_os("SteamOS").is_some()
        || std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").is_some()
        || is("XDG_SESSION_DESKTOP", "gamescope")
        || is("DESKTOP_SESSION", "gamescope")
        || std::fs::read_to_string("/etc/os-release")
            .is_ok_and(|s| s.lines().any(|l| l == "ID=steamos"));
    if gamescope {
        unsafe {
            std::env::set_var("WINIT_X11_SCALE_FACTOR", "1");
        }
    }
}

#[cfg(not(target_os = "android"))]
fn window_icon() -> Option<Icon> {
    let image = image::load_from_memory(include_bytes!("../assets/nimbus-icon.png"))
        .ok()?
        .into_rgba8();
    let (width, height) = (image.width(), image.height());
    Icon::from_rgba(image.into_raw(), width, height).ok()
}

fn egui_key(key: &Key) -> Option<egui::Key> {
    match key {
        Key::Named(n) => egui::Key::from_name(&format!("{n:?}")),
        Key::Character(c) => egui::Key::from_name(c),
        _ => None,
    }
}

fn egui_modifiers(m: ModifiersState) -> egui::Modifiers {
    let mac = cfg!(target_os = "macos");
    egui::Modifiers {
        alt: m.alt_key(),
        ctrl: m.control_key(),
        shift: m.shift_key(),
        mac_cmd: mac && m.super_key(),
        command: if mac { m.super_key() } else { m.control_key() },
    }
}

fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(c))
        .collect()
}

fn windows_vkey(code: KeyCode) -> Option<u8> {
    Some(match code {
        KeyCode::Backquote => 0xC0,
        KeyCode::Backslash => 0xDC,
        KeyCode::BracketLeft => 0xDB,
        KeyCode::BracketRight => 0xDD,
        KeyCode::Comma => 0xBC,
        KeyCode::Equal => 0xBB,
        KeyCode::Minus => 0xBD,
        KeyCode::Period => 0xBE,
        KeyCode::Quote => 0xDE,
        KeyCode::Semicolon => 0xBA,
        KeyCode::Slash => 0xBF,
        KeyCode::Backspace => 0x08,
        KeyCode::Tab => 0x09,
        KeyCode::Enter => 0x0D,
        KeyCode::Escape => 0x1B,
        KeyCode::Space => 0x20,
        KeyCode::Delete => 0x2E,
        KeyCode::End => 0x23,
        KeyCode::Home => 0x24,
        KeyCode::Insert => 0x2D,
        KeyCode::PageDown => 0x22,
        KeyCode::PageUp => 0x21,
        KeyCode::ArrowDown => 0x28,
        KeyCode::ArrowLeft => 0x25,
        KeyCode::ArrowRight => 0x27,
        KeyCode::ArrowUp => 0x26,
        KeyCode::CapsLock => 0x14,
        KeyCode::NumLock => 0x90,
        KeyCode::ScrollLock => 0x91,
        KeyCode::PrintScreen => 0x2C,
        KeyCode::Pause => 0x13,
        KeyCode::ShiftLeft | KeyCode::ShiftRight => 0x10,
        KeyCode::ControlLeft | KeyCode::ControlRight => 0x11,
        KeyCode::AltLeft | KeyCode::AltRight => 0x12,
        KeyCode::SuperLeft | KeyCode::SuperRight => 0x5B,
        KeyCode::Numpad0 => 0x60,
        KeyCode::Numpad1 => 0x61,
        KeyCode::Numpad2 => 0x62,
        KeyCode::Numpad3 => 0x63,
        KeyCode::Numpad4 => 0x64,
        KeyCode::Numpad5 => 0x65,
        KeyCode::Numpad6 => 0x66,
        KeyCode::Numpad7 => 0x67,
        KeyCode::Numpad8 => 0x68,
        KeyCode::Numpad9 => 0x69,
        KeyCode::NumpadAdd => 0x6B,
        KeyCode::NumpadDecimal => 0x6E,
        KeyCode::NumpadDivide => 0x6F,
        KeyCode::NumpadEnter => 0x0D,
        KeyCode::NumpadMultiply => 0x6A,
        KeyCode::NumpadSubtract => 0x6D,
        KeyCode::F1 => 0x70,
        KeyCode::F2 => 0x71,
        KeyCode::F3 => 0x72,
        KeyCode::F4 => 0x73,
        KeyCode::F5 => 0x74,
        KeyCode::F6 => 0x75,
        KeyCode::F7 => 0x76,
        KeyCode::F8 => 0x77,
        KeyCode::F9 => 0x78,
        KeyCode::F10 => 0x79,
        KeyCode::F11 => 0x7A,
        KeyCode::F12 => 0x7B,
        KeyCode::KeyA => 0x41,
        KeyCode::KeyB => 0x42,
        KeyCode::KeyC => 0x43,
        KeyCode::KeyD => 0x44,
        KeyCode::KeyE => 0x45,
        KeyCode::KeyF => 0x46,
        KeyCode::KeyG => 0x47,
        KeyCode::KeyH => 0x48,
        KeyCode::KeyI => 0x49,
        KeyCode::KeyJ => 0x4A,
        KeyCode::KeyK => 0x4B,
        KeyCode::KeyL => 0x4C,
        KeyCode::KeyM => 0x4D,
        KeyCode::KeyN => 0x4E,
        KeyCode::KeyO => 0x4F,
        KeyCode::KeyP => 0x50,
        KeyCode::KeyQ => 0x51,
        KeyCode::KeyR => 0x52,
        KeyCode::KeyS => 0x53,
        KeyCode::KeyT => 0x54,
        KeyCode::KeyU => 0x55,
        KeyCode::KeyV => 0x56,
        KeyCode::KeyW => 0x57,
        KeyCode::KeyX => 0x58,
        KeyCode::KeyY => 0x59,
        KeyCode::KeyZ => 0x5A,
        KeyCode::Digit0 => 0x30,
        KeyCode::Digit1 => 0x31,
        KeyCode::Digit2 => 0x32,
        KeyCode::Digit3 => 0x33,
        KeyCode::Digit4 => 0x34,
        KeyCode::Digit5 => 0x35,
        KeyCode::Digit6 => 0x36,
        KeyCode::Digit7 => 0x37,
        KeyCode::Digit8 => 0x38,
        KeyCode::Digit9 => 0x39,
        _ => return None,
    })
}

struct Shell {
    settings: Settings,
    paths: Paths,
    proxy: EventLoopProxy<AppEvent>,
    shared: Arc<Shared>,
    ui_tx: Sender<UiMsg>,
    ui_rx: Option<Receiver<UiMsg>>,
    window: Option<Arc<Window>>,
    instance: Option<wgpu::Instance>,
    ui_thread: Option<JoinHandle<()>>,
    pads: Gamepads,
    modifiers: ModifiersState,
    pointer: egui::Pos2,
    touch_id: Option<u64>,
    touch_origin: egui::Pos2,
    touch_started: Instant,
    touch_tap: bool,
    touch_pad: TouchTracker,
    touch_overlay_visible: bool,
    cfg_pip: Option<bool>,
    touch_aspect: f32,
    cfg_touch_layout: Option<(u32, u32)>,
    #[cfg(not(target_os = "android"))]
    compact_overlay: bool,
    #[cfg(not(target_os = "android"))]
    compact_restore_fullscreen: bool,
    cfg_gyro: Option<(u32, u32)>,
    cfg_touchpad: Option<u32>,
    mouse_captured: bool,
    mouse_buttons: u8,
    mouse_samples: VecDeque<(Instant, f64, f64)>,
    error: Option<anyhow::Error>,
}

impl Shell {
    fn game_stream(&self) -> Option<StreamHandle> {
        self.shared.stream.lock().clone()
    }

    fn touch_layout_for(&self, aspect: f32) -> TouchLayout {
        TouchLayout::from_preset(
            aspect,
            TouchLayoutPreset::from_u32(self.shared.touch_layout()),
        )
        .scaled(self.shared.touch_scale())
    }

    fn sync_touch_layout(&mut self) {
        let key = (
            self.shared.touch_layout(),
            self.shared.touch_scale().to_bits(),
        );
        if self.cfg_touch_layout == Some(key) {
            return;
        }
        self.cfg_touch_layout = Some(key);
        let was_active = self.touch_pad.active_touches() > 0;
        self.touch_pad
            .set_layout(self.touch_layout_for(self.touch_aspect));
        self.pads.set_touch_state(None);
        if was_active {
            if self.shared.game_input().is_some() {
                self.pads.flush(&self.shared, &self.ui_tx);
            } else if let Some(handle) = self.game_stream() {
                handle.gamepad(0, xcloud::protocol::input::GamepadState::default());
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    fn set_compact_overlay(&mut self, on: bool) {
        if self.compact_overlay == on {
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        self.compact_overlay = on;
        if on {
            self.compact_restore_fullscreen = window.fullscreen().is_some();
            window.set_fullscreen(None);
            window.set_decorations(false);
            window.set_window_level(WindowLevel::AlwaysOnTop);
            window.set_min_inner_size(None::<LogicalSize<f64>>);
            let _ = window.request_inner_size(LogicalSize::new(480.0, 270.0));
            if let Some(monitor) = window
                .current_monitor()
                .or_else(|| window.primary_monitor())
            {
                let scale = monitor.scale_factor();
                let width = (480.0 * scale).round() as u32;
                let height = (270.0 * scale).round() as u32;
                let screen = monitor.size();
                let x = monitor.position().x + (screen.width as i32 - width as i32 - 24).max(16);
                let y = monitor.position().y + (screen.height as i32 - height as i32 - 24).max(16);
                window.set_outer_position(PhysicalPosition::new(x, y));
            }
            tracing::info!("compact always-on-top overlay enabled");
        } else {
            window.set_window_level(WindowLevel::Normal);
            window.set_decorations(true);
            window.set_min_inner_size(Some(LogicalSize::new(720.0, 450.0)));
            let _ = window.request_inner_size(LogicalSize::new(1280.0, 800.0));
            if self.compact_restore_fullscreen {
                window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                self.compact_restore_fullscreen = false;
            }
            tracing::info!("compact always-on-top overlay disabled");
        }
    }

    #[cfg(target_os = "android")]
    fn set_compact_overlay(&mut self, _on: bool) {}

    fn exit_compact_overlay(&mut self) {
        #[cfg(not(target_os = "android"))]
        {
            self.compact_restore_fullscreen = false;
        }
        self.set_compact_overlay(false);
    }

    fn capture_mouse(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        let _ = window
            .set_cursor_grab(CursorGrabMode::Locked)
            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
        window.set_cursor_visible(false);
        self.mouse_captured = true;
        self.mouse_buttons = 0;
        self.mouse_samples.clear();
        self.pads.set_mouse_buttons(0);
    }

    fn release_mouse(&mut self) {
        self.mouse_captured = false;
        self.mouse_buttons = 0;
        self.mouse_samples.clear();
        self.pads.set_mouse_buttons(0);
        self.pads.set_mouse_stick(0.0, 0.0);
        if let Some(window) = &self.window {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
        }
    }

    fn send_mouse(&self, event: MouseEvent) {
        if let Some(handle) = self.game_stream() {
            handle.send(Command::Mouse(vec![event]));
        }
    }

    fn sync_features(&mut self) {
        let pip =
            self.shared.pip_on_leave() && self.shared.is_streaming() && !self.shared.menu_open();
        if self.cfg_pip != Some(pip) {
            self.cfg_pip = Some(pip);
            #[cfg(target_os = "android")]
            crate::android_pip::set_enabled(pip);
        }
        let gyro = (
            self.shared.gyro_mode(),
            self.shared.gyro_sensitivity().to_bits(),
        );
        if self.cfg_gyro != Some(gyro) {
            self.cfg_gyro = Some(gyro);
            self.pads
                .configure_gyro(GyroMode::from_u32(gyro.0), self.shared.gyro_sensitivity());
        }
        let touchpad = self.shared.touchpad_mode();
        if self.cfg_touchpad != Some(touchpad) {
            self.cfg_touchpad = Some(touchpad);
            self.pads
                .configure_touchpad(TouchpadMode::from_u32(touchpad));
        }
    }

    fn touch_active(&self) -> bool {
        self.shared.touch_gamepad() && self.shared.is_streaming() && !self.shared.menu_open()
    }

    fn release_touches(&mut self) {
        let released_id = self.touch_id.take();
        self.touch_tap = false;
        if self.touch_pad.active_touches() > 0 {
            self.touch_pad.clear();
            self.pads.set_touch_state(None);
            if let Some(handle) = self.game_stream() {
                handle.gamepad(0, xcloud::protocol::input::GamepadState::default());
            }
        }
        if let Some(id) = released_id {
            self.ui(UiMsg::Input(UiInput::Touch {
                id,
                pos: self.pointer,
                phase: egui::TouchPhase::Cancel,
            }));
            self.ui(UiMsg::Input(UiInput::PointerButton {
                pos: self.pointer,
                button: egui::PointerButton::Primary,
                pressed: false,
            }));
            self.ui(UiMsg::Input(UiInput::PointerGone));
        }
        if self.touch_overlay_visible {
            self.touch_overlay_visible = false;
            self.ui(UiMsg::TouchOverlay(None));
        }
    }

    fn clear_touch_pad(&mut self) {
        if self.touch_pad.active_touches() > 0 {
            self.touch_pad.clear();
            self.pads.set_touch_state(None);
            if let Some(handle) = self.game_stream() {
                handle.gamepad(0, xcloud::protocol::input::GamepadState::default());
            }
        }
        if self.touch_overlay_visible {
            self.touch_overlay_visible = false;
            self.ui(UiMsg::TouchOverlay(None));
        }
    }

    fn flush_touch_pad(&mut self) {
        let output = self.touch_pad.take_output();
        self.pads.set_touch_state(Some(output.gamepad));
        if let Some(request) = output.menu_request {
            match request {
                MenuRequest::ToggleOverlay => {
                    self.touch_pad.clear();
                    self.pads.set_touch_state(None);
                    if self.shared.game_input().is_some() {
                        self.pads.flush(&self.shared, &self.ui_tx);
                    } else if let Some(handle) = self.game_stream() {
                        handle.gamepad(0, xcloud::protocol::input::GamepadState::default());
                    }
                    self.touch_overlay_visible = false;
                    self.ui(UiMsg::ToggleMenu);
                    self.ui(UiMsg::TouchOverlay(None));
                    return;
                }
                MenuRequest::Nexus => self.pads.pulse_nexus(),
            }
        }
        if self.shared.game_input().is_some() {
            self.pads.flush(&self.shared, &self.ui_tx);
        }
        self.touch_overlay_visible = true;
        self.ui(UiMsg::TouchOverlay(Some(Box::new(
            self.touch_pad.overlay(),
        ))));
    }

    fn update_mouse_stick(&mut self, now: Instant) {
        if !self.mouse_captured || self.shared.mouse_mode() != 1 {
            self.pads.set_mouse_stick(0.0, 0.0);
            return;
        }
        let window = Duration::from_millis(24);
        while let Some((at, _, _)) = self.mouse_samples.front() {
            if now.saturating_duration_since(*at) > window {
                self.mouse_samples.pop_front();
            } else {
                break;
            }
        }
        let mut dx = 0.0;
        let mut dy = 0.0;
        for (_, x, y) in &self.mouse_samples {
            dx += *x;
            dy += *y;
        }
        let gain = (self.shared.mouse_sensitivity() * 2.0 / 24.0) as f64;
        self.pads.set_mouse_stick(
            (dx * gain).clamp(-1.0, 1.0) as f32,
            (-(dy * gain)).clamp(-1.0, 1.0) as f32,
        );
    }

    fn window_attributes(&self, _event_loop: &ActiveEventLoop) -> (WindowAttributes, f32) {
        #[cfg(not(target_os = "android"))]
        let size = LogicalSize::new(1280.0, 800.0);
        #[cfg(not(target_os = "android"))]
        let mut attrs = Window::default_attributes()
            .with_title("Nimbus")
            .with_window_icon(window_icon())
            .with_inner_size(size)
            .with_min_inner_size(LogicalSize::new(720.0, 450.0))
            .with_fullscreen(
                self.settings
                    .start_fullscreen
                    .then_some(Fullscreen::Borderless(None)),
            );
        #[cfg(target_os = "android")]
        let attrs = Window::default_attributes().with_title("Nimbus");
        #[cfg(not(target_os = "android"))]
        let monitor = _event_loop
            .primary_monitor()
            .or_else(|| _event_loop.available_monitors().next());
        #[cfg(target_os = "android")]
        let monitor: Option<winit::monitor::MonitorHandle> = None;
        #[cfg(not(target_os = "android"))]
        let display_hz = monitor
            .as_ref()
            .and_then(|m| m.refresh_rate_millihertz())
            .map(|m| m as f32 / 1000.0)
            .unwrap_or(0.0);
        #[cfg(target_os = "android")]
        let display_hz = {
            let _ = &monitor;
            crate::display_hz()
        };
        #[cfg(not(target_os = "android"))]
        if let Some(m) = monitor {
            let s = size.to_physical::<i32>(m.scale_factor());
            let (mw, mh) = (m.size().width as i32, m.size().height as i32);
            attrs = attrs.with_position(PhysicalPosition::new(
                m.position().x + (mw - s.width).max(0) / 2,
                m.position().y + (mh - s.height).max(0) / 2,
            ));
        }
        #[cfg(target_os = "linux")]
        {
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = attrs.with_name("nimbus", "Nimbus");
        }
        (attrs, display_hz)
    }

    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let (attrs, display_hz) = self.window_attributes(event_loop);
        let window = Arc::new(event_loop.create_window(attrs).context("create window")?);

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
                Box::new(event_loop.owned_display_handle()),
            ));
        let surface = instance
            .create_surface(window.clone())
            .context("create wgpu surface")?;
        self.instance = Some(instance.clone());

        let px = window.inner_size();
        let init = ui::UiInit {
            instance,
            surface,
            width: px.width,
            height: px.height,
            scale: window.scale_factor() as f32,
            display_hz,
            ui_rx: self.ui_rx.take().context("UI already started")?,
            main_tx: MainTx(self.proxy.clone()),
            shared: self.shared.clone(),
            settings: self.settings.clone(),
            paths: self.paths.clone(),
        };
        let proxy = self.proxy.clone();
        self.ui_thread = Some(
            std::thread::Builder::new()
                .name("ui".into())
                .spawn(move || {
                    struct QuitOnExit(EventLoopProxy<AppEvent>);
                    impl Drop for QuitOnExit {
                        fn drop(&mut self) {
                            if self.0.send_event(AppEvent::Main(MainMsg::Quit)).is_err() {
                                tracing::warn!("main event loop already closed");
                            }
                        }
                    }
                    let _quit = QuitOnExit(proxy.clone());
                    let outcome =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ui::run(init)));
                    let message = match outcome {
                        Ok(Ok(())) => return,
                        Ok(Err(e)) => format!("{e:#}"),
                        Err(payload) => diagnostics::panic_payload(&payload),
                    };
                    tracing::error!("UI thread stopped: {message}");
                    if proxy
                        .send_event(AppEvent::Main(MainMsg::Fatal(message)))
                        .is_err()
                    {
                        tracing::warn!("main event loop already closed");
                    }
                })?,
        );
        gamepad::spawn_reader(self.proxy.clone());
        self.window = Some(window);
        Ok(())
    }

    fn recreate_surface(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let (attrs, _display_hz) = self.window_attributes(event_loop);
        let window = Arc::new(event_loop.create_window(attrs).context("create window")?);
        let instance = self.instance.as_ref().context("wgpu instance missing")?;
        let surface = instance
            .create_surface(window.clone())
            .context("create wgpu surface")?;
        let px = window.inner_size();
        self.ui(UiMsg::NewSurface {
            surface,
            width: px.width,
            height: px.height,
            scale: window.scale_factor() as f32,
        });
        self.window = Some(window);
        tracing::info!("Android surface recreated");
        Ok(())
    }

    fn ui(&self, msg: UiMsg) {
        let _ = self.ui_tx.send(msg);
    }

    fn send_resize(&self) {
        if let Some(w) = &self.window {
            let px = w.inner_size();
            self.ui(UiMsg::Resize {
                width: px.width,
                height: px.height,
                scale: w.scale_factor() as f32,
            });
        }
    }

    fn scale(&self) -> f32 {
        self.window
            .as_ref()
            .map_or(1.0, |w| w.scale_factor() as f32)
            .max(0.5)
    }

    fn set_fullscreen(&self, _on: bool) {
        #[cfg(not(target_os = "android"))]
        if let Some(w) = &self.window {
            w.set_fullscreen(_on.then_some(Fullscreen::Borderless(None)));
        }
    }

    fn is_fullscreen(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            true
        }
        #[cfg(not(target_os = "android"))]
        {
            self.window
                .as_ref()
                .is_some_and(|w| w.fullscreen().is_some())
        }
    }

    fn text_input(&self, on: bool) {
        if cfg!(target_os = "linux") && std::env::var_os("SteamDeck").is_some_and(|v| v == "1") {
            let url = if on {
                "steam://open/keyboard?XPosition=0&YPosition=0&Width=0&Height=0&Mode=0"
            } else {
                "steam://close/keyboard"
            };
            if let Ok(mut child) = std::process::Command::new("xdg-open").arg(url).spawn() {
                std::thread::spawn(move || child.wait());
            }
        }
    }

    fn on_key(&mut self, ev: KeyEvent) {
        let at = Instant::now();
        let down = ev.state == ElementState::Pressed;
        let code = match ev.physical_key {
            PhysicalKey::Code(c) => Some(c),
            PhysicalKey::Unidentified(_) => None,
        };
        if down
            && !ev.repeat
            && matches!(
                ev.logical_key,
                Key::Named(winit::keyboard::NamedKey::BrowserBack)
            )
        {
            self.ui(UiMsg::AndroidBack);
            return;
        }
        if self.shared.key_capture() {
            if down
                && !ev.repeat
                && let Some(code) = code
            {
                self.shared.set_key_capture(false);
                if code == KeyCode::Escape {
                    self.ui(UiMsg::KeyCaptureCancelled);
                } else {
                    self.ui(UiMsg::KeyCaptured(format!("{code:?}")));
                }
            }
            return;
        }
        if down && !ev.repeat {
            match code {
                Some(KeyCode::F11) => {
                    self.set_fullscreen(!self.is_fullscreen());
                    return;
                }
                Some(KeyCode::F1) => {
                    self.ui(UiMsg::ToggleStats);
                    return;
                }
                Some(KeyCode::Escape | KeyCode::F10) if self.shared.is_streaming() => {
                    self.release_mouse();
                    self.pads.release_keyboard();
                    self.pads.flush(&self.shared, &self.ui_tx);
                    self.ui(UiMsg::ToggleMenu);
                    return;
                }
                _ => {}
            }
        }
        if self.shared.game_input().is_some() {
            if self.shared.keyboard_mouse() {
                if self.shared.keyboard_native() {
                    if self.mouse_captured
                        && let Some(code) = code
                        && let Some(vkey) = windows_vkey(code)
                        && let Some(handle) = self.game_stream()
                    {
                        handle.send(Command::Keys(vec![StreamKeyEvent {
                            vkey,
                            pressed: down,
                        }]));
                    }
                } else if !ev.repeat
                    && let Some(c) = code
                {
                    self.pads.handle_key(c, down, at, &self.settings.keybinds);
                    self.pads.flush(&self.shared, &self.ui_tx);
                }
                return;
            }
            if !ev.repeat
                && let Some(c) = code
            {
                self.pads.handle_key(c, down, at, &self.settings.keybinds);
                self.pads.flush(&self.shared, &self.ui_tx);
            }
            return;
        }
        if let Some(key) = egui_key(&ev.logical_key) {
            self.ui(UiMsg::Input(UiInput::Key {
                key,
                pressed: down,
                modifiers: egui_modifiers(self.modifiers),
            }));
        }
        if down
            && !self.modifiers.control_key()
            && !self.modifiers.super_key()
            && let Some(text) = ev.text.as_deref().map(printable)
            && !text.is_empty()
        {
            self.ui(UiMsg::Input(UiInput::Text(text)));
        }
    }
}

impl ApplicationHandler<AppEvent> for Shell {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(target_os = "android")]
        crate::android_sensors::set_active(true);
        if self.window.is_some() {
            self.send_resize();
            self.ui(UiMsg::AppResumed);
            return;
        }
        let outcome = if self.ui_thread.is_some() {
            self.recreate_surface(event_loop)
        } else {
            self.start(event_loop)
        };
        if let Err(e) = outcome {
            self.error = Some(e);
            event_loop.exit();
        }
    }

    fn suspended(&mut self, _: &ActiveEventLoop) {
        #[cfg(target_os = "android")]
        crate::android_sensors::set_active(false);
        self.release_mouse();
        self.release_touches();
        self.shared
            .suspend_pending
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let (ack, acknowledged) = std::sync::mpsc::channel();
        self.ui(UiMsg::SurfaceLost { ack });
        if acknowledged
            .recv_timeout(std::time::Duration::from_millis(1500))
            .is_err()
        {
            tracing::warn!("UI thread did not acknowledge surface loss");
        }
        self.window = None;
        tracing::info!("Android surface lost");
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.send_resize(),
            WindowEvent::Focused(focused) => {
                if !focused {
                    #[cfg(target_os = "android")]
                    crate::android_sensors::set_active(false);
                    self.release_mouse();
                    self.release_touches();
                    self.pads.release_keyboard();
                    if self.shared.game_input().is_some() {
                        self.pads.flush(&self.shared, &self.ui_tx);
                    }
                } else {
                    #[cfg(target_os = "android")]
                    crate::android_sensors::set_active(true);
                    self.ui(UiMsg::AppResumed);
                }
                self.ui(UiMsg::Input(UiInput::Focus(focused)));
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => self.on_key(event),
            WindowEvent::CursorMoved { position, .. } => {
                if self.mouse_captured {
                    return;
                }
                let s = self.scale();
                self.pointer = egui::pos2(position.x as f32 / s, position.y as f32 / s);
                self.ui(UiMsg::Input(UiInput::PointerMoved(self.pointer)));
            }
            WindowEvent::CursorLeft { .. } => self.ui(UiMsg::Input(UiInput::PointerGone)),
            WindowEvent::MouseInput { state, button, .. } => {
                if self.shared.keyboard_mouse()
                    && self.shared.game_input().is_some()
                    && !self.shared.menu_open()
                {
                    let pressed = state == ElementState::Pressed;
                    if !self.mouse_captured && pressed && button == MouseButton::Left {
                        self.capture_mouse();
                    }
                    if self.mouse_captured {
                        let bit = match button {
                            MouseButton::Left => 1,
                            MouseButton::Right => 2,
                            MouseButton::Middle => 4,
                            MouseButton::Back => 8,
                            MouseButton::Forward => 16,
                            MouseButton::Other(_) => 0,
                        };
                        if pressed {
                            self.mouse_buttons |= bit;
                        } else {
                            self.mouse_buttons &= !bit;
                        }
                        if self.shared.mouse_mode() == 1 {
                            self.pads.set_mouse_buttons(self.mouse_buttons);
                        } else {
                            self.send_mouse(MouseEvent {
                                x: 0,
                                y: 0,
                                wheel_x: 0,
                                wheel_y: 0,
                                buttons: self.mouse_buttons,
                                relative: 0,
                            });
                        }
                    }
                    return;
                }
                let button = match button {
                    MouseButton::Left => egui::PointerButton::Primary,
                    MouseButton::Right => egui::PointerButton::Secondary,
                    MouseButton::Middle => egui::PointerButton::Middle,
                    _ => return,
                };
                self.ui(UiMsg::Input(UiInput::PointerButton {
                    pos: self.pointer,
                    button,
                    pressed: state == ElementState::Pressed,
                }));
            }
            WindowEvent::Touch(touch) => {
                let s = self.scale();
                let pos = egui::pos2(touch.location.x as f32 / s, touch.location.y as f32 / s);
                let phase = match touch.phase {
                    winit::event::TouchPhase::Started => egui::TouchPhase::Start,
                    winit::event::TouchPhase::Moved => egui::TouchPhase::Move,
                    winit::event::TouchPhase::Ended => egui::TouchPhase::End,
                    winit::event::TouchPhase::Cancelled => egui::TouchPhase::Cancel,
                };
                let pad_phase = match touch.phase {
                    winit::event::TouchPhase::Started => TouchPhase::Started,
                    winit::event::TouchPhase::Moved => TouchPhase::Moved,
                    winit::event::TouchPhase::Ended => TouchPhase::Ended,
                    winit::event::TouchPhase::Cancelled => TouchPhase::Cancelled,
                };
                let (win_w, win_h) = self
                    .window
                    .as_ref()
                    .map(|w| {
                        let size = w.inner_size();
                        (size.width.max(1) as f32, size.height.max(1) as f32)
                    })
                    .unwrap_or((1280.0, 800.0));
                if self.touch_active() {
                    let aspect = win_w / win_h;
                    self.touch_aspect = aspect;
                    if (self.touch_pad.layout().aspect - aspect).abs() > 0.01 {
                        let was_active = self.touch_pad.active_touches() > 0;
                        self.touch_pad.set_layout(self.touch_layout_for(aspect));
                        self.pads.set_touch_state(None);
                        if was_active {
                            if self.shared.game_input().is_some() {
                                self.pads.flush(&self.shared, &self.ui_tx);
                            } else if let Some(handle) = self.game_stream() {
                                handle.gamepad(0, xcloud::protocol::input::GamepadState::default());
                            }
                        }
                    }
                    self.touch_pad.set_deadzone(0.0);
                    let point = Point::from_pixels(
                        touch.location.x as f32,
                        touch.location.y as f32,
                        win_w,
                        win_h,
                    );
                    let consumed = self.touch_pad.touch(touch.id, pad_phase, point);
                    if consumed {
                        self.flush_touch_pad();
                        return;
                    }
                } else {
                    self.clear_touch_pad();
                }
                if self.touch_id.is_some_and(|id| id != touch.id) {
                    return;
                }
                if matches!(touch.phase, winit::event::TouchPhase::Started) {
                    self.touch_id = Some(touch.id);
                    self.touch_origin = pos;
                    self.touch_started = Instant::now();
                    self.touch_tap = true;
                }
                self.ui(UiMsg::Input(UiInput::Touch {
                    id: touch.id,
                    pos,
                    phase,
                }));
                match touch.phase {
                    winit::event::TouchPhase::Started => {
                        self.pointer = pos;
                        self.ui(UiMsg::Input(UiInput::PointerMoved(pos)));
                        self.ui(UiMsg::Input(UiInput::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                        }));
                    }
                    winit::event::TouchPhase::Moved => {
                        if pos.distance(self.touch_origin) > 8.0 {
                            self.touch_tap = false;
                        }
                        self.pointer = pos;
                        self.ui(UiMsg::Input(UiInput::PointerMoved(pos)));
                    }
                    winit::event::TouchPhase::Ended | winit::event::TouchPhase::Cancelled => {
                        self.ui(UiMsg::Input(UiInput::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                        }));
                        self.ui(UiMsg::Input(UiInput::PointerGone));
                        if self.touch_tap
                            && matches!(touch.phase, winit::event::TouchPhase::Ended)
                            && self.touch_started.elapsed() < Duration::from_millis(500)
                            && self.shared.is_streaming()
                            && !self.shared.menu_open()
                        {
                            self.ui(UiMsg::OpenMenu);
                        }
                        self.touch_id = None;
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.mouse_captured {
                    let wheel = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y.round() as i32,
                        MouseScrollDelta::PixelDelta(p) => p.y.signum() as i32,
                    };
                    self.send_mouse(MouseEvent {
                        x: 0,
                        y: 0,
                        wheel_x: 0,
                        wheel_y: wheel,
                        buttons: self.mouse_buttons,
                        relative: 0,
                    });
                    return;
                }
                let (delta, unit) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        (egui::vec2(x, y), egui::MouseWheelUnit::Line)
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        let s = self.scale();
                        (
                            egui::vec2(p.x as f32 / s, p.y as f32 / s),
                            egui::MouseWheelUnit::Point,
                        )
                    }
                };
                self.ui(UiMsg::Input(UiInput::Scroll { delta, unit }));
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if !self.mouse_captured {
            return;
        }
        if let DeviceEvent::MouseMotion { delta } = event {
            if self.shared.mouse_mode() == 0 {
                let scale = self.shared.mouse_sensitivity();
                let x = (delta.0 as f32 * scale).round() as i32;
                let y = (delta.1 as f32 * scale).round() as i32;
                if x != 0 || y != 0 {
                    self.send_mouse(MouseEvent {
                        x,
                        y,
                        wheel_x: 0,
                        wheel_y: 0,
                        buttons: self.mouse_buttons,
                        relative: 0,
                    });
                }
            } else {
                self.mouse_samples
                    .push_back((Instant::now(), delta.0, delta.1));
                while self.mouse_samples.len() > 256 {
                    self.mouse_samples.pop_front();
                }
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Pad(ev) => {
                if self.pads.handle_event(ev, &self.shared) {
                    self.ui(UiMsg::Gamepads(self.pads.names()));
                }
                if self.shared.game_input().is_some() {
                    self.pads.flush(&self.shared, &self.ui_tx);
                }
            }
            AppEvent::Main(msg) => match msg {
                MainMsg::SetFullscreen(on) => self.set_fullscreen(on),
                MainMsg::ToggleFullscreen => self.set_fullscreen(!self.is_fullscreen()),
                MainMsg::TextInput(on) => self.text_input(on),
                MainMsg::ShowCursor(on) => {
                    if let Some(w) = &self.window {
                        w.set_cursor_visible(on);
                    }
                }
                MainMsg::PressNexus => {
                    self.pads.pulse_nexus();
                    if self.shared.game_input().is_some() {
                        self.pads.flush(&self.shared, &self.ui_tx);
                    }
                }
                MainMsg::EnterPip => {
                    #[cfg(target_os = "android")]
                    if self.shared.is_streaming() {
                        crate::android_pip::enter();
                    }
                    #[cfg(not(target_os = "android"))]
                    if self.shared.is_streaming() {
                        let next = !self.compact_overlay;
                        self.set_compact_overlay(next);
                    }
                }
                MainMsg::ExitCompactOverlay => self.exit_compact_overlay(),
                MainMsg::Fatal(message) => {
                    self.error = Some(anyhow::anyhow!(message));
                    event_loop.exit();
                }
                MainMsg::Quit => event_loop.exit(),
            },
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.mouse_captured
            && (!self.shared.keyboard_mouse()
                || self.shared.menu_open()
                || !self.shared.is_streaming())
        {
            self.release_mouse();
        }
        self.sync_features();
        self.sync_touch_layout();
        if self.touch_active() {
            if !self.touch_overlay_visible {
                self.touch_overlay_visible = true;
                self.ui(UiMsg::TouchOverlay(Some(Box::new(
                    self.touch_pad.overlay(),
                ))));
            }
        } else {
            self.clear_touch_pad();
        }
        let (motion_x, motion_y) = self.pads.take_mouse_motion();
        if (motion_x != 0 || motion_y != 0) && self.shared.game_input().is_some() {
            let buttons = if self.pads.touchpad_click() {
                self.mouse_buttons | 1
            } else {
                self.mouse_buttons
            };
            self.send_mouse(MouseEvent {
                x: motion_x,
                y: motion_y,
                wheel_x: 0,
                wheel_y: 0,
                buttons,
                relative: 0,
            });
        }
        let now = Instant::now();
        self.update_mouse_stick(now);
        self.pads.flush(&self.shared, &self.ui_tx);
        let mouse_tick = (self.mouse_captured && self.shared.mouse_mode() == 1)
            .then(|| now + Duration::from_millis(8));
        let next = match (self.pads.next_tick(), mouse_tick) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        event_loop.set_control_flow(match next {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.ui(UiMsg::Quit);
        if let Some(t) = self.ui_thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(not(target_os = "android"))]
fn build_loop() -> Result<EventLoop<AppEvent>> {
    EventLoop::<AppEvent>::with_user_event()
        .build()
        .map_err(|e| anyhow::Error::new(e).context("create event loop"))
}

#[cfg(target_os = "android")]
pub fn android_main(android_app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;

    set_deck_scale();
    let paths = Paths::new();
    let log_path = diagnostics::init_logging(&paths);
    diagnostics::install_panic_hook(&paths);
    let settings = Settings::load(&paths.settings());
    tracing::info!(log = %log_path.display(), "starting Nimbus");
    crate::init_tls(&android_app);
    crate::init_sustained_performance(&android_app);
    crate::init_display(&android_app);

    let event_loop = match EventLoop::<AppEvent>::with_user_event()
        .with_android_app(android_app)
        .build()
    {
        Ok(event_loop) => event_loop,
        Err(e) => {
            let error = anyhow::Error::new(e).context("create event loop");
            diagnostics::report_fatal(&format!("{error:#}"), &paths);
            return;
        }
    };
    if let Err(e) = run(event_loop, paths, settings) {
        tracing::error!("{e:#}");
    }
}

#[cfg(not(target_os = "android"))]
pub fn desktop_main() -> Result<()> {
    set_deck_scale();
    let paths = Paths::new();
    let log_path = diagnostics::init_logging(&paths);
    diagnostics::install_panic_hook(&paths);
    let settings = Settings::load(&paths.settings());
    tracing::info!(log = %log_path.display(), "starting Nimbus");

    let event_loop = match build_loop() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            diagnostics::report_fatal(&format!("{error:#}"), &paths);
            return Err(error);
        }
    };
    run(event_loop, paths, settings)
}

fn run(event_loop: EventLoop<AppEvent>, paths: Paths, settings: Settings) -> Result<()> {
    let (ui_tx, ui_rx) = unbounded::<UiMsg>();
    let mut shell = Shell {
        shared: Arc::new(Shared::new(settings.deadzone)),
        settings,
        paths,
        proxy: event_loop.create_proxy(),
        ui_tx,
        ui_rx: Some(ui_rx),
        window: None,
        instance: None,
        ui_thread: None,
        pads: Gamepads::new(),
        modifiers: ModifiersState::empty(),
        pointer: egui::Pos2::ZERO,
        touch_id: None,
        touch_origin: egui::Pos2::ZERO,
        touch_started: Instant::now(),
        touch_tap: false,
        touch_pad: TouchTracker::default(),
        touch_overlay_visible: false,
        cfg_pip: None,
        touch_aspect: 16.0 / 9.0,
        cfg_touch_layout: None,
        #[cfg(not(target_os = "android"))]
        compact_overlay: false,
        #[cfg(not(target_os = "android"))]
        compact_restore_fullscreen: false,
        cfg_gyro: None,
        cfg_touchpad: None,
        mouse_captured: false,
        mouse_buttons: 0,
        mouse_samples: VecDeque::new(),
        error: None,
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_loop.run_app(&mut shell)
    }));
    if let Err(payload) = outcome {
        shell.error = Some(anyhow::anyhow!(diagnostics::panic_payload(&payload)));
    }
    if let Some(t) = shell.ui_thread.take() {
        if shell.ui_tx.send(UiMsg::Quit).is_err() {
            tracing::warn!("UI channel already closed");
        }
        if t.join().is_err() {
            tracing::error!("UI thread panicked");
        }
    }
    match shell.error.take() {
        Some(e) => {
            diagnostics::report_fatal(&format!("{e:#}"), &shell.paths);
            Err(e)
        }
        None => Ok(()),
    }
}
