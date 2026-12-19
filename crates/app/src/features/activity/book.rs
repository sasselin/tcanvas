//! The token counts the activity view shows, from what the agent reports of each session's coding
//! agent (`AgentEvent::Usage`) and of the day (`AgentEvent::UsageToday`), priced with the table of
//! the settings into a `stats::UsageBook`. Pure.
//!
//! - "Today" is the agent's: since local midnight, closed terminals included, each model request
//!   counted once even when two terminals follow one conversation. Its midnight (`since_ms`) is also
//!   the cut of the events the view takes (`intake`): the app has no time zone of its own.
//! - A session of the day without a terminal (closed, or a conversation never seen live, whose
//!   session is empty) goes to the project whose folder holds its `cwd`.
//! - The requests of the last minute are kept with their time on the graph's clock: a batch that
//!   just arrived ends now (the agent reads transcripts a little after they are written), so its
//!   grains run as it comes.

use std::collections::{BTreeMap, HashMap, VecDeque};

use protocol::usage::sum_tokens;
use protocol::{AgentEvent, DayUsage, ModelTokens, SessionUsage, UsageSource};

use super::graph::{AgentKind, MINUTE};
use super::stats::{AgentUsage, Request, Usage, UsageBook};
use crate::features::settings::PriceTable;
use crate::shell::world::{ProjectId, World};

/// A request read at most this long after it was made arrives live: its grain runs now.
const FRESH_SECS: f64 = 10.0;
/// Requests kept per session (the last minute's, at most).
const MAX_REQUESTS: usize = 600;

/// What the agent said of the sessions' token counts.
#[derive(Default)]
pub struct Feed {
    /// The last `Usage` of each tcanvas session, without its requests.
    sessions: HashMap<String, SessionUsage>,
    /// The day's totals and when the day started (Unix ms, 0: unknown).
    today: Option<(u64, Vec<DayUsage>)>,
    /// The requests of the last minute, by tcanvas session.
    requests: HashMap<String, VecDeque<Request>>,
    /// Goes up with every change.
    revision: u64,
}

impl Feed {
    /// Takes an event of the agent at `now` (the graph's clock) and `now_ms` (Unix time).
    pub fn take(&mut self, ev: &AgentEvent, now: f64, now_ms: u64) {
        match ev {
            AgentEvent::Usage(u) => {
                self.add_requests(u, now, now_ms);
                let u = SessionUsage { recent: Vec::new(), ..u.as_ref().clone() };
                self.sessions.insert(u.session.clone(), u);
            }
            AgentEvent::UsageToday { since_ms, sessions, .. } => self.today = Some((*since_ms, sessions.clone())),
            AgentEvent::Gone { session } => {
                self.sessions.remove(session);
                self.requests.remove(session);
            }
            // A new agent sends everything again.
            AgentEvent::Hello { .. } => {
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

    /// When today started (local midnight, the agent's clock), once the agent said.
    pub fn since_ms(&self) -> Option<u64> {
        self.today.as_ref().map(|(since, _)| *since).filter(|s| *s > 0)
    }

    fn add_requests(&mut self, u: &SessionUsage, now: f64, now_ms: u64) {
        if u.recent.is_empty() {
            return;
        }
        let age = |at_ms: u64| now_ms.saturating_sub(at_ms) as f64 / 1000.0;
        // The newest of the batch: when it is fresh, the batch moves so that it ends now.
        let newest = u.recent.iter().map(|r| age(r.at_ms)).fold(f64::INFINITY, f64::min);
        let shift = if newest < FRESH_SECS { newest } else { 0.0 };
        let list = self.requests.entry(u.session.clone()).or_default();
        for r in &u.recent {
            let at = now - (age(r.at_ms) - shift).max(0.0);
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
                let key = card.map_or_else(|| format!("day:{i}"), |c| c.id.clone());
                let entry = book.agents.entry(key).or_insert_with(|| AgentUsage { kind: Some(kind_of(d.source)), ..AgentUsage::default() });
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
    let by_card = world.cards.iter().filter_map(|c| Some((c.info.as_ref()?.cwd.as_deref().filter(|f| within(f))?.len(), c.project.clone()?)));
    let mut found: BTreeMap<usize, ProjectId> = BTreeMap::new();
    for (len, id) in by_project.chain(by_card) {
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
        feed.take(&AgentEvent::Usage(Box::new(u)), 0.0, NOW_MS);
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
        feed.take(&AgentEvent::Usage(Box::new(odd)), 0.0, NOW_MS);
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
        feed.take(&AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: NOW_MS - 3_600_000, sessions: days }, 0.0, NOW_MS);
        assert_eq!(feed.since_ms(), Some(NOW_MS - 3_600_000));
        let book = feed.book(&w, 0.0);
        let total = |project: &str| book.agents.values().filter(|u| u.project.as_deref() == Some(project)).map(|u| u.today.input).sum::<u64>();
        assert_eq!((total(a.project.as_deref().unwrap()), total(b.project.as_deref().unwrap())), (500, 1000));
        assert_eq!(book.agents.values().filter(|u| u.project.is_none()).map(|u| u.today.input).sum::<u64>(), 1600, "outside every project: in today only");
        assert!(book.agents.values().all(|u| u.kind == Some(AgentKind::Codex)));
        // An older agent names no midnight.
        feed.take(&AgentEvent::UsageToday { day: "2026-12-19".into(), since_ms: 0, sessions: vec![] }, 0.0, NOW_MS);
        assert_eq!(feed.since_ms(), None);
    }

    #[test]
    fn requests_land_on_the_graphs_clock_and_last_a_minute() {
        let (w, a, _) = world();
        let mut feed = Feed::default();
        // Read two seconds late: the batch ends now, its spacing kept.
        let mut u = session(&a.session(), "s1");
        u.recent = vec![request(NOW_MS - 3000, 10, None), request(NOW_MS - 2000, 20, Some("x"))];
        feed.take(&AgentEvent::Usage(Box::new(u.clone())), 100.0, NOW_MS);
        let book = feed.book(&w, 100.0);
        let r = &book.agents[&a.id].requests;
        assert_eq!(r.iter().map(|r| (r.at, r.tokens, r.subagent.clone())).collect::<Vec<_>>(), vec![(99.0, 10, None), (100.0, 20, Some("x".into()))]);
        assert_eq!(book.tokens_per_minute(100.0), Some(30));
        // Old ones (the agent's first read) keep their time; a minute later all are gone.
        u.recent = vec![request(NOW_MS - 50_000, 5, None)];
        feed.take(&AgentEvent::Usage(Box::new(u)), 100.0, NOW_MS);
        assert_eq!(feed.book(&w, 100.0).agents[&a.id].requests.first().map(|r| r.at), Some(50.0));
        assert!(feed.book(&w, 161.0).agents[&a.id].requests.is_empty());
        // The terminal is gone, then a new agent: nothing left.
        feed.take(&AgentEvent::Gone { session: a.session() }, 100.0, NOW_MS);
        assert!(feed.book(&w, 100.0).is_empty());
        assert!(feed.requests.is_empty());
    }

    #[test]
    fn requests_kept_are_bounded() {
        let (w, a, _) = world();
        let mut feed = Feed::default();
        let mut u = session(&a.session(), "s1");
        u.recent = (0..2 * MAX_REQUESTS as u64).map(|n| request(NOW_MS - 1000 + n / 4, 1, None)).collect();
        feed.take(&AgentEvent::Usage(Box::new(u)), 0.0, NOW_MS);
        assert_eq!(feed.book(&w, 0.0).agents[&a.id].requests.len(), MAX_REQUESTS);
    }

    #[test]
    fn a_folder_is_held_only_whole() {
        let (w, _, b) = world();
        assert_eq!(project_of_folder(&w, "/home/me/api/web"), b.project);
        assert_eq!(project_of_folder(&w, "/home/me/apiary"), None);
        assert_eq!(project_of_folder(&w, "/"), None);
    }
}
