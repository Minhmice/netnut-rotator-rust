use netnut_rotator_rust::rotation::{Account, Decision, DecisionInput, Quota, decide};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureAccount {
    id: String,
    is_active: bool,
    session_percentage: f64,
    reset_at_ms: Option<i64>,
    threshold_percentage: u8,
    quota_available: Option<bool>,
    last_error: Option<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let fixture: Vec<FixtureAccount> = serde_json::from_reader(std::io::stdin().lock())?;
    let accounts: Vec<_> = fixture
        .into_iter()
        .map(|account| Account {
            id: account.id,
            active: account.is_active,
            threshold: account.is_active.then_some(account.threshold_percentage),
            quota: if account.last_error.is_some_and(|error| !error.is_empty()) {
                Quota::AccountFault
            } else if account.quota_available == Some(false) {
                Quota::Unknown
            } else {
                Quota::Known {
                    percent: account.session_percentage,
                    reset_at: account.reset_at_ms,
                }
            },
        })
        .collect();
    let mut input = DecisionInput {
        accounts: &accounts,
        target: 2,
        standbys_read: false,
        retire_authorized: false,
        boosted_id: None,
        pending: None,
    };
    let decision = match decide(&input) {
        Decision::ReadStandbys => {
            input.standbys_read = true;
            decide(&input)
        }
        decision => decision,
    };
    let (activations, deactivations) = match decision {
        Decision::Keep | Decision::Hold("No eligible Codex standby") => (vec![], vec![]),
        Decision::Fill(new) => (vec![new], vec![]),
        Decision::Replace { old, new } => (vec![new], vec![old]),
        decision => return Err(format!("Unexpected parity decision: {decision:?}").into()),
    };
    println!(
        "{}",
        json!({ "activations": activations, "deactivations": deactivations })
    );
    Ok(())
}
