//! Tokens and estimated costs of the coding agents: the agent reports what each session's agent used
//! (`AgentEvent::Usage`, and the day's totals, `UsageToday`); this slice prices it with the table of
//! the settings (`settings::prices`) and keeps, in `World::card_usage` and `World::project_usage`,
//! what the title bars and the header show. The cost is an API-equivalent estimate, never a bill:
//! the user's subscription pays none of it, and every text says so.
//!
//! A card shows its model, tokens and cost on its title bar (`terminal_card`); the header shows its
//! project's total (drawn here, its room given by `projects::header::fit`).

use std::collections::{BTreeMap, HashMap, HashSet};

use egui::{FontId, Id, Sense, Ui, vec2};
use protocol::usage::sum_tokens;
use protocol::{AgentEvent, DayUsage, ModelTokens, SessionUsage};

use crate::features::settings::{Cost, PriceTable};
use crate::shell::event::Event;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::{CardUsage, ProjectUsage, UsageFigures, World};

/// Around the header's text.
const PAD: f32 = 8.0;

#[derive(Default)]
pub struct Usage {
    /// Goes up with every event that changes what is shown.
    revision: u64,
    /// What `poll` last computed from: this revision, the world's, the language.
    computed: Option<(u64, u64, crate::shell::i18n::Lang)>,
    /// The last `Usage` of each session, without its recent requests.
    sessions: HashMap<String, SessionUsage>,
    /// The day's totals of every session (closed ones included): the day, and them.
    today: Option<(String, Vec<DayUsage>)>,
}

impl Usage {
    pub fn handle(&mut self, ev: &Event) {
        if matches!(ev, Event::Agent(AgentEvent::Usage(_) | AgentEvent::UsageToday { .. } | AgentEvent::Gone { .. } | AgentEvent::Hello { .. })) {
            self.revision += 1;
        }
        match ev {
            Event::Agent(AgentEvent::Usage(u)) => {
                let u = SessionUsage { recent: Vec::new(), ..u.as_ref().clone() };
                self.sessions.insert(u.session.clone(), u);
            }
            Event::Agent(AgentEvent::UsageToday { day, sessions, .. }) => self.today = Some((day.clone(), sessions.clone())),
            Event::Agent(AgentEvent::Gone { session }) => {
                self.sessions.remove(session);
            }
            // A new agent sends everything again.
            Event::Agent(AgentEvent::Hello { .. }) => {
                self.sessions.clear();
                self.today = None;
            }
            _ => {}
        }
    }

    /// Prices what the cards' agents used and writes it in the world, with what is shown of it.
    /// Only when something it reads changed: its events, the world (cards, projects, the prices
    /// of the settings), or the language.
    pub fn poll(&mut self, world: &mut World) {
        let key = (self.revision, world.revision, crate::shell::i18n::lang());
        if self.computed == Some(key) {
            return;
        }
        self.computed = Some(key);
        let prices = &world.settings.prices;
        let mut cards = BTreeMap::new();
        let mut projects: BTreeMap<String, UsageFigures> = BTreeMap::new();
        // Two terminals that follow one conversation (resumed in both) count it once in their project.
        let mut counted: HashSet<(&str, protocol::UsageSource, &str)> = HashSet::new();
        for card in &world.cards {
            let Some(u) = self.sessions.get(&card.session()) else { continue };
            let today = self.today.as_ref().map(|(_, all)| all.iter().filter(|d| d.session == u.session).flat_map(|d| d.tokens.iter().cloned()).collect::<Vec<_>>());
            let usage = card_usage(u, today.as_deref(), prices);
            if let Some(project) = &card.project
                && counted.insert((project.as_str(), u.source, u.agent_session.as_str()))
            {
                let total = projects.entry(project.clone()).or_insert(UsageFigures { tokens: Default::default(), cost: Cost { dollars: 0.0, priced: true } });
                total.tokens.add(&usage.conversation.tokens);
                total.cost.add(usage.conversation.cost);
            }
            cards.insert(card.id.clone(), usage);
        }
        let projects: BTreeMap<_, _> = projects.into_iter().filter(|(_, f)| !f.tokens.is_zero()).map(|(id, f)| (id, project_usage(f))).collect();
        if world.card_usage != cards {
            world.card_usage = cards;
        }
        if world.project_usage != projects {
            world.project_usage = projects;
        }
    }

    /// How wide the header's part is for `project`: with its tokens and with its cost alone (`None`:
    /// nothing to show).
    pub fn header_wanted(ui: &Ui, world: &World, project: &str) -> Option<[f32; 2]> {
        let p = world.project_usage.get(project)?;
        let width = |s: &str| widgets::text_width(ui, s, &font()).ceil() + 2.0 * PAD;
        Some([width(&p.text), width(&p.short)])
    }

    /// The project's total, with its tokens or not (`full`).
    pub fn header_ui(ui: &mut Ui, world: &World, project: &str, full: bool) {
        let Some(p) = world.project_usage.get(project) else { return };
        let text = if full { &p.text } else { &p.short };
        let width = widgets::text_width(ui, text, &font()).ceil() + 2.0 * PAD;
        let (_, rect) = ui.allocate_space(vec2(width, widgets::CONTROL_H));
        let r = ui.interact(rect, Id::unique(("project-usage", project)), Sense::hover());
        let galley = widgets::line(ui, text, font(), theme::TEXT_DIM, width);
        widgets::text_at(ui, rect.min.x + PAD, rect.center().y, galley);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &p.a11y));
        r.on_hover_text(&p.hint);
    }
}

fn font() -> FontId {
    FontId::proportional(13.0)
}

fn figures(models: &[ModelTokens], prices: &PriceTable) -> UsageFigures {
    UsageFigures { tokens: sum_tokens(models), cost: prices.cost(models) }
}

fn cost_text(c: Cost) -> String {
    (t().usage_cost)(c.dollars, c.priced)
}

/// One line of the hover text: what, tokens, cost; then the tokens by kind.
fn hint_lines(what: &str, f: &UsageFigures) -> String {
    let n = |v: u64| (t().usage_count)(v);
    let k = &f.tokens;
    format!("{what}: {}, {}\n    {}", (t().usage_tokens)(k.total()), cost_text(f.cost), (t().usage_breakdown)(&n(k.input), &n(k.output), &n(k.cache_read), &n(k.cache_write)))
}

/// What a card shows of its agent's usage.
pub fn card_usage(u: &SessionUsage, today: Option<&[ModelTokens]>, prices: &PriceTable) -> CardUsage {
    let conversation = figures(&u.conversation, prices);
    let model = u.model.as_deref().map(model_label);
    let tokens = (t().usage_count)(conversation.tokens.total());
    let cost = cost_text(conversation.cost);
    let chip = match &model {
        Some(m) => format!("{m} · {tokens} · {cost}"),
        None => format!("{tokens} · {cost}"),
    };
    let mut hint = String::new();
    if let Some(m) = &u.model {
        hint.push_str(&format!("{m}\n"));
    }
    hint.push_str(&hint_lines(t().usage_conversation, &conversation));
    if !u.subagents.is_empty() {
        hint.push_str(&format!(" ({})", (t().usage_subagents)(u.subagents.len())));
    }
    if let Some(task) = &u.task {
        hint.push_str(&format!("\n{}", hint_lines(t().usage_task, &figures(task, prices))));
    }
    if let Some(today) = today.filter(|d| !d.is_empty()) {
        hint.push_str(&format!("\n{}", hint_lines(t().usage_today_terminal, &figures(today, prices))));
    }
    hint.push_str(&format!("\n\n{}", t().usage_estimate_note));
    if !conversation.cost.priced {
        hint.push_str(&format!("\n{}", t().usage_unpriced_note));
    }
    let a11y = (t().usage_card_a11y)(model.as_deref().unwrap_or("?"), &(t().usage_tokens)(conversation.tokens.total()), &cost);
    CardUsage { model, conversation, chip, chip_short: cost, hint, a11y }
}

/// What the header shows of a project's total.
fn project_usage(figures: UsageFigures) -> ProjectUsage {
    let tokens = (t().usage_tokens)(figures.tokens.total());
    let cost = cost_text(figures.cost);
    let mut hint = format!("{}\n\n{}", hint_lines(t().usage_project_terminals, &figures), t().usage_project_hint);
    if !figures.cost.priced {
        hint.push_str(&format!("\n{}", t().usage_unpriced_note));
    }
    ProjectUsage { figures, text: format!("{tokens} · {cost}"), short: cost.clone(), a11y: (t().usage_project_a11y)(&tokens, &cost), hint }
}

/// A model id, short: `claude-opus-5-5` is `Opus 5.5`, `claude-sonnet-4-5-20250929` `Sonnet 4.5`,
/// `claude-3-5-haiku-20241022` `Haiku 3.5`; others stay as they are (`gpt-5-codex`).
pub fn model_label(model: &str) -> String {
    let model = model.trim();
    let base = model.split('[').next().unwrap_or(model);
    let Some(rest) = base.strip_prefix("claude-") else { return model.to_string() };
    let parts: Vec<&str> = rest.split('-').filter(|p| !p.is_empty()).collect();
    // A date at the end is the snapshot's, not the version's.
    let parts: Vec<&str> = parts.into_iter().filter(|p| !(p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))).collect();
    let words: Vec<String> = parts.iter().filter(|p| !p.bytes().all(|b| b.is_ascii_digit())).map(|w| capitalized(w)).collect();
    let version: Vec<&str> = parts.iter().copied().filter(|p| p.bytes().all(|b| b.is_ascii_digit())).collect();
    if words.is_empty() {
        return model.to_string();
    }
    match version.is_empty() {
        true => words.join(" "),
        false => format!("{} {}", words.join(" "), version.join(".")),
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::i18n::{self, Lang};
    use crate::shell::world::Card;
    use protocol::{SubagentUsage, Tokens, UsageSource};

    fn usage(session: &str, model: &str, input: u64) -> SessionUsage {
        SessionUsage {
            session: session.into(),
            source: UsageSource::ClaudeCode,
            agent_session: format!("s-{session}"),
            model: Some(model.into()),
            conversation: vec![ModelTokens { model: model.into(), tokens: Tokens { input, output: 0, cache_read: 0, cache_write: 0 } }],
            task: None,
            task_since_ms: None,
            subagents: vec![],
            recent: vec![],
        }
    }

    #[test]
    fn model_ids_read_short() {
        assert_eq!(model_label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_label("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_label("claude-3-5-haiku-20241022"), "Haiku 3.5");
        assert_eq!(model_label("claude-opus-4-7[1m]"), "Opus 4.7");
        assert_eq!(model_label("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(model_label("gpt-5-codex"), "gpt-5-codex");
        assert_eq!(model_label("claude-"), "claude-");
    }

    #[test]
    fn a_card_shows_its_model_tokens_and_cost_and_a_project_their_sum() {
        i18n::set(Lang::Fr);
        let mut w = World::default();
        let p = w.new_project("shop".into());
        let (a, b, c) = (Card::new(None), Card::new(None), Card::new(None));
        for card in [&a, &b, &c] {
            w.add_card(Card { project: Some(p.clone()), ..card.clone() });
        }
        let mut slice = Usage::default();
        slice.handle(&Event::Agent(AgentEvent::Usage(Box::new(usage(&a.session(), "claude-opus-5-5", 1_000_000)))));
        let mut second = usage(&b.session(), "claude-opus-5-5", 500_000);
        second.subagents.push(SubagentUsage { id: "x".into(), ..Default::default() });
        second.task = Some(second.conversation.clone());
        slice.handle(&Event::Agent(AgentEvent::Usage(Box::new(second))));
        slice.poll(&mut w);
        let card = &w.card_usage[&a.id];
        assert_eq!((card.model.as_deref(), card.chip.as_str(), card.chip_short.as_str()), (Some("Opus 5.5"), "Opus 5.5 · 1,0 M · ~4,00 $", "~4,00 $"));
        assert!(card.hint.contains("Estimation au prix de l'API") && card.a11y.contains("Opus 5.5"), "{}", card.hint);
        assert!(w.card_usage[&b.id].hint.contains("Cette tâche") && w.card_usage[&b.id].hint.contains("dont 1 sous-agent"));
        assert!(!w.card_usage.contains_key(&c.id), "nothing known: nothing shown");
        let total = &w.project_usage[&p];
        assert_eq!(total.figures.tokens.input, 1_500_000);
        assert!((total.figures.cost.dollars - 6.0).abs() < 1e-9 && total.figures.cost.priced);
        assert_eq!(total.text, "1,5 M jetons · ~6,00 $");

        // A model without a price: its cost is left out, and said.
        slice.handle(&Event::Agent(AgentEvent::Usage(Box::new(usage(&c.session(), "mystery-1", 10)))));
        slice.poll(&mut w);
        assert!(!w.project_usage[&p].figures.cost.priced);
        assert!(w.project_usage[&p].text.ends_with("$+"), "{}", w.project_usage[&p].text);
        assert!(w.card_usage[&c.id].hint.contains("Réglages > Coûts"));

        // The terminal is gone: its numbers too; a new agent starts afresh.
        slice.handle(&Event::Agent(AgentEvent::Gone { session: c.session() }));
        slice.poll(&mut w);
        assert!(!w.card_usage.contains_key(&c.id));
        i18n::set(Lang::En);
        slice.poll(&mut w);
        assert_eq!(w.project_usage[&p].text, "1.5M tokens · ~$6.00", "the language follows");
    }

    #[test]
    fn two_terminals_following_one_conversation_count_it_once_in_their_project() {
        i18n::set(Lang::En);
        let mut w = World::default();
        let p = w.new_project("api".into());
        let (a, b, c) = (Card::new(None), Card::new(None), Card::new(None));
        for card in [&a, &b, &c] {
            w.add_card(Card { project: Some(p.clone()), ..card.clone() });
        }
        let mut slice = Usage::default();
        // `a` and `b` resumed the same conversation; `c` has its own.
        for (card, agent_session) in [(&a, "same"), (&b, "same"), (&c, "other")] {
            let u = SessionUsage { agent_session: agent_session.into(), ..usage(&card.session(), "claude-opus-5-5", 1_000_000) };
            slice.handle(&Event::Agent(AgentEvent::Usage(Box::new(u))));
        }
        slice.poll(&mut w);
        assert_eq!(w.project_usage[&p].figures.tokens.input, 2_000_000);
        assert_eq!(w.card_usage.len(), 3, "each card still shows it");
    }

    #[test]
    fn prices_of_the_settings_apply_and_today_shows_in_the_hint() {
        i18n::set(Lang::En);
        let mut w = World::default();
        let p = w.new_project("api".into());
        let a = Card::new(None);
        w.add_card(Card { project: Some(p.clone()), ..a.clone() });
        let mut slice = Usage::default();
        slice.handle(&Event::Agent(AgentEvent::Usage(Box::new(usage(&a.session(), "claude-opus-5-5", 1_000_000)))));
        let today = DayUsage {
            session: a.session(),
            source: UsageSource::ClaudeCode,
            cwd: None,
            tokens: vec![ModelTokens { model: "claude-opus-5-5".into(), tokens: Tokens { input: 2_000_000, ..Tokens::default() } }],
        };
        slice.handle(&Event::Agent(AgentEvent::UsageToday { day: "2026-12-18".into(), since_ms: 0, sessions: vec![today] }));
        w.settings.prices = PriceTable(vec![crate::features::settings::PriceRow::new("opus", 10.0, 0.0, 0.0, 0.0)]);
        slice.poll(&mut w);
        assert_eq!(w.card_usage[&a.id].chip_short, "~$10.00");
        assert!(w.card_usage[&a.id].hint.contains("Today in this terminal: 2.0M tokens, ~$20.00"), "{}", w.card_usage[&a.id].hint);
        slice.handle(&Event::Agent(AgentEvent::Hello {
            dispatch: false,
            version: "1".into(),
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
            usage: true,
        }));
        slice.poll(&mut w);
        assert!(w.card_usage.is_empty() && w.project_usage.is_empty(), "a new agent sends everything again");
    }
}
