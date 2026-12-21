use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageSample {
    pub tokens: Option<u64>,
    pub codex_requests: Option<u64>,
    pub rpm: Option<u64>,
    pub pending: Option<HashMap<String, u64>>,
}

pub fn parse_usage(value: &Value) -> UsageSample {
    let tokens = value["totalPromptTokens"]
        .as_u64()
        .and_then(|prompt| prompt.checked_add(value["totalCompletionTokens"].as_u64()?));
    let rpm = value["last10Minutes"]
        .as_array()
        .filter(|buckets| buckets.len() == 10)
        .and_then(|buckets| buckets[8]["requests"].as_u64());
    let pending = value["pending"]["byAccount"]
        .as_object()
        .and_then(|accounts| {
            accounts
                .iter()
                .map(|(id, models)| {
                    if id.is_empty() {
                        return None;
                    }
                    let count = models
                        .as_object()?
                        .values()
                        .try_fold(0_u64, |sum, count| sum.checked_add(count.as_u64()?))?;
                    Some((id.clone(), count))
                })
                .collect()
        });
    UsageSample {
        tokens,
        codex_requests: value["byProvider"]["codex"]["requests"].as_u64(),
        rpm,
        pending,
    }
}
