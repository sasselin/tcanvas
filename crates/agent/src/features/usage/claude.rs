//! Claude Code's transcripts: one JSON object per line; a model's answer is written as one line
//! per content block, each carrying the request's `message.usage` (the same message id, the last
//! line the final count). A subagent writes its own transcript in
//! `<transcript without .jsonl>/subagents/agent-<id>.jsonl`, next to `agent-<id>.meta.json`.

use std::fs;
use std::path::{Path, PathBuf};

use protocol::Tokens;
use serde_json::Value;

use super::clock;

/// A model request read from a line.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Request {
    /// What tells the lines of one request apart from another's (the message id).
    pub id: String,
    pub model: String,
    pub at_ms: u64,
    pub tokens: Tokens,
    /// Written by a subagent into the main transcript (older Claude Code versions): its id, or
    /// `"sidechain"` when it has none.
    pub sidechain: Option<String>,
}

/// The model request a transcript line reports, if it reports one.
pub fn request_of(line: &[u8]) -> Option<Request> {
    // Most lines are not answers: no JSON parsing for them (tool results can be megabytes).
    if !contains(line, b"\"usage\"") {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    let message = v.get("message")?;
    let usage = message.get("usage")?;
    let model = message.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty() && !m.starts_with('<'))?;
    let n = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
    let tokens = Tokens { input: n("input_tokens"), output: n("output_tokens"), cache_read: n("cache_read_input_tokens"), cache_write: n("cache_creation_input_tokens") };
    if tokens.is_zero() {
        return None;
    }
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let id = message.get("id").and_then(Value::as_str).map(str::to_string).or_else(|| text("requestId")).or_else(|| text("uuid"))?;
    let at_ms = text("timestamp").as_deref().and_then(clock::parse_iso_ms)?;
    let sidechain = (v.get("isSidechain").and_then(Value::as_bool) == Some(true)).then(|| text("agentId").unwrap_or_else(|| "sidechain".into()));
    Some(Request { id, model: bounded(model, 200), at_ms, tokens, sidechain })
}

fn bounded(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The folder of a transcript's subagents.
pub fn subagents_dir(transcript: &Path) -> PathBuf {
    transcript.with_extension("").join("subagents")
}

/// The subagent transcripts in `dir`: (agent id, path), by name.
pub fn subagent_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_prefix("agent-")?.strip_suffix(".jsonl")?.to_string();
            (!id.is_empty() && id.len() <= 128).then(|| (id, e.path()))
        })
        .collect();
    out.sort();
    out
}

/// The type of the subagent `id` (`agentType` of its meta file), when it says.
pub fn subagent_type(dir: &Path, id: &str) -> Option<String> {
    let path = dir.join(format!("agent-{id}.meta.json"));
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&path).ok()?;
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() < 64 * 1024) {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v.get("agentType").and_then(Value::as_str).map(|t| bounded(t, 100)).filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"parentUuid":"0c","isSidechain":false,"message":{"model":"claude-opus-5-5","id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":46524,"cache_read_input_tokens":21850,"output_tokens":174,"output_tokens_details":{"thinking_tokens":116}}},"requestId":"req_1","type":"assistant","uuid":"6d","timestamp":"2026-12-18T23:35:29.418Z","sessionId":"af"}"#;

    #[test]
    fn an_answer_line_gives_its_request() {
        let r = request_of(ANSWER.as_bytes()).unwrap();
        assert_eq!((r.id.as_str(), r.model.as_str(), r.at_ms, r.sidechain), ("msg_1", "claude-opus-5-5", 1_797_636_929_418, None));
        assert_eq!(r.tokens, Tokens { input: 2, output: 174, cache_read: 21850, cache_write: 46524 });
    }

    #[test]
    fn other_lines_give_nothing() {
        for line in [
            r#"{"type":"user","message":{"role":"user","content":"what is the usage of this?"},"timestamp":"2026-12-18T23:35:29.418Z"}"#,
            r#"{"type":"assistant","message":{"model":"<synthetic>","id":"m","usage":{"input_tokens":0,"output_tokens":0}},"timestamp":"2026-12-18T23:35:29.418Z"}"#,
            r#"{"type":"assistant","message":{"model":"claude-opus-5-5","id":"m","usage":{"input_tokens":0,"output_tokens":0}},"timestamp":"2026-12-18T23:35:29.418Z"}"#,
            r#"{"type":"assistant","message":{"model":"claude-opus-5-5","id":"m","usage":{"input_tokens":3}}}"#,
            r#"{"usage": not json"#,
            "",
        ] {
            assert_eq!(request_of(line.as_bytes()), None, "{line}");
        }
    }

    #[test]
    fn a_subagent_line_in_the_main_transcript_says_so() {
        let line = ANSWER.replace(r#""isSidechain":false"#, r#""isSidechain":true,"agentId":"a42""#);
        assert_eq!(request_of(line.as_bytes()).unwrap().sidechain.as_deref(), Some("a42"));
        let line = ANSWER.replace(r#""isSidechain":false"#, r#""isSidechain":true"#);
        assert_eq!(request_of(line.as_bytes()).unwrap().sidechain.as_deref(), Some("sidechain"));
    }

    #[test]
    fn subagents_are_found_next_to_the_transcript() {
        let root = std::env::temp_dir().join(format!("tcanvas-subagents-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let transcript = root.join("s1.jsonl");
        let dir = subagents_dir(&transcript);
        assert_eq!(dir, root.join("s1").join("subagents"));
        assert!(subagent_files(&dir).is_empty(), "no folder: none");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("agent-b2.jsonl"), "").unwrap();
        fs::write(dir.join("agent-a1.jsonl"), "").unwrap();
        fs::write(dir.join("agent-a1.meta.json"), r#"{"agentType":"Explore","model":"haiku"}"#).unwrap();
        fs::write(dir.join("notes.txt"), "").unwrap();
        let ids: Vec<String> = subagent_files(&dir).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["a1", "b2"]);
        assert_eq!(subagent_type(&dir, "a1").as_deref(), Some("Explore"));
        assert_eq!(subagent_type(&dir, "b2"), None);
        let _ = fs::remove_dir_all(&root);
    }
}
