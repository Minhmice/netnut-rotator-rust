use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(from = "Stats")]
pub struct UsageSample {
    pub tokens: Option<u64>,
    pub codex_tokens: Option<u64>,
    pub codex_requests: Option<u64>,
    pub rpm: Option<u64>,
    pub pending: Option<HashMap<String, u64>>,
}

// Skip per-model, per-key and history breakdowns while decoding the response.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Stats {
    total_prompt_tokens: Value,
    total_completion_tokens: Value,
    last10_minutes: Value,
    by_provider: Option<Providers>,
    pending: Option<Pending>,
}

#[derive(Deserialize)]
struct Providers {
    #[serde(default)]
    codex: Value,
}

#[derive(Deserialize)]
struct Pending {
    #[serde(default, rename = "byAccount")]
    accounts: Value,
}

impl From<Stats> for UsageSample {
    fn from(stats: Stats) -> Self {
        let tokens = stats
            .total_prompt_tokens
            .as_u64()
            .and_then(|n| n.checked_add(stats.total_completion_tokens.as_u64()?));
        let rpm = stats
            .last10_minutes
            .as_array()
            .filter(|buckets| buckets.len() == 10)
            .and_then(|buckets| buckets[8]["requests"].as_u64());
        let pending = stats.pending.and_then(|pending| {
            let Value::Object(accounts) = pending.accounts else {
                return None;
            };
            accounts
                .into_iter()
                .map(|(id, models)| {
                    if id.is_empty() {
                        return None;
                    }
                    let count = models
                        .as_object()?
                        .values()
                        .try_fold(0_u64, |sum, count| sum.checked_add(count.as_u64()?))?;
                    Some((id, count))
                })
                .collect()
        });
        let codex = stats.by_provider.as_ref().map(|p| &p.codex);
        Self {
            tokens,
            codex_tokens: codex.and_then(|p| {
                p["promptTokens"]
                    .as_u64()?
                    .checked_add(p["completionTokens"].as_u64()?)
            }),
            codex_requests: codex.and_then(|p| p["requests"].as_u64()),
            rpm,
            pending,
        }
    }
}
