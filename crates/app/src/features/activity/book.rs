//! The token counts the activity view shows, from what the agent reports of each session's coding
//! agent (`AgentEvent::Usage`) and of the day (`AgentEvent::UsageToday`), priced with the table of
//! the settings into a `stats::UsageBook`. Pure.
//!
//! - "Today" is the agent's: since local midnight, closed terminals included, each model request
//!   counted once even when two terminals follow one conversation. Its midnight (`since_ms`) is also
//!   the cut of the events the view takes (`intake`): the app has no time zone of its own.
//! - A session of the day without a terminal (closed, or a conversation never seen live, whose
//!   session is empty) goes to the project whose folder holds its `cwd`.
//! - The requests of the last minute are kept with their time on the graph's clock: a batch (the
//!   requests read since the agent's last report) ends now, its spacing kept. Never by the app's own
//!   clock against the agent's: the clocks of WSL and Windows may be far apart.

use std::collections::{BTreeMap, HashMap, VecDeque};

use protocol::usage::sum_tokens;
use protocol::{AgentEvent, DayUsage, ModelTokens, SessionUsage, UsageSource};

use super::graph::{AgentKind, MINUTE};
use super::stats::{Request, Usage, UsageBook};
use crate::features::settings::PriceTable;
use crate::shell::world::{ProjectId, World};

/// A midnight is believed only this close to the app's clock (a wrong one would empty the graph);
/// one told by an earlier agent holds that long, until the new agent tells its own.
const DAY_SLACK_MS: u64 = 26 * 3600 * 1000;
/// Requests kept per session (the last minute's, at most).
const MAX_REQUESTS: usize = 600;

/// What the agent said of the sessions' token counts.
#[derive(Default)]
pub struct Feed {
    /// The last `Usage` of each tcanvas session, without its requests.
    sessions: HashMap<String, SessionUsage>,
    /// The day's totals and when the day started (Unix ms, 0: unknown).
    today: Option<(u64, Vec<DayUsage>)>,
    /// The last midnight told, kept across a new agent until it tells its own.
    since: u64,
    /// The requests of the last minute, by tcanvas session.
    requests: HashMap<String, VecDeque<Request>>,
    /// Goes up with every change.
    revision: u64,
}

impl Feed {
    /// Takes an event of the agent at `now` (the graph's clock) and `now_ms` (Unix time).
    pub fn take(&mut self, ev: &AgentEvent, now: f64) {
        match ev {
            AgentEvent::Usage(u) => {
                self.add_requests(u, now);
                let u = SessionUsage { recent: Vec::new(), ..u.as_ref().clone() };
                self.sessions.insert(u.session.clone(), u);
            }
            AgentEvent::UsageToday { since_ms, sessions, .. } => {
                self.today = Some((*since_ms, sessions.clone()));
                self.since = *since_ms;
            }
            AgentEvent::Gone { session } => {
                self.sessions.remove(session);
                self.requests.remove(session);
            }
            // A new agent sends everything again (its midnight is kept until it tells its own; one
            // without token counts tells none).
            AgentEvent::Hello { usage, .. } => {
                if !usage {
                    self.since = 0;
                }
                self.sessions.clear();
                self.requests.clear();
                self.today = None;
            }
            _ => return,
        }
        self.revision += 1;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// When today started (local midnight, the agent's clock), as the agent last said, if that is
    /// within a day or so of `now_ms`.
    pub fn since_ms(&self, now_ms: u64) -> Option<u64> {
        let s = self.since;
        (s > 0 && s <= now_ms.saturating_add(DAY_SLACK_MS) && now_ms.saturating_sub(s) <= DAY_SLACK_MS).then_some(s)
    }

    fn add_requests(&mut self, u: &SessionUsage, now: f64) {
        if u.recent.is_empty() {
            return;
        }
        // Seconds before the newest of the batch, which ends now.
        let newest = u.recent.iter().map(|r| r.at_ms).max().unwrap_or(0);
        let before = |at_ms: u64| newest.saturating_sub(at_ms) as f64 / 1000.0;
        let list = self.requests.entry(u.session.clone()).or_default();
        for r in &u.recent {
            let at = now - before(r.at_ms);
            if now - at < MINUTE {
                list.push_back(Request { at, tokens: r.tokens.total(), subagent: r.subagent.clone() });
            }
        }
        // Oldest first, then only the last minute's, at most `MAX_REQUESTS`.
        list.make_contiguous().sort_by(|a, b| a.at.total_cmp(&b.at));
        while list.front().is_some_and(|r| now - r.at >= MINUTE) || list.len() > MAX_REQUESTS {
            list.pop_front();
        }
    }

    /// The book of every agent: the live terminals' by card, the day's other sessions apart.
    pub fn book(&self, world: &World, now: f64) -> UsageBook {
        let prices = &world.settings.prices;
        let mut book = UsageBook::default();
        for (session, u) in &self.sessions {
            let Some(card) = world.card_by_session(session) else { continue };
            let entry = book.agents.entry(card.id.clone()).or_default();
            entry.project = card.project.clone();
            entry.kind = Some(kind_of(u.source));
            // Untrusted text: cut and its invisible characters written out, as the journals'.
            entry.model = u.model.as_deref().map(|m| super::graph::shown(&crate::features::usage::model_label(m), 40));
            if let Some(task) = &u.task {
                // The agent's own part: its subagents are listed apart.
                let subagents: Vec<ModelTokens> = u.subagents.iter().flat_map(|s| s.task.iter().cloned()).collect();
                entry.task = usage_of(&minus(task, &subagents), prices);
            }
            entry.subagents = u.subagents.iter().filter(|s| !sum_tokens(&s.task).is_zero()).map(|s| (s.id.clone(), usage_of(&s.task, prices))).collect();
            entry.requests = self.requests.get(session).map(|l| l.iter().filter(|r| now - r.at < MINUTE).cloned().collect()).unwrap_or_default();
        }
        if let Some((_, days)) = &self.today {
            for (i, d) in days.iter().enumerate() {
                let today = usage_of(&d.tokens, prices);
                let card = (!d.session.is_empty()).then(|| world.card_by_session(&d.session)).flatten();
                // A terminal's other coding agent of the day (Codex after Claude Code) stays apart,
                // with its own kind.
                let live = self.sessions.get(&d.session).is_none_or(|u| u.source == d.source);
                let key = match card {
                    Some(c) if live => c.id.clone(),
                    _ => format!("day:{i}"),
                };
                let entry = book.agents.entry(key).or_default();
                entry.kind.get_or_insert(kind_of(d.source));
                entry.today = entry.today.plus(today);
                if entry.project.is_none() {
                    entry.project = match card {
                        Some(c) => c.project.clone(),
                        None => d.cwd.as_deref().and_then(|cwd| project_of_folder(world, cwd)),
                    };
                }
            }
        }
        book
    }
}

fn kind_of(source: UsageSource) -> AgentKind {
    match source {
        UsageSource::ClaudeCode => AgentKind::ClaudeCode,
        UsageSource::Codex => AgentKind::Codex,
    }
}

/// Tokens of some models and their cost (`None` when a model has no price).
pub fn usage_of(models: &[ModelTokens], prices: &PriceTable) -> Usage {
    let t = sum_tokens(models);
    let cost = prices.cost(models);
    Usage { input: t.input, output: t.output, cache_read: t.cache_read, cache_write: t.cache_write, cost: cost.priced.then_some(cost.dollars) }
}

/// `all` without `part`, model by model (never below zero).
fn minus(all: &[ModelTokens], part: &[ModelTokens]) -> Vec<ModelTokens> {
    all.iter()
        .map(|m| {
            let mut t = m.tokens;
            for p in part.iter().filter(|p| p.model == m.model) {
                t.input = t.input.saturating_sub(p.tokens.input);
                t.output = t.output.saturating_sub(p.tokens.output);
                t.cache_read = t.cache_read.saturating_sub(p.tokens.cache_read);
                t.cache_write = t.cache_write.saturating_sub(p.tokens.cache_write);
            }
            ModelTokens { model: m.model.clone(), tokens: t }
        })
        .collect()
}

/// The project whose folder holds `cwd` (the deepest one), or else whose terminal works in it.
fn project_of_folder(world: &World, cwd: &str) -> Option<ProjectId> {
    let within = |folder: &str| {
        let folder = folder.trim_end_matches('/');
        !folder.is_empty() && (cwd == folder || cwd.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/')))
    };
    let by_project = world.projects.iter().filter_map(|p| p.cwd.as_deref().filter(|f| within(f)).map(|f| (f.len(), p.id.clone())));
    let by_repo = world.projects.iter().flat_map(|p| world.all_repos(p).into_iter().filter(|f| within(f)).map(|f| (f.len(), p.id.clone())));
    let by_card = world.cards.iter().filter_map(|c| Some((c.info.as_ref()?.cwd.as_deref().filter(|f| within(f))?.len(), c.project.clone()?)));
    let mut found: BTreeMap<usize, ProjectId> = BTreeMap::new();
    for (len, id) in by_project.chain(by_repo).chain(by_card) {
        found.entry(len).or_insert(id);
    }
    found.into_iter().next_back().map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::settings::PriceRow;
    use crate::shell::world::Card;
    use protocol::{ModelRequest, SubagentUsage, Tokens};

    const NOW_MS: u64 = 1_797_600_000_000;

    fn tokens(input: u64) -> Tokens {
        Tokens { input, ..Tokens::default() }
    }

    fn models(input: u64) -> Vec<ModelTokens> {
        vec![ModelTokens { model: "opus".into(), tokens: tokens(input) }]
    }

    fn session(session: &str, agent_session: &str) -> SessionUsage {
        SessionUsage {
            session: session.into(),
            source: UsageSource::ClaudeCode,
            agent_session: agent_session.into(),
            model: Some("claude-opus-5-5".into()),
            conversation: models(1000),
            task: None,
            task_since_ms: None,
            subagents: vec![],
            recent: vec![],
        }
    }

    fn request(at_ms: u64, input: u64, subagent: Option<&str>) -> ModelRequest {
        ModelRequest { at_ms, model: "opus".into(), subagent: subagent.map(String::from), tokens: tokens(input) }
    }

    /// Two projects with a folder, a card in each; a dollar per million input tokens.
    fn world() -> (World, Card, Card) {
        let mut w = World::default();
        let api = w.new_project("api".into());
        let web = w.new_project("web".into());
        for (id, folder) in [(&api, "/home/me/api"), (&web, "/home/me/api/web/")] {
            w.projects.iter_mut().find(|p| &p.id == id).unwrap().cwd = Some(folder.into());
        }
        let (a, b) = (Card { project: Some(api), ..Card::new(None) }, Card { project: Some(web), ..Card::new(None) });
        w.add_card(a.clone());
        w.add_card(b.clone());
        w.settings.prices = PriceTable(vec![PriceRow::new("opus", 1.0, 0.0, 0.0, 0.0)]);
        (w, a, b)
    }

    #[test]
    fn a_task_is_split_between_the_agent_and_its_subagents() {
        let (w, a, _) = world();
        let mut feed = Feed::default();
        let mut u = session(&a.session(), "s1");
        u.task = Some(models(1_000_000));
        u.subagents = vec![SubagentUsage { id: "x".into(), task: models(300_000), ..Default::default() }, SubagentUsage { id: "old".into(), total: models(5), task: vec![], ..Default::default() }];
        feed.take(&AgentEvent::Usage(Box::new(u)), 0.0);
        let book = feed.book(&w, 0.0);
        let agent = &book.agents[&a.id];
        assert_eq!((agent.task.input, agent.task.cost), (700_000, Some(0.7)), "without its subagents");
        assert_eq!(agent.subagents.keys().collect::<Vec<_>>(), ["x"], "a subagent of an earlier task is left out");
        assert_eq!(agent.model.as_deref(), Some("Opus 5.5"));
        let task = super::super::stats::task(&book, &a.id).unwrap();
        assert_eq!(task.total.input, 1_000_000, "the task as a whole");
        // No price for the model: no cost, the tokens still count.
        let mut w = w;
        w.settings.prices = PriceTable(vec![]);
        assert_eq!(feed.book(&w, 0.0).agents[&a.id].task.cost, None);
        // A model named by the agent is untrusted text: cut, its invisible characters written out.
        let odd = SessionUsage { model: Some(format!("gpt\u{202e}{}", "x".repeat(200))), ..session(&a.session(), "s1") };
        feed.take(&AgentEvent::Usage(Box::new(odd)), 0.0);
        let model = feed.book(&w, 0.0).agents[&a.id].model.clone().unwrap();
        assert!(model.chars().count() <= 41 && !model.contains('\u{202e}'), "{model}");
    }

    #[test]
    fn today_counts_closed_terminals_by_their_folder() {
        let (w, a, b) = world();
        let mut feed = Feed::default();
        let day = |session: &str, cwd: Option<&str>, input| DayUsage { session: session.into(), source: UsageSource::Codex, cwd: cwd.map(String::from), tokens: models(input) };
        let days = vec![
            day(&a.session(), None, 100),
            day(&b.session(), None, 200),
            // Closed, and never seen live: by its folder, the deepest project that holds it.
            day("tc_gone", Some("/home/me/api/src"), 400),
            day("", Some("/home/me/api/web/app"), 800),
            day("", Some("/home/me/apiary"), 1600),
        ];
        feed.take(&AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: NOW_MS - 3_600_000, sessions: days }, 0.0);
        assert_eq!(feed.since_ms(NOW_MS), Some(NOW_MS - 3_600_000));
        let book = feed.book(&w, 0.0);
        let total = |project: &str| book.agents.values().filter(|u| u.project.as_deref() == Some(project)).map(|u| u.today.input).sum::<u64>();
        assert_eq!((total(a.project.as_deref().unwrap()), total(b.project.as_deref().unwrap())), (500, 1000));
        assert_eq!(book.agents.values().filter(|u| u.project.is_none()).map(|u| u.today.input).sum::<u64>(), 1600, "outside every project: in today only");
        assert!(book.agents.values().all(|u| u.kind == Some(AgentKind::Codex)));
        // An older agent names no midnight.
        feed.take(&AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: 0, sessions: vec![] }, 0.0);
        assert_eq!(feed.since_ms(NOW_MS), None);
    }

    #[test]
    fn a_midnight_holds_across_a_new_agent_and_only_if_it_is_plausible() {
        let mut feed = Feed::default();
        let midnight = NOW_MS - 3_600_000;
        let today = |since_ms| AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms, sessions: vec![] };
        feed.take(&today(midnight), 0.0);
        // A new agent: the midnight holds until it tells its own (its activity may come first).
        let hello = |usage| AgentEvent::Hello {
            version: "1".into(),
            add_repo: true,
            hooks: protocol::Hooks::Installed,
            send_text: true,
            tasks: true,
            task_hooks: None,
            task_links: true,
            shell: None,
            worktree_refresh: true,
            review: true,
            merge: true,
            activity: true,
            hooks_outdated: false,
            usage,
        };
        feed.take(&hello(true), 0.0);
        assert_eq!(feed.since_ms(NOW_MS), Some(midnight));
        assert_eq!(feed.since_ms(midnight + 27 * 3_600_000), None, "a day later it no longer holds");
        feed.take(&hello(false), 0.0);
        assert_eq!(feed.since_ms(NOW_MS), None, "an agent without token counts tells no midnight");
        // A midnight far from the app's clock (a wrong unit, a clock that jumped) is not believed: it
        // would empty the graph.
        feed.take(&today(NOW_MS * 1000), 0.0);
        assert_eq!(feed.since_ms(NOW_MS), None);
        feed.take(&today(NOW_MS - 3 * 86_400_000), 0.0);
        assert_eq!(feed.since_ms(NOW_MS), None);
    }

    #[test]
    fn a_terminals_two_agents_of_the_day_keep_their_kinds_and_two_terminals_one_conversation_count_once() {
        let (w, a, b) = world();
        let mut feed = Feed::default();
        // `a` ran Codex this morning, Claude Code now.
        feed.take(&AgentEvent::Usage(Box::new(session(&a.session(), "s1"))), 0.0);
        let day = |session: &str, source, input| DayUsage { session: session.into(), source, cwd: None, tokens: models(input) };
        // `b` resumed `a`'s conversation: the agent counts its requests once, in one session.
        feed.take(&AgentEvent::Usage(Box::new(session(&b.session(), "s1"))), 0.0);
        let sessions = vec![day(&a.session(), UsageSource::ClaudeCode, 100), day(&a.session(), UsageSource::Codex, 10)];
        feed.take(&AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: NOW_MS, sessions }, 0.0);
        let book = feed.book(&w, 0.0);
        let mut kinds: Vec<(Option<AgentKind>, u64)> = book.agents.values().filter(|u| u.today.input > 0).map(|u| (u.kind, u.today.input)).collect();
        kinds.sort_by_key(|k| k.1);
        assert_eq!(kinds, vec![(Some(AgentKind::Codex), 10), (Some(AgentKind::ClaudeCode), 100)]);
        assert_eq!(book.agents.values().map(|u| u.today.input).sum::<u64>(), 110, "once");
        assert!(book.agents.values().filter(|u| u.today.input > 0).all(|u| u.project == a.project));
    }

    #[test]
    fn requests_land_on_the_graphs_clock_and_last_a_minute() {
        let (w, a, _) = world();
        let mut feed = Feed::default();
        // A batch ends now, its spacing kept, whatever the agent's clock says (WSL's may be far behind
        // or ahead of the app's).
        let mut u = session(&a.session(), "s1");
        u.recent = vec![request(NOW_MS - 91_000, 10, None), request(NOW_MS - 90_000, 20, Some("x"))];
        feed.take(&AgentEvent::Usage(Box::new(u.clone())), 100.0);
        let book = feed.book(&w, 100.0);
        let r = &book.agents[&a.id].requests;
        assert_eq!(r.iter().map(|r| (r.at, r.tokens, r.subagent.clone())).collect::<Vec<_>>(), vec![(99.0, 10, None), (100.0, 20, Some("x".into()))]);
        assert_eq!(book.tokens_per_minute(100.0), Some(30));
        // Older ones of a batch keep their distance to its newest; a minute later all are gone.
        u.recent = vec![request(NOW_MS - 50_000, 5, None), request(NOW_MS, 5, None)];
        feed.take(&AgentEvent::Usage(Box::new(u)), 100.0);
        assert_eq!(feed.book(&w, 100.0).agents[&a.id].requests.first().map(|r| r.at), Some(50.0));
        assert!(feed.book(&w, 161.0).agents[&a.id].requests.is_empty());
        // The terminal is gone, then a new agent: nothing left.
        feed.take(&AgentEvent::Gone { session: a.session() }, 100.0);
        assert!(feed.book(&w, 100.0).is_empty());
        assert!(feed.requests.is_empty());
    }

    #[test]
    fn requests_kept_are_bounded() {
        let (w, a, _) = world();
        let mut feed = Feed::default();
        let mut u = session(&a.session(), "s1");
        u.recent = (0..2 * MAX_REQUESTS as u64).map(|n| request(NOW_MS - 1000 + n / 4, 1, None)).collect();
        feed.take(&AgentEvent::Usage(Box::new(u)), 0.0);
        assert_eq!(feed.book(&w, 0.0).agents[&a.id].requests.len(), MAX_REQUESTS);
    }

    #[test]
    fn midnight_starts_a_new_day_and_a_new_agent_forgets_the_last() {
        let (w, a, _) = world();
        let api = a.project.clone().unwrap();
        let mut feed = Feed::default();
        let midnight = NOW_MS - 60_000;
        let day = |input| vec![DayUsage { session: a.session(), source: UsageSource::ClaudeCode, cwd: None, tokens: models(input) }];
        feed.take(&AgentEvent::UsageToday { day: "2026-12-18".into(), since_ms: midnight - 86_400_000, sessions: day(5_000_000) }, 0.0);
        feed.take(&AgentEvent::Usage(Box::new(session(&a.session(), "s1"))), 0.0);
        assert_eq!(feed.book(&w, 0.0).project_today(&api).input, 5_000_000);
        // Midnight: the agent tells the new day, empty so far; yesterday's events are cut from then.
        let before = feed.revision();
        feed.take(&AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: midnight, sessions: vec![] }, 120.0);
        assert!(feed.revision() > before, "the view books again");
        assert_eq!(feed.since_ms(NOW_MS), Some(midnight));
        assert_eq!(super::super::intake::cut_ms(feed.since_ms(NOW_MS), NOW_MS), midnight);
        let book = feed.book(&w, 120.0);
        assert_eq!(book.project_today(&api).tokens(), 0, "yesterday is gone");
        assert_eq!(book.agents[&a.id].model.as_deref(), Some("Opus 5.5"), "the live terminal stays");
        // A new agent that counts nothing (an older one): no counts, no midnight.
        let hello = protocol::decode::<AgentEvent>(r#"{"type":"Hello","version":"0.2","hooks":"Installed","send_text":true}"#).unwrap();
        feed.take(&hello, 130.0);
        assert_eq!(feed.since_ms(NOW_MS), None);
        assert!(feed.book(&w, 130.0).is_empty());
        assert_eq!(super::super::intake::cut_ms(feed.since_ms(NOW_MS), NOW_MS), NOW_MS - super::super::intake::OLDEST_MS, "the last twelve hours again");
    }

    #[test]
    fn two_terminals_on_one_conversation_count_its_day_once() {
        let (mut w, a, _) = world();
        let twin = Card { project: a.project.clone(), ..Card::new(None) };
        w.add_card(twin.clone());
        let mut feed = Feed::default();
        // Both resumed the same conversation; the agent names one session for its day.
        for card in [&a, &twin] {
            let mut u = session(&card.session(), "same");
            u.task = Some(models(100));
            feed.take(&AgentEvent::Usage(Box::new(u)), 0.0);
        }
        let days = vec![DayUsage { session: a.session(), source: UsageSource::ClaudeCode, cwd: None, tokens: models(1_000_000) }];
        feed.take(&AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: NOW_MS - 3_600_000, sessions: days }, 0.0);
        let book = feed.book(&w, 0.0);
        assert_eq!(book.project_today(a.project.as_deref().unwrap()).input, 1_000_000);
        assert_eq!((book.agents[&a.id].task.input, book.agents[&twin.id].task.input), (100, 100), "each shows its task");
        assert_eq!(book.agents[&twin.id].today.input, 0);
    }

    #[test]
    fn a_folder_is_held_only_whole() {
        let (w, _, b) = world();
        assert_eq!(project_of_folder(&w, "/home/me/api/web"), b.project);
        assert_eq!(project_of_folder(&w, "/home/me/apiary"), None);
        assert_eq!(project_of_folder(&w, "/"), None);
    }
}
