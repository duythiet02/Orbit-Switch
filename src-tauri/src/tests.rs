use super::*;

#[test]
fn multi_model() {
    let mut p = sample();
    p.extra = vec!["m2".into(), "m2".into(), p.model.clone()];
    p.contexts.insert("m2".into(), 65536);
    let project = |app| {
        let files = config::project(app, &vec![None], Some(&p)).unwrap();
        serde_json::from_str::<Value>(files[0].as_ref().unwrap()).unwrap()
    };
    let agy = project("agy");
    assert_eq!(agy["models"]["list"].as_array().unwrap().len(), 2);
    assert_eq!(agy["models"]["list"][1]["maxTokens"], 65536);
    assert_eq!(
        project("open")["provider"]["orbit-1"]["models"]["m2"]["name"],
        "m2"
    );
}

#[test]
fn retention() {
    let d = tempfile::tempdir().unwrap();
    let paths = [d.path().join("cfg")];
    let file = d.path().join("a.undo");
    for i in 0..14 {
        commit(
            &file,
            &paths,
            &read(&paths).unwrap(),
            &vec![Some(i.to_string())],
        )
        .unwrap();
    }
    let u = load::<Undo>(&file).unwrap().unwrap();
    let current = read(&paths).unwrap();
    assert_eq!(u.history("agy").len(), 10);
    assert_eq!(
        u.version(&paths, &current, 9).unwrap(),
        vec![Some("3".into())]
    );
    assert!(u.version(&paths, &current, 10).is_err());
    assert!(u
        .version(&paths, &vec![Some("conflict".into())], 2)
        .is_err());
}

#[test]
fn quota_and_counts() {
    let data = json!({"command":{"data":{"groups":[{"buckets":[{"id":"5h","remaining_fraction":0.32}]}]}}});
    assert_eq!(tools::buckets(&data)[0]["left"].as_f64(), Some(32.));
    let d = tempfile::tempdir().unwrap();
    let dir = d
        .path()
        .join(".gemini/antigravity/brain/test/.system_generated/logs");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("transcript_full.jsonl"),
        json!({"type":"PLANNER_RESPONSE","status":"DONE","model":"m2","input_tokens":33,"output_tokens":4,"content":"sensitive"}).to_string(),
    )
    .unwrap();
    let report = tools::scan(d.path());
    assert_eq!(report["totals"]["m2"], json!([33, 4, 0, 0, 1]));
    assert!(!report.to_string().contains("sensitive"));
}

#[test]
fn mcp_and_skills() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let mcp_paths = tools::McpPaths {
        home: root,
        local: root,
        roaming: root,
        dir: root,
    };
    let call = |kind: &str, op: &str, name: &str, body: &str, rev: &str| {
        if kind == "mcp" {
            tools::mcp_at(mcp_paths, "agy", op, name, body, rev)
        } else {
            tools::library_at(
                &root.join(".gemini/config"),
                root,
                kind,
                op,
                name,
                body,
                rev,
            )
        }
    };
    for (kind, body) in [
        ("mcp", "https://example.org/mcp"),
        ("skills", "---\nname: demo\ndescription: test\n---\nHello"),
    ] {
        let list = || call(kind, "list", "", "", "").unwrap();
        let initial = list();
        let rev = initial["revision"].as_str().unwrap();
        assert!(call(kind, "add", "../bad", body, rev).is_err());
        call(kind, "add", "demo", body, rev).unwrap();
        let first = list();
        assert_eq!(first["items"][0]["disabled"], kind == "mcp");
        assert!(call(kind, "toggle", "demo", "", rev).is_err());
        call(
            kind,
            "toggle",
            "demo",
            "",
            first["revision"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(list()["items"][0]["disabled"], kind == "skills");
        if kind == "mcp" {
            call(kind, "undo", "", "", list()["revision"].as_str().unwrap()).unwrap();
            assert_eq!(list()["items"], first["items"]);
        } else {
            // Read, update, and remove skill
            let read_res = call("skills", "read", "demo", "", "").unwrap();
            assert!(read_res["content"].as_str().unwrap().contains("Hello"));
            assert_eq!(list()["items"][0]["description"], "test");
            let cur_rev = list()["revision"].as_str().unwrap().to_owned();
            call(
                "skills",
                "update",
                "demo",
                "---\nname: demo\ndescription: updated\n---\nWorld",
                &cur_rev,
            )
            .unwrap();
            assert_eq!(list()["items"][0]["description"], "updated");
            let cur_rev2 = list()["revision"].as_str().unwrap().to_owned();
            call("skills", "remove", "demo", "", &cur_rev2).unwrap();
            assert!(list()["items"].as_array().unwrap().is_empty());
        }
    }
}

#[test]
fn multi_scope_mcp_and_prompts() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let dir = d.path().join("orbit");
    fs::create_dir_all(&dir).unwrap();

    let paths = tools::McpPaths {
        home,
        local: home,
        roaming: home,
        dir: &dir,
    };
    // stdio MCP in Claude Code
    let l0 = tools::mcp_at(paths, "claude_code", "list", "", "", "").unwrap();
    let rev0 = l0["revision"].as_str().unwrap();
    let payload = json!({"transport": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."], "env": {"DEMO": "1"}}).to_string();
    tools::mcp_at(paths, "claude_code", "add", "fs", &payload, rev0).unwrap();
    let l1 = tools::mcp_at(paths, "claude_code", "list", "", "", "").unwrap();
    assert_eq!(l1["items"][0]["transport"], "stdio");
    assert_eq!(l1["items"][0]["name"], "fs");

    // TOML MCP in Codex
    let c0 = tools::mcp_at(paths, "codex", "list", "", "", "").unwrap();
    let crev0 = c0["revision"].as_str().unwrap();
    tools::mcp_at(
        paths,
        "codex",
        "add",
        "docs",
        "https://example.org/mcp",
        crev0,
    )
    .unwrap();
    let c1 = tools::mcp_at(paths, "codex", "list", "", "", "").unwrap();
    assert_eq!(c1["items"][0]["name"], "docs");
    assert_eq!(c1["items"][0]["disabled"], true);

    // HTTP MCP in Gemini CLI
    let g0 = tools::mcp_at(paths, "gemini_cli", "list", "", "", "").unwrap();
    tools::mcp_at(
        paths,
        "gemini_cli",
        "add",
        "gem",
        "https://example.org/mcp",
        g0["revision"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(
        tools::mcp_at(paths, "gemini_cli", "list", "", "", "").unwrap()["items"][0]["name"],
        "gem"
    );

    // Prompts list/save/undo
    let p0 = tools::prompts_at(home, &dir, "agy", "list", "", "").unwrap();
    let agy_item = p0["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["scope"] == "agy")
        .unwrap();
    let prev = agy_item["revision"].as_str().unwrap();
    tools::prompts_at(home, &dir, "agy", "save", "# Rules\nBe concise", prev).unwrap();
    let p1 = tools::prompts_at(home, &dir, "agy", "list", "", "").unwrap();
    let agy1 = p1["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["scope"] == "agy")
        .unwrap();
    assert!(agy1["content"].as_str().unwrap().contains("Be concise"));
    assert_eq!(agy1["undo"], true);
    tools::prompts_at(
        home,
        &dir,
        "agy",
        "undo",
        "",
        agy1["revision"].as_str().unwrap(),
    )
    .unwrap();
    let p2 = tools::prompts_at(home, &dir, "agy", "list", "", "").unwrap();
    let agy2 = p2["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["scope"] == "agy")
        .unwrap();
    assert_eq!(agy2["exists"], false);
}

#[test]
fn full_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let call = |a: &str, action: &str, id: Option<&str>, p: Option<Profile>, state: &Value| {
        execute(
            root,
            root,
            root,
            a,
            action,
            id.map(|s| s.into()),
            p,
            state["revision"].as_str().map(|s| s.into()),
        )
    };
    let read = |app: &str| call(app, "read", None, None, &Value::Null).unwrap();
    let initial = read("agy");
    let mut p = sample();
    p.id.clear();
    call("agy", "save", None, Some(p), &initial).unwrap();
    let s = read("agy");
    assert!(!s.to_string().contains("unit-test-key"));
    let id = s["profiles"][0]["id"].as_str();
    call("agy", "preview", id, None, &s).unwrap();
    assert_eq!(read("agy")["exists"], false);
    call("agy", "apply", id, None, &s).unwrap();
    let current = read("agy");
    assert_eq!(current["state"]["active"].as_str(), id);
    assert!(call("agy", "apply", Some("official"), None, &s).is_err());
    call("agy", "apply", Some("official"), None, &current).unwrap();
    assert_eq!(read("agy")["state"]["official"], true);
    call("agy", "apply", Some("undo"), None, &read("agy")).unwrap();
    assert_eq!(read("agy")["state"]["active"].as_str(), id);
    let mut edit: Profile = serde_json::from_value(s["profiles"][0].clone()).unwrap();
    edit.model = "changed".into();
    call("agy", "save", None, Some(edit), &read("agy")).unwrap();
    call("open", "apply", id, None, &read("open")).unwrap();
    let add = read("open");
    let key = add["state"]["ids"][0].as_str().unwrap();
    // Set default model in OpenCode
    call(
        "open",
        "apply",
        Some(&format!("set-model:{key}/changed")),
        None,
        &add,
    )
    .unwrap();
    assert_eq!(read("open")["state"]["model"], format!("{key}/changed"));
    // Detach blocked while default
    assert!(call(
        "open",
        "apply",
        Some(&format!("drop:{key}")),
        None,
        &read("open")
    )
    .is_err());
    // Revert via undo then detach cleanly
    call("open", "apply", Some("undo"), None, &read("open")).unwrap();
    let after_undo = read("open");
    call(
        "open",
        "apply",
        Some(&format!("drop:{key}")),
        None,
        &after_undo,
    )
    .unwrap();
    assert_eq!(read("open")["state"]["ids"], json!([]));
}

fn sample() -> Profile {
    Profile {
        id: "1".into(),
        extra: vec![],
        contexts: Default::default(),
        vendor: "Gemini".into(),
        name: "Test".into(),
        url: "https://generativelanguage.googleapis.com".into(),
        protocol: "genai".into(),
        key: "unit-test-key".into(),
        model: "gemini-test".into(),
        tier: String::new(),
        note: String::new(),
    }
}

#[test]
fn agy_roundtrip() {
    let old = vec![Some(r#"{"plugins":[1],"caCertPath":"a"}"#.into())];
    let new = config::project("agy", &old, Some(&sample())).unwrap();
    let s = config::status("agy", &new).unwrap();
    assert_eq!(s["model"], "gemini-test");
    assert_eq!(s["mode"], "direct");
    assert!(!s.to_string().contains("unit-test-key"));
    let g: Value = serde_json::from_str(new[0].as_ref().unwrap()).unwrap();
    assert_eq!(g["gateway"]["apiKey"], "");
    assert_eq!(
        g["gateway"]["customHeaders"]["x-goog-api-key"],
        "unit-test-key"
    );
    let off = config::project("agy", &new, None).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(off[0].as_ref().unwrap()).unwrap(),
        json!({"plugins":[1]})
    );
}

#[test]
fn claude_code_roundtrip() {
    let mut p = sample();
    p.vendor = "Anthropic".into();
    p.protocol = "anthropic".into();
    p.url = "https://api.example.com/v1".into();
    p.model = "claude-sonnet-4-6".into();
    let old = vec![Some(
        r#"{"theme":"dark","env":{"CUSTOM_FLAG":"keep"}}"#.into(),
    )];
    let new = config::project("claude_code", &old, Some(&p)).unwrap();
    let v: Value = serde_json::from_str(new[0].as_ref().unwrap()).unwrap();
    assert_eq!(v["theme"], "dark");
    assert_eq!(v["env"]["CUSTOM_FLAG"], "keep");
    assert_eq!(v["env"]["ANTHROPIC_BASE_URL"], "https://api.example.com");
    assert_eq!(v["env"]["ANTHROPIC_MODEL"], "claude-sonnet-4-6");
    let st = config::status("claude_code", &new).unwrap();
    assert_eq!(st["official"], false);
    assert_eq!(st["mode"], "direct");
    assert_eq!(st["model"], "claude-sonnet-4-6");
    let off = config::project("claude_code", &new, None).unwrap();
    let voff: Value = serde_json::from_str(off[0].as_ref().unwrap()).unwrap();
    assert_eq!(voff["env"]["CUSTOM_FLAG"], "keep");
    assert!(voff["env"].get("ANTHROPIC_BASE_URL").is_none());
    assert_eq!(
        config::status("claude_code", &off).unwrap()["official"],
        true
    );
}

#[test]
fn gemini_cli_roundtrip() {
    let mut p = sample();
    p.url = "https://proxy.example.com/v1beta".into();
    p.model = "gemini-2.5-pro".into();
    let old = vec![
        Some(r#"{"mcpServers":{"keep":{}}}"#.into()),
        Some("# comment\nOTHER_VAR=hello\n".into()),
    ];
    let new = config::project("gemini_cli", &old, Some(&p)).unwrap();
    let st = config::status("gemini_cli", &new).unwrap();
    assert_eq!(st["official"], false);
    assert_eq!(st["model"], "gemini-2.5-pro");
    let env_text = new[1].as_ref().unwrap();
    assert!(env_text.contains("# comment"));
    assert!(env_text.contains("OTHER_VAR=hello"));
    assert!(env_text.contains("GEMINI_API_KEY=unit-test-key"));
    assert!(env_text.contains("GOOGLE_GEMINI_BASE_URL=https://proxy.example.com"));
    let off = config::project("gemini_cli", &new, None).unwrap();
    assert_eq!(
        config::status("gemini_cli", &off).unwrap()["official"],
        true
    );
    let env_off = off[1].as_ref().unwrap();
    assert!(env_off.contains("# comment"));
    assert!(env_off.contains("OTHER_VAR=hello"));
    assert!(!env_off.contains("GEMINI_API_KEY"));
    let j_off: Value = serde_json::from_str(off[0].as_ref().unwrap()).unwrap();
    assert!(j_off["mcpServers"]["keep"].is_object());
}

#[test]
fn loopback_and_invalid() {
    assert!(config::project("agy", &vec![Some("broken".into())], None).is_err());
    assert!(config::project("codex", &vec![None], Some(&sample())).is_err());
    assert!(config::project("claude", &vec![None; 4], Some(&sample())).is_err());
    let mut p = sample();
    p.url = "http://x.test".into();
    assert!(validate(&p).is_err());
    // Loopback http with empty key is allowed (Ollama / LM Studio / 9Router)
    p.url = "http://127.0.0.1:11434/v1".into();
    p.key.clear();
    assert!(validate(&p).is_ok());
    p.url = "http://localhost:20128/v1".into();
    assert!(validate(&p).is_ok());
}

#[test]
fn jsonc_strip_works() {
    let raw = r#"{
        // comment line
        "model": "x/y", /* block */
        "provider": {
            "a": { "name": "http://keep-comment-inside" },
        },
    }"#;
    let parsed: Value = serde_json::from_str(&config::strip_jsonc(raw)).unwrap();
    assert_eq!(parsed["model"], "x/y");
    assert_eq!(
        parsed["provider"]["a"]["name"],
        "http://keep-comment-inside"
    );
}

#[test]
fn codex() {
    let mut p = sample();
    p.protocol = "responses".into();
    let new = config::project(
        "codex",
        &vec![Some("# keep\n[features]\nfoo = true".into())],
        Some(&p),
    )
    .unwrap();
    assert_eq!(
        config::status("codex", &new).unwrap()["label"],
        "orbit_direct"
    );
    let off = config::project("codex", &new, None).unwrap();
    let text = off[0].as_ref().unwrap();
    assert!(text.contains("# keep") && text.contains("foo") && !text.contains("unit-test-key"));
}

#[test]
fn desktop() {
    let mut p = sample();
    p.protocol = "anthropic".into();
    p.model = "claude-test".into();
    let new = config::project("claude", &vec![None; 4], Some(&p)).unwrap();
    assert_eq!(config::status("claude", &new).unwrap()["model"], p.model);
    let off = config::project("claude", &new, None).unwrap();
    assert_eq!(config::status("claude", &off).unwrap()["official"], true);
    assert!(off[0].is_none());
}

#[test]
fn additive() {
    let old = vec![Some(
        r#"{"provider":{"existing":{}},"model":"mine"}"#.into(),
    )];
    let new = config::project("open", &old, Some(&sample())).unwrap();
    let s = config::status("open", &new).unwrap();
    assert_eq!(s["model"], "mine");
    assert_eq!(s["ids"], json!(["existing", "orbit-1"]));
}

#[test]
fn undo_guard() {
    let t = tempfile::tempdir().unwrap();
    let paths = vec![t.path().join("a"), t.path().join("b")];
    let b = t.path().join("backup");
    let before = vec![Some("unit-test-key".into()), None];
    let after = vec![Some("second".into()), Some("b".into())];
    fs::write(&paths[0], "unit-test-key").unwrap();
    commit(&b, &paths, &before, &after).unwrap();
    assert!(!String::from_utf8_lossy(&fs::read(&b).unwrap()).contains("unit-test-key"));
    let u = load::<Undo>(&b).unwrap().unwrap();
    let orig = u.restore(&paths, &read(&paths).unwrap()).unwrap();
    assert!(u
        .restore(&paths, &vec![Some("external".into()), None])
        .is_err());
    commit(&b, &paths, &after, &orig).unwrap();
    assert_eq!(read(&paths).unwrap(), before);
    assert!(commit(&b, &paths, &after, &orig).is_err());
}

#[test]
fn bundle_export_import_roundtrip() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    let p = sample();
    save(&dir.join("profiles.dat"), &vec![p.clone()]).unwrap();

    // Redacted export omits API key
    let redacted = export_bundle_at(dir, false).unwrap();
    assert!(!redacted.contains("unit-test-key"));
    // Importing redacted over existing preserves stored key
    let res = import_bundle_at(dir, &redacted, false).unwrap();
    assert_eq!(res["updated"], 1);
    let stored: Vec<Profile> = load(&dir.join("profiles.dat")).unwrap().unwrap();
    assert_eq!(stored[0].key, "unit-test-key");

    // Full export imports cleanly into fresh dir
    let full = export_bundle_at(dir, true).unwrap();
    assert!(full.contains("unit-test-key"));
    let d2 = tempfile::tempdir().unwrap();
    let res2 = import_bundle_at(d2.path(), &full, true).unwrap();
    assert_eq!(res2["added"], 1);
    let stored2: Vec<Profile> = load(&d2.path().join("profiles.dat")).unwrap().unwrap();
    assert_eq!(stored2[0].key, "unit-test-key");
}

#[test]
fn accounts_codex_capture_and_quick_switch() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let dir = d.path().join("orbit");
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::create_dir_all(&dir).unwrap();

    // Account A live
    let auth_a =
        json!({"email": "alice@example.com", "tokens": {"access_token": "tok-alice-secret"}})
            .to_string();
    fs::write(home.join(".codex/auth.json"), &auth_a).unwrap();
    let cap_a =
        accounts::app_accounts_at(&home, &dir, "codex", "capture", "", "", "Default").unwrap();
    assert!(!cap_a.to_string().contains("tok-alice-secret"));
    assert_eq!(cap_a["active_label"], "alice@example.com");
    assert_eq!(cap_a["list"][0]["has_snapshot"], true);

    // Account B live -> capture B
    let auth_b = json!({"email": "bob@example.com", "tokens": {"access_token": "tok-bob-secret"}})
        .to_string();
    fs::write(home.join(".codex/auth.json"), &auth_b).unwrap();
    let cap_b =
        accounts::app_accounts_at(&home, &dir, "codex", "capture", "", "", "Profile 1").unwrap();
    assert!(!cap_b.to_string().contains("tok-bob-secret"));
    assert_eq!(cap_b["list"].as_array().unwrap().len(), 2);

    // Quick-switch back to Alice
    let sw = accounts::app_accounts_at(&home, &dir, "codex", "switch", "alice@example.com", "", "")
        .unwrap();
    assert_eq!(sw["active_label"], "alice@example.com");
    assert_eq!(
        fs::read_to_string(home.join(".codex/auth.json")).unwrap(),
        auth_a
    );

    // Quick-switch back to Bob (auto-preserved!)
    let sw2 = accounts::app_accounts_at(&home, &dir, "codex", "switch", "bob@example.com", "", "")
        .unwrap();
    assert_eq!(sw2["active_label"], "bob@example.com");
    let op = |action: &str, id: &str| {
        accounts::app_accounts_at(&home, &dir, "codex", action, id, "", "")
    };
    assert!(op("remove", "bob@example.com").is_err());
    let removed = op("remove", "alice@example.com").unwrap();
    assert_eq!(removed["trash"][0]["label"], "alice@example.com");
    assert!(!removed.to_string().contains("tok-alice-secret"));
    assert!(op("switch", "alice@example.com").is_err());
    let restored = op("restore", "alice@example.com").unwrap();
    assert_eq!(restored["trash"], json!([]));
    assert!(op("restore", "alice@example.com").is_err());
    assert_eq!(restored["active_label"], "bob@example.com");
    assert_eq!(
        fs::read_to_string(home.join(".codex/auth.json")).unwrap(),
        auth_b
    );
}

#[test]
fn accounts_claude_code_preserves_settings() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let dir = d.path().join("orbit");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(&dir).unwrap();

    // User has custom mcpServers and projects in ~/.claude.json
    fs::write(
        home.join(".claude.json"),
        json!({
            "mcpServers": {"keep-me": {"command": "npx"}},
            "projects": {"D:/work": {"trust": true}},
            "oauthAccount": {"emailAddress": "a@claude.test"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        home.join(".claude/.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"secret-a"}}"#,
    )
    .unwrap();
    accounts::app_accounts_at(&home, &dir, "claude_code", "capture", "", "", "Default").unwrap();

    // Switch live file to account B
    fs::write(
        home.join(".claude.json"),
        json!({
            "mcpServers": {"keep-me": {"command": "npx"}},
            "projects": {"D:/work": {"trust": true}},
            "oauthAccount": {"emailAddress": "b@claude.test"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        home.join(".claude/.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"secret-b"}}"#,
    )
    .unwrap();
    accounts::app_accounts_at(&home, &dir, "claude_code", "capture", "", "", "Profile 1").unwrap();

    // Switch back to A -> must keep mcpServers & projects intact!
    let res = accounts::app_accounts_at(
        &home,
        &dir,
        "claude_code",
        "switch",
        "a@claude.test",
        "",
        "",
    )
    .unwrap();
    assert_eq!(res["active_label"], "a@claude.test");
    assert!(!res.to_string().contains("secret-a"));
    let cfg: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
    assert_eq!(cfg["mcpServers"]["keep-me"]["command"], "npx");
    assert_eq!(cfg["projects"]["D:/work"]["trust"], true);
    assert_eq!(cfg["oauthAccount"]["emailAddress"], "a@claude.test");
}

#[test]
fn accounts_gemini_cli_and_opencode_switch() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let dir = d.path().join("orbit");
    fs::create_dir_all(home.join(".gemini")).unwrap();
    fs::create_dir_all(home.join(".local/share/opencode")).unwrap();
    fs::create_dir_all(&dir).unwrap();

    // Gemini CLI
    fs::write(home.join(".gemini/oauth_creds.json"), r#"{"token":"g1"}"#).unwrap();
    fs::write(
        home.join(".gemini/google_accounts.json"),
        r#"{"active":"g1@example.com"}"#,
    )
    .unwrap();
    accounts::app_accounts_at(&home, &dir, "gemini_cli", "capture", "", "", "Default").unwrap();
    fs::write(home.join(".gemini/oauth_creds.json"), r#"{"token":"g2"}"#).unwrap();
    fs::write(
        home.join(".gemini/google_accounts.json"),
        r#"{"active":"g2@example.com"}"#,
    )
    .unwrap();
    accounts::app_accounts_at(&home, &dir, "gemini_cli", "capture", "", "", "Profile 1").unwrap();
    let gsw = accounts::app_accounts_at(
        &home,
        &dir,
        "gemini_cli",
        "switch",
        "g1@example.com",
        "",
        "",
    )
    .unwrap();
    assert_eq!(gsw["active_label"], "g1@example.com");
    assert!(fs::read_to_string(home.join(".gemini/oauth_creds.json"))
        .unwrap()
        .contains("g1"));

    let valid_book = accounts::read_book(&dir).unwrap();
    fs::write(home.join(".gemini/oauth_creds.json"), "{broken").unwrap();
    accounts::app_accounts_at(&home, &dir, "gemini_cli", "read", "", "", "").unwrap();
    assert!(accounts::app_accounts_at(&home, &dir, "gemini_cli", "capture", "", "", "").is_err());
    assert_eq!(
        accounts::read_book(&dir).unwrap().apps["gemini_cli"][0].files,
        valid_book.apps["gemini_cli"][0].files
    );

    // OpenCode
    fs::write(
        home.join(".local/share/opencode/auth.json"),
        r#"{"openai":{"key":"oc1"}}"#,
    )
    .unwrap();
    accounts::app_accounts_at(&home, &dir, "open", "capture", "work", "Work", "Default").unwrap();
    fs::write(
        home.join(".local/share/opencode/auth.json"),
        r#"{"anthropic":{"key":"oc2"}}"#,
    )
    .unwrap();
    let osw = accounts::app_accounts_at(&home, &dir, "open", "switch", "work", "", "").unwrap();
    assert!(
        fs::read_to_string(home.join(".local/share/opencode/auth.json"))
            .unwrap()
            .contains("oc1")
    );
    assert!(!osw.to_string().contains("oc1"));
}

#[test]
fn accounts_oauth_url_allowlist() {
    assert!(accounts::extract_allowed_url(
        "codex",
        "Open https://auth.openai.com/oauth/authorize?x=1"
    )
    .is_some());
    assert!(
        accounts::extract_allowed_url("codex", "Phish https://auth.openai.com.evil.test/")
            .is_none()
    );
    assert!(accounts::extract_allowed_url(
        "claude_code",
        "Visit https://claude.ai/oauth/authorize?code=1"
    )
    .is_some());
    assert!(accounts::extract_allowed_url("claude_code", "Bad https://evil.test/login").is_none());
    assert!(accounts::extract_allowed_url(
        "gemini_cli",
        "Go https://accounts.google.com/o/oauth2/auth"
    )
    .is_some());
    assert!(accounts::extract_allowed_url(
        "gemini_cli",
        "Bad http://accounts.google.com/o/oauth2/auth"
    )
    .is_none());
}

#[test]
fn account_plan_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let call =
        |op, id, label| accounts::app_accounts_at(&home, dir.path(), "codex", op, id, label, "");
    let created = call("save_card", "", "test").unwrap();
    let id = created["list"][0]["id"].as_str().unwrap();
    assert!(call("set_plan", "missing", "Pro").is_err());
    assert!(call("set_plan", id, "admin").is_err());
    call("set_plan", id, "Plus").unwrap();
    let saved = call("read", "", "").unwrap();
    assert_eq!(saved["list"][0]["manual_plan"], "Plus");
    assert!(saved["list"][0]["detected_plan"].is_null());
    assert_eq!(
        call("set_plan", id, "").unwrap()["list"][0]["manual_plan"],
        ""
    );
    let mut usage = json!({"groups":[{"buckets":[{"remaining_fraction":1.0}]}]});
    assert!(tools::buckets(&usage)[0]["subscription"].is_null());
    usage["plan"] = json!("Google AI Ultra");
    assert_eq!(tools::buckets(&usage)[0]["subscription"], "Ultra");
}

#[test]
fn local_subscription_labels_are_sanitized() {
    use base64::Engine;
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let dir = d.path().join("orbit");
    for path in [home.join(".codex"), home.join(".claude"), dir.clone()] {
        fs::create_dir_all(path).unwrap();
    }
    for tier in ["plus", "pro", "free"] {
        let mut claims = json!({"email":"account@example.com"});
        if tier == "free" {
            claims["chatgpt_plan_type"] = json!(tier);
        } else {
            claims["https://api.openai.com/auth"] = json!({"chatgpt_plan_type":tier});
        }
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        let auth = json!({"tokens":{"id_token":format!("header.{payload}.private")}});
        fs::write(home.join(".codex/auth.json"), auth.to_string()).unwrap();
        assert_eq!(accounts::detect_live(&home, "codex").2, tier);
        let data =
            accounts::app_accounts_at(&home, &dir, "codex", "capture", "", "", "Default").unwrap();
        assert_eq!(data["list"][0]["plan"], tier);
        assert!(!data.to_string().contains(&payload));
        assert!(!data.to_string().contains("id_token"));
    }
    for tier in ["pro", "max"] {
        let creds = json!({"claudeAiOauth":{"subscriptionType":tier}});
        fs::write(home.join(".claude/.credentials.json"), creds.to_string()).unwrap();
        assert_eq!(accounts::detect_live(&home, "claude_code").2, tier);
    }
    fs::write(home.join(".claude/.credentials.json"), "{}").unwrap();
    fs::write(home.join(".claude.json"),json!({"oauthAccount":{"emailAddress":"a@example.com","organizationType":"claude_team","hasExtraUsageEnabled":true}}).to_string()).unwrap();
    assert_eq!(accounts::detect_live(&home, "claude_code").2, "team");
}

#[test]
fn claude_desktop_base_prefers_roaming_and_detects_msix() {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("local");
    let roaming = tmp.path().join("roaming");
    let msix = local.join("Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming");
    assert_eq!(config::claude_desktop_base(&local, &roaming), roaming);
    fs::create_dir_all(msix.join("Claude")).unwrap();
    fs::write(msix.join("Claude/claude_desktop_config.json"), "{}").unwrap();
    assert_eq!(config::claude_desktop_base(&local, &roaming), msix);
    fs::create_dir_all(roaming.join("Claude")).unwrap();
    fs::write(roaming.join("Claude/claude_desktop_config.json"), "{}").unwrap();
    assert_eq!(config::claude_desktop_base(&local, &roaming), roaming);
}

#[test]
fn bom_and_env_dedup_and_quoting() {
    assert!(config::toml(&Some("\u{feff}model = \"gpt-5\"\n".into())).is_ok());
    let env_raw = Some("\u{feff}GEMINI_API_KEY=old1\nGEMINI_API_KEY=old2\nOTHER=1\n".into());
    assert_eq!(
        config::parse_env(&env_raw)
            .get("GEMINI_API_KEY")
            .map(String::as_str),
        Some("old2")
    );
    let updated = config::upsert_env(
        &env_raw,
        &[("GEMINI_API_KEY", Some("val with space #hash"))],
    )
    .unwrap();
    assert_eq!(
        updated.matches("GEMINI_API_KEY=").count(),
        1,
        "duplicate key should be collapsed: {updated}"
    );
    assert!(updated.contains("GEMINI_API_KEY=\"val with space #hash\""));
}

#[test]
fn same_origin_and_profile_id_guards() {
    assert!(same_origin(
        "https://api.example.com/v1",
        "https://api.example.com/v1beta"
    ));
    assert!(!same_origin(
        "https://api.example.com/v1",
        "https://evil.example.com/v1"
    ));
    assert!(!same_origin(
        "https://api.example.com",
        "http://api.example.com"
    ));
    assert!(!valid_profile_id("router"));
    assert!(!valid_profile_id("exit"));
    assert!(!valid_profile_id("short"));
    assert!(valid_profile_id(&uuid::Uuid::new_v4().simple().to_string()));
}

#[test]
fn commit_restores_previous_undo_on_write_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let f1 = tmp.path().join("one.json");
    let f2 = tmp.path().join("two.json");
    let backup = tmp.path().join("app.undo");
    fs::write(&f1, "a0").unwrap();
    fs::write(&f2, "b0").unwrap();
    let paths = vec![f1.clone(), f2.clone()];
    // First successful commit establishes baseline .undo
    let s0 = read(&paths).unwrap();
    let s1 = vec![Some("a1".into()), Some("b1".into())];
    commit(&backup, &paths, &s0, &s1).unwrap();
    let prev_backup = fs::read(&backup).unwrap();
    // Simulate external change on f2 so commit fails after writing f1
    fs::write(&f2, "external").unwrap();
    let s2 = vec![Some("a2".into()), Some("b2".into())];
    assert!(commit(&backup, &paths, &s1, &s2).is_err());
    assert_eq!(fs::read_to_string(&f1).unwrap(), "a1");
    assert_eq!(fs::read_to_string(&f2).unwrap(), "external");
    assert_eq!(fs::read(&backup).unwrap(), prev_backup);
}
