//! Event bus: the only way for one slice to act on another.

use protocol::{AgentCmd, AgentEvent, LocalBranch, MergeStrategy, Problem, TaskStatus, TermStatus, WorktreeBranch};

use super::world::{CardId, CommandTemplate, ProjectId, QuickMessage, TaskSettings};
use crate::shell::repo::RepoKey;

/// The task a card is started for, as its staged file hands it to the command: never spliced
/// into a command line, only written to private files the shell reads into variables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskEnv {
    pub reference: String,
    /// One line.
    pub title: String,
    /// The whole prompt (`features::tasks::start::build_prompt`).
    pub prompt: String,
}

/// A card started for a task: its id is chosen up front (the task records its session).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskCard {
    pub card: CardId,
    pub project: ProjectId,
    /// Its folder: the task's worktree, or the group's folder outside git.
    pub cwd: String,
    /// The group's task command, its placeholders expanded (`features::tasks::start::expand_command`).
    pub command: String,
    /// A worktree recipe's setup command, accepted: run first, the command only if it succeeded.
    pub setup: Option<String>,
    pub task: TaskEnv,
}

/// The worktree a task's start would create (the `tasks` slice asks, the `worktrees` slice
/// answers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskWorktreeSpec {
    pub project: ProjectId,
    /// The task's id.
    pub task: String,
    pub branch: WorktreeBranch,
    /// Its folder name (`protocol::folder_for_branch`).
    pub folder: String,
    /// The group's location template (`None`: the default one).
    pub location: Option<String>,
}

/// What a repository's recipe will do to a new worktree, as the start's confirmation shows it
/// (translated by the `worktrees` slice).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeSummary {
    /// The recipe's file and its problem, if any, then one line per pattern: (text, refused).
    pub lines: Vec<(String, bool)>,
    /// The setup command, every character shown for what it is.
    pub setup: Option<String>,
    /// The user accepted that very setup command for this repository before.
    pub setup_accepted: bool,
}

/// The `worktrees` slice's answer to `Event::PlanTaskWorktree`, with its checks of that very
/// request (the same as the new-worktree dialog's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskWorktreePlan {
    pub spec: TaskWorktreeSpec,
    /// The repository's local branches, sorted, with where each is checked out.
    pub branches: Vec<LocalBranch>,
    pub default_branch: Option<String>,
    /// The folder the worktree would get.
    pub path: Option<String>,
    /// When the folder is taken: the first free one.
    pub free_folder: Option<String>,
    /// The folder is not ignored by git: the pattern that would be added to `info/exclude`.
    pub exclude: Option<String>,
    /// What is wrong with the request (empty: it can be created).
    pub problems: Vec<Problem>,
    pub recipe: Option<RecipeSummary>,
}

/// A worktree to create for a task, through the same creation as the new-worktree dialog: once it
/// went through (and the recipe's copies and links are done), its card opens in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskWorktreeOrder {
    pub spec: TaskWorktreeSpec,
    /// Add the folder to `info/exclude` (ticked by the user).
    pub exclude: bool,
    /// Run the recipe's setup command in the card first (ticked by the user).
    pub run_setup: bool,
    /// The card to open (its `cwd` is the new worktree's folder once it is there).
    pub card: TaskCard,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    WaitingInput,
    Failed(i32),
    Finished {
        secs: u64,
    },
    Stopped,
    /// The terminal was moved to this group. Information only.
    Moved(String),
    /// Text copied to the clipboard from this terminal (tmux selection).
    Copied,
    /// Text sent to this terminal by the app did not arrive, for this reason (kept on the card).
    NotSent(SendRefusal),
    /// Text sent to this terminal by the app was typed in but not submitted, for this reason.
    NotSubmitted(SendRefusal),
}

/// Exit code of a Ctrl+C: not a failure worth reporting.
pub const SIGINT_EXIT: i32 = 130;

/// The alert a status calls for, whatever came before: waiting for an answer, failed (not a
/// Ctrl+C), stopped. `None` for a status that needs nobody.
pub fn alert(status: TermStatus) -> Option<Notice> {
    match status {
        TermStatus::WaitingInput => Some(Notice::WaitingInput),
        TermStatus::Exited(code) if code != SIGINT_EXIT => Some(Notice::Failed(code)),
        TermStatus::Dead => Some(Notice::Stopped),
        _ => None,
    }
}

/// Why a card did not take the text sent to it (`Event::SendText`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendRefusal {
    /// No such card (closed meanwhile).
    NoCard,
    /// Its session is not up yet: terminal still starting, its shell not shown yet, or its start
    /// command not taken yet.
    Starting,
    /// Its terminal could not start.
    NotStarted,
    /// Its session ended (or its tmux client stopped).
    Ended,
    /// The agent, which delivers text through tmux, is not connected.
    NoAgent,
    /// The agent is too old to deliver text.
    AgentTooOld,
    /// The agent did not answer in time: the text may or may not have arrived.
    NoAnswer,
    /// The agent stopped (or was replaced) before answering: the text may or may not have arrived.
    AgentStopped,
    /// tmux knows no such session.
    NoSession,
    /// Its pane shows a tmux screen (tmux's mode name: `clock-mode`, `tree-mode`...) that would
    /// take the keys.
    Busy(String),
    /// The agent could not get to it within its time limit: never sent.
    Expired,
    /// Asked only for a coding agent that expects a message, and none does there.
    NotReady,
    /// Several lines for a coding agent, which would not get them as one text (`known`), or tmux
    /// cannot tell.
    SeveralLines { known: bool },
    /// tmux refused it (its message).
    Failed(String),
}

/// What became of an `Event::SendText`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendOutcome {
    /// tmux pasted it into the card's session (and pressed Enter, when asked).
    Sent,
    /// Empty text: nothing to send, nothing sent.
    Empty,
    /// Not sent: the card says why, with the text kept for copying.
    Refused(SendRefusal),
    /// Pasted, but the Enter could not be pressed, for this reason: the text waits in the input
    /// line (not offered again: sending it again would type it twice).
    PastedNotSubmitted(SendRefusal),
}

#[derive(Clone, Debug)]
pub enum Event {
    /// New terminal, placed in its group's tiles by the placement setting. `command`: a
    /// command line its shell runs once, in its folder, when its session is created (`None`:
    /// just the shell). `setup`: run by its shell first, the command only if it succeeded (a
    /// worktree recipe's, accepted by the user). `cwd`: its folder (`None`: the repository picked in
    /// the group, else its linked folder).
    NewCard {
        project: Option<ProjectId>,
        command: Option<String>,
        setup: Option<String>,
        cwd: Option<String>,
    },
    /// A new terminal made by hand in one repository of a project that has several (its key), or in its
    /// whole folder whichever repository is picked (the project's id), running
    /// `command` if there is one: placed, and given the keyboard, as `NewCard` without a folder.
    NewCardIn {
        repo: RepoKey,
        command: Option<String>,
    },
    /// Picks one repository of a project that has several (its key), or its whole folder again (the
    /// project's id): the "Changes" tab lists it alone, new terminals open in it (`changes` slice).
    PickRepo(RepoKey),
    /// Adds a repository to the project, wherever it is (its absolute path), or shows it again; or takes
    /// one added out of the project (its files stay). Saved.
    AddRepo {
        project: ProjectId,
        path: String,
    },
    RemoveRepo {
        project: ProjectId,
        path: String,
    },
    /// Shows and follows a repository of the project's folder (its path), or no longer does (saved).
    ShowRepo {
        project: ProjectId,
        path: String,
        shown: bool,
    },
    /// A card started for a task, in a folder that exists (a worktree reused, a folder outside
    /// git), or once its worktree was created.
    NewTaskCard(Box<TaskCard>),
    /// Asks what creating a task's worktree would give (`worktrees` slice); answered by
    /// `TaskWorktreePlanned`.
    PlanTaskWorktree(Box<TaskWorktreeSpec>),
    TaskWorktreePlanned(Box<TaskWorktreePlan>),
    /// Creates a worktree for a task, then opens its card (`worktrees` slice); answered by
    /// `TaskWorktreeCreated` or `TaskWorktreeFailed`.
    CreateTaskWorktree(Box<TaskWorktreeOrder>),
    TaskWorktreeCreated {
        project: ProjectId,
        task: String,
        path: String,
        branch: String,
    },
    TaskWorktreeFailed {
        project: ProjectId,
        task: String,
        problem: Problem,
    },
    /// Makes the group's template `n` the one that starts its tasks (`projects` slice).
    UseTaskTemplate(ProjectId, usize),
    /// Adds a command template to a group, as the one that starts its tasks.
    AddTaskTemplate(ProjectId, CommandTemplate),
    /// Replaces how a group starts its tasks.
    SetProjectTaskSettings(ProjectId, TaskSettings),
    /// Sets where a group's new worktrees go (`None`: the default location).
    SetProjectWorktreeLocation(ProjectId, Option<String>),
    /// Remembers how the group's branches are merged from the review (`projects` slice).
    SetProjectMergeStrategy(ProjectId, MergeStrategy),
    /// Opens the group's cleanup window on one of its repository's worktrees, with its removal's
    /// confirmation (and its branch's, with `delete_branch`) when the cleanup's own rule allows it;
    /// otherwise the window says why it is kept (`worktrees` slice). `project`: the repository's key.
    RemoveWorktree {
        project: RepoKey,
        path: String,
        delete_branch: bool,
    },
    /// Moves a task of the group's list to `status`, refused if it is no longer `from` (`tasks`
    /// slice: a normal change of the list, by the user's click).
    SetTaskStatus {
        project: ProjectId,
        task: String,
        status: TaskStatus,
        from: TaskStatus,
    },
    /// Opens the new-worktree dialog of a group, or of one of its repositories.
    NewWorktree(RepoKey),
    /// A toast about no terminal (texts already translated).
    Inform {
        title: String,
        body: String,
    },
    /// Replaces a group's command templates.
    SetProjectTemplates(ProjectId, Vec<CommandTemplate>),
    /// Replaces a group's quick messages.
    SetProjectMessages(ProjectId, Vec<QuickMessage>),
    /// Opens the editor of a group's quick messages.
    EditQuickMessages(ProjectId),
    /// Sends text to this card's session, and to no other: one paste through tmux (bracketed when
    /// the application asked for it), then Enter as its own key when `enter` is set. The only way
    /// for a slice to type into a terminal; answered by `TextSendOutcome`, once tmux took it.
    /// `only_if_ready`: only to a coding agent that expects a message, never to one asking for a
    /// permission or a choice, nor to a shell (checked again just before the paste and the Enter).
    SendText {
        card: CardId,
        text: String,
        enter: bool,
        only_if_ready: bool,
        /// With `only_if_ready`: the very agent it is for (`SessionInfo::message_to`).
        agent: Option<String>,
    },
    /// What became of a `SendText` to this card (`only_if_ready`: as it was asked, which tells a
    /// reply from a quick message sent to the same card meanwhile). After a `NoAnswer`, a second one
    /// comes if the agent answers late.
    TextSendOutcome {
        card: CardId,
        /// The text, as it was asked.
        text: String,
        outcome: SendOutcome,
        only_if_ready: bool,
    },
    /// Gives the keyboard to this terminal; once Escape gives it back, if a reply is being written.
    FocusCard(CardId),
    Unfocus,
    /// Takes the keyboard away from the terminal that has it, until `ReturnKeyboard`.
    BorrowKeyboard,
    /// Gives the keyboard back to the terminal it was borrowed from, unless another one took it or
    /// that one is out of sight. To the field of the open reply, if there is one.
    ReturnKeyboard,
    /// Goes to the card: opens its project, shows it in its tile (full screen moves to it when
    /// another terminal of its project is), then gives it the keyboard.
    GoToCard(CardId),
    /// Like `GoToCard`, without giving it the keyboard.
    ShowCard(CardId),
    /// Full screen for this terminal, or back to the layout when its project shows one (`tiles`).
    ToggleFullScreen(CardId),
    /// A new plain terminal on that side of this one, which keeps the share of the settings
    /// (`terminal_card`, as `NewCard`).
    SplitCard {
        card: CardId,
        side: crate::features::tiles::Side,
    },
    /// Changes a terminal's text size (`tiles`).
    TextSize(CardId, crate::features::tiles::TextChange),
    /// Goes to the tile next to the focused terminal's, on that side (`tiles`).
    FocusNeighbor(crate::features::tiles::Side),
    /// The focused terminal trades places with the one in the tile next to it (`tiles`).
    SwapNeighbor(crate::features::tiles::Side),
    /// Opens a project's space (the only one visible).
    EnterSpace(ProjectId),
    RenameCard(CardId, Option<String>),
    /// Asks for confirmation before closing the terminal.
    RequestClose(CardId),
    /// Kills the tmux session (the shell and all its processes) and removes the card.
    KillCard(CardId),
    /// Reattaches (or recreates) the session of a card whose tmux client stopped.
    RespawnCard(CardId),
    /// Removes the card without touching the tmux session.
    RemoveCard(CardId),
    /// New empty group: opened, its name ready to be typed.
    NewProject,
    RenameProject(ProjectId, String),
    SetProjectCwd(ProjectId, Option<String>),
    SetProjectColor(ProjectId, [u8; 3]),
    /// Moves a group to this position in the list (and its Ctrl+Shift+<n> shortcut).
    MoveProject(ProjectId, usize),
    /// Sorts the groups by name (A to Z, ignoring case), once: they can still be dragged after.
    SortProjects,
    /// Removes the group, once its terminals are closed.
    RemoveProject(ProjectId),
    /// Asks for confirmation before closing the group and all its terminals.
    RequestCloseProject(ProjectId),
    /// Moves a terminal to another group, into its tiles ("Move to" menu).
    AssignCard {
        card: CardId,
        project: ProjectId,
    },
    /// Links two groups (undirected, at most one wire per pair).
    AddWire(ProjectId, ProjectId),
    RemoveWire(ProjectId, ProjectId),
    Agent(AgentEvent),
    /// Collapses or expands the rail on the left.
    ToggleRail,
    /// Opens the activity view in the room of the tiles, or closes it (`activity`).
    ToggleActivity,
    /// Shows or hides the list of the "Your turn" queue, in the rail (expanded if it was not).
    ToggleQueue,
    /// Opens the drawer on its "Changes" tab, or closes it if that tab is the open one.
    ToggleChanges,
    /// Sets the height of the drawer (`None`: the default).
    SetDrawerHeight(Option<f32>),
    /// Sets the width of the list next to the diff (`None`: the default).
    SetChangesListWidth(Option<f32>),
    /// Wraps the long diff lines, or not.
    WrapDiff(bool),
    /// Shows the old text next to the new one in diffs, or both in one column.
    SideBySideDiff(bool),
    /// Closes the drawer, whatever it shows (a terminal went full screen).
    CloseDrawer,
    /// Opens the drawer on its "Tasks" tab, or closes it if that tab is the open one.
    ToggleTasks,
    /// Opens the drawer on its "Changes" tab, whatever it shows.
    ShowChanges,
    /// The "Changes" tab shows this worktree folder of the group's repository instead of the
    /// group's folder (`None`: the group's folder again), or instead of the repository named by its key.
    ViewWorktree(RepoKey, Option<String>),
    /// The "Changes" tab shows where an agent works: the worktree of the repository `repo` that holds
    /// `path` (`changes` slice, then `ViewWorktree`).
    ShowWork {
        repo: RepoKey,
        path: String,
    },
    /// Opens the group's space and the drawer's "Tasks" tab, on this task (its id).
    ShowTask {
        project: ProjectId,
        task: String,
    },
    /// Opens the "Changes" tab of a group in review mode on one of its repository's worktrees
    /// (`path`: its folder, which may differ from the group's), against the default branch
    /// (`changes` slice). `project`: the group, or one of its repositories.
    ReviewWorktree {
        project: RepoKey,
        path: String,
    },
    /// Command to forward to the agent.
    ToAgent(AgentCmd),
    /// The link to the agent closed: whatever it was asked and has not answered never will be.
    AgentLost,
    /// A card's tmux client stopped without being asked to.
    PtyExited(CardId),
    Notify(CardId, Notice),
    /// Information about a group, shown as a toast that opens the group when clicked: e.g. the
    /// answer to a worktree cleanup whose window was closed meanwhile.
    GroupNotice {
        project: ProjectId,
        title: String,
        body: String,
    },
    /// A newer release is out (version without the `v`): warn once.
    UpdateAvailable(String),
    /// Opens the release notes of the pending update, with its "Update" button.
    ShowReleaseNotes,
    /// Opens the "Keyboard shortcuts" window.
    ShowShortcuts,
    /// Opens the "Settings" window on a section.
    OpenSettings(crate::features::settings::Section),
    /// The app's settings changed (by settings).
    SetSettings(crate::features::settings::Settings),
    // --- Arranging the tiles ---
    /// A plain terminal in the open project, placed as asked (the arrow of "+ Terminal").
    NewCardAt(crate::features::tiles::Place),
    /// Where the new terminal waiting for it goes (`Place::Ask`); `None`: it is not created.
    NewCardSpot(Option<crate::features::tiles::Spot>),
    /// A change of a project's tiles (the Layout menu, a title bar dropped on another tile).
    ArrangeTiles(ProjectId, crate::features::tiles::Arrange),
}
