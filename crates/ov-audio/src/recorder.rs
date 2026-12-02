//! The recording state machine: source → resampler → chunked writer, with
//! device-loss recovery, disk monitoring, and a clean-stop path. All failure
//! modes converge on the same outcome: whatever audio exists is durable on
//! disk and the manifest reflects reality.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use uuid::Uuid;

use crate::manifest::Manifest;
use crate::preflight::{check_free_space, require_headroom, DiskStatus, DEFAULT_MIN_FREE_BYTES};
use crate::resample::StreamResampler;
use crate::source::{AudioSource, SourceEvent};
use crate::writer::SessionWriter;
use crate::{AudioError, Result};

/// Builds (and rebuilds, after device loss) the audio source. Runs on the
/// recorder thread, so `cpal` sources never cross threads once started.
pub type SourceFactory = Box<dyn FnMut() -> Result<Box<dyn AudioSource>> + Send>;

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub recordings_dir: PathBuf,
    pub account_id: String,
    pub min_free_bytes: u64,
    /// How many times to retry building a source after device loss.
    pub device_retries: u32,
    /// Chunk rotation interval; tests shrink this to exercise rotation fast.
    pub chunk_secs: u32,
}

impl RecorderConfig {
    pub fn new(recordings_dir: PathBuf, account_id: String) -> Self {
        Self {
            recordings_dir,
            account_id,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
            device_retries: 3,
            chunk_secs: crate::CHUNK_SECS,
        }
    }
}

#[derive(Debug, Clone)]
pub enum RecorderEvent {
    Started { recording_id: String, device: String },
    /// RMS level of the latest batch, for the HUD waveform.
    Level { rms: f32 },
    ChunkFinalized { index: u32 },
    DeviceChanged { device: String },
    DiskLow { free: u64 },
    /// Recording ended for a reason other than a stop request; audio is safe.
    Fault { message: String },
    Stopped { summary: SessionSummary },
}

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub recording_id: String,
    pub session_dir: PathBuf,
    pub duration_secs: f64,
    pub chunk_count: usize,
    /// True when the session ended via a fault (device gone for good, disk
    /// critical) rather than a user stop. Audio is on disk either way.
    pub faulted: bool,
}

enum Command {
    Stop,
}

pub struct Recorder {
    recording_id: String,
    cmd_tx: Sender<Command>,
    /// While set, incoming audio is dropped instead of written. The source
    /// stays open, so resuming is instant; chunk format and manifest are
    /// unaffected — a paused span simply is not in the session.
    paused: Arc<AtomicBool>,
    handle: JoinHandle<Result<SessionSummary>>,
}

impl Recorder {
    /// Preflight disk, create the session durably, spawn the capture loop.
    /// Events (levels, chunks, faults) arrive on the returned receiver.
    pub fn start(
        config: RecorderConfig,
        factory: SourceFactory,
    ) -> Result<(Self, Receiver<RecorderEvent>)> {
        std::fs::create_dir_all(&config.recordings_dir)?;
        require_headroom(&config.recordings_dir, config.min_free_bytes)?;
        let recording_id = Uuid::now_v7().to_string();
        let writer = SessionWriter::create(
            &config.recordings_dir,
            &recording_id,
            &config.account_id,
            config.chunk_secs,
        )?;

        let (cmd_tx, cmd_rx) = bounded::<Command>(1);
        let (event_tx, event_rx) = unbounded::<RecorderEvent>();
        let rid = recording_id.clone();
        let paused = Arc::new(AtomicBool::new(false));
        let loop_paused = Arc::clone(&paused);
        let handle = std::thread::Builder::new()
            .name("ov-recorder".into())
            .spawn(move || run_loop(config, rid, writer, factory, cmd_rx, event_tx, loop_paused))
            .map_err(AudioError::Io)?;

        Ok((
            Self {
                recording_id,
                cmd_tx,
                paused,
                handle,
            },
            event_rx,
        ))
    }

    pub fn recording_id(&self) -> &str {
        &self.recording_id
    }

    /// Pause or resume capture. Audio arriving while paused is discarded;
    /// everything captured before and after is written as usual.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// Request a clean stop and wait for the session to finish.
    pub fn stop(self) -> Result<SessionSummary> {
        let _ = self.cmd_tx.send(Command::Stop);
        self.handle
            .join()
            .map_err(|_| AudioError::State("recorder thread panicked".into()))?
    }

    /// True if the capture loop has already ended (fault path).
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }
}

fn run_loop(
    config: RecorderConfig,
    recording_id: String,
    mut writer: SessionWriter,
    mut factory: SourceFactory,
    cmd_rx: Receiver<Command>,
    event_tx: Sender<RecorderEvent>,
    paused: Arc<AtomicBool>,
) -> Result<SessionSummary> {
    let (src_tx, mut src_rx) = unbounded::<SourceEvent>();
    let mut source = factory()?;
    let device = source.name();
    source.start(src_tx)?;
    let mut resampler = StreamResampler::new(source.sample_rate())?;
    let _ = event_tx.send(RecorderEvent::Started {
        recording_id: recording_id.clone(),
        device,
    });

    let mut last_disk_check = Instant::now();
    let mut faulted: Option<String> = None;

    // Any I/O failure inside the loop routes here as a fault and falls
    // through to the shared shutdown below — the recorder must never die
    // without emitting Fault + Stopped (VERIFY §1: no silent death).
    macro_rules! try_or_fault {
        ($loop_label:lifetime, $expr:expr, $label:literal) => {
            match $expr {
                Ok(v) => v,
                Err(e) => {
                    faulted = Some(format!("{}: {e}", $label));
                    break $loop_label;
                }
            }
        };
    }

    'outer: loop {
        // Commands take priority over pending audio.
        if let Ok(Command::Stop) = cmd_rx.try_recv() {
            break 'outer;
        }
        match src_rx.recv_timeout(Duration::from_millis(100)) {
            // Paused: the user asked for this audio not to be recorded.
            Ok(SourceEvent::Batch(_)) if paused.load(Ordering::SeqCst) => {}
            Ok(SourceEvent::Batch(batch)) => {
                let rms = rms(&batch.samples);
                let _ = event_tx.send(RecorderEvent::Level { rms });
                let pcm = try_or_fault!('outer, resampler.process(&batch.samples), "resample");
                let finalized = try_or_fault!('outer, writer.write(&pcm), "chunk write");
                for idx in finalized {
                    let _ = event_tx.send(RecorderEvent::ChunkFinalized { index: idx });
                }
            }
            Ok(SourceEvent::DeviceLost(reason)) => {
                source.stop(); // make sure the dying source can't keep feeding us
                // Salvage batches already in flight from the old source.
                while let Ok(ev) = src_rx.try_recv() {
                    if paused.load(Ordering::SeqCst) {
                        continue;
                    }
                    if let SourceEvent::Batch(batch) = ev {
                        let pcm = try_or_fault!('outer, resampler.process(&batch.samples), "resample");
                        try_or_fault!('outer, writer.write(&pcm), "chunk write");
                    }
                }
                // Flush the old resampler's carry so its last ~20ms of audio
                // lands in the session before we swap it out.
                let tail = try_or_fault!('outer, resampler.flush(), "resample flush");
                if !tail.is_empty() {
                    try_or_fault!('outer, writer.write(&tail), "chunk write");
                }
                let mut rebuilt = false;
                for attempt in 0..config.device_retries {
                    std::thread::sleep(Duration::from_millis(300 * (attempt as u64 + 1)));
                    match factory() {
                        Ok(mut new_source) => {
                            // Fresh channel: stale events from the dead source
                            // must never reach the new session's loop.
                            let (new_tx, new_rx) = unbounded::<SourceEvent>();
                            if new_source.start(new_tx).is_ok() {
                                src_rx = new_rx;
                                resampler = try_or_fault!('outer, 
                                    StreamResampler::new(new_source.sample_rate()),
                                    "resampler init"
                                );
                                let _ = event_tx.send(RecorderEvent::DeviceChanged {
                                    device: new_source.name(),
                                });
                                source = new_source;
                                rebuilt = true;
                                break;
                            }
                        }
                        Err(_) => continue,
                    }
                }
                if !rebuilt {
                    faulted = Some(format!("input device lost: {reason}"));
                    break 'outer;
                }
            }
            Ok(SourceEvent::Ended) => break 'outer,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                faulted = Some("audio source channel closed".into());
                break 'outer;
            }
        }
        // Periodic disk watch: warn when low, stop cleanly when critical.
        if last_disk_check.elapsed() >= Duration::from_secs(5) {
            last_disk_check = Instant::now();
            match check_free_space(&config.recordings_dir, config.min_free_bytes) {
                Ok(DiskStatus::Ok { .. }) => {}
                Ok(DiskStatus::Low { free }) => {
                    let _ = event_tx.send(RecorderEvent::DiskLow { free });
                }
                Ok(DiskStatus::Critical { free }) => {
                    faulted = Some(format!("disk critically low ({free} bytes free)"));
                    break 'outer;
                }
                Err(_) => {}
            }
        }
    }

    // Shared shutdown for every exit path — including faults. Everything here
    // is best-effort: a failing step must not prevent Fault/Stopped emission,
    // and audio already on disk stays there for launch-time recovery.
    source.stop();
    let drain_deadline = Instant::now() + Duration::from_millis(500);
    'drain: while Instant::now() < drain_deadline {
        match src_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(SourceEvent::Batch(_)) if paused.load(Ordering::SeqCst) => {}
            Ok(SourceEvent::Batch(batch)) => {
                if let Ok(pcm) = resampler.process(&batch.samples) {
                    if writer.write(&pcm).is_err() {
                        break 'drain;
                    }
                }
            }
            _ => break 'drain,
        }
    }
    if let Ok(tail) = resampler.flush() {
        if !tail.is_empty() {
            let _ = writer.write(&tail);
        }
    }
    // Snapshot before finish() consumes the writer, so a failed finalize
    // still yields an accurate summary of what is durably on disk.
    let snapshot = writer.manifest().clone();
    let manifest: Manifest = match writer.finish() {
        Ok(m) => m,
        Err(e) => {
            faulted.get_or_insert_with(|| format!("session finalize failed: {e}"));
            snapshot
        }
    };

    let summary = SessionSummary {
        recording_id,
        session_dir: manifest_dir(&config, &manifest),
        duration_secs: manifest.duration_secs(),
        chunk_count: manifest.chunks.len(),
        faulted: faulted.is_some(),
    };
    if let Some(message) = faulted {
        let _ = event_tx.send(RecorderEvent::Fault { message });
    }
    let _ = event_tx.send(RecorderEvent::Stopped {
        summary: summary.clone(),
    });
    Ok(summary)
}

fn manifest_dir(config: &RecorderConfig, manifest: &Manifest) -> PathBuf {
    config.recordings_dir.join(&manifest.recording_id)
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SyntheticSource;
    use crate::{wav, TARGET_SAMPLE_RATE};

    fn synthetic_factory() -> SourceFactory {
        Box::new(|| Ok(Box::new(SyntheticSource::new(true)) as Box<dyn AudioSource>))
    }

    // Timing rules for these tests, so they hold on a loaded CI runner:
    // the synthetic source emits 100 ms of audio and then sleeps 100 ms, so
    // it can fall behind wall time but never run ahead of it. Upper bounds
    // are therefore measured against the wall time the test actually spent
    // live, never against the sleep it asked for, and lower bounds only ask
    // for "some audio".

    /// Sleep, and report how long the sleep really took.
    fn live_for(ms: u64) -> f64 {
        let t = Instant::now();
        std::thread::sleep(Duration::from_millis(ms));
        t.elapsed().as_secs_f64()
    }

    /// Batches already in flight when a pause or stop lands.
    const IN_FLIGHT_SECS: f64 = 0.35;

    #[test]
    fn record_stop_produces_finalized_session() {
        let dir = tempfile::tempdir().unwrap();
        let config = RecorderConfig::new(dir.path().to_path_buf(), "acc-1".into());
        let (rec, events) = Recorder::start(config, synthetic_factory()).unwrap();
        std::thread::sleep(Duration::from_millis(1200));
        let summary = rec.stop().unwrap();
        assert!(!summary.faulted);
        assert!(summary.duration_secs > 0.2, "got {}", summary.duration_secs);
        let manifest = Manifest::load(&summary.session_dir).unwrap();
        assert_eq!(manifest.status, crate::manifest::SessionStatus::Finalized);
        assert!(!manifest.chunks.is_empty());
        // All chunks valid and at target rate.
        for c in &manifest.chunks {
            let (rate, samples) = wav::read_samples(&summary.session_dir.join(&c.file)).unwrap();
            assert_eq!(rate, TARGET_SAMPLE_RATE);
            assert_eq!(samples.len() as u64, c.samples);
        }
        // Events include Started and Stopped.
        let evs: Vec<_> = events.try_iter().collect();
        assert!(matches!(evs.first(), Some(RecorderEvent::Started { .. })));
        assert!(evs
            .iter()
            .any(|e| matches!(e, RecorderEvent::Stopped { .. })));
    }

    #[test]
    fn a_paused_span_is_not_recorded_and_the_session_stays_valid() {
        let dir = tempfile::tempdir().unwrap();
        let config = RecorderConfig::new(dir.path().to_path_buf(), "acc-1".into());
        let (rec, _events) = Recorder::start(config, synthetic_factory()).unwrap();
        let mut live = live_for(700);
        rec.set_paused(true);
        assert!(rec.is_paused());
        // The pause is far longer than the in-flight allowance, so paused
        // audio leaking in cannot hide inside the upper bound.
        std::thread::sleep(Duration::from_millis(1500));
        rec.set_paused(false);
        live += live_for(700);
        let summary = rec.stop().unwrap();
        assert!(!summary.faulted);
        assert!(
            summary.duration_secs > 0.3,
            "live audio was lost: {}s",
            summary.duration_secs
        );
        assert!(
            summary.duration_secs < live + 2.0 * IN_FLIGHT_SECS,
            "paused audio leaked in: {}s recorded in {live}s live",
            summary.duration_secs
        );
        let manifest = Manifest::load(&summary.session_dir).unwrap();
        assert_eq!(manifest.status, crate::manifest::SessionStatus::Finalized);
        for c in &manifest.chunks {
            let (rate, samples) = wav::read_samples(&summary.session_dir.join(&c.file)).unwrap();
            assert_eq!(rate, TARGET_SAMPLE_RATE);
            assert_eq!(samples.len() as u64, c.samples);
        }
    }

    #[test]
    fn stopping_while_paused_keeps_what_was_captured() {
        let dir = tempfile::tempdir().unwrap();
        let config = RecorderConfig::new(dir.path().to_path_buf(), "acc-1".into());
        let (rec, _events) = Recorder::start(config, synthetic_factory()).unwrap();
        let live = live_for(800);
        rec.set_paused(true);
        std::thread::sleep(Duration::from_millis(1500));
        let summary = rec.stop().unwrap();
        assert!(!summary.faulted);
        assert!(summary.duration_secs > 0.2, "got {}", summary.duration_secs);
        assert!(
            summary.duration_secs < live + IN_FLIGHT_SECS,
            "paused audio leaked in: {}s recorded in {live}s live",
            summary.duration_secs
        );
    }

    #[test]
    fn write_failure_faults_cleanly_with_events() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mut config = RecorderConfig::new(dir.path().to_path_buf(), "acc-1".into());
        config.chunk_secs = 1; // rotate fast so the failure hits quickly
        let (rec, events) = Recorder::start(config, synthetic_factory()).unwrap();
        let session_dir = dir.path().join(rec.recording_id());
        // Let the first chunk get created, then make the session dir
        // read-only: the next rotation (new chunk create / manifest tmp
        // write) hits EACCES — the "disk turned hostile mid-recording" case.
        // "Created" means it holds audio: wait for ~0.3s of samples in the
        // first chunk file instead of trusting a fixed sleep.
        let has_audio = || {
            std::fs::read_dir(&session_dir)
                .map(|d| {
                    d.flatten().any(|e| {
                        e.file_name().to_string_lossy().ends_with(".wav")
                            && e.metadata().map(|m| m.len() > 10_000).unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        };
        let first_chunk = Instant::now() + Duration::from_secs(20);
        while Instant::now() < first_chunk && !has_audio() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(has_audio(), "no audio reached the first chunk");
        let mut perms = std::fs::metadata(&session_dir).unwrap().permissions();
        perms.set_mode(0o500);
        std::fs::set_permissions(&session_dir, perms).unwrap();

        // The recorder must NOT die silently: Fault + Stopped must arrive.
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut got_fault, mut got_stopped) = (false, false);
        while Instant::now() < deadline && !(got_fault && got_stopped) {
            match events.recv_timeout(Duration::from_millis(200)) {
                Ok(RecorderEvent::Fault { .. }) => got_fault = true,
                Ok(RecorderEvent::Stopped { summary }) => {
                    assert!(summary.faulted, "summary must be marked faulted");
                    got_stopped = true;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        // Restore permissions so tempdir cleanup works.
        let mut perms = std::fs::metadata(&session_dir).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&session_dir, perms).unwrap();
        assert!(got_fault, "expected a Fault event, not a silent death");
        assert!(got_stopped, "expected a Stopped event, not a silent death");
        let summary = rec.stop().unwrap();
        assert!(summary.faulted);
        // The audio captured before the fault is still on disk and
        // recoverable on next launch.
        let recovered = crate::recovery::recover_all(dir.path(), "acc-1").unwrap();
        assert_eq!(recovered.len(), 1);
        assert!(recovered[0].duration_secs > 0.0);
    }

    #[test]
    fn refuses_to_start_without_disk_headroom() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = RecorderConfig::new(dir.path().to_path_buf(), "acc-1".into());
        config.min_free_bytes = u64::MAX;
        let err = match Recorder::start(config, synthetic_factory()) {
            Err(e) => e,
            Ok(_) => panic!("start should have failed the disk preflight"),
        };
        assert!(matches!(err, AudioError::DiskFull { .. }));
    }

    #[test]
    fn device_loss_rebuilds_and_session_survives() {
        // Factory whose first source dies after ~300 ms, second lives.
        struct DyingSource {
            inner: SyntheticSource,
            die_after: Option<Duration>,
        }
        impl AudioSource for DyingSource {
            fn name(&self) -> String {
                "dying".into()
            }
            fn sample_rate(&self) -> u32 {
                self.inner.sample_rate()
            }
            fn start(&mut self, tx: Sender<SourceEvent>) -> Result<()> {
                if let Some(after) = self.die_after {
                    let tx2 = tx.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(after);
                        let _ = tx2.send(SourceEvent::DeviceLost("unplugged".into()));
                    });
                }
                self.inner.start(tx)
            }
            fn stop(&mut self) {
                self.inner.stop();
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let config = RecorderConfig::new(dir.path().to_path_buf(), "acc-1".into());
        let mut call = 0u32;
        let factory: SourceFactory = Box::new(move || {
            call += 1;
            Ok(Box::new(DyingSource {
                inner: SyntheticSource::new(true),
                die_after: (call == 1).then(|| Duration::from_millis(300)),
            }) as Box<dyn AudioSource>)
        });
        let (rec, events) = Recorder::start(config, factory).unwrap();
        // Wait for the rebuild itself, not for a fixed time.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut rebuilt = false;
        while Instant::now() < deadline && !rebuilt {
            rebuilt = matches!(
                events.recv_timeout(Duration::from_millis(200)),
                Ok(RecorderEvent::DeviceChanged { .. })
            );
        }
        assert!(rebuilt, "expected a DeviceChanged event");
        // Record a little on the rebuilt source before stopping.
        std::thread::sleep(Duration::from_millis(500));
        let summary = rec.stop().unwrap();
        assert!(!summary.faulted, "rebuild should keep the session alive");
        let manifest = Manifest::load(&summary.session_dir).unwrap();
        assert_eq!(manifest.status, crate::manifest::SessionStatus::Finalized);
    }
}
