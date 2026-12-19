//! `serve`'s dispatcher thread: keeps the app's projects (`projects.json`), watches the spool of
//! start requests, checks each one (the project, the task, the limits) and forwards it to the app,
//! writes the app's answers back, and prepares the dispatcher's folder when the app asks.
//!
//! Limits, for starts asked from the command line (a new trust boundary): at most
//! `MAX_STARTS_PER_HOUR` started (or being started) in the last hour, and at most `MAX_RUNNING`
//! of the tasks started this way still running: while their tmux session exists, or while their
//! status is inbox, todo or active (a status set from the command line frees no slot while the
//! terminal is open). Starts are recorded in `requests/.starts.json`, so a restart of the agent
//! does not reset them; a file that cannot be read counts as an hour full of starts (written
//! again at once).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{AgentEvent, ProjectEntry, StartRefusal, StartTaskOutcome, TaskList, TaskStatus};
use serde::{Deserialize, Serialize};

use super::spool::{self, ANSWER_EXT, REQUEST_EXT, Request};
use crate::features::task_cli::{self, find_task};
use crate::features::tasks::{self, Store};
use crate::features::tmux;

pub const MAX_STARTS_PER_HOUR: usize = 6;
pub const MAX_RUNNING: usize = 3;
const TICK: Duration = Duration::from_millis(500);
/// Requests and answers older than this are removed, unread.
pub const STALE_SECS: u64 = 10 * 60;
/// A request waits this long for the app's projects (an app without the dispatcher never sends
/// them): then it is refused as `Disabled`.
pub const PROJECTS_GRACE: Duration = Duration::from_secs(10);
/// The app's answer is awaited this long (longer than the app's own limit); then the request is
/// answered `AppBusy`, and a late answer that it started is still recorded.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(protocol::dispatch::START_ANSWER_LIMIT_SECS);
/// Requests given up are remembered this long, for a late answer.
const LATE_LIMIT: Duration = Duration::from_secs(3600);
/// Starts are remembered this long (for the running limit).
const RECORD_SECS: u64 = 7 * 24 * 3600;
const MAX_RECORDS: usize = 200;
const STARTS_FILE: &str = ".starts.json";

pub enum Cmd {
    Projects(Vec<ProjectEntry>),
    Answer { id: String, outcome: StartTaskOutcome },
    EnsureFolder { path: String },
}

/// A start asked through a request and granted by the app.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Started {
    pub at: u64,
    pub project: String,
    /// The task's id (references can be reused after a purge).
    pub task: String,
    /// The folder of its list when it started.
    pub folder: String,
    /// The tmux session of its terminal (missing from older records).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// A request forwarded to the app, waiting for its answer.
#[derive(Clone, Debug)]
struct Pending {
    project: String,
    task: String,
    folder: String,
    since: Instant,
}

/// What the limits look at.
pub struct Limits<'a> {
    pub now: u64,
    pub started: &'a [Started],
    pub pending: usize,
    /// Whether a started task is still running (not yet in review, done or canceled, nor gone).
    pub running: &'a dyn Fn(&Started) -> bool,
}

/// Whether one more start is allowed.
pub fn within_limits(l: &Limits) -> bool {
    let last_hour = l.started.iter().filter(|s| l.now.saturating_sub(s.at) < 3600).count();
    let running = l.started.iter().filter(|s| (l.running)(s)).count();
    last_hour + l.pending < MAX_STARTS_PER_HOUR && running + l.pending < MAX_RUNNING
}

/// Whether a task counts as still running by its status: it exists and is not in review, done or
/// canceled.
pub fn still_running(list: &TaskList, task: &str) -> bool {
    list.tasks.iter().any(|t| t.id == task && t.removed.is_none() && matches!(t.status, TaskStatus::Inbox | TaskStatus::Todo | TaskStatus::Active))
}

/// Whether a start counts as running: its terminal's session is there (`sessions`: `None` when
/// they cannot be told, in doubt there), or its task still runs by its status (`list`: `None`
/// when it cannot be read, in doubt running). A record with no task (an unreadable file's) only
/// fills the hour.
pub fn running(s: &Started, sessions: Option<&[String]>, list: Option<&TaskList>) -> bool {
    if s.task.is_empty() {
        return false;
    }
    let session = s.session.as_ref().is_some_and(|name| sessions.is_none_or(|all| all.iter().any(|n| n == name)));
    session || list.is_none_or(|l| still_running(l, &s.task))
}

/// What an unreadable starts file counts as: the hour full, from `now`.
pub fn hour_full(now: u64) -> Vec<Started> {
    (0..MAX_STARTS_PER_HOUR).map(|_| Started { at: now, project: String::new(), task: String::new(), folder: String::new(), session: None }).collect()
}

/// The records worth keeping at `now`: recent, bounded.
pub fn prune(started: &mut Vec<Started>, now: u64) {
    started.retain(|s| now.saturating_sub(s.at) < RECORD_SECS && s.at <= now + 3600);
    let extra = started.len().saturating_sub(MAX_RECORDS);
    started.drain(..extra);
}

/// The starts recorded: none without a file; `Err` when it cannot be read.
fn read_started(dir: &Path) -> Result<Vec<Started>, ()> {
    match super::read_bounded(&dir.join(STARTS_FILE), 1 << 20) {
        Ok(b) => serde_json::from_slice(&b).map_err(|_| ()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(()),
    }
}

fn write_started(dir: &Path, started: &[Started]) {
    if let Ok(bytes) = serde_json::to_vec(started) {
        let _ = tasks::write_atomic(&dir.join(STARTS_FILE), &bytes);
    }
}

pub fn spawn(send: impl Fn(&AgentEvent) + Send + 'static) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || run(rx, Watcher::new(spool::spool_dir(), super::projects_path()), send));
    tx
}

fn run(rx: Receiver<Cmd>, mut w: Watcher, send: impl Fn(&AgentEvent)) {
    loop {
        match rx.recv_timeout(TICK) {
            Ok(cmd) => w.handle(cmd, &send),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        w.tick(Instant::now(), tasks::unix_now(), &send);
    }
}

pub struct Watcher {
    dir: PathBuf,
    projects_file: PathBuf,
    projects: Option<Vec<ProjectEntry>>,
    started_at: Instant,
    lock: Option<fs::File>,
    pending: HashMap<String, Pending>,
    /// Requests answered `AppBusy` by this agent, for a late answer of the app.
    given_up: HashMap<String, Pending>,
    started: Vec<Started>,
    store: Store,
}

impl Watcher {
    pub fn new(dir: PathBuf, projects_file: PathBuf) -> Self {
        Watcher {
            dir,
            projects_file,
            projects: None,
            started_at: Instant::now(),
            lock: None,
            pending: HashMap::new(),
            given_up: HashMap::new(),
            started: Vec::new(),
            store: Store::without_repair(tasks::data_dir()),
        }
    }

    pub fn handle(&mut self, cmd: Cmd, send: &impl Fn(&AgentEvent)) {
        match cmd {
            Cmd::Projects(projects) => {
                let projects = super::sanitize(projects, &super::home());
                if let Err(e) = super::write_projects(&self.projects_file, &projects, tasks::unix_now()) {
                    eprintln!("the projects file cannot be written: {e}");
                }
                self.projects = Some(projects);
            }
            Cmd::Answer { id, outcome } => self.answered(&id, outcome),
            Cmd::EnsureFolder { path } => {
                let ok = match super::folder::ensure_dispatcher_folder(&path, &super::home(), &exe()) {
                    Ok(_) => true,
                    Err(e) => {
                        eprintln!("the dispatcher's folder is not ready: {e}");
                        false
                    }
                };
                send(&AgentEvent::DispatcherFolderReady { path, ok });
            }
        }
    }

    fn answered(&mut self, id: &str, outcome: StartTaskOutcome) {
        // A late answer to a request already answered `AppBusy`: a start still counts.
        if let Some(p) = self.given_up.remove(id) {
            if let StartTaskOutcome::Started { session } = outcome {
                self.record(p, session);
            }
            return;
        }
        // Only the requests forwarded by this agent are answered.
        let Some(p) = self.pending.remove(id) else { return };
        if let StartTaskOutcome::Started { session } = &outcome {
            self.record(p, session.clone());
        }
        if let Err(e) = spool::write_answer(&self.dir, id, &outcome) {
            eprintln!("an answer cannot be written: {e}");
        }
    }

    fn record(&mut self, p: Pending, session: String) {
        let now = tasks::unix_now();
        self.started.push(Started { at: now, project: p.project, task: p.task, folder: p.folder, session: Some(session) });
        prune(&mut self.started, now);
        write_started(&self.dir, &self.started);
    }

    /// Takes the spool's lock if free (one agent answers), reads the new requests, removes what
    /// is stale.
    pub fn tick(&mut self, now: Instant, wall: u64, send: &impl Fn(&AgentEvent)) {
        if self.lock.is_none() {
            if spool::ensure_spool(&self.dir).is_err() {
                return;
            }
            self.lock = spool::take_serve_lock(&self.dir);
            if self.lock.is_none() {
                return;
            }
            self.started = match read_started(&self.dir) {
                Ok(started) => started,
                Err(()) => {
                    eprintln!("the record of the starts cannot be read: no start for an hour");
                    let full = hour_full(wall);
                    write_started(&self.dir, &full);
                    full
                }
            };
            prune(&mut self.started, wall);
        }
        let overdue: Vec<String> = self.pending.iter().filter(|(_, p)| now.duration_since(p.since) > ANSWER_LIMIT).map(|(id, _)| id.clone()).collect();
        for id in overdue {
            if let Some(p) = self.pending.remove(&id) {
                self.given_up.insert(id.clone(), p);
            }
            let _ = spool::write_answer(&self.dir, &id, &StartTaskOutcome::Refused { reason: StartRefusal::AppBusy });
        }
        self.given_up.retain(|_, p| now.duration_since(p.since) < ANSWER_LIMIT + LATE_LIMIT);
        let Ok(entries) = fs::read_dir(&self.dir) else { return };
        let mut requests: Vec<(u64, Request, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let age = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|m| m.elapsed().ok()).map_or(0, |d| d.as_secs());
            if spool::id_of(&name, REQUEST_EXT).is_some() {
                match spool::read_request(&path) {
                    Some(r) if age < STALE_SECS && wall.saturating_sub(r.at) < STALE_SECS => requests.push((r.at, r, path)),
                    _ => {
                        let _ = fs::remove_file(&path);
                    }
                }
            } else if (spool::id_of(&name, ANSWER_EXT).is_some() || name.contains(".tmp-")) && age >= STALE_SECS {
                let _ = fs::remove_file(&path);
            }
        }
        requests.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
        for (_, r, path) in requests {
            if self.projects.is_none() && now.duration_since(self.started_at) < PROJECTS_GRACE {
                continue;
            }
            let _ = fs::remove_file(&path);
            match self.check(&r, wall) {
                Ok(p) => {
                    send(&AgentEvent::StartTaskRequest { id: r.id.clone(), project: r.project.clone(), task: p.1, requested_by: r.requested_by.clone() });
                    self.pending.insert(r.id, p.0);
                }
                Err(reason) => {
                    let _ = spool::write_answer(&self.dir, &r.id, &StartTaskOutcome::Refused { reason });
                }
            }
        }
    }

    /// The list of a folder, read without the lock.
    fn list_of(&self, folder: &str) -> Option<TaskList> {
        let r = tasks::resolve_key(folder).ok()?;
        self.store.peek(&self.store.files(&r.key), &r.key).ok().map(|l| l.list)
    }

    /// A request checked: what to remember while the app answers, and the task's reference.
    fn check(&self, r: &Request, wall: u64) -> Result<(Pending, String), StartRefusal> {
        let projects = self.projects.as_ref().ok_or(StartRefusal::Disabled)?;
        let project = projects.iter().find(|p| p.id == r.project).ok_or(StartRefusal::UnknownProject)?;
        let folder = super::list_folder(project).map_err(|_| StartRefusal::UnknownProject)?.to_string_lossy().into_owned();
        let list = self.list_of(&folder).ok_or(StartRefusal::UnknownTask)?;
        let task = find_task(&list.tasks, &r.task).map_err(|_| StartRefusal::UnknownTask)?;
        if let Some(reason) = spool::not_startable(task.status, task_cli::blocked_by(task, &list.tasks).len(), task.session.is_some()) {
            return Err(reason);
        }
        if self.pending.values().any(|p| p.project == project.id && p.task == task.id) {
            return Err(StartRefusal::NotStartable);
        }
        // Each list read once; one that cannot be read counts as running (in doubt, fewer starts).
        let lists: RefCell<HashMap<String, Option<TaskList>>> = RefCell::default();
        let sessions = if self.started.iter().any(|s| s.session.is_some()) { tmux::session_names() } else { Some(Vec::new()) };
        let running = |s: &Started| {
            let mut lists = lists.borrow_mut();
            let list = lists.entry(s.folder.clone()).or_insert_with(|| self.list_of(&s.folder));
            running(s, sessions.as_deref(), list.as_ref())
        };
        if !within_limits(&Limits { now: wall, started: &self.started, pending: self.pending.len(), running: &running }) {
            return Err(StartRefusal::RateLimited);
        }
        Ok((Pending { project: project.id.clone(), task: task.id.clone(), folder, since: Instant::now() }, task.reference.clone()))
    }
}

/// This binary's path, for the skill.
fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "tcanvas-agent".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(at: u64, task: &str) -> Started {
        Started { at, project: "p".into(), task: task.into(), folder: "/f".into(), session: None }
    }

    #[test]
    fn at_most_six_an_hour_and_three_running() {
        let now = 100_000;
        let never = |_: &Started| false;
        let always = |_: &Started| true;
        let five: Vec<Started> = (0..5).map(|i| started(now - 60 * i, &format!("t{i}"))).collect();
        assert!(within_limits(&Limits { now, started: &five, pending: 0, running: &never }));
        assert!(!within_limits(&Limits { now, started: &five, pending: 1, running: &never }), "a pending start counts");
        let six: Vec<Started> = (0..6).map(|i| started(now - 60 * i, &format!("t{i}"))).collect();
        assert!(!within_limits(&Limits { now, started: &six, pending: 0, running: &never }));
        let old: Vec<Started> = (0..6).map(|i| started(now - 3600 - i, &format!("t{i}"))).collect();
        assert!(within_limits(&Limits { now, started: &old, pending: 0, running: &never }), "older than an hour");
        assert!(!within_limits(&Limits { now, started: &old, pending: 0, running: &always }), "but still running");
        let two = &old[..2];
        assert!(within_limits(&Limits { now, started: two, pending: 0, running: &always }));
        assert!(!within_limits(&Limits { now, started: two, pending: 1, running: &always }));
        assert!(!within_limits(&Limits { now, started: &[], pending: MAX_RUNNING, running: &never }));
    }

    #[test]
    fn records_are_pruned_by_age_and_count() {
        let now = 10_000_000;
        let mut s = vec![started(now - RECORD_SECS - 1, "old"), started(now + 7200, "future"), started(now - 5, "new")];
        prune(&mut s, now);
        assert_eq!(s, vec![started(now - 5, "new")]);
        let mut many: Vec<Started> = (0..MAX_RECORDS as u64 + 10).map(|i| started(now - 1000 + i, &format!("t{i}"))).collect();
        prune(&mut many, now);
        assert_eq!(many.len(), MAX_RECORDS);
        assert_eq!(many[0].task, "t10", "the oldest go first");
    }

    #[test]
    fn running_means_not_yet_in_review() {
        let mut list = TaskList::empty("/f");
        for (id, status) in [("a", "active"), ("r", "review"), ("d", "done"), ("t", "todo")] {
            list.tasks.push(serde_json::from_value(serde_json::json!({ "id": id, "reference": id, "title": id, "status": status })).unwrap());
        }
        assert!(still_running(&list, "a") && still_running(&list, "t"));
        assert!(!still_running(&list, "r") && !still_running(&list, "d") && !still_running(&list, "gone"));
        // The terminal still open: running, whatever its status says (a status set from the
        // command line frees no slot).
        let with = Started { session: Some("tc_r".into()), ..started(1, "r") };
        let open = ["tc_r".to_string()];
        assert!(running(&with, Some(&open), Some(&list)));
        assert!(!running(&with, Some(&[]), Some(&list)), "closed and in review: done");
        assert!(running(&with, None, Some(&list)), "sessions unknown: in doubt running");
        assert!(running(&started(1, "a"), Some(&[]), Some(&list)), "active, terminal closed");
        assert!(running(&started(1, "r"), Some(&[]), None), "a list that cannot be read: in doubt running");
        // An unreadable record fills the hour, and nothing more.
        let full = hour_full(500);
        assert!(full.iter().all(|s| !running(s, None, None)));
        assert!(!within_limits(&Limits { now: 500, started: &full, pending: 0, running: &|s| running(s, None, None) }));
        assert!(within_limits(&Limits { now: 500 + 3600, started: &full, pending: 0, running: &|s| running(s, None, None) }));
    }

    #[test]
    fn a_late_answer_that_it_started_is_still_recorded() {
        let dir = std::env::temp_dir().join(format!("tcanvas-late-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut w = Watcher::new(dir.clone(), dir.join("projects.json"));
        let pending = |task: &str| Pending { project: "p".into(), task: task.into(), folder: "/f".into(), since: Instant::now() };
        w.given_up.insert("0000000000000001".into(), pending("late"));
        w.given_up.insert("0000000000000002".into(), pending("refused"));
        w.handle(Cmd::Answer { id: "0000000000000001".into(), outcome: StartTaskOutcome::Started { session: "tc_9".into() } }, &|_| {});
        w.handle(Cmd::Answer { id: "0000000000000002".into(), outcome: StartTaskOutcome::Refused { reason: StartRefusal::Failed } }, &|_| {});
        let recorded = read_started(&dir).unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!((recorded[0].task.as_str(), recorded[0].session.as_deref()), ("late", Some("tc_9")));
        assert!(w.given_up.is_empty());
        assert!(!dir.join("0000000000000001.answer").exists(), "already answered: nothing written for the command");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_record_of_starts_is_an_error_and_a_missing_one_is_empty() {
        let dir = std::env::temp_dir().join(format!("tcanvas-starts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(read_started(&dir), Ok(Vec::new()));
        fs::write(dir.join(STARTS_FILE), "{ not json").unwrap();
        assert_eq!(read_started(&dir), Err(()));
        write_started(&dir, &[started(5, "t")]);
        assert_eq!(read_started(&dir), Ok(vec![started(5, "t")]));
        // An older record without a session reads.
        fs::write(dir.join(STARTS_FILE), r#"[{"at":1,"project":"p","task":"t","folder":"/f"}]"#).unwrap();
        assert_eq!(read_started(&dir), Ok(vec![started(1, "t")]));
        let _ = fs::remove_dir_all(&dir);
    }
}
