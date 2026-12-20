use std::mem::MaybeUninit;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use winit::event_loop::EventLoopProxy;

use crate::gamepad::{PadEvent, PadEventKind};
use crate::shared::AppEvent;

const SENSOR_PERIOD_US: i32 = 10_000;
const EVENT_BATCH: usize = 16;
const POLL_TIMEOUT_MS: i32 = 1000;

static PROXY: OnceLock<Sender<EventLoopProxy<AppEvent>>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(true);

pub(crate) fn start() {
    let (tx, rx) = crossbeam_channel::bounded(1);
    if PROXY.set(tx).is_err() {
        return;
    }
    if let Err(error) = std::thread::Builder::new()
        .name("android-sensors".into())
        .spawn(move || run(rx))
    {
        tracing::warn!(%error, "failed to start Android sensor thread");
    }
}

pub(crate) fn set_proxy(proxy: EventLoopProxy<AppEvent>) {
    if let Some(tx) = PROXY.get() {
        let _ = tx.try_send(proxy);
    }
}

pub(crate) fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub(crate) fn set_active(active: bool) {
    ACTIVE.store(active, Ordering::Relaxed);
}

fn run(rx: Receiver<EventLoopProxy<AppEvent>>) {
    let Ok(proxy) = rx.recv() else {
        return;
    };
    unsafe {
        let manager = ndk_sys::ASensorManager_getInstance();
        if manager.is_null() {
            tracing::warn!("Android sensor manager unavailable");
            return;
        }
        let sensor = ndk_sys::ASensorManager_getDefaultSensor(
            manager,
            ndk_sys::ASENSOR_TYPE_GYROSCOPE as i32,
        );
        if sensor.is_null() {
            tracing::info!("Android device has no gyroscope");
            return;
        }
        let looper = ndk_sys::ALooper_prepare(ndk_sys::ALOOPER_PREPARE_ALLOW_NON_CALLBACKS as i32);
        if looper.is_null() {
            tracing::warn!("Android sensor looper unavailable");
            return;
        }
        let queue = ndk_sys::ASensorManager_createEventQueue(
            manager,
            looper,
            0,
            None,
            std::ptr::null_mut(),
        );
        if queue.is_null() {
            tracing::warn!("Android sensor event queue unavailable");
            return;
        }
        if ndk_sys::ASensorEventQueue_enableSensor(queue, sensor) < 0 {
            tracing::warn!("Android gyroscope enable failed");
            ndk_sys::ASensorManager_destroyEventQueue(manager, queue);
            return;
        }
        let min_delay = ndk_sys::ASensor_getMinDelay(sensor);
        let period = SENSOR_PERIOD_US.max(min_delay);
        if ndk_sys::ASensorEventQueue_setEventRate(queue, sensor, period) < 0 {
            tracing::warn!("Android gyroscope rate setup failed");
        }
        tracing::info!(period_us = period, "Android gyroscope enabled");
        let mut events: [MaybeUninit<ndk_sys::ASensorEvent>; EVENT_BATCH] =
            [const { MaybeUninit::uninit() }; EVENT_BATCH];
        let mut sensor_enabled = true;
        loop {
            let desired = ENABLED.load(Ordering::Relaxed) && ACTIVE.load(Ordering::Relaxed);
            if desired != sensor_enabled {
                if desired {
                    ndk_sys::ASensorEventQueue_enableSensor(queue, sensor);
                    ndk_sys::ASensorEventQueue_setEventRate(queue, sensor, period);
                } else {
                    ndk_sys::ASensorEventQueue_disableSensor(queue, sensor);
                }
                sensor_enabled = desired;
            }
            ndk_sys::ALooper_pollOnce(
                if sensor_enabled { 10 } else { POLL_TIMEOUT_MS },
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            loop {
                let count = ndk_sys::ASensorEventQueue_getEvents(
                    queue,
                    events.as_mut_ptr().cast(),
                    events.len(),
                );
                if count <= 0 {
                    break;
                }
                for slot in &events[..count as usize] {
                    let event = slot.assume_init();
                    if event.type_ != ndk_sys::ASENSOR_TYPE_GYROSCOPE as i32 {
                        continue;
                    }
                    if !ENABLED.load(Ordering::Relaxed) || !ACTIVE.load(Ordering::Relaxed) {
                        continue;
                    }
                    let gyro = event.__bindgen_anon_1.__bindgen_anon_1.gyro;
                    let v = gyro.__bindgen_anon_1.v;
                    let (x, y) = match crate::display_rotation() {
                        1 => (-v[1], v[0]),
                        2 => (-v[0], -v[1]),
                        3 => (v[1], -v[0]),
                        _ => (v[0], v[1]),
                    };
                    let kind = PadEventKind::Gyro { x, y };
                    let _ = proxy.send_event(AppEvent::Pad(PadEvent {
                        at: Instant::now(),
                        kind,
                    }));
                }
            }
        }
    }
}
