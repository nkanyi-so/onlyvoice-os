//! The capture and transcription path cannot open a network connection.
//!
//! This is proved by construction, not by watching traffic. The crates that
//! record audio, store it, transcribe it and insert text are checked for two
//! things:
//!
//! 1. Nothing compiled into them can open a socket: no network crate
//!    appears anywhere in their runtime dependency closure.
//! 2. Their own source never names the standard library's socket types.
//!
//! The only crates allowed a network client are `ov-polish` (Ollama on
//! loopback, and the text-only Rewrite request) and `ov-bench` (the model
//! downloader, a command-line tool that is not part of the app). The app
//! crate links `ov-polish`, so the last test pins down which of its files
//! may touch it: the code that starts, stops and recovers a recording may
//! not.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Crates on the path from microphone to stored transcript, plus the one
/// that types into other apps.
const OFFLINE_CRATES: [&str; 4] = ["ov-audio", "ov-store", "ov-asr", "ov-mac"];

/// Anything that can open a connection, resolve a name or speak TLS.
const NETWORK_CRATES: [&str; 28] = [
    "ureq",
    "ureq-proto",
    "reqwest",
    "hyper",
    "hyper-util",
    "h2",
    "h3",
    "http-body",
    "isahc",
    "curl",
    "curl-sys",
    "attohttpc",
    "minreq",
    "surf",
    "tokio",
    "async-std",
    "smol",
    "async-io",
    "mio",
    "socket2",
    "rustls",
    "native-tls",
    "openssl",
    "openssl-sys",
    "webpki-roots",
    "tungstenite",
    "quinn",
    "trust-dns-resolver",
];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the app crate sits one level under the workspace root")
        .to_path_buf()
}

/// Names of every crate compiled into `krate` at run time, for this
/// platform and with the features this workspace really turns on.
///
/// `cargo tree -e normal` is used because it is exact about features.
/// (`cargo metadata` lists an optional dependency as soon as the crate is
/// anywhere in the graph, which here would blame the ONNX runtime for an
/// HTTP client it is not built with.) Build-script and test-only
/// dependencies are left out: they run on the developer's machine, not in
/// the program. One such exists: the ONNX runtime's build script can
/// download a prebuilt library.
fn runtime_closure(krate: &str) -> BTreeSet<String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args([
            "tree",
            "-p",
            krate,
            "-e",
            "normal",
            "--prefix",
            "none",
            "--locked",
            "--offline",
        ])
        .current_dir(workspace_root())
        .output()
        .expect("cargo tree runs");
    assert!(
        out.status.success(),
        "cargo tree -p {krate} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let names: BTreeSet<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect();
    assert!(
        names.contains(krate),
        "cargo tree did not list {krate} itself"
    );
    names
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn nothing_the_capture_and_transcription_crates_are_built_from_can_open_a_socket() {
    for krate in OFFLINE_CRATES {
        let deps = runtime_closure(krate);
        let found: Vec<&str> = NETWORK_CRATES
            .iter()
            .copied()
            .filter(|n| deps.contains(*n))
            .collect();
        assert!(
            found.is_empty(),
            "{krate} can reach the network through {found:?}. The capture and \
             transcription path must not be able to open a connection."
        );
        for sibling in ["ov-polish", "ov-bench"] {
            assert!(
                !deps.contains(sibling),
                "{krate} depends on {sibling}, which holds a network client"
            );
        }
    }
}

/// The check above would be hollow if the list missed the client the
/// project really uses. The crates that are allowed a client must trip it.
#[test]
fn the_network_crate_list_catches_the_clients_this_project_uses() {
    for krate in ["ov-polish", "ov-bench"] {
        let deps = runtime_closure(krate);
        assert!(
            NETWORK_CRATES.iter().any(|n| deps.contains(*n)),
            "{krate} has a network client the list does not know about"
        );
    }
}

#[test]
fn the_capture_and_transcription_crates_never_name_a_socket_type() {
    const FORBIDDEN: [&str; 6] = [
        "std::net",
        "TcpStream",
        "TcpListener",
        "UdpSocket",
        "UnixStream",
        "ToSocketAddrs",
    ];
    for krate in OFFLINE_CRATES {
        let mut files = Vec::new();
        rust_sources(
            &workspace_root().join("crates").join(krate).join("src"),
            &mut files,
        );
        assert!(!files.is_empty(), "{krate} has no sources where expected");
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for word in FORBIDDEN {
                assert!(!text.contains(word), "{} names {word}", file.display());
            }
        }
    }
}

/// In the app crate, starting, stopping, discarding and recovering a
/// recording must not reach for the polish or rewrite clients. Only the
/// delivery step (after the transcript is stored) and the window commands
/// may.
#[test]
fn the_recording_lifecycle_never_touches_a_network_client() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in [
        "pipeline/lifecycle.rs",
        "pipeline/housekeeping.rs",
        "discard.rs",
        "sync.rs",
    ] {
        let text = std::fs::read_to_string(src.join(file)).unwrap();
        for word in [
            "ov_polish",
            "rewrite_and_store",
            "AnthropicClient",
            "OllamaClient",
            "ureq",
            "std::net",
        ] {
            assert!(!text.contains(word), "src/{file} names {word}");
        }
    }
}
