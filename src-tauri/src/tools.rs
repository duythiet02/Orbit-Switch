use super::*;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader},
};
use toml_edit::{Array, Item, Table};

pub fn buckets(v: &Value) -> Vec<Value> {
    let mut rows = vec![];
    let data = v.pointer("/command/data").unwrap_or(v);
    let verified = [
        "plan_tier",
        "planTier",
        "paidTier",
        "paid_tier",
        "currentTier",
        "current_tier",
    ]
    .into_iter()
    .find_map(|key| {
        let tier = &data[key];
        [tier, &tier["name"], &tier["displayName"], &tier["id"]]
            .into_iter()
            .find_map(|v| accounts::plan_name(v.as_str()?))
    });
    let subscription = verified.or_else(|| {
        ["plan", "subscription_tier", "tier"]
            .iter()
            .find_map(|key| accounts::plan_name(data[*key].as_str()?))
    });
    if let Some(groups) = v
        .pointer("/command/data/groups")
        .or_else(|| v.get("groups"))
        .and_then(Value::as_array)
    {
        for g in groups {
            for b in g["buckets"].as_array().into_iter().flatten() {
                if let Some(n) = b["remaining_fraction"]
                    .as_f64()
                    .filter(|n| (0.0..=1.0).contains(n))
                {
                    rows.push(json!({
                        "group": g["name"].as_str(),
                        "subscription": subscription,
                        "verified_tier": verified,
                        "id": b["id"].as_str(),
                        "fraction": n,
                        "name": b["name"].as_str().or(b["id"].as_str()),
                        "window": b["window"].as_str(),
                        "left": (100. * n).round(),
                        "time": b["reset_time"].as_str(),
                    }));
                }
            }
        }
    }
    rows
}

pub async fn quota(exe: &Path, home: &Path) -> R<Vec<Value>> {
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(["usage", "--json"])
        .current_dir(home)
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());
    let out = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| "Quá thời gian chờ")?
        .map_err(|_| "Không chạy được agy")?;
    if !out.status.success() {
        return Err(
            "Không lấy được hạn mức. Kiểm tra phiên đăng nhập Google và phiên bản CLI.".into(),
        );
    }
    let items = buckets(&serde_json::from_slice(&out.stdout).map_err(|_| "CLI không trả JSON")?);
    if items.is_empty() {
        return Err("Không có hạn mức dạng phần trăm trong phản hồi CLI.".into());
    }
    Ok(items)
}

#[tauri::command]
pub fn library(
    kind: String,
    op: String,
    name: String,
    content: String,
    revision: String,
    scope: Option<String>,
) -> R<Value> {
    let home = folder("USERPROFILE")?;
    let local = folder("LOCALAPPDATA")?;
    let dir = local.join("OrbitDirect");
    fs::create_dir_all(&dir).map_err(|_| "Hãy mở lại Orbit")?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))
        .map_err(|_| "Hãy mở lại Orbit")?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "Orbit đang bận")?;
    let scope_id = scope.as_deref().unwrap_or("agy");
    if kind == "prompts" {
        return prompts_at(&home, &dir, scope_id, &op, &content, &revision);
    }
    if kind == "mcp" {
        return mcp_at(
            McpPaths {
                home: &home,
                local: &local,
                dir: &dir,
            },
            scope_id,
            &op,
            &name,
            &content,
            &revision,
        );
    }
    let root = home.join(".gemini/config");
    library_at(&root, &dir, &kind, &op, &name, &content, &revision)
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        && !matches!(
            n.to_ascii_lowercase().as_str(),
            "con" | "aux" | "nul" | "prn"
        )
}

fn validate_mcp_url(url_str: &str) -> R<()> {
    let u = reqwest::Url::parse(url_str).map_err(|_| "URL không hợp lệ")?;
    let ok_scheme = u.scheme() == "https" || (u.scheme() == "http" && is_loopback_host(&u));
    if !ok_scheme
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err(
            "URL MCP cần HTTPS (hoặc HTTP localhost) và không kèm thông tin đăng nhập/tham số."
                .into(),
        );
    }
    Ok(())
}

fn parse_mcp_entry(content: &str, scope: &str) -> R<Value> {
    let trimmed = content.trim();
    if trimmed.starts_with('{') {
        let v: Value = serde_json::from_str(trimmed).map_err(|_| "Cấu hình MCP không hợp lệ")?;
        let transport = v["transport"].as_str().unwrap_or("http");
        match transport {
            "stdio" => {
                let command = v["command"].as_str().unwrap_or("").trim();
                if command.is_empty() || command.contains(['\r', '\n']) {
                    return Err("Cần nhập lệnh khởi chạy (command) hợp lệ cho MCP stdio.".into());
                }
                let args: Vec<String> = v["args"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut entry = json!({"command": command, "args": args});
                if let Some(env_obj) = v["env"].as_object() {
                    let clean_env: serde_json::Map<String, Value> = env_obj
                        .iter()
                        .filter(|(k, _)| !k.trim().is_empty())
                        .map(|(k, val)| (k.trim().to_owned(), json!(val.as_str().unwrap_or(""))))
                        .collect();
                    if !clean_env.is_empty() {
                        entry["env"] = Value::Object(clean_env);
                    }
                }
                if scope == "agy" {
                    entry["disabled"] = json!(true);
                }
                Ok(entry)
            }
            "sse" | "http" => {
                let url = v["url"].as_str().unwrap_or("").trim();
                validate_mcp_url(url)?;
                let mut entry = match scope {
                    "agy" => json!({"serverUrl": url, "disabled": true}),
                    "gemini_cli" => {
                        if transport == "sse" {
                            json!({"url": url})
                        } else {
                            json!({"httpUrl": url})
                        }
                    }
                    _ => json!({"type": transport, "url": url}),
                };
                if scope == "agy" && transport == "sse" {
                    entry["type"] = json!("sse");
                }
                Ok(entry)
            }
            _ => Err("Loại kết nối MCP không hợp lệ.".into()),
        }
    } else {
        validate_mcp_url(trimmed)?;
        Ok(match scope {
            "agy" => json!({"serverUrl": trimmed, "disabled": true}),
            "gemini_cli" => json!({"httpUrl": trimmed}),
            _ => json!({"type": "http", "url": trimmed}),
        })
    }
}

fn summarize_mcp_json(name: &str, item: &Value) -> Value {
    let disabled = item["disabled"] == true;
    if let Some(cmd) = item["command"].as_str() {
        let args = item["args"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let summary = if args.is_empty() {
            cmd.to_owned()
        } else {
            format!("{cmd} {args}")
        };
        json!({"name": name, "disabled": disabled, "transport": "stdio", "summary": summary})
    } else {
        let url = item["serverUrl"]
            .as_str()
            .or_else(|| item["httpUrl"].as_str())
            .or_else(|| item["url"].as_str())
            .unwrap_or("");
        let transport = item["type"].as_str().unwrap_or(
            if item["url"].is_string() && item["httpUrl"].is_null() {
                "sse"
            } else {
                "http"
            },
        );
        json!({"name": name, "disabled": disabled, "transport": transport, "summary": url})
    }
}

fn mcp_path(home: &Path, local: &Path, scope: &str) -> R<(PathBuf, &'static str)> {
    Ok(match scope {
        "agy" => (home.join(".gemini/config/mcp_config.json"), "json"),
        "claude_code" => (home.join(".claude.json"), "json"),
        "claude_desktop" => (config::claude_desktop_config_path(local), "json"),
        "gemini_cli" => (home.join(".gemini/settings.json"), "json"),
        "codex" => (home.join(".codex/config.toml"), "toml"),
        _ => return Err("Phạm vi MCP không hợp lệ".into()),
    })
}

#[derive(Clone, Copy)]
pub struct McpPaths<'a> {
    pub home: &'a Path,
    pub local: &'a Path,
    pub dir: &'a Path,
}

pub fn mcp_at(
    paths: McpPaths<'_>,
    scope: &str,
    op: &str,
    name: &str,
    content: &str,
    revision: &str,
) -> R<Value> {
    let McpPaths { home, local, dir } = paths;
    let (target_path, fmt) = mcp_path(home, local, scope)?;
    if target_path.parent().is_some_and(|p| p.is_symlink()) {
        return Err("Không hỗ trợ thư mục liên kết".into());
    }
    let paths = [target_path.clone()];
    let old = read(&paths)?;
    let backup_name = if scope == "agy" {
        "mcp.undo".to_owned()
    } else {
        format!("mcp-{scope}.undo")
    };
    let backup = dir.join(backup_name);

    if fmt == "toml" {
        let mut doc = config::toml(&old[0])?;
        if op == "list" {
            let mut items = vec![];
            if let Some(tbl) = doc.get("mcp_servers").and_then(|i| i.as_table()) {
                for (n, v) in tbl.iter() {
                    if let Some(st) = v.as_table() {
                        let enabled = st.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
                        let summary = if let Some(cmd) = st.get("command").and_then(|x| x.as_str())
                        {
                            cmd.to_owned()
                        } else {
                            st.get("url")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_owned()
                        };
                        let transport = if st.get("command").is_some() {
                            "stdio"
                        } else {
                            "http"
                        };
                        items.push(json!({"name": n, "disabled": !enabled, "transport": transport, "summary": summary}));
                    }
                }
            }
            return Ok(json!({
                "revision": hash(&old),
                "undo": backup.exists(),
                "path": target_path,
                "scope": scope,
                "items": items,
            }));
        }
        if hash(&old) != revision {
            return Err("Danh sách đã thay đổi. Hãy tải lại.".into());
        }
        match op {
            "undo" => {
                let restored = load::<Undo>(&backup)?
                    .ok_or("Chưa có sao lưu")?
                    .restore(&paths, &old)?;
                commit(&backup, &paths, &old, &restored)?;
                return Ok(Value::Null);
            }
            "add" => {
                if !valid_name(name) {
                    return Err("Tên chỉ gồm chữ không dấu, số, - hoặc _.".into());
                }
                let parsed = parse_mcp_entry(content, scope)?;
                if !doc.contains_key("mcp_servers") {
                    doc["mcp_servers"] = Item::Table(Table::new());
                }
                let servers = doc["mcp_servers"]
                    .as_table_mut()
                    .ok_or("Mục mcp_servers trong TOML không hợp lệ")?;
                if servers.contains_key(name) {
                    return Err("Tên MCP đã tồn tại.".into());
                }
                let mut t = Table::new();
                if let Some(cmd) = parsed["command"].as_str() {
                    t["command"] = toml_edit::value(cmd);
                    if let Some(arr) = parsed["args"].as_array() {
                        let mut a = Array::new();
                        for s in arr.iter().filter_map(Value::as_str) {
                            a.push(s);
                        }
                        t["args"] = toml_edit::value(a);
                    }
                    if let Some(env_obj) = parsed["env"].as_object() {
                        let mut et = Table::new();
                        for (k, v) in env_obj {
                            et[k] = toml_edit::value(v.as_str().unwrap_or(""));
                        }
                        t["env"] = Item::Table(et);
                    }
                } else if let Some(url) = parsed["url"].as_str() {
                    t["url"] = toml_edit::value(url);
                }
                t["enabled"] = toml_edit::value(false);
                servers[name] = Item::Table(t);
            }
            "toggle" => {
                let st = doc
                    .get_mut("mcp_servers")
                    .and_then(|i| i.as_table_mut())
                    .and_then(|t| t.get_mut(name))
                    .and_then(|i| i.as_table_mut())
                    .ok_or("Không tìm thấy MCP này")?;
                let enabled = st.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
                st["enabled"] = toml_edit::value(!enabled);
            }
            "remove" => {
                let removed = doc
                    .get_mut("mcp_servers")
                    .and_then(|i| i.as_table_mut())
                    .and_then(|t| t.remove(name));
                if removed.is_none() {
                    return Err("Không có MCP này".into());
                }
            }
            _ => return Err("Thao tác không hợp lệ".into()),
        }
        commit(&backup, &paths, &old, &vec![Some(doc.to_string())])?;
        return Ok(Value::Null);
    }

    let raw = old[0]
        .as_deref()
        .unwrap_or("")
        .trim_start_matches('\u{feff}')
        .trim();
    let mut v: Value = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_str(raw).map_err(|_| "MCP không phải JSON chuẩn")?
    };
    let obj = v.as_object_mut().ok_or("MCP sai định dạng")?;
    let servers = obj
        .entry("mcpServers")
        .or_insert(json!({}))
        .as_object_mut()
        .ok_or("Danh sách MCP không hợp lệ")?;
    if op == "list" {
        return Ok(json!({
            "revision": hash(&old),
            "undo": backup.exists(),
            "path": target_path,
            "scope": scope,
            "items": servers.iter().map(|(n, x)| summarize_mcp_json(n, x)).collect::<Vec<_>>(),
        }));
    }
    if hash(&old) != revision {
        return Err("Danh sách đã thay đổi. Hãy tải lại.".into());
    }
    match op {
        "undo" => {
            let restored = load::<Undo>(&backup)?
                .ok_or("Chưa có sao lưu")?
                .restore(&paths, &old)?;
            commit(&backup, &paths, &old, &restored)?;
            return Ok(Value::Null);
        }
        "add" => {
            if !valid_name(name) || servers.contains_key(name) {
                return Err(
                    "Cần tên mới (chữ Latin không dấu, số, - hoặc _) chưa trùng lặp.".into(),
                );
            }
            let entry = parse_mcp_entry(content, scope)?;
            servers.insert(name.into(), entry);
        }
        "toggle" => {
            let item = servers
                .get_mut(name)
                .filter(|v| v.is_object())
                .ok_or("MCP không hợp lệ")?;
            item["disabled"] = json!(item["disabled"] != true);
        }
        "remove" => {
            servers.remove(name).ok_or("Không có MCP này")?;
        }
        _ => return Err("Thao tác không hợp lệ".into()),
    }
    commit(
        &backup,
        &paths,
        &old,
        &vec![Some(serde_json::to_string_pretty(&v).unwrap() + "\n")],
    )?;
    Ok(Value::Null)
}

fn parse_skill_description(text: &str) -> String {
    let trimmed = text.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("---") {
            for line in rest[..end].lines() {
                if let Some(val) = line.trim().strip_prefix("description:") {
                    let s = val.trim();
                    let unquoted = s
                        .strip_prefix('"')
                        .and_then(|x| x.strip_suffix('"'))
                        .or_else(|| s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
                        .unwrap_or(s);
                    return unquoted.chars().take(180).collect();
                }
            }
        }
    }
    String::new()
}

pub fn prompts_at(
    home: &Path,
    dir: &Path,
    scope: &str,
    op: &str,
    content: &str,
    revision: &str,
) -> R<Value> {
    let specs: &[(&str, &str, PathBuf)] = &[
        (
            "agy",
            "Antigravity / Gemini CLI (GEMINI.md)",
            home.join(".gemini/GEMINI.md"),
        ),
        (
            "claude_code",
            "Claude Code (CLAUDE.md)",
            home.join(".claude/CLAUDE.md"),
        ),
        ("codex", "Codex (AGENTS.md)", home.join(".codex/AGENTS.md")),
    ];
    if op == "list" {
        let mut items = vec![];
        for (id, label, path) in specs {
            let files = read(std::slice::from_ref(path))?;
            let text_val = files[0].clone().unwrap_or_default();
            let backup = dir.join(format!("prompt-{id}.undo"));
            items.push(json!({
                "scope": id,
                "label": label,
                "path": path,
                "exists": files[0].is_some(),
                "content": text_val,
                "bytes": text_val.len(),
                "undo": backup.exists(),
                "revision": hash(&files),
            }));
        }
        return Ok(json!({"items": items}));
    }
    let (_, _, path) = specs
        .iter()
        .find(|(id, _, _)| *id == scope)
        .ok_or("Tệp Prompt không hợp lệ")?;
    let paths = [path.clone()];
    let old = read(&paths)?;
    if hash(&old) != revision {
        return Err("Tệp Prompt đã thay đổi bên ngoài. Hãy tải lại trước khi lưu.".into());
    }
    let backup = dir.join(format!("prompt-{scope}.undo"));
    match op {
        "save" => {
            if content.len() > 512 * 1024 {
                return Err("Nội dung Prompt vượt quá giới hạn 512 KB.".into());
            }
            let normalized = if content.is_empty() {
                String::new()
            } else if content.ends_with('\n') {
                content.to_owned()
            } else {
                format!("{content}\n")
            };
            commit(&backup, &paths, &old, &vec![Some(normalized)])?;
            Ok(Value::Null)
        }
        "undo" => {
            let restored = load::<Undo>(&backup)?
                .ok_or("Chưa có bản sao lưu Prompt")?
                .restore(&paths, &old)?;
            commit(&backup, &paths, &old, &restored)?;
            Ok(Value::Null)
        }
        _ => Err("Thao tác Prompt không hợp lệ".into()),
    }
}

pub fn library_at(
    root: &Path,
    dir: &Path,
    kind: &str,
    op: &str,
    name: &str,
    content: &str,
    revision: &str,
) -> R<Value> {
    if root.is_symlink() {
        return Err("Không hỗ trợ thư mục liên kết".into());
    }
    if kind == "mcp" {
        let paths = [root.join("mcp_config.json")];
        let old = read(&paths)?;
        let backup = dir.join("mcp.undo");
        let raw = old[0]
            .as_deref()
            .unwrap_or("")
            .trim_start_matches('\u{feff}')
            .trim();
        let mut v: Value = if raw.is_empty() {
            json!({})
        } else {
            serde_json::from_str(raw).map_err(|_| "MCP không phải JSON chuẩn")?
        };
        let obj = v.as_object_mut().ok_or("MCP sai định dạng")?;
        let servers = obj
            .entry("mcpServers")
            .or_insert(json!({}))
            .as_object_mut()
            .ok_or("Danh sách MCP không hợp lệ")?;
        if op == "list" {
            return Ok(json!({
                "revision": hash(&old),
                "undo": backup.exists(),
                "path": paths[0],
                "items": servers.iter().map(|(n, x)| summarize_mcp_json(n, x)).collect::<Vec<_>>(),
            }));
        }
        if hash(&old) != revision {
            return Err("Danh sách đã thay đổi. Hãy tải lại.".into());
        }
        match op {
            "undo" => {
                let restored = load::<Undo>(&backup)?
                    .ok_or("Chưa có sao lưu")?
                    .restore(&paths, &old)?;
                commit(&backup, &paths, &old, &restored)?;
                return Ok(Value::Null);
            }
            "add" => {
                if !valid_name(name) || servers.contains_key(name) {
                    return Err(
                        "Cần tên mới (chữ Latin không dấu, số, - hoặc _) chưa trùng lặp.".into(),
                    );
                }
                let entry = parse_mcp_entry(content, "agy")?;
                servers.insert(name.into(), entry);
            }
            "toggle" => {
                let item = servers
                    .get_mut(name)
                    .filter(|v| v.is_object())
                    .ok_or("MCP không hợp lệ")?;
                item["disabled"] = json!(item["disabled"] != true);
            }
            "remove" => {
                servers.remove(name).ok_or("Không có MCP này")?;
            }
            _ => return Err("Thao tác không hợp lệ".into()),
        }
        commit(
            &backup,
            &paths,
            &old,
            &vec![Some(serde_json::to_string_pretty(&v).unwrap() + "\n")],
        )?;
        return Ok(Value::Null);
    }
    if kind != "skills" {
        return Err("Loại không hợp lệ".into());
    }
    let base = root.join("skills");
    let off = root.join("orbit-disabled-skills");
    let mut items = vec![];
    for (folder_path, disabled) in [(&base, false), (&off, true)] {
        if folder_path.is_symlink() {
            return Err("Thư mục là liên kết".into());
        }
        if !folder_path.exists() {
            continue;
        }
        for e in fs::read_dir(folder_path)
            .map_err(|_| "Không đọc được Skills")?
            .flatten()
        {
            let p = e.path();
            let n = e.file_name().to_string_lossy().into_owned();
            let skill_file = p.join("SKILL.md");
            if !p.is_symlink() && skill_file.is_file() {
                let desc = fs::read_to_string(&skill_file)
                    .ok()
                    .map(|t| parse_skill_description(&t))
                    .unwrap_or_default();
                items.push(json!({"name": n, "disabled": disabled, "description": desc}));
            }
        }
    }
    items.sort_by_key(|x| x["name"].as_str().unwrap_or("").to_ascii_lowercase());
    let stamp = hash(&items);
    if op == "list" {
        return Ok(json!({"items": items, "revision": stamp, "path": base}));
    }
    if !valid_name(name) {
        return Err("Tên cần dùng chữ Latin không dấu, số, - hoặc _.".into());
    }
    let active = base.join(name);
    let disabled = off.join(name);
    if active.is_symlink() || disabled.is_symlink() {
        return Err("Không thao tác với liên kết tượng trưng.".into());
    }
    if op == "read" {
        let target = if active.join("SKILL.md").is_file() {
            active.join("SKILL.md")
        } else if disabled.join("SKILL.md").is_file() {
            disabled.join("SKILL.md")
        } else {
            return Err("Không tìm thấy SKILL.md".into());
        };
        let raw = fs::read_to_string(&target).map_err(|_| "Không đọc được SKILL.md")?;
        return Ok(
            json!({"name": name, "content": raw, "revision": stamp, "disabled": !active.exists()}),
        );
    }
    if revision != stamp {
        return Err("Danh sách đã thay đổi. Hãy tải lại trước khi tiếp tục.".into());
    }
    if op == "add"
        && !active.exists()
        && !disabled.exists()
        && content.starts_with("---")
        && content.contains("description:")
        && content.len() <= 262144
    {
        fs::create_dir_all(&base).map_err(|_| "Không tạo được thư mục")?;
        fs::create_dir(&active).map_err(|_| "Tên đã tồn tại")?;
        fs::write(active.join("SKILL.md"), content).map_err(|_| "Không ghi được skill")?;
    } else if op == "update"
        && active.exists() != disabled.exists()
        && content.starts_with("---")
        && content.contains("description:")
        && content.len() <= 262144
    {
        let target = if active.exists() { active } else { disabled };
        let skill_file = target.join("SKILL.md");
        if !skill_file.is_file() {
            return Err("Không tìm thấy SKILL.md".into());
        }
        let mut tmp =
            tempfile::NamedTempFile::new_in(&target).map_err(|_| "Không tạo được file tạm")?;
        std::io::Write::write_all(&mut tmp, content.as_bytes())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| "Không ghi được skill")?;
        tmp.persist(&skill_file)
            .map_err(|_| "Không lưu được SKILL.md")?;
    } else if op == "toggle" && active.exists() != disabled.exists() {
        let (a, b) = if active.exists() {
            (active, disabled)
        } else {
            (disabled, active)
        };
        if !a.join("SKILL.md").is_file() {
            return Err("Không tìm thấy SKILL.md".into());
        }
        fs::create_dir_all(b.parent().unwrap())
            .and_then(|_| fs::rename(a, b))
            .map_err(|_| "Không di chuyển được skill")?;
    } else if op == "remove" && active.exists() != disabled.exists() {
        let target = if active.exists() { active } else { disabled };
        if !target.join("SKILL.md").is_file() {
            return Err("Không tìm thấy SKILL.md".into());
        }
        fs::remove_dir_all(&target).map_err(|_| "Không xóa được thư mục skill")?;
    } else {
        return Err(
            "Kiểm tra tên trùng hoặc nội dung SKILL.md (cần frontmatter --- và description:)"
                .into(),
        );
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn usage() -> R<Value> {
    let home = folder("USERPROFILE")?;
    tauri::async_runtime::spawn_blocking(move || scan(&home))
        .await
        .map_err(|_| "Không quét được nhật ký".to_owned())
}

pub fn scan(home: &Path) -> Value {
    let base = home.join(".gemini/antigravity/brain");
    let mut totals = BTreeMap::<String, [u64; 5]>::new();
    let mut files = 0;
    let mut skipped = 0;
    let mut seen = std::collections::HashSet::new();
    let mut db_files = 0;
    for d in fs::read_dir(home.join(".gemini/antigravity/conversations"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let file = d.path();
        if file.is_symlink() || file.extension().and_then(|s| s.to_str()) != Some("db") {
            continue;
        }
        let Ok(rows) = crate::counters::counters(&file) else {
            skipped += 1;
            continue;
        };
        if rows.is_empty() {
            continue;
        }
        seen.insert(file.file_stem().unwrap().to_owned());
        db_files += 1;
        for (id, nums) in rows {
            let row = totals.entry(id).or_default();
            for (i, n) in nums.iter().enumerate() {
                row[i] = row[i].saturating_add(*n);
            }
            row[4] += 1;
        }
    }
    for d in fs::read_dir(&base).into_iter().flatten().flatten() {
        if seen.contains(&d.file_name()) {
            continue;
        }
        let p = d
            .path()
            .join(".system_generated/logs/transcript_full.jsonl");
        if !p.is_file() {
            continue;
        }
        if !p
            .canonicalize()
            .is_ok_and(|v| base.canonicalize().is_ok_and(|b| v.starts_with(b)))
        {
            continue;
        }
        let Ok(f) = fs::File::open(p) else {
            skipped += 1;
            continue;
        };
        files += 1;
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if !line.contains("PLANNER_RESPONSE") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                skipped += 1;
                continue;
            };
            if v["type"] != "PLANNER_RESPONSE" || v["status"] != "DONE" {
                continue;
            }
            let nums = [
                "input_tokens",
                "output_tokens",
                "cache_read_tokens",
                "cache_write_tokens",
            ]
            .map(|k| v[k].as_u64().unwrap_or_default());
            if nums == [0; 4] {
                continue;
            }
            let row = totals
                .entry(v["model"].as_str().unwrap_or("Chưa rõ model").to_owned())
                .or_default();
            for (i, n) in nums.iter().enumerate() {
                row[i] = row[i].saturating_add(*n);
            }
            row[4] += 1;
        }
    }
    json!({"files": files + db_files, "db": db_files, "skipped": skipped, "totals": totals})
}
