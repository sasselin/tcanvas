//! What coding agents do in tcanvas's panes, as their hooks report it (the Activity view, #108).
//!
//! `tcanvas-agent hook <event>` appends one `ActivityEvent` per line to the pane's activity
//! journal; `tcanvas-agent serve` sends them to the app (`AgentEvent::Activity`) while the app
//! asks for them (`AgentCmd::WatchActivity`). Typed values only: never a tool's output nor a
//! file's contents, and no text beyond a short target.
//!
//! Every field comes from a coding agent's payload, so from untrusted input: the agent bounds and
//! cleans them when it writes the journal, and an app shows them as text, never runs them.

use serde::{Deserialize, Serialize};

/// Longest command line or search pattern kept as a target, in characters.
pub const TARGET_MAX_CHARS: usize = 80;
/// Longest file path kept as a target, in characters (its end is kept: the file name matters).
pub const PATH_MAX_CHARS: usize = 200;

/// One thing a coding agent did, as its hook reported it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct ActivityEvent {
    /// When the hook ran: Unix time in milliseconds.
    pub at_ms: u64,
    pub kind: ActivityKind,
    /// The agent's own session id (for a subagent, its parent's: `subagent` tells them apart).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<String>,
    /// The subagent the event comes from, or that starts or stops (`agent_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    /// That subagent's type (`agent_type`: `Explore`, `general-purpose`, a custom agent's name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    /// The tool's name (`Edit`, `Bash`, `apply_patch`, `mcp__server__tool`...), for `Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// The tool call's id, when the agent gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    /// What the tool was about, in short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ActivityTarget>,
}

/// What happened.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// The user submitted a prompt (prompts an agent submits by itself are not reported).
    Prompt,
    /// A tool call ended.
    Tool,
    /// A subagent started (`subagent` names it).
    SubagentStart,
    /// A subagent stopped.
    SubagentStop,
    /// A kind a newer agent knows: an app reading it shows nothing for it.
    #[serde(other)]
    Unknown,
}

/// What a tool call was about, in short.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "kind")]
pub enum ActivityTarget {
    /// A file: relative to the session's folder when it is inside it, else as the agent gave it
    /// (at most `PATH_MAX_CHARS`, cut at the start).
    File { path: String },
    /// The first line of a command (at most `TARGET_MAX_CHARS`).
    Command { line: String },
    /// A search pattern or query (at most `TARGET_MAX_CHARS`).
    Search { pattern: String },
    /// The host of a URL (no user, password, port nor path).
    Host { host: String },
    /// A target a newer agent knows.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentCmd, AgentEvent, decode, encode};

    fn sample() -> Vec<ActivityEvent> {
        let at_ms = 1_766_000_000_123;
        let event = |kind| ActivityEvent { at_ms, kind, agent_session: Some("4f1c".into()), subagent: None, subagent_type: None, tool: None, tool_use_id: None, target: None };
        vec![
            event(ActivityKind::Prompt),
            ActivityEvent { tool: Some("Edit".into()), tool_use_id: Some("toolu_01".into()), target: Some(ActivityTarget::File { path: "src/pdf.rs".into() }), ..event(ActivityKind::Tool) },
            ActivityEvent { subagent: Some("a1b2".into()), subagent_type: Some("Explore".into()), ..event(ActivityKind::SubagentStart) },
            ActivityEvent { subagent: Some("a1b2".into()), tool: Some("Bash".into()), target: Some(ActivityTarget::Command { line: "cargo test".into() }), ..event(ActivityKind::Tool) },
            ActivityEvent { tool: Some("Grep".into()), target: Some(ActivityTarget::Search { pattern: "fn total".into() }), ..event(ActivityKind::Tool) },
            ActivityEvent { tool: Some("WebFetch".into()), target: Some(ActivityTarget::Host { host: "docs.rs".into() }), ..event(ActivityKind::Tool) },
            ActivityEvent { subagent: Some("a1b2".into()), subagent_type: Some("Explore".into()), ..event(ActivityKind::SubagentStop) },
        ]
    }

    #[test]
    fn activity_round_trips() {
        let ev = AgentEvent::Activity { session: "tc_ab12".into(), events: sample() };
        let line = encode(&ev);
        assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
        assert_eq!(decode::<AgentEvent>(&line).unwrap(), ev);
        for on in [true, false] {
            assert_eq!(decode::<AgentCmd>(&encode(&AgentCmd::WatchActivity { on })).unwrap(), AgentCmd::WatchActivity { on });
        }
        // A journal line is one event on its own.
        for e in sample() {
            assert_eq!(serde_json::from_str::<ActivityEvent>(&serde_json::to_string(&e).unwrap()).unwrap(), e);
        }
    }

    #[test]
    fn what_a_newer_agent_adds_is_read_as_unknown() {
        let line = r#"{"at_ms":1,"kind":"compacted","target":{"kind":"Symbol","name":"total"},"cost":3}"#;
        let e: ActivityEvent = serde_json::from_str(line).unwrap();
        assert_eq!((e.kind, e.target), (ActivityKind::Unknown, Some(ActivityTarget::Unknown)));
        // The fewest fields an event can have.
        let e: ActivityEvent = serde_json::from_str(r#"{"at_ms":2,"kind":"prompt"}"#).unwrap();
        assert_eq!((e.kind, e.agent_session, e.tool), (ActivityKind::Prompt, None, None));
    }

    #[test]
    fn an_older_hello_has_no_activity() {
        let old = r#"{"type":"Hello","version":"0.2.0","hooks":"Installed","send_text":true,"tasks":true,"task_links":true,"worktree_refresh":true,"review":true,"merge":true}"#;
        assert!(matches!(decode::<AgentEvent>(old).unwrap(), AgentEvent::Hello { activity: false, merge: true, .. }));
    }
}
