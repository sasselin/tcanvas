//! Who works in which repository, for the projects whose folder holds several: one coding agent opened
//! on the whole folder works in each of them, often through subagents in the background, and its
//! terminal says neither. What its hooks report (`AgentEvent::Activity`) does: the file a tool call
//! touched is in a repository. A command names no folder: it counts for the repository it mentions,
//! else for the one its agent worked in last. A tool call is told once it is over.
//!
//! The line between the tiles and the drawer (`strip_ui`) shows it, always there in these projects:
//! the terminals would be resized each time an agent starts or stops. `World::repo_work` tells the
//! header and the rail. The `activity` slice asks the agent for it.

use std::collections::BTreeMap;

use egui::{FontId, Frame, Id, Margin, Panel, Rect, Ui, pos2, vec2};
use protocol::{ActivityEvent, ActivityKind, ActivityTarget, AgentEvent, TermStatus};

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
    last_ms: u64,
}

/// Every session's agents, by tmux session name.
#[derive(Default)]
pub struct RepoWork {
    sessions: BTreeMap<String, Session>,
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

/// The repository folder a command names (`cd shop-api && cargo test`), when it names only one:
/// by its path, or by its folder at the start of a word.
fn mentioned(line: &str, repos: &[&str]) -> Option<String> {
    let words: Vec<&str> = line.split(|c: char| c.is_whitespace() || "\"'=;&|()".contains(c)).map(|w| w.trim_start_matches("./")).collect();
    let starts = |word: &str, name: &str| word.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    let mut found = repos.iter().filter(|r| words.iter().any(|w| starts(w, r) || starts(w, repo::folder_name(r))));
    let one = found.next()?;
    found.next().is_none().then(|| one.to_string())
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
    fn take(&mut self, e: &ActivityEvent, repos: &[&str]) {
        self.last_ms = self.last_ms.max(e.at_ms);
        if let Some(cwd) = &e.cwd
            && e.subagent.is_none()
        {
            self.cwd = Some(cwd.clone());
        }
        match e.kind {
            ActivityKind::Prompt => self.main = Actor { at_ms: e.at_ms, ..Actor::default() },
            ActivityKind::SubagentStart => {
                if let Some(id) = &e.subagent {
                    self.subagents.insert(id.clone(), Actor { kind: e.subagent_type.clone(), at_ms: e.at_ms, ..Actor::default() });
                }
            }
            ActivityKind::SubagentStop => {
                if let Some(id) = &e.subagent {
                    self.subagents.remove(id);
                }
            }
            ActivityKind::Tool => {
                if let (Some(id), Some(ActivityTarget::Text { text })) = (&e.delegated_to, &e.target) {
                    self.tasks.insert(id.clone(), cut(text));
                }
                let actor = match &e.subagent {
                    // Its start may have been told before the agent was asked.
                    Some(id) => self.subagents.entry(id.clone()).or_insert_with(|| Actor { kind: e.subagent_type.clone(), ..Actor::default() }),
                    None => &mut self.main,
                };
                let at = match &e.target {
                    Some(ActivityTarget::File { path }) => absolute(path, self.cwd.as_deref()),
                    Some(ActivityTarget::Command { line }) => mentioned(line, repos),
                    _ => None,
                };
                // The worktree it works in stays when a command only names its repository.
                if let Some(at) = at
                    .filter(|at| actor.path.is_none() || !matches!(e.target, Some(ActivityTarget::Command { .. })) || !actor.path.as_ref().is_some_and(|p| crate::features::worktrees::contains(at, p)))
                {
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
                    let repos: Vec<&str> = keys.iter().filter_map(|k| repo::path_of(k)).collect();
                    let session = self.sessions.entry(s.session.clone()).or_default();
                    // Sent again from an earlier event on (the agent was asked again): start over.
                    if s.events.first().is_some_and(|e| e.at_ms < session.last_ms) {
                        *session = Session { cwd: session.cwd.take(), tasks: std::mem::take(&mut session.tasks), ..Session::default() };
                    }
                    for e in &s.events {
                        session.take(e, &repos);
                    }
                }
            }
            // Asked again, it sends the last events of every terminal.
            Event::AgentLost => self.sessions.clear(),
            _ => {}
        }
    }

    /// Every frame: who works in each repository, the last one heard of first.
    pub fn poll(&mut self, world: &mut World) {
        self.sessions.retain(|session, _| world.card_by_session(session).is_some());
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
    let tree = world.repo_worktrees.get(key).into_iter().flatten().filter(|w| crate::features::worktrees::contains(w, &first.path)).max_by_key(|w| w.len());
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
    let hint = std::iter::once(world.folder_of(key).unwrap_or_default().to_string()).chain(said).chain([t().show_work_hint.to_string()]).collect::<Vec<_>>().join("\n");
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
        // Sent again (the agent was asked again), with the end of one.
        events.push(event(8, ActivityKind::SubagentStop, Some("a1")));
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
        let repos = ["/s/api", "/s/api-docs", "/s/web"];
        let of = |line: &str| mentioned(line, &repos);
        assert_eq!(of("cd /s/api && cargo test").as_deref(), Some("/s/api"));
        assert_eq!(of("git -C ./api-docs status").as_deref(), Some("/s/api-docs"));
        assert_eq!(of("cat \"web/a b.ts\"").as_deref(), Some("/s/web"));
        assert_eq!(of("diff api/x web/x"), None, "two of them");
        assert_eq!(of("cargo test apiary"), None);
    }

    #[test]
    fn paths_are_read_from_the_agents_folder() {
        assert_eq!(absolute("api/../web/./a.ts", Some("/s")).as_deref(), Some("/s/web/a.ts"));
        assert_eq!(absolute("/x/a.ts", None).as_deref(), Some("/x/a.ts"));
        assert_eq!(absolute("a.ts", None), None);
        assert_eq!(absolute("\u{2026}/deep/a.ts", Some("/s")), None, "cut at the start");
    }
}
