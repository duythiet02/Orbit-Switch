use super::*;
use toml_edit::{value, DocumentMut, Table};

const CID: &str = "18b75231-1ec1-431e-b238-d067ef50091f";

pub fn claude_desktop_base(local: &Path, roaming: &Path) -> PathBuf {
    let msix = local.join("Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming");
    if roaming.join("Claude/claude_desktop_config.json").exists() {
        roaming.to_owned()
    } else if msix.join("Claude/claude_desktop_config.json").exists() {
        msix
    } else if local.join("Claude/claude_desktop_config.json").exists() {
        local.to_owned()
    } else {
        roaming.to_owned()
    }
}

pub fn paths(app: &str, home: &Path, local: &Path, roaming: &Path) -> R<Vec<PathBuf>> {
    Ok(match app {
        "agy" => vec![home.join(".gemini/config/config.json")],
        "claude_code" => vec![home.join(".claude/settings.json")],
        "codex" => vec![home.join(".codex/config.toml")],
        "gemini_cli" => vec![
            home.join(".gemini/settings.json"),
            home.join(".gemini/.env"),
        ],
        "claude" => {
            let base = claude_desktop_base(local, roaming);
            let lib = base.join("Claude-3p/configLibrary");
            vec![
                lib.join(format!("{CID}.json")),
                lib.join("_meta.json"),
                base.join("Claude-3p/claude_desktop_config.json"),
                base.join("Claude/claude_desktop_config.json"),
            ]
        }
        "open" => vec![home.join(".config/opencode/opencode.json")],
        _ => return Err("Ứng dụng không hợp lệ".into()),
    })
}

pub fn claude_desktop_config_path(local: &Path, roaming: &Path) -> PathBuf {
    claude_desktop_base(local, roaming).join("Claude/claude_desktop_config.json")
}

pub fn has_opencode_jsonc(home: &Path) -> bool {
    home.join(".config/opencode/opencode.jsonc").exists()
}

/// Strip `//` line comments, `/* ... */` block comments, and trailing commas
/// outside JSON string literals so JSONC files can be parsed safely for inspection.
pub fn strip_jsonc(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;
    while i < len {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < len && chars[i + 1] == '/' {
            i += 2;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < len && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        out.push(c);
        i += 1;
    }
    // Remove trailing commas before `}` or `]` outside strings
    let mut clean = String::with_capacity(out.len());
    let b: Vec<char> = out.chars().collect();
    let blen = b.len();
    let mut j = 0;
    in_str = false;
    escaped = false;
    while j < blen {
        let c = b[j];
        if in_str {
            clean.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            clean.push(c);
            j += 1;
            continue;
        }
        if c == ',' {
            let mut k = j + 1;
            while k < blen && b[k].is_whitespace() {
                k += 1;
            }
            if k < blen && (b[k] == '}' || b[k] == ']') {
                j += 1;
                continue;
            }
        }
        clean.push(c);
        j += 1;
    }
    clean
}

pub fn doc(f: &Option<String>) -> R<Value> {
    let raw = f.as_deref().unwrap_or("{}").trim_start_matches('\u{feff}');
    let trimmed = if raw.trim().is_empty() { "{}" } else { raw };
    let v: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => serde_json::from_str(&strip_jsonc(trimmed))
            .map_err(|_| "File không phải JSON chuẩn. Đã dừng để bảo toàn nội dung.")?,
    };
    if !v.is_object() {
        return Err("Cần một đối tượng JSON".into());
    }
    Ok(v)
}

pub fn text(v: Value) -> Option<String> {
    Some(serde_json::to_string_pretty(&v).unwrap() + "\n")
}

pub fn toml(f: &Option<String>) -> R<DocumentMut> {
    f.as_deref()
        .unwrap_or("")
        .trim_start_matches('\u{feff}')
        .parse()
        .map_err(|_| "Không đọc được TOML của Codex".into())
}

fn codex_provider(doc: &DocumentMut) -> R<&str> {
    match doc.get("model_provider") {
        None => Ok("openai"),
        Some(item) => item
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| "Không đọc được TOML của Codex".into()),
    }
}

pub fn codex_official(file: &Option<String>) -> R<bool> {
    Ok(codex_provider(&toml(file)?)? == "openai")
}

pub fn root(url: &str) -> &str {
    url.trim_end_matches('/')
        .strip_suffix("/v1")
        .unwrap_or(url.trim_end_matches('/'))
}

fn quote_env_value(v: &str) -> String {
    if v.chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\''))
    {
        let escaped = v.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        v.to_owned()
    }
}

pub fn parse_env(raw: &Option<String>) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    for line in raw
        .as_deref()
        .unwrap_or("")
        .trim_start_matches('\u{feff}')
        .lines()
    {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        if let Some((k, v)) = body.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                let val = v.trim();
                let unquoted = val
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                    .unwrap_or(val);
                map.insert(key.to_owned(), unquoted.to_owned());
            }
        }
    }
    map
}

pub fn upsert_env(raw: &Option<String>, updates: &[(&str, Option<&str>)]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let original_exists = raw.is_some();

    for line in raw
        .as_deref()
        .unwrap_or("")
        .trim_start_matches('\u{feff}')
        .lines()
    {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            lines.push(line.to_owned());
            continue;
        }
        let body = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        if let Some((k, _)) = body.split_once('=') {
            let key = k.trim();
            if let Some((_, val)) = updates.iter().find(|(uk, _)| *uk == key) {
                if seen.insert(key.to_owned()) {
                    if let Some(v) = val {
                        lines.push(format!("{key}={}", quote_env_value(v)));
                    }
                }
                continue;
            }
        }
        lines.push(line.to_owned());
    }

    for (key, val) in updates {
        if !seen.contains(*key) {
            if let Some(v) = val {
                lines.push(format!("{key}={}", quote_env_value(v)));
            }
        }
    }

    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }

    if lines.is_empty() {
        if original_exists {
            Some(String::new())
        } else {
            None
        }
    } else {
        Some(lines.join("\n") + "\n")
    }
}

fn is_loopback_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .is_some_and(|u| is_loopback_host(&u))
}

fn looks_like_router(url: &str, key_hint: &str) -> bool {
    is_loopback_url(url) && (key_hint.starts_with("orbit-local-") || key_hint == "orbit-router")
}

pub fn status(app: &str, f: &Files) -> R<Value> {
    if app == "codex" {
        let t = toml(&f[0])?;
        let id = codex_provider(&t)?;
        let official = id == "openai";
        let base_url = t
            .get("model_providers")
            .and_then(|mp| mp.get(id))
            .and_then(|p| p.get("base_url"))
            .and_then(|u| u.as_str())
            .unwrap_or("");
        let token = t
            .get("model_providers")
            .and_then(|mp| mp.get(id))
            .and_then(|p| p.get("experimental_bearer_token"))
            .and_then(|u| u.as_str())
            .unwrap_or("");
        let router = !official && looks_like_router(base_url, token);
        let mode = if official {
            "official"
        } else if router {
            "router"
        } else {
            "direct"
        };
        return Ok(json!({
            "label": if router { "Orbit Router" } else { id },
            "model": t.get("model").and_then(|s| s.as_str()),
            "official": official,
            "mode": mode,
        }));
    }
    if app == "gemini_cli" {
        let v = doc(&f[0])?;
        let env_map = parse_env(&f[1]);
        let selected = v["security"]["auth"]["selectedType"].as_str().unwrap_or("");
        let base_url = env_map
            .get("GOOGLE_GEMINI_BASE_URL")
            .map(String::as_str)
            .unwrap_or("");
        let key = env_map
            .get("GEMINI_API_KEY")
            .map(String::as_str)
            .unwrap_or("");
        let official = selected != "gemini-api-key" && key.is_empty();
        let router = !official && looks_like_router(base_url, key);
        let mode = if official {
            "official"
        } else if router {
            "router"
        } else {
            "direct"
        };
        let label = if official {
            "Google".to_owned()
        } else if router {
            "Orbit Router".to_owned()
        } else if !base_url.is_empty() {
            reqwest::Url::parse(base_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| "Gemini Gateway".into())
        } else {
            "Gemini API Key".to_owned()
        };
        let model = v["model"]["name"]
            .as_str()
            .or_else(|| env_map.get("GEMINI_MODEL").map(String::as_str));
        return Ok(json!({
            "label": label,
            "model": model,
            "official": official,
            "mode": mode,
        }));
    }
    let v = doc(&f[0])?;
    Ok(match app {
        "agy" => {
            let g = &v["gateway"];
            let url = g["url"].as_str().unwrap_or("");
            let key = g["apiKey"]
                .as_str()
                .or_else(|| g["customHeaders"]["x-goog-api-key"].as_str())
                .unwrap_or("");
            let official = url.is_empty() || g["enabled"] == false;
            let router = !official && looks_like_router(url, key);
            let mode = if official {
                "official"
            } else if router {
                "router"
            } else {
                "direct"
            };
            let label = if official {
                "Google".to_owned()
            } else if router {
                "Orbit Router".to_owned()
            } else {
                reqwest::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "Gateway".into())
            };
            json!({
                "label": label,
                "official": official,
                "mode": mode,
                "model": v["models"]["defaultModelId"],
                "protocol": g["wireProtocol"],
            })
        }
        "claude_code" => {
            let env = &v["env"];
            let url = env["ANTHROPIC_BASE_URL"].as_str().unwrap_or("");
            let token = env["ANTHROPIC_AUTH_TOKEN"]
                .as_str()
                .or_else(|| env["ANTHROPIC_API_KEY"].as_str())
                .unwrap_or("");
            let official = url.is_empty();
            let router = !official && looks_like_router(url, token);
            let mode = if official {
                "official"
            } else if router {
                "router"
            } else {
                "direct"
            };
            let label = if official {
                "Claude".to_owned()
            } else if router {
                "Orbit Router".to_owned()
            } else {
                reqwest::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "Gateway".into())
            };
            json!({
                "label": label,
                "official": official,
                "mode": mode,
                "model": env["ANTHROPIC_MODEL"],
            })
        }
        "claude" => {
            let official = doc(&f[3])?["deploymentMode"] != "3p";
            let ours = doc(&f[1])?["appliedId"] == CID;
            let url = v["inferenceGatewayBaseUrl"].as_str().unwrap_or("");
            let key = v["inferenceGatewayApiKey"].as_str().unwrap_or("");
            let router = !official && ours && looks_like_router(url, key);
            let mode = if official {
                "official"
            } else if router {
                "router"
            } else {
                "direct"
            };
            let model = &v["inferenceModels"][0];
            json!({
                "label": if official { "Claude" } else if router { "Orbit Router" } else if ours { "Orbit Gateway" } else { "Gateway" },
                "official": official,
                "mode": mode,
                "model": if ours && !official { model.as_str().or(model["name"].as_str()) } else { None },
            })
        }
        "open" => {
            let model_str = v["model"].as_str().unwrap_or("");
            let active = model_str
                .strip_prefix("orbit-")
                .and_then(|rest| rest.split_once('/').map(|(id, _)| id.to_owned()));
            let is_router = model_str.starts_with("orbit-router/");
            let ids: Vec<String> = v["provider"]
                .as_object()
                .map(|s| s.keys().cloned().collect())
                .unwrap_or_default();
            json!({
                "label": if is_router { "Orbit Router" } else { "OpenCode" },
                "model": v["model"],
                "ids": ids,
                "active": active,
                "mode": if is_router { "router" } else if active.is_some() { "direct" } else { "official" },
                "official": active.is_none() && !is_router,
            })
        }
        _ => return Err("Ứng dụng không hợp lệ".into()),
    })
}

pub fn detach(old: &Files, id: &str) -> R<Files> {
    let mut v = doc(&old[0])?;
    let valid_orbit_id = id == "orbit-router"
        || id
            .strip_prefix("orbit-")
            .is_some_and(|s| s.len() >= 14 && s.chars().all(|c| c.is_ascii_hexdigit()));
    if !valid_orbit_id {
        return Err("Chỉ gỡ được kết nối Orbit".into());
    }
    if ["model", "small_model"].iter().any(|k| {
        v[*k]
            .as_str()
            .is_some_and(|s| s.starts_with(&format!("{id}/")))
    }) {
        return Err("Hãy chọn model mặc định khác trong OpenCode trước khi gỡ.".into());
    }
    v["provider"]
        .as_object_mut()
        .and_then(|o| o.remove(id))
        .ok_or("Không tìm thấy kết nối")?;
    Ok(vec![text(v)])
}

pub fn set_opencode_model(old: &Files, full_model: &str) -> R<Files> {
    let mut v = doc(&old[0])?;
    let (prov, model_id) = full_model
        .split_once('/')
        .ok_or("Định dạng model OpenCode phải là <provider>/<model>")?;
    if prov.is_empty() || model_id.is_empty() {
        return Err("Định dạng model OpenCode không hợp lệ".into());
    }
    if v["provider"].get(prov).is_none() {
        return Err("Hãy thêm nhà cung cấp này vào OpenCode trước khi đặt mặc định.".into());
    }
    v["model"] = json!(full_model);
    Ok(vec![text(v)])
}

pub fn project(app: &str, old: &Files, p: Option<&Profile>) -> R<Files> {
    let mut next = old.clone();
    match app {
        "agy" => {
            let mut v = doc(&old[0])?;
            for k in ["gateway", "models", "caCertPath"] {
                v.as_object_mut().unwrap().remove(k);
            }
            if let Some(p) = p {
                if !matches!(p.protocol.as_str(), "genai" | "chat") {
                    return Err("Cần giao thức Gemini hoặc Chat Completions".into());
                }
                let google = p.protocol == "genai";
                let url = root(&p.url).trim_end_matches("/v1beta");
                let mut g = json!({
                    "enabled": true,
                    "url": url,
                    "wireProtocol": if google { "genai" } else { "openai" },
                    "apiKey": p.key,
                });
                if google {
                    g["customHeaders"] = json!({"x-goog-api-key": p.key});
                    if url == "https://generativelanguage.googleapis.com" {
                        g["apiKey"] = json!("");
                    }
                }
                v["gateway"] = g;
                let items = p
                    .ids()
                    .into_iter()
                    .map(|id| {
                        let mut item = json!({"modelId": id});
                        if let Some(n) = p.contexts.get(id) {
                            item["maxTokens"] = json!(n);
                        }
                        item
                    })
                    .collect::<Vec<_>>();
                v["models"] = json!({"defaultModelId": p.model, "list": items});
            }
            next[0] = text(v);
        }
        "claude_code" => {
            let mut v = doc(&old[0])?;
            let obj = v.as_object_mut().unwrap();
            if let Some(p) = p {
                if p.protocol != "anthropic" {
                    return Err("Claude Code yêu cầu giao thức Anthropic Messages.".into());
                }
                let env_obj = obj
                    .entry("env")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or("Trường env trong settings.json không phải object")?;
                env_obj.insert("ANTHROPIC_BASE_URL".into(), json!(root(&p.url)));
                if p.vendor == "Anthropic" {
                    env_obj.insert("ANTHROPIC_API_KEY".into(), json!(p.key));
                    env_obj.remove("ANTHROPIC_AUTH_TOKEN");
                } else {
                    env_obj.insert("ANTHROPIC_AUTH_TOKEN".into(), json!(p.key));
                    env_obj.remove("ANTHROPIC_API_KEY");
                }
                env_obj.insert("ANTHROPIC_MODEL".into(), json!(p.model));
            } else if let Some(env_obj) = obj.get_mut("env").and_then(Value::as_object_mut) {
                for k in [
                    "ANTHROPIC_BASE_URL",
                    "ANTHROPIC_AUTH_TOKEN",
                    "ANTHROPIC_API_KEY",
                    "ANTHROPIC_MODEL",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL",
                ] {
                    env_obj.remove(k);
                }
                if env_obj.is_empty() {
                    obj.remove("env");
                }
            }
            next[0] = text(v);
        }
        "gemini_cli" => {
            let mut v = doc(&old[0])?;
            if let Some(p) = p {
                if p.protocol != "genai" {
                    return Err("Gemini CLI yêu cầu giao thức Google Gemini.".into());
                }
                let obj = v.as_object_mut().unwrap();
                let sec = obj
                    .entry("security")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or("Trường security không hợp lệ")?;
                let auth = sec
                    .entry("auth")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or("Trường security.auth không hợp lệ")?;
                auth.insert("selectedType".into(), json!("gemini-api-key"));
                let model_obj = obj
                    .entry("model")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or("Trường model không hợp lệ")?;
                model_obj.insert("name".into(), json!(p.model));
                let base = root(&p.url).trim_end_matches("/v1beta");
                let custom_base = if base == "https://generativelanguage.googleapis.com" {
                    None
                } else {
                    Some(base)
                };
                next[1] = upsert_env(
                    &old[1],
                    &[
                        ("GEMINI_API_KEY", Some(p.key.as_str())),
                        ("GEMINI_MODEL", Some(p.model.as_str())),
                        ("GOOGLE_GEMINI_BASE_URL", custom_base),
                    ],
                );
            } else {
                let obj = v.as_object_mut().unwrap();
                if let Some(auth) = obj
                    .get_mut("security")
                    .and_then(|s| s.get_mut("auth"))
                    .and_then(Value::as_object_mut)
                {
                    auth.insert("selectedType".into(), json!("oauth-personal"));
                }
                if let Some(m) = obj.get_mut("model").and_then(Value::as_object_mut) {
                    m.remove("name");
                    if m.is_empty() {
                        obj.remove("model");
                    }
                }
                next[1] = upsert_env(
                    &old[1],
                    &[
                        ("GEMINI_API_KEY", None),
                        ("GOOGLE_GEMINI_BASE_URL", None),
                        ("GEMINI_MODEL", None),
                    ],
                );
            }
            next[0] = text(v);
        }
        "codex" => {
            let mut d = toml(&old[0])?;
            if let Some(p) = p {
                if p.protocol != "responses" && p.vendor != "OpenAI" {
                    return Err("Codex yêu cầu Responses API".into());
                }
                if !d.contains_key("model_providers") {
                    d["model_providers"] = toml_edit::Item::Table(Table::new());
                }
                let all = d["model_providers"]
                    .as_table_mut()
                    .ok_or("Định dạng model_providers chưa hỗ trợ")?;
                let mut t = Table::new();
                t["name"] = value(if p.vendor == "Orbit Router" {
                    "Orbit Router"
                } else {
                    "Orbit Direct"
                });
                t["base_url"] = value(&p.url);
                t["wire_api"] = value("responses");
                if !p.key.is_empty() {
                    t["experimental_bearer_token"] = value(&p.key);
                }
                all["orbit_direct"] = toml_edit::Item::Table(t);
                d["model_provider"] = value("orbit_direct");
                d["model"] = value(&p.model);
            } else {
                let provider = codex_provider(&d)?;
                let orbit = provider == "orbit_direct";
                if provider != "openai" {
                    // Clear the API model selection, but keep independent review settings.
                    if let Some(model) = d.get("model").and_then(|i| i.as_str()) {
                        if d.get("review_model").and_then(|i| i.as_str()) == Some(model) {
                            d.remove("review_model");
                        }
                    }
                    d.remove("model");
                    d.remove("model_provider");
                }
                if orbit {
                    if let Some(t) = d
                        .get_mut("model_providers")
                        .and_then(|i| i.as_table_like_mut())
                    {
                        t.remove("orbit_direct");
                    }
                }
            }
            next[0] = Some(d.to_string());
        }
        "claude" => {
            for i in [2, 3] {
                if p.is_none() && old[i].is_none() {
                    continue;
                }
                let mut d = doc(&old[i])?;
                d["deploymentMode"] = json!(if p.is_some() { "3p" } else { "1p" });
                next[i] = text(d);
            }
            let mut m = doc(&old[1])?;
            if let Some(p) = p {
                let allow_router = p.vendor == "Orbit Router";
                if p.protocol != "anthropic"
                    || (!allow_router && p.ids().iter().any(|id| !id.starts_with("claude-")))
                {
                    return Err(
                        "Claude Desktop cần model claude-… và API Anthropic Messages.".into(),
                    );
                }
                next[0] = text(json!({
                    "inferenceProvider": "gateway",
                    "inferenceGatewayAuthScheme": if p.vendor == "Anthropic" { "x-api-key" } else { "bearer" },
                    "inferenceGatewayBaseUrl": root(&p.url),
                    "inferenceGatewayApiKey": p.key,
                    "inferenceModels": p.ids(),
                }));
                if m.get("entries").is_none() {
                    m["entries"] = json!([]);
                }
                let a = m["entries"]
                    .as_array_mut()
                    .ok_or("Danh mục Claude không hợp lệ")?;
                a.retain(|v| v["id"] != CID);
                a.push(
                    json!({"id": CID, "name": if allow_router { "Orbit Router" } else { "Orbit" }}),
                );
                m["appliedId"] = json!(CID);
                next[1] = text(m);
            } else {
                next[0] = None;
                if let Some(a) = m["entries"].as_array_mut() {
                    a.retain(|v| v["id"] != CID);
                }
                if m["appliedId"] == CID {
                    m.as_object_mut().unwrap().remove("appliedId");
                }
                if old[1].is_some() {
                    next[1] = text(m);
                }
            }
        }
        "open" => {
            let p = p.ok_or("Chọn một nhà cung cấp")?;
            let mut v = doc(&old[0])?;
            if v.get("provider").is_none() {
                v["provider"] = json!({});
            }
            let providers = v["provider"]
                .as_object_mut()
                .ok_or("provider không phải object")?;
            let (npm, url) = match p.protocol.as_str() {
                "genai" => (
                    "@ai-sdk/google",
                    format!("{}/v1beta", root(&p.url).trim_end_matches("/v1beta")),
                ),
                "anthropic" => ("@ai-sdk/anthropic", format!("{}/v1", root(&p.url))),
                "responses" => ("@ai-sdk/openai", p.url.clone()),
                _ => ("@ai-sdk/openai-compatible", p.url.clone()),
            };
            let mut models = json!({});
            for id in p.ids() {
                models[id] = json!({"name": id});
            }
            let key_id = if p.id == "router" {
                "orbit-router".to_owned()
            } else {
                format!("orbit-{}", p.id)
            };
            providers.insert(
                key_id.clone(),
                json!({
                    "npm": npm,
                    "name": p.name,
                    "options": {"baseURL": url, "apiKey": p.key},
                    "models": models,
                }),
            );
            if p.id == "router" {
                v["model"] = json!(format!("{key_id}/{}", p.model));
            }
            next[0] = text(v);
        }
        _ => return Err("Ứng dụng không hợp lệ".into()),
    }
    Ok(next)
}
