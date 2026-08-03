//! Audio sources. The recorder consumes an [`AudioSource`] trait object, so
//! tests and the kill -9 helper run against [`SyntheticSource`] while the app
//! uses [`cpal_source::CpalSource`] (a real microphone).
//!
//! A source pushes [`SourceBatch`]es of mono f32 samples at its native sample
//! rate into a crossbeam channel; the recorder resamples to 16 kHz and writes.

use crossbeam_channel::{Receiver, Sender};

/// A batch of mono samples at `sample_rate`, already downmixed.
#[derive(Debug, Clone)]
pub struct SourceBatch {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

#[derive(Debug, Clone)]
pub enum SourceEvent {
    Batch(SourceBatch),
    /// The device vanished or errored; the recorder will try to rebuild the
    /// source and keep the same session going.
    DeviceLost(String),
    /// Source ended cleanly (stop was requested).
    Ended,
}

/// NOTE: deliberately NOT `Send`. Sources are created by the `SourceFactory`
/// *on* the recorder thread and live/die there; only the factory closure
/// crosses threads. This keeps CoreAudio's threading rules enforced by the
/// type system instead of by convention.
pub trait AudioSource {
    /// Human-readable device name.
    fn name(&self) -> String;
    /// Native sample rate of the batches this source emits.
    fn sample_rate(&self) -> u32;
    /// Begin capture, sending events into `tx` until `stop` is signalled or
    /// the device dies. Must not block the caller; capture runs on its own
    /// thread (or audio callback).
    fn start(&mut self, tx: Sender<SourceEvent>) -> crate::Result<()>;
    /// Request a clean stop; the source sends `Ended` when done.
    fn stop(&mut self);
}

/// Deterministic synthetic source: a 440 Hz sine at 48 kHz in 100 ms batches,
/// paced in real time (so kill -9 tests exercise genuine timing) or as fast as
/// possible (for unit tests).
pub struct SyntheticSource {
    stop_tx: Option<Sender<()>>,
    realtime: bool,
    sample_rate: u32,
}

impl SyntheticSource {
    pub fn new(realtime: bool) -> Self {
        Self {
            stop_tx: None,
            realtime,
            sample_rate: 48_000,
        }
    }
}

impl AudioSource for SyntheticSource {
    fn name(&self) -> String {
        "synthetic-440hz".into()
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn start(&mut self, tx: Sender<SourceEvent>) -> crate::Result<()> {
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(1);
        self.stop_tx = Some(stop_tx);
        let rate = self.sample_rate;
        let realtime = self.realtime;
        std::thread::Builder::new()
            .name("ov-synthetic-source".into())
            .spawn(move || {
                let batch_len = (rate / 10) as usize; // 100 ms
                let mut phase = 0f32;
                let step = 2.0 * std::f32::consts::PI * 440.0 / rate as f32;
                loop {
                    match stop_rx.try_recv() {
                        Ok(()) => {
                            let _ = tx.send(SourceEvent::Ended);
                            return;
                        }
                        // Owner dropped us (e.g. replaced after device loss):
                        // exit without Ended so we can't outlive our replacement.
                        Err(crossbeam_channel::TryRecvError::Disconnected) => return,
                        Err(crossbeam_channel::TryRecvError::Empty) => {}
                    }
                    let samples: Vec<f32> = (0..batch_len)
                        .map(|_| {
                            phase += step;
                            (phase).sin() * 0.5
                        })
                        .collect();
                    if tx
                        .send(SourceEvent::Batch(SourceBatch {
                            samples,
                            sample_rate: rate,
                        }))
                        .is_err()
                    {
                        return; // recorder went away
                    }
                    if realtime {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
            })
            .expect("spawn synthetic source thread");
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Convenience: drain helper used by tests.
pub fn drain(rx: &Receiver<SourceEvent>) -> Vec<SourceEvent> {
    rx.try_iter().collect()
}

pub mod cpal_source {
    //! Real-microphone source backed by cpal/CoreAudio.
    //!
    //! Downmixes interleaved input to mono in the audio callback and forwards
    //! batches. Errors from the stream surface as `DeviceLost`, which the
    //! recorder answers by rebuilding the source on the (new) default device —
    //! the session and its chunks continue.

    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    pub struct CpalSource {
        device_name: String,
        sample_rate: u32,
        channels: u16,
        stream: Option<cpal::Stream>,
        device: cpal::Device,
        config: cpal::StreamConfig,
    }

    impl CpalSource {
        /// Open the current default input device.
        pub fn default_input() -> crate::Result<Self> {
            let host = cpal::default_host();
            let device = host
                .default_input_device()
                .ok_or_else(|| crate::AudioError::Device("no input device".into()))?;
            let name = device.name().unwrap_or_else(|_| "unknown".into());
            let config = device
                .default_input_config()
                .map_err(|e| crate::AudioError::Device(e.to_string()))?;
            let sample_rate = config.sample_rate().0;
            let channels = config.channels();
            Ok(Self {
                device_name: name,
                sample_rate,
                channels,
                stream: None,
                device,
                config: config.into(),
            })
        }
    }

    impl AudioSource for CpalSource {
        fn name(&self) -> String {
            self.device_name.clone()
        }

        fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        fn start(&mut self, tx: Sender<SourceEvent>) -> crate::Result<()> {
            let channels = self.channels as usize;
            let rate = self.sample_rate;
            let err_tx = tx.clone();
            let stream = self
                .device
                .build_input_stream(
                    &self.config,
                    move |data: &[f32], _| {
                        // Downmix interleaved to mono.
                        let mono: Vec<f32> = data
                            .chunks(channels)
                            .map(|frame| frame.iter().sum::<f32>() / channels as f32)
                            .collect();
                        let _ = tx.send(SourceEvent::Batch(SourceBatch {
                            samples: mono,
                            sample_rate: rate,
                        }));
                    },
                    move |err| {
                        let _ = err_tx.send(SourceEvent::DeviceLost(err.to_string()));
                    },
                    None,
                )
                .map_err(|e| crate::AudioError::Device(e.to_string()))?;
            stream
                .play()
                .map_err(|e| crate::AudioError::Device(e.to_string()))?;
            self.stream = Some(stream);
            Ok(())
        }

        fn stop(&mut self) {
            self.stream = None; // dropping the stream stops capture
        }
    }
}
