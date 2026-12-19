//! The dispatcher's side of the agent: one coding agent session that knows every tcanvas project
//! files tasks in the right one and asks for them to be started.
//!
//! - `projects.json` (`~/.local/share/tcanvas/`, `TCANVAS_TEST_HOME` replaces the home): the
//!   app's projects, written by `serve` on `AgentCmd::SetProjects`, read by
//!   `tcanvas-agent projects` and `task --project` (this file).
//! - `requests/`: the spool of start requests written by `tcanvas-agent task start` and answered by
//!   `serve` through the app (`spool`, `watch`).
//! - The dispatcher's folder and skill (`folder`, `skill.md`).
//!
//! Every file read here was written by someone else: bounded, never followed through a link,
//! cleaned of control characters before it is shown.

pub mod folder;
pub mod spool;
pub mod watch;

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use protocol::ProjectEntry;
use serde::{Deserialize, Serialize};

use super::agent_hooks::is_hidden_char;
use super::tasks;

/// Under the home: the folder of tcanvas's data.
pub const DATA_DIR: &str = ".local/share/tcanvas";
pub const PROJECTS_FILE: &str = "projects.json";

pub const MAX_PROJECTS: usize = 500;
pub const MAX_FOLDERS: usize = 64;
pub const MAX_NAME_CHARS: usize = 200;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_PATH_BYTES: usize = 4096;
/// The largest projects file read.
const MAX_FILE_BYTES: u64 = 4 << 20;

/// The home: `TCANVAS_TEST_HOME`, else `HOME`.
pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("TCANVAS_TEST_HOME").ok().filter(|h| !h.is_empty()).or_else(|| std::env::var("HOME").ok()).unwrap_or_else(|| "/".into()))
}

pub fn data_dir() -> PathBuf {
    home().join(DATA_DIR)
}

pub fn projects_path() -> PathBuf {
    data_dir().join(PROJECTS_FILE)
}

/// The projects file as written.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct ProjectsFile {
    #[serde(default)]
    pub version: u32,
    /// When the app sent them (seconds since the epoch).
    #[serde(default)]
    pub updated: u64,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
}

/// `text` on one line, without control nor bidi characters, at most `max` characters.
fn clean_text(text: &str, max: usize) -> String {
    let visible: String = text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|&c| !is_hidden_char(c)).collect();
    visible.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// `~` or `~/...` with the home `home` in its place; any other path as it is.
pub fn expand_home(path: &str, home: &Path) -> String {
    match path.strip_prefix('~') {
        Some("") => home.to_string_lossy().into_owned(),
        Some(rest) if rest.starts_with('/') => format!("{}/{}", home.to_string_lossy().trim_end_matches('/'), rest.trim_start_matches('/')),
        _ => path.to_string(),
    }
}

/// A folder kept: `~` expanded with `home`, absolute, bounded, no control character, no `..` nor
/// `.` component.
fn clean_folder(path: &str, home: &Path) -> Option<String> {
    let path = &expand_home(path.trim(), home);
    let ok = path.starts_with('/')
        && path.len() <= MAX_PATH_BYTES
        && !path.chars().any(is_hidden_char)
        && Path::new(path).components().all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        && !path.split('/').any(|part| part == "." || part == "..");
    ok.then(|| if path.len() > 1 { path.trim_end_matches('/').to_string() } else { path.to_string() })
}

/// The projects as kept: ids that are short visible text and unique, names on one line (the id
/// when empty), folders that are clean absolute paths (`~` read as `home`, deduplicated), all
/// bounded.
pub fn sanitize(projects: Vec<ProjectEntry>, home: &Path) -> Vec<ProjectEntry> {
    let mut out: Vec<ProjectEntry> = Vec::new();
    for p in projects {
        if out.len() >= MAX_PROJECTS {
            break;
        }
        let id = p.id.trim().to_string();
        if id.is_empty() || id.len() > MAX_ID_BYTES || id.chars().any(|c| is_hidden_char(c) || c.is_whitespace()) || out.iter().any(|o| o.id == id) {
            continue;
        }
        let name = Some(clean_text(&p.name, MAX_NAME_CHARS)).filter(|n| !n.is_empty()).unwrap_or_else(|| id.clone());
        let mut folders: Vec<String> = Vec::new();
        for f in p.folders.iter().filter_map(|f| clean_folder(f, home)) {
            if folders.len() < MAX_FOLDERS && !folders.contains(&f) {
                folders.push(f);
            }
        }
        out.push(ProjectEntry { id, name, folders });
    }
    out
}

/// Writes the projects (sanitized) to `path`, atomically, 0600.
pub fn write_projects(path: &Path, projects: &[ProjectEntry], now: u64) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = ProjectsFile { version: 1, updated: now, projects: projects.to_vec() };
    let mut bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    bytes.push(b'\n');
    tasks::write_atomic(path, &bytes)
}

/// Reads a file someone else wrote: never through a link, a regular file, at most `max` bytes.
pub fn read_bounded(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a regular file"));
    }
    let mut bytes = Vec::new();
    (&mut f).take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too large"));
    }
    Ok(bytes)
}

/// Why the projects cannot be read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ProjectsError {
    /// No file: the app never sent its projects.
    Missing,
    Unreadable(String),
}

impl ProjectsError {
    pub fn message(&self) -> String {
        match self {
            ProjectsError::Missing => "No list of tcanvas projects yet: the tcanvas app must be running (and connected to WSL) to share its projects.".into(),
            ProjectsError::Unreadable(detail) => format!("The list of tcanvas projects cannot be read ({detail}): open the tcanvas app to write it again."),
        }
    }
}

/// The projects the app last sent (sanitized again: the file may have been edited).
pub fn read_projects(path: &Path) -> Result<ProjectsFile, ProjectsError> {
    let bytes = match read_bounded(path, MAX_FILE_BYTES) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ProjectsError::Missing),
        Err(e) => return Err(ProjectsError::Unreadable(e.to_string())),
    };
    let mut file: ProjectsFile = serde_json::from_slice(&bytes).map_err(|e| ProjectsError::Unreadable(e.to_string()))?;
    file.projects = sanitize(file.projects, &home());
    Ok(file)
}

// --- Which project ---------------------------------------------------------------------------------

/// `path` without `.` and `..` (lexically), absolute from `cwd`, `~` expanded with `home`.
pub fn absolute(path: &str, cwd: &Path, home: &Path) -> PathBuf {
    let expanded = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    };
    let joined = if expanded.is_absolute() { expanded } else { cwd.join(expanded) };
    let mut out = PathBuf::from("/");
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    out
}

fn looks_like_path(query: &str) -> bool {
    query.starts_with('/') || query.starts_with('~') || query.starts_with('.') || query.contains('/')
}

fn named(p: &ProjectEntry) -> String {
    format!("{} (id {})", p.name, p.id)
}

fn candidates(ps: &[&ProjectEntry]) -> String {
    let mut names: Vec<String> = ps.iter().take(20).map(|p| named(p)).collect();
    if ps.len() > names.len() {
        names.push("...".into());
    }
    names.join(", ")
}

/// The project holding `path` (`canon`: a folder as compared, resolved where it exists): the one
/// with the deepest folder that is `path` or one of its parents.
pub fn project_holding<'a>(projects: &'a [ProjectEntry], path: &Path, canon: &dyn Fn(&str) -> PathBuf) -> Result<Option<&'a ProjectEntry>, String> {
    let mut best: Vec<(&ProjectEntry, usize)> = Vec::new();
    for p in projects {
        let depth = p.folders.iter().map(|f| canon(f)).filter(|f| path.starts_with(f)).map(|f| f.components().count()).max();
        if let Some(d) = depth {
            best.push((p, d));
        }
    }
    let Some(deepest) = best.iter().map(|(_, d)| *d).max() else { return Ok(None) };
    let top: Vec<&ProjectEntry> = best.iter().filter(|(_, d)| *d == deepest).map(|(p, _)| *p).collect();
    match top.as_slice() {
        [one] => Ok(Some(one)),
        many => Err(format!("{} is in the folders of several projects: {}. Name the project instead.", path.display(), candidates(many))),
    }
}

/// How a project may be named.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Naming {
    /// Its id, its name or a folder: what writes (`add`, `note`, `status`, `dep`, `start`).
    Exact,
    /// Also a unique start of its name: what only reads (`list`, `show`, `prime`).
    Prefix,
}

/// The project `query` names: its id, its name (any case), a folder of it (or a path inside one),
/// or (`Naming::Prefix` only) a unique start of its name. Unknown or ambiguous: refused, naming
/// the candidates.
pub fn find_project<'a>(projects: &'a [ProjectEntry], query: &str, naming: Naming, cwd: &Path, home: &Path, canon: &dyn Fn(&str) -> PathBuf) -> Result<&'a ProjectEntry, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("The project cannot be empty.".into());
    }
    if projects.is_empty() {
        return Err("tcanvas has no project yet.".into());
    }
    if let Some(p) = projects.iter().find(|p| p.id == q) {
        return Ok(p);
    }
    let lower = q.to_lowercase();
    let same: Vec<&ProjectEntry> = projects.iter().filter(|p| p.name.to_lowercase() == lower).collect();
    match same.as_slice() {
        [one] => return Ok(one),
        [] => {}
        many => return Err(format!("{q:?} names several projects: {}. Use the id.", candidates(many))),
    }
    if looks_like_path(q) {
        let path = absolute(q, cwd, home);
        let path = fs::canonicalize(&path).unwrap_or(path);
        return project_holding(projects, &path, canon)?.ok_or_else(|| format!("No project holds {}; the projects are {}.", path.display(), candidates(&projects.iter().collect::<Vec<_>>())));
    }
    let starting: Vec<&ProjectEntry> = projects.iter().filter(|p| p.name.to_lowercase().starts_with(&lower)).collect();
    if naming == Naming::Exact {
        let near = if starting.is_empty() { projects.iter().collect() } else { starting };
        return Err(format!("No project named exactly {q:?}: a command that writes takes a project's id, its whole name or one of its folders; candidates: {}.", candidates(&near)));
    }
    match starting.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("No project {q:?}; the projects are {}.", candidates(&projects.iter().collect::<Vec<_>>()))),
        many => Err(format!("{q:?} is ambiguous: it matches {}.", candidates(many))),
    }
}

/// A folder as compared: resolved where it exists.
pub fn canon(folder: &str) -> PathBuf {
    fs::canonicalize(folder).unwrap_or_else(|_| PathBuf::from(folder))
}

/// The folder whose task list is the project's: its first folder that exists.
pub fn list_folder(p: &ProjectEntry) -> Result<PathBuf, String> {
    p.folders.iter().map(PathBuf::from).find(|f| f.is_dir()).ok_or_else(|| format!("None of the folders of the project {} exists in WSL.", named(p)))
}

/// `--project` resolved for a command run in `cwd`: the project and the folder of its list.
pub fn resolve_project(query: &str, naming: Naming, cwd: &Path) -> Result<(ProjectEntry, PathBuf), String> {
    let file = read_projects(&projects_path()).map_err(|e| e.message())?;
    let p = find_project(&file.projects, query, naming, cwd, &home(), &canon)?;
    let folder = list_folder(p)?;
    Ok((p.clone(), folder))
}

// --- `tcanvas-agent projects` ----------------------------------------------------------------------

pub const PROJECTS_HELP: &str = "\
usage: tcanvas-agent projects [--json]

The tcanvas projects, as the app last shared them: each name, its id and its folders (the
first one that exists holds the project's task list). Use an id (best), a whole name or a
folder with `tcanvas-agent task <command> --project <project>`; list, show and prime also take
a unique start of a name.
";

/// The human listing.
pub fn projects_text(projects: &[ProjectEntry]) -> String {
    let mut out = String::new();
    for p in projects {
        out.push_str(&format!("{}  (id {})\n", p.name, p.id));
        for f in &p.folders {
            out.push_str(&format!("  {f}\n"));
        }
    }
    out
}

/// `tcanvas-agent projects ...`: the exit code.
pub fn projects_main(args: &[String]) -> i32 {
    let json = match args {
        [] => false,
        [a] if a == "--json" => true,
        [a] if a == "--help" || a == "-h" => {
            print!("{PROJECTS_HELP}");
            return 0;
        }
        _ => {
            eprint!("{PROJECTS_HELP}");
            return 2;
        }
    };
    let file = match read_projects(&projects_path()) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{}", e.message());
            return 1;
        }
    };
    if !spool::serve_alive() {
        eprintln!("tcanvas is not running: this is the list it last shared, it may be out of date.");
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&file.projects).unwrap_or_else(|_| "[]".into()));
    } else if file.projects.is_empty() {
        eprintln!("tcanvas has no project.");
    } else {
        print!("{}", projects_text(&file.projects));
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str, folders: &[&str]) -> ProjectEntry {
        ProjectEntry { id: id.into(), name: name.into(), folders: folders.iter().map(|f| f.to_string()).collect() }
    }

    fn plain(f: &str) -> PathBuf {
        PathBuf::from(f)
    }

    #[test]
    fn sanitize_keeps_clean_bounded_entries() {
        let long = "x".repeat(MAX_NAME_CHARS + 50);
        let projects = vec![
            entry("p1", "  Bill\u{202e}ing\n app\t ", &["/home/me/billing/", "/home/me/billing", "relative/path", "/home/me/../etc", "/home/me/a\u{0}b", "/home/me/./x"]),
            entry("p1", "Duplicate id", &["/a"]),
            entry("", "No id", &["/a"]),
            entry("has space", "Bad id", &["/a"]),
            entry("p2", "", &["/"]),
            entry("p3", &long, &[]),
        ];
        let kept = sanitize(projects, Path::new("/home/me"));
        assert_eq!(kept.len(), 3, "{kept:?}");
        assert_eq!(kept[0], entry("p1", "Billing app", &["/home/me/billing"]));
        assert_eq!(kept[1], entry("p2", "p2", &["/"]), "an empty name becomes the id");
        assert_eq!(kept[2].name.chars().count(), MAX_NAME_CHARS);
        let many: Vec<ProjectEntry> = (0..MAX_PROJECTS + 5).map(|i| entry(&format!("p{i}"), "n", &[])).collect();
        assert_eq!(sanitize(many, Path::new("/h")).len(), MAX_PROJECTS);
        let folders: Vec<String> = (0..MAX_FOLDERS + 5).map(|i| format!("/f{i}")).collect();
        let one = ProjectEntry { id: "p".into(), name: "n".into(), folders };
        assert_eq!(sanitize(vec![one], Path::new("/h"))[0].folders.len(), MAX_FOLDERS);
    }

    #[test]
    fn the_projects_file_round_trips_private_and_bounded() {
        let dir = std::env::temp_dir().join(format!("tcanvas-projects-file-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("share").join(PROJECTS_FILE);
        assert_eq!(read_projects(&path), Err(ProjectsError::Missing));
        let ps = sanitize(vec![entry("p1", "Billing", &["/home/me/billing"])], Path::new("/home/me"));
        write_projects(&path, &ps, 42).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let read = read_projects(&path).unwrap();
        assert_eq!((read.version, read.updated, &read.projects), (1, 42, &ps));
        // Edited by hand: sanitized again on read.
        fs::write(&path, r#"{"projects":[{"id":"a","name":"x\u001b[31m","folders":["rel"]}]}"#).unwrap();
        assert_eq!(read_projects(&path).unwrap().projects, vec![entry("a", "x[31m", &[])]);
        fs::write(&path, "not json").unwrap();
        assert!(matches!(read_projects(&path), Err(ProjectsError::Unreadable(_))));
        // A link is never followed.
        fs::remove_file(&path).unwrap();
        let target = dir.join("elsewhere.json");
        write_projects(&target, &ps, 1).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(matches!(read_projects(&path), Err(ProjectsError::Unreadable(_))));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_project_is_found_by_id_name_folder_or_prefix() {
        let ps = vec![
            entry("p1", "Billing", &["/home/me/billing", "/home/me/wt/billing-fix"]),
            entry("p2", "Billboard", &["/home/me/board"]),
            entry("p3", "Site", &["/home/me"]),
            entry("p4", "site", &["/srv/site"]),
        ];
        let home = Path::new("/home/me");
        let cwd = Path::new("/home/me/billing/src");
        let find = |q: &str| find_project(&ps, q, Naming::Prefix, cwd, home, &plain).map(|p| p.id.clone());
        let exact = |q: &str| find_project(&ps, q, Naming::Exact, cwd, home, &plain).map(|p| p.id.clone());
        assert_eq!(find("p2"), Ok("p2".into()));
        assert_eq!(find("billing"), Ok("p1".into()), "any case");
        assert_eq!(find("Billb"), Ok("p2".into()), "a unique start");
        assert!(find("Bill").unwrap_err().contains("ambiguous"), "{:?}", find("Bill"));
        let twice = find("SITE").unwrap_err();
        assert!(twice.contains("several projects") && twice.contains("Site (id p3)") && twice.contains("site (id p4)"), "{twice}");
        assert_eq!(find("p4"), Ok("p4".into()), "the id tells them apart");
        assert_eq!(find("/home/me/wt/billing-fix/src"), Ok("p1".into()), "a path inside a folder");
        assert_eq!(find("."), Ok("p1".into()), "the current folder");
        assert_eq!(find("~/board"), Ok("p2".into()), "~ is the home");
        assert_eq!(find("~/notes"), Ok("p3".into()), "the deepest folder wins: the home is p3's");
        assert_eq!(find("../.."), Ok("p3".into()));
        let unknown = find("nothing").unwrap_err();
        assert!(unknown.contains("No project \"nothing\"") && unknown.contains("Billboard (id p2)"), "{unknown}");
        assert!(find("/opt/x").unwrap_err().contains("No project holds /opt/x"));
        assert!(find(" ").is_err());
        assert!(find_project(&[], "x", Naming::Prefix, cwd, home, &plain).unwrap_err().contains("no project"));
        // Two projects sharing a folder: ambiguous.
        let shared = vec![entry("a", "A", &["/w"]), entry("b", "B", &["/w"])];
        assert!(find_project(&shared, "/w/x", Naming::Prefix, cwd, home, &plain).unwrap_err().contains("several projects"));
        // What writes takes an id, a whole name or a folder, never a start of a name.
        assert_eq!(exact("p2"), Ok("p2".into()));
        assert_eq!(exact("billboard"), Ok("p2".into()));
        assert_eq!(exact("~/board/src"), Ok("p2".into()));
        let start = exact("Billb").unwrap_err();
        assert!(start.contains("No project named exactly \"Billb\"") && start.contains("Billboard (id p2)") && !start.contains("Site"), "{start}");
        let none = exact("zzz").unwrap_err();
        assert!(none.contains("Site (id p3)"), "every project is a candidate: {none}");
    }

    #[test]
    fn folders_under_the_home_written_with_a_tilde_are_kept() {
        let home = Path::new("/home/me");
        assert_eq!(expand_home("~", home), "/home/me");
        assert_eq!(expand_home("~/x", home), "/home/me/x");
        assert_eq!(expand_home("~//x/", Path::new("/home/me/")), "/home/me/x/");
        assert_eq!(expand_home("~root/x", home), "~root/x");
        let kept = sanitize(vec![entry("d", "Dispatcher", &["~/tcanvas-dispatcher", "~", "~/../etc", "~root/x"])], home);
        assert_eq!(kept[0].folders, vec!["/home/me/tcanvas-dispatcher".to_string(), "/home/me".to_string()]);
    }

    #[test]
    fn absolute_paths_are_lexical() {
        let (cwd, home) = (Path::new("/a/b"), Path::new("/h"));
        assert_eq!(absolute("../c", cwd, home), PathBuf::from("/a/c"));
        assert_eq!(absolute("~", cwd, home), PathBuf::from("/h"));
        assert_eq!(absolute("~/x/./y", cwd, home), PathBuf::from("/h/x/y"));
        assert_eq!(absolute("~other/x", cwd, home), PathBuf::from("/a/b/~other/x"));
        assert_eq!(absolute("/../../x", cwd, home), PathBuf::from("/x"));
    }

    #[test]
    fn the_listing_names_each_project_and_its_folders() {
        let ps = vec![entry("p1", "Billing", &["/home/me/billing", "/home/me/wt"]), entry("p2", "Empty", &[])];
        assert_eq!(projects_text(&ps), "Billing  (id p1)\n  /home/me/billing\n  /home/me/wt\nEmpty  (id p2)\n");
    }
}
