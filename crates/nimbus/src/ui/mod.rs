pub mod app;
pub mod images;
pub mod style;
pub mod views;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded, select};
use egui::{Event, FocusDirection, Key, Modifiers, MouseWheelSource, TouchPhase};

use self::app::{App, Screen};
use crate::pipeline::DecodedPicture;
use crate::render::Renderer;
use crate::settings::{FrameGeneration, Paths, Settings};
use crate::shared::{MainMsg, MainTx, NavAction, Shared, UiInput, UiMsg};

const MENU_REPAINT: Duration = Duration::from_millis(500);
const VIDEO_RTP_HZ: f32 = 90_000.0;
const GENERATED_LEAD: Duration = Duration::from_micros(700);
const FLOW_MAX_EXTRAPOLATION: Duration = Duration::from_millis(120);

fn display_interval(display_hz: f32) -> Option<Duration> {
    if display_hz.is_finite() && (20.0..=360.0).contains(&display_hz) {
        Some(Duration::from_secs_f32(1.0 / display_hz))
    } else {
        None
    }
}

struct FrameFlowPacer {
    next_tick: Option<Instant>,
    pending: Option<DecodedPicture>,
    last_rtp: Option<u32>,
    last_decoded: Option<Instant>,
    intervals: VecDeque<Duration>,
    interval: Option<Duration>,
    last_source: Option<Instant>,
}

impl FrameFlowPacer {
    fn new() -> Self {
        Self {
            next_tick: None,
            pending: None,
            last_rtp: None,
            last_decoded: None,
            intervals: VecDeque::new(),
            interval: None,
            last_source: None,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn observe(&mut self, pic: &DecodedPicture) {
        let rtp_interval = self.last_rtp.and_then(|last_rtp| {
            let delta = pic.rtp_timestamp.wrapping_sub(last_rtp) as i32;
            if delta <= 0 {
                return None;
            }
            let interval = Duration::from_secs_f64(delta as f64 / VIDEO_RTP_HZ as f64);
            (Duration::from_millis(2)..=Duration::from_millis(100))
                .contains(&interval)
                .then_some(interval)
        });
        let measured = rtp_interval.or_else(|| {
            self.last_decoded.and_then(|last_decoded| {
                let elapsed = pic.decoded.saturating_duration_since(last_decoded);
                (Duration::from_millis(2)..=Duration::from_millis(100))
                    .contains(&elapsed)
                    .then_some(elapsed)
            })
        });
        if let Some(interval) = measured {
            self.intervals.push_back(interval);
            while self.intervals.len() > 5 {
                self.intervals.pop_front();
            }
            let mut sorted: Vec<Duration> = self.intervals.iter().copied().collect();
            sorted.sort_unstable();
            self.interval = Some(sorted[(sorted.len() - 1) / 2]);
        }
        self.last_rtp = Some(pic.rtp_timestamp);
        self.last_decoded = Some(pic.decoded);
    }

    fn source_interval(&self, stream_fps: f32) -> Option<Duration> {
        self.interval.or_else(|| {
            (stream_fps.is_finite() && (10.0..=240.0).contains(&stream_fps))
                .then(|| Duration::from_secs_f32(1.0 / stream_fps))
        })
    }

    fn should_pace(&self, display_hz: f32, stream_fps: f32) -> bool {
        let Some(display) = display_interval(display_hz) else {
            return false;
        };
        let Some(source) = self.source_interval(stream_fps) else {
            return false;
        };
        display.as_secs_f64() < source.as_secs_f64() * 0.95
    }

    fn alpha(&self, now: Instant, interval: Duration) -> f32 {
        let Some(last) = self.last_source else {
            return 0.5;
        };
        let elapsed = now.saturating_duration_since(last).as_secs_f64();
        (elapsed / interval.as_secs_f64()).clamp(0.0, 1.0) as f32
    }

    fn advance(tick: Instant, step: Duration, now: Instant) -> Instant {
        let mut next = tick + step;
        if next <= now {
            let behind = now.duration_since(next);
            let steps = behind.as_nanos() / step.as_nanos() + 1;
            next += step * u32::try_from(steps).unwrap_or(u32::MAX);
        }
        next
    }
}

fn upload_and_present(
    renderer: &mut Renderer,
    app: &mut App,
    pic: &DecodedPicture,
    sharpness: f32,
) -> Option<Instant> {
    renderer.upload(&pic.frame, sharpness);
    let info = renderer.render_video_only(true)?;
    app.on_presented(
        pic,
        info.surface_wait_ms,
        info.submitted_at,
        info.presented_at,
    );
    Some(info.presented_at)
}

fn interpolation_delay(
    stream_fps: f32,
    pic: &DecodedPicture,
    last: Option<(u32, Instant)>,
) -> Option<Duration> {
    let (last_timestamp, last_decoded) = last?;
    let rtp_delta = pic.rtp_timestamp.wrapping_sub(last_timestamp) as i32;
    if rtp_delta > 0 {
        let interval = rtp_delta as f32 / VIDEO_RTP_HZ;
        if (0.002..=0.1).contains(&interval) {
            return Some(Duration::from_secs_f32(interval * 0.5));
        }
    }
    let elapsed = pic.decoded.saturating_duration_since(last_decoded);
    if elapsed >= Duration::from_millis(2) && elapsed <= Duration::from_millis(100) {
        return Some(elapsed / 2);
    }
    if elapsed <= Duration::from_millis(250)
        && stream_fps.is_finite()
        && (10.0..=240.0).contains(&stream_fps)
    {
        return Some(Duration::from_secs_f32(0.5 / stream_fps));
    }
    None
}

fn schedule_blend(
    enabled: bool,
    renderer: &Renderer,
    stream_fps: f32,
    pic: &DecodedPicture,
    last: &mut Option<(u32, Instant)>,
    presented_at: Instant,
) -> Option<Instant> {
    let delay = interpolation_delay(stream_fps, pic, *last);
    *last = Some((pic.rtp_timestamp, pic.decoded));
    if !enabled || !renderer.can_generate() {
        return None;
    }
    Some(presented_at + delay?)
}

pub struct UiInit {
    pub instance: wgpu::Instance,
    pub surface: wgpu::Surface<'static>,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub display_hz: f32,
    pub ui_rx: Receiver<UiMsg>,
    pub main_tx: MainTx,
    pub shared: Arc<Shared>,
    pub settings: Settings,
    pub paths: Paths,
}

fn convert(input: UiInput, modifiers: &mut Modifiers, ui_scale: f32) -> Option<Event> {
    let ui_scale = ui_scale.max(0.1);
    Some(match input {
        UiInput::PointerMoved(p) => Event::PointerMoved(p / ui_scale),
        UiInput::PointerButton {
            pos,
            button,
            pressed,
        } => Event::PointerButton {
            pos: pos / ui_scale,
            button,
            pressed,
            modifiers: *modifiers,
        },
        UiInput::PointerGone => Event::PointerGone,
        UiInput::Touch { id, pos, phase } => Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(id),
            phase,
            pos: pos / ui_scale,
            force: None,
        },
        UiInput::Scroll { delta, unit } => Event::MouseWheel {
            unit,
            delta: if matches!(unit, egui::MouseWheelUnit::Point) {
                delta / ui_scale
            } else {
                delta
            },
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: *modifiers,
        },
        UiInput::Key {
            key,
            pressed,
            modifiers: m,
        } => {
            *modifiers = m;
            Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: m,
            }
        }
        UiInput::Text(t) => Event::Text(t),
        UiInput::Focus(f) => Event::WindowFocused(f),
    })
}

fn key_tap(events: &mut Vec<Event>, key: Key) {
    for pressed in [true, false] {
        events.push(Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    }
}

fn apply_nav(app: &mut App, nav: NavAction, events: &mut Vec<Event>) {
    let dir = match nav {
        NavAction::Up => Some(FocusDirection::Up),
        NavAction::Down => Some(FocusDirection::Down),
        NavAction::Left => Some(FocusDirection::Left),
        NavAction::Right => Some(FocusDirection::Right),
        _ => None,
    };
    if let Some(dir) = dir {
        app.pending_focus_moves.push(dir);
        app.focus_follow_frames = 2;
        return;
    }
    match nav {
        NavAction::Activate => key_tap(events, Key::Enter),
        NavAction::Back => key_tap(events, Key::Escape),
        _ => {}
    }
}

fn timeout_hint(next: &mut Option<Instant>, at: Instant) {
    if next.is_none_or(|n| n > at) {
        *next = Some(at);
    }
}

pub fn run(init: UiInit) -> anyhow::Result<()> {
    let mut renderer = Renderer::new(
        &init.instance,
        init.surface,
        init.width,
        init.height,
        init.settings.present,
        init.settings.zero_copy,
    )?;
    let mut surface_lost = false;
    let (frame_tx, frame_rx) = bounded::<()>(1);
    let (wake_tx, wake_rx) = bounded::<()>(1);

    let ctx = egui::Context::default();
    style::apply(&ctx);
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.set_zoom_factor(init.settings.ui_scale);
    style::set_reduce_motion(&ctx, init.settings.reduce_motion);

    let display_hz = init.display_hz;
    let initial_ui_scale = init.settings.ui_scale;
    let initial_reduce_motion = init.settings.reduce_motion;
    let mut app = App::new(
        init.paths,
        init.settings,
        init.shared.clone(),
        init.main_tx.clone(),
        frame_tx,
        wake_tx,
    );
    app.renderer_info = format!(
        "{} · {:?} · display {:.0} Hz",
        renderer.adapter_name,
        renderer.present_mode(),
        display_hz
    );

    let ui_rx = init.ui_rx;
    let mut scale = init.scale.max(0.5);
    let mut ui_scale = initial_ui_scale;
    let mut reduce_motion = initial_reduce_motion;
    let start = Instant::now();
    let mut events: Vec<Event> = Vec::new();
    let mut deferred: Vec<Event> = Vec::new();
    let mut modifiers = Modifiers::default();
    let mut navs: Vec<NavAction> = Vec::new();
    let mut next_repaint: Option<Instant> = Some(Instant::now());
    let mut pending_pic: Option<DecodedPicture> = None;
    let mut flow_pacer = FrameFlowPacer::new();
    let mut text_input_active = false;
    let mut present_pref = app.settings.present;
    let mut blend_at: Option<Instant> = None;
    let mut last_decoded: Option<(u32, Instant)> = None;
    let mut last_stall_paint = Instant::now();
    let mut last_loop = Instant::now();
    let mut last_slow_log = Instant::now();
    let mut stall_logged = false;
    let mut screenshot: Option<(std::path::PathBuf, Instant)> =
        std::env::var("NIMBUS_SCREENSHOT").ok().map(|v| {
            let mut it = v.splitn(2, ',');
            let path = std::path::PathBuf::from(it.next().unwrap_or("nimbus.png"));
            let secs: f32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(3.0);
            (path, Instant::now() + Duration::from_secs_f32(secs))
        });

    'outer: loop {
        let now = Instant::now();
        let loop_gap_ms = now.duration_since(last_loop).as_secs_f32() * 1000.0;
        last_loop = now;
        let menu_open = app.stream.as_ref().is_some_and(|s| s.menu_open);
        let mut timeout = next_repaint
            .map(|t| t.saturating_duration_since(now))
            .unwrap_or(Duration::from_secs(3600));
        if app.stream.is_some() {
            timeout = timeout.min(if menu_open {
                MENU_REPAINT
            } else {
                Duration::from_millis(20)
            });
        } else if matches!(app.screen, Screen::Connecting(_)) {
            timeout = timeout.min(Duration::from_millis(50));
        }

        let mut woke = false;
        let mut msgs = Vec::new();
        select! {
            recv(ui_rx) -> m => match m {
                Ok(m) => msgs.push(m),
                Err(_) => break 'outer,
            },
            recv(frame_rx) -> _ => woke = true,
            recv(wake_rx) -> _ => woke = true,
            default(timeout) => {},
        }
        msgs.extend(ui_rx.try_iter());
        let had_msgs = !msgs.is_empty();
        events.append(&mut deferred);
        let mut press_seen = false;

        for m in msgs {
            match m {
                UiMsg::Input(i) => {
                    if let Some(e) = convert(i, &mut modifiers, ui_scale) {
                        let press = matches!(e, Event::PointerButton { pressed: true, .. });
                        if press {
                            press_seen = true;
                        }
                        if press_seen && !press && matches!(e, Event::PointerMoved(_)) {
                            deferred.push(e);
                        } else {
                            events.push(e);
                        }
                    }
                }
                UiMsg::OpenMenu => {
                    app.open_menu_gesture();
                    woke = true;
                }
                UiMsg::AndroidBack => {
                    app.on_android_back();
                    woke = true;
                }
                UiMsg::SurfaceLost { ack } => {
                    surface_lost = true;
                    pending_pic = None;
                    let _ = ack.send(());
                    woke = true;
                }
                UiMsg::NewSurface {
                    surface,
                    width,
                    height,
                    scale: s,
                } => {
                    renderer.replace_surface(surface, width, height);
                    scale = s.max(0.5);
                    surface_lost = false;
                    app.shared
                        .suspend_pending
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    woke = true;
                }
                UiMsg::Resize {
                    width,
                    height,
                    scale: s,
                } => {
                    renderer.resize(width, height);
                    scale = s.max(0.5);
                    woke = true;
                }
                UiMsg::Nav(n) => {
                    navs.push(n);
                    woke = true;
                }
                UiMsg::Scroll { dx, dy } => {
                    app.ui_scroll += egui::vec2(dx, dy);
                    woke = true;
                }
                UiMsg::ToggleMenu => {
                    if app.is_streaming() {
                        app.toggle_menu();
                    }
                    woke = true;
                }
                UiMsg::ToggleStats => {
                    app.settings.show_stats = !app.settings.show_stats;
                    woke = true;
                }
                UiMsg::AppResumed => {
                    app.on_resume();
                    woke = true;
                }
                UiMsg::Gamepads(g) => {
                    app.gamepads = g;
                    woke = true;
                }
                UiMsg::TouchOverlay(overlay) => {
                    app.touch_overlay = overlay.map(|overlay| *overlay);
                    woke = true;
                }
                UiMsg::KeyCaptured(name) => {
                    app.apply_key_capture(name);
                    woke = true;
                }
                UiMsg::KeyCaptureCancelled => {
                    app.cancel_key_capture();
                    woke = true;
                }
                UiMsg::Quit => break 'outer,
            }
        }

        if app.tab != crate::ui::app::Tab::Keys && app.key_capture.is_some() {
            app.cancel_key_capture();
        }
        let update_start = Instant::now();
        app.update(&ctx);
        let update_ms = update_start.elapsed().as_secs_f32() * 1000.0;
        if app.quit {
            break;
        }
        if let Some((path, at)) = &screenshot {
            if Instant::now() >= *at {
                if !surface_lost {
                    renderer.request_screenshot(path.clone());
                }
                screenshot = None;
                woke = true;
            } else {
                timeout_hint(&mut next_repaint, *at);
            }
        }
        let suspend_pending = app
            .shared
            .suspend_pending
            .load(std::sync::atomic::Ordering::Relaxed);
        if !surface_lost && !suspend_pending && app.settings.present != present_pref {
            present_pref = app.settings.present;
            renderer.set_present(present_pref);
            app.renderer_info = format!(
                "{} · {:?} · display {:.0} Hz",
                renderer.adapter_name,
                renderer.present_mode(),
                display_hz
            );
        }

        let paused_for_menu = app.stream.as_ref().is_some_and(|s| s.menu_open);
        let streaming = app.is_streaming();
        let frame_gen = app.settings.frame_generation;
        let generated_enabled = frame_gen != FrameGeneration::Off;
        let flow_enabled = frame_gen == FrameGeneration::Flow
            && app.settings.upscaling != crate::settings::Upscaling::Fsr;
        if let Some(at) = blend_at
            && (!streaming || paused_for_menu || !generated_enabled)
        {
            if next_repaint == Some(at) {
                next_repaint = None;
            }
            blend_at = None;
        }
        if let Some(at) = blend_at
            && Instant::now() >= at
            && !renderer.can_generate()
        {
            if next_repaint == Some(at) {
                next_repaint = None;
            }
            blend_at = None;
        }
        let stalled = !paused_for_menu && app.video_stalled(Duration::from_millis(250));
        let stall_due = stalled && last_stall_paint.elapsed() >= Duration::from_millis(250);
        if stall_due {
            last_stall_paint = Instant::now();
        }
        if stalled && !stall_logged {
            tracing::warn!("video stalled; holding last frame");
            stall_logged = true;
        } else if !stalled && stall_logged {
            tracing::info!("video resumed");
            stall_logged = false;
        }

        let due = next_repaint.is_some_and(|t| Instant::now() >= t);
        if !(woke || due || stall_due || pending_pic.is_some() || !events.is_empty()) {
            continue;
        }

        let direct_video = !surface_lost
            && !suspend_pending
            && screenshot.is_none()
            && !had_msgs
            && events.is_empty()
            && deferred.is_empty()
            && navs.is_empty()
            && !app.settings.show_stats
            && !app.settings.touch_gamepad
            && app.toast.is_none()
            && app.stream.as_ref().is_some_and(|s| {
                !s.menu_open
                    && !s.settings_open
                    && s.dialog.is_none()
                    && s.first_frame
                        .is_some_and(|t| t.elapsed() >= Duration::from_secs(5))
            });
        if direct_video {
            renderer.set_sharpness(app.settings.sharpness);
            renderer.set_color(app.settings.contrast, app.settings.vibrance);
            renderer.set_upscaling(app.settings.upscaling);
            renderer.set_scaling(app.settings.scaling);
            renderer.set_hdr(app.settings.hdr);
            if !flow_enabled {
                renderer.set_frame_generation(app.settings.frame_generation);
            }
            let stream_fps = app.stream.as_ref().map_or(0.0, |s| s.decode.stream_fps);
            let sharpness = app.settings.sharpness;
            if flow_enabled {
                blend_at = None;
                let display_step = display_interval(display_hz);
                let mut pacing =
                    display_step.is_some() && flow_pacer.should_pace(display_hz, stream_fps);
                renderer.set_frame_generation(if pacing {
                    FrameGeneration::Flow
                } else {
                    FrameGeneration::Off
                });
                let mut fresh_source = false;
                if let Some(pic) = app.take_picture() {
                    fresh_source = true;
                    flow_pacer.observe(&pic);
                    pacing =
                        display_step.is_some() && flow_pacer.should_pace(display_hz, stream_fps);
                    renderer.set_frame_generation(if pacing {
                        FrameGeneration::Flow
                    } else {
                        FrameGeneration::Off
                    });
                    let now = Instant::now();
                    let due = flow_pacer
                        .next_tick
                        .is_none_or(|tick| now + GENERATED_LEAD >= tick);
                    if !pacing || due {
                        let tick = flow_pacer.next_tick;
                        flow_pacer.pending = None;
                        if let Some(presented_at) =
                            upload_and_present(&mut renderer, &mut app, &pic, sharpness)
                        {
                            flow_pacer.last_source = Some(presented_at);
                            if pacing {
                                let step = display_step.unwrap_or(Duration::from_millis(11));
                                flow_pacer.next_tick = Some(match tick {
                                    Some(t) => FrameFlowPacer::advance(t, step, presented_at),
                                    None => presented_at + step,
                                });
                            } else {
                                flow_pacer.next_tick = None;
                            }
                        }
                    } else {
                        flow_pacer.pending = Some(pic);
                    }
                }
                let now = Instant::now();
                let stale = flow_pacer
                    .last_source
                    .is_some_and(|at| now.saturating_duration_since(at) > FLOW_MAX_EXTRAPOLATION);
                if stale {
                    flow_pacer.reset();
                    next_repaint = None;
                    if stall_due && !fresh_source {
                        renderer.render_video_only(true);
                    }
                } else if pacing {
                    let step = display_step.unwrap_or(Duration::from_millis(11));
                    if let Some(tick) = flow_pacer.next_tick
                        && Instant::now() + GENERATED_LEAD >= tick
                    {
                        if let Some(pic) = flow_pacer.pending.take() {
                            if let Some(presented_at) =
                                upload_and_present(&mut renderer, &mut app, &pic, sharpness)
                            {
                                flow_pacer.last_source = Some(presented_at);
                            }
                        } else if renderer.can_generate()
                            && flow_pacer.last_source.is_some_and(|at| {
                                Instant::now().saturating_duration_since(at)
                                    <= FLOW_MAX_EXTRAPOLATION
                            })
                        {
                            let interval =
                                flow_pacer.source_interval(stream_fps).unwrap_or(step * 2);
                            let alpha = flow_pacer.alpha(Instant::now(), interval);
                            if let Some(info) = renderer.render_video_only_generated(true, alpha) {
                                app.on_generated_presented(info.presented_at);
                            }
                        }
                        flow_pacer.next_tick =
                            Some(FrameFlowPacer::advance(tick, step, Instant::now()));
                    }
                    next_repaint = flow_pacer
                        .next_tick
                        .map(|tick| tick.checked_sub(GENERATED_LEAD).unwrap_or(tick));
                } else {
                    if let Some(pic) = flow_pacer.pending.take()
                        && let Some(presented_at) =
                            upload_and_present(&mut renderer, &mut app, &pic, sharpness)
                    {
                        flow_pacer.last_source = Some(presented_at);
                    }
                    flow_pacer.next_tick = None;
                    next_repaint = None;
                }
            } else {
                if let Some(pic) = app.take_picture() {
                    renderer.upload(&pic.frame, app.settings.sharpness);
                    blend_at = None;
                    if let Some(info) = renderer.render_video_only(true) {
                        let presented_at = info.presented_at;
                        app.on_presented(
                            &pic,
                            info.surface_wait_ms,
                            info.submitted_at,
                            presented_at,
                        );
                        blend_at = schedule_blend(
                            generated_enabled,
                            &renderer,
                            stream_fps,
                            &pic,
                            &mut last_decoded,
                            presented_at,
                        );
                    }
                } else if let Some(at) = blend_at
                    && Instant::now() >= at
                {
                    if renderer.can_generate() {
                        let _ = renderer.render_video_only_generated(true, 0.5);
                    }
                    blend_at = None;
                }
                next_repaint = blend_at;
            }
            continue;
        }
        flow_pacer.reset();

        if let Some(nav) = navs.first().copied() {
            navs.remove(0);
            if !app.on_nav(nav) {
                apply_nav(&mut app, nav, &mut events);
            }
        }
        let navs_pending = !navs.is_empty();

        let wanted_scale = app.settings.ui_scale;
        if (wanted_scale - ui_scale).abs() > 0.001 {
            ui_scale = wanted_scale;
            ctx.set_zoom_factor(ui_scale);
        }
        let wanted_motion = app.settings.reduce_motion;
        if wanted_motion != reduce_motion {
            reduce_motion = wanted_motion;
            style::set_reduce_motion(&ctx, reduce_motion);
        }

        let (w, h) = renderer.size();
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w as f32 / (scale * ui_scale), h as f32 / (scale * ui_scale)),
            )),
            time: Some(start.elapsed().as_secs_f64()),
            events: std::mem::take(&mut events),
            focused: true,
            max_texture_side: Some(usize::try_from(renderer.max_texture_side).unwrap_or(4096)),
            ..Default::default()
        };
        let keyboard_focus = raw.events.iter().any(|e| {
            matches!(
                e,
                Event::Key {
                    key: Key::ArrowUp
                        | Key::ArrowDown
                        | Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::Tab,
                    pressed: true,
                    ..
                }
            )
        });
        if let Some(vp) = raw.viewports.get_mut(&egui::ViewportId::ROOT) {
            vp.native_pixels_per_point = Some(scale);
        } else {
            raw.viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    native_pixels_per_point: Some(scale),
                    ..Default::default()
                },
            );
        }

        let mut focus_moved = false;
        let ui_start = Instant::now();
        let mut output = ctx.run_ui(raw, |ui| {
            focus_moved = views::draw(&mut app, ui);
        });
        let ui_ms = ui_start.elapsed().as_secs_f32() * 1000.0;
        app.ui_scroll = egui::Vec2::ZERO;

        let wants_text = output.platform_output.ime.is_some();
        if wants_text != text_input_active {
            text_input_active = wants_text;
            let _ = init.main_tx.send(MainMsg::TextInput(wants_text));
        }
        for cmd in &output.platform_output.commands {
            if let egui::OutputCommand::OpenUrl(u) = cmd {
                let _ = webbrowser::open(&u.url);
            }
        }
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(Duration::MAX);
        next_repaint = (delay < Duration::from_secs(3600)).then(|| Instant::now() + delay);
        if focus_moved || navs_pending || keyboard_focus || !deferred.is_empty() {
            next_repaint = Some(Instant::now());
        }
        if let Some((_, at)) = &screenshot {
            timeout_hint(&mut next_repaint, *at);
        }

        renderer.set_frame_generation(app.settings.frame_generation);
        if app.settings.frame_generation == FrameGeneration::Off {
            blend_at = None;
        }
        if !surface_lost && !menu_open {
            if let Some(pic) = app.take_picture() {
                renderer.upload(&pic.frame, app.settings.sharpness);
                pending_pic = Some(pic);
                blend_at = None;
            } else if !app.is_streaming() && renderer.has_video() {
                renderer.clear_video();
            }
        }
        renderer.set_sharpness(app.settings.sharpness);
        renderer.set_color(app.settings.contrast, app.settings.vibrance);
        renderer.set_upscaling(app.settings.upscaling);
        renderer.set_scaling(app.settings.scaling);
        if !surface_lost && !suspend_pending {
            renderer.set_hdr(app.settings.hdr);
        }

        let ppp = output.pixels_per_point;
        let draw_video = app.is_streaming();
        let blend_due = pending_pic.is_none()
            && blend_at.is_some_and(|t| Instant::now() >= t)
            && renderer.can_generate();
        let mut render_ms = 0.0;
        let mut surface_wait_ms = 0.0;
        if !surface_lost && !suspend_pending {
            let render_start = Instant::now();
            let render_info = if blend_due {
                renderer.render_interpolated(draw_video, &ctx, output, ppp, 0.5)
            } else {
                renderer.render(draw_video, &ctx, output, ppp)
            };
            render_ms = render_start.elapsed().as_secs_f32() * 1000.0;
            surface_wait_ms = render_info.as_ref().map_or(0.0, |i| i.surface_wait_ms);
            if let Some(info) = render_info
                && let Some(pic) = pending_pic.take()
            {
                let presented_at = info.presented_at;
                app.on_presented(&pic, info.surface_wait_ms, info.submitted_at, presented_at);
                blend_at = schedule_blend(
                    app.settings.frame_generation != FrameGeneration::Off,
                    &renderer,
                    app.stream.as_ref().map_or(0.0, |s| s.decode.stream_fps),
                    &pic,
                    &mut last_decoded,
                    presented_at,
                );
            }
            if blend_due {
                blend_at = None;
            }
        } else {
            renderer.apply_egui_textures(&mut output.textures_delta);
            blend_at = None;
        }
        if let Some(at) = blend_at {
            timeout_hint(&mut next_repaint, at);
        }
        if last_slow_log.elapsed() >= Duration::from_secs(1) {
            if loop_gap_ms >= 100.0 && !menu_open && app.stream.is_some() {
                tracing::warn!(
                    stage = "ui_loop_gap",
                    gap_ms = loop_gap_ms,
                    timeout_ms = timeout.as_secs_f32() * 1000.0,
                    woke,
                    "ui frame slow"
                );
                last_slow_log = Instant::now();
            } else if update_ms >= 50.0 {
                tracing::warn!(stage = "app_update", ms = update_ms, "ui frame slow");
                last_slow_log = Instant::now();
            } else if ui_ms >= 50.0 {
                tracing::warn!(stage = "ui_build", ms = ui_ms, "ui frame slow");
                last_slow_log = Instant::now();
            } else if render_ms >= 50.0 {
                tracing::warn!(
                    stage = "render",
                    ms = render_ms,
                    surface_wait_ms,
                    "ui frame slow"
                );
                last_slow_log = Instant::now();
            }
        }
        pending_pic = None;
    }

    tracing::info!("UI thread shutting down");
    app.shutdown();
    let _ = init.main_tx.send(MainMsg::Quit);
    Ok(())
}
