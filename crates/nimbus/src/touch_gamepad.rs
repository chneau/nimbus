use serde::{Deserialize, Serialize};
use xcloud::protocol::input::{GamepadState, button, stick, trigger};

pub const DEFAULT_DEADZONE: f32 = 0.08;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn from_pixels(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x: if width > 0.0 { x / width } else { 0.0 },
            y: if height > 0.0 { y / height } else { 0.0 },
        }
    }

    pub fn to_pixels(self, width: f32, height: f32) -> Self {
        Self::new(self.x * width, self.y * height)
    }

    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    pub fn distance(self, other: Self) -> f32 {
        (self - other).length()
    }

    pub fn clamp_length(self, max: f32) -> Self {
        let length = self.length();
        if length > max && length > 0.0 {
            self * (max / length)
        } else {
            self
        }
    }

    pub fn clamp01(self) -> Self {
        Self::new(self.x.clamp(0.0, 1.0), self.y.clamp(0.0, 1.0))
    }
}

impl std::ops::Add for Point {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::AddAssign for Point {
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
    }
}

impl std::ops::Sub for Point {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl std::ops::Mul<f32> for Point {
    type Output = Self;

    fn mul(self, rhs: f32) -> Self::Output {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    pub fn new(a: Point, b: Point) -> Self {
        Self {
            min: Point::new(a.x.min(b.x), a.y.min(b.y)),
            max: Point::new(a.x.max(b.x), a.y.max(b.y)),
        }
    }

    pub fn from_edges(min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Self {
        Self::new(Point::new(min_x, min_y), Point::new(max_x, max_y))
    }

    pub fn from_center(center: Point, width: f32, height: f32) -> Self {
        let half = Point::new(width * 0.5, height * 0.5);
        Self::new(center - half, center + half)
    }

    pub fn center(&self) -> Point {
        (self.min + self.max) * 0.5
    }

    pub fn size(&self) -> Point {
        self.max - self.min
    }

    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }

    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }

    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.min.x
            && point.x <= self.max.x
            && point.y >= self.min.y
            && point.y <= self.max.y
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            min: Point::new(self.min.x.min(other.min.x), self.min.y.min(other.min.y)),
            max: Point::new(self.max.x.max(other.max.x), self.max.y.max(other.max.y)),
        }
    }

    pub fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            min: Point::new(self.min.x + dx, self.min.y + dy),
            max: Point::new(self.max.x + dx, self.max.y + dy),
        }
    }

    pub fn scaled_about_center(self, scale: f32) -> Self {
        let center = self.center();
        let size = self.size() * scale;
        Self::from_center(center, size.x, size.y)
    }

    pub fn mirrored_x(self) -> Self {
        Self::from_edges(1.0 - self.max.x, self.min.y, 1.0 - self.min.x, self.max.y)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DpadLayout {
    pub up: Rect,
    pub down: Rect,
    pub left: Rect,
    pub right: Rect,
}

impl DpadLayout {
    pub fn bounds(&self) -> Rect {
        self.up.union(self.down).union(self.left).union(self.right)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TouchRegion {
    LeftStick,
    RightStick,
    FaceA,
    FaceB,
    FaceX,
    FaceY,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    Lt,
    Lb,
    Rt,
    Rb,
    Menu,
    View,
    Nexus,
    MousePad,
}

impl TouchRegion {
    pub const ALL: [Self; 18] = [
        Self::LeftStick,
        Self::RightStick,
        Self::FaceA,
        Self::FaceB,
        Self::FaceX,
        Self::FaceY,
        Self::DpadUp,
        Self::DpadDown,
        Self::DpadLeft,
        Self::DpadRight,
        Self::Lt,
        Self::Lb,
        Self::Rt,
        Self::Rb,
        Self::Menu,
        Self::View,
        Self::Nexus,
        Self::MousePad,
    ];

    pub fn button_bit(self) -> Option<u16> {
        match self {
            Self::FaceA => Some(button::A),
            Self::FaceB => Some(button::B),
            Self::FaceX => Some(button::X),
            Self::FaceY => Some(button::Y),
            Self::DpadUp => Some(button::DPAD_UP),
            Self::DpadDown => Some(button::DPAD_DOWN),
            Self::DpadLeft => Some(button::DPAD_LEFT),
            Self::DpadRight => Some(button::DPAD_RIGHT),
            Self::Lb => Some(button::LEFT_SHOULDER),
            Self::Rb => Some(button::RIGHT_SHOULDER),
            Self::Menu => Some(button::MENU),
            Self::View => Some(button::VIEW),
            Self::Nexus => Some(button::NEXUS),
            Self::LeftStick | Self::RightStick | Self::Lt | Self::Rt | Self::MousePad => None,
        }
    }

    pub fn is_pointer(self) -> bool {
        matches!(self, Self::LeftStick | Self::RightStick | Self::MousePad)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TouchLayoutPreset {
    #[default]
    Standard,
    Compact,
    LeftHanded,
}

impl TouchLayoutPreset {
    pub const ALL: [Self; 3] = [Self::Standard, Self::Compact, Self::LeftHanded];

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Compact => "Compact",
            Self::LeftHanded => "Left-handed",
        }
    }

    pub fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Compact,
            2 => Self::LeftHanded,
            _ => Self::Standard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchLayout {
    pub aspect: f32,
    pub left_stick: Rect,
    pub right_stick: Rect,
    pub face_a: Rect,
    pub face_b: Rect,
    pub face_x: Rect,
    pub face_y: Rect,
    pub dpad: DpadLayout,
    pub lt: Rect,
    pub lb: Rect,
    pub rt: Rect,
    pub rb: Rect,
    pub menu: Rect,
    pub view: Rect,
    pub nexus: Rect,
    pub mouse_pad: Option<Rect>,
}

impl Default for TouchLayout {
    fn default() -> Self {
        Self::landscape(16.0 / 9.0)
    }
}

impl TouchLayout {
    pub fn landscape(aspect: f32) -> Self {
        let aspect = if aspect.is_finite() && aspect > 0.0 {
            aspect.clamp(1.2, 4.0)
        } else {
            16.0 / 9.0
        };
        let face_center = Point::new(0.84, 0.30);
        let face_size = 0.115;
        let face_span = 0.135;
        let face_rect = |dx: f32, dy: f32| {
            Rect::from_center(
                Point::new(face_center.x + dx / aspect, face_center.y + dy),
                face_size / aspect,
                face_size,
            )
        };
        let dpad_center = Point::new(0.16, 0.30);
        let dpad_size = 0.11;
        let dpad_span = 0.115;
        let dpad_rect = |dx: f32, dy: f32| {
            Rect::from_center(
                Point::new(dpad_center.x + dx / aspect, dpad_center.y + dy),
                dpad_size / aspect,
                dpad_size,
            )
        };
        let stick_side = 0.28;
        let stick_y = 0.72;
        Self {
            aspect,
            left_stick: Rect::from_center(
                Point::new(0.17, stick_y),
                stick_side / aspect,
                stick_side,
            ),
            right_stick: Rect::from_center(
                Point::new(0.83, stick_y),
                stick_side / aspect,
                stick_side,
            ),
            face_a: face_rect(0.0, face_span),
            face_b: face_rect(face_span, 0.0),
            face_x: face_rect(-face_span, 0.0),
            face_y: face_rect(0.0, -face_span),
            dpad: DpadLayout {
                up: dpad_rect(0.0, -dpad_span),
                down: dpad_rect(0.0, dpad_span),
                left: dpad_rect(-dpad_span, 0.0),
                right: dpad_rect(dpad_span, 0.0),
            },
            lt: Rect::from_edges(0.02, 0.04, 0.13, 0.16),
            lb: Rect::from_edges(0.145, 0.04, 0.275, 0.16),
            rt: Rect::from_edges(0.87, 0.04, 0.98, 0.16),
            rb: Rect::from_edges(0.725, 0.04, 0.855, 0.16),
            view: Rect::from_edges(0.395, 0.05, 0.455, 0.15),
            menu: Rect::from_edges(0.47, 0.05, 0.53, 0.15),
            nexus: Rect::from_edges(0.545, 0.05, 0.605, 0.15),
            mouse_pad: None,
        }
    }

    pub fn from_preset(aspect: f32, preset: TouchLayoutPreset) -> Self {
        let layout = Self::landscape(aspect);
        match preset {
            TouchLayoutPreset::Standard => layout,
            TouchLayoutPreset::Compact => layout.scaled(0.8).compact_corners(),
            TouchLayoutPreset::LeftHanded => layout.mirrored(),
        }
    }

    pub fn with_preset(self, preset: TouchLayoutPreset) -> Self {
        let mut layout = Self::from_preset(self.aspect, preset);
        if let Some(mouse_pad) = self.mouse_pad {
            layout.mouse_pad = Some(match preset {
                TouchLayoutPreset::Compact => {
                    mouse_pad.scaled_about_center(0.8).translated(0.0, 0.015)
                }
                _ => mouse_pad,
            });
        }
        layout
    }

    pub fn mirrored(mut self) -> Self {
        self.left_stick = self.left_stick.mirrored_x();
        self.right_stick = self.right_stick.mirrored_x();
        self.face_a = self.face_a.mirrored_x();
        self.face_b = self.face_b.mirrored_x();
        self.face_x = self.face_x.mirrored_x();
        self.face_y = self.face_y.mirrored_x();
        self.dpad = DpadLayout {
            up: self.dpad.up.mirrored_x(),
            down: self.dpad.down.mirrored_x(),
            left: self.dpad.right.mirrored_x(),
            right: self.dpad.left.mirrored_x(),
        };
        self.lt = self.lt.mirrored_x();
        self.lb = self.lb.mirrored_x();
        self.rt = self.rt.mirrored_x();
        self.rb = self.rb.mirrored_x();
        self.menu = self.menu.mirrored_x();
        self.view = self.view.mirrored_x();
        self.nexus = self.nexus.mirrored_x();
        self.mouse_pad = self.mouse_pad.map(Rect::mirrored_x);
        self
    }

    pub fn scaled(mut self, scale: f32) -> Self {
        let scale = if scale.is_finite() {
            scale.clamp(0.7, 1.3)
        } else {
            1.0
        };
        self.left_stick = self.left_stick.scaled_about_center(scale);
        self.right_stick = self.right_stick.scaled_about_center(scale);
        self.face_a = self.face_a.scaled_about_center(scale);
        self.face_b = self.face_b.scaled_about_center(scale);
        self.face_x = self.face_x.scaled_about_center(scale);
        self.face_y = self.face_y.scaled_about_center(scale);
        self.dpad = DpadLayout {
            up: self.dpad.up.scaled_about_center(scale),
            down: self.dpad.down.scaled_about_center(scale),
            left: self.dpad.left.scaled_about_center(scale),
            right: self.dpad.right.scaled_about_center(scale),
        };
        self.lt = self.lt.scaled_about_center(scale);
        self.lb = self.lb.scaled_about_center(scale);
        self.rt = self.rt.scaled_about_center(scale);
        self.rb = self.rb.scaled_about_center(scale);
        self.menu = self.menu.scaled_about_center(scale);
        self.view = self.view.scaled_about_center(scale);
        self.nexus = self.nexus.scaled_about_center(scale);
        self.mouse_pad = self.mouse_pad.map(|rect| rect.scaled_about_center(scale));
        self
    }

    fn compact_corners(mut self) -> Self {
        let shift = |rect: Rect| -> Rect {
            let center = rect.center();
            let dx = if center.x < 0.5 { -0.02 } else { 0.02 };
            let dy = if center.y < 0.5 { -0.015 } else { 0.015 };
            let shifted = rect.translated(dx, dy);
            let width = shifted.width();
            let height = shifted.height();
            let min_x = shifted.min.x.clamp(0.0, (1.0 - width).max(0.0));
            let min_y = shifted.min.y.clamp(0.0, (1.0 - height).max(0.0));
            Rect::from_edges(min_x, min_y, min_x + width, min_y + height)
        };
        self.left_stick = shift(self.left_stick);
        self.right_stick = shift(self.right_stick);
        self.face_a = shift(self.face_a);
        self.face_b = shift(self.face_b);
        self.face_x = shift(self.face_x);
        self.face_y = shift(self.face_y);
        self.dpad = DpadLayout {
            up: shift(self.dpad.up),
            down: shift(self.dpad.down),
            left: shift(self.dpad.left),
            right: shift(self.dpad.right),
        };
        self.lt = shift(self.lt);
        self.lb = shift(self.lb);
        self.rt = shift(self.rt);
        self.rb = shift(self.rb);
        self.menu = shift(self.menu);
        self.view = shift(self.view);
        self.nexus = shift(self.nexus);
        self.mouse_pad = self.mouse_pad.map(shift);
        self
    }

    pub fn with_mouse_pad(mut self) -> Self {
        self.set_mouse_pad(Some(Rect::from_edges(0.38, 0.84, 0.62, 0.975)));
        self
    }

    pub fn with_mouse_pad_rect(mut self, rect: Rect) -> Self {
        self.set_mouse_pad(Some(rect));
        self
    }

    pub fn set_mouse_pad(&mut self, rect: Option<Rect>) {
        self.mouse_pad = rect;
    }

    pub fn region_rect(&self, region: TouchRegion) -> Option<Rect> {
        Some(match region {
            TouchRegion::LeftStick => self.left_stick,
            TouchRegion::RightStick => self.right_stick,
            TouchRegion::FaceA => self.face_a,
            TouchRegion::FaceB => self.face_b,
            TouchRegion::FaceX => self.face_x,
            TouchRegion::FaceY => self.face_y,
            TouchRegion::DpadUp => self.dpad.up,
            TouchRegion::DpadDown => self.dpad.down,
            TouchRegion::DpadLeft => self.dpad.left,
            TouchRegion::DpadRight => self.dpad.right,
            TouchRegion::Lt => self.lt,
            TouchRegion::Lb => self.lb,
            TouchRegion::Rt => self.rt,
            TouchRegion::Rb => self.rb,
            TouchRegion::Menu => self.menu,
            TouchRegion::View => self.view,
            TouchRegion::Nexus => self.nexus,
            TouchRegion::MousePad => self.mouse_pad?,
        })
    }

    pub fn hit_test(&self, point: Point) -> Option<TouchRegion> {
        let buttons = [
            (self.face_a, TouchRegion::FaceA),
            (self.face_b, TouchRegion::FaceB),
            (self.face_x, TouchRegion::FaceX),
            (self.face_y, TouchRegion::FaceY),
            (self.dpad.up, TouchRegion::DpadUp),
            (self.dpad.down, TouchRegion::DpadDown),
            (self.dpad.left, TouchRegion::DpadLeft),
            (self.dpad.right, TouchRegion::DpadRight),
            (self.lt, TouchRegion::Lt),
            (self.lb, TouchRegion::Lb),
            (self.rt, TouchRegion::Rt),
            (self.rb, TouchRegion::Rb),
            (self.menu, TouchRegion::Menu),
            (self.view, TouchRegion::View),
            (self.nexus, TouchRegion::Nexus),
        ];
        for (rect, region) in buttons {
            if rect.contains(point) {
                return Some(region);
            }
        }
        if self.mouse_pad.is_some_and(|rect| rect.contains(point)) {
            return Some(TouchRegion::MousePad);
        }
        if self.stick_contains(self.left_stick, point) {
            return Some(TouchRegion::LeftStick);
        }
        if self.stick_contains(self.right_stick, point) {
            return Some(TouchRegion::RightStick);
        }
        None
    }

    pub fn stick_radius(&self, bounds: Rect) -> f32 {
        (bounds.width() * self.aspect).min(bounds.height()) * 0.5
    }

    pub fn stick_contains(&self, bounds: Rect, point: Point) -> bool {
        let radius = self.stick_radius(bounds);
        if radius <= 0.0 {
            return false;
        }
        let delta = point - bounds.center();
        let dx = delta.x * self.aspect;
        let dy = delta.y;
        dx * dx + dy * dy <= radius * radius
    }

    pub fn stick_value(&self, bounds: Rect, point: Point) -> Point {
        let radius = self.stick_radius(bounds);
        if radius <= 0.0 {
            return Point::default();
        }
        let delta = point - bounds.center();
        Point::new(delta.x * self.aspect / radius, delta.y / radius).clamp_length(1.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuRequest {
    ToggleOverlay,
    Nexus,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TouchOutput {
    pub gamepad: GamepadState,
    pub right_stick_delta: Option<Point>,
    pub mouse_delta: Option<Point>,
    pub menu_request: Option<MenuRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchOverlay {
    pub layout: TouchLayout,
    pub gamepad: GamepadState,
    pub left_stick: Option<Point>,
    pub right_stick: Option<Point>,
    pub mouse_pad: Option<Point>,
}

#[derive(Debug, Clone, Copy)]
struct ActiveTouch {
    id: u64,
    region: Option<TouchRegion>,
    pos: Point,
}

#[derive(Debug)]
pub struct TouchTracker {
    layout: TouchLayout,
    deadzone: f32,
    touches: Vec<ActiveTouch>,
    right_stick_delta: Option<Point>,
    mouse_delta: Option<Point>,
    menu_request: Option<MenuRequest>,
    menu_armed: bool,
}

impl Default for TouchTracker {
    fn default() -> Self {
        Self::new(TouchLayout::default())
    }
}

impl TouchTracker {
    pub fn new(layout: TouchLayout) -> Self {
        Self {
            layout,
            deadzone: DEFAULT_DEADZONE,
            touches: Vec::new(),
            right_stick_delta: None,
            mouse_delta: None,
            menu_request: None,
            menu_armed: true,
        }
    }

    pub fn with_deadzone(mut self, deadzone: f32) -> Self {
        self.set_deadzone(deadzone);
        self
    }

    pub fn deadzone(&self) -> f32 {
        self.deadzone
    }

    pub fn set_deadzone(&mut self, deadzone: f32) {
        self.deadzone = if deadzone.is_finite() {
            deadzone.clamp(0.0, 0.5)
        } else {
            DEFAULT_DEADZONE
        };
    }

    pub fn layout(&self) -> &TouchLayout {
        &self.layout
    }

    pub fn set_layout(&mut self, layout: TouchLayout) {
        self.layout = layout;
        self.clear();
    }

    pub fn clear(&mut self) {
        self.touches.clear();
        self.right_stick_delta = None;
        self.mouse_delta = None;
        self.menu_request = None;
        self.menu_armed = true;
    }

    pub fn is_captured(&self, id: u64) -> bool {
        self.touches.iter().any(|touch| touch.id == id)
    }

    pub fn active_touches(&self) -> usize {
        self.touches.len()
    }

    pub fn region_position(&self, region: TouchRegion) -> Option<Point> {
        self.touches
            .iter()
            .find(|touch| touch.region == Some(region))
            .map(|touch| touch.pos)
    }

    pub fn touch(&mut self, id: u64, phase: TouchPhase, pos: Point) -> bool {
        match phase {
            TouchPhase::Started => self.started(id, pos),
            TouchPhase::Moved => self.moved(id, pos),
            TouchPhase::Ended | TouchPhase::Cancelled => self.ended(id),
        }
    }

    pub fn start(&mut self, id: u64, pos: Point) -> bool {
        self.started(id, pos)
    }

    pub fn moved(&mut self, id: u64, pos: Point) -> bool {
        let Some(index) = self.touches.iter().position(|touch| touch.id == id) else {
            return false;
        };
        let previous = self.touches[index].pos;
        let region = self.touches[index].region;
        self.touches[index].pos = pos;
        let delta = pos - previous;
        match region {
            Some(TouchRegion::RightStick) => accumulate(&mut self.right_stick_delta, delta),
            Some(TouchRegion::MousePad) => accumulate(&mut self.mouse_delta, delta),
            _ => {}
        }
        true
    }

    pub fn end(&mut self, id: u64) -> bool {
        self.ended(id)
    }

    pub fn state(&self) -> GamepadState {
        let mut buttons = 0;
        let mut left_trigger = 0;
        let mut right_trigger = 0;
        for touch in &self.touches {
            let Some(region) = touch.region else {
                continue;
            };
            match region {
                TouchRegion::Lt => left_trigger = trigger(1.0),
                TouchRegion::Rt => right_trigger = trigger(1.0),
                TouchRegion::LeftStick | TouchRegion::RightStick | TouchRegion::MousePad => {}
                region => {
                    if let Some(bit) = region.button_bit() {
                        buttons |= bit;
                    }
                }
            }
        }
        let left = self.stick_axes(TouchRegion::LeftStick);
        let right = self.stick_axes(TouchRegion::RightStick);
        let (left_x, left_y) = stick(left.x, -left.y, self.deadzone);
        let (right_x, right_y) = stick(right.x, -right.y, self.deadzone);
        GamepadState {
            buttons,
            left_x,
            left_y,
            right_x,
            right_y,
            left_trigger,
            right_trigger,
        }
    }

    pub fn take_output(&mut self) -> TouchOutput {
        TouchOutput {
            gamepad: self.state(),
            right_stick_delta: self.right_stick_delta.take(),
            mouse_delta: self.mouse_delta.take(),
            menu_request: self.menu_request.take(),
        }
    }

    pub fn overlay(&self) -> TouchOverlay {
        TouchOverlay {
            layout: self.layout,
            gamepad: self.state(),
            left_stick: self.region_position(TouchRegion::LeftStick),
            right_stick: self.region_position(TouchRegion::RightStick),
            mouse_pad: self.region_position(TouchRegion::MousePad),
        }
    }

    fn started(&mut self, id: u64, pos: Point) -> bool {
        if self.is_captured(id) {
            return self.moved(id, pos);
        }
        let Some(region) = self.layout.hit_test(pos) else {
            return false;
        };
        let pointer_taken = region.is_pointer()
            && self
                .touches
                .iter()
                .any(|touch| touch.region == Some(region));
        let region = (!pointer_taken).then_some(region);
        let nexus_held = self
            .touches
            .iter()
            .any(|touch| touch.region == Some(TouchRegion::Nexus));
        self.touches.push(ActiveTouch { id, region, pos });
        if region == Some(TouchRegion::Nexus) && !nexus_held {
            self.queue_menu(MenuRequest::Nexus);
        }
        if matches!(region, Some(TouchRegion::Menu | TouchRegion::View)) {
            self.refresh_menu_combo();
        }
        true
    }

    fn ended(&mut self, id: u64) -> bool {
        let Some(index) = self.touches.iter().position(|touch| touch.id == id) else {
            return false;
        };
        self.touches.remove(index);
        self.refresh_menu_combo();
        true
    }

    fn refresh_menu_combo(&mut self) {
        let view = self
            .touches
            .iter()
            .any(|touch| touch.region == Some(TouchRegion::View));
        let menu = self
            .touches
            .iter()
            .any(|touch| touch.region == Some(TouchRegion::Menu));
        if view && menu {
            if self.menu_armed {
                self.menu_armed = false;
                self.queue_menu(MenuRequest::ToggleOverlay);
            }
        } else {
            self.menu_armed = true;
        }
    }

    fn queue_menu(&mut self, request: MenuRequest) {
        if self.menu_request.is_none() {
            self.menu_request = Some(request);
        }
    }

    fn stick_axes(&self, region: TouchRegion) -> Point {
        let Some(bounds) = self.layout.region_rect(region) else {
            return Point::default();
        };
        let Some(touch) = self
            .touches
            .iter()
            .find(|touch| touch.region == Some(region))
        else {
            return Point::default();
        };
        self.layout.stick_value(bounds, touch.pos)
    }
}

fn accumulate(target: &mut Option<Point>, delta: Point) {
    if delta.x == 0.0 && delta.y == 0.0 {
        return;
    }
    match target {
        Some(total) => *total += delta,
        None => *target = Some(delta),
    }
}
