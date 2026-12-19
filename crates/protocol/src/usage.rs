//! Token usage of the coding agents running in tcanvas's sessions: what the agent reads from their
//! transcripts (Claude Code) and hooks (Codex), sent as typed numbers. The app prices them
//! (an API-equivalent estimate: the user's subscription pays none of it).

use serde::{Deserialize, Serialize};

/// Tokens of model requests, by kind. `input` excludes what was read from or written to the
/// prompt cache (`cache_read`, `cache_write`).
#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Tokens {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input.saturating_add(self.output).saturating_add(self.cache_read).saturating_add(self.cache_write)
    }

    pub fn add(&mut self, other: &Tokens) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
    }

    pub fn is_zero(&self) -> bool {
        self.total() == 0
    }
}

/// The tokens one model used (prices differ by model).
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq, Debug)]
pub struct ModelTokens {
    pub model: String,
    pub tokens: Tokens,
}

/// Adds `tokens` of `model` to `totals`, one entry per model, in their first order.
pub fn add_model_tokens(totals: &mut Vec<ModelTokens>, model: &str, tokens: &Tokens) {
    match totals.iter_mut().find(|m| m.model == model) {
        Some(m) => m.tokens.add(tokens),
        None => totals.push(ModelTokens { model: model.to_string(), tokens: *tokens }),
    }
}

/// The sum of every model's tokens.
pub fn sum_tokens(totals: &[ModelTokens]) -> Tokens {
    let mut sum = Tokens::default();
    for m in totals {
        sum.add(&m.tokens);
    }
    sum
}

/// Which coding agent the tokens are read from.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// Its transcript (`message.usage`) and its subagents' transcripts.
    ClaudeCode,
    /// Its `PostModelRequest` hook (`token_usage`).
    Codex,
}

/// One model request, when it ended.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct ModelRequest {
    /// Unix time, in milliseconds.
    pub at_ms: u64,
    pub model: String,
    /// The subagent that made it (`None`: the agent itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    pub tokens: Tokens,
}

/// A subagent of the conversation and what it used.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq, Debug)]
pub struct SubagentUsage {
    /// The coding agent's own id for it (`agent_id`).
    pub id: String,
    /// Its type (`agent_type`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// The model of its last request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Since it started.
    #[serde(default)]
    pub total: Vec<ModelTokens>,
    /// Since the conversation's current prompt.
    #[serde(default)]
    pub task: Vec<ModelTokens>,
    /// Unix time (ms) of its last request.
    #[serde(default)]
    pub last_at_ms: u64,
}

/// What the coding agent of a tcanvas session used, for its current conversation (or its last
/// one, once the agent quit): sent when it changes.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct SessionUsage {
    /// The tcanvas session (`tc_...`).
    pub session: String,
    pub source: UsageSource,
    /// The coding agent's own session id.
    pub agent_session: String,
    /// The model of the agent's last request (its subagents' excluded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The whole conversation, its subagents included.
    #[serde(default)]
    pub conversation: Vec<ModelTokens>,
    /// Since the current prompt (`UserPromptSubmit`), its subagents included (`None`: no prompt
    /// known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<Vec<ModelTokens>>,
    /// Unix time (ms) of that prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_since_ms: Option<u64>,
    #[serde(default)]
    pub subagents: Vec<SubagentUsage>,
    /// The requests read since the previous `Usage` of this session, at most `MAX_RECENT`, the
    /// latest last (none older than a minute when the agent starts).
    #[serde(default)]
    pub recent: Vec<ModelRequest>,
}

/// Most requests a `Usage` event carries in `recent`.
pub const MAX_RECENT: usize = 200;

/// What a tcanvas session's coding agents used today, closed sessions included.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct DayUsage {
    pub session: String,
    pub source: UsageSource,
    /// The folder the agent worked in, when known (a closed session's project is found by it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub tokens: Vec<ModelTokens>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_add_up_by_model() {
        let mut totals = Vec::new();
        let t = Tokens { input: 1, output: 2, cache_read: 3, cache_write: 4 };
        add_model_tokens(&mut totals, "a", &t);
        add_model_tokens(&mut totals, "b", &t);
        add_model_tokens(&mut totals, "a", &t);
        assert_eq!(totals.len(), 2);
        assert_eq!(totals[0].tokens, Tokens { input: 2, output: 4, cache_read: 6, cache_write: 8 });
        assert_eq!(sum_tokens(&totals).total(), 30);
        let mut big = Tokens { input: u64::MAX, ..Tokens::default() };
        big.add(&t);
        assert_eq!(big.input, u64::MAX, "never overflows");
    }

    #[test]
    fn missing_fields_take_their_defaults() {
        let t: Tokens = serde_json::from_str(r#"{"input":5}"#).unwrap();
        assert_eq!(t, Tokens { input: 5, ..Tokens::default() });
        let u: SessionUsage = serde_json::from_str(r#"{"session":"tc_a","source":"codex","agent_session":"s"}"#).unwrap();
        assert_eq!((u.model, u.task, u.conversation.len(), u.recent.len()), (None, None, 0, 0));
    }
}
