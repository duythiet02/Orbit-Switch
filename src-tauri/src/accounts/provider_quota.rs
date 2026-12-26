use super::*;

const NETWORK: &str = "Không đọc được hạn mức. Kiểm tra kết nối và thử lại.";
const AUTH: &str = "Phiên hết hạn hoặc không có quyền xem hạn mức. Hãy đăng nhập lại.";
const UNSUPPORTED: &str = "Nhà cung cấp này không trả hạn mức qua Orbit.";
const NO_PROJECT: &str = "Chưa xác định được dự án. Hãy mở Gemini CLI để hoàn tất thiết lập.";
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

fn client() -> R<reqwest::Client> {
    reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| NETWORK.into())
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
    raw["buckets"].as_array().into_iter().flatten().filter_map(|b|{
        let used=b["remainingFraction"].as_f64().filter(|p|(0.0..=1.0).contains(p)).map(|p|(1.-p)*100.);
        let count=text(&b["remainingAmount"]).and_then(|s|s.parse::<u64>().ok()).or_else(||b["remainingAmount"].as_u64());
        if used.is_none() && count.is_none(){return None;}
        Some(json!({"kind":"model","group":text(&b["modelId"]).unwrap_or("Gemini"),
            "unit":text(&b["tokenType"]),"used":used,"remaining":count.map(|n|n.to_string()),"resetIso":text(&b["resetTime"])}))
    }).collect()
}

async fn gemini(auth: &Value) -> R<Value> {
    if auth["expiry_date"]
        .as_u64()
        .is_some_and(|v| v / 1000 <= unix_secs())
    {
        return Err(AUTH.into());
    }
    let token = text(&auth["access_token"]).ok_or(AUTH)?;
    let http = client()?;
    let info=request(http.post("https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist")
        .bearer_auth(token).json(&json!({"metadata":{"ideType":"IDE_UNSPECIFIED","platform":"PLATFORM_UNSPECIFIED","pluginType":"GEMINI"}}))).await?;
    let id = &info["cloudaicompanionProject"];
    let project = text(id).or_else(|| text(&id["id"])).ok_or(NO_PROJECT)?;
    let quota = request(
        http.post("https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota")
            .bearer_auth(token)
            .json(&json!({"project":project})),
    )
    .await?;
    Ok(json!({"windows":gemini_rows(&quota)}))
}

fn go_rows(raw: &Value) -> Vec<Value> {
    [("rolling",300),("weekly",10080),("monthly",0)].into_iter().filter_map(|(kind,minutes)|{
        let row=&raw["usage"][kind];
        let used=row["percent"].as_f64().filter(|n|(0.0..=100.0).contains(n))?;
        Some(json!({"kind":kind,"minutes":minutes,"group":"OpenCode Go","used":used,"resetIso":text(&row["resetsAt"])}))
    }).collect()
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
    let (url, parse): (&str, fn(&Value) -> Vec<Value>) = match id {
        "opencode-go" => ("https://opencode.ai/inference/go/v1/usage", go_rows),
        "deepseek" => ("https://api.deepseek.com/user/balance", deepseek_rows),
        "openrouter" => ("https://openrouter.ai/api/v1/key", openrouter_rows),
        _ => return Err(UNSUPPORTED.into()),
    };
    let key = text(&data["key"]).ok_or(AUTH)?;
    let raw = request(client()?.get(url).bearer_auth(key)).await?;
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
                let rows = value["windows"].as_array().ok_or(NETWORK)?;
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
    let book = read_book(&dir)?;
    let card = book
        .apps
        .get(&app)
        .and_then(|items| items.iter().find(|a| a.id == id))
        .ok_or(AUTH)?;
    let key = match app.as_str() {
        "claude" | "claude_code" => return claude_meter::limits(&dir, &book, card, &app),
        "gemini_cli" => "oauth_creds.json",
        "open" => "auth.json",
        _ => return Err(UNSUPPORTED.into()),
    };
    let raw = card.files.get(key).and_then(Option::as_deref).ok_or(AUTH)?;
    let auth = serde_json::from_str(raw).map_err(|_| AUTH)?;
    if app == "gemini_cli" {
        gemini(&auth).await
    } else {
        open_limits(&dir, &auth).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handles_zero_missing_and_invalid_model_quota() {
        let rows = gemini_rows(
            &json!({"buckets":[{"remainingFraction":0,"modelId":"a"},{"remainingFraction":0.82,"modelId":"b"},{"remainingAmount":"120"},{"remainingFraction":2},{}]}),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["used"], 100.);
        assert_eq!(rows[1]["used"].as_f64().unwrap().round(), 18.);
        assert_eq!(rows[2]["remaining"], "120");
        assert!(rows[2]["used"].is_null());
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
