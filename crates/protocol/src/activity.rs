//! What coding agents do in tcanvas's panes, as their hooks report it (the Activity view, #108).
//!
//! `tcanvas-agent hook <event>` appends one `ActivityEvent` per line to the pane's activity
//! journal; `tcanvas-agent serve` sends them to the app (`AgentEvent::Activity`) while the app
//! asks for them (`AgentCmd::WatchActivity`). Typed values only: never a tool's output nor a
//! file's contents, and no text beyond a short target, with what looks like a secret masked.
//!
//! Every field comes from a coding agent's payload, so from untrusted input: `ActivityEvent::sanitize`
//! bounds and cleans them, run by the agent both when it writes the journal and when it reads it
//! back (a journal is a file anyone of the user's could have written). An app shows them as text,
//! never runs them.

use serde::{Deserialize, Serialize};

/// Longest command line, search pattern or description kept as a target, in characters.
pub const TARGET_MAX_CHARS: usize = 80;
/// Longest file path or folder kept, in characters (its end is kept: the file name matters).
pub const PATH_MAX_CHARS: usize = 200;
/// Longest agent session id kept, in bytes.
pub const SESSION_ID_MAX_BYTES: usize = 512;
/// Longest subagent id kept, in bytes.
pub const AGENT_ID_MAX_BYTES: usize = 64;
/// Longest name kept (a tool, a subagent's type, a tool call's id), in bytes.
pub const NAME_MAX_BYTES: usize = 128;
/// Longest host kept, in bytes.
pub const HOST_MAX_BYTES: usize = 253;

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
    /// The agent's folder (`cwd`) then, on all but `SubagentStop` (on `Tool`: missing from older
    /// agents): ties a closed terminal's activity to its project, and is where a relative file or a
    /// command of that call is (at most `PATH_MAX_CHARS`, cut at the start).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The tool's name (`Edit`, `Bash`, `apply_patch`, `mcp__server__tool`...), for `Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// The tool call's id, when the agent gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    /// What the tool was about, in short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ActivityTarget>,
    /// For `Tool`: whether the call failed, when the agent's answer says so (an exit code, an
    /// error, an interruption); `None`: not said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<bool>,
    /// For a delegated task (`Task`, `Agent`): the subagent it went to (`agentId` of the tool's
    /// answer), which names that subagent after its task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_to: Option<String>,
}

/// One session's events in an `AgentEvent::Activity`, oldest first.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct SessionActivity {
    pub session: String,
    pub events: Vec<ActivityEvent>,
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
    /// A file: with the leading folder the agent ran in removed when the file is inside it
    /// (`/home/me/api/src/a.rs` from `/home/me/api` is `src/a.rs`), else as the agent gave it
    /// (at most `PATH_MAX_CHARS`, cut at the start).
    File { path: String },
    /// The first line of a command, secrets masked (at most `TARGET_MAX_CHARS`).
    Command { line: String },
    /// A search pattern or query, secrets masked (at most `TARGET_MAX_CHARS`).
    Search { pattern: String },
    /// The host of a URL (no user, password, port nor path).
    Host { host: String },
    /// What a delegated task is about (Claude Code's `Task`/`Agent` tool's `description`), secrets
    /// masked (at most `TARGET_MAX_CHARS`).
    Text { text: String },
    /// A target a newer agent knows.
    #[serde(other)]
    Unknown,
}

/// A control, bidi or other invisible character: never kept in what is shown.
pub fn is_hidden_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// An id or a name: not empty, at most `max` bytes, nothing invisible.
fn clean_id(v: Option<String>, max: usize) -> Option<String> {
    v.filter(|s| !s.trim().is_empty() && s.len() <= max && !s.chars().any(is_hidden_char))
}

/// A text on one line: not empty, at most `max` characters, nothing invisible (whitespace other
/// than a space is invisible here).
fn clean_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(|c| is_hidden_char(c) || (c.is_whitespace() && c != ' '))
}

impl ActivityEvent {
    /// The event with every field that is out of bounds or holds an invisible character left
    /// out (a target too: the event stays). The agent runs it on what it writes and on what it
    /// reads back; whatever passed once passes again unchanged.
    pub fn sanitize(self) -> Self {
        let path_ok = |p: &String| clean_text(p, PATH_MAX_CHARS);
        let target = self.target.filter(|t| match t {
            ActivityTarget::File { path } => path_ok(path),
            ActivityTarget::Command { line: text } | ActivityTarget::Search { pattern: text } | ActivityTarget::Text { text } => clean_text(text, TARGET_MAX_CHARS),
            ActivityTarget::Host { host } => {
                !host.is_empty() && host.len() <= HOST_MAX_BYTES && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'[' | b']' | b':'))
            }
            ActivityTarget::Unknown => true,
        });
        ActivityEvent {
            at_ms: self.at_ms,
            kind: self.kind,
            agent_session: clean_id(self.agent_session, SESSION_ID_MAX_BYTES),
            subagent: clean_id(self.subagent, AGENT_ID_MAX_BYTES),
            subagent_type: clean_id(self.subagent_type, NAME_MAX_BYTES),
            cwd: self.cwd.filter(path_ok),
            tool: clean_id(self.tool, NAME_MAX_BYTES),
            tool_use_id: clean_id(self.tool_use_id, NAME_MAX_BYTES),
            target,
            failed: self.failed,
            delegated_to: clean_id(self.delegated_to, AGENT_ID_MAX_BYTES),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentCmd, AgentEvent, decode, encode};

    fn sample() -> Vec<ActivityEvent> {
        let at_ms = 1_766_000_000_123;
        let event = |kind| ActivityEvent {
            at_ms,
            kind,
            agent_session: Some("4f1c".into()),
            subagent: None,
            subagent_type: None,
            cwd: None,
            tool: None,
            tool_use_id: None,
            target: None,
            failed: None,
            delegated_to: None,
        };
        vec![
            ActivityEvent { cwd: Some("/home/me/api".into()), ..event(ActivityKind::Prompt) },
            ActivityEvent {
                tool: Some("Edit".into()),
                tool_use_id: Some("toolu_01".into()),
                target: Some(ActivityTarget::File { path: "src/pdf.rs".into() }),
                failed: Some(false),
                ..event(ActivityKind::Tool)
            },
            ActivityEvent { subagent: Some("a1b2".into()), subagent_type: Some("Explore".into()), cwd: Some("/home/me/api".into()), ..event(ActivityKind::SubagentStart) },
            ActivityEvent {
                subagent: Some("a1b2".into()),
                tool: Some("Bash".into()),
                target: Some(ActivityTarget::Command { line: "cargo test".into() }),
                failed: Some(true),
                ..event(ActivityKind::Tool)
            },
            ActivityEvent { tool: Some("Task".into()), target: Some(ActivityTarget::Text { text: "Find the PDF code".into() }), ..event(ActivityKind::Tool) },
            ActivityEvent { tool: Some("Grep".into()), target: Some(ActivityTarget::Search { pattern: "fn total".into() }), ..event(ActivityKind::Tool) },
            ActivityEvent { tool: Some("WebFetch".into()), target: Some(ActivityTarget::Host { host: "docs.rs".into() }), ..event(ActivityKind::Tool) },
            ActivityEvent { subagent: Some("a1b2".into()), subagent_type: Some("Explore".into()), ..event(ActivityKind::SubagentStop) },
        ]
    }

    #[test]
    fn activity_round_trips() {
        let ev =
            AgentEvent::Activity { sessions: vec![SessionActivity { session: "tc_ab12".into(), events: sample() }, SessionActivity { session: "tc_cd34".into(), events: sample()[..1].to_vec() }] };
        let line = encode(&ev);
        assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
        assert_eq!(decode::<AgentEvent>(&line).unwrap(), ev);
        for on in [true, false] {
            assert_eq!(decode::<AgentCmd>(&encode(&AgentCmd::WatchActivity { on })).unwrap(), AgentCmd::WatchActivity { on });
        }
        // A journal line is one event on its own; a clean event goes through `sanitize` unchanged.
        for e in sample() {
            assert_eq!(serde_json::from_str::<ActivityEvent>(&serde_json::to_string(&e).unwrap()).unwrap(), e);
            assert_eq!(e.clone().sanitize(), e);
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
        assert!(matches!(decode::<AgentEvent>(old).unwrap(), AgentEvent::Hello { activity: false, hooks_outdated: false, merge: true, .. }));
    }

    /// Outdated hooks travel as `Missing` plus a flag of their own: an older app, which knows only
    /// `Installed`, `Missing` and `Unsupported`, still reads the `Hello` (and offers to install).
    #[test]
    fn outdated_hooks_read_as_missing_for_an_older_app() {
        let ev = AgentEvent::HooksChanged { hooks: crate::Hooks::Missing, hooks_outdated: true };
        let line = encode(&ev);
        assert!(line.contains(r#""hooks":"Missing""#), "{line}");
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        enum OlderHooks {
            Installed,
            Missing,
            Unsupported,
        }
        #[derive(serde::Deserialize)]
        #[serde(tag = "type")]
        #[allow(dead_code)]
        enum OlderEvent {
            HooksChanged { hooks: OlderHooks },
        }
        assert!(matches!(serde_json::from_str::<OlderEvent>(&line).unwrap(), OlderEvent::HooksChanged { hooks: OlderHooks::Missing }));
    }

    #[test]
    fn sanitize_leaves_out_what_is_unsafe_to_show() {
        let base = ActivityEvent {
            at_ms: 1,
            kind: ActivityKind::Tool,
            agent_session: None,
            subagent: None,
            subagent_type: None,
            cwd: None,
            tool: None,
            tool_use_id: None,
            target: None,
            failed: Some(true),
            delegated_to: None,
        };
        let odd = ActivityEvent {
            agent_session: Some("s".repeat(SESSION_ID_MAX_BYTES + 1)),
            subagent: Some("a\u{202e}b".into()),
            subagent_type: Some("  ".into()),
            cwd: Some(format!("/{}", "d".repeat(PATH_MAX_CHARS))),
            tool: Some("Bash\u{200b}".into()),
            tool_use_id: Some("t".repeat(NAME_MAX_BYTES + 1)),
            target: Some(ActivityTarget::Command { line: "echo a\nrm -rf b".into() }),
            delegated_to: Some("a\u{2068}b".into()),
            ..base.clone()
        };
        assert_eq!(odd.sanitize(), base);
        for target in [
            ActivityTarget::Command { line: "x".repeat(TARGET_MAX_CHARS + 1) },
            ActivityTarget::Search { pattern: "\u{2066}x".into() },
            ActivityTarget::Text { text: "a\tb".into() },
            ActivityTarget::File { path: "a\u{7}".into() },
            ActivityTarget::Host { host: "bad host".into() },
        ] {
            assert_eq!(ActivityEvent { target: Some(target.clone()), ..base.clone() }.sanitize().target, None, "{target:?}");
        }
        assert_eq!(ActivityEvent { delegated_to: Some("a".repeat(AGENT_ID_MAX_BYTES + 1)), ..base.clone() }.sanitize(), base);
        let fine = ActivityEvent {
            cwd: Some("/home/me/café".into()),
            delegated_to: Some("a2443dd0c69f190b1".into()),
            target: Some(ActivityTarget::Command { line: "grep -n 'é ü' src".into() }),
            ..base.clone()
        };
        assert_eq!(fine.clone().sanitize(), fine);
    }
}
