//! The polish layer: raw transcript → clean prose, on this Mac.
//!
//! The prompts are the crown jewels ported verbatim from the previous app
//! (`onlyvoice/src/services/OpenAIService.ts`), where `v3-candidate` won an
//! eval-harness A/B against production. The invariant from DECISIONS #10:
//! polish can NEVER block delivery — if the model is missing, slow, or its
//! output fails the deterministic gate, the raw transcript ships instead.
//!
//! Network: the local polish talks to Ollama on 127.0.0.1 only. The one
//! exception in the whole app is [`rewrite`]: when the owner asks for a
//! Rewrite, the transcript text of that take goes to api.anthropic.com
//! (DECISIONS #3/#9: text only, explicit, the owner's own key).

pub mod client;
pub mod gate;
pub mod prompts;
pub mod rewrite;

pub use client::OllamaClient;
pub use gate::{bigram_fidelity, vet_polish, PolishIssue};
pub use prompts::{Action, POLISH_PROMPT_VERSION};
pub use rewrite::{
    rewrite, AnthropicClient, RewriteOutcome, DEFAULT_REWRITE_MODEL, REWRITE_PROMPT_VERSION,
};

#[derive(thiserror::Error, Debug)]
pub enum PolishError {
    #[error("ollama unavailable: {0}")]
    Unavailable(String),
    #[error("model error: {0}")]
    Model(String),
    #[error("empty output")]
    Empty,
}

pub type Result<T> = std::result::Result<T, PolishError>;

#[derive(Debug, Clone)]
pub struct PolishOutcome {
    pub text: String,
    pub prompt_version: &'static str,
    pub model: String,
    pub latency_ms: u64,
    /// Deterministic-gate findings. Non-empty ⇒ the caller must deliver the
    /// RAW transcript and surface the polish only in the review UI.
    pub issues: Vec<PolishIssue>,
}

/// Polish a raw transcript. The personal dictionary is appended as spelling
/// guidance (the polish pass is where Parakeet's lack of biasing gets
/// compensated).
pub fn polish(client: &OllamaClient, raw: &str, dictionary: &[String]) -> Result<PolishOutcome> {
    polish_with_deadline(client, raw, dictionary, None)
}

/// Polish with a caller-chosen deadline; the delivery path uses a short one
/// (a cold model must never stall an insert — DECISIONS #10).
pub fn polish_with_deadline(
    client: &OllamaClient,
    raw: &str,
    dictionary: &[String],
    timeout_secs: Option<u64>,
) -> Result<PolishOutcome> {
    let started = std::time::Instant::now();
    let mut instruction = prompts::polish_instruction().to_string();
    if !dictionary.is_empty() {
        instruction.push_str(&format!(
            "\n\nSpelling reference — these names and terms are spelled exactly: {}.",
            dictionary.join(", ")
        ));
    }
    let user = prompts::build_polish_message(&instruction, raw);
    let generated = client.generate_fewshot(
        prompts::SYSTEM_PROMPT,
        prompts::FEWSHOT,
        &user,
        timeout_secs,
    )?;
    if generated.text.trim().is_empty() {
        return Err(PolishError::Empty);
    }
    let text = gate::normalize_list_markers(&generated.text);
    let mut issues = vet_polish(raw, &text);
    // The gate cannot tell a finished list from one cut off mid-item (items
    // end without punctuation), so the model's own "stopped at the output
    // cap" signal decides.
    if generated.hit_length_cap && !issues.contains(&PolishIssue::TruncatedMidSentence) {
        issues.push(PolishIssue::TruncatedMidSentence);
    }
    Ok(PolishOutcome {
        text,
        prompt_version: POLISH_PROMPT_VERSION,
        model: client.model().to_string(),
        latency_ms: started.elapsed().as_millis() as u64,
        issues,
    })
}

/// Run a one-shot action (summary, key points, …) over transcript text.
pub fn run_action(client: &OllamaClient, action: Action, text: &str) -> Result<String> {
    run_action_with_deadline(client, action, text, None)
}

/// Action with a caller-chosen deadline — interactive UI paths use a shorter
/// one than the background default so a wedged backend can't pin a spinner
/// for minutes.
pub fn run_action_with_deadline(
    client: &OllamaClient,
    action: Action,
    text: &str,
    timeout_secs: Option<u64>,
) -> Result<String> {
    let user = prompts::build_action_message(action.instruction(), text);
    let out = match timeout_secs {
        Some(t) => client.generate_with_deadline(prompts::SYSTEM_PROMPT, &user, t)?,
        None => client.generate(prompts::SYSTEM_PROMPT, &user)?,
    };
    if out.trim().is_empty() {
        return Err(PolishError::Empty);
    }
    Ok(out)
}
