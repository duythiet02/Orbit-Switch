//! Built-in Local Smart Router & Multi-Tier Failover Proxy.
//! Binds strictly to 127.0.0.1, requires local token auth, never logs secrets or payloads.
use super::*;
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::{
    body::{Frame, Incoming},
    header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE},
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::TokioIo;
use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::oneshot};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn generate_local_token() -> String {
    let seed = format!(
        "{}-{}",
        now_ms(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos()
    );
    let digest = format!("{:x}", Sha256::digest(seed.as_bytes()));
    format!("orbit-local-{}", &digest[..24])
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ComboStep {
    pub profile_id: String,
    #[serde(default)]
    pub model_override: String,
    #[serde(default = "default_step_tier")]
    pub tier: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_step_tier() -> String {
    "tier1".into()
}
fn default_true() -> bool {
    true
}
fn default_port() -> u16 {
    15721
}
fn default_active_combo() -> String {
    "default".into()
}
fn default_timeout() -> u64 {
    90
}
fn default_retries() -> u32 {
    1
}
fn default_cb_threshold() -> u32 {
    3
}
fn default_cb_cooldown() -> u64 {
    60
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Combo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub steps: Vec<ComboStep>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Scheduling {
    #[default]
    Ordered,
    Sticky,
    Balanced,
    Fastest,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RouterConfig {
    #[serde(default)]
    pub scheduling: Scheduling,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "generate_local_token")]
    pub token: String,
    #[serde(default = "default_active_combo")]
    pub active_combo: String,
    #[serde(default)]
    pub combos: Vec<Combo>,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    #[serde(default = "default_cb_threshold")]
    pub cb_threshold: u32,
    #[serde(default = "default_cb_cooldown")]
    pub cb_cooldown_secs: u64,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            port: default_port(),
            scheduling: Scheduling::Ordered,
            token: generate_local_token(),
            active_combo: default_active_combo(),
            combos: vec![Combo {
                id: "default".into(),
                name: "Mặc định · Tự động dự phòng".into(),
                steps: vec![],
            }],
            timeout_secs: default_timeout(),
            max_retries: default_retries(),
            cb_threshold: default_cb_threshold(),
            cb_cooldown_secs: default_cb_cooldown(),
        }
    }
}

pub fn load_config(dir: &Path) -> RouterConfig {
    let path = dir.join("router.dat");
    let mut cfg: RouterConfig = load(&path).ok().flatten().unwrap_or_default();
    if cfg.token.trim().is_empty() {
        cfg.token = generate_local_token();
    }
    if cfg.combos.is_empty() {
        cfg.combos.push(Combo {
            id: "default".into(),
            name: "Mặc định · Tự động dự phòng".into(),
            steps: vec![],
        });
    }
    if !cfg.combos.iter().any(|c| c.id == cfg.active_combo) {
        cfg.active_combo = cfg.combos[0].id.clone();
    }
    if cfg.port == 0 {
        cfg.port = default_port();
    }
    cfg
}

pub fn save_config(dir: &Path, cfg: &RouterConfig) -> R<()> {
    fs::create_dir_all(dir).map_err(|_| "Không tạo được thư mục Orbit")?;
    save(&dir.join("router.dat"), cfg)
}

#[derive(Serialize, Clone, Default)]
pub struct CircuitState {
    pub failures: u32,
    pub open_until_ms: u64,
    pub last_status: u16,
    pub last_error: String,
}

#[derive(Serialize, Clone)]
pub struct RequestLogEntry {
    pub id: u64,
    pub at_ms: u64,
    pub incoming_protocol: String,
    pub combo: String,
    pub provider_name: String,
    pub profile_id: String,
    pub model: String,
    pub status: u16,
    pub ms: u64,
    pub attempts: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub error: String,
}

pub struct RuntimeState {
    rotation: AtomicU64,
    pub config: RwLock<RouterConfig>,
    pub profiles: RwLock<Vec<Profile>>,
    pub circuits: Mutex<BTreeMap<String, CircuitState>>,
    pub logs: Mutex<VecDeque<RequestLogEntry>>,
    pub usage: Mutex<BTreeMap<String, [u64; 5]>>,
    pub log_seq: AtomicU64,
    pub running: AtomicBool,
    pub bound_port: AtomicU64,
    pub client: reqwest::Client,
}

impl RuntimeState {
    pub fn new(config: RouterConfig, profiles: Vec<Profile>) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        Self {
            config: RwLock::new(config),
            rotation: AtomicU64::new(0),
            profiles: RwLock::new(profiles),
            circuits: Mutex::new(BTreeMap::new()),
            logs: Mutex::new(VecDeque::with_capacity(200)),
            usage: Mutex::new(BTreeMap::new()),
            log_seq: AtomicU64::new(1),
            running: AtomicBool::new(false),
            bound_port: AtomicU64::new(0),
            client,
        }
    }

    fn record_log(&self, entry: RequestLogEntry) {
        let mut logs = self.logs.lock().unwrap();
        if logs.len() >= 200 {
            logs.pop_back();
        }
        logs.push_front(entry);
    }

    fn record_usage(
        &self,
        model: &str,
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
    ) {
        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
            return;
        }
        let mut map = self.usage.lock().unwrap();
        let key = if model.is_empty() { "unknown" } else { model };
        let row = map.entry(key.to_owned()).or_default();
        row[0] = row[0].saturating_add(input);
        row[1] = row[1].saturating_add(output);
        row[2] = row[2].saturating_add(cache_read);
        row[3] = row[3].saturating_add(cache_write);
        row[4] = row[4].saturating_add(1);
    }
}

pub struct RouterManager {
    pub state: Arc<RuntimeState>,
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
}

impl RouterManager {
    pub fn new() -> Self {
        let (cfg, profiles) = folder("LOCALAPPDATA")
            .ok()
            .map(|local| {
                let dir = local.join("OrbitDirect");
                let c = load_config(&dir);
                let p: Vec<Profile> = load(&dir.join("profiles.dat"))
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                (c, p)
            })
            .unwrap_or_else(|| (RouterConfig::default(), vec![]));
        Self {
            state: Arc::new(RuntimeState::new(cfg, profiles)),
            shutdown: Mutex::new(None),
        }
    }

    pub fn is_running(&self) -> bool {
        self.state.running.load(Ordering::SeqCst)
    }

    pub fn sync_profiles(&self, profiles: Vec<Profile>) {
        *self.state.profiles.write().unwrap() = profiles;
    }

    pub async fn start_on(
        &self,
        port_override: Option<u16>,
        profiles_override: Option<Vec<Profile>>,
    ) -> R<u16> {
        if self.is_running() {
            return Ok(self.state.bound_port.load(Ordering::SeqCst) as u16);
        }
        if let Some(p) = profiles_override {
            self.sync_profiles(p);
        }
        let port = port_override.unwrap_or_else(|| self.state.config.read().unwrap().port);
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let listener = TcpListener::bind(addr).await.map_err(|e| {
            format!("Không mở được cổng 127.0.0.1:{port} ({e}). Hãy thử cổng khác.")
        })?;
        let actual_port = listener
            .local_addr()
            .map_err(|_| "Không đọc được cổng")?
            .port();
        let (tx, mut rx) = oneshot::channel::<()>();
        *self.shutdown.lock().unwrap() = Some(tx);
        self.state
            .bound_port
            .store(actual_port as u64, Ordering::SeqCst);
        self.state.running.store(true, Ordering::SeqCst);

        let state = self.state.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => {
                        break;
                    }
                    accept = listener.accept() => {
                        let Ok((stream, _)) = accept else {
                            break;
                        };
                        let io = TokioIo::new(stream);
                        let st = state.clone();
                        tokio::spawn(async move {
                            let svc = service_fn(move |req| {
                                let st = st.clone();
                                async move { Ok::<_, Infallible>(handle_request(st, req).await) }
                            });
                            let _ = http1::Builder::new().serve_connection(io, svc).await;
                        });
                    }
                }
            }
            state.running.store(false, Ordering::SeqCst);
            state.bound_port.store(0, Ordering::SeqCst);
        });
        Ok(actual_port)
    }

    pub fn stop_sync(&self) {
        if let Some(tx) = self.shutdown.lock().unwrap().take() {
            let _ = tx.send(());
        }
        self.state.running.store(false, Ordering::SeqCst);
        self.state.bound_port.store(0, Ordering::SeqCst);
    }
}

type RespBody = BoxBody<Bytes, std::io::Error>;

fn full_resp(status: StatusCode, body: impl Into<Bytes>, content_type: &str) -> Response<RespBody> {
    let mut r = Response::new(
        Full::new(body.into())
            .map_err(|never| match never {})
            .boxed(),
    );
    *r.status_mut() = status;
    r.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_str(content_type).unwrap_or(HeaderValue::from_static("application/json")),
    );
    r
}

fn json_resp(status: StatusCode, val: Value) -> Response<RespBody> {
    full_resp(
        status,
        serde_json::to_vec(&val).unwrap_or_default(),
        "application/json; charset=utf-8",
    )
}

fn auth_ok(req: &Request<Incoming>, expected: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    if let Some(v) = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
    {
        if let Some(tok) = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("bearer "))
        {
            if tok.trim() == expected {
                return true;
            }
        }
    }
    if let Some(v) = req.headers().get("x-api-key").and_then(|h| h.to_str().ok()) {
        if v.trim() == expected {
            return true;
        }
    }
    if let Some(v) = req
        .headers()
        .get("x-goog-api-key")
        .and_then(|h| h.to_str().ok())
    {
        if v.trim() == expected {
            return true;
        }
    }
    if let Some(q) = req.uri().query() {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "key" && v == expected {
                    return true;
                }
            }
        }
    }
    false
}

#[derive(Clone)]
struct Candidate {
    profile: Profile,
    model: String,
}

fn resolve_candidates(state: &RuntimeState, requested_model: &str) -> (String, Vec<Candidate>) {
    let cfg = state.config.read().unwrap().clone();
    let profiles = state.profiles.read().unwrap().clone();

    let requested_combo = requested_model.strip_prefix("orbit/").or_else(|| {
        cfg.combos
            .iter()
            .find(|c| c.id == requested_model)
            .map(|c| c.id.as_str())
    });

    let combo = requested_combo
        .and_then(|id| cfg.combos.iter().find(|c| c.id == id))
        .or_else(|| cfg.combos.iter().find(|c| c.id == cfg.active_combo))
        .or_else(|| cfg.combos.first());

    let combo_id = combo
        .map(|c| c.id.clone())
        .unwrap_or_else(|| "default".into());
    let mut out = vec![];

    if let Some(c) = combo {
        for step in &c.steps {
            if !step.enabled {
                continue;
            }
            if let Some(p) = profiles.iter().find(|p| p.id == step.profile_id) {
                let model = if step.model_override.trim().is_empty() {
                    p.model.clone()
                } else {
                    step.model_override.trim().to_owned()
                };
                out.push(Candidate {
                    profile: p.clone(),
                    model,
                });
            }
        }
    }

    if out.is_empty() {
        let mut sorted = profiles;
        let rank = |t: &str| match t {
            "subscription" => 0,
            "cheap" => 1,
            "free" => 2,
            "local" => 3,
            _ => 1,
        };
        sorted.sort_by_key(|p| rank(&p.tier));
        for p in sorted {
            out.push(Candidate {
                model: p.model.clone(),
                profile: p,
            });
        }
    }

    let now = now_ms();
    let circuits = state.circuits.lock().unwrap();
    let mut ready = vec![];
    let mut cooling = vec![];
    for c in out {
        let open_until = circuits
            .get(&c.profile.id)
            .map(|st| st.open_until_ms)
            .unwrap_or(0);
        if now >= open_until {
            ready.push(c);
        } else {
            cooling.push((open_until, c));
        }
    }
    if ready.is_empty() && !cooling.is_empty() {
        cooling.retain(|(_, c)| {
            circuits
                .get(&c.profile.id)
                .is_none_or(|s| !matches!(s.last_status, 429 | 503))
        });
        cooling.sort_by_key(|(until, _)| *until);
        ready = cooling.into_iter().map(|(_, c)| c).collect();
    }
    (combo_id, ready)
}

fn schedule(state: &RuntimeState, candidates: &mut [Candidate], session: Option<&str>) {
    use std::hash::{Hash, Hasher};
    let count = candidates.len();
    if count < 2 {
        return;
    }
    let mode = state.config.read().unwrap().scheduling;
    match mode {
        Scheduling::Ordered => (),
        Scheduling::Balanced => {
            candidates.rotate_left(state.rotation.fetch_add(1, Ordering::Relaxed) as usize % count)
        }
        Scheduling::Sticky => {
            if let Some(key) = session.filter(|s| !s.is_empty() && s.len() <= 256) {
                candidates.sort_by_cached_key(|c| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    (key, &c.profile.id, &c.model).hash(&mut h);
                    h.finish()
                });
            }
        }
        Scheduling::Fastest => {
            let logs = state.logs.lock().unwrap();
            candidates.sort_by_cached_key(|c| {
                let mut samples: Vec<_> = logs
                    .iter()
                    .filter(|l| {
                        l.profile_id == c.profile.id
                            && l.model == c.model
                            && (200..300).contains(&l.status)
                            && now_ms().saturating_sub(l.at_ms) < 900_000
                    })
                    .map(|l| l.ms)
                    .collect();
                samples.sort_unstable();
                samples.get(samples.len() / 2).copied().unwrap_or(u64::MAX)
            });
        }
    }
}

fn root_url(url: &str) -> &str {
    url.trim_end_matches('/')
        .strip_suffix("/v1")
        .unwrap_or(url.trim_end_matches('/'))
}

fn is_retryable_status(code: u16) -> bool {
    matches!(code, 401 | 403 | 408 | 429 | 500 | 502 | 503 | 504 | 529)
}

fn trip_circuit(state: &RuntimeState, profile_id: &str, status: u16, err: &str) {
    let (threshold, cooldown_ms) = {
        let c = state.config.read().unwrap();
        (c.cb_threshold.max(1), c.cb_cooldown_secs.max(5) * 1000)
    };
    let mut map = state.circuits.lock().unwrap();
    let entry = map.entry(profile_id.to_owned()).or_default();
    entry.failures = entry.failures.saturating_add(1);
    entry.last_status = status;
    entry.last_error = err.chars().take(240).collect();
    if matches!(status, 401 | 403 | 429) || entry.failures >= threshold {
        entry.open_until_ms = now_ms().saturating_add(cooldown_ms);
    }
}

fn reset_circuit(state: &RuntimeState, profile_id: &str) {
    let mut map = state.circuits.lock().unwrap();
    if let Some(entry) = map.get_mut(profile_id) {
        entry.failures = 0;
        entry.open_until_ms = 0;
        entry.last_status = 200;
        entry.last_error.clear();
    }
}

fn extract_usage(proto: &str, body: &Value) -> (u64, u64, u64, u64) {
    match proto {
        "genai" => {
            let m = &body["usageMetadata"];
            (
                m["promptTokenCount"].as_u64().unwrap_or(0),
                m["candidatesTokenCount"].as_u64().unwrap_or(0),
                m["cachedContentTokenCount"].as_u64().unwrap_or(0),
                0,
            )
        }
        "anthropic" => {
            let u = &body["usage"];
            (
                u["input_tokens"].as_u64().unwrap_or(0),
                u["output_tokens"].as_u64().unwrap_or(0),
                u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            )
        }
        _ => {
            let u = &body["usage"];
            (
                u["prompt_tokens"]
                    .as_u64()
                    .or_else(|| u["input_tokens"].as_u64())
                    .unwrap_or(0),
                u["completion_tokens"]
                    .as_u64()
                    .or_else(|| u["output_tokens"].as_u64())
                    .unwrap_or(0),
                u["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                0,
            )
        }
    }
}

fn text_from_content(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = val.as_array() {
        return arr
            .iter()
            .filter_map(|item| {
                if let Some(t) = item.as_str() {
                    Some(t)
                } else if item["type"] == "text"
                    || item["type"] == "input_text"
                    || item["type"] == "output_text"
                {
                    item["text"].as_str()
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

/// Convert an incoming request JSON payload into the upstream provider's format.
fn translate_request(incoming: &str, upstream: &str, body: &Value, target_model: &str) -> Value {
    if incoming == upstream {
        let mut cloned = body.clone();
        if let Some(obj) = cloned.as_object_mut() {
            if upstream != "genai" {
                obj.insert("model".into(), json!(target_model));
            }
        }
        return cloned;
    }

    // First normalize incoming into (system, messages, max_tokens, temperature, stream)
    let mut system = String::new();
    let mut messages: Vec<(String, String)> = vec![];
    let mut max_tokens = body["max_tokens"]
        .as_u64()
        .or_else(|| body["max_output_tokens"].as_u64())
        .or_else(|| body["generationConfig"]["maxOutputTokens"].as_u64());
    let temperature = body["temperature"]
        .as_f64()
        .or_else(|| body["generationConfig"]["temperature"].as_f64());
    let stream = body["stream"].as_bool().unwrap_or(false);

    match incoming {
        "anthropic" => {
            system = text_from_content(&body["system"]);
            if let Some(arr) = body["messages"].as_array() {
                for m in arr {
                    let role = m["role"].as_str().unwrap_or("user").to_owned();
                    let content = text_from_content(&m["content"]);
                    messages.push((role, content));
                }
            }
        }
        "genai" => {
            if let Some(si) = body.get("systemInstruction") {
                if let Some(parts) = si["parts"].as_array() {
                    system = parts
                        .iter()
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                }
            }
            if let Some(contents) = body["contents"].as_array() {
                for c in contents {
                    let role = if c["role"] == "model" {
                        "assistant"
                    } else {
                        "user"
                    };
                    let txt = c["parts"]
                        .as_array()
                        .map(|parts| {
                            parts
                                .iter()
                                .filter_map(|p| p["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    messages.push((role.into(), txt));
                }
            }
        }
        "responses" => {
            if let Some(instr) = body["instructions"].as_str() {
                system = instr.to_owned();
            }
            if let Some(s) = body["input"].as_str() {
                messages.push(("user".into(), s.to_owned()));
            } else if let Some(arr) = body["input"].as_array() {
                for item in arr {
                    let role = item["role"].as_str().unwrap_or("user");
                    let content = text_from_content(&item["content"]);
                    if role == "system" {
                        if !system.is_empty() {
                            system.push('\n');
                        }
                        system.push_str(&content);
                    } else {
                        messages.push((role.into(), content));
                    }
                }
            }
        }
        _ => {
            // chat
            if let Some(arr) = body["messages"].as_array() {
                for m in arr {
                    let role = m["role"].as_str().unwrap_or("user");
                    let content = text_from_content(&m["content"]);
                    if role == "system" {
                        if !system.is_empty() {
                            system.push('\n');
                        }
                        system.push_str(&content);
                    } else {
                        messages.push((role.into(), content));
                    }
                }
            }
        }
    }

    // Now render into upstream protocol
    match upstream {
        "anthropic" => {
            if max_tokens.is_none() {
                max_tokens = Some(4096);
            }
            let msgs: Vec<Value> = messages
                .into_iter()
                .map(|(r, c)| {
                    json!({
                        "role": if r == "assistant" { "assistant" } else { "user" },
                        "content": c,
                    })
                })
                .collect();
            let mut out = json!({
                "model": target_model,
                "messages": msgs,
                "max_tokens": max_tokens.unwrap_or(4096),
                "stream": stream,
            });
            if !system.is_empty() {
                out["system"] = json!(system);
            }
            if let Some(t) = temperature {
                out["temperature"] = json!(t);
            }
            out
        }
        "genai" => {
            let contents: Vec<Value> = messages
                .into_iter()
                .map(|(r, c)| {
                    json!({
                        "role": if r == "assistant" { "model" } else { "user" },
                        "parts": [{"text": c}],
                    })
                })
                .collect();
            let mut out = json!({"contents": contents});
            if !system.is_empty() {
                out["systemInstruction"] = json!({"parts": [{"text": system}]});
            }
            let mut gc = serde_json::Map::new();
            if let Some(m) = max_tokens {
                gc.insert("maxOutputTokens".into(), json!(m));
            }
            if let Some(t) = temperature {
                gc.insert("temperature".into(), json!(t));
            }
            if !gc.is_empty() {
                out["generationConfig"] = Value::Object(gc);
            }
            out
        }
        "responses" => {
            let input: Vec<Value> = messages
                .into_iter()
                .map(|(r, c)| json!({"role": r, "content": c}))
                .collect();
            let mut out = json!({"model": target_model, "input": input, "stream": stream});
            if !system.is_empty() {
                out["instructions"] = json!(system);
            }
            if let Some(m) = max_tokens {
                out["max_output_tokens"] = json!(m);
            }
            out
        }
        _ => {
            // chat
            let mut msgs: Vec<Value> = vec![];
            if !system.is_empty() {
                msgs.push(json!({"role": "system", "content": system}));
            }
            for (r, c) in messages {
                msgs.push(json!({"role": r, "content": c}));
            }
            let mut out = json!({
                "model": target_model,
                "messages": msgs,
                "stream": stream,
            });
            if let Some(m) = max_tokens {
                out["max_tokens"] = json!(m);
            }
            if let Some(t) = temperature {
                out["temperature"] = json!(t);
            }
            out
        }
    }
}

fn extract_text_from_response(upstream: &str, v: &Value) -> String {
    match upstream {
        "anthropic" => v["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_default(),
        "genai" => v["candidates"][0]["content"]["parts"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_default(),
        "responses" => v["output"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        o["content"].as_array().map(|cs| {
                            cs.iter()
                                .filter_map(|c| c["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("")
                        })
                    })
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_else(|| v["output_text"].as_str().unwrap_or("").to_owned()),
        _ => v["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .to_owned(),
    }
}

fn translate_response(
    incoming: &str,
    upstream: &str,
    v: Value,
    model: &str,
) -> (Value, (u64, u64, u64, u64)) {
    let usage = extract_usage(upstream, &v);
    if incoming == upstream {
        return (v, usage);
    }
    let text = extract_text_from_response(upstream, &v);
    let (in_tok, out_tok, _, _) = usage;
    let id = format!("msg_orbit_{}", now_ms());
    let translated = match incoming {
        "anthropic" => json!({
            "id": id,
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [{"type": "text", "text": text}],
            "stop_reason": "end_turn",
            "stop_sequence": null,
            "usage": {"input_tokens": in_tok, "output_tokens": out_tok},
        }),
        "genai" => json!({
            "candidates": [{
                "content": {"role": "model", "parts": [{"text": text}]},
                "finishReason": "STOP",
                "index": 0,
            }],
            "usageMetadata": {
                "promptTokenCount": in_tok,
                "candidatesTokenCount": out_tok,
                "totalTokenCount": in_tok + out_tok,
            },
        }),
        "responses" => json!({
            "id": id,
            "object": "response",
            "status": "completed",
            "model": model,
            "output": [{
                "type": "message",
                "role": "assistant",
                "status": "completed",
                "content": [{"type": "output_text", "text": text}],
            }],
            "output_text": text,
            "usage": {
                "input_tokens": in_tok,
                "output_tokens": out_tok,
                "total_tokens": in_tok + out_tok,
            },
        }),
        _ => json!({
            "id": format!("chatcmpl-orbit-{}", now_ms()),
            "object": "chat.completion",
            "created": now_ms() / 1000,
            "model": model,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": text},
                "finish_reason": "stop",
            }],
            "usage": {
                "prompt_tokens": in_tok,
                "completion_tokens": out_tok,
                "total_tokens": in_tok + out_tok,
            },
        }),
    };
    (translated, usage)
}

fn synthetic_sse_from_response(incoming: &str, v: &Value) -> Bytes {
    match incoming {
        "anthropic" => {
            let text = extract_text_from_response("anthropic", v);
            let msg_start = json!({
                "type": "message_start",
                "message": {
                    "id": v["id"].as_str().unwrap_or("msg_orbit"),
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": v["model"].as_str().unwrap_or("orbit"),
                    "usage": {"input_tokens": v["usage"]["input_tokens"].as_u64().unwrap_or(0), "output_tokens": 0},
                }
            });
            let block_start = json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}});
            let delta = json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}});
            let block_stop = json!({"type": "content_block_stop", "index": 0});
            let msg_delta = json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": v["usage"]["output_tokens"].as_u64().unwrap_or(0)}});
            let msg_stop = json!({"type": "message_stop"});
            let s = format!(
                "event: message_start\ndata: {msg_start}\n\nevent: content_block_start\ndata: {block_start}\n\nevent: content_block_delta\ndata: {delta}\n\nevent: content_block_stop\ndata: {block_stop}\n\nevent: message_delta\ndata: {msg_delta}\n\nevent: message_stop\ndata: {msg_stop}\n\n"
            );
            Bytes::from(s)
        }
        "genai" => Bytes::from(format!(
            "data: {}\n\n",
            serde_json::to_string(v).unwrap_or_default()
        )),
        _ => {
            let text = extract_text_from_response("chat", v);
            let chunk = json!({
                "id": v["id"].as_str().unwrap_or("chatcmpl-orbit"),
                "object": "chat.completion.chunk",
                "model": v["model"].as_str().unwrap_or("orbit"),
                "choices": [{"index": 0, "delta": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
            });
            Bytes::from(format!("data: {chunk}\n\ndata: [DONE]\n\n"))
        }
    }
}

fn build_upstream_request(
    client: &reqwest::Client,
    p: &Profile,
    model: &str,
    stream: bool,
    payload: &Value,
    timeout: Duration,
) -> reqwest::RequestBuilder {
    let url = p.url.trim_end_matches('/');
    let mut req = match p.protocol.as_str() {
        "genai" => {
            let method = if stream {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            };
            let base = root_url(url).trim_end_matches("/v1beta");
            let r = client.post(format!("{base}/v1beta/models/{model}:{method}"));
            if p.key.is_empty() {
                r
            } else {
                r.header("x-goog-api-key", &p.key)
            }
        }
        "anthropic" => {
            let base = root_url(url);
            let r = client
                .post(format!("{base}/v1/messages"))
                .header("anthropic-version", "2023-06-01");
            if p.key.is_empty() {
                r
            } else if p.vendor == "Anthropic" {
                r.header("x-api-key", &p.key)
            } else {
                r.bearer_auth(&p.key)
            }
        }
        "responses" => {
            let r = client.post(format!("{url}/responses"));
            if p.key.is_empty() {
                r
            } else {
                r.bearer_auth(&p.key)
            }
        }
        _ => {
            let r = client.post(format!("{url}/chat/completions"));
            if p.key.is_empty() {
                r
            } else {
                r.bearer_auth(&p.key)
            }
        }
    };
    req = req.timeout(timeout).json(payload);
    req
}

async fn handle_models(state: &RuntimeState, is_genai: bool) -> Response<RespBody> {
    let cfg = state.config.read().unwrap().clone();
    let profiles = state.profiles.read().unwrap().clone();
    let mut ids: Vec<String> = cfg
        .combos
        .iter()
        .map(|c| format!("orbit/{}", c.id))
        .collect();
    for p in &profiles {
        for m in p.ids() {
            if !ids.contains(&m.to_owned()) {
                ids.push(m.to_owned());
            }
        }
    }
    if is_genai {
        let models: Vec<Value> = ids
            .into_iter()
            .map(|id| json!({"name": format!("models/{id}"), "displayName": id}))
            .collect();
        json_resp(StatusCode::OK, json!({"models": models}))
    } else {
        let data: Vec<Value> = ids
            .into_iter()
            .map(|id| json!({"id": id, "object": "model", "owned_by": "orbit-router"}))
            .collect();
        json_resp(StatusCode::OK, json!({"object": "list", "data": data}))
    }
}

async fn handle_request(state: Arc<RuntimeState>, req: Request<Incoming>) -> Response<RespBody> {
    let path = req.uri().path().to_owned();
    let method = req.method().clone();

    if method == Method::GET && path == "/health" {
        let cfg = state.config.read().unwrap();
        return json_resp(
            StatusCode::OK,
            json!({
                "ok": true,
                "service": "orbit-router",
                "port": state.bound_port.load(Ordering::SeqCst),
                "active_combo": cfg.active_combo,
            }),
        );
    }

    let expected_token = state.config.read().unwrap().token.clone();
    if !auth_ok(&req, &expected_token) {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({"error": {"message": "Token nội bộ Orbit Router không hợp lệ.", "type": "auth_error"}}),
        );
    }

    if method == Method::GET && (path == "/v1/models" || path == "/models") {
        return handle_models(&state, false).await;
    }
    if method == Method::GET && path == "/v1beta/models" {
        return handle_models(&state, true).await;
    }

    let (incoming, url_model, url_stream) =
        if method == Method::POST && path == "/v1/chat/completions" {
            ("chat", String::new(), false)
        } else if method == Method::POST && path == "/v1/responses" {
            ("responses", String::new(), false)
        } else if method == Method::POST && path == "/v1/messages" {
            ("anthropic", String::new(), false)
        } else if method == Method::POST && path.starts_with("/v1beta/models/") {
            let tail = &path["/v1beta/models/".len()..];
            let (m, act) = tail.split_once(':').unwrap_or((tail, "generateContent"));
            ("genai", m.to_owned(), act.contains("stream"))
        } else {
            return json_resp(
                StatusCode::NOT_FOUND,
                json!({"error": {"message": format!("Đường dẫn không được hỗ trợ: {path}")}}),
            );
        };

    let session = req
        .headers()
        .get("x-orbit-session")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = match req.into_body().collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => {
            return json_resp(
                StatusCode::BAD_REQUEST,
                json!({"error": {"message": "Không đọc được nội dung yêu cầu"}}),
            );
        }
    };
    let req_json: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            return json_resp(
                StatusCode::BAD_REQUEST,
                json!({"error": {"message": "Yêu cầu không phải JSON hợp lệ"}}),
            );
        }
    };

    let requested_model = if !url_model.is_empty() {
        url_model
    } else {
        req_json["model"].as_str().unwrap_or("").to_owned()
    };
    let wants_stream = url_stream || req_json["stream"].as_bool().unwrap_or(false);

    let (combo_id, mut candidates) = resolve_candidates(&state, &requested_model);
    schedule(
        &state,
        &mut candidates,
        session
            .as_deref()
            .or_else(|| req_json["prompt_cache_key"].as_str()),
    );
    if candidates.is_empty() {
        return json_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": {"message": "No provider available. Check your fallback chain and rate limits."}}),
        );
    }

    let (timeout_secs, max_retries) = {
        let c = state.config.read().unwrap();
        (c.timeout_secs.clamp(5, 300), c.max_retries.min(2))
    };
    let timeout = Duration::from_secs(timeout_secs);
    let total_start = Instant::now();
    let mut attempts = 0u32;
    let mut last_status = 502u16;
    let mut last_error = String::new();

    for cand in &candidates {
        let native = incoming == cand.profile.protocol;
        let upstream_stream = wants_stream && native;
        let mut upstream_body =
            translate_request(incoming, &cand.profile.protocol, &req_json, &cand.model);
        if !native && cand.profile.protocol != "genai" {
            if let Some(obj) = upstream_body.as_object_mut() {
                obj.insert("stream".into(), json!(false));
            }
        }

        let tries = if max_retries > 0 { 1 + max_retries } else { 1 };
        for try_idx in 0..tries {
            attempts += 1;
            let call_start = Instant::now();
            let resp_res = build_upstream_request(
                &state.client,
                &cand.profile,
                &cand.model,
                upstream_stream,
                &upstream_body,
                timeout,
            )
            .send()
            .await;

            match resp_res {
                Ok(resp) => {
                    let status = resp.status();
                    let code = status.as_u16();
                    if status.is_success() {
                        reset_circuit(&state, &cand.profile.id);
                        let ct = resp
                            .headers()
                            .get(CONTENT_TYPE)
                            .and_then(|h| h.to_str().ok())
                            .unwrap_or("application/json")
                            .to_owned();

                        if upstream_stream && ct.contains("event-stream") {
                            let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                            state.record_log(RequestLogEntry {
                                id: log_id,
                                at_ms: now_ms(),
                                incoming_protocol: incoming.into(),
                                combo: combo_id.clone(),
                                provider_name: cand.profile.name.clone(),
                                profile_id: cand.profile.id.clone(),
                                model: cand.model.clone(),
                                status: code,
                                ms: call_start.elapsed().as_millis() as u64,
                                attempts,
                                input_tokens: 0,
                                output_tokens: 0,
                                error: String::new(),
                            });
                            let stream = resp
                                .bytes_stream()
                                .map(|res| res.map(Frame::data).map_err(std::io::Error::other));
                            let mut out = Response::new(http_body_util::BodyExt::boxed(
                                StreamBody::new(stream),
                            ));
                            *out.status_mut() = status;
                            out.headers_mut().insert(
                                CONTENT_TYPE,
                                HeaderValue::from_static("text/event-stream; charset=utf-8"),
                            );
                            return out;
                        }

                        let body_bytes = match resp.bytes().await {
                            Ok(b) => b,
                            Err(_) => {
                                last_status = 502;
                                last_error = "Đọc phản hồi bị gián đoạn".into();
                                trip_circuit(&state, &cand.profile.id, 502, &last_error);
                                break;
                            }
                        };

                        if let Ok(parsed) = serde_json::from_slice::<Value>(&body_bytes) {
                            let (final_json, (in_t, out_t, cr_t, cw_t)) = translate_response(
                                incoming,
                                &cand.profile.protocol,
                                parsed,
                                &cand.model,
                            );
                            state.record_usage(&cand.model, in_t, out_t, cr_t, cw_t);
                            let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                            state.record_log(RequestLogEntry {
                                id: log_id,
                                at_ms: now_ms(),
                                incoming_protocol: incoming.into(),
                                combo: combo_id.clone(),
                                provider_name: cand.profile.name.clone(),
                                profile_id: cand.profile.id.clone(),
                                model: cand.model.clone(),
                                status: code,
                                ms: call_start.elapsed().as_millis() as u64,
                                attempts,
                                input_tokens: in_t,
                                output_tokens: out_t,
                                error: String::new(),
                            });
                            if wants_stream && !native {
                                return full_resp(
                                    StatusCode::OK,
                                    synthetic_sse_from_response(incoming, &final_json),
                                    "text/event-stream; charset=utf-8",
                                );
                            }
                            return json_resp(StatusCode::OK, final_json);
                        }

                        let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                        state.record_log(RequestLogEntry {
                            id: log_id,
                            at_ms: now_ms(),
                            incoming_protocol: incoming.into(),
                            combo: combo_id.clone(),
                            provider_name: cand.profile.name.clone(),
                            profile_id: cand.profile.id.clone(),
                            model: cand.model.clone(),
                            status: code,
                            ms: call_start.elapsed().as_millis() as u64,
                            attempts,
                            input_tokens: 0,
                            output_tokens: 0,
                            error: String::new(),
                        });
                        return full_resp(status, body_bytes, &ct);
                    }

                    // Non-2xx response
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                        .map(|s| s.clamp(1, 86400));
                    let reason = match code {
                        401 | 403 => "authorization",
                        429 => "rate or quota limit",
                        408 | 504 => "timeout",
                        503 | 529 => "capacity",
                        500..=599 => "upstream server",
                        _ => "request",
                    };
                    let err_msg = format!("HTTP {code} · {reason}");
                    last_status = code;
                    last_error = err_msg.clone();
                    if is_retryable_status(code) {
                        trip_circuit(&state, &cand.profile.id, code, &err_msg);
                        if let (429 | 503, Some(seconds)) = (code, retry_after) {
                            let mut map = state.circuits.lock().unwrap();
                            let entry = map.entry(cand.profile.id.clone()).or_default();
                            entry.open_until_ms =
                                entry.open_until_ms.max(now_ms() + seconds * 1000);
                            break;
                        }
                        if matches!(code, 401 | 403 | 429) || try_idx + 1 >= tries {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    }
                    // Client error (400/404/422 etc.) — return directly without tripping circuit
                    let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                    state.record_log(RequestLogEntry {
                        id: log_id,
                        at_ms: now_ms(),
                        incoming_protocol: incoming.into(),
                        combo: combo_id.clone(),
                        provider_name: cand.profile.name.clone(),
                        profile_id: cand.profile.id.clone(),
                        model: cand.model.clone(),
                        status: code,
                        ms: call_start.elapsed().as_millis() as u64,
                        attempts,
                        input_tokens: 0,
                        output_tokens: 0,
                        error: err_msg,
                    });
                    let raw = resp.bytes().await.unwrap_or_default();
                    return full_resp(status, raw, "application/json; charset=utf-8");
                }
                Err(e) => {
                    last_status = if e.is_timeout() { 504 } else { 502 };
                    last_error = if e.is_timeout() {
                        "Hết thời gian chờ phản hồi".into()
                    } else {
                        "Lỗi kết nối tới nhà cung cấp".into()
                    };
                    trip_circuit(&state, &cand.profile.id, last_status, &last_error);
                    if try_idx + 1 >= tries {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }

    let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
    state.record_log(RequestLogEntry {
        id: log_id,
        at_ms: now_ms(),
        incoming_protocol: incoming.into(),
        combo: combo_id,
        provider_name: "Tất cả ứng viên".into(),
        profile_id: String::new(),
        model: requested_model,
        status: last_status,
        ms: total_start.elapsed().as_millis() as u64,
        attempts,
        input_tokens: 0,
        output_tokens: 0,
        error: last_error.clone(),
    });
    json_resp(
        StatusCode::from_u16(last_status).unwrap_or(StatusCode::BAD_GATEWAY),
        json!({
            "error": {
                "message": format!("Đã thử {attempts} lượt qua các nhà cung cấp trong Combo nhưng đều lỗi ({last_error})."),
                "type": "orbit_failover_exhausted",
            }
        }),
    )
}

pub fn make_router_profile(cfg: &RouterConfig, app: &str, combo_id: Option<&str>) -> R<Profile> {
    let target_combo_id = combo_id
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.active_combo);
    let combo = cfg
        .combos
        .iter()
        .find(|c| c.id == target_combo_id)
        .or_else(|| cfg.combos.first());
    let cid = combo.map(|c| c.id.as_str()).unwrap_or("default");
    let primary_model = format!("orbit/{cid}");
    let extra: Vec<String> = cfg
        .combos
        .iter()
        .map(|c| format!("orbit/{}", c.id))
        .filter(|m| m != &primary_model)
        .collect();
    let (protocol, url) = match app {
        "claude_code" | "claude" => ("anthropic", format!("http://127.0.0.1:{}", cfg.port)),
        "gemini_cli" | "agy" => ("genai", format!("http://127.0.0.1:{}", cfg.port)),
        "codex" => ("responses", format!("http://127.0.0.1:{}/v1", cfg.port)),
        _ => ("chat", format!("http://127.0.0.1:{}/v1", cfg.port)),
    };
    Ok(Profile {
        id: "router".into(),
        name: "Orbit Local Router".into(),
        vendor: "Orbit Router".into(),
        protocol: protocol.into(),
        url,
        model: primary_model,
        extra,
        contexts: Default::default(),
        key: cfg.token.clone(),
        tier: "local".into(),
        note: String::new(),
    })
}

#[tauri::command]
pub fn router_status(rm: tauri::State<'_, RouterManager>) -> R<Value> {
    let cfg = rm.state.config.read().unwrap().clone();
    let running = rm.is_running();
    let bound_port = rm.state.bound_port.load(Ordering::SeqCst);
    let circuits = rm.state.circuits.lock().unwrap().clone();
    let logs: Vec<RequestLogEntry> = rm.state.logs.lock().unwrap().iter().cloned().collect();
    let usage = rm.state.usage.lock().unwrap().clone();
    Ok(json!({
        "running": running,
        "bound_port": bound_port,
        "config": cfg,
        "circuits": circuits,
        "logs": logs,
        "usage": usage,
        "now_ms": now_ms(),
    }))
}

#[tauri::command]
pub fn router_save_config(rm: tauri::State<'_, RouterManager>, config: RouterConfig) -> R<Value> {
    if config.port < 1024 {
        return Err("Hãy chọn cổng từ 1024 đến 65535.".into());
    }
    if config.combos.is_empty() {
        return Err("Cần ít nhất một Combo định tuyến.".into());
    }
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let mut cfg = config;
    if cfg.token.trim().is_empty() {
        cfg.token = generate_local_token();
    }
    if !cfg.combos.iter().any(|c| c.id == cfg.active_combo) {
        cfg.active_combo = cfg.combos[0].id.clone();
    }
    save_config(&dir, &cfg)?;
    *rm.state.config.write().unwrap() = cfg.clone();
    Ok(json!({"config": cfg}))
}

#[tauri::command]
pub async fn router_start(rm: tauri::State<'_, RouterManager>) -> R<Value> {
    let profiles = folder("LOCALAPPDATA").ok().and_then(|local| {
        load::<Vec<Profile>>(&local.join("OrbitDirect/profiles.dat"))
            .ok()
            .flatten()
    });
    let port = rm.start_on(None, profiles).await?;
    Ok(json!({"running": true, "bound_port": port}))
}

#[tauri::command]
pub fn router_stop(rm: tauri::State<'_, RouterManager>) -> R<Value> {
    rm.stop_sync();
    Ok(json!({"running": false}))
}

#[tauri::command]
pub fn router_reset_circuit(
    rm: tauri::State<'_, RouterManager>,
    profile_id: Option<String>,
) -> R<Value> {
    let mut map = rm.state.circuits.lock().unwrap();
    if let Some(id) = profile_id {
        map.remove(&id);
    } else {
        map.clear();
    }
    Ok(Value::Null)
}

#[tauri::command]
pub fn router_clear_logs(rm: tauri::State<'_, RouterManager>) -> R<Value> {
    rm.state.logs.lock().unwrap().clear();
    Ok(Value::Null)
}

#[tauri::command]
pub fn router_regenerate_token(rm: tauri::State<'_, RouterManager>) -> R<Value> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let mut cfg = rm.state.config.read().unwrap().clone();
    cfg.token = generate_local_token();
    save_config(&dir, &cfg)?;
    *rm.state.config.write().unwrap() = cfg.clone();
    Ok(json!({"token": cfg.token}))
}

#[cfg(test)]
mod router_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    async fn spawn_mock_upstream(
        hits: Arc<AtomicUsize>,
        mode: &'static str,
    ) -> (u16, oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, mut rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accept = listener.accept() => {
                        let Ok((stream, _)) = accept else { break };
                        let hits = hits.clone();
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req: Request<Incoming>| {
                                let hits = hits.clone();
                                async move {
                                    let _ = req.into_body().collect().await;
                                    hits.fetch_add(1, Ordering::SeqCst);
                                    let resp = match mode {
                                        "rate_limit" => json_resp(
                                            StatusCode::TOO_MANY_REQUESTS,
                                            json!({"error": {"message": "rate limited"}}),
                                        ),
                                        _ => json_resp(
                                            StatusCode::OK,
                                            json!({
                                                "id": "chatcmpl-mock",
                                                "object": "chat.completion",
                                                "model": "mock-m",
                                                "choices": [{"index": 0, "message": {"role": "assistant", "content": "xin chao tu mock"}, "finish_reason": "stop"}],
                                                "usage": {"prompt_tokens": 11, "completion_tokens": 7},
                                            }),
                                        ),
                                    };
                                    Ok::<_, Infallible>(resp)
                                }
                            });
                            let _ = http1::Builder::new().serve_connection(io, svc).await;
                        });
                    }
                }
            }
        });
        (port, tx)
    }

    #[tokio::test]
    async fn proxy_auth_failover_and_translation() {
        let p1_hits = Arc::new(AtomicUsize::new(0));
        let p2_hits = Arc::new(AtomicUsize::new(0));
        let (p1_port, p1_stop) = spawn_mock_upstream(p1_hits.clone(), "rate_limit").await;
        let (p2_port, p2_stop) = spawn_mock_upstream(p2_hits.clone(), "ok").await;

        let p1 = Profile {
            id: "p1".into(),
            name: "Primary".into(),
            vendor: "Tùy chỉnh".into(),
            protocol: "chat".into(),
            url: format!("http://127.0.0.1:{p1_port}/v1"),
            model: "m1".into(),
            extra: vec![],
            contexts: Default::default(),
            key: "secret-1".into(),
            tier: "subscription".into(),
            note: String::new(),
        };
        let p2 = Profile {
            id: "p2".into(),
            name: "Fallback".into(),
            vendor: "Tùy chỉnh".into(),
            protocol: "chat".into(),
            url: format!("http://127.0.0.1:{p2_port}/v1"),
            model: "m2".into(),
            extra: vec![],
            contexts: Default::default(),
            key: "secret-2".into(),
            tier: "free".into(),
            note: String::new(),
        };
        let cfg = RouterConfig {
            port: 0,
            scheduling: Scheduling::Ordered,
            token: "orbit-local-testtoken".into(),
            active_combo: "default".into(),
            combos: vec![Combo {
                id: "default".into(),
                name: "Test".into(),
                steps: vec![
                    ComboStep {
                        profile_id: "p1".into(),
                        model_override: String::new(),
                        tier: "tier1".into(),
                        enabled: true,
                    },
                    ComboStep {
                        profile_id: "p2".into(),
                        model_override: String::new(),
                        tier: "tier3".into(),
                        enabled: true,
                    },
                ],
            }],
            timeout_secs: 10,
            max_retries: 0,
            cb_threshold: 2,
            cb_cooldown_secs: 60,
        };

        let rm = RouterManager {
            state: Arc::new(RuntimeState::new(cfg, vec![p1, p2])),
            shutdown: Mutex::new(None),
        };
        let first = |mode, id| {
            rm.state.config.write().unwrap().scheduling = mode;
            let (_, mut choices) = resolve_candidates(&rm.state, "orbit/default");
            schedule(&rm.state, &mut choices, id);
            choices[0].profile.id.clone()
        };
        assert_eq!(first(Scheduling::Ordered, None), "p1");
        assert_ne!(
            first(Scheduling::Balanced, None),
            first(Scheduling::Balanced, None)
        );
        assert_eq!(
            first(Scheduling::Sticky, Some("conversation")),
            first(Scheduling::Sticky, Some("conversation"))
        );
        assert_eq!(first(Scheduling::Sticky, None), "p1");
        assert_eq!(first(Scheduling::Fastest, None), "p1");
        rm.state.config.write().unwrap().scheduling = Scheduling::Ordered;
        let proxy_port = rm.start_on(Some(0), None).await.unwrap();
        let client = reqwest::Client::new();

        // 1. Missing token -> 401
        let unauth = client
            .post(format!("http://127.0.0.1:{proxy_port}/v1/chat/completions"))
            .json(
                &json!({"model": "orbit/default", "messages": [{"role": "user", "content": "hi"}]}),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status().as_u16(), 401);

        // 2. Authorized chat -> P1 hits 429, trips circuit, seamlessly succeeds on P2
        let ok = client
            .post(format!("http://127.0.0.1:{proxy_port}/v1/chat/completions"))
            .bearer_auth("orbit-local-testtoken")
            .json(
                &json!({"model": "orbit/default", "messages": [{"role": "user", "content": "hi"}]}),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status().as_u16(), 200);
        let body: Value = ok.json().await.unwrap();
        assert_eq!(body["choices"][0]["message"]["content"], "xin chao tu mock");
        assert_eq!(p1_hits.load(Ordering::SeqCst), 1);
        assert_eq!(p2_hits.load(Ordering::SeqCst), 1);

        // 3. Cross-protocol Anthropic -> Chat translation (P1 circuit is now open so skipped!)
        let anth = client
            .post(format!("http://127.0.0.1:{proxy_port}/v1/messages"))
            .header("x-api-key", "orbit-local-testtoken")
            .json(&json!({
                "model": "orbit/default",
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "hello"}],
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(anth.status().as_u16(), 200);
        let anth_body: Value = anth.json().await.unwrap();
        assert_eq!(anth_body["type"], "message");
        assert_eq!(anth_body["content"][0]["text"], "xin chao tu mock");
        assert_eq!(p1_hits.load(Ordering::SeqCst), 1); // skipped because circuit open
        assert_eq!(p2_hits.load(Ordering::SeqCst), 2);

        // 4. Clean shutdown
        rm.stop_sync();
        let _ = p1_stop.send(());
        let _ = p2_stop.send(());
    }
}
