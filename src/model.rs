use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Working,
    Idle,
    Done,
    Blocked,
    Stale,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Openbot,
    Other,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub origin: Provider,
    pub status: Status,
    pub project: Option<String>,
    pub doing: Option<String>,
    pub prompt: Option<String>,
    pub model: Option<String>,
    pub context: Option<u64>,
    pub window: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub turns: Option<u64>,
    pub cost: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum RateProvider {
    Claude,
    #[default]
    Codex,
}

pub const FIVE_HOUR_MINUTES: u32 = 300;
pub const WEEKLY_MINUTES: u32 = 10080;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Rate {
    #[serde(default)]
    pub provider: RateProvider,
    pub used_percent: f64,
    pub window_minutes: u32,
    pub resets_at: Option<i64>,
}

impl Rate {
    pub fn is_valid_at(&self, now: i64) -> bool {
        matches!(self.window_minutes, FIVE_HOUR_MINUTES | WEEKLY_MINUTES)
            && self.used_percent.is_finite()
            && self.used_percent >= 0.
            && self.resets_at.is_none_or(|reset| reset > now)
    }

    pub fn within_window(&self, observed_at: i64, now: i64) -> bool {
        (0..i64::from(self.window_minutes) * 60).contains(&now.saturating_sub(observed_at))
    }
}

pub const RETENTION_DAYS: u64 = 62;
pub const DEFAULT_RECOUNT_DAYS: u64 = 14;
pub const MAX_RECOUNT_DAYS: u64 = RETENTION_DAYS + 1;

pub fn recount_cutoff(today: chrono::NaiveDate, days: u64) -> Option<chrono::NaiveDate> {
    if !(1..=MAX_RECOUNT_DAYS).contains(&days) {
        return None;
    }
    today.checked_sub_days(chrono::Days::new(days - 1))
}
pub const MAX_AGENTS: usize = 200;
pub const MAX_AGENT_ID: usize = 128;
pub const MAX_LABEL: usize = 120;
pub const MAX_SHARED_TEXT: usize = 240;

pub type Daily = BTreeMap<Provider, BTreeMap<chrono::NaiveDate, u64>>;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub machine: String,
    // Null means discovery was unavailable, so the previous discovery ages out.
    pub agents: Option<Vec<Agent>>,
    pub daily: Daily,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub full_recount: Vec<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recount_days: Option<u64>,
    pub rates: Vec<Rate>,
}

#[derive(Clone, Copy, Default, Deserialize)]
pub struct Price {
    pub input: f64,
    pub cache_read: f64,
    pub cache_creation: f64,
    pub output: f64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    #[serde(default, alias = "cached_input_tokens")]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

impl Usage {
    pub fn context(self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens)
    }

    pub fn add(&mut self, next: Self) {
        self.input_tokens = self.input_tokens.saturating_add(next.input_tokens);
        self.cache_read_input_tokens = self
            .cache_read_input_tokens
            .saturating_add(next.cache_read_input_tokens);
        self.cache_creation_input_tokens = self
            .cache_creation_input_tokens
            .saturating_add(next.cache_creation_input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(next.output_tokens);
    }

    pub fn cost(self, price: Price) -> Option<f64> {
        let cost = (self.input_tokens as f64 * price.input
            + self.cache_read_input_tokens as f64 * price.cache_read
            + self.cache_creation_input_tokens as f64 * price.cache_creation
            + self.output_tokens as f64 * price.output)
            / 1_000_000.;
        (cost.is_finite() && cost >= 0.).then_some(cost)
    }
}
