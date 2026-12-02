//! Fill a folder with sample takes for a demo run of the app.
//!
//! The README's screenshots are taken from the real app, but never from
//! anyone's real words. This writes a small database of made-up takes into
//! a folder; the app then opens that folder instead of the real one when
//! `ONLYVOICE_DEMO_DIR` points at it.
//!
//! ```sh
//! cargo run -p ov-bench --bin ov_demo_data -- /tmp/onlyvoice-demo "$(date -v0H -v0M -v0S +%s)"
//! ONLYVOICE_DEMO_DIR=/tmp/onlyvoice-demo npm run tauri dev
//! ```
//!
//! The second argument is local midnight today, in seconds since 1970, so
//! the takes land under "Today" and "Yesterday". An optional third argument
//! adds that many earlier days of short takes, six a day, for looking at a
//! long list.

use ov_store::{CorrectionStatus, RecordingStatus, Store};

struct Sample {
    title: &'static str,
    /// Minutes after midnight; negative is yesterday.
    at_min: i64,
    secs: f64,
    spoken: &'static str,
    clean: &'static str,
    rewrite: &'static str,
    /// Why the checker set the rewrite aside, if it did.
    set_aside: Option<&'static str>,
}

const SAMPLES: [Sample; 4] = [
    Sample {
        title: "Notes on the pricing page",
        at_min: -(7 * 60 + 55),
        secs: 141.0,
        spoken: "so the pricing page, i think it basically needs like one clear plan in the middle, you know, and then the the other two kind of on either side, and we should um drop the comparison table because nobody reads it",
        clean: "The pricing page needs one clear plan in the middle, with the other two on either side. We should drop the comparison table because nobody reads it.",
        rewrite: "Pricing page changes:\n- One clear plan in the middle, the other two on either side\n- Drop the comparison table, since nobody reads it",
        set_aside: None,
    },
    Sample {
        title: "Reply to Thandi",
        at_min: 6 * 60 + 12,
        secs: 22.0,
        spoken: "um yeah so i'll review the auth PR tonight and uh leave comments before standup",
        clean: "I'll review the auth PR tonight and leave comments before standup.",
        rewrite: "I'll review the auth PR tonight and have comments in before standup.",
        set_aside: None,
    },
    Sample {
        title: "Three messages for the team",
        at_min: 6 * 60 + 41,
        secs: 64.0,
        spoken: "okay so um i need you to write three messages for me, one to thandi about the auth PR saying that um i'll review it tonight, and then one to the team channel letting them know the deploy is done, and uh maybe a third one to mike asking about friday",
        clean: "I need you to write three messages for me:\n- One to Thandi about the auth PR, saying I'll review it tonight\n- One to the team channel letting them know the deploy is done\n- Maybe a third to Mike asking about Friday",
        rewrite: "Hi Thandi, I'll review the auth PR tonight.\n\nTeam: the deploy is done.\n\nHi Mike, are we still on for Friday?",
        set_aside: Some("answered instead of polishing"),
    },
    Sample {
        title: "Deploy plan for the reporting service",
        at_min: 8 * 60 + 28,
        secs: 312.0,
        spoken: "yeah so i mean the deploy went out this morning and you know the numbers are kind of basically flat, like we didn't really move on signups, um and i think, i think the problem is the onboarding email, it's it's going out like two days late. so yeah i'll dig into that tomorrow. and then um there's three things for the week, first the reporting service, second the auth PR, and third the pricing page",
        clean: "The deploy went out this morning and the numbers are flat. We didn't really move on signups. I think the problem is the onboarding email: it's going out two days late. I'll dig into that tomorrow.\n\nThere are three things for the week:\n- The reporting service\n- The auth PR\n- The pricing page",
        rewrite: "Signups are flat after this morning's deploy. The likely cause is the onboarding email, which is going out two days late. I'll dig into that tomorrow.\n\nThis week's priorities:\n- The reporting service\n- The auth PR\n- The pricing page",
        set_aside: None,
    },
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(dir), Some(midnight)) = (args.next(), args.next()) else {
        eprintln!("usage: ov_demo_data <folder> <local midnight today, seconds since 1970>");
        std::process::exit(2);
    };
    let midnight_ms: i64 = midnight.trim().parse::<i64>()? * 1000;
    let earlier_days: i64 = match args.next() {
        Some(days) => days.trim().parse()?,
        None => 0,
    };
    let dir = std::path::PathBuf::from(dir);
    let db = dir.join("onlyvoice.db");
    if db.exists() {
        return Err(format!(
            "{} already has a database; point this at an empty folder",
            dir.display()
        )
        .into());
    }
    std::fs::create_dir_all(&dir)?;
    let store = Store::open(&db)?;
    let account = store.ensure_default_account()?.id;

    for sample in &SAMPLES {
        let id = uuid::Uuid::now_v7().to_string();
        let started_ms = (midnight_ms + sample.at_min * 60_000) as u64;
        let session_dir = dir.join("recordings").join(&id);
        store.insert_recording(
            &id,
            &account,
            &session_dir.to_string_lossy(),
            started_ms,
            None,
        )?;
        store.finish_recording(
            &account,
            &id,
            started_ms + (sample.secs * 1000.0) as u64,
            sample.secs,
            false,
            RecordingStatus::Done,
        )?;
        store.set_recording_title(&account, &id, sample.title)?;
        let transcript = store.insert_transcript(&account, &id, "demo", sample.spoken, None)?;
        store.insert_polish(
            &account,
            &transcript.id,
            "demo-clean",
            "demo",
            sample.clean,
            None,
            Some(1500),
        )?;
        // The prefix is what marks a polish row as a rewrite.
        store.insert_polish(
            &account,
            &transcript.id,
            "rewrite-demo",
            "demo",
            sample.rewrite,
            sample.set_aside,
            Some(2400),
        )?;
    }

    // A long history: six short takes a day, from two days ago back.
    const SUBJECTS: [&str; 6] = [
        "Standup notes",
        "Reply about the deploy",
        "Ideas for the onboarding email",
        "Reminder for the review",
        "Notes after the call",
        "Plan for tomorrow",
    ];
    for day in 2..2 + earlier_days {
        for (n, subject) in SUBJECTS.iter().enumerate() {
            let id = uuid::Uuid::now_v7().to_string();
            let started_ms =
                (midnight_ms - day * 86_400_000 + (9 * 60 + n as i64 * 75) * 60_000) as u64;
            let secs = 20.0 + (n as f64) * 17.0;
            let session_dir = dir.join("recordings").join(&id);
            store.insert_recording(
                &id,
                &account,
                &session_dir.to_string_lossy(),
                started_ms,
                None,
            )?;
            store.finish_recording(
                &account,
                &id,
                started_ms + (secs * 1000.0) as u64,
                secs,
                false,
                RecordingStatus::Done,
            )?;
            store.set_recording_title(&account, &id, subject)?;
            let text = format!("{subject}, a sample take made for looking at a long list.");
            let transcript = store.insert_transcript(&account, &id, "demo", &text, None)?;
            store.insert_polish(
                &account,
                &transcript.id,
                "demo-clean",
                "demo",
                &text,
                None,
                Some(900),
            )?;
        }
    }

    for word in [
        "Claude Code",
        "OnlyVoice",
        "Mixpanel",
        "Thandi",
        "Pressella",
    ] {
        store.add_dictionary_entry(&account, word)?;
    }
    for _ in 0..6 {
        store.upsert_correction(&account, "cloud code", "Claude Code")?;
    }
    for _ in 0..4 {
        store.upsert_correction(&account, "only voice", "OnlyVoice")?;
    }
    for fix in store.list_corrections(&account, None)? {
        if fix.heard == "only voice" {
            store.set_correction_status(&account, &fix.id, CorrectionStatus::Approved)?;
        }
    }
    println!(
        "{} sample takes written to {}",
        SAMPLES.len(),
        dir.display()
    );
    Ok(())
}
