//! Minimal Ollama chat client. Hard-locked to loopback: the base URL is
//! validated to be 127.0.0.1/localhost so this crate can never become a
//! generic HTTP client by configuration drift.

use serde::Deserialize;

use crate::{PolishError, Result};

const DEFAULT_BASE: &str = "http://127.0.0.1:11434";
/// Background-generation ceiling. Long memos (~10 min ≈ 1,500 words) take
/// 1-2 minutes at 4B speeds; the DELIVERY path caps itself far lower via
/// generate_with_deadline, so this only bounds background work.
const TIMEOUT_SECS: u64 = 240;
/// Ceiling for the "is Ollama up?" probe. It runs ahead of the delivery
/// path's short-deadline polish, so it must be shorter still: a wedged
/// listener on the port must not be able to stall an insert.
const PROBE_TIMEOUT_SECS: u64 = 2;

/// Every request goes through an agent built here. Redirects are never
/// followed: the loopback check covers the URL we send to, and a redirect
/// is the one way a listener on that port could point a request (and the
/// transcript in it) somewhere else.
fn agent_with_timeout(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(secs)))
        .max_redirects(0)
        .build()
        .into()
}

pub struct OllamaClient {
    base: String,
    model: String,
    /// Ollama keep_alive (e.g. "30m"): how long the model stays resident in
    /// memory after a request. Idle residency costs memory only — zero
    /// CPU/GPU — and trades against a cold ~10-30s reload after expiry.
    keep_alive: String,
    agent: ureq::Agent,
    probe: ureq::Agent,
}

#[derive(Deserialize)]
struct ChatResponse {
    message: ChatMessage,
    /// "length" when generation stopped at `num_predict` rather than
    /// finishing on its own.
    #[serde(default)]
    done_reason: Option<String>,
}

/// Generated text, plus whether the model was cut off by the output cap.
pub struct Generated {
    pub text: String,
    pub hit_length_cap: bool,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: String,
}

impl OllamaClient {
    pub fn new(model: &str, keep_alive_min: u32) -> Self {
        Self::with_base(DEFAULT_BASE, model, keep_alive_min)
    }

    pub fn with_base(base: &str, model: &str, keep_alive_min: u32) -> Self {
        // Exact-host check: "http://127.0.0.12" or "http://localhost.evil.com"
        // must not pass a prefix test.
        let host_ok = ["http://127.0.0.1", "http://localhost"].iter().any(|p| {
            base == *p
                || base
                    .strip_prefix(*p)
                    .is_some_and(|rest| rest.starts_with(':') || rest.starts_with('/'))
        });
        assert!(host_ok, "ov-polish only talks to loopback");
        Self {
            base: base.trim_end_matches('/').to_string(),
            model: model.to_string(),
            keep_alive: format!("{}m", keep_alive_min.clamp(1, 240)),
            agent: agent_with_timeout(TIMEOUT_SECS),
            probe: agent_with_timeout(PROBE_TIMEOUT_SECS),
        }
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Is the Ollama service up (regardless of model availability)?
    pub fn available(&self) -> bool {
        self.probe
            .get(format!("{}/api/version", self.base))
            .call()
            .is_ok()
    }

    /// Load the model into memory ahead of the first real polish (the cold
    /// load takes tens of seconds; a dictation must never pay it). Blocking —
    /// call from a background thread. Returns false if warm-up failed.
    pub fn warm(&self) -> bool {
        let agent = agent_with_timeout(300);
        let body = serde_json::json!({
            "model": self.model,
            "stream": false,
            "think": false,
            "keep_alive": self.keep_alive,
            // MUST match generate_impl's num_ctx: Ollama sizes the KV cache
            // at load, and a mismatched request forces a full model reload —
            // which would land on the first real polish and blow its deadline.
            "options": { "num_predict": 1, "num_ctx": 8192 },
            "messages": [{ "role": "user", "content": "hi" }],
        });
        agent
            .post(format!("{}/api/chat", self.base))
            .send_json(&body)
            .is_ok()
    }

    /// One-shot chat generation with the default ceiling.
    pub fn generate(&self, system: &str, user: &str) -> Result<String> {
        self.generate_impl(system, &[], user, &self.agent)
            .map(|g| g.text)
    }

    /// Generation preceded by worked examples (user/assistant pairs). The
    /// demonstrations are the strongest lever available on a small instruct
    /// model — they show the exact confusion resolved correctly.
    pub fn generate_fewshot(
        &self,
        system: &str,
        fewshot: &[(&str, &str)],
        user: &str,
        timeout_secs: Option<u64>,
    ) -> Result<Generated> {
        match timeout_secs {
            Some(t) => self.generate_impl(system, fewshot, user, &agent_with_timeout(t)),
            None => self.generate_impl(system, fewshot, user, &self.agent),
        }
    }

    /// Generation with a caller-chosen deadline — the DELIVERY path uses a
    /// short one so a cold model can never stall an insert; background
    /// polish uses the default.
    pub fn generate_with_deadline(
        &self,
        system: &str,
        user: &str,
        timeout_secs: u64,
    ) -> Result<String> {
        self.generate_impl(system, &[], user, &agent_with_timeout(timeout_secs))
            .map(|g| g.text)
    }

    /// `think: false` disables Qwen3's reasoning mode (latency); a leftover
    /// <think> block is stripped defensively.
    fn generate_impl(
        &self,
        system: &str,
        fewshot: &[(&str, &str)],
        user: &str,
        agent: &ureq::Agent,
    ) -> Result<Generated> {
        // Bound the response to roughly twice the input. A polish is about
        // the same length as its input; an execution that runs away gets
        // truncated here, which then trips the gate's truncation scorer
        // instead of being pasted into the user's document.
        let approx_input_tokens = user.chars().count() / 4;
        let num_predict = (approx_input_tokens * 2).clamp(256, 4096) as i64;
        let mut messages = vec![serde_json::json!({ "role": "system", "content": system })];
        for (fs_user, fs_assistant) in fewshot {
            messages.push(serde_json::json!({ "role": "user", "content": fs_user }));
            messages.push(serde_json::json!({ "role": "assistant", "content": fs_assistant }));
        }
        messages.push(serde_json::json!({ "role": "user", "content": user }));
        let body = serde_json::json!({
            "model": self.model,
            "stream": false,
            "think": false,
            // Keep the model resident between dictations — the ~2.5GB load
            // is paid once, not per polish. User-configurable in Settings.
            "keep_alive": self.keep_alive,
            // num_ctx: Ollama's 4096 default silently TRUNCATES long
            // transcripts (a 10-min memo is ~2k prompt + ~2k output tokens).
            // 8192 costs ~+600MB KV cache while resident (~3.7GB total with
            // weights) — the accepted trade for ~18min of memo headroom;
            // past that the deterministic gate catches the degradation.
            "options": {
                "temperature": 0.2,
                "num_ctx": 8192,
                "num_predict": num_predict,
                // Nothing legitimate follows a fence marker in the output.
                "stop": [crate::prompts::FENCE_OPEN, crate::prompts::FENCE_CLOSE],
            },
            "messages": messages,
        });
        let mut resp = agent
            .post(format!("{}/api/chat", self.base))
            .send_json(&body)
            .map_err(|e| match e {
                ureq::Error::StatusCode(code) => {
                    PolishError::Model(format!("ollama returned {code}"))
                }
                other => PolishError::Unavailable(other.to_string()),
            })?;
        let parsed: ChatResponse = resp
            .body_mut()
            .read_json()
            .map_err(|e| PolishError::Model(format!("bad response: {e}")))?;
        Ok(Generated {
            text: strip_think(&parsed.message.content).trim().to_string(),
            hit_length_cap: parsed.done_reason.as_deref() == Some("length"),
        })
    }
}

/// Remove a leading `<think>…</think>` block if the model emitted one.
pub fn strip_think(text: &str) -> String {
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix("<think>") {
        if let Some(end) = rest.find("</think>") {
            return rest[end + "</think>".len()..].to_string();
        }
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_think_removes_reasoning_block() {
        assert_eq!(
            strip_think("<think>hmm, plan…</think>\nClean text.").trim(),
            "Clean text."
        );
        assert_eq!(strip_think("No block here."), "No block here.");
        // Unterminated block: leave untouched rather than eat the output.
        assert_eq!(strip_think("<think>oops"), "<think>oops");
    }

    #[test]
    #[should_panic(expected = "loopback")]
    fn non_loopback_base_is_refused() {
        let _ = OllamaClient::with_base("http://example.com", "m", 30);
    }

    #[test]
    #[should_panic(expected = "loopback")]
    fn lookalike_hosts_are_refused() {
        let _ = OllamaClient::with_base("http://localhost.evil.com", "m", 30);
    }

    #[test]
    #[should_panic(expected = "loopback")]
    fn loopback_prefix_lookalike_ip_is_refused() {
        let _ = OllamaClient::with_base("http://127.0.0.12:11434", "m", 30);
    }

    #[test]
    fn real_loopback_bases_are_accepted() {
        let _ = OllamaClient::with_base("http://127.0.0.1:11434", "m", 30);
        let _ = OllamaClient::with_base("http://localhost:11434", "m", 30);
    }

    #[test]
    fn a_redirect_is_never_followed() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        // Where a hostile listener would like the transcript to go.
        let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let elsewhere_port = elsewhere.local_addr().unwrap().port();

        // The listener squatting on "the Ollama port": redirects everything.
        let squatter = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = squatter.local_addr().unwrap().port();
        let done = Arc::new(AtomicBool::new(false));
        let done_flag = Arc::clone(&done);
        let server = std::thread::spawn(move || {
            squatter.set_nonblocking(true).unwrap();
            while !done_flag.load(Ordering::SeqCst) {
                if let Ok((mut conn, _)) = squatter.accept() {
                    let _ = conn.set_read_timeout(Some(std::time::Duration::from_millis(200)));
                    let mut buf = [0u8; 4096];
                    let _ = conn.read(&mut buf);
                    let _ = write!(
                        conn,
                        "HTTP/1.1 307 Temporary Redirect\r\nLocation: \
                         http://127.0.0.1:{elsewhere_port}/api/chat\r\nContent-Length: 0\r\n\
                         Connection: close\r\n\r\n"
                    );
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        });

        let c = OllamaClient::with_base(&format!("http://127.0.0.1:{port}"), "m", 30);
        let result = crate::polish(&c, "a private transcript that must stay put", &[]);
        done.store(true, Ordering::SeqCst);
        server.join().unwrap();

        assert!(result.is_err(), "a redirect is not a polish");
        assert!(
            elsewhere.accept().is_err(),
            "the request was sent on to the redirect target"
        );
    }

    #[test]
    fn dead_backend_fails_fast_and_cleanly() {
        // VERIFY §3: polish backend dead → error (the pipeline maps every
        // error to raw delivery). Port 9 (discard) on loopback: nothing
        // listens; connection is refused immediately.
        let c = OllamaClient::with_base("http://127.0.0.1:9", "m", 30);
        let started = std::time::Instant::now();
        let err = crate::polish(&c, "some raw transcript text here", &[]).unwrap_err();
        assert!(matches!(
            err,
            crate::PolishError::Unavailable(_) | crate::PolishError::Model(_)
        ));
        assert!(started.elapsed().as_secs() < 10, "must fail fast, not hang");
    }
}
