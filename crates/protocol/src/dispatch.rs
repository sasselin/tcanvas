//! The dispatcher's messages: the app tells the agent its projects (`AgentCmd::SetProjects`), so
//! that `tcanvas-agent projects` and `task --project` work from any terminal, and a coding agent
//! asks for a task to be started (`tcanvas-agent task start`): the agent checks the request and
//! forwards it (`AgentEvent::StartTaskRequest`), the app starts the task as its Tasks panel does
//! and answers (`AgentCmd::StartTaskAnswer`).

use serde::{Deserialize, Serialize};

/// The app gives up on a start asked by an agent whose card did not open within this time (its
/// plan, its worktree, its recipe): refused, the start itself goes on.
pub const START_OPEN_LIMIT_SECS: u64 = 15 * 60;
/// The agent waits this long for the app's answer to a start request, then answers `AppBusy`
/// itself: longer than the app's own limit, so that the app's answer comes first.
pub const START_ANSWER_LIMIT_SECS: u64 = START_OPEN_LIMIT_SECS + 2 * 60;
const _: () = assert!(START_ANSWER_LIMIT_SECS > START_OPEN_LIMIT_SECS);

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
    /// The task cannot start: not in the inbox or to do, waiting for another task, already
    /// started (it has a terminal), or a start of it is already under way.
    NotStartable,
    /// The project has no task command (the person sets one in its Tasks tab).
    NoTaskCommand,
    /// The project's folder is not in a git repository: a task starts in a worktree only.
    NotAGitRepo,
    /// The task's branch exists already: checking it out again is the person's choice.
    BranchExists,
    /// Something only the person can settle first (the project's folder, its task list, its
    /// shell, an older agent, a task command tcanvas refuses, the main checkout).
    NeedsPerson,
    /// The request does not come from a terminal of the dispatcher's project.
    NotDispatcher,
    /// The app cannot start it now (another start in progress, a dialog open...).
    AppBusy,
    /// The start was tried and failed (worktree, recipe, terminal).
    Failed,
    /// A reason this side does not know (a newer peer).
    #[serde(other)]
    Unknown,
}
