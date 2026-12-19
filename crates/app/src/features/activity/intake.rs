//! What the agent sends of the coding agents' work (`AgentEvent::Activity`), made into the graph's
//! inputs. Pure. Every `WatchActivity { on: true }` makes the agent send the last events of each
//! journal again (up to 200, whatever their age): each event is taken once, and none from before
//! today (local midnight, as the agent tells it with the day's token counts; without it, none older
//! than `OLDEST_MS`). The agent cleaned the text already (`ActivityEvent::sanitize`); the view cuts it
//! again where it draws it (`graph::shown`).

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

use protocol::{ActivityEvent, ActivityKind, ActivityTarget};

use super::graph::{ActivityInput, Target};

/// Events remembered per session, to tell one sent again (a backfill is 200 per journal).
const REMEMBERED: usize = 1024;
/// Events older than this are left out when the agent tells no midnight (an older agent): the view
/// shows today, and the agent may resend days-old lines of a quiet journal.
pub const OLDEST_MS: u64 = 12 * 3600 * 1000;

/// The oldest event taken: today's midnight (`since_ms`, the agent's clock, like the events' times)
/// when known, else `OLDEST_MS` before `now_ms`.
pub fn cut_ms(since_ms: Option<u64>, now_ms: u64) -> u64 {
    since_ms.unwrap_or_else(|| now_ms.saturating_sub(OLDEST_MS))
}

/// The events already taken, by session.
#[derive(Default)]
pub struct Intake {
    seen: BTreeMap<String, (VecDeque<u64>, HashSet<u64>)>,
}

/// An event's identity: the whole event (a resent one is the same line of the same journal).
fn key(e: &ActivityEvent) -> u64 {
    let mut h = DefaultHasher::new();
    serde_json::to_string(e).unwrap_or_default().hash(&mut h);
    h.finish()
}

impl Intake {
    /// The events of `session` (its card: `card`) not taken yet and not older than `cut_ms` (Unix
    /// time, `cut_ms`), oldest first, as the graph's inputs with their time (Unix milliseconds).
    pub fn take(&mut self, card: &str, session: &str, events: &[ActivityEvent], cut_ms: u64) -> Vec<(ActivityInput, u64)> {
        let (order, keys) = self.seen.entry(session.to_string()).or_default();
        let mut out = Vec::new();
        for e in events {
            if e.at_ms < cut_ms {
                continue;
            }
            let k = key(e);
            if !keys.insert(k) {
                continue;
            }
            order.push_back(k);
            if order.len() > REMEMBERED
                && let Some(old) = order.pop_front()
            {
                keys.remove(&old);
            }
            if let Some(input) = input(card, e) {
                out.push((input, e.at_ms));
            }
        }
        out
    }

    /// Forgets the sessions that are gone.
    pub fn forget(&mut self, alive: impl Fn(&str) -> bool) {
        self.seen.retain(|s, _| alive(s));
    }

    /// Sessions remembered (tests).
    pub fn sessions(&self) -> usize {
        self.seen.len()
    }
}

/// What an event tells the graph, about `card`; `None` for what the view does not show.
pub fn input(card: &str, e: &ActivityEvent) -> Option<ActivityInput> {
    let card = card.to_string();
    match e.kind {
        ActivityKind::Prompt => Some(ActivityInput::Prompt { card }),
        ActivityKind::Tool => {
            let target = match &e.target {
                Some(ActivityTarget::File { path }) => Target::File(path.clone()),
                Some(ActivityTarget::Command { line }) => Target::Command(line.clone()),
                Some(ActivityTarget::Search { pattern }) => Target::Search(pattern.clone()),
                Some(ActivityTarget::Host { host }) => Target::Web(host.clone()),
                Some(ActivityTarget::Text { text }) => Target::Text(text.clone()),
                Some(ActivityTarget::Unknown) | None => Target::None,
            };
            Some(ActivityInput::Tool {
                card,
                subagent: e.subagent.clone(),
                subagent_kind: e.subagent_type.clone(),
                tool: e.tool.clone().unwrap_or_default(),
                target,
                failed: e.failed == Some(true),
                delegated: e.delegated_to.clone(),
            })
        }
        ActivityKind::SubagentStart => Some(ActivityInput::SubagentStarted { card, id: e.subagent.clone()?, kind: e.subagent_type.clone().unwrap_or_default() }),
        ActivityKind::SubagentStop => Some(ActivityInput::SubagentStopped { card, id: e.subagent.clone()? }),
        ActivityKind::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_766_000_000_000;
    const CUT: u64 = NOW - OLDEST_MS;

    fn event(at_ms: u64, kind: ActivityKind) -> ActivityEvent {
        ActivityEvent { at_ms, kind, agent_session: Some("s".into()), subagent: None, subagent_type: None, cwd: None, tool: None, tool_use_id: None, target: None, failed: None, delegated_to: None }
    }

    fn tool(at_ms: u64, id: &str, target: ActivityTarget) -> ActivityEvent {
        ActivityEvent { tool: Some("Bash".into()), tool_use_id: Some(id.into()), target: Some(target), ..event(at_ms, ActivityKind::Tool) }
    }

    #[test]
    fn every_event_is_taken_once_however_often_it_is_sent() {
        let mut intake = Intake::default();
        let first = vec![tool(NOW - 2000, "t1", ActivityTarget::Command { line: "ls".into() }), tool(NOW - 1000, "t2", ActivityTarget::Command { line: "ls".into() })];
        assert_eq!(intake.take("c1", "tc_c1", &first, CUT).len(), 2);
        // The view opens again: the backfill resends both, with a new one.
        let mut again = first.clone();
        again.push(tool(NOW, "t3", ActivityTarget::File { path: "a.rs".into() }));
        let taken = intake.take("c1", "tc_c1", &again, CUT);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].1, NOW);
        // The same line in another session is another event.
        assert_eq!(intake.take("c2", "tc_c2", &first, CUT).len(), 2);
        intake.forget(|s| s == "tc_c2");
        assert_eq!(intake.sessions(), 1);
    }

    #[test]
    fn old_events_are_left_out() {
        let mut intake = Intake::default();
        let old = tool(NOW - OLDEST_MS - 1, "t1", ActivityTarget::Command { line: "ls".into() });
        let recent = tool(NOW - OLDEST_MS + 1, "t2", ActivityTarget::Command { line: "ls".into() });
        let future = tool(NOW + 5_000, "t3", ActivityTarget::Command { line: "ls".into() });
        let taken = intake.take("c1", "tc_c1", &[old.clone(), recent.clone(), future], cut_ms(None, NOW));
        assert_eq!(taken.len(), 2, "a clock ahead of the app's is no reason to drop an event");
        // The agent told today's midnight: before it, nothing; whatever the hour.
        let midnight = NOW - 3_600_000;
        let before = tool(midnight - 1, "t4", ActivityTarget::Command { line: "ls".into() });
        let after = tool(midnight, "t5", ActivityTarget::Command { line: "ls".into() });
        let taken = Intake::default().take("c1", "tc_c1", &[old, recent, before, after], cut_ms(Some(midnight), NOW));
        assert_eq!(taken.iter().map(|(_, at)| *at).collect::<Vec<_>>(), vec![midnight]);
        // Just after midnight, the evening before is left out; 13 hours after it, the morning stays.
        let late = midnight + 13 * 3_600_000;
        let morning = tool(midnight + 60_000, "t6", ActivityTarget::Command { line: "ls".into() });
        assert_eq!(Intake::default().take("c1", "tc_c1", &[morning], cut_ms(Some(midnight), late)).len(), 1, "not the last twelve hours: today");
    }

    #[test]
    fn what_is_remembered_is_bounded() {
        let mut intake = Intake::default();
        let many: Vec<_> = (0..3 * REMEMBERED as u64).map(|n| tool(NOW - 100_000 + n, &format!("t{n}"), ActivityTarget::Command { line: "ls".into() })).collect();
        assert_eq!(intake.take("c1", "tc_c1", &many, CUT).len(), many.len());
        let (order, keys) = &intake.seen["tc_c1"];
        assert_eq!((order.len(), keys.len()), (REMEMBERED, REMEMBERED));
    }

    #[test]
    fn events_become_the_graphs_inputs() {
        let sub = |kind| ActivityEvent { subagent: Some("a1".into()), subagent_type: Some("Explore".into()), ..event(NOW, kind) };
        assert_eq!(input("c", &event(NOW, ActivityKind::Prompt)), Some(ActivityInput::Prompt { card: "c".into() }));
        assert_eq!(input("c", &sub(ActivityKind::SubagentStart)), Some(ActivityInput::SubagentStarted { card: "c".into(), id: "a1".into(), kind: "Explore".into() }));
        assert_eq!(input("c", &sub(ActivityKind::SubagentStop)), Some(ActivityInput::SubagentStopped { card: "c".into(), id: "a1".into() }));
        assert_eq!(input("c", &event(NOW, ActivityKind::SubagentStart)), None, "a start without its id");
        assert_eq!(input("c", &event(NOW, ActivityKind::Unknown)), None);
        let failed = ActivityEvent { failed: Some(true), subagent: Some("a1".into()), subagent_type: Some("Explore".into()), ..tool(NOW, "t", ActivityTarget::Command { line: "make".into() }) };
        assert_eq!(
            input("c", &failed),
            Some(ActivityInput::Tool {
                delegated: None,
                card: "c".into(),
                subagent: Some("a1".into()),
                subagent_kind: Some("Explore".into()),
                tool: "Bash".into(),
                target: Target::Command("make".into()),
                failed: true
            })
        );
        for (target, expected) in [
            (ActivityTarget::File { path: "a.rs".into() }, Target::File("a.rs".into())),
            (ActivityTarget::Search { pattern: "fn".into() }, Target::Search("fn".into())),
            (ActivityTarget::Host { host: "docs.rs".into() }, Target::Web("docs.rs".into())),
            (ActivityTarget::Text { text: "Find it".into() }, Target::Text("Find it".into())),
            (ActivityTarget::Unknown, Target::None),
        ] {
            assert!(matches!(input("c", &tool(NOW, "t", target)), Some(ActivityInput::Tool { target: t, failed: false, .. }) if t == expected));
        }
    }

    #[test]
    fn a_journal_line_of_claude_codes_agent_tool_names_its_subagent() {
        // As Claude Code's `Agent` tool (the `Task` of older versions) leaves it in the journal.
        let line = r#"{"at_ms":1797660447385,"kind":"tool","agent_session":"3b78","tool":"Agent","tool_use_id":"toolu_015o","target":{"kind":"Text","text":"Resolve PR 111 merge conflicts"},"delegated_to":"a635a14931b98a474"}"#;
        let e: ActivityEvent = serde_json::from_str(line).unwrap();
        assert_eq!(
            input("c", &e),
            Some(ActivityInput::Tool {
                card: "c".into(),
                subagent: None,
                subagent_kind: None,
                tool: "Agent".into(),
                target: Target::Text("Resolve PR 111 merge conflicts".into()),
                failed: false,
                delegated: Some("a635a14931b98a474".into()),
            })
        );
    }
}
