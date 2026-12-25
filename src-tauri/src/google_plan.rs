use super::*;
pub(super) fn normalize(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "free" | "google ai free" | "antigravity starter quota" | "antigravity free" => {
            Some("Free")
        }
        "plus" | "google ai plus" => Some("Plus"),
        "pro" | "google ai pro" => Some("Pro"),
        "ultra" | "google ai ultra" => Some("Ultra"),
        "business" | "google ai business" => Some("Business"),
        "enterprise" | "google ai enterprise" => Some("Enterprise"),
        "edu" => Some("Edu"),
        _ => None,
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub(super) struct QuotaAnchor {
    at: u64,
    weekly_fraction: f64,
    five_hour_fraction: Option<f64>,
    weekly_reset: String,
    five_hour_reset: String,
    local_cost_usd: f64,
}

fn model_cost(model: &str, counts: &Value) -> f64 {
    let name = model.to_ascii_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| name.contains(k));
    if has(&["claude", "3p", "gpt"])
        || !has(&[
            "gemini",
            "neon",
            "carbon",
            "helium",
            "hydrogen",
            "orchestrator",
        ])
    {
        return 0.;
    }
    let rates = if has(&["carbon", "pro", "orchestrator"]) {
        [2.5, 15., 0.25, 0.]
    } else if has(&["helium", "hydrogen", "flash"]) {
        [0.30, 2.50, 0.03, 0.]
    } else {
        [1.25, 10., 0.125, 0.]
    };
    rates
        .iter()
        .enumerate()
        .map(|(i, r)| r * counts[i].as_f64().unwrap_or_default())
        .sum::<f64>()
        / 1e6
}

pub(super) fn estimate_local_gemini_cost(home: &Path) -> f64 {
    let scan = tools::scan(home);
    // Incomplete totals cannot be compared with a complete baseline.
    if scan["skipped"].as_u64().unwrap_or_default() > 0 {
        return f64::NAN;
    }
    scan["totals"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| model_cost(k, v))
        .sum()
}

fn median(samples: &[f64]) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    let mut values = samples.to_vec();
    values.sort_by(f64::total_cmp);
    Some((values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.)
}

pub(super) fn infer(c: &mut Card, cost: Option<f64>) {
    if c.plan_locked {
        return;
    }
    let mut weekly = None;
    let mut five = None;
    let mut third = false;
    let mut any_five = false;
    for r in &c.rows {
        let lower = |key: &str| r[key].as_str().unwrap_or_default().to_ascii_lowercase();
        let id = lower("id");
        let window = lower("window");
        let group = lower("group");
        let is_five = window == "5h" || id.ends_with("-5h");
        any_five |= is_five;
        third |= [&id, &group]
            .iter()
            .any(|s| s.contains("3p") || s.contains("claude"));
        if id == "gemini-weekly" || (group.contains("gemini") && window == "weekly") {
            weekly = Some(r)
        }
        if id == "gemini-5h" || (group.contains("gemini") && is_five) {
            five = Some(r)
        }
    }
    if weekly.is_none() && five.is_none() {
        return;
    }
    if !any_five || !third {
        c.plan = if any_five { "pro_trial" } else { "free" }.into();
        c.anchor = None;
        c.plan_samples.clear();
        return;
    }
    let (Some(w), Some(h)) = (weekly, five) else {
        return;
    };
    if matches!(c.plan.as_str(), "" | "free" | "pro_trial") {
        c.plan = "paid".into()
    }
    if let Some(weekly_cost) = median(&c.plan_samples) {
        c.plan = if weekly_cost >= 300. { "ultra" } else { "pro" }.into()
    }
    let (Some(f), Some(reset)) = (
        w["fraction"].as_f64(),
        w["time"].as_str().filter(|s| !s.is_empty()),
    ) else {
        return;
    };
    let now = QuotaAnchor {
        at: unix_secs(),
        weekly_fraction: f,
        weekly_reset: reset.into(),
        five_hour_fraction: h["fraction"].as_f64(),
        five_hour_reset: h["time"].as_str().unwrap_or_default().into(),
        local_cost_usd: cost.unwrap_or(0.),
    };
    let Some(cost) = cost.filter(|v| v.is_finite()) else {
        c.anchor = None;
        return;
    };
    let Some(old) = c
        .anchor
        .as_ref()
        .filter(|a| a.weekly_reset == reset && a.weekly_fraction >= f && a.local_cost_usd <= cost)
    else {
        c.anchor = Some(now);
        return;
    };
    let df = old.weekly_fraction - f;
    let dc = cost - old.local_cost_usd;
    if df + f64::EPSILON >= 0.002 && dc > 0.02 {
        let value = dc / df;
        if (20.0..=10000.0).contains(&value) {
            c.plan_samples.push(value);
            c.plan_samples
                .drain(..c.plan_samples.len().saturating_sub(8));
            c.plan = if median(&c.plan_samples).is_some_and(|v| v >= 300.) {
                "ultra"
            } else {
                "pro"
            }
            .into();
            c.anchor = Some(now);
            return;
        }
    }
    if c.plan_samples.is_empty()
        && df + f64::EPSILON >= 0.001
        && !now.five_hour_reset.is_empty()
        && old.five_hour_reset == now.five_hour_reset
    {
        if let (Some(a), Some(b)) = (old.five_hour_fraction, now.five_hour_fraction) {
            let dh = a - b;
            if dh + f64::EPSILON >= 0.02 {
                let ratio = dh / df;
                if ratio >= 14. {
                    c.plan = "ultra".into()
                } else if ratio <= 7. {
                    c.plan = "pro".into()
                }
            }
        }
    }
}

#[test]
fn cost_and_median() {
    let counts = json!([1000000, 1000000, 1000000, 500000, 3]);
    assert_eq!(model_cost("gemini-pro", &counts), 17.75);
    assert_eq!(model_cost("claude-pro", &counts), 0.);
    assert_eq!(model_cost("neon", &counts), 11.375);
    assert!((model_cost("hydrogen", &counts) - 2.83).abs() < 1e-9);
    assert_eq!(median(&[500., 100., 200., 400.]), Some(300.));
}
