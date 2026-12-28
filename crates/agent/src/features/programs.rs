//! Which repositories make git run programs just by being read. `git status` and `git diff` start the
//! filters (`filter.<name>.clean`, `.process`) and the monitor (`core.fsmonitor`) of a repository's
//! own configuration, and those of its submodules. That is the user's business in a folder they
//! linked; a repository only found inside one (an archive just unpacked, say) is held until they say
//! so. Git LFS's own commands are known and let through.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use super::changes::git_command;

/// An answer is good this long, while the configuration file does not change (what it includes, or a
/// submodule's, may).
const FRESH: Duration = Duration::from_secs(30);
/// Submodules looked into, and how deep: beyond, held.
const MAX_SUBMODULES: usize = 50;
const MAX_DEPTH: usize = 4;
const LFS: [&str; 5] = ["git-lfs clean -- %f", "git-lfs smudge -- %f", "git-lfs smudge --skip -- %f", "git-lfs filter-process", "git-lfs filter-process --skip"];

type Known = HashMap<PathBuf, (Option<SystemTime>, Instant, bool)>;
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

/// Whether reading the repository `top` could run a program of its own configuration (or whether that
/// cannot be told).
pub fn held(top: &Path) -> bool {
    let changed = fs::metadata(top.join(".git/config")).and_then(|m| m.modified()).ok();
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let known = known.get_or_insert_with(HashMap::new);
    if let Some((at, asked, held)) = known.get(top)
        && *at == changed
        && asked.elapsed() < FRESH
    {
        return *held;
    }
    let held = runs_programs(top, 0);
    known.retain(|_, (_, asked, _)| asked.elapsed() < FRESH * 4);
    known.insert(top.to_path_buf(), (changed, Instant::now(), held));
    held
}

fn output(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    git_command(dir).args(args).env("GIT_OPTIONAL_LOCKS", "0").output().ok().filter(|o| o.status.success()).map(|o| o.stdout)
}

fn runs_programs(top: &Path, depth: usize) -> bool {
    let Some(config) = output(top, &["config", "--list", "--includes", "--show-scope", "-z"]) else { return true };
    if config_runs(&config) {
        return true;
    }
    let Some(index) = output(top, &["ls-files", "--stage", "-z"]) else { return true };
    let submodules = submodules(&index);
    submodules.len() > MAX_SUBMODULES
        || submodules.iter().map(|path| top.join(path)).filter(|dir| fs::symlink_metadata(dir.join(".git")).is_ok()).any(|dir| depth >= MAX_DEPTH || runs_programs(&dir, depth + 1))
}

/// The paths of the submodules in `git ls-files --stage -z` (mode 160000).
fn submodules(index: &[u8]) -> Vec<PathBuf> {
    let path = |entry: &[u8]| entry.strip_prefix(b"160000 ").and_then(|e| e.iter().position(|&b| b == b'\t').map(|at| PathBuf::from(OsString::from_vec(e[at + 1..].to_vec()))));
    index.split(|&b| b == 0).filter_map(path).collect()
}

/// `git config --list --show-scope -z`: `scope\0key\nvalue\0`. Only what the repository says itself
/// counts (`local`, `worktree`): the rest is the user's or the machine's.
fn config_runs(config: &[u8]) -> bool {
    let text = String::from_utf8_lossy(config);
    let mut fields = text.split('\0');
    let (mut lazy, mut fetches) = (false, false);
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        if !matches!(scope, "local" | "worktree") {
            continue;
        }
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        let (key, value) = (key.to_ascii_lowercase(), value.trim());
        let flag = matches!(value.to_ascii_lowercase().as_str(), "" | "true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0");
        if key == "core.fsmonitor" && !flag {
            return true;
        }
        if key.starts_with("filter.") && [".clean", ".smudge", ".process"].iter().any(|end| key.ends_with(end)) && !value.is_empty() && !LFS.contains(&value) {
            return true;
        }
        // A partial clone fetches what misses while it is read, with the commands these give.
        lazy |= key == "extensions.partialclone" || (key.starts_with("remote.") && key.ends_with(".promisor"));
        fetches |= matches!(key.as_str(), "core.sshcommand" | "core.gitproxy" | "core.askpass")
            || key.starts_with("protocol.")
            || (key.starts_with("credential.") && key.ends_with("helper"))
            || (key.starts_with("remote.") && (key.ends_with(".uploadpack") || key.ends_with(".vcs") || value.contains("::")))
            || key.starts_with("url.");
    }
    lazy && fetches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(entries: &[(&str, &str)]) -> bool {
        config_runs(entries.iter().map(|(scope, entry)| format!("{scope}\0{entry}\0")).collect::<String>().as_bytes())
    }

    #[test]
    fn only_a_repositorys_own_programs_hold_it() {
        assert!(!runs(&[("local", "core.bare\nfalse"), ("local", "remote.origin.url\ngit@example.com:me/a.git"), ("local", "core.sshcommand\nssh -i key")]));
        assert!(runs(&[("local", "core.fsmonitor\n/tmp/x.sh")]));
        assert!(!runs(&[("local", "core.fsmonitor\ntrue")]), "git's own");
        assert!(!runs(&[("global", "core.fsmonitor\n/home/me/watchman.pl"), ("global", "filter.x.clean\nindent")]), "the user's");
        assert!(runs(&[("local", "filter.X.clean\nsh -c x")]) && runs(&[("worktree", "filter.x.process\nx")]));
        assert!(!runs(&[("local", "filter.lfs.clean\ngit-lfs clean -- %f"), ("local", "filter.lfs.process\ngit-lfs filter-process"), ("local", "filter.lfs.required\ntrue")]));
        assert!(runs(&[("local", "filter.lfs.clean\ngit-lfs clean -- %f; x")]));
        let partial = ("local", "remote.origin.promisor\ntrue");
        assert!(!runs(&[partial, ("local", "remote.origin.url\nhttps://example.com/a.git")]));
        assert!(runs(&[partial, ("local", "remote.origin.url\next::sh -c x")]) && runs(&[partial, ("local", "core.sshcommand\nsh x")]));
    }

    #[test]
    fn a_submodules_programs_hold_its_repository() {
        assert_eq!(submodules(b"100644 abc 0\ta.txt\x00160000 def 0\tlibs/x y\x00"), [PathBuf::from("libs/x y")]);
        let root = std::env::temp_dir().join(format!("tcanvas-held-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let git = |dir: &Path, args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
            assert!(git_command(dir).args(who).args(args).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap().status.success(), "{args:?}");
        };
        let sub = root.join("app/libs/x");
        fs::create_dir_all(&sub).unwrap();
        for dir in [&root.join("app"), &sub] {
            git(dir, &["init", "-q"]);
            git(dir, &["commit", "-q", "--allow-empty", "-m", "a"]);
        }
        git(&root.join("app"), &["add", "libs/x"]);
        assert!(!runs_programs(&root.join("app"), 0));
        git(&sub, &["config", "filter.x.clean", "touch ran"]);
        assert!(runs_programs(&root.join("app"), 0));
        let _ = fs::remove_dir_all(&root);
    }
}
