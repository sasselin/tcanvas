//! Saves the layout (cards, projects with their tiles, wires, preferences) to `layout.json`.
//! Atomic write; an unreadable file is set aside, never silently overwritten.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::features::settings::Settings;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets::Notice;
use egui::Rect;

use crate::features::tiles::Tiles;
use crate::shell::world::{Card, CardId, PROJECT_COLORS, Project, ProjectId, RETIRED_ORANGE, Wire, World};

/// 2: explicit card membership in groups (`Card::project`), changes.
/// 3: tiles: each project keeps its split tree (`Project::tiles`); cards have no rectangle and the
/// view no camera any more. Older trees are rebuilt from the cards' rectangles (`Tiles::from_rects`).
const FORMAT_VERSION: u32 = 3;
const SAVE_DELAY: Duration = Duration::from_millis(800);

#[derive(Serialize, Deserialize)]
pub struct LayoutFile {
    pub version: u32,
    pub cards: Vec<Card>,
    pub projects: Vec<Project>,
    pub wires: Vec<Wire>,
    /// Open space (missing from older files, `null` when they were saved on the overview).
    #[serde(default)]
    pub space: Option<ProjectId>,
    #[serde(default)]
    pub rail_collapsed: bool,
    #[serde(default)]
    pub queue_hidden: bool,
    /// The drawer's open tab: one of the two at most. Versions with two side panels saved both at
    /// once; "Changes" wins.
    #[serde(default)]
    pub changes_open: bool,
    #[serde(default)]
    pub tasks_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawer_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes_list_width: Option<f32>,
    #[serde(default)]
    pub changes_wrap: bool,
    #[serde(default)]
    pub diff_side_by_side: bool,
    /// The app's settings (missing from older files: the defaults).
    #[serde(default, skip_serializing_if = "Settings::is_default")]
    pub settings: Settings,
}

/// Repositories added to a project kept from the file.
const MAX_ADDED_REPOS: usize = 100;

/// `%APPDATA%\tcanvas\config` on Windows, `~/.config/tcanvas` on Linux.
/// `TCANVAS_CONFIG_DIR` overrides it (tests, separate profiles).
pub fn default_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TCANVAS_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    directories::ProjectDirs::from("", "", "tcanvas").map(|d| d.config_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

pub struct Persistence {
    path: PathBuf,
    saved_revision: u64,
    dirty_since: Option<Instant>,
    pub last_error: Option<String>,
    /// That error is about saving, not about what was saved before.
    save_failed: bool,
    /// An unreadable layout is still where it was (it could not be set aside): nothing is saved over
    /// it, so that it can still be repaired by hand.
    keep_file: bool,
}

impl Persistence {
    pub fn new(dir: &Path) -> Self {
        Self { path: dir.join("layout.json"), saved_revision: 0, dirty_since: None, last_error: None, save_failed: false, keep_file: false }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The language chosen in the saved settings, read before the rest of the layout so that what
    /// loading says (an error, a recovered project's name) is in that language. `None`: the
    /// system's, or nothing readable.
    pub fn saved_language(&self) -> Option<crate::shell::i18n::Lang> {
        let text = fs::read_to_string(&self.path).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        Settings::from_value(value.get("settings")?).language.lang()
    }

    /// Loads the layout. A missing file gives an empty one; a corrupt file is renamed to
    /// `layout.json.corrupt-<timestamp>` and reported.
    pub fn load(&mut self, world: &mut World) {
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => {
                self.last_error = Some((t().layout_read_failed)(&self.path.display().to_string(), &e.to_string()));
                return;
            }
        };
        match serde_json::from_str::<LayoutFile>(&text) {
            Ok(file) => {
                // Before tiles, cards and projects had rectangles on a canvas.
                let old = (file.version < 3).then(|| OldRects::read(&text));
                world.projects = file.projects;
                // The old orange looked like "waiting": a group that had it gets the brown.
                for p in world.projects.iter_mut().filter(|p| p.color == RETIRED_ORANGE) {
                    p.color = PROJECT_COLORS[2];
                }
                // Each one is watched: only what the picker gives, whatever the file says.
                for p in &mut world.projects {
                    let mut seen = std::collections::BTreeSet::new();
                    p.added_repos.retain(|r| r.starts_with('/') && !r.chars().any(char::is_control) && seen.insert(r.clone()));
                    p.added_repos.truncate(MAX_ADDED_REPOS);
                }
                // Wires link groups; older layouts linked terminals: those are dropped.
                world.wires = file.wires.into_iter().filter(|w| w.from != w.to && world.project(&w.from).is_some() && world.project(&w.to).is_some()).collect();
                world.space = file.space.filter(|id| world.project(id).is_some());
                world.rail_collapsed = file.rail_collapsed;
                world.queue_hidden = file.queue_hidden;
                world.changes_open = file.changes_open;
                world.tasks_open = file.tasks_open && !file.changes_open;
                world.drawer_height = file.drawer_height;
                world.changes_list_width = file.changes_list_width;
                world.changes_wrap = file.changes_wrap;
                world.diff_side_by_side = file.diff_side_by_side;
                world.settings = file.settings;
                for mut card in file.cards {
                    // Version 1: a card belonged to the frame containing its center.
                    if file.version < 2 {
                        card.project = old.as_ref().and_then(|o| o.project_at(&card.id)).map(String::from);
                    }
                    card.project = card.project.filter(|id| world.project(id).is_some());
                    // Not placed one by one: the trees come with the file (or from the rectangles).
                    world.cards.push(card);
                }
                if let Some(old) = &old {
                    for p in &mut world.projects {
                        let members: Vec<(CardId, Rect)> = world.cards.iter().filter(|c| c.project.as_deref() == Some(p.id.as_str())).filter_map(|c| Some((c.id.clone(), old.card(&c.id)?))).collect();
                        p.tiles = Tiles::from_rects(&members);
                    }
                }
                // Older layouts had terminals outside any group; and each project's tiles must hold
                // exactly its terminals, whatever the file says.
                world.recover_cards();
                self.saved_revision = world.revision;
            }
            Err(e) => {
                // The settings it holds are kept, as `saved_language` read them before the load: the
                // list must show the language on screen, and the next save keep it.
                let settings = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v.get("settings").map(Settings::from_value));
                if let Some(settings) = &settings {
                    world.settings = settings.clone();
                }
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let backup = backup_path(&self.path, stamp, |p| p.exists());
                self.last_error = Some(match fs::rename(&self.path, &backup) {
                    Ok(()) => {
                        // Saved soon, not only on a clean exit: a crash or a forced stop must not lose them.
                        if settings.is_some() {
                            world.touch();
                        }
                        (t().layout_corrupt)(&e.to_string(), &backup.display().to_string())
                    }
                    Err(why) => {
                        self.keep_file = true;
                        (t().layout_corrupt_kept)(&e.to_string(), &why.to_string())
                    }
                });
            }
        }
    }

    /// Debounced save: batches changes that come close together (dragging the line between tiles…).
    pub fn tick(&mut self, world: &World) {
        if world.revision == self.saved_revision {
            self.dirty_since = None;
            return;
        }
        let since = *self.dirty_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= SAVE_DELAY {
            self.save_now(world);
        }
    }

    pub fn save_now(&mut self, world: &World) {
        if self.keep_file {
            // Changes wait for the next start: the unreadable file stays as the user left it.
            self.saved_revision = world.revision;
            self.dirty_since = None;
            return;
        }
        let file = LayoutFile {
            version: FORMAT_VERSION,
            cards: world.cards.clone(),
            projects: world.projects.clone(),
            wires: world.wires.clone(),
            space: world.space.clone(),
            rail_collapsed: world.rail_collapsed,
            queue_hidden: world.queue_hidden,
            changes_open: world.changes_open,
            tasks_open: world.tasks_open,
            drawer_height: world.drawer_height,
            changes_list_width: world.changes_list_width,
            changes_wrap: world.changes_wrap,
            diff_side_by_side: world.diff_side_by_side,
            settings: world.settings.clone(),
        };
        let mut value = serde_json::to_value(&file).expect("layout serializes");
        for_the_previous_version(&mut value);
        match write_atomic(&self.path, &serde_json::to_vec_pretty(&value).expect("layout serializes")) {
            Ok(()) => {
                self.saved_revision = world.revision;
                self.dirty_since = None;
                (self.last_error, self.save_failed) = (None, false);
            }
            Err(e) => (self.last_error, self.save_failed) = (Some((t().layout_save_failed)(&e.to_string())), true),
        }
    }

    /// What the status bar says when the layout could not be read or saved.
    pub fn notice(&self) -> Option<Notice> {
        let text = if self.save_failed { t().layout_not_saved } else { t().layout_not_loaded };
        self.last_error.as_ref().map(|e| Notice { text: text.into(), hint: e.clone(), color: theme::FAILED, action: None })
    }

    pub fn wants_repaint(&self) -> bool {
        self.dirty_since.is_some()
    }
}

/// Where an unreadable layout is set aside: `layout.json.corrupt-<stamp>`, then `-2`, `-3`… if that
/// name is taken (two unreadable files within a second), so that no earlier copy is replaced.
fn backup_path(path: &Path, stamp: u64, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let first = path.with_extension(format!("json.corrupt-{stamp}"));
    if !taken(&first) {
        return first;
    }
    (2u32..).map(|n| path.with_extension(format!("json.corrupt-{stamp}-{n}"))).find(|p| !taken(p)).expect("a free name")
}

/// Adds what the version before tiles (v0.1.12) requires to read the file, so that going back to it
/// loses nothing: a `camera`, and a `rect` on every card and project. Written only, never read: each
/// project's cards side by side in a row of their own, inside the project's frame.
fn for_the_previous_version(file: &mut serde_json::Value) {
    const CARD: egui::Vec2 = egui::Vec2::new(800.0, 500.0);
    const GAP: f32 = 40.0;
    let rect = |r: Rect| serde_json::to_value(r).expect("a rectangle serializes");
    let Some(file) = file.as_object_mut() else { return };
    file.insert("camera".into(), serde_json::json!({"center": {"x": 0.0, "y": 0.0}, "zoom": 1.0}));
    let mut frames: Vec<(String, Rect)> = Vec::new();
    let mut in_project: Vec<usize> = Vec::new();
    let projects: Vec<String> = file.get("projects").and_then(|p| p.as_array()).map(|list| list.iter().filter_map(|p| p.get("id")?.as_str().map(String::from)).collect()).unwrap_or_default();
    in_project.resize(projects.len() + 1, 0);
    if let Some(cards) = file.get_mut("cards").and_then(|c| c.as_array_mut()) {
        for card in cards.iter_mut().filter_map(|c| c.as_object_mut()) {
            let row = card.get("project").and_then(|p| p.as_str()).and_then(|p| projects.iter().position(|id| id == p)).unwrap_or(projects.len());
            let k = in_project[row];
            in_project[row] += 1;
            let min = egui::pos2(k as f32 * (CARD.x + GAP), row as f32 * (CARD.y + 3.0 * GAP));
            let r = Rect::from_min_size(min, CARD);
            card.insert("rect".into(), rect(r));
            if let Some(id) = projects.get(row) {
                match frames.iter_mut().find(|(p, _)| p == id) {
                    Some((_, f)) => *f = f.union(r),
                    None => frames.push((id.clone(), r)),
                }
            }
        }
    }
    if let Some(list) = file.get_mut("projects").and_then(|p| p.as_array_mut()) {
        for (row, project) in list.iter_mut().filter_map(|p| p.as_object_mut()).enumerate() {
            let id = project.get("id").and_then(|i| i.as_str()).unwrap_or_default().to_string();
            let empty = Rect::from_min_size(egui::pos2(0.0, row as f32 * (CARD.y + 3.0 * GAP)), CARD);
            let frame = frames.iter().find(|(p, _)| *p == id).map_or(empty, |(_, f)| *f).expand(GAP / 2.0);
            project.insert("rect".into(), rect(frame));
        }
    }
}

/// The rectangles a layout from before tiles gave its cards and projects on the canvas.
struct OldRects {
    cards: Vec<(CardId, Rect)>,
    projects: Vec<(ProjectId, Rect)>,
}

impl OldRects {
    fn read(text: &str) -> OldRects {
        let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let rects = |key: &str| -> Vec<(String, Rect)> {
            let list = value.get(key).and_then(|v| v.as_array()).cloned().unwrap_or_default();
            list.iter().filter_map(|item| Some((item.get("id")?.as_str()?.to_string(), serde_json::from_value::<Rect>(item.get("rect")?.clone()).ok()?))).collect()
        };
        OldRects { cards: rects("cards"), projects: rects("projects") }
    }

    fn card(&self, id: &str) -> Option<Rect> {
        self.cards.iter().find(|(c, _)| c == id).map(|(_, r)| *r)
    }

    /// The smallest project area that holds the card's center (version 1).
    fn project_at(&self, card: &str) -> Option<&str> {
        let center = self.card(card)?.center();
        self.projects.iter().filter(|(_, r)| r.contains(center)).min_by(|a, b| a.1.area().total_cmp(&b.1.area())).map(|(id, _)| id.as_str())
    }
}

/// Writes to a sibling temp file, then renames: never a half-written layout.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::settings::{Language, MinTile, Placement};
    use crate::features::tiles::{Dir, Node};
    use crate::shell::world::{CommandTemplate, QuickMessage, RECOVERED_PROJECT};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tcanvas-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn sample_templates() -> Vec<CommandTemplate> {
        vec![
            CommandTemplate { name: "Review".into(), command: "claude \"review it's $HOME\"\nnpm test".into(), task: true },
            CommandTemplate { name: "Logs".into(), command: "tail -f log/*.log".into(), task: false },
        ]
    }

    fn sample_messages() -> Vec<QuickMessage> {
        vec![
            QuickMessage { name: "Commit".into(), text: "Commit your changes, it's \"done\"\r\n- with a clear message".into(), enter: true },
            QuickMessage { name: "Draft".into(), text: "café 日本 \t$HOME \x1b[201~".into(), enter: false },
        ]
    }

    fn sample_world() -> World {
        let mut w = World::default();
        let mut a = Card::new(Some("~/api".into()));
        a.name = Some("server".into());
        a.attention = true;
        a.project = Some("p1".into());
        let mut b = Card::new(None);
        b.project = Some("p2".into());
        w.projects.push(Project {
            id: "p1".into(),
            name: "API".into(),
            color: [1, 2, 3],
            tiles: Default::default(),
            cwd: Some("~/api".into()),
            templates: sample_templates(),
            messages: sample_messages(),
            worktree_location: Some("../{repo}-{name}".into()),
            task_settings: crate::shell::world::TaskSettings { prompt: Some("Do {task_title}".into()), branch_prefix: Some("work/".into()), skip_confirm: true },
            merge_strategy: Some(protocol::MergeStrategy::Rebase),
            hidden_repos: Vec::new(),
            trusted_repos: Vec::new(),
            added_repos: Vec::new(),
        });
        w.projects.push(Project {
            id: "p2".into(),
            name: "Web".into(),
            color: [4, 5, 6],
            tiles: Default::default(),
            cwd: None,
            templates: Vec::new(),
            messages: Vec::new(),
            worktree_location: None,
            task_settings: Default::default(),
            merge_strategy: None,
            hidden_repos: Vec::new(),
            trusted_repos: Vec::new(),
            added_repos: Vec::new(),
        });
        w.wires.push(Wire { from: "p1".into(), to: "p2".into() });
        w.room = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0)));
        w.cell = egui::vec2(7.0, 14.0);
        w.add_card(a);
        w.add_card(b);
        let c = Card { project: Some("p1".into()), ..Card::new(None) };
        let ic = c.id.clone();
        w.add_card(c);
        let (ia, root) = (w.cards[0].id.clone(), w.projects[0].tiles.root.clone());
        assert!(matches!(&root, Some(Node::Split { .. })), "two tiles in API");
        w.projects[0].tiles.set_ratio(&[], 0.7);
        w.projects[0].tiles.set_text_size(&ic, 130);
        w.projects[0].tiles.full_screen = Some(ia);
        w.tasks_open = true;
        w.drawer_height = Some(412.5);
        w.changes_list_width = Some(260.0);
        w.changes_wrap = true;
        w.diff_side_by_side = true;
        w.settings = Settings {
            placement: Placement::Ask,
            keep: 0.7,
            larger_text_in_full_screen: true,
            close_drawer_in_full_screen: false,
            min_tile: MinTile::Large,
            language: Language::En,
            prices: Default::default(),
            animate_activity: false,
            activity_only_active: true,
        };
        w
    }

    #[test]
    fn roundtrip_keeps_layout_but_not_runtime_state() {
        let dir = temp_dir("roundtrip");
        let w = sample_world();
        Persistence::new(&dir).save_now(&w);

        let mut loaded = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut loaded);
        assert_eq!(p.last_error, None);
        assert_eq!(loaded.projects, w.projects, "each project's tiles too: tree, ratios, text sizes, full screen");
        assert_eq!(loaded.projects[0].templates, sample_templates(), "command templates are kept as typed");
        assert_eq!(loaded.projects[0].messages, sample_messages(), "quick messages too, with their Enter flag");
        assert_eq!(loaded.projects[0].worktree_location.as_deref(), Some("../{repo}-{name}"), "and where its worktrees go");
        assert_eq!(loaded.wires, w.wires);
        assert_eq!(loaded.cards.len(), 3);
        let a = &loaded.cards[0];
        assert_eq!((a.id.as_str(), a.name.as_deref(), a.cwd.as_deref()), (w.cards[0].id.as_str(), Some("server"), Some("~/api")));
        assert!(!a.attention, "runtime state is not saved");
        assert_eq!((a.project.as_deref(), loaded.cards[1].project.as_deref()), (Some("p1"), Some("p2")));
        assert!(loaded.tasks_open && !loaded.changes_open);
        assert_eq!((loaded.drawer_height, loaded.changes_list_width, loaded.changes_wrap), (Some(412.5), Some(260.0), true));
        assert!(loaded.diff_side_by_side);
        assert_eq!(loaded.settings, w.settings, "the settings are kept");
        assert!(!dir.join("layout.json.tmp").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Wires used to link terminals; now they link groups: old ones are dropped on load.
    #[test]
    fn added_repositories_are_kept_as_the_picker_gives_them_only() {
        let dir = temp_dir("added-repos");
        let mut w = sample_world();
        let many = (0..200).map(|i| format!("/r/{i}"));
        w.projects[0].added_repos = ["site", "~/site", "/r/a\nb", "/r/1", "/r/1"].into_iter().map(String::from).chain(many).collect();
        Persistence::new(&dir).save_now(&w);
        let mut loaded = World::default();
        Persistence::new(&dir).load(&mut loaded);
        let kept = &loaded.projects[0].added_repos;
        assert_eq!((kept.len(), kept[0].as_str(), kept[1].as_str()), (MAX_ADDED_REPOS, "/r/1", "/r/0"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wires_between_terminals_are_dropped_on_load() {
        let dir = temp_dir("old-wires");
        let mut w = sample_world();
        let (a, b) = (w.cards[0].id.clone(), w.cards[1].id.clone());
        w.wires.push(Wire { from: a, to: b });
        w.wires.push(Wire { from: "p1".into(), to: "gone".into() });
        Persistence::new(&dir).save_now(&w);
        let mut loaded = World::default();
        Persistence::new(&dir).load(&mut loaded);
        assert_eq!(loaded.wires, vec![Wire { from: "p1".into(), to: "p2".into() }]);
        fs::remove_dir_all(dir).unwrap();
    }

    /// Saves a group of each color, loads the layout again and returns the groups' colors.
    fn colors_after_a_restart(name: &str, colors: &[[u8; 3]]) -> Vec<[u8; 3]> {
        let dir = temp_dir(name);
        let mut w = World::default();
        for (k, color) in colors.iter().enumerate() {
            w.new_project(format!("p{k}"));
            w.projects[k].color = *color;
        }
        Persistence::new(&dir).save_now(&w);
        let mut loaded = World::default();
        Persistence::new(&dir).load(&mut loaded);
        fs::remove_dir_all(dir).unwrap();
        loaded.projects.iter().map(|p| p.color).collect()
    }

    #[test]
    fn a_saved_orange_group_turns_brown() {
        assert_eq!(colors_after_a_restart("orange", &[[230, 150, 60]]), [[173, 124, 92]]);
        assert_eq!(PROJECT_COLORS[2], [173, 124, 92]);
        assert!(!PROJECT_COLORS.contains(&RETIRED_ORANGE));
    }

    #[test]
    fn another_saved_color_is_kept() {
        // One step away from the old orange is another color.
        let mut colors = PROJECT_COLORS.to_vec();
        colors.extend([[231, 150, 60], [230, 151, 60], [1, 2, 3]]);
        assert_eq!(colors_after_a_restart("colors", &colors), colors);
    }

    /// A version 1 layout: no `project` on cards, membership was geometric.
    #[test]
    fn version_1_layouts_get_membership_from_geometry() {
        let dir = temp_dir("v1");
        fs::create_dir_all(&dir).unwrap();
        let card = |id: &str, x: f32| format!(r#"{{"id":"{id}","name":null,"rect":{{"min":{{"x":{x},"y":0.0}},"max":{{"x":{},"y":100.0}}}},"cwd":null,"stall_secs":60}}"#, x + 100.0);
        let json = format!(
            r#"{{"version":1,"camera":{{"center":{{"x":0.0,"y":0.0}},"zoom":1.0}},"cards":[{},{}],
               "projects":[{{"id":"p","name":"API","color":[1,2,3],"rect":{{"min":{{"x":-10.0,"y":-10.0}},"max":{{"x":5000.0,"y":5000.0}}}},"cwd":null}}],"wires":[]}}"#,
            card("inside", 100.0),
            card("outside", 9000.0)
        );
        fs::write(dir.join("layout.json"), json).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert_eq!(p.last_error, None);
        assert_eq!(w.card("inside").unwrap().project.as_deref(), Some("p"));
        assert_eq!(w.card("outside").unwrap().project.as_deref(), Some(RECOVERED_PROJECT), "outside every frame: recovered");
        assert_eq!(w.projects[0].tiles.cards(), ["inside"], "in its tiles");
        fs::remove_dir_all(dir).unwrap();
    }

    /// The free grid used to be an option: its saved value, on or off, is ignored and dropped.
    #[test]
    fn layouts_with_the_old_free_grid_option_still_load() {
        for old in [true, false] {
            let dir = temp_dir(&format!("free-grid-{old}"));
            fs::create_dir_all(&dir).unwrap();
            let json = format!(
                r#"{{"version":2,"camera":{{"center":{{"x":0.0,"y":0.0}},"zoom":1.0}},"cards":[],
                "projects":[{{"id":"p","name":"API","color":[1,2,3],"rect":{{"min":{{"x":0.0,"y":0.0}},"max":{{"x":600.0,"y":400.0}}}},"cwd":null}}],
                "wires":[],"space":"p","space_cameras":{{}},"changes_open":false,"free_grid":{old}}}"#
            );
            fs::write(dir.join("layout.json"), json).unwrap();
            let mut w = World::default();
            let mut p = Persistence::new(&dir);
            p.load(&mut w);
            assert_eq!(p.last_error, None);
            assert_eq!(w.open_group().map(|p| p.name.as_str()), Some("API"));
            p.save_now(&w);
            assert!(!fs::read_to_string(dir.join("layout.json")).unwrap().contains("free_grid"));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Settings this version cannot read in full (a newer app's choice, a hand edit): what it can
    /// read is kept, the rest takes its default, and the layout loads.
    /// The settings of an unreadable layout are written again soon after the start, not only when the
    /// window closes: an app stopped by force keeps them.
    #[test]
    fn settings_read_from_an_unreadable_layout_are_saved_again_soon() {
        let dir = temp_dir("corrupt-settings-saved");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("layout.json"), r#"{"settings":{"language":"en","placement":"grid"},"cards":"not a list"}"#).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert!(!dir.join("layout.json").exists(), "set aside");
        p.tick(&w);
        std::thread::sleep(SAVE_DELAY + Duration::from_millis(50));
        p.tick(&w);
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("layout.json")).expect("saved again")).unwrap();
        assert_eq!((saved["settings"]["language"].as_str(), saved["settings"]["placement"].as_str()), (Some("en"), Some("grid")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unreadable_layout_is_set_aside_under_a_name_not_taken() {
        let path = Path::new("/c/layout.json");
        assert_eq!(backup_path(path, 7, |_| false), Path::new("/c/layout.json.corrupt-7"));
        let taken = [Path::new("/c/layout.json.corrupt-7").to_path_buf(), Path::new("/c/layout.json.corrupt-7-2").to_path_buf()];
        assert_eq!(backup_path(path, 7, |p| taken.iter().any(|t| t == p)), Path::new("/c/layout.json.corrupt-7-3"));
        // Two unreadable files within a second: both copies are kept.
        let dir = temp_dir("corrupt-twice");
        fs::create_dir_all(&dir).unwrap();
        for text in ["first {", "second {"] {
            fs::write(dir.join("layout.json"), text).unwrap();
            Persistence::new(&dir).load(&mut World::default());
        }
        let mut kept: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect();
        kept.sort();
        assert_eq!(kept, ["first {", "second {"], "{:?}", fs::read_dir(&dir).unwrap().collect::<Vec<_>>());
        fs::remove_dir_all(dir).unwrap();
    }

    /// The folder refuses the rename (a file locked on Windows, a read-only folder): the unreadable
    /// file stays where it is, says so, and nothing is saved over it.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_layout_that_cannot_be_set_aside_is_never_saved_over() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("corrupt-kept");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("layout.json"), "not json {").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        if fs::read_dir(&dir).unwrap().count() > 1 {
            fs::remove_dir_all(dir).unwrap();
            return; // Root ignores the folder's rights: nothing to check.
        }
        crate::shell::i18n::set(crate::shell::i18n::Lang::En);
        assert!(p.last_error.as_deref().is_some_and(|e| e.contains("could not be set aside")), "{:?}", p.last_error);
        assert_eq!(p.notice().map(|n| n.text), Some("layout not loaded".to_string()));
        w.touch();
        p.save_now(&w);
        p.tick(&w);
        assert_eq!(fs::read_to_string(dir.join("layout.json")).unwrap(), "not json {", "left as it was");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_saved_language_is_read_before_the_layout_even_from_an_odd_file() {
        use crate::shell::i18n::Lang;
        let dir = temp_dir("saved-language");
        fs::create_dir_all(&dir).unwrap();
        let p = Persistence::new(&dir);
        assert_eq!(p.saved_language(), None, "no file");
        for (json, lang) in [
            (r#"{"settings":{"language":"fr"},"cards":"not a list"}"#, Some(Lang::Fr)),
            (r#"{"settings":{"language":"en"}}"#, Some(Lang::En)),
            (r#"{"settings":{"language":"system"}}"#, None),
            (r#"{"settings":{"language":"de"}}"#, None),
            (r#"{"settings":"odd"}"#, None),
            ("not json", None),
        ] {
            fs::write(dir.join("layout.json"), json).unwrap();
            assert_eq!(p.saved_language(), lang, "{json}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_it_cannot_read_take_their_defaults_and_the_layout_loads() {
        let dir = temp_dir("odd-settings");
        fs::create_dir_all(&dir).unwrap();
        let json = r#"{"version":2,"camera":{"center":{"x":0.0,"y":0.0},"zoom":1.0},"cards":[],"projects":[],"wires":[],
            "settings":{"placement":"spiral","keep":0.66,"larger_text_in_full_screen":true,"close_drawer_in_full_screen":false,"min_tile":"small","later":1}}"#;
        fs::write(dir.join("layout.json"), json).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert_eq!(p.last_error, None);
        assert_eq!(
            w.settings,
            Settings {
                placement: Placement::Split,
                keep: 0.65,
                larger_text_in_full_screen: true,
                close_drawer_in_full_screen: false,
                min_tile: MinTile::Medium,
                language: Language::System,
                prices: Default::default(),
                animate_activity: true,
                activity_only_active: false
            }
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// A price table that reads only in part: the layout loads, the rows that read are kept; a table
    /// of which nothing reads (or no list at all) gives the defaults; a layout without one too.
    #[test]
    fn prices_that_do_not_read_never_set_the_layout_aside() {
        use crate::features::settings::{PriceRow, PriceTable};
        let dir = temp_dir("odd-prices");
        fs::create_dir_all(&dir).unwrap();
        let load = |prices: &str| {
            let json = format!(r#"{{"version":3,"cards":[],"projects":[{{"id":"p","name":"API","color":[1,2,3],"cwd":"~/api"}}],"wires":[],"settings":{{"placement":"grid","prices":{prices}}}}}"#);
            fs::write(dir.join("layout.json"), json).unwrap();
            let mut w = World::default();
            let mut p = Persistence::new(&dir);
            p.load(&mut w);
            assert_eq!((p.last_error.as_deref(), w.projects.len(), w.settings.placement), (None, 1, Placement::Grid), "{prices}");
            w.settings.prices
        };
        let some = load(r#"[{"pattern":5},"opus",{"pattern":"llama","input":1,"output":2,"cache_read":0,"cache_write":0},null]"#);
        assert_eq!(some, PriceTable(vec![PriceRow::new("llama", 1.0, 2.0, 0.0, 0.0)]), "the row that reads is kept");
        for odd in [r#"{"opus":1}"#, "null", "12", r#""odd""#, r#"[{"pattern":5},"opus",null]"#] {
            assert!(load(odd).is_default(), "{odd}");
        }
        assert_eq!(load("[]"), PriceTable(Vec::new()), "a table the user emptied stays empty");
        // Older layouts have none: the defaults, and none written back.
        fs::write(dir.join("layout.json"), r#"{"version":3,"cards":[],"projects":[],"wires":[],"settings":{"placement":"grid"}}"#).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert!(w.settings.prices.is_default());
        p.save_now(&w);
        assert!(!fs::read_to_string(dir.join("layout.json")).unwrap().contains("prices"));
        fs::remove_dir_all(dir).unwrap();
    }

    /// A layout written before command templates: groups load without any, and a group without
    /// templates is saved as before (no new field).
    #[test]
    fn layouts_from_before_templates_still_load() {
        let dir = temp_dir("before-templates");
        fs::create_dir_all(&dir).unwrap();
        let json = r#"{"version":2,"camera":{"center":{"x":0.0,"y":0.0},"zoom":1.0},
            "cards":[{"id":"c1","name":null,"rect":{"min":{"x":0.0,"y":0.0},"max":{"x":100.0,"y":100.0}},"cwd":"~/api","stall_secs":60,"project":"p"}],
            "projects":[{"id":"p","name":"API","color":[1,2,3],"rect":{"min":{"x":-10.0,"y":-10.0},"max":{"x":500.0,"y":500.0}},"cwd":"~/api"}],
            "wires":[],"space":null,"space_cameras":{},"changes_open":false,"free_grid":false}"#;
        fs::write(dir.join("layout.json"), json).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert_eq!(p.last_error, None);
        assert_eq!((w.projects.len(), w.cards.len()), (1, 1));
        assert!(w.projects[0].templates.is_empty());
        assert!(w.projects[0].messages.is_empty());
        assert_eq!(w.projects[0].worktree_location, None, "worktrees go to the default location");
        assert_eq!((w.drawer_height, w.changes_list_width, w.changes_wrap), (None, None, false), "the drawer has its default sizes");
        assert!(!w.diff_side_by_side, "diffs stay in one column");
        assert_eq!(w.settings, Settings::default(), "the settings have their defaults");
        p.save_now(&w);
        let saved = fs::read_to_string(dir.join("layout.json")).unwrap();
        assert!(!saved.contains("templates") && !saved.contains("messages") && !saved.contains("worktree_location"), "{saved}");
        assert!(!saved.contains("settings"), "default settings are not written: {saved}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// A layout written with command templates but before quick messages loads with none; a
    /// message saved without its Enter flag presses Enter.
    #[test]
    fn layouts_from_before_quick_messages_still_load() {
        let dir = temp_dir("before-messages");
        fs::create_dir_all(&dir).unwrap();
        let project = |extra: &str| {
            format!(
                r#"{{"id":"p","name":"API","color":[1,2,3],"rect":{{"min":{{"x":-10.0,"y":-10.0}},"max":{{"x":500.0,"y":500.0}}}},"cwd":"~/api","templates":[{{"name":"Logs","command":"tail -f x"}}]{extra}}}"#
            )
        };
        let layout = |extra: &str| format!(r#"{{"version":2,"camera":{{"center":{{"x":0.0,"y":0.0}},"zoom":1.0}},"cards":[],"projects":[{}],"wires":[]}}"#, project(extra));
        fs::write(dir.join("layout.json"), layout("")).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert_eq!(p.last_error, None);
        assert_eq!(w.projects[0].templates.len(), 1);
        assert!(w.projects[0].messages.is_empty());
        fs::write(dir.join("layout.json"), layout(r#","messages":[{"name":"Go","text":"go on"}]"#)).unwrap();
        let mut w = World::default();
        Persistence::new(&dir).load(&mut w);
        assert_eq!(w.projects[0].messages, vec![QuickMessage { name: "Go".into(), text: "go on".into(), enter: true }]);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A layout saved on the overview, which showed every group and terminals outside of them.
    #[test]
    fn layouts_saved_on_the_overview_keep_every_terminal_and_link() {
        let dir = temp_dir("overview");
        fs::create_dir_all(&dir).unwrap();
        let rect = r#""rect":{"min":{"x":0.0,"y":0.0},"max":{"x":100.0,"y":100.0}}"#;
        let card = |id: &str, project: &str| format!(r#"{{"id":"{id}","name":null,{rect},"cwd":null,"project":{project}}}"#);
        let project = |id: &str| format!(r#"{{"id":"{id}","name":"{id}","color":[1,2,3],{rect},"cwd":null}}"#);
        let json = format!(
            r#"{{"version":2,"camera":{{"center":{{"x":0.0,"y":0.0}},"zoom":1.0}},"cards":[{},{},{}],"projects":[{},{}],"wires":[{{"from":"p","to":"q"}}],
            "space":null,"space_cameras":{{"":{{"center":{{"x":0.0,"y":0.0}},"zoom":0.3}}}},"changes_open":false}}"#,
            card("in", r#""p""#),
            card("loose", "null"),
            card("lost", r#""gone""#),
            project("p"),
            project("q")
        );
        fs::write(dir.join("layout.json"), json).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert_eq!(p.last_error, None);
        assert_eq!(w.wires, vec![Wire { from: "p".into(), to: "q".into() }]);
        let groups: Vec<_> = w.cards.iter().map(|c| c.project.as_deref()).collect();
        assert_eq!(groups, [Some("p"), Some(RECOVERED_PROJECT), Some(RECOVERED_PROJECT)]);
        p.save_now(&w);
        assert!(!fs::read_to_string(dir.join("layout.json")).unwrap().contains("space_cameras"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_collapsed_rail_and_the_hidden_queue_are_kept_and_older_layouts_show_both() {
        let dir = temp_dir("rail");
        let mut w = sample_world();
        w.rail_collapsed = true;
        w.queue_hidden = true;
        let mut p = Persistence::new(&dir);
        p.save_now(&w);
        w = World::default();
        p.load(&mut w);
        assert!(w.rail_collapsed && w.queue_hidden);
        // A file from before the rail.
        let text = fs::read_to_string(p.path()).unwrap().replace("\"rail_collapsed\": true,", "").replace("\"queue_hidden\": true,", "");
        assert!(!text.contains("rail_collapsed") && !text.contains("queue_hidden"));
        fs::write(p.path(), text).unwrap();
        w = World::default();
        p.load(&mut w);
        assert!(!w.rail_collapsed && !w.queue_hidden && w.projects.len() == sample_world().projects.len() && p.last_error.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    /// The sample layout as the version with two side panels wrote it, with these fields.
    fn saved_by_the_side_panels(name: &str, fields: &str) -> (PathBuf, World) {
        let dir = temp_dir(name);
        let mut p = Persistence::new(&dir);
        p.save_now(&sample_world());
        let mut json: serde_json::Value = serde_json::from_slice(&fs::read(p.path()).unwrap()).unwrap();
        let file = json.as_object_mut().unwrap();
        for new in ["drawer_height", "changes_list_width", "changes_open", "tasks_open", "diff_side_by_side"] {
            file.remove(new);
        }
        let old: serde_json::Value = serde_json::from_str(fields).unwrap();
        file.extend(old.as_object().unwrap().clone());
        fs::write(p.path(), json.to_string()).unwrap();
        let mut w = World::default();
        p.load(&mut w);
        assert_eq!(p.last_error, None);
        (dir, w)
    }

    /// What the version before tiles (v0.1.12) requires: a camera, and a rectangle on every card and
    /// project (it sets the file aside as corrupt without them, and every project with it).
    fn previous_version_reads(saved: &serde_json::Value) {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Camera {
            center: egui::Pos2,
            zoom: f32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            id: String,
            rect: Rect,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Previous {
            camera: Camera,
            cards: Vec<Item>,
            projects: Vec<Item>,
        }
        let previous: Previous = serde_json::from_value(saved.clone()).expect("the previous version reads it");
        assert!(previous.cards.iter().chain(&previous.projects).all(|i| i.rect.is_positive()), "rectangles of some size");
        // A card is drawn inside the frame of its project.
        for (card, value) in previous.cards.iter().zip(saved["cards"].as_array().unwrap()) {
            let project = value["project"].as_str().unwrap();
            let frame = previous.projects.iter().find(|p| p.id == project).unwrap().rect;
            assert!(frame.contains_rect(card.rect), "{} in {project}", card.id);
        }
    }

    #[test]
    fn a_layout_with_both_panels_open_keeps_changes() {
        let (dir, w) = saved_by_the_side_panels("both-panels", r#"{"changes_open":true,"tasks_open":true}"#);
        assert!(w.changes_open && !w.tasks_open);
        // Saved again: the fields the previous version reads are still there.
        Persistence::new(&dir).save_now(&w);
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("layout.json")).unwrap()).unwrap();
        assert_eq!((saved["version"].as_u64(), &saved["changes_open"], &saved["tasks_open"]), (Some(3), &true.into(), &false.into()));
        previous_version_reads(&saved);
        fs::remove_dir_all(dir).unwrap();
        for (fields, open) in [(r#"{"tasks_open":true}"#, (false, true)), (r#"{"changes_open":true,"tasks_open":false}"#, (true, false)), ("{}", (false, false))] {
            let (dir, w) = saved_by_the_side_panels("one-panel", fields);
            assert_eq!((w.changes_open, w.tasks_open), open, "{fields}");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn an_old_split_is_ignored_and_the_layout_still_loads() {
        let (dir, w) = saved_by_the_side_panels("old-split", r#"{"changes_open":true,"tasks_open":true,"changes_split":0.625,"changes_wrap":true}"#);
        let before = sample_world();
        assert_eq!((w.drawer_height, w.changes_list_width, w.changes_wrap), (None, None, true));
        // The cards' ids are new in each sample: the trees are compared by their shape.
        let shape = |w: &World| w.projects.iter().map(|p| Project { tiles: Default::default(), ..p.clone() }).collect::<Vec<_>>();
        assert_eq!((shape(&w), &w.wires), (shape(&before), &before.wires));
        assert_eq!(w.projects.iter().map(|p| p.tiles.cards().len()).collect::<Vec<_>>(), [2, 1]);
        assert_eq!(w.cards.iter().map(|c| (c.name.clone(), c.cwd.clone())).collect::<Vec<_>>(), before.cards.iter().map(|c| (c.name.clone(), c.cwd.clone())).collect::<Vec<_>>());
        Persistence::new(&dir).save_now(&w);
        assert!(!fs::read_to_string(dir.join("layout.json")).unwrap().contains("changes_split"));
        fs::remove_dir_all(dir).unwrap();
    }

    /// A layout from before tiles (version 2), as the app wrote it: API with one large terminal on the
    /// left and two stacked on the right, Web with one terminal.
    #[test]
    fn a_layout_from_before_tiles_gets_its_tiles_from_the_cards_rectangles() {
        let dir = temp_dir("before-tiles");
        fs::create_dir_all(&dir).unwrap();
        let rect = |x: f32, y: f32, w: f32, h: f32| format!(r#"{{"min":{{"x":{x},"y":{y}}},"max":{{"x":{},"y":{}}}}}"#, x + w, y + h);
        let card = |id: &str, project: &str, r: String| format!(r#"{{"id":"{id}","name":null,"rect":{r},"cwd":"/home/me/{project}","project":"{project}"}}"#);
        let project = |id: &str, r: String| format!(r#"{{"id":"{id}","name":"{id}","color":[94,129,244],"rect":{r},"cwd":"/home/me/{id}"}}"#);
        let json = format!(
            r#"{{"version":2,"camera":{{"center":{{"x":640.0,"y":360.0}},"zoom":0.8}},"cards":[{},{},{},{}],"projects":[{},{}],"wires":[{{"from":"api","to":"web"}}],
            "space":"api","rail_collapsed":false,"queue_hidden":false,"changes_open":false,"tasks_open":false,"changes_wrap":false,"diff_side_by_side":false}}"#,
            card("claude", "api", rect(0.0, 0.0, 1000.0, 820.0)),
            card("tests", "api", rect(1024.0, 0.0, 700.0, 398.0)),
            card("log", "api", rect(1024.0, 422.0, 700.0, 398.0)),
            card("site", "web", rect(5000.0, 0.0, 900.0, 600.0)),
            project("api", rect(-40.0, -40.0, 1804.0, 900.0)),
            project("web", rect(4960.0, -40.0, 980.0, 680.0)),
        );
        fs::write(dir.join("layout.json"), json).unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert_eq!(p.last_error, None);
        let Some(Node::Split { dir: Dir::Row, ratio, first, second }) = w.projects[0].tiles.root.clone() else { panic!("{:?}", w.projects[0].tiles) };
        assert!((0.55..0.62).contains(&ratio), "the large one keeps its share: {ratio}");
        assert_eq!(first.cards(), ["claude"]);
        assert!(matches!(*second, Node::Split { dir: Dir::Column, .. }), "two stacked on the right: {second:?}");
        assert_eq!(second.cards(), ["tests", "log"]);
        assert_eq!(w.projects[1].tiles.root, Some(Node::leaf("site")));
        assert_eq!(w.open_group().map(|p| p.id.as_str()), Some("api"));
        // Saved again: the new version, with what the previous one needs, ignored on reading.
        p.save_now(&w);
        let saved = fs::read_to_string(dir.join("layout.json")).unwrap();
        assert!(saved.contains("\"version\": 3"), "{saved}");
        previous_version_reads(&serde_json::from_str(&saved).unwrap());
        let mut again = World::default();
        Persistence::new(&dir).load(&mut again);
        assert_eq!(again.projects, w.projects, "and read back as it was");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_layout_that_cannot_be_saved_is_said_until_it_is() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::En);
        let dir = temp_dir("unsaved");
        // A folder where the temporary file goes: the write fails.
        fs::create_dir_all(dir.join("layout.json.tmp")).unwrap();
        let mut p = Persistence::new(&dir);
        assert!(p.notice().is_none());
        p.save_now(&sample_world());
        assert_eq!(p.notice().map(|n| n.text), Some("layout not saved".into()));
        fs::remove_dir(dir.join("layout.json.tmp")).unwrap();
        p.save_now(&sample_world());
        assert!(p.notice().is_none());
        fs::write(p.path(), "not json").unwrap();
        p.load(&mut World::default());
        assert_eq!(p.notice().map(|n| n.text), Some("layout not loaded".into()), "what was saved could not be read");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_file_is_an_empty_layout() {
        let mut w = World::default();
        let mut p = Persistence::new(&temp_dir("missing"));
        p.load(&mut w);
        assert!(w.cards.is_empty() && p.last_error.is_none());
    }

    #[test]
    fn corrupt_file_is_set_aside_not_lost() {
        crate::shell::i18n::set(crate::shell::i18n::Lang::Fr);
        let dir = temp_dir("corrupt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("layout.json"), b"{ pas du json").unwrap();
        let mut w = World::default();
        let mut p = Persistence::new(&dir);
        p.load(&mut w);
        assert!(w.cards.is_empty());
        assert!(p.last_error.as_deref().unwrap().contains("mis de côté"));
        let backups: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().contains("corrupt")).collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(backups[0].path()).unwrap(), b"{ pas du json");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tick_debounces_saves() {
        let dir = temp_dir("debounce");
        let mut w = sample_world();
        let mut p = Persistence::new(&dir);
        p.tick(&w);
        assert!(!p.path().exists(), "no immediate write");
        assert!(p.wants_repaint());
        std::thread::sleep(SAVE_DELAY + Duration::from_millis(50));
        p.tick(&w);
        assert!(p.path().exists());
        assert!(!p.wants_repaint());
        w.touch();
        p.tick(&w);
        assert!(p.wants_repaint());
        fs::remove_dir_all(dir).unwrap();
    }
}
