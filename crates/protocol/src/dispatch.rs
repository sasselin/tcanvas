//! The dispatcher (#117): a coding agent that knows every tcanvas project and asks the app to
//! start tasks in them. The app tells the agent its projects (`AgentCmd::SetProjects`); a start
//! asked from the command line reaches the app as `AgentEvent::StartTaskRequest`, which runs the
//! same start as the Tasks tab and answers with `AgentCmd::StartTaskAnswer`.

use serde::{Deserialize, Serialize};

/// A project of the app, as the agent shows it to the dispatcher.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct ProjectEntry {
    /// The app's stable project id.
    pub id: String,
    pub name: String,
    /// WSL paths of the project's folders (its linked folder, its repository's worktrees).
    #[serde(default)]
    pub folders: Vec<String>,
}

/// What became of a `StartTaskRequest`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "kind")]
pub enum StartTaskOutcome {
    /// The task's terminal exists: its tmux session.
    Started {
        session: String,
    },
    Refused {
        reason: StartRefusal,
    },
}

/// Why the app did not start a task asked by an agent.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum StartRefusal {
    /// The setting "Let agents start tasks" is off.
    Disabled,
    /// Too many starts asked lately.
    RateLimited,
    /// No such project.
    UnknownProject,
    /// No such task in that project's list.
    UnknownTask,
    /// The task cannot be started without the person (finished, waiting for others, no task
    /// command, a branch checked out again, no worktree...).
    NotStartable,
    /// The app is busy with another start of that task, or cannot start one now.
    AppBusy,
    /// Planning or creating its worktree failed.
    Failed,
    /// A reason a newer app gives.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentCmd, AgentEvent, decode, encode};

    #[test]
    fn dispatch_messages_round_trip() {
        let cmd = AgentCmd::SetProjects { projects: vec![ProjectEntry { id: "p1".into(), name: "Web".into(), folders: vec!["/home/me/web".into()] }] };
        assert_eq!(decode::<AgentCmd>(&encode(&cmd)).unwrap(), cmd);
        for outcome in [StartTaskOutcome::Started { session: "tc_1".into() }, StartTaskOutcome::Refused { reason: StartRefusal::NotStartable }] {
            let cmd = AgentCmd::StartTaskAnswer { id: "r1".into(), outcome };
            assert_eq!(decode::<AgentCmd>(&encode(&cmd)).unwrap(), cmd);
        }
        let ev = AgentEvent::StartTaskRequest { id: "r1".into(), project: "p1".into(), task: "3".into(), requested_by: None };
        assert_eq!(decode::<AgentEvent>(&encode(&ev)).unwrap(), ev);
        let cmd = AgentCmd::EnsureDispatcherFolder { path: "/home/me/tcanvas-dispatcher".into() };
        assert_eq!(decode::<AgentCmd>(&encode(&cmd)).unwrap(), cmd);
        let ev = AgentEvent::DispatcherFolderReady { path: "/home/me/tcanvas-dispatcher".into(), ok: true };
        assert_eq!(decode::<AgentEvent>(&encode(&ev)).unwrap(), ev);
    }

    #[test]
    fn an_unknown_refusal_reads_as_unknown() {
        let cmd: AgentCmd = decode(r#"{"type":"StartTaskAnswer","id":"r","outcome":{"kind":"Refused","reason":"too_sunny"}}"#).unwrap();
        assert_eq!(cmd, AgentCmd::StartTaskAnswer { id: "r".into(), outcome: StartTaskOutcome::Refused { reason: StartRefusal::Unknown } });
    }
}
