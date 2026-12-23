//! Pure two-pass time_rules maintenance. Ask for the sampling interval first, then
//! supply the platform's transitions for that interval with the same state and now.
use serde_json::{Value, json};

const DAY: i64 = 86_400_000;

pub fn maybe_renew_time_rules(input: &Value) -> Result<Value, String> {
    let now = input["now"].as_i64().ok_or("missing now")?;
    let tz = input["timezone"].as_str().unwrap_or("Etc/UTC");
    let old = &input["time_rules"];
    let same = old["tz"] == tz;
    let until = old["covered_until"].as_i64().unwrap_or(now);
    let left = until.saturating_sub(now);
    if same && left >= 90 * DAY {
        return Ok(json!({"delay": left - 90 * DAY + 1}));
    }
    // merge_time_rules needs the actual offset at the cutoff, even after years offline.
    // Empty histories have no boundary to preserve.
    let history = now.saturating_sub(366 * DAY);
    let start = if left < -10 * 366 * DAY && old["transitions"].as_array().is_none_or(Vec::is_empty) {
        history
    } else if until < 0 {
        return Err("time_rules cutoff before 1970".into());
    } else {
        history.min(until)
    };
    let end = now.checked_add(400 * DAY).ok_or("invalid now")?;
    let Some(samples) = input.get("transitions") else {
        return Ok(json!({"delay":DAY,"tz":tz,"start":start,"end":end}));
    };
    let mut rules = json!({"version":1,"tz":tz,"transitions":samples,"covered_until":end});
    if same && !old["tz_clock"].is_null() {
        rules["tz_clock"] = old["tz_clock"].clone();
    }
    if samples[0][0] != start || !crate::identity::condition::valid_time_rules(&rules) {
        return Err("invalid time_rules samples or zone".into());
    }
    Ok(json!({"delay":DAY,"payload":{"time_rules":rules}}))
}

#[test]
fn shared_renewal_contract() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../fixtures/schedule/renewal.json")).unwrap();
    for case in cases {
        let out = crate::api::maybe_renew_time_rules(&case["input"].to_string()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), case["expected"]);
    }
}
