//! A repository added to a project (`AgentCmd::AddRepo`): created with `git init`, or cloned, in a
//! subfolder of the folder the app names. Nothing that exists is ever written over: a folder with
//! files only gets its `.git`, and a clone goes to a new or empty one. Each runs on its own thread: a
//! clone may take long, and holds nothing else.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use protocol::add_repo::{NewRepo, without_credentials};
use protocol::{AgentEvent, Problem};

use super::changes::{git_command, git_ok, resolve};
use super::cleanup::{Written, git_write, run_within};

/// A clone is told as still running past this.
const CLONE_LIMIT: Duration = Duration::from_secs(60 * 60);

/// Does it, then answers through `send`.
pub fn spawn(id: u64, folder: String, repo: NewRepo, send: impl FnOnce(&AgentEvent) + Send + 'static) {
    thread::spawn(move || {
        let (path, problem) = match add(&folder, &repo) {
            Ok(path) => (Some(path.to_string_lossy().into_owned()), None),
            Err(problem) => (None, Some(problem)),
        };
        send(&AgentEvent::RepoAdded { id, path, problem });
    });
}

fn add(folder: &str, repo: &NewRepo) -> Result<PathBuf, Problem> {
    if !repo.valid() {
        return Err(Problem::NewRepoRefused);
    }
    let folder = resolve(folder)?;
    if let Some(top) = enclosing(&folder) {
        return Err(Problem::InsideRepository { path: top.to_string_lossy().into_owned() });
    }
    let path = folder.join(repo.name());
    let shown = || path.to_string_lossy().into_owned();
    match fs::symlink_metadata(&path) {
        // A link would write somewhere else than where it says.
        Ok(m) if !m.is_dir() => return Err(Problem::DestinationExists { path: shown() }),
        Ok(_) if fs::symlink_metadata(path.join(".git")).is_ok() => return Err(Problem::RepositoryExists { path: shown() }),
        Ok(_) if matches!(repo, NewRepo::Clone { .. }) && !is_empty(&path) => return Err(Problem::DestinationExists { path: shown() }),
        _ => {}
    }
    match repo {
        NewRepo::Create { name } => {
            // The user's own default branch, else `main`: git's is still `master`.
            let own = git_ok(&folder, &["config", "--get", "init.defaultBranch"]).is_some_and(|b| !b.trim().is_empty());
            let mut args = vec!["init", "-q"];
            if !own {
                args.extend(["-b", "main"]);
            }
            args.extend(["--", name]);
            git_write(&folder, &args)?;
        }
        NewRepo::Clone { url, name } => clone(&folder, url, name)?,
    }
    Ok(path)
}

/// The repository `dir` is in, by its `.git` even when git cannot read it (broken, someone else's), or
/// as git sees it (a bare one).
fn enclosing(dir: &Path) -> Option<PathBuf> {
    if let Some(top) = dir.ancestors().find(|d| fs::symlink_metadata(d.join(".git")).is_ok()) {
        return Some(top.to_path_buf());
    }
    git_ok(dir, &["rev-parse", "--git-dir"]).map(|_| dir.to_path_buf())
}

/// Where a new repository can go for a project on the repository `top`: the first folder above it that
/// is in none.
pub fn place_beside(top: &Path) -> Option<PathBuf> {
    let mut at = top.to_path_buf();
    while let Some(inside) = at.ancestors().find(|d| fs::symlink_metadata(d.join(".git")).is_ok()).map(Path::to_path_buf) {
        at = inside.parent()?.to_path_buf();
    }
    Some(at)
}

fn is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}

/// Never asks anything (there is nobody to answer): the user's ssh keys and credential helpers are used
/// as they are. git removes what it made when it fails.
fn clone(folder: &Path, url: &str, name: &str) -> Result<(), Problem> {
    let mut cmd = git_command(folder);
    cmd.args(["-c", "protocol.ext.allow=never", "clone", "-q", "--", url, name]);
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C").env("GCM_INTERACTIVE", "never");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && git_ok(folder, &["config", "--get", "core.sshCommand"]).is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes");
    }
    match run_within(cmd, CLONE_LIMIT) {
        Written::Done(result) => result.map_err(|p| match p {
            Problem::GitFailed { detail } => Problem::GitFailed { detail: without_credentials(&detail.replace(url, &without_credentials(url))) },
            p => p,
        }),
        Written::Running(running) => {
            thread::spawn(move || running.finish());
            Err(Problem::GitStillRunning { secs: CLONE_LIMIT.as_secs() })
        }
    }
}
