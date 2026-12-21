use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xcloud::device_info::Resolution;
use xcloud::stream::CodecPreference;

use crate::touch_gamepad::TouchLayoutPreset;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PresentPref {
    #[default]
    LowLatency,
    VSync,
    Immediate,
}

impl PresentPref {
    pub const ALL: [PresentPref; 3] = [Self::LowLatency, Self::VSync, Self::Immediate];
    pub fn label(self) -> &'static str {
        match self {
            Self::LowLatency => "Low latency",
            Self::VSync => "V-Sync",
            Self::Immediate => "Immediate",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Upscaling {
    #[default]
    Off,
    Fsr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ScalingMode {
    #[default]
    Fit,
    Stretch,
    Crop,
    Integer,
}

impl ScalingMode {
    pub const ALL: [ScalingMode; 4] = [Self::Fit, Self::Stretch, Self::Crop, Self::Integer];
    pub fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit (black bars)",
            Self::Stretch => "Stretch",
            Self::Crop => "Fill (crop edges)",
            Self::Integer => "Integer scale",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HdrMode {
    #[default]
    Off,
    ToneMap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FrameGeneration {
    #[default]
    Off,
    Blend,
    Flow,
}

impl FrameGeneration {
    pub const ALL: [FrameGeneration; 3] = [Self::Off, Self::Blend, Self::Flow];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Blend => "Smooth blend",
            Self::Flow => "Motion flow",
        }
    }
}

impl HdrMode {
    pub const ALL: [HdrMode; 2] = [Self::Off, Self::ToneMap];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off (SDR)",
            Self::ToneMap => "HDR tone-mapped output",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GyroMode {
    #[default]
    Off,
    RightStick,
    Mouse,
}

impl GyroMode {
    pub const ALL: [GyroMode; 3] = [Self::Off, Self::RightStick, Self::Mouse];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::RightStick => "Right stick",
            Self::Mouse => "Mouse",
        }
    }

    pub fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::RightStick,
            2 => Self::Mouse,
            _ => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TouchpadMode {
    #[default]
    Off,
    RightStick,
    Mouse,
}

impl TouchpadMode {
    pub const ALL: [TouchpadMode; 3] = [Self::Off, Self::RightStick, Self::Mouse];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::RightStick => "Right stick",
            Self::Mouse => "Mouse",
        }
    }

    pub fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::RightStick,
            2 => Self::Mouse,
            _ => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum KeyAction {
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    RightStickUp,
    RightStickDown,
    RightStickLeft,
    RightStickRight,
    A,
    B,
    X,
    Y,
    LeftBumper,
    RightBumper,
    LeftTrigger,
    RightTrigger,
    Menu,
    View,
    Nexus,
    LeftStick,
    RightStick,
}

impl KeyAction {
    pub const ALL: [KeyAction; 25] = [
        Self::MoveUp,
        Self::MoveDown,
        Self::MoveLeft,
        Self::MoveRight,
        Self::DpadUp,
        Self::DpadDown,
        Self::DpadLeft,
        Self::DpadRight,
        Self::RightStickUp,
        Self::RightStickDown,
        Self::RightStickLeft,
        Self::RightStickRight,
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::LeftBumper,
        Self::RightBumper,
        Self::LeftTrigger,
        Self::RightTrigger,
        Self::Menu,
        Self::View,
        Self::Nexus,
        Self::LeftStick,
        Self::RightStick,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::MoveUp => "Left stick up",
            Self::MoveDown => "Left stick down",
            Self::MoveLeft => "Left stick left",
            Self::MoveRight => "Left stick right",
            Self::DpadUp => "D-pad up",
            Self::DpadDown => "D-pad down",
            Self::DpadLeft => "D-pad left",
            Self::DpadRight => "D-pad right",
            Self::RightStickUp => "Right stick up",
            Self::RightStickDown => "Right stick down",
            Self::RightStickLeft => "Right stick left",
            Self::RightStickRight => "Right stick right",
            Self::A => "A",
            Self::B => "B",
            Self::X => "X",
            Self::Y => "Y",
            Self::LeftBumper => "Left bumper",
            Self::RightBumper => "Right bumper",
            Self::LeftTrigger => "Left trigger",
            Self::RightTrigger => "Right trigger",
            Self::Menu => "Menu",
            Self::View => "View",
            Self::Nexus => "Xbox",
            Self::LeftStick => "Left stick click",
            Self::RightStick => "Right stick click",
        }
    }

    pub fn default_keys(self) -> &'static [&'static str] {
        match self {
            Self::MoveUp => &["KeyW"],
            Self::MoveDown => &["KeyS"],
            Self::MoveLeft => &["KeyA"],
            Self::MoveRight => &["KeyD"],
            Self::DpadUp => &["ArrowUp", "Digit1"],
            Self::DpadDown => &["ArrowDown", "Digit2"],
            Self::DpadLeft => &["ArrowLeft", "Digit3"],
            Self::DpadRight => &["ArrowRight", "Digit4"],
            Self::RightStickUp => &["KeyU"],
            Self::RightStickDown => &["KeyJ"],
            Self::RightStickLeft => &["KeyH"],
            Self::RightStickRight => &["KeyK"],
            Self::A => &["Space", "KeyE"],
            Self::B => &["KeyC", "Backspace"],
            Self::X => &["KeyR"],
            Self::Y => &["KeyV"],
            Self::LeftBumper => &["KeyQ"],
            Self::RightBumper => &["KeyF"],
            Self::LeftTrigger => &[],
            Self::RightTrigger => &[],
            Self::Menu => &["Enter"],
            Self::View => &["Tab"],
            Self::Nexus => &["Backquote"],
            Self::LeftStick => &["KeyX"],
            Self::RightStick => &["KeyZ"],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Keybinds(BTreeMap<KeyAction, Vec<String>>);

impl Default for Keybinds {
    fn default() -> Self {
        Self(
            KeyAction::ALL
                .iter()
                .map(|action| {
                    (
                        *action,
                        action
                            .default_keys()
                            .iter()
                            .map(|key| (*key).to_owned())
                            .collect(),
                    )
                })
                .collect(),
        )
    }
}

impl Keybinds {
    pub fn keys(&self, action: KeyAction) -> &[String] {
        self.0.get(&action).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn key(&self, action: KeyAction) -> &str {
        self.keys(action)
            .first()
            .map(String::as_str)
            .unwrap_or("Unbound")
    }

    pub fn set(&mut self, action: KeyAction, key: String) {
        self.0.insert(action, vec![key]);
    }

    pub fn action_for(&self, key: &str) -> Option<KeyAction> {
        KeyAction::ALL
            .iter()
            .find(|action| self.keys(**action).iter().any(|bound| bound == key))
            .copied()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MouseMode {
    Native,
    #[default]
    RightStick,
}

impl MouseMode {
    pub const ALL: [Self; 2] = [Self::RightStick, Self::Native];
    pub fn label(self) -> &'static str {
        match self {
            Self::RightStick => "Right stick (gamepad)",
            Self::Native => "Native mouse",
        }
    }
}

pub const UI_SCALES: [f32; 9] = [0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.1, 1.25];

fn default_ui_scale() -> f32 {
    1.0
}

fn default_touch_scale() -> f32 {
    1.0
}

fn default_touch_opacity() -> f32 {
    1.0
}

impl Upscaling {
    pub const ALL: [Upscaling; 2] = [Self::Off, Self::Fsr];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Fsr => "FSR (when stream < display)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Preset {
    LowLatency,
    #[default]
    Balanced,
    Smooth,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::LowLatency, Preset::Balanced, Preset::Smooth];
    pub fn label(self) -> &'static str {
        match self {
            Preset::LowLatency => "Low latency",
            Preset::Balanced => "Balanced",
            Preset::Smooth => "Smooth",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub resolution: Resolution,
    pub codec: CodecPreference,
    pub max_bitrate_mbps: u32,
    pub present: PresentPref,
    pub sharpness: f32,
    pub contrast: f32,
    pub vibrance: f32,
    pub upscaling: Upscaling,
    pub scaling: ScalingMode,
    pub hdr: HdrMode,
    pub frame_generation: FrameGeneration,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    pub reduce_motion: bool,
    pub show_stats: bool,
    pub fullscreen_on_stream: bool,
    pub start_fullscreen: bool,
    pub deadzone: f32,
    pub audio_buffer_ms: u32,
    pub audio_offset_ms: u32,
    pub rumble: bool,
    pub touch_gamepad: bool,
    pub touch_layout: TouchLayoutPreset,
    #[serde(default = "default_touch_scale")]
    pub touch_scale: f32,
    #[serde(default = "default_touch_opacity")]
    pub touch_opacity: f32,
    #[serde(default)]
    pub pip_on_leave: bool,
    pub gyro: GyroMode,
    pub gyro_sensitivity: f32,
    pub touchpad: TouchpadMode,
    pub adaptive_resolution: bool,
    pub voice_chat: bool,
    pub keyboard_mouse: bool,
    pub keyboard_native: bool,
    #[serde(default)]
    pub keybinds: Keybinds,
    pub mouse_mode: MouseMode,
    pub mouse_sensitivity: f32,
    pub playout_ms: u32,
    pub preset: Preset,
    pub present_fps: u32,
    pub zero_copy: bool,
    pub software_decode: bool,
    pub locale: String,
    pub xcloud_region: Option<String>,
    pub check_updates_on_start: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            resolution: if cfg!(target_os = "android") {
                Resolution::P720
            } else {
                Resolution::P1080Hq
            },
            codec: CodecPreference::Main,
            max_bitrate_mbps: 0,
            present: PresentPref::LowLatency,
            sharpness: if cfg!(target_os = "android") {
                0.0
            } else {
                0.35
            },
            contrast: 1.0,
            vibrance: 1.0,
            upscaling: Upscaling::Off,
            scaling: ScalingMode::Fit,
            hdr: HdrMode::Off,
            frame_generation: FrameGeneration::Off,
            ui_scale: 1.0,
            reduce_motion: false,
            show_stats: false,
            fullscreen_on_stream: true,
            start_fullscreen: false,
            deadzone: 0.08,
            audio_buffer_ms: if cfg!(target_os = "android") { 60 } else { 40 },
            audio_offset_ms: 0,
            rumble: true,
            touch_gamepad: cfg!(target_os = "android"),
            touch_layout: TouchLayoutPreset::Standard,
            touch_scale: 1.0,
            touch_opacity: 1.0,
            pip_on_leave: cfg!(target_os = "android"),
            gyro: GyroMode::Off,
            gyro_sensitivity: 1.0,
            touchpad: TouchpadMode::Off,
            adaptive_resolution: false,
            voice_chat: false,
            keyboard_mouse: false,
            keyboard_native: false,
            keybinds: Keybinds::default(),
            mouse_mode: MouseMode::RightStick,
            mouse_sensitivity: 1.0,
            playout_ms: if cfg!(target_os = "android") { 0 } else { 50 },
            preset: if cfg!(target_os = "android") {
                Preset::LowLatency
            } else {
                Preset::Balanced
            },
            present_fps: 0,
            zero_copy: cfg!(target_os = "macos"),
            software_decode: false,
            locale: "en-US".into(),
            xcloud_region: None,
            check_updates_on_start: false,
        }
    }
}

impl Settings {
    pub fn apply_preset(&mut self, preset: Preset) {
        self.preset = preset;
        match preset {
            Preset::LowLatency => {
                self.playout_ms = 0;
                self.present = PresentPref::LowLatency;
                self.sharpness = 0.0;
            }
            Preset::Balanced => {
                self.playout_ms = 50;
                self.present = PresentPref::LowLatency;
                self.sharpness = 0.35;
            }
            Preset::Smooth => {
                self.playout_ms = 80;
                self.present = PresentPref::VSync;
                self.sharpness = 0.45;
            }
        }
    }

    pub fn load(path: &Path) -> Self {
        let Some(data) = std::fs::read(path).ok() else {
            return Self::default();
        };
        match serde_json::from_slice::<Self>(&data) {
            Ok(settings) => settings.normalized(),
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "settings are invalid; keeping a backup and using defaults"
                );
                let backup = path.with_extension("json.invalid");
                if let Err(error) = std::fs::rename(path, &backup) {
                    tracing::warn!(
                        path = %backup.display(),
                        %error,
                        "could not back up invalid settings"
                    );
                }
                Self::default()
            }
        }
    }

    fn normalized(mut self) -> Self {
        self.playout_ms = self.playout_ms.min(150);
        self.max_bitrate_mbps = self.max_bitrate_mbps.min(200_000);
        self.audio_buffer_ms = self.audio_buffer_ms.clamp(10, 200);
        self.audio_offset_ms = self.audio_offset_ms.min(200);
        self.mouse_sensitivity = self.mouse_sensitivity.clamp(0.1, 5.0);
        self.gyro_sensitivity = self.gyro_sensitivity.clamp(0.1, 5.0);
        self.deadzone = self.deadzone.clamp(0.0, 0.5);
        self.sharpness = self.sharpness.clamp(0.0, 1.0);
        self.contrast = self.contrast.clamp(0.5, 1.5);
        self.vibrance = self.vibrance.clamp(0.0, 2.0);
        if !self.touch_scale.is_finite() {
            self.touch_scale = 1.0;
        }
        self.touch_scale = self.touch_scale.clamp(0.7, 1.3);
        if !self.touch_opacity.is_finite() {
            self.touch_opacity = 1.0;
        }
        self.touch_opacity = self.touch_opacity.clamp(0.2, 1.0);
        if !UI_SCALES.iter().any(|s| (s - self.ui_scale).abs() < 0.001) {
            self.ui_scale = 1.0;
        }
        if !matches!(self.present_fps, 0 | 24 | 30 | 40 | 60) {
            self.present_fps = 0;
        }
        if self.locale.is_empty() {
            self.locale = "en-US".into();
        }
        self
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        let result = (|| {
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
}

#[cfg(target_os = "android")]
fn android_root() -> Option<PathBuf> {
    let command = std::fs::read("/proc/self/cmdline").ok()?;
    let name = command.split(|byte| *byte == 0).next()?;
    let name = std::str::from_utf8(name).ok()?.split(':').next()?;
    (!name.is_empty()).then(|| PathBuf::from("/data/user/0").join(name))
}

impl Default for Paths {
    fn default() -> Self {
        Self::new()
    }
}

impl Paths {
    pub fn new() -> Self {
        if let Ok(dir) = std::env::var("NIMBUS_HOME") {
            let base = PathBuf::from(dir);
            return Self {
                config_dir: base.join("config"),
                cache_dir: base.join("cache"),
            };
        }
        #[cfg(target_os = "android")]
        if let Some(root) = android_root() {
            return Self {
                config_dir: root.join("files"),
                cache_dir: root.join("cache"),
            };
        }
        let dirs = directories::ProjectDirs::from("dev", "nimbus", "Nimbus");
        match dirs {
            Some(d) => Self {
                config_dir: d.config_dir().to_owned(),
                cache_dir: d.cache_dir().to_owned(),
            },
            None => Self {
                config_dir: PathBuf::from(".nimbus/config"),
                cache_dir: PathBuf::from(".nimbus/cache"),
            },
        }
    }

    pub fn settings(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn account(&self) -> PathBuf {
        self.config_dir.join("account.json")
    }

    pub fn logs(&self) -> PathBuf {
        self.config_dir.join("logs")
    }

    pub fn diagnostics(&self) -> PathBuf {
        self.config_dir.join("diagnostics")
    }

    pub fn profiles(&self) -> PathBuf {
        self.config_dir.join("profiles.json")
    }

    pub fn accounts_dir(&self) -> PathBuf {
        self.config_dir.join("accounts")
    }

    pub fn accounts_index(&self) -> PathBuf {
        self.accounts_dir().join("index.json")
    }

    pub fn account_dir(&self, id: &str) -> PathBuf {
        self.accounts_dir().join(id)
    }

    pub fn account_token(&self, id: &str) -> PathBuf {
        self.account_dir(id).join("account.json")
    }

    pub fn account_settings(&self, id: &str) -> PathBuf {
        self.account_dir(id).join("settings.json")
    }

    pub fn account_profiles(&self, id: &str) -> PathBuf {
        self.account_dir(id).join("profiles.json")
    }

    pub fn legacy_account(&self) -> PathBuf {
        self.account()
    }

    pub fn default_profiles(&self) -> PathBuf {
        self.profiles()
    }
}
