use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use crossbeam_channel::{RecvTimeoutError, Sender, bounded};
use nimbus_media::audio::{FRAME_SAMPLES, OpusEncoder, SAMPLE_RATE};
use xcloud::stream::StreamHandle;

pub struct AudioIn {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioIn {
    pub fn start(handle: StreamHandle) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            let failed = failed.clone();
            std::thread::Builder::new()
                .name("audio-in".into())
                .spawn(move || run(handle, stop, failed))
                .context("spawn microphone thread")?
        };
        Ok(Self {
            stop,
            failed,
            thread: Some(thread),
        })
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for AudioIn {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(handle: StreamHandle, stop: Arc<AtomicBool>, failed: Arc<AtomicBool>) {
    let result = (|| -> Result<()> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .context("no microphone input device")?;
        let def = device
            .default_input_config()
            .context("no microphone input configuration")?;
        let format = def.sample_format();
        let input_channels = usize::from(def.channels().max(1));
        let input_rate = def.sample_rate();
        let target_channels = if input_channels == 2 { 2 } else { 1 };
        let layout = Layout {
            input_channels,
            target_channels,
            input_rate,
        };
        let mut encoder = OpusEncoder::new(target_channels as u32)?;
        let (pcm_tx, pcm_rx) = bounded::<Vec<f32>>(8);
        let stream = build_input(
            &device,
            format,
            &def.config(),
            layout,
            pcm_tx,
            failed.clone(),
        )?;
        stream.play().context("start microphone input")?;
        let name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_default();
        tracing::info!(
            device = %name,
            rate = input_rate,
            channels = input_channels,
            target_channels,
            resampled = input_rate != SAMPLE_RATE,
            "microphone input opened"
        );
        let mut packet = Vec::with_capacity(512);
        let mut encode_failed = false;
        while !stop.load(Ordering::Relaxed) && !failed.load(Ordering::Relaxed) {
            match pcm_rx.recv_timeout(Duration::from_millis(10)) {
                Ok(pcm) => match encoder.encode(&pcm, &mut packet) {
                    Ok(()) => {
                        encode_failed = false;
                        handle.send_mic_audio(std::mem::take(&mut packet));
                    }
                    Err(e) => {
                        if !encode_failed {
                            encode_failed = true;
                            tracing::warn!("microphone encode failed: {e}");
                        }
                    }
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(stream);
        Ok(())
    })();
    if let Err(e) = result {
        failed.store(true, Ordering::Relaxed);
        tracing::warn!("microphone input unavailable: {e:#}");
    }
}

#[derive(Clone, Copy)]
struct Layout {
    input_channels: usize,
    target_channels: usize,
    input_rate: u32,
}

fn build_input(
    device: &cpal::Device,
    format: SampleFormat,
    config: &StreamConfig,
    layout: Layout,
    tx: Sender<Vec<f32>>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    Ok(match format {
        SampleFormat::F32 => build_typed::<f32>(device, config, layout, tx, failed)?,
        SampleFormat::I16 => build_typed::<i16>(device, config, layout, tx, failed)?,
        SampleFormat::I32 => build_typed::<i32>(device, config, layout, tx, failed)?,
        SampleFormat::U16 => build_typed::<u16>(device, config, layout, tx, failed)?,
        other => bail!("unsupported microphone sample format {other:?}"),
    })
}

fn build_typed<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    layout: Layout,
    tx: Sender<Vec<f32>>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
    f32: FromSample<T>,
{
    let input_channels = layout.input_channels;
    let target_channels = layout.target_channels;
    let mut resampler = (layout.input_rate != SAMPLE_RATE)
        .then(|| Resampler::new(layout.input_rate, SAMPLE_RATE, target_channels));
    let mut mixed = Vec::new();
    let mut resampled = Vec::new();
    let mut accum = Vec::new();
    let frame_len = FRAME_SAMPLES * target_channels;
    let error_failed = failed.clone();
    Ok(device.build_input_stream::<T, _, _>(
        *config,
        move |data: &[T], _| {
            mixed.clear();
            for frame in data.chunks_exact(input_channels) {
                if target_channels == 1 {
                    let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                    mixed.push(sum / input_channels as f32);
                } else {
                    mixed.push(f32::from_sample(frame[0]));
                    mixed.push(f32::from_sample(frame[1]));
                }
            }
            let processed: &[f32] = if let Some(r) = &mut resampler {
                resampled.clear();
                r.process(&mixed, &mut resampled);
                &resampled
            } else {
                &mixed
            };
            accum.extend_from_slice(processed);
            while accum.len() >= frame_len {
                let chunk: Vec<f32> = accum.drain(..frame_len).collect();
                let _ = tx.try_send(chunk);
            }
        },
        move |e| match e.kind() {
            ErrorKind::DeviceChanged => {
                tracing::info!("microphone input rerouted: {e}");
            }
            ErrorKind::Xrun => {
                tracing::debug!("microphone input xrun: {e}");
            }
            ErrorKind::RealtimeDenied => {
                tracing::warn!("microphone real-time scheduling denied: {e}");
            }
            ErrorKind::DeviceNotAvailable
            | ErrorKind::HostUnavailable
            | ErrorKind::StreamInvalidated => {
                tracing::warn!("microphone input lost: {e}");
                error_failed.store(true, Ordering::Relaxed);
            }
            _ => {
                tracing::warn!("microphone input error: {e}");
                error_failed.store(true, Ordering::Relaxed);
            }
        },
        None,
    )?)
}

struct Resampler {
    step: f64,
    pos: f64,
    prev: [f32; 2],
    channels: usize,
}

impl Resampler {
    fn new(from: u32, to: u32, channels: usize) -> Self {
        Self {
            step: from as f64 / to as f64,
            pos: 0.0,
            prev: [0.0; 2],
            channels,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let channels = self.channels;
        let n = input.len() / channels;
        if n == 0 {
            return;
        }
        let prev = self.prev;
        let at = |i: usize| -> [f32; 2] {
            if i == 0 {
                prev
            } else {
                let base = (i - 1) * channels;
                let mut frame = [0.0; 2];
                frame[..channels].copy_from_slice(&input[base..base + channels]);
                frame
            }
        };
        while self.pos < n as f64 {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            for c in 0..channels {
                out.push(a[c] + (b[c] - a[c]) * f);
            }
            self.pos += self.step;
        }
        self.pos -= n as f64;
        self.prev = at(n);
    }
}
