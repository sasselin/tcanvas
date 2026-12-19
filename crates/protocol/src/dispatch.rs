//! The dispatcher's messages: the app tells the agent its projects (`AgentCmd::SetProjects`), so
//! that `tcanvas-agent projects` and `task --project` work from any terminal, and a coding agent
//! asks for a task to be started (`tcanvas-agent task start`): the agent checks the request and
//! forwards it (`AgentEvent::StartTaskRequest`), the app starts the task as its Tasks panel does
//! and answers (`AgentCmd::StartTaskAnswer`).

use serde::{Deserialize, Serialize};

/// One tcanvas project, as the app knows it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct ProjectEntry {
    /// The app's id of the project (stable while it exists).
    pub id: String,
    pub name: String,
    /// WSL paths of the project's folders (its groups' and worktrees' roots), most relevant first.
    #[serde(default)]
    pub folders: Vec<String>,
}

/// What became of a request to start a task.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "kind")]
pub enum StartTaskOutcome {
    /// Started: the tmux session of the task's terminal.
    Started {
        session: String,
    },
    Refused {
        reason: StartRefusal,
    },
}

/// Why a start was refused. Typed: the command line puts it in words.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum StartRefusal {
    /// Starts asked by agents are turned off (a setting of the app).
    Disabled,
    /// Too many starts lately, or too many tasks started this way still running.
    RateLimited,
    UnknownProject,
    UnknownTask,
    /// The task cannot start: not in the inbox or to do, waiting for another task, or a start of
    /// it is already under way.
    NotStartable,
    /// The app cannot start it now (another start in progress, a dialog open...).
    AppBusy,
    /// The start was tried and failed (worktree, recipe, terminal).
    Failed,
    /// A reason this side does not know (a newer peer).
    #[serde(other)]
    Unknown,
}
