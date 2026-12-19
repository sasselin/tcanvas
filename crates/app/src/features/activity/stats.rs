//! The figures of the activity view: its status bar, the column on its right and the selected
//! agent. Pure. Agents, subagents, waits and tool calls come from the graph and the `World`; tokens
//! and cost come from the token counts of each session (`UsageBook`, made by `book`), filled once
//! they are counted: until then they are `None`, and the view shows no row for them.

use std::collections::{BTreeMap, BTreeSet};

use super::graph::{AgentKind, AgentSeen, Graph, HubSeen};
use crate::shell::world::{CardId, ProjectId};

/// Tokens of a session, a task or a subagent, and their API-equivalent cost (`None`: no price
/// known for its model).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: Option<f64>,
}

impl Usage {
    pub fn tokens(&self) -> u64 {
        self.input.saturating_add(self.output).saturating_add(self.cache_read).saturating_add(self.cache_write)
    }

    /// Both together; a cost only if both have one (or the other has no tokens). Counts stop at their
    /// largest; a cost that is not a finite amount of zero or more is no cost.
    pub fn plus(self, other: Usage) -> Usage {
        let valid = |c: Option<f64>| c.filter(|c| c.is_finite() && *c >= 0.0);
        let cost = match (valid(self.cost), valid(other.cost)) {
            (Some(a), Some(b)) => Some(a + b),
            (Some(a), None) if other.tokens() == 0 => Some(a),
            (None, Some(b)) if self.tokens() == 0 => Some(b),
            _ => None,
        };
        Usage {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_write: self.cache_write.saturating_add(other.cache_write),
            cost: cost.filter(|c| c.is_finite()),
        }
    }
}

/// A model request of the last minute.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// When, on the graph's clock.
    pub at: f64,
    pub tokens: u64,
    /// The subagent that made it (`None`: the agent itself).
    pub subagent: Option<String>,
}

/// What the token counts say of one card's agent (or of a session of the day without a terminal).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentUsage {
    /// Its project (`None`: a closed session found in none).
    pub project: Option<ProjectId>,
    /// Which coding agent counted it, when known.
    pub kind: Option<AgentKind>,
    /// Its model, short (`Opus 5.5`).
    pub model: Option<String>,
    /// Since local midnight, its subagents included.
    pub today: Usage,
    /// Since its current prompt, without its subagents.
    pub task: Usage,
    /// This task's subagents, by id.
    pub subagents: BTreeMap<String, Usage>,
    /// Its model requests (its subagents' included) over the last minute, oldest first.
    pub requests: Vec<Request>,
}

impl AgentUsage {
    /// Tokens of the requests in the minute before `now` (of `subagent` alone when given).
    pub fn tokens_per_minute(&self, now: f64, subagent: Option<&str>) -> u64 {
        self.requests.iter().filter(|r| now - r.at < super::graph::MINUTE && now >= r.at && (subagent.is_none() || r.subagent.as_deref() == subagent)).fold(0u64, |sum, r| sum.saturating_add(r.tokens))
    }
}

/// The token counts of every card's agent (by card), and of the day's sessions without a terminal
/// (by another key): empty until they are counted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageBook {
    pub agents: BTreeMap<CardId, AgentUsage>,
}

impl UsageBook {
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// Tokens of the model requests over the last minute; `None` without counts.
    pub fn tokens_per_minute(&self, now: f64) -> Option<u64> {
        (!self.is_empty()).then(|| self.agents.values().fold(0u64, |sum, a| sum.saturating_add(a.tokens_per_minute(now, None))))
    }

    /// Tokens of each of the `bins` slices of the last minute before `now`, oldest first: the line
    /// of the column.
    pub fn per_minute_line(&self, now: f64, bins: usize) -> Vec<u64> {
        let mut line = vec![0u64; bins];
        if bins == 0 {
            return line;
        }
        let width = super::graph::MINUTE / bins as f64;
        for r in self.agents.values().flat_map(|a| &a.requests) {
            let age = now - r.at;
            if (0.0..super::graph::MINUTE).contains(&age) {
                let i = bins - 1 - ((age / width) as usize).min(bins - 1);
                line[i] = line[i].saturating_add(r.tokens);
            }
        }
        line
    }

    /// Today in `project`.
    pub fn project_today(&self, project: &str) -> Usage {
        self.agents.values().filter(|u| u.project.as_deref() == Some(project)).fold(Usage::default(), |sum, u| sum.plus(u.today))
    }
}

/// The status bar's figures.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Figures {
    /// Agents at work (in the background included).
    pub running: usize,
    pub subagents: usize,
    pub waiting: usize,
    pub tool_calls_per_minute: usize,
    pub tokens_per_minute: Option<u64>,
}

pub fn figures(agents: &[AgentSeen], graph: &Graph, book: &UsageBook, now: f64) -> Figures {
    Figures {
        running: agents.iter().filter(|a| a.state.running()).count(),
        subagents: graph.running_subagents(),
        waiting: agents.iter().filter(|a| a.state.waiting()).count(),
        tool_calls_per_minute: graph.tool_calls_per_minute(now),
        tokens_per_minute: book.tokens_per_minute(now),
    }
}

/// Today, over every agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Today {
    pub usage: Usage,
    /// By agent kind, largest first.
    pub by_kind: Vec<(AgentKind, Usage)>,
    pub tokens_per_minute: u64,
}

/// Today's tokens and cost, `None` until they are counted.
pub fn today(agents: &[AgentSeen], book: &UsageBook, now: f64) -> Option<Today> {
    if book.is_empty() {
        return None;
    }
    let mut by_kind: BTreeMap<AgentKind, Usage> = BTreeMap::new();
    let mut usage = Usage::default();
    for (card, u) in &book.agents {
        usage = usage.plus(u.today);
        // Of the kind that counted it (a terminal's second agent of the day too); else as the graph
        // sees it (a closed terminal's still counts today).
        let kind = u.kind.or_else(|| agents.iter().find(|a| &a.card == card).map(|a| a.kind)).unwrap_or(AgentKind::Other);
        let entry = by_kind.entry(kind).or_default();
        *entry = entry.plus(u.today);
    }
    let mut by_kind: Vec<_> = by_kind.into_iter().filter(|(_, u)| u.tokens() > 0).collect();
    by_kind.sort_by(|a, b| b.1.tokens().cmp(&a.1.tokens()).then(a.0.cmp(&b.0)));
    Some(Today { usage, by_kind, tokens_per_minute: book.tokens_per_minute(now).unwrap_or(0) })
}

/// A project's row in the column.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectFigures {
    pub project: ProjectId,
    pub name: String,
    pub agents: usize,
    pub running: usize,
    pub waiting: usize,
    pub tool_calls_per_minute: usize,
    /// Today, once counted.
    pub usage: Option<Usage>,
}

/// Every project with an agent, or counted today: the busiest first (most tokens today once they
/// are counted, else most tool calls in the last minute), then by name.
pub fn by_project(hubs: &[HubSeen], agents: &[AgentSeen], per_card_calls: impl Fn(&str) -> usize, book: &UsageBook) -> Vec<ProjectFigures> {
    let mut rows: Vec<ProjectFigures> = hubs
        .iter()
        .map(|h| {
            let mine: Vec<&AgentSeen> = agents.iter().filter(|a| a.project == h.project).collect();
            let usage = (!book.is_empty()).then(|| book.project_today(&h.project));
            ProjectFigures {
                project: h.project.clone(),
                name: h.name.clone(),
                agents: mine.len(),
                running: mine.iter().filter(|a| a.state.running()).count(),
                waiting: mine.iter().filter(|a| a.state.waiting()).count(),
                tool_calls_per_minute: mine.iter().map(|a| per_card_calls(&a.card)).sum(),
                usage,
            }
        })
        .filter(|r| r.agents > 0 || r.usage.is_some_and(|u| u.tokens() > 0))
        .collect();
    rows.sort_by(|a, b| {
        let tokens = |r: &ProjectFigures| r.usage.map_or(0, |u| u.tokens());
        tokens(b).cmp(&tokens(a)).then(b.tool_calls_per_minute.cmp(&a.tool_calls_per_minute)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    rows
}

/// Seconds a project stays active after its agents' last prompt, tool call or subagent: it does not
/// blink in and out between two tool calls.
pub const ACTIVE_GRACE: f64 = 5.0 * 60.0;

/// The projects at work (#110): one of their agents works (in the background too), waits for the
/// user (an amber wait: one already looked at is `Idle`), or did something within `ACTIVE_GRACE`
/// of `now` (`last_seen`: on the graph's clock).
pub fn active_projects(agents: &[AgentSeen], last_seen: impl Fn(&str) -> Option<f64>, now: f64) -> BTreeSet<ProjectId> {
    agents.iter().filter(|a| a.state.running() || a.state.waiting() || last_seen(&a.card).is_some_and(|t| now - t < ACTIVE_GRACE)).map(|a| a.project.clone()).collect()
}

/// This task of an agent: its tokens with its subagents', and theirs alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TaskUsage {
    pub total: Usage,
    pub subagents: Usage,
}

/// The task of a card's agent, `None` until it is counted.
pub fn task(book: &UsageBook, card: &str) -> Option<TaskUsage> {
    let a = book.agents.get(card)?;
    let subagents = a.subagents.values().fold(Usage::default(), |sum, u| sum.plus(*u));
    Some(TaskUsage { total: a.task.plus(subagents), subagents })
}

/// Cost per hour at the pace of the last minute: `None` without a price.
pub fn cost_per_hour(today: &Today) -> Option<f64> {
    let cost = today.usage.cost?;
    let tokens = today.usage.tokens();
    (tokens > 0).then(|| cost / tokens as f64 * today.tokens_per_minute as f64 * 60.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_at_work_are_active_and_stay_so_for_a_while() {
        let a = |card: &str, project: &str, state| AgentSeen { card: card.into(), project: project.into(), kind: AgentKind::ClaudeCode, state, prompt: None };
        let agents = [
            a("c1", "running", AgentState::Running),
            a("c2", "background", AgentState::Background),
            a("c3", "waits", AgentState::Waiting { question: false }),
            a("c4", "asks", AgentState::Waiting { question: true }),
            a("c5", "seen", AgentState::Idle),
            a("c6", "recent", AgentState::Idle),
            a("c7", "quiet", AgentState::Idle),
        ];
        let last = |card: &str| match card {
            "c6" => Some(100.0),
            "c7" => Some(100.0 - ACTIVE_GRACE),
            _ => None,
        };
        let active = active_projects(&agents, last, 100.0 + ACTIVE_GRACE / 2.0);
        assert_eq!(active.iter().map(String::as_str).collect::<Vec<_>>(), ["asks", "background", "recent", "running", "waits"], "a wait already seen is no activity");
        let later = active_projects(&agents, last, 100.0 + ACTIVE_GRACE + 1.0);
        assert!(!later.contains("recent"), "the grace is over");
    }

    #[test]
    fn counts_and_costs_never_overflow_nor_go_wrong() {
        let big = Usage { input: u64::MAX, output: 1, cache_read: 0, cache_write: 0, cost: Some(1.0) };
        assert_eq!(big.tokens(), u64::MAX);
        assert_eq!(big.plus(big).input, u64::MAX);
        for bad in [f64::NAN, f64::INFINITY, -1.0] {
            let u = Usage { cost: Some(bad), ..usage(1, 1, None) };
            assert_eq!(u.plus(Usage::default()).cost, None, "{bad}");
        }
        assert_eq!(usage(1, 1, Some(f64::MAX)).plus(usage(1, 1, Some(f64::MAX))).cost, None, "an overflowing sum is no cost");
    }
    use crate::features::activity::graph::{ActivityInput, AgentState, Target};

    fn usage(input: u64, output: u64, cost: Option<f64>) -> Usage {
        Usage { input, output, cache_read: 0, cache_write: 0, cost }
    }

    fn agent(card: &str, project: &str, kind: AgentKind, state: AgentState) -> AgentSeen {
        AgentSeen { card: card.into(), project: project.into(), kind, state, prompt: None }
    }

    fn agents() -> Vec<AgentSeen> {
        vec![
            agent("c1", "api", AgentKind::ClaudeCode, AgentState::Running),
            agent("c2", "api", AgentKind::Codex, AgentState::Background),
            agent("c3", "web", AgentKind::ClaudeCode, AgentState::Waiting { question: true }),
            agent("c4", "web", AgentKind::ClaudeCode, AgentState::Idle),
        ]
    }

    fn hubs() -> Vec<HubSeen> {
        ["api", "web", "notes"].map(|p| HubSeen { project: p.into(), name: p.into() }).into()
    }

    #[test]
    fn the_status_bar_counts_agents_subagents_waits_and_tool_calls() {
        let mut g = Graph::default();
        g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: "a".into(), kind: "Explore".into() }, 0.0);
        g.apply(ActivityInput::SubagentStarted { card: "c1".into(), id: "b".into(), kind: "Explore".into() }, 0.0);
        g.apply(ActivityInput::SubagentStopped { card: "c1".into(), id: "b".into() }, 1.0);
        for t in [0.0, 20.0, 70.0] {
            g.apply(ActivityInput::Tool { delegated: None, failed: false, subagent_kind: None, card: "c1".into(), subagent: None, tool: "Bash".into(), target: Target::Command("ls".into()) }, t);
        }
        let f = figures(&agents(), &g, &UsageBook::default(), 70.0);
        assert_eq!(f, Figures { running: 2, subagents: 1, waiting: 1, tool_calls_per_minute: 2, tokens_per_minute: None });
    }

    #[test]
    fn tokens_and_cost_stay_unknown_until_counted() {
        let book = UsageBook::default();
        assert_eq!(today(&agents(), &book, 0.0), None);
        assert_eq!(task(&book, "c1"), None);
        assert!(by_project(&hubs(), &agents(), |_| 0, &book).iter().all(|r| r.usage.is_none()));
    }

    #[test]
    fn today_adds_every_agent_by_kind() {
        let mut book = UsageBook::default();
        let req = |at: f64, tokens: u64| Request { at, tokens, subagent: None };
        let api = Some("api".to_string());
        book.agents.insert("c1".into(), AgentUsage { project: api.clone(), today: usage(100, 50, Some(1.5)), requests: vec![req(0.0, 1000), req(50.0, 300)], ..Default::default() });
        book.agents.insert("c2".into(), AgentUsage { project: api, today: usage(10, 10, Some(0.5)), requests: vec![req(55.0, 100)], ..Default::default() });
        book.agents.insert("gone".into(), AgentUsage { project: Some("web".into()), today: usage(5, 5, Some(0.1)), ..Default::default() });
        book.agents.insert("day:0".into(), AgentUsage { kind: Some(AgentKind::Codex), today: usage(1, 1, Some(0.0)), ..Default::default() });
        let t = today(&agents(), &book, 60.0).expect("counted");
        assert_eq!(t.usage.tokens(), 182);
        assert!((t.usage.cost.unwrap() - 2.1).abs() < 1e-9);
        assert_eq!(
            t.by_kind.iter().map(|(k, u)| (*k, u.tokens())).collect::<Vec<_>>(),
            vec![(AgentKind::ClaudeCode, 150), (AgentKind::Codex, 22), (AgentKind::Other, 10)],
            "a closed terminal still counts today, of the kind that counted it when known"
        );
        assert_eq!(book.per_minute_line(60.0, 6), vec![0, 0, 0, 0, 300, 100], "oldest first, the last minute only");
        assert_eq!(book.per_minute_line(105.0, 3), vec![400, 0, 0]);
        assert_eq!(book.per_minute_line(60.0, 0), Vec::<u64>::new());
        assert_eq!(t.tokens_per_minute, 400, "the last minute only");
        let per_hour = cost_per_hour(&t).unwrap();
        assert!((per_hour - 2.1 / 182.0 * 400.0 * 60.0).abs() < 1e-6);
        let rows = by_project(&hubs(), &agents(), |_| 0, &book);
        assert_eq!(rows.iter().map(|r| (r.name.as_str(), r.usage.map(|u| u.tokens()))).collect::<Vec<_>>(), vec![("api", Some(170)), ("web", Some(10))], "largest first");
    }

    #[test]
    fn a_task_counts_its_subagents() {
        let mut book = UsageBook::default();
        let subagents = BTreeMap::from([("a".to_string(), usage(30, 10, Some(0.04))), ("b".to_string(), usage(20, 5, Some(0.03)))]);
        book.agents.insert("c1".into(), AgentUsage { task: usage(70, 30, Some(0.14)), subagents, ..Default::default() });
        let t = task(&book, "c1").unwrap();
        assert_eq!((t.total.tokens(), t.subagents.tokens()), (165, 65));
        assert!((t.total.cost.unwrap() - 0.21).abs() < 1e-9 && (t.subagents.cost.unwrap() - 0.07).abs() < 1e-9);
        // A model without a price: the sum has none.
        assert_eq!(usage(1, 1, Some(1.0)).plus(usage(1, 0, None)).cost, None);
        assert_eq!(usage(1, 1, Some(1.0)).plus(Usage::default()).cost, Some(1.0));
    }

    #[test]
    fn projects_list_the_busiest_first() {
        let calls = |c: &str| if c == "c3" { 9 } else { 1 };
        let rows = by_project(&hubs(), &agents(), calls, &UsageBook::default());
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["web", "api"], "notes has no agent");
        assert_eq!((rows[0].agents, rows[0].running, rows[0].waiting, rows[0].tool_calls_per_minute), (2, 0, 1, 10));
        assert_eq!((rows[1].running, rows[1].waiting), (2, 0));
    }
}
