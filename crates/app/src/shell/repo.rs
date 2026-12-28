//! The repositories of a project. A project whose folder is in git has one, named by the project's id,
//! until the user adds another (`Project::added_repos`): then its own is one of several. One whose
//! folder only holds repositories (`shop/web`, `shop/api`) has each of them: the agent
//! finds them (`ChangeSet::repos`). Of several, each is watched, reviewed, merged and cleaned up on its own,
//! under a key made of the project's id and its path. That key is what the agent's commands and events
//! carry, and what the slices about git keep their state by: never the project alone, so that an
//! action on a repository cannot reach the one next to it.

use super::world::{Project, World};
use crate::features::worktrees::contains;

/// Names a repository: a project's id, or `key(project, path)`.
pub type RepoKey = String;

/// Between the project and the folder in a key (never in a project id).
const SEP: char = '\u{1f}';

/// The key of a folder of the project: one of its repositories, or a worktree shown in place of one.
pub fn key(project: &str, path: &str) -> RepoKey {
    format!("{project}{SEP}{path}")
}

/// The project a key belongs to: the key itself, or its first part.
pub fn project_of(key: &str) -> &str {
    key.split_once(SEP).map_or(key, |(p, _)| p)
}

/// The folder a key names (`None`: the project's own).
pub fn path_of(key: &str) -> Option<&str> {
    key.split_once(SEP).map(|(_, path)| path)
}

/// The last folder of a path.
pub fn folder_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("/")
}

impl World {
    /// The keys of the repositories shown for a project that has several (found in its folder, or added),
    /// by name. Empty for any other project: its folder is all there is.
    pub fn repos(&self, project: &str) -> Vec<RepoKey> {
        let Some(p) = self.project(project).filter(|p| p.cwd.is_some()) else { return Vec::new() };
        self.all_repos(p).iter().filter(|path| self.shows_repo(p, path)).map(|path| key(project, path)).collect()
    }

    /// Every repository of a project that has several, hidden ones included, by name: those found in its
    /// folder, those the user added, and with them the project's own when its folder is one.
    pub fn all_repos(&self, p: &Project) -> Vec<String> {
        if p.cwd.is_none() {
            return Vec::new();
        }
        let mut all = self.found_repos.get(&p.id).cloned().unwrap_or_default();
        let root = self.roots.get(&p.id).filter(|(_, git)| *git).map(|(path, _)| path);
        let added: Vec<&String> = p.added_repos.iter().filter(|a| Some(*a) != root).collect();
        if !added.is_empty() {
            all.extend(root.into_iter().chain(added).cloned());
            all.sort_by_key(|path| (folder_name(path).to_lowercase(), path.clone()));
            all.dedup();
        }
        all
    }

    /// Where a new repository of this project goes: in its folder, or beside it when it is one itself
    /// (never inside a repository). `None` until the agent told.
    pub fn new_repo_place(&self, project: &str) -> Option<String> {
        if let Some(place) = self.places.get(project) {
            return Some(place.clone());
        }
        // An agent that does not say.
        let (root, git) = self.roots.get(project)?;
        if !git {
            return Some(root.clone());
        }
        let (parent, _) = root.trim_end_matches('/').rsplit_once('/')?;
        Some(if parent.is_empty() { "/".into() } else { parent.into() })
    }

    /// A repository is shown and watched, unless the user hid it, or the agent held one it found and the
    /// user did not say to follow it.
    pub fn shows_repo(&self, p: &Project, path: &str) -> bool {
        let named = |list: &[String]| list.iter().any(|r| r == path);
        !named(&p.hidden_repos) && (named(&p.trusted_repos) || named(&p.added_repos) || !self.held_repos.get(&p.id).is_some_and(|held| named(held)))
    }

    /// How many of a project's repositories wait for the user to say that they may be followed.
    pub fn held_count(&self, project: &str) -> usize {
        let Some(p) = self.project(project) else { return 0 };
        self.held_repos.get(project).into_iter().flatten().filter(|r| !self.shows_repo(p, r) && !p.hidden_repos.contains(r)).count()
    }

    /// The project of a repository key, while that repository is shown (`None` for the key of a
    /// worktree shown in place of a repository).
    pub fn repo_owner(&self, key: &str) -> Option<&Project> {
        match path_of(key) {
            None => self.project(key),
            Some(path) => {
                let p = self.project(project_of(key)).filter(|p| p.cwd.is_some())?;
                (self.shows_repo(p, path) && self.all_repos(p).iter().any(|r| r == path)).then_some(p)
            }
        }
    }

    /// The repository picked in a project that has several, while it is shown: a terminal made by hand
    /// opens there. `None`: the whole folder.
    pub fn active_repo(&self, project: &str) -> Option<&RepoKey> {
        self.active_repos.get(project).filter(|key| path_of(key).is_some() && self.repo_owner(key).is_some())
    }

    /// Where a terminal made by hand opens in a project with a repository picked: its folder, or the
    /// worktree of it that the Changes tab shows.
    pub fn active_folder(&self, project: &str) -> Option<&str> {
        let key = self.active_repo(project)?;
        self.viewed_worktrees.get(key).map(String::as_str).or(path_of(key))
    }

    /// The folder a key names: the repository's, or the project's.
    pub fn folder_of<'a>(&'a self, key: &'a str) -> Option<&'a str> {
        path_of(key).or_else(|| self.project(key)?.cwd.as_deref())
    }

    /// What a repository is called: its folder, or its project.
    pub fn repo_name(&self, key: &str) -> String {
        path_of(key).map(folder_name).or_else(|| self.project(key).map(|p| p.name.as_str())).map_or_else(|| key.to_string(), super::widgets::visible_text)
    }

    /// The repository of the project that holds `path`, in its folder or in one of its worktrees,
    /// else the project's own folder.
    pub fn repo_holding(&self, project: &str, path: &str) -> RepoKey {
        let depth = |key: &String| {
            let trees = self.repo_worktrees.get(key).into_iter().flatten().map(String::as_str);
            path_of(key).into_iter().chain(trees).filter(|root| contains(root, path)).map(str::len).max()
        };
        let held = self.repos(project).into_iter().filter_map(|key| Some((depth(&key)?, key)));
        held.max_by_key(|(depth, _)| *depth).map_or_else(|| project.to_string(), |(_, key)| key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_names_a_project_or_one_of_its_folders() {
        let api = key("p1", "/home/me/shop/api");
        assert_eq!((project_of(&api), path_of(&api)), ("p1", Some("/home/me/shop/api")));
        assert_eq!((project_of("p1"), path_of("p1")), ("p1", None));
        assert_eq!((folder_name("/home/me/shop/api/"), folder_name("/")), ("api", "/"));
    }

    #[test]
    fn a_project_has_the_repositories_found_and_not_hidden() {
        let mut w = World::default();
        let id = w.new_project("shop".into());
        w.found_repos.insert(id.clone(), vec!["/s/api".into(), "/s/api-docs".into(), "/s/web".into()]);
        assert!(w.repos(&id).is_empty(), "no folder: nothing is watched");
        let api = key(&id, "/s/api");
        assert!(w.repo_owner(&api).is_none());
        w.projects[0].cwd = Some("~/s".into());
        w.projects[0].hidden_repos = vec!["/s/web".into()];
        assert_eq!(w.repos(&id), [api.clone(), key(&id, "/s/api-docs")]);
        assert_eq!(w.repo_owner(&api).map(|p| &p.id), Some(&id));
        assert!(w.repo_owner(&key(&id, "/s/web")).is_none(), "hidden");
        assert!(w.repo_owner(&key(&id, "/s/api/.claude/worktrees/x")).is_none(), "a worktree shown, not a repository");
        assert_eq!((w.folder_of(&api), w.folder_of(&id)), (Some("/s/api"), Some("~/s")));
        assert_eq!((w.repo_name(&api), w.repo_name(&id)), ("api".into(), "shop".into()));
        assert_eq!(w.repo_holding(&id, "/s/api/src"), api);
        assert_eq!(w.repo_holding(&id, "/s/api-docs"), key(&id, "/s/api-docs"), "whole names");
        assert_eq!(w.repo_holding(&id, "/s/web/src"), id);
        // Held by the agent: not followed until the user says so.
        w.held_repos.insert(id.clone(), vec!["/s/api".into()]);
        assert!(w.repo_owner(&api).is_none());
        assert_eq!(w.held_count(&id), 1);
        w.projects[0].trusted_repos = vec!["/s/api".into()];
        assert_eq!((w.repos(&id).len(), w.held_count(&id)), (2, 0));
        w.repo_worktrees.insert(api.clone(), vec!["/s/api-tax".into()]);
        assert_eq!(w.repo_holding(&id, "/s/api-tax/src"), api, "a worktree beside its repository");
    }
    #[test]
    fn a_repository_added_joins_the_projects_own() {
        let mut w = World::default();
        let id = w.new_project("shop".into());
        w.projects[0].cwd = Some("~/shop-api".into());
        w.roots.insert(id.clone(), ("/h/shop-api".into(), true));
        assert_eq!(w.new_repo_place(&id).as_deref(), Some("/h"), "beside it, never inside");
        w.projects[0].added_repos = vec!["/h/shop-api".into()];
        assert!(w.repos(&id).is_empty(), "itself: still a single repository");
        w.projects[0].added_repos = vec!["/else/Site".into()];
        assert_eq!(w.repos(&id), [key(&id, "/h/shop-api"), key(&id, "/else/Site")]);
        assert!(w.repo_owner(&key(&id, "/h/shop-api")).is_some());
        w.projects[0].added_repos.clear();
        assert!(w.repos(&id).is_empty());
        // In a folder of several: with those found, each once.
        w.roots.insert(id.clone(), ("/s".into(), false));
        w.found_repos.insert(id.clone(), vec!["/s/api".into(), "/s/web".into()]);
        w.projects[0].added_repos = vec!["/s/web".into(), "/else/blog".into()];
        assert_eq!(w.repos(&id), [key(&id, "/s/api"), key(&id, "/else/blog"), key(&id, "/s/web")]);
        assert_eq!(w.new_repo_place(&id).as_deref(), Some("/s"));
    }
}
