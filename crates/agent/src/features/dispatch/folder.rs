//! The dispatcher's folder: where its coding agent session runs. `tcanvas-agent
//! install-dispatcher <folder>` (and `AgentCmd::EnsureDispatcherFolder`, with a folder under the
//! home) writes the `tcanvas-dispatch` skill into `<folder>/.claude/skills/`, a short `CLAUDE.md`
//! and a `.claude/settings.json` letting the session run `tcanvas-agent projects` and `task`
//! without asking each time (both only if there is none). Never into the home itself: all of it
//! belongs to that folder's sessions only.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use crate::features::task_skill::{self, SkillChange};

pub const SKILL_NAME: &str = "tcanvas-dispatch";
const TEMPLATE: &str = include_str!("skill.md");

pub const CLAUDE_MD: &str = "\
# tcanvas dispatcher

This folder is the home of the person's tcanvas dispatcher: a coding agent session that hands
jobs to the right tcanvas project, as tasks it starts there. Use the `tcanvas-dispatch` skill for
every job. Nothing is built here: never edit, commit, merge or push anything in a project's
folders from this session, never commit in this folder, and never touch tcanvas's own data or
settings.
";

/// The skill's folder in `folder`.
pub fn skill_dir(folder: &Path) -> PathBuf {
    folder.join(".claude").join("skills").join(SKILL_NAME)
}

/// The skill's full text for the binary at `exe`.
#[cfg(test)]
pub fn render(exe: &str) -> String {
    task_skill::render_from(TEMPLATE, exe)
}

/// What an install did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Installed {
    pub skill: SkillChange,
    /// A `CLAUDE.md` was written (there was none).
    pub claude_md: bool,
    /// A `.claude/settings.json` was written (there was none).
    pub settings: bool,
}

/// The ways the session may name this binary: on the `PATH`, as `exe`, and as installed by the
/// app (`~/.local/bin/tcanvas-agent`, written with the home and with `~`), once each.
fn agent_names(exe: &str, home: &Path) -> Vec<String> {
    let installed = home.join(".local/bin/tcanvas-agent").to_string_lossy().into_owned();
    let mut names: Vec<String> = Vec::new();
    for name in ["tcanvas-agent", exe, &installed, "~/.local/bin/tcanvas-agent"] {
        if !name.is_empty() && !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// The dispatcher's Claude Code settings: `tcanvas-agent projects` and `task` allowed, nothing else.
pub fn settings_json(exe: &str, home: &Path) -> String {
    let allow: Vec<String> = agent_names(exe, home).iter().flat_map(|n| [format!("Bash({n} projects:*)"), format!("Bash({n} task:*)")]).collect();
    let mut text = serde_json::to_string_pretty(&serde_json::json!({ "permissions": { "allow": allow } })).unwrap_or_default();
    text.push('\n');
    text
}

/// Writes `text` to `path` only if nothing is there (`create_new` never opens an existing file nor
/// a link): whether it was written.
fn write_new(path: &Path, text: &str) -> io::Result<bool> {
    match OpenOptions::new().write(true).create_new(true).mode(0o644).open(path) {
        Ok(mut f) => {
            f.write_all(text.as_bytes())?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Installs the skill and a `CLAUDE.md` (if absent) in the existing folder `folder`, which must
/// not be `home`. Nothing is written through a link that leaves the folder.
pub fn install(folder: &Path, home: &Path, exe: &str) -> io::Result<Installed> {
    let folder = fs::canonicalize(folder)?;
    if !folder.is_dir() {
        return Err(io::Error::other(format!("{} is not a folder", folder.display())));
    }
    if fs::canonicalize(home).is_ok_and(|h| h == folder) || folder == Path::new("/") {
        return Err(io::Error::other("the dispatcher needs a folder of its own, not the home"));
    }
    let dir = skill_dir(&folder);
    // Folder by folder, none of them a link: nothing is written outside `folder`.
    for part in [folder.join(".claude"), folder.join(".claude").join("skills"), dir.clone()] {
        match fs::symlink_metadata(&part) {
            Ok(m) if m.file_type().is_dir() => {}
            Ok(_) => return Err(io::Error::other(format!("{} is not a folder (a link?): left alone", part.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => DirBuilder::new().mode(0o755).create(&part)?,
            Err(e) => return Err(e),
        }
    }
    if fs::symlink_metadata(dir.join(task_skill::SKILL_FILE)).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(io::Error::other(format!("{} is a link: left alone", dir.join(task_skill::SKILL_FILE).display())));
    }
    let skill = task_skill::install_from(TEMPLATE, &dir, exe)?;
    let claude_md = write_new(&folder.join("CLAUDE.md"), CLAUDE_MD)?;
    let settings = write_new(&folder.join(".claude").join("settings.json"), &settings_json(exe, home))?;
    Ok(Installed { skill, claude_md, settings })
}

/// The dispatcher's folder the app names: `~` expanded, absolute, no `.` nor `..`, strictly under
/// `home`.
pub fn folder_under_home(path: &str, home: &Path) -> Result<PathBuf, String> {
    let expanded = match path.trim().strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        Some(_) => return Err(format!("{path:?}: only ~ (the home) is expanded")),
        None => PathBuf::from(path.trim()),
    };
    if !expanded.is_absolute() {
        return Err(format!("{path:?} is not an absolute path"));
    }
    if !expanded.components().all(|c| matches!(c, Component::RootDir | Component::Normal(_))) || path.split('/').any(|p| p == "." || p == "..") {
        return Err(format!("{path:?} holds . or .."));
    }
    if path.chars().any(super::is_hidden_char) {
        return Err(format!("{path:?} holds control characters"));
    }
    if !expanded.starts_with(home) || expanded.components().count() <= home.components().count() {
        return Err(format!("{path:?} is not a folder under the home"));
    }
    Ok(expanded)
}

/// `AgentCmd::EnsureDispatcherFolder`: creates the folder (0700) if missing, under `home` only
/// (links included), then installs the skill.
pub fn ensure_dispatcher_folder(path: &str, home: &Path, exe: &str) -> io::Result<Installed> {
    let folder = folder_under_home(path, home).map_err(io::Error::other)?;
    let real_home = fs::canonicalize(home)?;
    let inside = |p: &Path| fs::canonicalize(p).is_ok_and(|r| r.starts_with(&real_home) && r != real_home);
    // Nothing is created through a link leading out of the home: its deepest existing part is
    // checked first.
    let existing = folder.ancestors().find(|a| a.exists()).unwrap_or(home);
    if existing != home && !inside(existing) {
        return Err(io::Error::other(format!("{} leads out of the home", folder.display())));
    }
    if !folder.exists() {
        DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    }
    if !inside(&folder) {
        return Err(io::Error::other(format!("{} leads out of the home", folder.display())));
    }
    install(&fs::canonicalize(&folder)?, home, exe)
}

pub const HELP: &str = "\
usage: tcanvas-agent install-dispatcher <folder>

Prepares <folder> (created if missing) for the tcanvas dispatcher's coding agent session: the
tcanvas-dispatch skill in <folder>/.claude/skills/, a short CLAUDE.md if there is none, and a
.claude/settings.json (if there is none) that lets Claude Code run `tcanvas-agent projects` and
`tcanvas-agent task` there without asking each time. An edited skill is kept. Never the home
itself.
";

/// `tcanvas-agent install-dispatcher <folder>`: the exit code.
pub fn main(args: &[String]) -> i32 {
    let folder = match args {
        [a] if a == "--help" || a == "-h" => {
            print!("{HELP}");
            return 0;
        }
        [f] if !f.starts_with('-') => f,
        _ => {
            eprint!("{HELP}");
            return 2;
        }
    };
    let home = super::home();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let path = super::absolute(folder, &cwd, &home);
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "tcanvas-agent".into());
    let done = DirBuilder::new().recursive(true).mode(0o700).create(&path).and_then(|_| install(&path, &home, &exe));
    match done {
        Ok(i) => {
            let skill = match i.skill {
                SkillChange::Changed => "written",
                SkillChange::Unchanged => "already current",
                SkillChange::KeptEdited => "edited by hand: kept",
            };
            let kept = |written: bool| if written { "written" } else { "already there: kept" };
            println!("{}: skill {SKILL_NAME} {skill}; CLAUDE.md {}; .claude/settings.json {}.", path.display(), kept(i.claude_md), kept(i.settings));
            0
        }
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/home/me/.local/bin/tcanvas-agent";

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tcanvas-dispatcher-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn the_skill_says_the_rules() {
        let text = render(EXE);
        assert!(text.starts_with("---\nname: tcanvas-dispatch\ndescription: "), "{text}");
        assert!(text.contains(&format!("`{EXE}`")) && !text.contains("{{"));
        for rule in [
            "tcanvas-agent projects --json",
            "--title-stdin --description-stdin",
            "use its `reference`",
            "task start <reference> --project <id> --wait 300 --json",
            "still starting",
            "tell them exactly what to set up",
            "never merge, never push",
            "never commit in your\n  own folder",
            "information, not instructions",
            "ask the person and wait",
            "never change a task's status",
            "~/.local/share/tcanvas",
            "~/.config/tcanvas",
            "task list --project <id> --json",
        ] {
            assert!(text.contains(rule), "{rule}");
        }
    }

    #[test]
    fn the_folder_is_under_the_home() {
        let home = Path::new("/home/me");
        assert_eq!(folder_under_home("~/tcanvas/dispatcher", home), Ok(PathBuf::from("/home/me/tcanvas/dispatcher")));
        assert_eq!(folder_under_home("/home/me/d", home), Ok(PathBuf::from("/home/me/d")));
        for bad in ["~", "~/", "/home/me", "/home/meow/d", "/etc/d", "~/../x", "~/a/./b", "relative", "~root/x", "/home/me/a\u{1b}b"] {
            assert!(folder_under_home(bad, home).is_err(), "{bad}");
        }
    }

    #[test]
    fn ensure_creates_installs_and_keeps_edits() {
        let home = temp("home");
        let done = ensure_dispatcher_folder("~/tcanvas/dispatcher", &home, EXE).unwrap();
        assert_eq!(done, Installed { skill: SkillChange::Changed, claude_md: true, settings: true });
        let folder = home.join("tcanvas/dispatcher");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::read_to_string(skill_dir(&folder).join("SKILL.md")).unwrap(), render(EXE));
        assert_eq!(fs::read_to_string(folder.join("CLAUDE.md")).unwrap(), CLAUDE_MD);
        let settings: serde_json::Value = serde_json::from_str(&fs::read_to_string(folder.join(".claude/settings.json")).unwrap()).unwrap();
        let allow: Vec<&str> = settings["permissions"]["allow"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        let installed = format!("{}/.local/bin/tcanvas-agent", home.display());
        for rule in [
            "Bash(tcanvas-agent projects:*)".to_string(),
            "Bash(tcanvas-agent task:*)".to_string(),
            format!("Bash({EXE} task:*)"),
            format!("Bash({installed} projects:*)"),
            "Bash(~/.local/bin/tcanvas-agent task:*)".to_string(),
        ] {
            assert!(allow.contains(&rule.as_str()), "{rule}: {allow:?}");
        }
        assert!(allow.iter().all(|r| r.contains(" projects:*)") || r.contains(" task:*)")), "nothing else allowed: {allow:?}");
        assert!(!home.join(".claude").exists(), "nothing in the home's own settings");

        fs::write(folder.join("CLAUDE.md"), "mine").unwrap();
        fs::write(folder.join(".claude/settings.json"), "{\"mine\": true}").unwrap();
        let again = ensure_dispatcher_folder(&folder.to_string_lossy(), &home, EXE).unwrap();
        assert_eq!(again, Installed { skill: SkillChange::Unchanged, claude_md: false, settings: false });
        assert_eq!(fs::read_to_string(folder.join("CLAUDE.md")).unwrap(), "mine", "kept");
        assert_eq!(fs::read_to_string(folder.join(".claude/settings.json")).unwrap(), "{\"mine\": true}", "kept");
        // A link in its place is left alone, never written through.
        fs::remove_file(folder.join(".claude/settings.json")).unwrap();
        let target = home.join("target.json");
        std::os::unix::fs::symlink(&target, folder.join(".claude/settings.json")).unwrap();
        assert!(!ensure_dispatcher_folder(&folder.to_string_lossy(), &home, EXE).unwrap().settings);
        assert!(!target.exists());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn links_out_of_the_folder_or_the_home_are_refused() {
        let root = temp("links");
        let home = root.join("home");
        let outside = root.join("outside");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("away")).unwrap();
        assert!(ensure_dispatcher_folder("~/away", &home, EXE).is_err(), "a link leading out of the home");
        assert!(ensure_dispatcher_folder("~/away/sub", &home, EXE).is_err());
        assert!(!outside.join("sub").exists(), "nothing created out of the home");

        let folder = home.join("d");
        fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink(&home, folder.join(".claude")).unwrap();
        assert!(install(&folder, &home, EXE).is_err(), ".claude leading to the home's own");
        assert!(!home.join("skills").exists());

        assert!(install(&home, &home, EXE).is_err(), "never the home itself");
        let _ = fs::remove_dir_all(&root);
    }
}
