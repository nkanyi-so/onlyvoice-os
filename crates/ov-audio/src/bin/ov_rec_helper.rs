//! Test helper: records from the synthetic source into a given directory
//! until killed. Used by the kill -9 integration test (VERIFY.md §1) to
//! simulate a hard crash mid-recording in a real separate process.
//!
//! Usage: ov-rec-helper <recordings_dir>

use ov_audio::{AudioSource, Recorder, RecorderConfig, SyntheticSource};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: ov-rec-helper <recordings_dir>");
    let config = RecorderConfig::new(dir.into(), "test-account".into());
    let factory: ov_audio::recorder::SourceFactory =
        Box::new(|| Ok(Box::new(SyntheticSource::new(true)) as Box<dyn AudioSource>));
    let (recorder, events) = Recorder::start(config, factory).expect("start recorder");
    // Print the recording id so the test knows which session to inspect,
    // then flush so it's visible before we get killed.
    println!("{}", recorder.recording_id());
    use std::io::Write;
    std::io::stdout().flush().ok();
    // Record "forever"; the test kills us.
    for _ in events.iter() {}
}
