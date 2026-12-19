//! The spool of start requests (`~/.local/share/tcanvas/requests/`, 0700): `tcanvas-agent task
//! start` writes `<id>.request` (a random id, atomically, 0600), `serve` takes it, checks it and
//! asks the app, then writes the app's answer to `<id>.answer`, which the command waits for.
//!
//! `serve` holds an exclusive lock on `.serve.lock` while it watches the spool: the command knows
//! that nobody would answer when it can take that lock itself.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use protocol::{StartRefusal, StartTaskOutcome, TaskStatus};
use serde::{Deserialize, Serialize};

use super::{clean_text, read_bounded};
use crate::features::task_cli::{self, find_task};
use crate::features::tasks::{self, Store};

pub const SPOOL_DIR: &str = "requests";
pub const LOCK_FILE: &str = ".serve.lock";
pub const REQUEST_EXT: &str = "request";
pub const ANSWER_EXT: &str = "answer";
/// The largest request or answer read.
const MAX_FILE_BYTES: u64 = 16 << 10;
/// A task reference is short.
const MAX_TASK_REF: usize = 64;
const MAX_REQUESTER_CHARS: usize = 200;
/// The command's default wait for an answer.
pub const DEFAULT_WAIT_SECS: u64 = 30;
pub const MAX_WAIT_SECS: u64 = 600;

pub fn spool_dir() -> PathBuf {
    super::data_dir().join(SPOOL_DIR)
}

/// Creates the spool if missing and makes sure it is ours: a real folder (not a link), owned by
/// this user, private (0700).
pub fn ensure_spool(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::other(format!("{} is not a folder", dir.display())));
    }
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other(format!("{} belongs to another user", dir.display())));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A request id: 16 lowercase hexadecimal digits.
pub fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn new_id() -> String {
    format!("{:016x}", tasks::random_u64())
}

/// A request to start a task, as the command writes it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Request {
    pub id: String,
    /// `ProjectEntry::id`.
    pub project: String,
    /// The task's reference (or the start of one), without `#`.
    pub task: String,
    #[serde(default)]
    pub requested_by: Option<String>,
    /// When it was written (seconds since the epoch).
    #[serde(default)]
    pub at: u64,
}

pub fn file_of(dir: &Path, id: &str, ext: &str) -> PathBuf {
    dir.join(format!("{id}.{ext}"))
}

/// The id of a spool file named `<id>.<ext>`.
pub fn id_of(name: &str, ext: &str) -> Option<String> {
    name.strip_suffix(ext).and_then(|s| s.strip_suffix('.')).filter(|id| valid_id(id)).map(String::from)
}

pub fn write_request(dir: &Path, r: &Request) -> io::Result<()> {
    let bytes = serde_json::to_vec(r).map_err(io::Error::other)?;
    tasks::write_atomic(&file_of(dir, &r.id, REQUEST_EXT), &bytes)
}

/// A request file, checked: its id is its name's, its fields short and clean. `None`: not a
/// request (to be removed).
pub fn read_request(path: &Path) -> Option<Request> {
    let id = id_of(&path.file_name()?.to_string_lossy(), REQUEST_EXT)?;
    let mut r: Request = serde_json::from_slice(&read_bounded(path, MAX_FILE_BYTES).ok()?).ok()?;
    let task = r.task.trim().trim_start_matches('#').to_string();
    let task_ok = !task.is_empty() && task.len() <= MAX_TASK_REF && task.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let project_ok = !r.project.is_empty() && r.project.len() <= super::MAX_ID_BYTES && !r.project.chars().any(super::is_hidden_char);
    if r.id != id || !task_ok || !project_ok {
        return None;
    }
    r.task = task;
    r.requested_by = r.requested_by.map(|b| clean_text(&b, MAX_REQUESTER_CHARS)).filter(|b| !b.is_empty());
    Some(r)
}

pub fn write_answer(dir: &Path, id: &str, outcome: &StartTaskOutcome) -> io::Result<()> {
    let bytes = serde_json::to_vec(outcome).map_err(io::Error::other)?;
    tasks::write_atomic(&file_of(dir, id, ANSWER_EXT), &bytes)
}

/// The answer to request `id`, if there is one yet: read, then removed.
pub fn take_answer(dir: &Path, id: &str) -> Option<StartTaskOutcome> {
    let path = file_of(dir, id, ANSWER_EXT);
    let bytes = read_bounded(&path, MAX_FILE_BYTES).ok()?;
    let _ = fs::remove_file(&path);
    let outcome: StartTaskOutcome = serde_json::from_slice(&bytes).ok()?;
    Some(match outcome {
        StartTaskOutcome::Started { session } => StartTaskOutcome::Started { session: clean_text(&session, MAX_REQUESTER_CHARS) },
        refused => refused,
    })
}

// --- Who answers ----------------------------------------------------------------------------------

fn lock_options() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW);
    o
}

fn flock(f: &File, op: libc::c_int) -> bool {
    // SAFETY: the descriptor is open for the call's duration.
    unsafe { libc::flock(f.as_raw_fd(), op | libc::LOCK_NB) == 0 }
}

/// `serve`'s lock on the spool, held while the returned file lives. `None`: another `serve` has it.
pub fn take_serve_lock(dir: &Path) -> Option<File> {
    let f = lock_options().open(dir.join(LOCK_FILE)).ok()?;
    flock(&f, libc::LOCK_EX).then_some(f)
}

/// Whether a `serve` connected to the app watches the spool of `dir`.
pub fn serve_alive_in(dir: &Path) -> bool {
    let Ok(f) = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(dir.join(LOCK_FILE)) else { return false };
    if flock(&f, libc::LOCK_SH) {
        flock(&f, libc::LOCK_UN);
        false
    } else {
        true
    }
}

pub fn serve_alive() -> bool {
    serve_alive_in(&spool_dir())
}

// --- `tcanvas-agent task start` --------------------------------------------------------------------

/// A refusal in words.
pub fn refusal_text(reason: StartRefusal) -> &'static str {
    match reason {
        StartRefusal::Disabled => "Starting tasks from the command line is turned off in tcanvas (Settings), or this tcanvas cannot do it.",
        StartRefusal::RateLimited => {
            "Too many tasks started from the command line lately (at most 6 an hour, and 3 still running): wait for one to reach review, or ask the person to start it from the Tasks panel."
        }
        StartRefusal::UnknownProject => "tcanvas does not know this project (anymore).",
        StartRefusal::UnknownTask => "The task is not in that project's list.",
        StartRefusal::NotStartable => "The task cannot start: only an inbox or todo task with nothing left to wait for starts, and only once.",
        StartRefusal::AppBusy => "tcanvas could not start it now (busy, or no answer in time): try again in a moment.",
        StartRefusal::Failed => "tcanvas tried to start the task and failed: tcanvas shows why.",
        StartRefusal::Unknown => "tcanvas refused the start (for a reason this version of tcanvas-agent does not know).",
    }
}

/// Why a task cannot start, checked before asking: `None` when it can.
pub fn not_startable(status: TaskStatus, waiting: usize) -> Option<StartRefusal> {
    (!matches!(status, TaskStatus::Inbox | TaskStatus::Todo) || waiting > 0).then_some(StartRefusal::NotStartable)
}

/// The command's output for an outcome: (text, exit code).
pub fn outcome_text(outcome: &StartTaskOutcome, reference: &str, json: bool) -> (String, i32) {
    let code = if matches!(outcome, StartTaskOutcome::Started { .. }) { 0 } else { 1 };
    if json {
        return (format!("{}\n", serde_json::json!({ "task": reference, "outcome": outcome })), code);
    }
    let text = match outcome {
        StartTaskOutcome::Started { session } => format!("Started #{reference}: its coding agent runs in the tcanvas terminal {session}.\n"),
        StartTaskOutcome::Refused { reason } => format!("Not started: {}\n", refusal_text(*reason)),
    };
    (text, code)
}

/// `task start <ref> [--project <p>] [--wait <secs>] [--json]`: the exit code (0 started, 1
/// refused, 2 usage, 3 no answer in time: the request stays queued).
pub fn start_main(project: Option<&str>, reference: &str, wait: u64, json: bool, cwd: &Path) -> i32 {
    let fail = |text: String, code: i32| {
        eprintln!("{text}");
        code
    };
    let file = match super::read_projects(&super::projects_path()) {
        Ok(f) => f,
        Err(e) => return fail(e.message(), 1),
    };
    let home = super::home();
    let found = match project {
        Some(q) => super::find_project(&file.projects, q, cwd, &home, &super::canon).map(Some),
        None => super::project_holding(&file.projects, &fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()), &super::canon),
    };
    let p = match found {
        Ok(Some(p)) => p,
        Ok(None) => return fail("The current folder is in no tcanvas project: name one with --project (tcanvas-agent projects lists them).".into(), 1),
        Err(e) => return fail(e, 1),
    };
    let folder = match super::list_folder(p) {
        Ok(f) => f,
        Err(e) => return fail(e, 1),
    };
    let dir = spool_dir();
    if !serve_alive_in(&dir) {
        return fail("tcanvas is not running (or not connected to WSL): open the tcanvas app, then try again. Nothing was started.".into(), 1);
    }
    // Checked here for a quick answer; checked again by tcanvas.
    let store = Store::without_repair(tasks::data_dir());
    let list = match tasks::resolve_key(&folder.to_string_lossy()).and_then(|r| store.peek(&store.files(&r.key), &r.key)) {
        Ok(l) => l.list,
        Err(problem) => return fail(task_cli::describe(&problem, None), 1),
    };
    let task = match find_task(&list.tasks, reference) {
        Ok(t) => t,
        Err(task_cli::Fail::Refused(why) | task_cli::Fail::Usage(why)) => return fail(why, 1),
    };
    let reference = task.reference.clone();
    if let Some(reason) = not_startable(task.status, task_cli::blocked_by(task, &list.tasks).len()) {
        let (text, code) = outcome_text(&StartTaskOutcome::Refused { reason }, &reference, json);
        print!("{text}");
        return code;
    }
    if let Err(e) = ensure_spool(&dir) {
        return fail(format!("The request cannot be written ({e})."), 1);
    }
    let request = Request { id: new_id(), project: p.id.clone(), task: reference.clone(), requested_by: task_cli::tmux_session(), at: tasks::unix_now() };
    if let Err(e) = write_request(&dir, &request) {
        return fail(format!("The request cannot be written ({e})."), 1);
    }
    if wait == 0 {
        println!("Asked tcanvas to start #{reference} (request {}).", request.id);
        return 0;
    }
    let until = Instant::now() + Duration::from_secs(wait);
    while Instant::now() < until {
        if let Some(outcome) = take_answer(&dir, &request.id) {
            let (text, code) = outcome_text(&outcome, &reference, json);
            print!("{text}");
            return code;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    fail(format!("No answer from tcanvas within {wait} s: the request {} stays queued for a few minutes. Follow the task with: tcanvas-agent task show {reference} --project {}", request.id, p.id), 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tcanvas-spool-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn ids_are_sixteen_hex_digits() {
        let id = new_id();
        assert!(valid_id(&id), "{id}");
        assert_ne!(new_id(), id);
        for bad in ["", "0123456789abcde", "0123456789abcdef0", "0123456789ABCDEF", "../../etc/passwd", "0123456789abcdeg"] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert_eq!(id_of("0123456789abcdef.request", REQUEST_EXT), Some("0123456789abcdef".into()));
        assert_eq!(id_of("0123456789abcdef.answer", REQUEST_EXT), None);
        assert_eq!(id_of(".0123456789abcdef.request.tmp-1-2", REQUEST_EXT), None);
    }

    #[test]
    fn the_spool_is_private_and_requests_round_trip_checked() {
        let root = temp("files");
        let dir = root.join(SPOOL_DIR);
        ensure_spool(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        ensure_spool(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700, "tightened again");

        let r = Request { id: new_id(), project: "p1".into(), task: "#k3f".into(), requested_by: Some("tc_1\u{1b}[2J".into()), at: 5 };
        write_request(&dir, &r).unwrap();
        let path = file_of(&dir, &r.id, REQUEST_EXT);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let read = read_request(&path).unwrap();
        assert_eq!((read.task.as_str(), read.requested_by.as_deref()), ("k3f", Some("tc_1[2J")));

        // A request whose id is not its name's, or whose task is not a reference: not a request.
        let other = Request { id: new_id(), ..r.clone() };
        fs::write(&path, serde_json::to_vec(&other).unwrap()).unwrap();
        assert_eq!(read_request(&path), None);
        let bad_task = Request { task: "k3f; rm -rf ~".into(), ..r.clone() };
        write_request(&dir, &bad_task).unwrap();
        assert_eq!(read_request(&path), None);
        fs::write(&path, vec![b'x'; MAX_FILE_BYTES as usize + 10]).unwrap();
        assert_eq!(read_request(&path), None, "too large");

        assert_eq!(take_answer(&dir, &r.id), None);
        write_answer(&dir, &r.id, &StartTaskOutcome::Started { session: "tc_9".into() }).unwrap();
        assert_eq!(take_answer(&dir, &r.id), Some(StartTaskOutcome::Started { session: "tc_9".into() }));
        assert!(!file_of(&dir, &r.id, ANSWER_EXT).exists(), "taken once");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_spool_that_is_a_link_is_refused() {
        let root = temp("link");
        fs::create_dir_all(root.join("real")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join(SPOOL_DIR)).unwrap();
        assert!(ensure_spool(&root.join(SPOOL_DIR)).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_lock_tells_whether_serve_answers() {
        let root = temp("lock");
        let dir = root.join(SPOOL_DIR);
        assert!(!serve_alive_in(&dir), "no spool");
        ensure_spool(&dir).unwrap();
        assert!(!serve_alive_in(&dir), "no lock file");
        let held = take_serve_lock(&dir).unwrap();
        assert!(serve_alive_in(&dir));
        assert!(take_serve_lock(&dir).is_none(), "one serve at a time");
        drop(held);
        assert!(!serve_alive_in(&dir), "released with its holder");
        assert!(take_serve_lock(&dir).is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn outcomes_in_words_and_json() {
        assert_eq!(outcome_text(&StartTaskOutcome::Started { session: "tc_9".into() }, "k3f", false), ("Started #k3f: its coding agent runs in the tcanvas terminal tc_9.\n".into(), 0));
        let (text, code) = outcome_text(&StartTaskOutcome::Refused { reason: StartRefusal::RateLimited }, "k3f", false);
        assert!(text.starts_with("Not started: Too many tasks") && code == 1, "{text}");
        let (json, _) = outcome_text(&StartTaskOutcome::Refused { reason: StartRefusal::UnknownTask }, "k3f", true);
        assert_eq!(json, "{\"task\":\"k3f\",\"outcome\":{\"kind\":\"Refused\",\"reason\":\"unknown_task\"}}\n");
        assert_eq!(not_startable(TaskStatus::Todo, 0), None);
        assert_eq!(not_startable(TaskStatus::Inbox, 0), None);
        assert_eq!(not_startable(TaskStatus::Todo, 1), Some(StartRefusal::NotStartable));
        for s in [TaskStatus::Active, TaskStatus::Review, TaskStatus::Done, TaskStatus::Canceled] {
            assert_eq!(not_startable(s, 0), Some(StartRefusal::NotStartable));
        }
    }
}
