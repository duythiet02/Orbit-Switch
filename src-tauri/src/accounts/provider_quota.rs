use super::*;

const NETWORK: &str = "Không đọc được hạn mức. Kiểm tra kết nối và thử lại.";
const AUTH: &str = "Phiên hết hạn hoặc không có quyền xem hạn mức. Hãy đăng nhập lại.";
const UNSUPPORTED: &str = "Nhà cung cấp này không trả hạn mức qua Orbit.";
const NO_PROJECT: &str = "Chưa xác định được dự án. Hãy mở Gemini CLI để hoàn tất thiết lập.";
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

fn client() -> R<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(15))
                .build()
                .map_err(|_| NETWORK.to_owned())
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn request(builder: reqwest::RequestBuilder) -> R<Value> {
    let mut res = builder.send().await.map_err(|_| NETWORK)?;
    match res.status().as_u16() {
        200 => {}
        401 | 403 => return Err(AUTH.into()),
        429 => return Err("Quá nhiều yêu cầu. Hãy thử lại sau.".into()),
        _ => return Err(NETWORK.into()),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| NETWORK)? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(NETWORK.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| NETWORK.into())
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn gemini_rows(raw: &Value) -> Vec<Value> {
    raw["buckets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            let count = text(&b["remainingAmount"])
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| b["remainingAmount"].as_u64());
            let reset_iso = text(&b["resetTime"]);
            let model_id = text(&b["modelId"]);
            let used = match b.get("remainingFraction") {
                Some(v) if !v.is_null() => v
                    .as_f64()
                    .filter(|p| (0.0..=1.0).contains(p))
                    .map(|p| ((1.0 - p) * 100.0).clamp(0.0, 100.0)),
                _ if count.is_none() && reset_iso.is_some() && model_id.is_some() => Some(100.0),
                _ => None,
            };
            if used.is_none() && count.is_none() {
                return None;
            }
            Some(json!({
                "kind": "model",
                "group": model_id.unwrap_or("Gemini"),
                "unit": text(&b["tokenType"]),
                "used": used,
                "remaining": count.map(|n| n.to_string()),
                "resetIso": reset_iso,
            }))
        })
        .collect()
}

fn gemini_plan(info: &Value) -> Option<&'static str> {
    ["paidTier", "currentTier"].into_iter().find_map(|key| {
        let tier = &info[key];
        [tier, &tier["name"], &tier["displayName"], &tier["id"]]
            .into_iter()
            .find_map(|v| plan_name(v.as_str()?))
    })
}

async fn gemini(auth: &Value) -> R<Value> {
    if auth["expiry_date"]
        .as_u64()
        .or_else(|| {
            auth["expiry_date"]
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v as u64)
        })
        .is_some_and(|v| {
            let secs = if v > 10_000_000_000 { v / 1000 } else { v };
            secs <= unix_secs()
        })
    {
        return Err(AUTH.into());
    }
    let token = text(&auth["access_token"]).ok_or(AUTH)?;
    let http = client()?;
    let info=request(http.post("https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist")
        .bearer_auth(token).json(&json!({"metadata":{"ideType":"IDE_UNSPECIFIED","platform":"PLATFORM_UNSPECIFIED","pluginType":"GEMINI"}}))).await?;
    let detected_plan = gemini_plan(&info);
    let id = &info["cloudaicompanionProject"];
    let project = text(id).or_else(|| text(&id["id"])).ok_or(NO_PROJECT)?;
    let quota = request(
        http.post("https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota")
            .bearer_auth(token)
            .json(&json!({"project":project})),
    )
    .await?;
    let mut out = json!({"windows":gemini_rows(&quota)});
    if let Some(plan) = detected_plan {
        out["plan"] = json!(plan);
    }
    Ok(out)
}

fn go_rows(raw: &Value) -> Vec<Value> {
    [
        ("rolling", "rollingUsage", 300),
        ("weekly", "weeklyUsage", 10080),
        ("monthly", "monthlyUsage", 0),
    ]
    .into_iter()
    .filter_map(|(kind, legacy_key, minutes)| {
        let row = raw["usage"].get(kind).or_else(|| raw.get(legacy_key))?;
        let used = if row["status"].as_str() == Some("rate-limited") {
            100.0
        } else {
            row["percent"]
                .as_f64()
                .filter(|n| (0.0..=100.0).contains(n))?
        };
        let reset_iso = text(&row["resetsAt"]).or_else(|| text(&row["resetAt"]));
        Some(json!({
            "kind": kind,
            "minutes": minutes,
            "group": "OpenCode Go",
            "used": used,
            "resetIso": reset_iso,
        }))
    })
    .collect()
}

fn openrouter_rows(raw: &Value) -> Vec<Value> {
    let data = &raw["data"];
    let Some(left) = data["limit_remaining"].as_f64().filter(|n| *n >= 0.) else {
        return vec![];
    };
    let used = data["limit"]
        .as_f64()
        .filter(|limit| *limit > 0. && left <= *limit)
        .map(|limit| 100. * (1. - left / limit));
    let period =
        text(&data["limit_reset"]).filter(|v| matches!(*v, "daily" | "weekly" | "monthly"));
    vec![json!({"group":"OpenRouter","kind":"balance","unit":period,
        "used":used,"remaining":format!("{left} USD")})]
}

fn deepseek_rows(raw: &Value) -> Vec<Value> {
    let mut rows = Vec::new();
    for info in raw["balance_infos"].as_array().into_iter().flatten() {
        let Some(currency) = text(&info["currency"]).filter(|v| matches!(*v, "USD" | "CNY")) else {
            continue;
        };
        let Some(total) =
            text(&info["total_balance"]).filter(|s| s.parse::<f64>().is_ok_and(f64::is_finite))
        else {
            continue;
        };
        rows.push(
            json!({"group":"DeepSeek","kind":"balance","remaining":format!("{total} {currency}")}),
        );
    }
    rows
}

async fn key_limits(id: &str, data: &Value) -> R<Value> {
    let key = text(&data["key"]).ok_or(AUTH)?;
    let http = client()?;
    if id == "opencode-go" {
        let raw = match request(
            http.get("https://opencode.ai/zen/go/v1/usage")
                .bearer_auth(key),
        )
        .await
        {
            Ok(v) => v,
            Err(_) => {
                request(
                    http.get("https://opencode.ai/inference/go/v1/usage")
                        .bearer_auth(key),
                )
                .await?
            }
        };
        return Ok(json!({"windows": go_rows(&raw)}));
    }
    let (url, parse): (&str, fn(&Value) -> Vec<Value>) = match id {
        "deepseek" => ("https://api.deepseek.com/user/balance", deepseek_rows),
        "openrouter" => ("https://openrouter.ai/api/v1/key", openrouter_rows),
        _ => return Err(UNSUPPORTED.into()),
    };
    let raw = request(http.get(url).bearer_auth(key)).await?;
    Ok(json!({"windows":parse(&raw)}))
}
async fn open_limits(dir: &Path, auth: &Value) -> R<Value> {
    let mut windows = Vec::new();
    let mut notes = Vec::new();
    let mut credits = Value::Null;
    for (id, data) in auth.as_object().ok_or(AUTH)? {
        let name = match id.as_str() {
            "opencode-go" => "OpenCode Go",
            "openai" => "OpenAI",
            "opencode" => "OpenCode Zen",
            "deepseek" => "DeepSeek",
            "openrouter" => "OpenRouter",
            _ => {
                notes.push(json!({"provider":id,"message":UNSUPPORTED}));
                continue;
            }
        };
        let result: R<Value> = match (id.as_str(), text(&data["type"])) {
            (_, Some("api")) => key_limits(id, data).await,
            ("openai", Some("oauth")) => {
                let auth = json!({"tokens":{"access_token":data["access"],"account_id":data["accountId"]}});
                codex_quota::read_limits(dir, &auth).await
            }
            _ => Err(UNSUPPORTED.into()),
        };
        match result {
            Ok(value) => {
                if !value["credits"].is_null() {
                    credits = value["credits"].clone();
                }
                let Some(rows) = value["windows"].as_array() else {
                    notes.push(json!({"provider":name,"message":NETWORK}));
                    continue;
                };
                if rows.is_empty() {
                    notes.push(json!({"provider":name,"message":"Chưa có hạn mức"}));
                }
                for mut row in rows.iter().cloned() {
                    if id == "openai" {
                        row["group"] = json!(format!(
                            "OpenAI · {}",
                            text(&row["group"]).unwrap_or("Codex")
                        ));
                    }
                    windows.push(row);
                }
            }
            Err(message) => notes.push(json!({"provider":name,"message":message})),
        }
    }
    Ok(json!({"windows":windows,"notes":notes,"credits":credits}))
}

#[tauri::command]
pub async fn provider_quota(app: String, id: String) -> R<Value> {
    let _permit = SLOTS.acquire().await.map_err(|_| NETWORK)?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let read_dir = dir.clone();
    let read_app = app.clone();
    let read_id = id.clone();
    enum Loaded {
        Done(Value),
        Remote(Value),
    }
    let loaded = tokio::task::spawn_blocking(move || -> R<Loaded> {
        let book = read_book(&read_dir)?;
        let card = book
            .apps
            .get(&read_app)
            .and_then(|items| items.iter().find(|a| a.id == read_id))
            .ok_or(AUTH)?;
        let key = match read_app.as_str() {
            "claude" | "claude_code" => {
                return claude_meter::limits(&read_dir, &book, card, &read_app).map(Loaded::Done);
            }
            "gemini_cli" => "oauth_creds.json",
            "open" => "auth.json",
            _ => return Err(UNSUPPORTED.into()),
        };
        let raw = card.files.get(key).and_then(Option::as_deref).ok_or(AUTH)?;
        let mut auth: Value = serde_json::from_str(raw).map_err(|_| AUTH)?;
        if read_app == "gemini_cli" {
            // Fallback to live oauth_creds.json for the active Gemini CLI account when saved token expired.
            if let Ok(home) = folder("USERPROFILE") {
                let (live, active_label, _) = detect_live(&home, "gemini_cli");
                if live && account_id(&book, "gemini_cli", &active_label) == read_id {
                    if let Ok(Some(live_raw)) = read_opt(&home.join(".gemini/oauth_creds.json")) {
                        if let Ok(live_auth) = serde_json::from_str::<Value>(&live_raw) {
                            auth = live_auth;
                        }
                    }
                }
            }
        }
        Ok(Loaded::Remote(auth))
    })
    .await
    .map_err(|_| NETWORK)??;
    match loaded {
        Loaded::Done(value) => Ok(value),
        Loaded::Remote(mut auth) if app == "gemini_cli" => {
            if let Ok(http) = client() {
                if let Ok(fresh_token) =
                    router::oauth_pool::ensure_fresh_gemini_token(http, &dir, &id, &auth).await
                {
                    if let Some(obj) = auth.as_object_mut() {
                        if obj.get("access_token").and_then(Value::as_str) != Some(&fresh_token) {
                            obj.insert("access_token".into(), json!(fresh_token));
                            obj.remove("expiry_date");
                        }
                    }
                }
            }
            let res = gemini(&auth).await?;
            if let Some(plan) = res["plan"].as_str().map(str::to_owned) {
                let save_dir = dir.clone();
                let save_id = id.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    update_live_plan(&save_dir, "gemini_cli", &save_id, &plan);
                })
                .await;
            }
            if let Some(min_left) = res["windows"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| w["used"].as_f64().map(|u| (100.0 - u).clamp(0.0, 100.0)))
                .reduce(f64::min)
            {
                router::oauth_pool::record_oauth_quota("gemini_cli", &id, min_left);
            }
            Ok(res)
        }
        Loaded::Remote(auth) => open_limits(&dir, &auth).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handles_zero_missing_and_invalid_model_quota() {
        let rows = gemini_rows(&json!({"buckets":[
            {"remainingFraction":0,"modelId":"a"},
            {"remainingFraction":0.82,"modelId":"b"},
            {"remainingAmount":"120"},
            {"modelId":"exhausted-proto3","resetTime":"2027-01-01T00:00:00Z"},
            {"remainingFraction":2},
            {}
        ]}));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["used"], 100.);
        assert_eq!(rows[1]["used"].as_f64().unwrap().round(), 18.);
        assert_eq!(rows[2]["remaining"], "120");
        assert!(rows[2]["used"].is_null());
        assert_eq!(rows[3]["group"], "exhausted-proto3");
        assert_eq!(rows[3]["used"], 100.);
    }
    #[test]
    fn key_balances() {
        let rows = openrouter_rows(
            &json!({"data":{"limit_remaining":2.5,"limit":10,"limit_reset":"weekly"}}),
        );
        assert_eq!(rows[0]["used"], 75.);
        assert!(openrouter_rows(&json!({"data":{"limit_remaining":null}})).is_empty());
        let rows = deepseek_rows(
            &json!({"balance_infos":[{"currency":"USD","total_balance":"12.50"},{"currency":"CNY","total_balance":"0"},{"currency":"USD","total_balance":"NaN"}]}),
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["remaining"], "12.50 USD");
    }
    #[test]
    fn go_windows() {
        let rows = go_rows(
            &json!({"usage":{"rolling":{"percent":0},"weekly":{"percent":100},"monthly":{"percent":43}}}),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2]["kind"], "monthly");
        assert!(go_rows(&json!({"usage":{"rolling":{"percent":-2}}})).is_empty());

        let legacy = go_rows(&json!({
            "rollingUsage": {"status": "rate-limited", "resetAt": "2027-01-01T00:00:00Z"}
        }));
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0]["used"], 100.0);
        assert_eq!(legacy[0]["resetIso"], "2027-01-01T00:00:00Z");
    }
    #[test]
    fn gemini_tier_extraction() {
        assert_eq!(
            gemini_plan(&json!({"paidTier":{"id":"standard-tier","name":"Pro"}})),
            Some("Pro")
        );
        assert_eq!(
            gemini_plan(&json!({"currentTier":{"id":"free-tier"}})),
            Some("Free")
        );
        assert_eq!(
            gemini_plan(
                &json!({"paidTier":{"name":"Google AI Ultra"},"currentTier":{"id":"free-tier"}})
            ),
            Some("Ultra")
        );
        assert_eq!(gemini_plan(&json!({})), None);
    }
    #[tokio::test]
    async fn unknown_providers_do_not_send_credentials() {
        let v = open_limits(
            Path::new("."),
            &json!({"other":{"key":"private"},"openai":{"type":"api","key":"private"}}),
        )
        .await
        .unwrap();
        assert_eq!(v["notes"].as_array().unwrap().len(), 2);
        assert!(!v.to_string().contains("private"));
    }
}
