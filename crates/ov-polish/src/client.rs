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

pub struct OllamaClient {
    base: String,
    model: String,
    /// Ollama keep_alive (e.g. "30m"): how long the model stays resident in
    /// memory after a request. Idle residency costs memory only — zero
    /// CPU/GPU — and trades against a cold ~10-30s reload after expiry.
    keep_alive: String,
    agent: ureq::Agent,
}

#[derive(Deserialize)]
struct ChatResponse {
    message: ChatMessage,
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
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(TIMEOUT_SECS)))
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_string(),
            model: model.to_string(),
            keep_alive: format!("{}m", keep_alive_min.clamp(1, 240)),
            agent,
        }
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Is the Ollama service up (regardless of model availability)?
    pub fn available(&self) -> bool {
        self.agent
            .get(format!("{}/api/version", self.base))
            .call()
            .is_ok()
    }

    /// Load the model into memory ahead of the first real polish (the cold
    /// load takes tens of seconds; a dictation must never pay it). Blocking —
    /// call from a background thread. Returns false if warm-up failed.
    pub fn warm(&self) -> bool {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(300)))
            .build()
            .into();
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
        self.generate_impl(system, None, user, &self.agent)
    }

    /// Generation preceded by a worked example (user/assistant pair). The
    /// demonstration is the strongest injection defense available on a small
    /// instruct model — it shows the exact confusion resolved correctly.
    pub fn generate_fewshot(
        &self,
        system: &str,
        fewshot: (&str, &str),
        user: &str,
        timeout_secs: Option<u64>,
    ) -> Result<String> {
        match timeout_secs {
            Some(t) => {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(std::time::Duration::from_secs(t)))
                    .build()
                    .into();
                self.generate_impl(system, Some(fewshot), user, &agent)
            }
            None => self.generate_impl(system, Some(fewshot), user, &self.agent),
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
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(timeout_secs)))
            .build()
            .into();
        self.generate_impl(system, None, user, &agent)
    }

    /// `think: false` disables Qwen3's reasoning mode (latency); a leftover
    /// <think> block is stripped defensively.
    fn generate_impl(
        &self,
        system: &str,
        fewshot: Option<(&str, &str)>,
        user: &str,
        agent: &ureq::Agent,
    ) -> Result<String> {
        // Bound the response to roughly twice the input. A polish is about
        // the same length as its input; an execution that runs away gets
        // truncated here, which then trips the gate's truncation scorer
        // instead of being pasted into the user's document.
        let approx_input_tokens = user.chars().count() / 4;
        let num_predict = (approx_input_tokens * 2).clamp(256, 4096) as i64;
        let mut messages = vec![serde_json::json!({ "role": "system", "content": system })];
        if let Some((fs_user, fs_assistant)) = fewshot {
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
        Ok(strip_think(&parsed.message.content).trim().to_string())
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
    fn dead_backend_fails_fast_and_cleanly() {
        // VERIFY §3: polish backend dead → error (the pipeline maps every
        // error to raw delivery). Port 9 (discard) on loopback: nothing
        // listens; connection is refused immediately.
        let c = OllamaClient::with_base("http://127.0.0.1:9", "m", 30);
        let started = std::time::Instant::now();
        let err = crate::polish(&c, "some raw transcript text here", &[]).unwrap_err();
        assert!(matches!(err, crate::PolishError::Unavailable(_) | crate::PolishError::Model(_)));
        assert!(started.elapsed().as_secs() < 10, "must fail fast, not hang");
    }
}
