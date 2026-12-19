//! Codex reports each model request to its `PostModelRequest` hook, with the request's
//! `token_usage`. `tcanvas-agent hook PostModelRequest` appends one line per request to a file of
//! its pane (`<state>/usage/codex/<pane>.jsonl`), which `serve` reads. The file is capped: past
//! `MAX_FILE_BYTES` its older half is dropped (each line has its own id, so nothing is counted
//! twice when it is read again). Nothing here may fail the hook: every error is ignored.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use protocol::Tokens;
use serde_json::{Value, json};

use super::clock;

/// A pane's file stays under this size.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// The hook events that report a model request.
pub fn is_model_request(event: &str) -> bool {
    event.eq_ignore_ascii_case("postmodelrequest")
}

/// A request read from a pane's file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Request {
    pub id: String,
    pub at_ms: u64,
    /// Codex's session id (a subagent's request carries its parent's).
    pub session: String,
    pub model: String,
    pub cwd: Option<String>,
    pub subagent: Option<String>,
    pub subagent_type: Option<String>,
    pub tokens: Tokens,
}

fn text(v: &Value, key: &str, max: usize) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)).map(str::to_string)
}

/// The tokens of a `token_usage`: OpenAI counts cached input inside the input; here the input
/// excludes it. `None` without usage (a failed or cancelled request may have none).
pub fn tokens_of(usage: &Value) -> Option<Tokens> {
    let usage = usage.get("last_token_usage").filter(|u| u.is_object()).unwrap_or(usage);
    if !usage.is_object() {
        return None;
    }
    let n = |names: &[&str]| names.iter().find_map(|k| usage.get(*k).and_then(Value::as_u64)).unwrap_or(0);
    let input = n(&["input_tokens", "input"]);
    let cached = n(&["cached_input_tokens", "cache_read_input_tokens"]).max(usage.pointer("/input_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0));
    let tokens = Tokens { input: input.saturating_sub(cached), output: n(&["output_tokens", "output"]), cache_read: cached, cache_write: n(&["cache_creation_input_tokens"]) };
    (!tokens.is_zero()).then_some(tokens)
}

/// The line a hook payload becomes (`None`: no usage, or no session).
pub fn line_of(payload: &Value, at_ms: u64, pid: u32) -> Option<String> {
    let tokens = tokens_of(payload.get("token_usage")?)?;
    let session = text(payload, "session_id", 512)?;
    let model = text(payload, "model", 200).unwrap_or_else(|| "unknown".into());
    let line = json!({
        "id": format!("{at_ms}-{pid}"),
        "at_ms": at_ms,
        "session": session,
        "model": model,
        "cwd": text(payload, "cwd", 4096),
        "agent_id": text(payload, "agent_id", 128),
        "agent_type": text(payload, "agent_type", 100),
        "tokens": tokens,
    });
    Some(line.to_string())
}

/// A line of a pane's file.
pub fn request_of(line: &[u8]) -> Option<Request> {
    let v: Value = serde_json::from_slice(line).ok()?;
    Some(Request {
        id: text(&v, "id", 100)?,
        at_ms: v.get("at_ms")?.as_u64()?,
        session: text(&v, "session", 512)?,
        model: text(&v, "model", 200)?,
        cwd: text(&v, "cwd", 4096),
        subagent: text(&v, "agent_id", 128),
        subagent_type: text(&v, "agent_type", 100),
        tokens: serde_json::from_value(v.get("tokens")?.clone()).ok()?,
    })
}

/// The folder of the panes' files.
pub fn dir(state: &Path) -> PathBuf {
    state.join("codex")
}

/// A pane's file: `$TMUX_PANE` (`%12`) without its sign; `None` for anything else.
pub fn pane_file(state: &Path, pane: &str) -> Option<PathBuf> {
    let id = pane.strip_prefix('%')?;
    (!id.is_empty() && id.len() <= 10 && id.bytes().all(|b| b.is_ascii_digit())).then(|| dir(state).join(format!("{id}.jsonl")))
}

/// Appends `line` to `path`, after dropping the older half of a file grown past `max` bytes. The
/// file is locked meanwhile (`flock`): hooks writing at the same moment never lose a line, and the
/// cut is made in place (a reader sees a shorter file and reads it again).
pub fn append(path: &Path, line: &str, max: u64) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::fd::AsRawFd;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new().create(true).read(true).append(true).open(path)?;
    // SAFETY: `flock` on a descriptor this function owns; released when the file closes.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let len = file.metadata()?.len();
    if len + line.len() as u64 + 1 > max && len > 0 {
        let mut text = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut text)?;
        let half = text.len() / 2;
        let start = text[half..].iter().position(|&b| b == b'\n').map_or(text.len(), |i| half + i + 1);
        file.set_len(0)?;
        // Append mode: what follows goes at the (new) end.
        file.write_all(&text[start..])?;
    }
    // One write of the whole line.
    file.write_all(format!("{line}\n").as_bytes())
}

/// What `tcanvas-agent hook PostModelRequest` does with the payload, in pane `pane`.
pub fn record(payload: Option<&Value>, pane: &str) {
    let (Some(payload), Some(path)) = (payload, pane_file(&super::state_dir(), pane)) else { return };
    if let Some(line) = line_of(payload, clock::now_ms(), std::process::id()) {
        let _ = append(&path, &line, MAX_FILE_BYTES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_becomes_a_line_and_back() {
        let payload = json!({
            "session_id": "019a-codex", "model": "gpt-5-codex", "cwd": "/home/me/shop", "turn_id": "t1", "status": "completed",
            "token_usage": {"input_tokens": 1200, "cached_input_tokens": 1000, "output_tokens": 80, "reasoning_output_tokens": 30, "total_tokens": 1280},
        });
        let line = line_of(&payload, 1_700_000_000_000, 42).unwrap();
        let r = request_of(line.as_bytes()).unwrap();
        assert_eq!(
            (r.id.as_str(), r.at_ms, r.session.as_str(), r.model.as_str(), r.cwd.as_deref(), r.subagent),
            ("1700000000000-42", 1_700_000_000_000, "019a-codex", "gpt-5-codex", Some("/home/me/shop"), None)
        );
        assert_eq!(r.tokens, Tokens { input: 200, output: 80, cache_read: 1000, cache_write: 0 });
        let sub = json!({"session_id": "s", "model": "m", "agent_id": "a7", "agent_type": "worker", "token_usage": {"input_tokens": 5}});
        let r = request_of(line_of(&sub, 1, 1).unwrap().as_bytes()).unwrap();
        assert_eq!((r.subagent.as_deref(), r.subagent_type.as_deref()), (Some("a7"), Some("worker")));
    }

    #[test]
    fn other_shapes_of_usage_are_read_too() {
        assert_eq!(tokens_of(&json!({"input_tokens": 10, "input_tokens_details": {"cached_tokens": 4}, "output_tokens": 2})), Some(Tokens { input: 6, output: 2, cache_read: 4, cache_write: 0 }));
        assert_eq!(
            tokens_of(&json!({"total_token_usage": {"input_tokens": 999}, "last_token_usage": {"input_tokens": 9}})),
            Some(Tokens { input: 9, ..Tokens::default() }),
            "the request's own, not the session's"
        );
        assert_eq!(tokens_of(&json!({"input_tokens": 0})), None);
        assert_eq!(tokens_of(&Value::Null), None);
        assert_eq!(line_of(&json!({"session_id": "s", "token_usage": null}), 1, 1), None, "a failed request without usage");
        assert_eq!(line_of(&json!({"token_usage": {"input_tokens": 3}}), 1, 1), None, "no session");
        assert_eq!(request_of(b"not json"), None);
    }

    #[test]
    fn only_a_pane_id_names_a_file() {
        let state = Path::new("/s");
        assert_eq!(pane_file(state, "%12"), Some(PathBuf::from("/s/codex/12.jsonl")));
        for bad in ["12", "%", "%../x", "%1/2", ""] {
            assert_eq!(pane_file(state, bad), None, "{bad}");
        }
    }

    #[test]
    fn the_file_keeps_its_newer_half_past_its_cap() {
        let dir = std::env::temp_dir().join(format!("tcanvas-codex-cap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("codex").join("1.jsonl");
        for i in 0..40 {
            append(&path, &format!("line {i:02}"), 100).unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.len() <= 100, "{}", text.len());
        assert!(text.ends_with("line 39\n") && text.lines().all(|l| l.starts_with("line ")), "whole lines, the newest kept: {text}");
        let _ = fs::remove_dir_all(&dir);
    }
}
