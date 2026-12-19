//! The price table: what a million tokens of a model would cost through its API, to estimate what
//! the coding agents' tokens are worth. An API-equivalent estimate, never a bill: a subscription
//! pays none of it. The user edits it in Settings > Costs (prices change); a row applies to every
//! model whose id contains its pattern, the first such row winning.

use protocol::{ModelTokens, Tokens};
use serde::{Deserialize, Serialize};

/// Most rows kept, and the longest pattern: a file with more is not ours.
pub const MAX_ROWS: usize = 100;
pub const MAX_PATTERN: usize = 100;
/// The highest price a field takes, in dollars per million tokens.
pub const MAX_PRICE: f64 = 10_000.0;

/// Prices in US dollars per million tokens.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceRow {
    /// Part of a model id (`opus-5-5` matches `claude-opus-5-5`), compared without case.
    pub pattern: String,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl PriceRow {
    pub fn new(pattern: &str, input: f64, output: f64, cache_read: f64, cache_write: f64) -> PriceRow {
        PriceRow { pattern: pattern.to_string(), input, output, cache_read, cache_write }
    }

    /// What `tokens` cost at these prices, in dollars.
    pub fn cost(&self, tokens: &Tokens) -> f64 {
        (tokens.input as f64 * self.input + tokens.output as f64 * self.output + tokens.cache_read as f64 * self.cache_read + tokens.cache_write as f64 * self.cache_write) / 1_000_000.0
    }
}

/// The table, in its order (the first row a model matches prices it).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct PriceTable(pub Vec<PriceRow>);

impl Default for PriceTable {
    /// Published API prices in December 2026, per family. Cache writes are priced at 1.25 times
    /// the input (a five-minute cache); cache reads as published, else a tenth of the input. More
    /// specific patterns come before the ones they contain (`opus-5-5` before `opus-5`).
    fn default() -> Self {
        let r = PriceRow::new;
        PriceTable(vec![
            r("fable-5-2", 8.0, 40.0, 0.20, 10.0),
            r("mythos-5-2", 8.0, 40.0, 0.20, 10.0),
            r("fable-5", 10.0, 50.0, 1.0, 12.5),
            r("mythos-5", 10.0, 50.0, 1.0, 12.5),
            r("opus-5-5", 4.0, 20.0, 0.20, 5.0),
            r("opus-5", 5.0, 25.0, 0.50, 6.25),
            r("opus-4-8", 5.0, 25.0, 0.50, 6.25),
            r("opus-4-7", 5.0, 25.0, 0.50, 6.25),
            r("opus-4-6", 5.0, 25.0, 0.50, 6.25),
            r("opus-4-5", 5.0, 25.0, 0.50, 6.25),
            r("opus-4", 15.0, 75.0, 1.50, 18.75),
            r("sonnet-5-5", 2.0, 10.0, 0.10, 2.5),
            r("sonnet-5", 2.0, 10.0, 0.20, 2.5),
            r("sonnet", 3.0, 15.0, 0.30, 3.75),
            r("haiku-5-5", 0.10, 0.50, 0.01, 0.125),
            r("haiku-4-5", 1.0, 5.0, 0.10, 1.25),
            r("3-haiku", 0.25, 1.25, 0.03, 0.30),
            r("3-opus", 15.0, 75.0, 1.50, 18.75),
            r("haiku", 0.80, 4.0, 0.08, 1.0),
            r("gpt-5-nano", 0.05, 0.40, 0.005, 0.0),
            r("gpt-5-mini", 0.25, 2.0, 0.025, 0.0),
            r("codex-mini", 0.25, 2.0, 0.025, 0.0),
            r("gpt-5", 1.25, 10.0, 0.125, 0.0),
        ])
    }
}

impl PriceTable {
    pub fn is_default(&self) -> bool {
        *self == PriceTable::default()
    }

    /// The row pricing `model`, if any.
    pub fn row_for(&self, model: &str) -> Option<&PriceRow> {
        let model = model.to_lowercase();
        self.0.iter().find(|r| model.contains(&r.pattern.trim().to_lowercase()))
    }

    /// What the tokens of every model cost; `priced` is false when some tokens had no price (their
    /// cost is left out).
    pub fn cost(&self, models: &[ModelTokens]) -> Cost {
        let mut cost = Cost { dollars: 0.0, priced: true };
        for m in models.iter().filter(|m| !m.tokens.is_zero()) {
            match self.row_for(&m.model) {
                Some(row) => cost.dollars += row.cost(&m.tokens),
                None => cost.priced = false,
            }
        }
        cost
    }

    /// The table a settings file holds: a row that does not read is dropped, one out of bounds is
    /// brought within them (the user's other rows are never lost); anything but a list, or a list
    /// of which no row reads (not one the window wrote), gives the defaults: never every cost
    /// unpriced for a file this version cannot read.
    pub fn from_value(value: &serde_json::Value) -> PriceTable {
        let Some(rows) = value.as_array() else { return PriceTable::default() };
        let read: Vec<PriceRow> = rows.iter().filter_map(|r| serde_json::from_value::<PriceRow>(r.clone()).ok()).collect();
        if read.is_empty() && !rows.is_empty() {
            return PriceTable::default();
        }
        PriceTable(read).cleaned()
    }

    /// The table as the user left it in the window: rows without a pattern dropped, prices within
    /// bounds.
    pub fn cleaned(&self) -> PriceTable {
        let clamp = |p: f64| if p.is_finite() { p.clamp(0.0, MAX_PRICE) } else { 0.0 };
        PriceTable(
            self.0
                .iter()
                .filter(|r| !r.pattern.trim().is_empty())
                .take(MAX_ROWS)
                .map(|r| PriceRow {
                    pattern: r.pattern.trim().chars().take(MAX_PATTERN).collect(),
                    input: clamp(r.input),
                    output: clamp(r.output),
                    cache_read: clamp(r.cache_read),
                    cache_write: clamp(r.cache_write),
                })
                .collect(),
        )
    }
}

/// An estimated cost, in US dollars.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cost {
    pub dollars: f64,
    /// Every token had a price.
    pub priced: bool,
}

impl Cost {
    pub fn add(&mut self, other: Cost) {
        self.dollars += other.dollars;
        self.priced &= other.priced;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(model: &str, input: u64, output: u64, cache_read: u64, cache_write: u64) -> ModelTokens {
        ModelTokens { model: model.into(), tokens: Tokens { input, output, cache_read, cache_write } }
    }

    #[test]
    fn the_most_specific_row_prices_a_model() {
        let t = PriceTable::default();
        let pattern = |m: &str| t.row_for(m).map(|r| r.pattern.as_str());
        assert_eq!(pattern("claude-opus-5-5"), Some("opus-5-5"));
        assert_eq!(pattern("claude-opus-5"), Some("opus-5"));
        assert_eq!(pattern("claude-opus-4-1-20250805"), Some("opus-4"));
        assert_eq!(pattern("claude-opus-4-7[1m]"), Some("opus-4-7"));
        assert_eq!(pattern("claude-sonnet-4-5-20250929"), Some("sonnet"));
        assert_eq!(pattern("CLAUDE-HAIKU-5-5"), Some("haiku-5-5"), "without case");
        assert_eq!(pattern("claude-fable-5-2"), Some("fable-5-2"));
        assert_eq!(pattern("gpt-5-codex"), Some("gpt-5"));
        assert_eq!(pattern("gpt-5-mini"), Some("gpt-5-mini"));
        assert_eq!(pattern("gpt-5.1-codex-mini"), Some("codex-mini"));
        assert_eq!(pattern("claude-3-opus-20240229"), Some("3-opus"));
        assert_eq!(pattern("claude-3-haiku-20240307"), Some("3-haiku"));
        assert_eq!(pattern("llama-4"), None);
        // Every default row is reachable: none hidden by an earlier, wider one.
        for (i, row) in t.0.iter().enumerate() {
            assert_eq!(t.row_for(&format!("claude-{}", row.pattern)).map(|r| &r.pattern), Some(&t.0[i].pattern), "{}", row.pattern);
        }
    }

    #[test]
    fn tokens_cost_by_kind_and_unknown_models_say_so() {
        let t = PriceTable::default();
        // 1M input at $4, 1M output at $20, 10M cache reads at $0.20, 1M cache writes at $5.
        let c = t.cost(&[tokens("claude-opus-5-5", 1_000_000, 1_000_000, 10_000_000, 1_000_000)]);
        assert!((c.dollars - 31.0).abs() < 1e-9 && c.priced, "{c:?}");
        let c = t.cost(&[tokens("claude-opus-5-5", 1_000_000, 0, 0, 0), tokens("mystery", 5, 5, 0, 0)]);
        assert!((c.dollars - 4.0).abs() < 1e-9 && !c.priced, "the unknown model is left out, and said");
        assert!(t.cost(&[tokens("mystery", 0, 0, 0, 0)]).priced, "no tokens, nothing missing");
    }

    #[test]
    fn a_table_that_does_not_read_gives_the_defaults_and_bad_rows_are_dropped() {
        let read = |s: &str| PriceTable::from_value(&serde_json::from_str(s).unwrap());
        assert_eq!(read(r#"[{"pattern":"opus","input":1,"output":2,"cache_read":0.1,"cache_write":1.25}]"#).0.len(), 1);
        for bad in [r#""odd""#, "null", "{}"] {
            assert!(read(bad).is_default(), "{bad}");
        }
        // The rows that read are kept, within bounds: the user's table is never lost for one row.
        let rows = read(
            r#"[{"pattern":"","input":1,"output":2,"cache_read":0,"cache_write":0},{"pattern":"x","input":-1,"output":2e9,"cache_read":0,"cache_write":0},{"pattern":"y"},{"pattern":"z","input":1,"output":1,"cache_read":1,"cache_write":1}]"#,
        );
        assert_eq!(rows, PriceTable(vec![PriceRow::new("x", 0.0, MAX_PRICE, 0.0, 0.0), PriceRow::new("z", 1.0, 1.0, 1.0, 1.0)]));
        let table = PriceTable(vec![PriceRow::new(" opus ", f64::NAN, -2.0, 1e9, 1.0), PriceRow::new("  ", 1.0, 1.0, 1.0, 1.0)]);
        assert_eq!(table.cleaned(), PriceTable(vec![PriceRow::new("opus", 0.0, 0.0, MAX_PRICE, 1.0)]));
        let json = serde_json::to_value(PriceTable::default()).unwrap();
        assert_eq!(PriceTable::from_value(&json), PriceTable::default(), "round trip");
    }
}
