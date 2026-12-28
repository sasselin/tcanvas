//! Who works in which repository, for the projects whose folder holds several: one coding agent opened
//! on the whole folder works in each of them, often through subagents in the background, and its
//! terminal says neither. What its hooks report (`AgentEvent::Activity`) does: the file a tool call
//! touched is in a repository. A command names no folder: it counts for the repository it mentions,
//! else for the one its agent worked in last. A tool call is told once it is over.
//!
//! The line between the tiles and the drawer (`strip_ui`) shows it, always there in these projects:
//! the terminals would be resized each time an agent starts or stops. `World::repo_work` tells the
//! header and the rail. The `activity` slice asks the agent for it.

use std::collections::{BTreeMap, BTreeSet};

use egui::{FontId, Frame, Id, Margin, Panel, Rect, Ui, pos2, vec2};
use protocol::{ActivityEvent, ActivityKind, ActivityTarget, AgentCmd, AgentEvent, TermStatus};

use crate::features::worktrees::contains;

use crate::shell::event::Event;
use crate::shell::fonts;
use crate::shell::i18n::t;
use crate::shell::repo::{self, RepoKey};
use crate::shell::theme;
use crate::shell::widgets::{self, visible_text};
use crate::shell::world::{Card, CardId, World};

pub const HEIGHT: f32 = 34.0;
/// Around the line, inside a cell, between its parts; the side of its mark.
const SIDE: f32 = 8.0;
const PAD: f32 = 8.0;
const GAP: f32 = 8.0;
const MARK: f32 = 9.0;
/// Least width of a repository's cell; the others go to "+N".
const MIN_CELL: f32 = 260.0;
/// A subagent whose end was never told is forgotten after this long without a word.
const LOST_MS: u64 = 20 * 60 * 1000;
/// Longest text kept of what an agent told.
const MAX_CHARS: usize = 120;

/// Someone at work in a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Work {
    pub card: CardId,
    /// The subagent's task (else its type), or its terminal's title.
    pub who: String,
    /// The last tool call: "Edit clients.ts".
    pub action: String,
    /// The last file, or the repository's folder: which worktree it is in.
    pub path: String,
    at_ms: u64,
}

/// An agent, or one of its subagents.
#[derive(Clone, Debug, Default)]
struct Actor {
    kind: Option<String>,
    /// Where it last worked (absolute).
    path: Option<String>,
    action: String,
    /// A subagent's own folder, when it was started in one.
    cwd: Option<String>,
    at_ms: u64,
}

#[derive(Default)]
struct Session {
    /// The agent's own folder: paths inside it come without it.
    cwd: Option<String>,
    main: Actor,
    subagents: BTreeMap<String, Actor>,
    /// The task of each subagent, when told.
    tasks: BTreeMap<String, String>,
    /// Those told to be over: one's start may be told late.
    stopped: BTreeSet<String>,
    /// The foreground command all this was told under: another one, and that agent is gone.
    command: Option<String>,
    last_ms: u64,
}

/// Every session's agents, by tmux session name.
#[derive(Default)]
pub struct RepoWork {
    sessions: BTreeMap<String, Session>,
}

/// The command in the foreground of a terminal.
fn command_of(card: &Card) -> Option<String> {
    card.info.as_ref()?.command.clone()
}

fn cut(text: &str) -> String {
    widgets::elide_middle(&visible_text(text), MAX_CHARS)
}

/// `path` as an absolute one, from `cwd`, its `.` and `..` resolved by name only. `None`: unknown (cut
/// at the start by the agent, or relative to nothing).
fn absolute(path: &str, cwd: Option<&str>) -> Option<String> {
    let full = if path.starts_with('/') { path.to_string() } else { format!("{}/{path}", cwd.filter(|c| c.starts_with('/'))?) };
    if path.starts_with('\u{2026}') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in full.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// Where in the repositories (their folders, then their worktrees': `roots`) a command says it works
/// (`cd shop-api && cargo test`), when it names only one: by its path, or by its folder at the start
/// of a word, read from `cwd`.
fn mentioned(line: &str, roots: &[String], cwd: Option<&str>) -> Option<String> {
    let words = line.split(|c: char| c.is_whitespace() || "\"'=;&|()".contains(c)).filter(|w| !w.is_empty());
    let paths: Vec<String> = words.filter_map(|w| absolute(w, cwd)).collect();
    let root_of = |path: &str| roots.iter().filter(|r| contains(r, path)).max_by_key(|r| r.len());
    // Relative words that lead nowhere (`test`) are in the folder it runs in: they name nothing.
    let here = cwd.and_then(root_of);
    let mut named: Vec<(&String, &String)> = paths.iter().filter_map(|p| Some((root_of(p)?, p))).filter(|(root, _)| Some(*root) != here).collect();
    named.dedup_by_key(|(root, _)| *root);
    match &named[..] {
        [(_, path)] => Some(path.to_string()),
        _ => None,
    }
}

/// "Edit clients.ts", "Bash cargo test".
fn words(e: &ActivityEvent) -> String {
    let tool = e.tool.as_deref().unwrap_or_default();
    let target = match &e.target {
        Some(ActivityTarget::File { path }) => repo::folder_name(path),
        Some(ActivityTarget::Command { line }) => line,
        Some(ActivityTarget::Search { pattern }) => pattern,
        Some(ActivityTarget::Host { host }) => host,
        Some(ActivityTarget::Text { text }) => text,
        Some(ActivityTarget::Unknown) | None => "",
    };
    cut(format!("{tool} {target}").trim())
}

impl Session {
    fn take(&mut self, e: &ActivityEvent, roots: &[String]) {
        self.last_ms = self.last_ms.max(e.at_ms);
        if let Some(cwd) = &e.cwd
            && e.kind == ActivityKind::Prompt
        {
            self.cwd = Some(cwd.clone());
        }
        match e.kind {
            ActivityKind::Prompt => self.main = Actor { at_ms: e.at_ms, ..Actor::default() },
            ActivityKind::SubagentStart => {
                if let Some(id) = e.subagent.as_ref().filter(|id| !self.stopped.contains(*id)) {
                    // A call of its own may have been told first.
                    let actor = self.subagents.entry(id.clone()).or_default();
                    (actor.kind, actor.cwd, actor.at_ms) = (e.subagent_type.clone(), e.cwd.clone(), actor.at_ms.max(e.at_ms));
                }
            }
            ActivityKind::SubagentStop => {
                if let Some(id) = &e.subagent {
                    self.subagents.remove(id);
                    self.stopped.insert(id.clone());
                }
            }
            ActivityKind::Tool => {
                if let (Some(id), Some(ActivityTarget::Text { text })) = (&e.delegated_to, &e.target) {
                    self.tasks.insert(id.clone(), cut(text));
                }
                let actor = match &e.subagent {
                    Some(id) if self.stopped.contains(id) => return,
                    // Its start may have been told before the agent was asked.
                    Some(id) => self.subagents.entry(id.clone()).or_insert_with(|| Actor { kind: e.subagent_type.clone(), ..Actor::default() }),
                    None => &mut self.main,
                };
                // Told late, after a newer one.
                if e.at_ms < actor.at_ms {
                    return;
                }
                // The folder of that very call (the agent's shell moves), else the one it started in.
                let cwd = e.cwd.as_deref().or(actor.cwd.as_deref()).or(self.cwd.as_deref());
                let inside = |path: &str| roots.iter().any(|r| contains(r, path));
                let at = match &e.target {
                    Some(ActivityTarget::File { path }) => absolute(path, cwd),
                    Some(ActivityTarget::Command { line }) => mentioned(line, roots, cwd).or_else(|| cwd.filter(|c| inside(c)).map(String::from)),
                    _ => None,
                };
                if let Some(at) = at {
                    actor.path = Some(at);
                }
                actor.action = words(e);
                actor.at_ms = e.at_ms;
            }
            ActivityKind::Unknown => {}
        }
    }

    /// Who is at work in this terminal: its agent, unless only its background work runs, and its
    /// subagents.
    fn at_work(&self, world: &World, card: &Card) -> Vec<Work> {
        if card.status() != Some(TermStatus::Running) {
            return Vec::new();
        }
        let work = |actor: &Actor, who: String| Some(Work { card: card.id.clone(), who, action: actor.action.clone(), path: actor.path.clone()?, at_ms: actor.at_ms });
        let main = (!card.in_background()).then(|| work(&self.main, visible_text(&world.told_apart(card)))).flatten();
        let subagents = self.subagents.iter().filter(|(_, a)| self.last_ms.saturating_sub(a.at_ms) < LOST_MS).filter_map(|(id, actor)| {
            let who = self.tasks.get(id).cloned().or_else(|| actor.kind.as_deref().map(cut)).unwrap_or_else(|| t().activity_legend_subagent.to_string());
            work(actor, who)
        });
        main.into_iter().chain(subagents).collect()
    }
}

impl RepoWork {
    pub fn handle(&mut self, ev: &Event, world: &World) {
        match ev {
            Event::Agent(AgentEvent::Activity { sessions }) => {
                for s in sessions {
                    let Some(project) = world.card_by_session(&s.session).and_then(|c| c.project.clone()) else { continue };
                    let keys = world.repos(&project);
                    let trees = keys.iter().filter_map(|k| world.repo_worktrees.get(k)).flatten().cloned();
                    let roots: Vec<String> = keys.iter().filter_map(|k| repo::path_of(k)).map(String::from).chain(trees).collect();
                    let session = self.sessions.entry(s.session.clone()).or_default();
                    session.command = world.card_by_session(&s.session).and_then(command_of);
                    for e in &s.events {
                        session.take(e, &roots);
                    }
                }
            }
            // Asked again, it sends the last events of every terminal. What it does not send again (the
            // task of a subagent started long ago) is kept.
            Event::ToAgent(AgentCmd::WatchActivity { on: true }) => {
                for s in self.sessions.values_mut() {
                    *s = Session { cwd: s.cwd.take(), tasks: std::mem::take(&mut s.tasks), command: s.command.take(), ..Session::default() };
                }
            }
            Event::AgentLost => self.sessions.clear(),
            _ => {}
        }
    }

    /// Every frame: who works in each repository, the last one heard of first.
    pub fn poll(&mut self, world: &mut World) {
        self.sessions.retain(|name, s| world.card_by_session(name).is_some_and(|c| s.command.is_none() || command_of(c) == s.command));
        let mut found: BTreeMap<RepoKey, Vec<Work>> = BTreeMap::new();
        for (name, session) in &self.sessions {
            let Some(card) = world.card_by_session(name) else { continue };
            let Some(project) = card.project.as_deref().filter(|p| world.found_repos.contains_key(*p)) else { continue };
            for work in session.at_work(world, card) {
                let key = world.repo_holding(project, &work.path);
                if repo::path_of(&key).is_some() {
                    found.entry(key).or_default().push(work);
                }
            }
        }
        for work in found.values_mut() {
            work.sort_by_key(|w| std::cmp::Reverse(w.at_ms));
        }
        if found != world.repo_work {
            world.repo_work = found;
        }
    }
}

/// The height the line takes: none in the other projects.
pub fn strip_height(world: &World) -> f32 {
    if world.open_group().is_some_and(|p| !world.repos(&p.id).is_empty()) { HEIGHT } else { 0.0 }
}

/// The line between the tiles and the drawer, in a project with several repositories: a cell for each
/// one where someone works.
pub fn strip_ui(ui: &mut Ui, world: &World, events: &mut Vec<Event>) {
    let Some(p) = world.open_group() else { return };
    let repos = world.repos(&p.id);
    if repos.is_empty() {
        return;
    }
    let frame = Frame::new().fill(theme::SURFACE).inner_margin(Margin::symmetric(SIDE as i8, 0));
    Panel::bottom("repo-work").resizable(false).exact_size(HEIGHT).frame(frame).show(ui, |ui| {
        let area = ui.max_rect();
        let busy: Vec<(&RepoKey, &Vec<Work>)> = repos.iter().filter_map(|k| Some((k, world.repo_work.get(k)?))).collect();
        if busy.is_empty() {
            let text = widgets::line(ui, t().no_repo_work, FontId::proportional(13.0), theme::TEXT_DIM, area.width() - 2.0 * PAD);
            widgets::text_at(ui, area.min.x + PAD, area.center().y, text);
            return;
        }
        let more_w = 48.0;
        let fits = |n: usize| n as f32 * MIN_CELL + if n < busy.len() { more_w } else { 0.0 } <= area.width();
        let n = (1..=busy.len()).rev().find(|&n| fits(n)).unwrap_or(1);
        let left = busy.len() - n;
        let width = (area.width() - if left > 0 { more_w } else { 0.0 }) / n as f32;
        for (i, (key, work)) in busy.iter().take(n).enumerate() {
            let rect = Rect::from_min_size(pos2(area.min.x + i as f32 * width, area.min.y), vec2(width, HEIGHT));
            cell_ui(ui, world, key, work, rect, events);
            if i > 0 {
                ui.painter().vline(rect.min.x, rect.y_range(), egui::Stroke::new(1.0, theme::LINE));
            }
        }
        if left > 0 {
            let rest: Vec<String> = busy[n..].iter().map(|(key, _)| world.repo_name(key)).collect();
            let rect = Rect::from_min_max(pos2(area.max.x - more_w, area.min.y), area.max);
            let resp = widgets::named(ui.interact(rect, Id::unique("repo-work-more"), egui::Sense::hover()), &rest.join(", "));
            widgets::text_at(ui, rect.min.x + PAD, rect.center().y, widgets::line(ui, &format!("+{left}"), FontId::proportional(13.0), theme::TEXT_DIM, more_w));
            resp.on_hover_text(rest.join("\n"));
        }
    });
}

/// A repository, who works in it (the last one heard of, and how many more), and what was done last.
fn cell_ui(ui: &mut Ui, world: &World, key: &str, work: &[Work], rect: Rect, events: &mut Vec<Event>) {
    let Some(first) = work.first() else { return };
    let name = world.repo_name(key);
    // In a worktree: its folder says which.
    let tree = world.repo_worktrees.get(key).into_iter().flatten().filter(|w| contains(w, &first.path)).max_by_key(|w| w.len());
    let tree = tree.map(|w| visible_text(repo::folder_name(w)));
    let more = if work.len() > 1 { format!("+{}", work.len() - 1) } else { String::new() };
    let said: Vec<String> = work.iter().map(|w| [w.who.as_str(), &w.action].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")).collect();
    let resp = ui.interact(rect, Id::unique(("repo-work", key)), egui::Sense::click());
    let resp = widgets::named(resp, &(t().repo_work_a11y)(&name, &said.join(", ")));
    widgets::row_background(ui, &resp, rect.shrink2(vec2(2.0, 3.0)), false);
    let (mut x, y, right) = (rect.min.x + PAD, rect.center().y, rect.max.x - PAD);
    widgets::status_mark(ui.painter(), pos2(x + MARK / 2.0, y), MARK, Some(TermStatus::Running));
    x += MARK + GAP;
    let (strong, plain, small) = (FontId::new(13.0, fonts::strong()), FontId::proportional(13.0), FontId::proportional(12.0));
    let parts = [
        (name, strong, theme::TEXT),
        (tree.unwrap_or_default(), small.clone(), theme::TEXT_DIM),
        (first.who.clone(), plain, theme::TEXT),
        (more, small.clone(), theme::TEXT_DIM),
        (first.action.clone(), small, theme::TEXT_DIM),
    ];
    for (text, font, color) in parts {
        if text.is_empty() || right - x < 16.0 {
            continue;
        }
        let galley = widgets::line(ui, &text, font, color, right - x);
        let w = galley.size().x;
        widgets::text_at(ui, x, y, galley);
        x += w + GAP;
    }
    let hint = std::iter::once(visible_text(world.folder_of(key).unwrap_or_default())).chain(said).chain([t().show_work_hint.to_string()]).collect::<Vec<_>>().join("\n");
    if resp.on_hover_text(hint).clicked() {
        events.push(Event::ShowWork { repo: key.to_string(), path: first.path.clone() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::world::Card;
    use protocol::{SessionActivity, SessionInfo};

    const ROOT: &str = "/s";

    fn event(at_ms: u64, kind: ActivityKind, subagent: Option<&str>) -> ActivityEvent {
        ActivityEvent {
            at_ms,
            kind,
            agent_session: None,
            subagent: subagent.map(String::from),
            subagent_type: subagent.map(|_| "general-purpose".into()),
            cwd: None,
            tool: None,
            tool_use_id: None,
            target: None,
            failed: None,
            delegated_to: None,
        }
    }

    fn tool(at_ms: u64, subagent: Option<&str>, name: &str, target: ActivityTarget) -> ActivityEvent {
        ActivityEvent { tool: Some(name.into()), target: Some(target), ..event(at_ms, ActivityKind::Tool, subagent) }
    }

    fn file(path: &str) -> ActivityTarget {
        ActivityTarget::File { path: path.into() }
    }

    fn command(line: &str) -> ActivityTarget {
        ActivityTarget::Command { line: line.into() }
    }

    /// A project on `/s`, which holds `/s/api` and `/s/web`, with a coding agent at work in it.
    fn world(background: bool) -> (World, String, [RepoKey; 2]) {
        let mut w = World::default();
        let id = w.new_project("shop".into());
        w.projects[0].cwd = Some(ROOT.into());
        w.space = Some(id.clone());
        w.found_repos.insert(id.clone(), vec!["/s/api".into(), "/s/web".into()]);
        let mut card = Card::new(Some(ROOT.into()));
        (card.project, card.name) = (Some(id.clone()), Some("claude".into()));
        let session = card.session();
        card.info = Some(SessionInfo { status: TermStatus::Running, background, ..info(&session) });
        w.add_card(card);
        (w, session, [repo::key(&id, "/s/api"), repo::key(&id, "/s/web")])
    }

    fn info(session: &str) -> SessionInfo {
        SessionInfo {
            session: session.into(),
            status: TermStatus::Running,
            command: Some("claude".into()),
            cwd: Some(ROOT.into()),
            last_exit: None,
            last_duration_secs: None,
            tail: vec![],
            agent_session_id: None,
            agent_transcript: None,
            last_prompt: None,
            agent_prompt_mark: None,
            agent_turn_mark: None,
            agent_prompt_head: None,
            agent_turn_head: None,
            waiting_for: None,
            background: false,
            message_to: None,
        }
    }

    fn told(slice: &mut RepoWork, w: &mut World, session: &str, events: Vec<ActivityEvent>) {
        slice.handle(&Event::Agent(AgentEvent::Activity { sessions: vec![SessionActivity { session: session.into(), events }] }), w);
        slice.poll(w);
    }

    fn seen(w: &World, key: &str) -> Vec<(String, String)> {
        w.repo_work.get(key).into_iter().flatten().map(|w| (w.who.clone(), w.action.clone())).collect()
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn one_agent_on_the_whole_folder_shows_in_each_repository_its_subagents_work_in() {
        let (mut w, session, [api, web]) = world(true);
        let mut slice = RepoWork::default();
        let delegate = |at, id: &str, task: &str| ActivityEvent { delegated_to: Some(id.into()), ..tool(at, None, "Agent", ActivityTarget::Text { text: task.into() }) };
        let mut events = vec![
            ActivityEvent { cwd: Some(ROOT.into()), ..event(1, ActivityKind::Prompt, None) },
            event(2, ActivityKind::SubagentStart, Some("a1")),
            delegate(3, "a1", "Archive route"),
            event(4, ActivityKind::SubagentStart, Some("a2")),
            tool(5, Some("a1"), "Edit", file("api/src/clients.rs")),
            tool(6, Some("a2"), "Write", file("/s/web/src/page.svelte")),
            tool(7, Some("a1"), "Bash", command("cargo test clients")),
        ];
        told(&mut slice, &mut w, &session, events.clone());
        assert_eq!(seen(&w, &api), pairs(&[("Archive route", "Bash cargo test clients")]), "a command counts where its agent worked last");
        assert_eq!(seen(&w, &web), pairs(&[("general-purpose", "Write page.svelte")]), "its task is not told: its type");
        // Asked again, it sends them again, with the end of one.
        events.push(event(8, ActivityKind::SubagentStop, Some("a1")));
        slice.handle(&Event::ToAgent(AgentCmd::WatchActivity { on: true }), &w);
        told(&mut slice, &mut w, &session, events);
        assert!(!w.repo_work.contains_key(&api) && w.repo_work.contains_key(&web));
        // The turn is over: nobody works.
        w.cards[0].info.as_mut().unwrap().status = TermStatus::WaitingInput;
        slice.poll(&mut w);
        assert!(w.repo_work.is_empty());
    }

    #[test]
    fn the_agent_itself_counts_while_it_works_and_not_in_the_background() {
        let (mut w, session, [api, web]) = world(false);
        let mut slice = RepoWork::default();
        let read = tool(2, None, "Read", file("api/Cargo.toml"));
        told(&mut slice, &mut w, &session, vec![ActivityEvent { cwd: Some(ROOT.into()), ..event(1, ActivityKind::Prompt, None) }, read]);
        assert_eq!(seen(&w, &api), pairs(&[("claude", "Read Cargo.toml")]));
        told(&mut slice, &mut w, &session, vec![tool(3, None, "Bash", command("cd web && bun test"))]);
        assert_eq!((seen(&w, &api).len(), seen(&w, &web)), (0, pairs(&[("claude", "Bash cd web && bun test")])));
        // A file outside the repositories: in none.
        told(&mut slice, &mut w, &session, vec![tool(4, None, "Write", file("plan.md"))]);
        assert!(w.repo_work.is_empty());
        told(&mut slice, &mut w, &session, vec![tool(5, None, "Read", file("web/a.ts"))]);
        w.cards[0].info.as_mut().unwrap().background = true;
        slice.poll(&mut w);
        assert!(w.repo_work.is_empty());
    }

    #[test]
    fn a_command_counts_for_the_one_repository_it_names() {
        let roots = ["/s/api", "/s/api-docs", "/s/web", "/s/web/.claude/worktrees/x"].map(String::from);
        let of = |line: &str| mentioned(line, &roots, Some("/s"));
        assert_eq!(of("cd /s/api && cargo test").as_deref(), Some("/s/api"));
        assert_eq!(of("git -C ./api-docs status").as_deref(), Some("/s/api-docs"));
        assert_eq!(of("cat \"web/a.ts\"").as_deref(), Some("/s/web/a.ts"));
        assert_eq!(of("cd web/.claude/worktrees/x && bun test").as_deref(), Some("/s/web/.claude/worktrees/x"), "its worktree");
        assert_eq!(of("diff api/x web/x"), None, "two of them");
        assert_eq!(of("cargo test apiary"), None);
        assert_eq!(mentioned("cargo test", &roots, Some("/s/api")), None, "nothing named");
        assert_eq!(mentioned("cat ../web/a.ts", &roots, Some("/s/api")).as_deref(), Some("/s/web/a.ts"));
    }

    #[test]
    fn a_call_is_where_its_own_folder_says() {
        let (mut w, session, [api, web]) = world(false);
        let mut slice = RepoWork::default();
        let from = |cwd: &str, e: ActivityEvent| ActivityEvent { cwd: Some(cwd.into()), ..e };
        // After a `cd`, paths come from there; a command alone too.
        told(&mut slice, &mut w, &session, vec![from(ROOT, event(1, ActivityKind::Prompt, None)), from("/s/api", tool(2, None, "Edit", file("src/a.rs")))]);
        assert_eq!(seen(&w, &api).len(), 1);
        told(&mut slice, &mut w, &session, vec![from("/s/web", tool(3, None, "Bash", command("bun test")))]);
        assert_eq!((seen(&w, &api).len(), seen(&w, &web).len()), (0, 1));
        // A subagent started in a folder of its own (an older agent tells no folder on its calls).
        told(&mut slice, &mut w, &session, vec![from("/s/api", event(4, ActivityKind::SubagentStart, Some("s"))), tool(5, Some("s"), "Edit", file("src/b.rs"))]);
        assert_eq!(seen(&w, &api), pairs(&[("general-purpose", "Edit b.rs")]));
        // Told late and out of order: nobody is lost, nobody comes back.
        told(&mut slice, &mut w, &session, vec![tool(2, None, "Read", file("api/old.rs"))]);
        assert_eq!((seen(&w, &api).len(), seen(&w, &web).len()), (1, 1));
        told(&mut slice, &mut w, &session, vec![event(7, ActivityKind::SubagentStop, Some("s"))]);
        told(&mut slice, &mut w, &session, vec![from("/s/api", tool(6, Some("s"), "Edit", file("src/b.rs")))]);
        assert!(seen(&w, &api).is_empty());
    }

    #[test]
    fn an_agent_that_left_its_terminal_works_nowhere() {
        let (mut w, session, [api, _]) = world(false);
        let mut slice = RepoWork::default();
        told(&mut slice, &mut w, &session, vec![tool(1, None, "Edit", file("/s/api/a.rs"))]);
        assert_eq!(seen(&w, &api).len(), 1);
        w.cards[0].info.as_mut().unwrap().command = Some("npm".into());
        slice.poll(&mut w);
        assert!(w.repo_work.is_empty(), "a server runs there now");
    }

    #[test]
    fn paths_are_read_from_the_agents_folder() {
        assert_eq!(absolute("api/../web/./a.ts", Some("/s")).as_deref(), Some("/s/web/a.ts"));
        assert_eq!(absolute("/x/a.ts", None).as_deref(), Some("/x/a.ts"));
        assert_eq!(absolute("a.ts", None), None);
        assert_eq!(absolute("\u{2026}/deep/a.ts", Some("/s")), None, "cut at the start");
    }
}
