//! Built-in Local Smart Router & Multi-Tier Failover Proxy.
//! Binds strictly to 127.0.0.1, requires local token auth, never logs secrets or payloads.
pub(crate) mod oauth_pool;
use super::*;
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{combinators::BoxBody, BodyExt, Full, Limited, StreamBody};
use hyper::{
    body::{Frame, Incoming},
    header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE, HOST},
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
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
    format!(
        "orbit-local-{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn host_ok(req: &Request<Incoming>) -> bool {
    let Some(raw) = req.headers().get(HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let host = raw.trim().to_ascii_lowercase();
    let bare = if let Some(rest) = host.strip_prefix('[') {
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        if !after.is_empty() && !after.starts_with(':') {
            return false;
        }
        addr
    } else {
        host.rsplit_once(':')
            .filter(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
            .map_or(host.as_str(), |(h, _)| h)
    };
    matches!(bare, "127.0.0.1" | "localhost" | "::1")
}

pub fn validate_config(cfg: &mut RouterConfig) -> R<()> {
    if cfg.port < 1024 {
        return Err("Hãy chọn cổng từ 1024 đến 65535.".into());
    }
    if cfg.combos.is_empty() {
        return Err("Cần ít nhất một Combo định tuyến.".into());
    }
    let mut seen = std::collections::HashSet::new();
    for combo in &cfg.combos {
        let id = combo.id.trim();
        if id.is_empty()
            || id.contains(['/', ':', ' ', '\t', '\r', '\n', '?', '#'])
            || !seen.insert(id.to_owned())
        {
            return Err("Mã Combo không hợp lệ hoặc bị trùng.".into());
        }
        for step in &combo.steps {
            let m = step.model_override.trim();
            if m.contains(['?', '#', '\r', '\n']) || m.contains("..") {
                return Err("Tên model ghi đè không hợp lệ.".into());
            }
        }
    }
    if cfg.token.trim().is_empty() {
        cfg.token = generate_local_token();
    } else if cfg.token.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return Err("Token nội bộ chỉ được chứa ký tự ASCII không dấu cách.".into());
    }
    if !cfg.combos.iter().any(|c| c.id == cfg.active_combo) {
        cfg.active_combo = cfg.combos[0].id.clone();
    }
    cfg.grace_retry_ms = cfg.grace_retry_ms.clamp(200, 10_000);
    cfg.stream_peek_secs = cfg.stream_peek_secs.clamp(10, 180);
    cfg.quota_reserve_pct = cfg.quota_reserve_pct.min(50);
    Ok(())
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
fn default_grace_retry_ms() -> u64 {
    1500
}
fn default_stream_peek_secs() -> u64 {
    45
}
fn default_quota_reserve_pct() -> u8 {
    5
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
    CacheFirst,
    Balanced,
    Fastest,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AffinityScope {
    #[default]
    Session,
    ApiKey,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RouterConfig {
    #[serde(default)]
    pub scheduling: Scheduling,
    #[serde(default)]
    pub affinity_scope: AffinityScope,
    #[serde(default = "default_grace_retry_ms")]
    pub grace_retry_ms: u64,
    #[serde(default = "default_stream_peek_secs")]
    pub stream_peek_secs: u64,
    #[serde(default = "default_quota_reserve_pct")]
    pub quota_reserve_pct: u8,
    #[serde(default)]
    pub oauth_pools: oauth_pool::OAuthPoolConfig,
    #[serde(default)]
    pub allow_global_fallback: bool,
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
            affinity_scope: AffinityScope::Session,
            grace_retry_ms: default_grace_retry_ms(),
            stream_peek_secs: default_stream_peek_secs(),
            quota_reserve_pct: default_quota_reserve_pct(),
            oauth_pools: oauth_pool::OAuthPoolConfig::default(),
            allow_global_fallback: false,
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
    #[serde(default)]
    pub kind: oauth_pool::RateLimitKind,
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
    #[serde(default)]
    pub usage_known: bool,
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
    pub generation: AtomicU64,
    pub client: reqwest::Client,
    stream_clients: Mutex<BTreeMap<u64, reqwest::Client>>,
}

impl RuntimeState {
    pub fn new(config: RouterConfig, profiles: Vec<Profile>) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .build()
            .expect("HTTP client initialization failed");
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
            generation: AtomicU64::new(0),
            client,
            stream_clients: Mutex::new(BTreeMap::new()),
        }
    }

    fn stream_client(&self, timeout_secs: u64) -> reqwest::Client {
        let mut map = self
            .stream_clients
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.get(&timeout_secs) {
            return c.clone();
        }
        let built = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(timeout_secs))
            .build()
            .unwrap_or_else(|_| self.client.clone());
        if map.len() > 8 {
            map.clear();
        }
        map.insert(timeout_secs, built.clone());
        built
    }

    fn record_log(&self, entry: RequestLogEntry) {
        let mut logs = self.logs.lock().unwrap_or_else(|e| e.into_inner());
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
        let mut map = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        let key = if model.is_empty() { "unknown" } else { model };
        let row = map.entry(key.to_owned()).or_default();
        row[0] = row[0].saturating_add(input);
        row[1] = row[1].saturating_add(output);
        row[2] = row[2].saturating_add(cache_read);
        row[3] = row[3].saturating_add(cache_write);
        row[4] = row[4].saturating_add(1);
    }

    fn update_log_tokens(&self, log_id: u64, input: u64, output: u64, known: bool) {
        let mut logs = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = logs.iter_mut().find(|e| e.id == log_id) {
            entry.input_tokens = input;
            entry.output_tokens = output;
            entry.usage_known = known;
        }
    }
}

const MAX_USAGE_EVENT_BYTES: usize = 2 * 1024 * 1024;

fn has_usage_field(v: &Value) -> bool {
    v.pointer("/response/usage").is_some_and(Value::is_object)
        || v.pointer("/message/usage").is_some_and(Value::is_object)
        || v.get("usage").is_some_and(Value::is_object)
        || v.get("usageMetadata").is_some_and(Value::is_object)
        || v.pointer("/response/usageMetadata")
            .is_some_and(Value::is_object)
}

/// Non-blocking SSE token usage extractor for OpenAI Responses, Chat Completions,
/// Anthropic Messages, and Gemini streams. Buffers complete SSE events (handling
/// CRLF, multiline JSON, and split UTF-8) and records exactly once on finish or drop.
struct StreamUsageTracker {
    state: Arc<RuntimeState>,
    log_id: u64,
    model: String,
    buf: Vec<u8>,
    scan_pos: usize,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    seen: bool,
    flushed: bool,
}

impl StreamUsageTracker {
    fn new(state: Arc<RuntimeState>, log_id: u64, model: String) -> Self {
        Self {
            state,
            log_id,
            model,
            buf: Vec::new(),
            scan_pos: 0,
            input: 0,
            output: 0,
            cache_read: 0,
            cache_write: 0,
            seen: false,
            flushed: false,
        }
    }

    fn feed(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        if self.buf.len().saturating_add(chunk.len()) > MAX_USAGE_EVENT_BYTES {
            let start = self.scan_pos.min(self.buf.len());
            if let Some((rel_end, _)) = oauth_pool::find_sse_boundary(&self.buf[start..]) {
                if start + rel_end > MAX_USAGE_EVENT_BYTES {
                    self.buf.clear();
                    self.scan_pos = 0;
                    return;
                }
            } else {
                // Only inspect the seam across old tail + new chunk.
                let seam_start = self.buf.len().saturating_sub(3);
                let mut seam = Vec::with_capacity(self.buf.len() - seam_start + chunk.len());
                seam.extend_from_slice(&self.buf[seam_start..]);
                seam.extend_from_slice(chunk);
                if oauth_pool::find_sse_boundary(&seam)
                    .is_none_or(|(end, _)| seam_start + end > MAX_USAGE_EVENT_BYTES)
                {
                    self.buf.clear();
                    self.scan_pos = 0;
                    return;
                }
            }
        }
        let prev_len = self.buf.len();
        self.buf.extend_from_slice(chunk);
        // Resume scanning 3 bytes before the previous tail so split `\r\n\r\n` boundaries are always caught in O(N).
        let mut cursor = prev_len.saturating_sub(3).max(self.scan_pos);
        while let Some((rel_end, rel_next)) = oauth_pool::find_sse_boundary(&self.buf[cursor..]) {
            let end = cursor + rel_end;
            let next_start = cursor + rel_next;
            let event_bytes: Vec<u8> = self.buf.drain(..next_start).take(end).collect();
            self.parse_event(&event_bytes);
            cursor = 0;
            self.scan_pos = 0;
        }
        self.scan_pos = self.buf.len().saturating_sub(3);
    }

    fn parse_event(&mut self, event_bytes: &[u8]) {
        let Ok(event_text) = std::str::from_utf8(event_bytes) else {
            return;
        };
        let mut data_lines = Vec::new();
        for raw_line in event_text.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line).trim();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(data) = line.strip_prefix("data:") {
                let payload = data.trim();
                if !payload.is_empty() {
                    data_lines.push(payload);
                }
            }
        }
        if data_lines.is_empty() {
            return;
        }
        let payload = data_lines.join("\n");
        if payload == "[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(&payload) else {
            return;
        };
        self.extract_usage(&v);
    }

    fn extract_usage(&mut self, v: &Value) {
        // OpenAI Responses API: response.completed / response.done
        if let Some(u) = v.pointer("/response/usage") {
            if let Some(n) = u["input_tokens"].as_u64() {
                self.input = n;
                self.seen = true;
            }
            if let Some(n) = u["output_tokens"].as_u64() {
                self.output = n;
                self.seen = true;
            }
            if let Some(n) = u
                .pointer("/input_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
            {
                self.cache_read = n;
                self.seen = true;
            }
        }
        // Anthropic Messages API: message_start / message_delta
        if let Some(u) = v.pointer("/message/usage") {
            if let Some(n) = u["input_tokens"].as_u64() {
                self.input = n;
                self.seen = true;
            }
            if let Some(n) = u["output_tokens"].as_u64() {
                self.output = self.output.max(n);
                self.seen = true;
            }
            if let Some(n) = u["cache_read_input_tokens"].as_u64() {
                self.cache_read = n;
                self.seen = true;
            }
            if let Some(n) = u["cache_creation_input_tokens"].as_u64() {
                self.cache_write = n;
                self.seen = true;
            }
        }
        // OpenAI Chat Completions & Anthropic message_delta top-level `usage`
        if let Some(u) = v.get("usage").filter(|x| x.is_object()) {
            if let Some(n) = u["prompt_tokens"]
                .as_u64()
                .or_else(|| u["input_tokens"].as_u64())
            {
                self.input = n;
                self.seen = true;
            }
            if let Some(n) = u["completion_tokens"]
                .as_u64()
                .or_else(|| u["output_tokens"].as_u64())
            {
                self.output = n;
                self.seen = true;
            }
            if let Some(n) = u
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
                .or_else(|| u["cache_read_input_tokens"].as_u64())
            {
                self.cache_read = n;
                self.seen = true;
            }
            if let Some(n) = u["cache_creation_input_tokens"].as_u64() {
                self.cache_write = n;
                self.seen = true;
            }
        }
        // Gemini usageMetadata
        if let Some(u) = v
            .get("usageMetadata")
            .or_else(|| v.pointer("/response/usageMetadata"))
        {
            if let Some(n) = u["promptTokenCount"].as_u64() {
                self.input = n;
                self.seen = true;
            }
            if let Some(n) = u["candidatesTokenCount"].as_u64() {
                self.output = n;
                self.seen = true;
            }
            if let Some(n) = u["cachedContentTokenCount"].as_u64() {
                self.cache_read = n;
                self.seen = true;
            }
        }
    }

    fn flush(&mut self) {
        if self.flushed {
            return;
        }
        if !self.buf.is_empty() {
            let tail = std::mem::take(&mut self.buf);
            self.parse_event(&tail);
        }
        self.flushed = true;
        if self.seen {
            self.state
                .update_log_tokens(self.log_id, self.input, self.output, true);
            self.state.record_usage(
                &self.model,
                self.input,
                self.output,
                self.cache_read,
                self.cache_write,
            );
        }
    }
}

impl Drop for StreamUsageTracker {
    fn drop(&mut self) {
        self.flush();
    }
}

pub struct RouterManager {
    pub state: Arc<RuntimeState>,
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
    lifecycle: tokio::sync::Mutex<()>,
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
            lifecycle: tokio::sync::Mutex::new(()),
        }
    }

    pub fn is_running(&self) -> bool {
        self.state.running.load(Ordering::SeqCst)
    }

    pub fn sync_profiles(&self, profiles: Vec<Profile>) {
        *self
            .state
            .profiles
            .write()
            .unwrap_or_else(|e| e.into_inner()) = profiles;
    }

    pub async fn start_on(
        &self,
        port_override: Option<u16>,
        profiles_override: Option<Vec<Profile>>,
    ) -> R<u16> {
        let _life = self.lifecycle.lock().await;
        if self.is_running() {
            return Ok(self.state.bound_port.load(Ordering::SeqCst) as u16);
        }
        if let Some(p) = profiles_override {
            self.sync_profiles(p);
        }
        let port = port_override.unwrap_or_else(|| {
            self.state
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .port
        });
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let listener = TcpListener::bind(addr).await.map_err(|e| {
            format!("Không mở được cổng 127.0.0.1:{port} ({e}). Hãy thử cổng khác.")
        })?;
        let actual_port = listener
            .local_addr()
            .map_err(|_| "Không đọc được cổng")?
            .port();
        let (tx, mut rx) = oneshot::channel::<()>();
        let gen = self.state.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self.shutdown.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        self.state
            .bound_port
            .store(actual_port as u64, Ordering::SeqCst);
        self.state.running.store(true, Ordering::SeqCst);

        let state = self.state.clone();
        let conn_limit = Arc::new(tokio::sync::Semaphore::new(128));
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => {
                        break;
                    }
                    accept = listener.accept() => {
                        let Ok((stream, _)) = accept else {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        };
                        let Ok(permit) = conn_limit.clone().try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let io = TokioIo::new(stream);
                        let st = state.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let svc = service_fn(move |req| {
                                let st = st.clone();
                                async move { Ok::<_, Infallible>(handle_request(st, req).await) }
                            });
                            let _ = http1::Builder::new()
                                .timer(TokioTimer::new())
                                .header_read_timeout(Duration::from_secs(15))
                                .serve_connection(io, svc)
                                .await;
                        });
                    }
                }
            }
            if state.generation.load(Ordering::SeqCst) == gen {
                state.running.store(false, Ordering::SeqCst);
                state.bound_port.store(0, Ordering::SeqCst);
            }
        });
        Ok(actual_port)
    }

    pub fn stop_sync(&self) {
        self.state.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(tx) = self
            .shutdown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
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
            if ct_eq(tok.trim(), expected) {
                return true;
            }
        }
    }
    if let Some(v) = req.headers().get("x-api-key").and_then(|h| h.to_str().ok()) {
        if ct_eq(v.trim(), expected) {
            return true;
        }
    }
    if let Some(v) = req
        .headers()
        .get("x-goog-api-key")
        .and_then(|h| h.to_str().ok())
    {
        if ct_eq(v.trim(), expected) {
            return true;
        }
    }
    if let Some(q) = req.uri().query() {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "key" && ct_eq(v, expected) {
                    return true;
                }
            }
        }
    }
    false
}

#[derive(Clone)]
enum CandidateTarget {
    Api(Profile),
    OAuth(oauth_pool::OAuthCandidate),
}

#[derive(Clone)]
struct Candidate {
    target: CandidateTarget,
    model: String,
}

impl Candidate {
    fn id(&self) -> &str {
        match &self.target {
            CandidateTarget::Api(p) => &p.id,
            CandidateTarget::OAuth(o) => &o.pool_id,
        }
    }
    fn name(&self) -> &str {
        match &self.target {
            CandidateTarget::Api(p) => &p.name,
            CandidateTarget::OAuth(o) => &o.label,
        }
    }
    fn protocol(&self) -> &str {
        match &self.target {
            CandidateTarget::Api(p) => &p.protocol,
            CandidateTarget::OAuth(o) => &o.protocol,
        }
    }
}

fn oauth_dirs() -> Option<(PathBuf, PathBuf)> {
    let dir = folder("LOCALAPPDATA").ok()?.join("OrbitDirect");
    let home = folder("USERPROFILE").ok()?;
    Some((dir, home))
}

fn push_unique(out: &mut Vec<Candidate>, cand: Candidate) {
    if !out
        .iter()
        .any(|existing| existing.id() == cand.id() && existing.model == cand.model)
    {
        out.push(cand);
    }
}

fn resolve_candidates(
    state: &RuntimeState,
    requested_model: &str,
    incoming_proto: &str,
) -> (String, Vec<Candidate>) {
    let cfg = state
        .config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let profiles = state
        .profiles
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let explicit_orbit_combo = requested_model.strip_prefix("orbit/");
    let requested_combo = explicit_orbit_combo.or_else(|| {
        cfg.combos
            .iter()
            .find(|c| c.id == requested_model)
            .map(|c| c.id.as_str())
    });

    // If caller explicitly targeted `orbit/<id>` and that combo does not exist, fail closed (BUG-27).
    if let Some(id) = explicit_orbit_combo {
        if !cfg.combos.iter().any(|c| c.id == id) {
            return (id.to_owned(), vec![]);
        }
    }

    let combo = requested_combo
        .and_then(|id| cfg.combos.iter().find(|c| c.id == id))
        .or_else(|| cfg.combos.iter().find(|c| c.id == cfg.active_combo))
        .or_else(|| cfg.combos.first());

    let combo_id = combo
        .map(|c| c.id.clone())
        .unwrap_or_else(|| "default".into());
    let combo_configured = requested_combo.is_some() || combo.is_some_and(|c| !c.steps.is_empty());
    let combo_all_disabled =
        combo.is_some_and(|c| !c.steps.is_empty() && c.steps.iter().all(|s| !s.enabled));
    // When every step in the active/requested Combo is disabled, return nothing immediately (BUG-39).
    if combo_all_disabled {
        return (combo_id, vec![]);
    }
    let allowed_profile_ids: Option<std::collections::HashSet<&str>> = if combo_configured {
        combo.map(|c| {
            c.steps
                .iter()
                .filter(|s| s.enabled && !s.profile_id.starts_with("oauth:"))
                .map(|s| s.profile_id.as_str())
                .collect()
        })
    } else {
        None
    };
    let mut out = vec![];
    let dirs = oauth_dirs();

    // Direct model matching MUST still respect the active Combo's enabled profile scope (BUG-39).
    if requested_combo.is_none() && !requested_model.is_empty() {
        for p in &profiles {
            if let Some(ref allowed) = allowed_profile_ids {
                if !allowed.contains(p.id.as_str()) {
                    continue;
                }
            } else if !cfg.allow_global_fallback
                && !combo_configured
                && (cfg.oauth_pools.codex_enabled || cfg.oauth_pools.gemini_enabled)
            {
                continue;
            }
            if p.ids().contains(&requested_model) {
                push_unique(
                    &mut out,
                    Candidate {
                        target: CandidateTarget::Api(p.clone()),
                        model: requested_model.to_owned(),
                    },
                );
            }
        }
    }

    if out.is_empty() {
        if let Some(c) = combo {
            for step in &c.steps {
                if !step.enabled {
                    continue;
                }
                if step.profile_id.starts_with("oauth:") {
                    if let Some((ref dir, ref home)) = dirs {
                        let model_hint = if step.model_override.trim().is_empty() {
                            requested_model
                        } else {
                            step.model_override.trim()
                        };
                        for oc in oauth_pool::expand_oauth_candidates(
                            dir,
                            home,
                            &step.profile_id,
                            model_hint,
                            cfg.quota_reserve_pct,
                        ) {
                            let model = if step.model_override.trim().is_empty() {
                                oc.model.clone()
                            } else {
                                step.model_override.trim().to_owned()
                            };
                            push_unique(
                                &mut out,
                                Candidate {
                                    target: CandidateTarget::OAuth(oc),
                                    model,
                                },
                            );
                        }
                    }
                    continue;
                }
                if let Some(p) = profiles.iter().find(|p| p.id == step.profile_id) {
                    let model = if step.model_override.trim().is_empty() {
                        p.model.clone()
                    } else {
                        step.model_override.trim().to_owned()
                    };
                    push_unique(
                        &mut out,
                        Candidate {
                            target: CandidateTarget::Api(p.clone()),
                            model,
                        },
                    );
                }
            }
        }
    }

    // Explicitly selected combos stay scoped. A configured default combo needs opt-in for global fallback.
    let allow_oauth_auto_append =
        !combo_configured || (requested_combo.is_none() && cfg.allow_global_fallback);
    if allow_oauth_auto_append {
        if let Some((ref dir, ref home)) = dirs {
            if cfg.oauth_pools.codex_enabled && matches!(incoming_proto, "responses" | "chat") {
                let mut ocs = oauth_pool::expand_oauth_candidates(
                    dir,
                    home,
                    "oauth:codex",
                    requested_model,
                    cfg.quota_reserve_pct,
                );
                if !cfg.oauth_pools.preferred_codex_ids.is_empty() {
                    ocs.sort_by_key(|c| {
                        cfg.oauth_pools
                            .preferred_codex_ids
                            .iter()
                            .position(|id| id == &c.account_id)
                            .unwrap_or(usize::MAX)
                    });
                }
                for oc in ocs {
                    push_unique(
                        &mut out,
                        Candidate {
                            model: oc.model.clone(),
                            target: CandidateTarget::OAuth(oc),
                        },
                    );
                }
            }
            if cfg.oauth_pools.gemini_enabled && incoming_proto == "genai" {
                let mut ocs = oauth_pool::expand_oauth_candidates(
                    dir,
                    home,
                    "oauth:gemini_cli",
                    requested_model,
                    cfg.quota_reserve_pct,
                );
                if !cfg.oauth_pools.preferred_gemini_ids.is_empty() {
                    ocs.sort_by_key(|c| {
                        cfg.oauth_pools
                            .preferred_gemini_ids
                            .iter()
                            .position(|id| id == &c.account_id)
                            .unwrap_or(usize::MAX)
                    });
                }
                for oc in ocs {
                    push_unique(
                        &mut out,
                        Candidate {
                            model: oc.model.clone(),
                            target: CandidateTarget::OAuth(oc),
                        },
                    );
                }
            }
        }
    }

    // Never silently fall back to unrelated/disabled profiles when a Combo is configured or a specific model missed (BUG-27, BUG-39).
    let allow_profile_fallback = !combo_all_disabled
        && (cfg.allow_global_fallback
            || (!combo_configured
                && requested_combo.is_none()
                && requested_model.is_empty()
                && !cfg.oauth_pools.codex_enabled
                && !cfg.oauth_pools.gemini_enabled));
    if out.is_empty() && allow_profile_fallback {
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
                target: CandidateTarget::Api(p),
            });
        }
    }

    let now = now_ms();
    let circuits = state.circuits.lock().unwrap_or_else(|e| e.into_inner());
    let mut ready = vec![];
    let mut cooling = vec![];
    for c in out {
        let open_until = circuits.get(c.id()).map(|st| st.open_until_ms).unwrap_or(0);
        if now >= open_until {
            ready.push(c);
        } else {
            cooling.push((open_until, c));
        }
    }
    if ready.is_empty() && !cooling.is_empty() {
        cooling.retain(|(_, c)| {
            circuits.get(c.id()).is_none_or(|s| {
                !matches!(s.last_status, 401 | 403 | 429 | 503)
                    && !matches!(
                        s.kind,
                        oauth_pool::RateLimitKind::QuotaExhausted
                            | oauth_pool::RateLimitKind::AuthFailed
                            | oauth_pool::RateLimitKind::VerificationRequired
                    )
            })
        });
        cooling.sort_by_key(|(until, _)| *until);
        ready = cooling.into_iter().map(|(_, c)| c).collect();
    }
    (combo_id, ready)
}

fn schedule(
    state: &RuntimeState,
    candidates: &mut [Candidate],
    session: Option<&str>,
    api_key_hash: Option<&str>,
) {
    use std::hash::{Hash, Hasher};
    let count = candidates.len();
    if count < 2 {
        return;
    }
    let (mode, scope) = {
        let cfg = state.config.read().unwrap_or_else(|e| e.into_inner());
        (cfg.scheduling, cfg.affinity_scope)
    };
    let sticky_key = match scope {
        AffinityScope::ApiKey => api_key_hash.or(session),
        AffinityScope::Session => session,
    };
    match mode {
        Scheduling::Ordered => (),
        Scheduling::Balanced => {
            candidates.rotate_left(state.rotation.fetch_add(1, Ordering::Relaxed) as usize % count)
        }
        Scheduling::Sticky | Scheduling::CacheFirst => {
            if let Some(key) = sticky_key.filter(|s| !s.is_empty() && s.len() <= 256) {
                candidates.sort_by_cached_key(|c| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    (key, c.id(), &c.model).hash(&mut h);
                    h.finish()
                });
            }
        }
        Scheduling::Fastest => {
            let logs = state.logs.lock().unwrap_or_else(|e| e.into_inner());
            candidates.sort_by_cached_key(|c| {
                let mut samples: Vec<_> = logs
                    .iter()
                    .filter(|l| {
                        l.profile_id == c.id()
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
    matches!(code, 408 | 429 | 500 | 502 | 503 | 504 | 529)
}

fn can_failover_next(kind: oauth_pool::RateLimitKind, is_oauth: bool) -> bool {
    match kind {
        oauth_pool::RateLimitKind::QuotaExhausted
        | oauth_pool::RateLimitKind::RateLimitExceeded
        | oauth_pool::RateLimitKind::ModelCapacity
        | oauth_pool::RateLimitKind::ServerError => true,
        oauth_pool::RateLimitKind::AuthFailed => is_oauth,
        oauth_pool::RateLimitKind::VerificationRequired
        | oauth_pool::RateLimitKind::Unknown
        | oauth_pool::RateLimitKind::None => false,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CandidateFailDecision {
    RetrySame(Duration),
    NextCandidate {
        lock_oauth_app: Option<&'static str>,
    },
    StopAndReturn,
}

#[allow(clippy::too_many_arguments)]
fn decide_failover(
    code: u16,
    kind: oauth_pool::RateLimitKind,
    oauth_app: Option<&'static str>,
    try_idx: u32,
    tries: u32,
    cache_first: bool,
    grace_used: bool,
    retry_after: Option<u64>,
    grace_retry_ms: u64,
) -> CandidateFailDecision {
    if matches!(code, 400 | 404 | 422) && kind == oauth_pool::RateLimitKind::Unknown {
        return CandidateFailDecision::StopAndReturn;
    }
    if matches!(code, 401 | 403)
        || matches!(
            kind,
            oauth_pool::RateLimitKind::AuthFailed | oauth_pool::RateLimitKind::VerificationRequired
        )
    {
        return if can_failover_next(kind, oauth_app.is_some()) {
            CandidateFailDecision::NextCandidate {
                lock_oauth_app: if kind == oauth_pool::RateLimitKind::AuthFailed {
                    oauth_app
                } else {
                    None
                },
            }
        } else {
            CandidateFailDecision::StopAndReturn
        };
    }
    if !is_retryable_status(code) {
        return CandidateFailDecision::StopAndReturn;
    }
    if kind == oauth_pool::RateLimitKind::QuotaExhausted || try_idx + 1 >= tries {
        return CandidateFailDecision::NextCandidate {
            lock_oauth_app: None,
        };
    }
    if cache_first && !grace_used && retry_after.is_none_or(|s| s <= 10) {
        let delay_ms = retry_after
            .map(|s| (s * 1000).min(10_000))
            .unwrap_or(grace_retry_ms);
        return CandidateFailDecision::RetrySame(Duration::from_millis(delay_ms));
    }
    if code == 429 || (code == 503 && retry_after.is_some()) {
        return CandidateFailDecision::NextCandidate {
            lock_oauth_app: None,
        };
    }
    CandidateFailDecision::RetrySame(Duration::from_millis(250))
}

async fn read_body_bounded(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Bytes, &'static str> {
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return Err("Phản hồi vượt quá giới hạn dung lượng");
    }
    let mut stream = resp.bytes_stream();
    let mut buf = bytes::BytesMut::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "Đọc phản hồi bị gián đoạn")?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err("Phản hồi vượt quá giới hạn dung lượng");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf.freeze())
}

fn trip_circuit(
    state: &RuntimeState,
    profile_id: &str,
    status: u16,
    kind: oauth_pool::RateLimitKind,
    err: &str,
    reset_secs: Option<u64>,
) {
    let (threshold, cooldown_ms) = {
        let c = state.config.read().unwrap_or_else(|e| e.into_inner());
        (c.cb_threshold.max(1), c.cb_cooldown_secs.max(5) * 1000)
    };
    let mut map = state.circuits.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(profile_id.to_owned()).or_default();
    entry.failures = entry.failures.saturating_add(1);
    entry.last_status = status;
    entry.kind = kind;
    entry.last_error = err.chars().take(240).collect();
    let open_now = matches!(status, 401 | 403 | 429)
        || matches!(
            kind,
            oauth_pool::RateLimitKind::QuotaExhausted
                | oauth_pool::RateLimitKind::AuthFailed
                | oauth_pool::RateLimitKind::VerificationRequired
        )
        || entry.failures >= threshold;
    if open_now {
        let wait_ms = reset_secs
            .map(|s| s.clamp(5, 86_400) * 1000)
            .unwrap_or(cooldown_ms);
        entry.open_until_ms = now_ms().saturating_add(wait_ms);
    }
}

fn reset_circuit(state: &RuntimeState, profile_id: &str) {
    let mut map = state.circuits.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(profile_id) {
        entry.failures = 0;
        entry.open_until_ms = 0;
        entry.last_status = 200;
        entry.kind = oauth_pool::RateLimitKind::None;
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
        "responses" => {
            let text = extract_text_from_response("responses", v);
            let id = v["id"].as_str().unwrap_or("resp_orbit");
            let model = v["model"].as_str().unwrap_or("orbit");
            let created = json!({
                "type": "response.created",
                "response": {"id": id, "object": "response", "model": model, "status": "in_progress", "output": []}
            });
            let delta = json!({
                "type": "response.output_text.delta",
                "output_index": 0,
                "content_index": 0,
                "delta": text
            });
            let completed = json!({
                "type": "response.completed",
                "response": v
            });
            Bytes::from(format!(
                "event: response.created\ndata: {created}\n\nevent: response.output_text.delta\ndata: {delta}\n\nevent: response.completed\ndata: {completed}\n\n"
            ))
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

fn percent_decode_basic(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn has_tool_content(incoming: &str, body: &Value) -> bool {
    if body["tools"].as_array().is_some_and(|a| !a.is_empty()) {
        return true;
    }
    match incoming {
        "anthropic" => body["messages"].as_array().is_some_and(|msgs| {
            msgs.iter().any(|m| {
                m["content"].as_array().is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|b| matches!(b["type"].as_str(), Some("tool_use" | "tool_result")))
                })
            })
        }),
        "responses" => body["input"].as_array().is_some_and(|items| {
            items.iter().any(|it| {
                matches!(
                    it["type"].as_str(),
                    Some("function_call" | "function_call_output")
                )
            })
        }),
        "genai" => body["contents"].as_array().is_some_and(|items| {
            items.iter().any(|c| {
                c["parts"].as_array().is_some_and(|parts| {
                    parts.iter().any(|p| {
                        p.get("functionCall").is_some() || p.get("functionResponse").is_some()
                    })
                })
            })
        }),
        _ => body["messages"].as_array().is_some_and(|msgs| {
            msgs.iter().any(|m| {
                m["role"] == "tool" || m["tool_calls"].as_array().is_some_and(|a| !a.is_empty())
            })
        }),
    }
}

fn sanitize_genai_model(model: &str) -> R<&str> {
    let m = model.trim().trim_start_matches("models/");
    if m.is_empty() || m.contains(['?', '#', '\r', '\n', ' ', '\t']) || m.contains("..") {
        return Err("Tên model Gemini không hợp lệ.".into());
    }
    Ok(m)
}

fn build_upstream_request(
    client: &reqwest::Client,
    p: &Profile,
    model: &str,
    stream: bool,
    is_compact: bool,
    payload: &Value,
    timeout: Option<Duration>,
) -> R<reqwest::RequestBuilder> {
    let url = p.url.trim_end_matches('/');
    let mut req = match p.protocol.as_str() {
        "genai" => {
            let clean_model = sanitize_genai_model(model)?;
            let method = if stream {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            };
            let base = root_url(url).trim_end_matches("/v1beta");
            let r = client.post(format!("{base}/v1beta/models/{clean_model}:{method}"));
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
            let endpoint = if is_compact {
                format!("{url}/responses/compact")
            } else {
                format!("{url}/responses")
            };
            let r = client.post(endpoint);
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
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    Ok(req.json(payload))
}

async fn handle_models(state: &RuntimeState, is_genai: bool) -> Response<RespBody> {
    let cfg = state
        .config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let profiles = state
        .profiles
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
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
    if !host_ok(&req) {
        return json_resp(
            StatusCode::FORBIDDEN,
            json!({"error": {"message": "Host header không được phép.", "type": "forbidden_host"}}),
        );
    }
    let path = req.uri().path().to_owned();
    let method = req.method().clone();

    if method == Method::GET && path == "/health" {
        let cfg = state.config.read().unwrap_or_else(|e| e.into_inner());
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

    let expected_token = state
        .config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .token
        .clone();
    if !auth_ok(&req, &expected_token) {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json!({"error": {"message": "Token nội bộ Orbit Router không hợp lệ.", "type": "auth_error"}}),
        );
    }

    if method == Method::GET && path == "/orbit/status" {
        let cfg = state
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let circuits = state
            .circuits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let oauth_accounts = oauth_dirs()
            .map(|(dir, _)| oauth_pool::list_oauth_accounts(&dir))
            .unwrap_or_default();
        return json_resp(
            StatusCode::OK,
            json!({
                "ok": true,
                "running": state.running.load(Ordering::SeqCst),
                "bound_port": state.bound_port.load(Ordering::SeqCst),
                "active_combo": cfg.active_combo,
                "scheduling": cfg.scheduling,
                "quota_reserve_pct": cfg.quota_reserve_pct,
                "oauth_pools": cfg.oauth_pools,
                "oauth_accounts": oauth_accounts,
                "circuits": circuits,
            }),
        );
    }

    if method == Method::GET && (path == "/v1/models" || path == "/models") {
        return handle_models(&state, false).await;
    }
    if method == Method::GET && path == "/v1beta/models" {
        return handle_models(&state, true).await;
    }

    let (incoming, url_model, url_stream, is_compact) =
        if method == Method::POST && path == "/v1/chat/completions" {
            ("chat", String::new(), false, false)
        } else if method == Method::POST
            && matches!(
                path.as_str(),
                "/v1/responses/compact" | "/backend-api/codex/responses/compact"
            )
        {
            ("responses", String::new(), false, true)
        } else if method == Method::POST
            && matches!(
                path.as_str(),
                "/v1/responses" | "/backend-api/codex/responses"
            )
        {
            ("responses", String::new(), false, false)
        } else if method == Method::POST && path == "/v1/messages" {
            ("anthropic", String::new(), false, false)
        } else if method == Method::POST && path.starts_with("/v1beta/models/") {
            let tail = &path["/v1beta/models/".len()..];
            let (m, act) = tail.split_once(':').unwrap_or((tail, "generateContent"));
            (
                "genai",
                percent_decode_basic(m),
                act.contains("stream"),
                false,
            )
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
    let api_key_hash = req
        .headers()
        .get(AUTHORIZATION)
        .or_else(|| req.headers().get("x-api-key"))
        .and_then(|v| v.to_str().ok())
        .map(|s| format!("{:x}", Sha256::digest(s.as_bytes()))[..16].to_owned());
    let bytes = match Limited::new(req.into_body(), 16 * 1024 * 1024)
        .collect()
        .await
    {
        Ok(b) => b.to_bytes(),
        Err(err) => {
            let too_large = err.to_string().to_ascii_lowercase().contains("limit");
            return json_resp(
                if too_large {
                    StatusCode::PAYLOAD_TOO_LARGE
                } else {
                    StatusCode::BAD_REQUEST
                },
                json!({"error": {"message": if too_large { "Nội dung yêu cầu vượt quá 16 MB." } else { "Không đọc được nội dung yêu cầu" }}}),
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
    let wants_stream = !is_compact && (url_stream || req_json["stream"].as_bool().unwrap_or(false));

    let (combo_id, mut candidates) = resolve_candidates(&state, &requested_model, incoming);
    if is_compact {
        candidates.retain(|c| c.protocol() == "responses");
        if candidates.is_empty() {
            return json_resp(
                StatusCode::NOT_IMPLEMENTED,
                json!({"error": {"message": "Nhà cung cấp hiện tại không hỗ trợ endpoint /v1/responses/compact.", "type": "unsupported_endpoint"}}),
            );
        }
    }
    schedule(
        &state,
        &mut candidates,
        session
            .as_deref()
            .or_else(|| req_json["prompt_cache_key"].as_str()),
        api_key_hash.as_deref(),
    );
    if candidates.is_empty() {
        return json_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": {"message": "No provider available. Check your fallback chain and rate limits."}}),
        );
    }

    let (timeout_secs, max_retries, scheduling_mode, grace_retry_ms, base_peek_secs) = {
        let c = state.config.read().unwrap_or_else(|e| e.into_inner());
        (
            c.timeout_secs.clamp(5, 300),
            c.max_retries.min(2),
            c.scheduling,
            c.grace_retry_ms.clamp(200, 10_000),
            c.stream_peek_secs.clamp(10, 180),
        )
    };
    let timeout = Duration::from_secs(timeout_secs);
    let first_byte_timeout = Duration::from_secs(oauth_pool::adaptive_ttft_secs(
        bytes.len(),
        oauth_pool::request_looks_thinking(&req_json),
        base_peek_secs,
    ));
    let cache_first = scheduling_mode == Scheduling::CacheFirst;
    let uses_tools = has_tool_content(incoming, &req_json);
    let total_start = Instant::now();
    let mut attempts = 0u32;
    let mut last_status = 502u16;
    let mut last_error = String::new();
    let mut locked_oauth_app: Option<&'static str> = None;

    for cand in &candidates {
        let oauth_app: Option<&'static str> = match &cand.target {
            CandidateTarget::OAuth(oc) if oc.app == "codex" => Some("codex"),
            CandidateTarget::OAuth(oc) if oc.app == "gemini_cli" => Some("gemini_cli"),
            _ => None,
        };
        if let Some(required_app) = locked_oauth_app {
            if oauth_app != Some(required_app) {
                continue;
            }
        }
        let cand_proto = cand.protocol();
        let native = incoming == cand_proto;
        if !native && uses_tools {
            continue;
        }
        let is_codex_oauth = matches!(
            &cand.target,
            CandidateTarget::OAuth(oc) if oc.app == "codex"
        );
        let is_gemini_oauth = matches!(
            &cand.target,
            CandidateTarget::OAuth(oc) if oc.app == "gemini_cli"
        );
        let upstream_stream = !is_compact && ((wants_stream && native) || is_codex_oauth);
        let mut upstream_body = if is_compact {
            let mut body = req_json.clone();
            if let Some(obj) = body.as_object_mut() {
                if !cand.model.is_empty() && cand.model != requested_model {
                    obj.insert("model".into(), json!(cand.model));
                }
            }
            body
        } else {
            translate_request(incoming, cand_proto, &req_json, &cand.model)
        };
        if !is_compact && !native && cand_proto != "genai" && !is_codex_oauth {
            if let Some(obj) = upstream_body.as_object_mut() {
                obj.insert("stream".into(), json!(false));
            }
        }

        let tries = if max_retries > 0 {
            1 + max_retries
        } else if cache_first {
            2
        } else {
            1
        };
        let mut grace_used = false;
        let mut candidate_failed: Option<(u16, oauth_pool::RateLimitKind, String, Option<u64>)> =
            None;
        for try_idx in 0..tries {
            attempts += 1;
            let call_start = Instant::now();
            let http_client = if upstream_stream {
                state.stream_client(timeout_secs)
            } else {
                state.client.clone()
            };
            let req_builder = match &cand.target {
                CandidateTarget::Api(profile) => match build_upstream_request(
                    &http_client,
                    profile,
                    &cand.model,
                    upstream_stream,
                    is_compact,
                    &upstream_body,
                    if upstream_stream { None } else { Some(timeout) },
                ) {
                    Ok(r) => r,
                    Err(msg) => {
                        return json_resp(
                            StatusCode::BAD_REQUEST,
                            json!({"error": {"message": msg, "type": "invalid_request_error"}}),
                        );
                    }
                },
                CandidateTarget::OAuth(oc) => {
                    let Some((dir, _)) = oauth_dirs() else {
                        return json_resp(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error": {"message": "Không tìm thấy thư mục Orbit."}}),
                        );
                    };
                    if oc.app == "codex" {
                        match oauth_pool::ensure_fresh_codex_token(
                            &state.client,
                            &dir,
                            &oc.account_id,
                            &oc.auth_json,
                        )
                        .await
                        {
                            Ok((token, acct)) => {
                                if is_compact {
                                    oauth_pool::build_codex_oauth_compact_request(
                                        &http_client,
                                        &token,
                                        &acct,
                                        &upstream_body,
                                        Some(timeout),
                                    )
                                } else {
                                    oauth_pool::build_codex_oauth_request(
                                        &http_client,
                                        &token,
                                        &acct,
                                        &upstream_body,
                                        if upstream_stream { None } else { Some(timeout) },
                                    )
                                }
                            }
                            Err(msg) => {
                                let (status, kind, error_type) =
                                    if accounts::codex_session::requires_sign_in(&msg) {
                                        (
                                            401,
                                            oauth_pool::RateLimitKind::AuthFailed,
                                            "authentication_error",
                                        )
                                    } else {
                                        (
                                            503,
                                            oauth_pool::RateLimitKind::ServerError,
                                            "temporarily_unavailable",
                                        )
                                    };
                                last_status = status;
                                last_error = msg.clone();
                                candidate_failed = Some((status, kind, msg.clone(), None));
                                match decide_failover(
                                    status,
                                    kind,
                                    oauth_app,
                                    try_idx,
                                    tries,
                                    cache_first,
                                    grace_used,
                                    None,
                                    grace_retry_ms,
                                ) {
                                    CandidateFailDecision::NextCandidate {
                                        lock_oauth_app: lock,
                                    } => {
                                        if lock.is_some() {
                                            locked_oauth_app = lock;
                                        }
                                        break;
                                    }
                                    _ => {
                                        trip_circuit(&state, cand.id(), status, kind, &msg, None);
                                        return json_resp(
                                            if status == 401 {
                                                StatusCode::UNAUTHORIZED
                                            } else {
                                                StatusCode::SERVICE_UNAVAILABLE
                                            },
                                            json!({"error": {"message": msg, "type": error_type}}),
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        let token = match oauth_pool::ensure_fresh_gemini_token(
                            &state.client,
                            &dir,
                            &oc.account_id,
                            &oc.auth_json,
                        )
                        .await
                        {
                            Ok(t) => t,
                            Err(msg) => {
                                last_status = 401;
                                last_error = msg.clone();
                                candidate_failed = Some((
                                    401,
                                    oauth_pool::RateLimitKind::AuthFailed,
                                    msg.clone(),
                                    None,
                                ));
                                match decide_failover(
                                    401,
                                    oauth_pool::RateLimitKind::AuthFailed,
                                    oauth_app,
                                    try_idx,
                                    tries,
                                    cache_first,
                                    grace_used,
                                    None,
                                    grace_retry_ms,
                                ) {
                                    CandidateFailDecision::NextCandidate {
                                        lock_oauth_app: lock,
                                    } => {
                                        if lock.is_some() {
                                            locked_oauth_app = lock;
                                        }
                                        break;
                                    }
                                    _ => {
                                        trip_circuit(
                                            &state,
                                            cand.id(),
                                            401,
                                            oauth_pool::RateLimitKind::AuthFailed,
                                            &msg,
                                            None,
                                        );
                                        return json_resp(
                                            StatusCode::UNAUTHORIZED,
                                            json!({"error": {"message": msg, "type": "authentication_error"}}),
                                        );
                                    }
                                }
                            }
                        };
                        let project = match oauth_pool::resolve_gemini_project(
                            &state.client,
                            &oc.pool_id,
                            &token,
                        )
                        .await
                        {
                            Ok(p) => p,
                            Err((code, kind, msg)) => {
                                if code < 500 {
                                    trip_circuit(&state, cand.id(), code, kind, msg, None);
                                }
                                let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                                state.record_log(RequestLogEntry {
                                    id: log_id,
                                    at_ms: now_ms(),
                                    incoming_protocol: incoming.into(),
                                    combo: combo_id.clone(),
                                    provider_name: cand.name().into(),
                                    profile_id: cand.id().into(),
                                    model: cand.model.clone(),
                                    status: code,
                                    ms: call_start.elapsed().as_millis() as u64,
                                    attempts,
                                    input_tokens: 0,
                                    output_tokens: 0,
                                    usage_known: false,
                                    error: msg.to_owned(),
                                });
                                return json_resp(
                                    StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                                    json!({"error": {"message": msg, "type": match code {401 => "authentication_error", 403 => "permission_error", 429 => "rate_limit_error", _ => "upstream_error"}}}),
                                );
                            }
                        };
                        match oauth_pool::build_gemini_oauth_request(
                            &http_client,
                            &token,
                            &project,
                            &cand.model,
                            upstream_stream,
                            &upstream_body,
                            if upstream_stream { None } else { Some(timeout) },
                        ) {
                            Ok(r) => r,
                            Err(msg) => {
                                return json_resp(
                                    StatusCode::BAD_REQUEST,
                                    json!({"error": {"message": msg, "type": "invalid_request_error"}}),
                                );
                            }
                        }
                    }
                }
            };
            let resp_res = req_builder.send().await;

            match resp_res {
                Ok(resp) => {
                    let status = resp.status();
                    let code = status.as_u16();
                    if status.is_success() {
                        let ct = resp
                            .headers()
                            .get(CONTENT_TYPE)
                            .and_then(|h| h.to_str().ok())
                            .unwrap_or("application/json")
                            .to_owned();
                        let is_sse = ct.to_ascii_lowercase().contains("event-stream");

                        if wants_stream && native && is_sse {
                            match oauth_pool::peek_sse_stream(
                                resp,
                                first_byte_timeout,
                                is_gemini_oauth,
                            )
                            .await
                            {
                                oauth_pool::PeekResult::Commit {
                                    prefix,
                                    stream,
                                    unwrapper,
                                } => {
                                    reset_circuit(&state, cand.id());
                                    let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                                    state.record_log(RequestLogEntry {
                                        id: log_id,
                                        at_ms: now_ms(),
                                        incoming_protocol: incoming.into(),
                                        combo: combo_id.clone(),
                                        provider_name: cand.name().into(),
                                        profile_id: cand.id().into(),
                                        model: cand.model.clone(),
                                        status: code,
                                        ms: call_start.elapsed().as_millis() as u64,
                                        attempts,
                                        input_tokens: 0,
                                        output_tokens: 0,
                                        usage_known: false,
                                        error: String::new(),
                                    });
                                    let mut tracker = StreamUsageTracker::new(
                                        state.clone(),
                                        log_id,
                                        cand.model.clone(),
                                    );
                                    for b in &prefix {
                                        tracker.feed(b);
                                    }
                                    let prefix_stream =
                                        futures_util::stream::iter(prefix.into_iter().map(|b| {
                                            Ok::<Frame<Bytes>, std::io::Error>(Frame::data(b))
                                        }));
                                    let tail = futures_util::stream::unfold(
                                        (stream, unwrapper, tracker, false),
                                        |(mut st, mut u_opt, mut tr, done)| async move {
                                            if done {
                                                return None;
                                            }
                                            loop {
                                                match st.next().await {
                                                    Some(Ok(b)) => {
                                                        if let Some(ref mut u) = u_opt {
                                                            match u.push(&b) {
                                                                Ok(Some(emitted)) => {
                                                                    tr.feed(&emitted);
                                                                    return Some((
                                                                        Ok(Frame::data(emitted)),
                                                                        (st, u_opt, tr, false),
                                                                    ));
                                                                }
                                                                Ok(None) => continue,
                                                                Err(msg) => {
                                                                    tr.flush();
                                                                    return Some((
                                                                        Err(std::io::Error::other(
                                                                            msg,
                                                                        )),
                                                                        (st, u_opt, tr, true),
                                                                    ));
                                                                }
                                                            }
                                                        } else {
                                                            tr.feed(&b);
                                                            return Some((
                                                                Ok(Frame::data(b)),
                                                                (st, u_opt, tr, false),
                                                            ));
                                                        }
                                                    }
                                                    Some(Err(e)) => {
                                                        tr.flush();
                                                        return Some((
                                                            Err(std::io::Error::other(e)),
                                                            (st, u_opt, tr, true),
                                                        ));
                                                    }
                                                    None => {
                                                        let flushed =
                                                            u_opt.as_mut().and_then(|u| u.finish());
                                                        if let Some(b) = flushed {
                                                            tr.feed(&b);
                                                            tr.flush();
                                                            return Some((
                                                                Ok(Frame::data(b)),
                                                                (st, u_opt, tr, true),
                                                            ));
                                                        }
                                                        tr.flush();
                                                        return None;
                                                    }
                                                }
                                            }
                                        },
                                    );
                                    let combined = oauth_pool::SyncBoxStream::new(Box::pin(
                                        prefix_stream.chain(tail),
                                    ));
                                    let mut out = Response::new(http_body_util::BodyExt::boxed(
                                        StreamBody::new(combined),
                                    ));
                                    *out.status_mut() = status;
                                    out.headers_mut().insert(
                                        CONTENT_TYPE,
                                        HeaderValue::from_static(
                                            "text/event-stream; charset=utf-8",
                                        ),
                                    );
                                    return out;
                                }
                                oauth_pool::PeekResult::Failover {
                                    code: fcode,
                                    kind,
                                    reset_secs,
                                    message,
                                } => {
                                    // Non-retryable client errors: return immediately without tripping circuit or rotating accounts.
                                    if matches!(fcode, 400 | 404 | 422)
                                        && kind == oauth_pool::RateLimitKind::Unknown
                                    {
                                        return json_resp(
                                            StatusCode::from_u16(fcode)
                                                .unwrap_or(StatusCode::BAD_REQUEST),
                                            json!({"error": {"message": message, "type": "invalid_request_error"}}),
                                        );
                                    }
                                    last_status = fcode;
                                    last_error = message.clone();
                                    candidate_failed =
                                        Some((fcode, kind, message.clone(), reset_secs));
                                    if !can_failover_next(kind, oauth_app.is_some()) {
                                        trip_circuit(
                                            &state,
                                            cand.id(),
                                            fcode,
                                            kind,
                                            &message,
                                            reset_secs,
                                        );
                                        let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                                        state.record_log(RequestLogEntry {
                                            id: log_id,
                                            at_ms: now_ms(),
                                            incoming_protocol: incoming.into(),
                                            combo: combo_id.clone(),
                                            provider_name: cand.name().into(),
                                            profile_id: cand.id().into(),
                                            model: cand.model.clone(),
                                            status: fcode,
                                            ms: call_start.elapsed().as_millis() as u64,
                                            attempts,
                                            input_tokens: 0,
                                            output_tokens: 0,
                                            usage_known: false,
                                            error: message.clone(),
                                        });
                                        return json_resp(
                                            StatusCode::from_u16(fcode)
                                                .unwrap_or(StatusCode::FORBIDDEN),
                                            json!({"error": {"message": message, "type": if kind == oauth_pool::RateLimitKind::VerificationRequired { "permission_error" } else { "authentication_error" }}}),
                                        );
                                    }
                                    if kind == oauth_pool::RateLimitKind::AuthFailed {
                                        locked_oauth_app = oauth_app;
                                        break;
                                    }
                                    if cache_first
                                        && !grace_used
                                        && try_idx + 1 < tries
                                        && matches!(
                                            kind,
                                            oauth_pool::RateLimitKind::RateLimitExceeded
                                                | oauth_pool::RateLimitKind::ModelCapacity
                                                | oauth_pool::RateLimitKind::ServerError
                                        )
                                    {
                                        grace_used = true;
                                        tokio::time::sleep(Duration::from_millis(grace_retry_ms))
                                            .await;
                                        continue;
                                    }
                                    break;
                                }
                            }
                        }

                        let body_bytes = match read_body_bounded(resp, 16 * 1024 * 1024).await {
                            Ok(b) => b,
                            Err(msg) => {
                                last_status = 502;
                                last_error = msg.into();
                                candidate_failed = Some((
                                    502,
                                    oauth_pool::RateLimitKind::ServerError,
                                    last_error.clone(),
                                    None,
                                ));
                                break;
                            }
                        };

                        let parsed_opt = if is_codex_oauth {
                            let checked = if is_sse {
                                oauth_pool::collect_responses_sse_to_json(&body_bytes)
                            } else {
                                oauth_pool::validate_codex_json(&body_bytes)
                            };
                            match checked {
                                Ok(v) => Some(v),
                                Err((fcode, kind, reset_secs, msg)) => {
                                    // Never forward failed/incomplete SSE with HTTP 200 or reset circuit (BUG-36).
                                    last_status = fcode;
                                    last_error = msg.clone();
                                    candidate_failed = Some((fcode, kind, msg.clone(), reset_secs));
                                    match decide_failover(
                                        fcode,
                                        kind,
                                        oauth_app,
                                        try_idx,
                                        tries,
                                        cache_first,
                                        grace_used,
                                        None,
                                        grace_retry_ms,
                                    ) {
                                        CandidateFailDecision::StopAndReturn => {
                                            trip_circuit(
                                                &state,
                                                cand.id(),
                                                fcode,
                                                kind,
                                                &msg,
                                                reset_secs,
                                            );
                                            let log_id =
                                                state.log_seq.fetch_add(1, Ordering::SeqCst);
                                            state.record_log(RequestLogEntry {
                                                id: log_id,
                                                at_ms: now_ms(),
                                                incoming_protocol: incoming.into(),
                                                combo: combo_id.clone(),
                                                provider_name: cand.name().into(),
                                                profile_id: cand.id().into(),
                                                model: cand.model.clone(),
                                                status: fcode,
                                                ms: call_start.elapsed().as_millis() as u64,
                                                attempts,
                                                input_tokens: 0,
                                                output_tokens: 0,
                                                usage_known: false,
                                                error: msg.clone(),
                                            });
                                            return json_resp(
                                                StatusCode::from_u16(fcode)
                                                    .unwrap_or(StatusCode::BAD_GATEWAY),
                                                json!({"error": {"message": msg, "type": "upstream_sse_error"}}),
                                            );
                                        }
                                        CandidateFailDecision::NextCandidate {
                                            lock_oauth_app: lock,
                                        } => {
                                            if lock.is_some() {
                                                locked_oauth_app = lock;
                                            }
                                            break;
                                        }
                                        CandidateFailDecision::RetrySame(delay) => {
                                            grace_used = true;
                                            tokio::time::sleep(delay).await;
                                            continue;
                                        }
                                    }
                                }
                            }
                        } else if is_gemini_oauth {
                            serde_json::from_slice::<Value>(&body_bytes)
                                .ok()
                                .map(|v| v.get("response").cloned().unwrap_or(v))
                        } else {
                            serde_json::from_slice::<Value>(&body_bytes).ok()
                        };
                        if is_compact {
                            reset_circuit(&state, cand.id());
                            let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                            state.record_log(RequestLogEntry {
                                id: log_id,
                                at_ms: now_ms(),
                                incoming_protocol: incoming.into(),
                                combo: combo_id.clone(),
                                provider_name: cand.name().into(),
                                profile_id: cand.id().into(),
                                model: cand.model.clone(),
                                status: code,
                                ms: call_start.elapsed().as_millis() as u64,
                                attempts,
                                input_tokens: 0,
                                output_tokens: 0,
                                usage_known: false,
                                error: String::new(),
                            });
                            let mut out = Response::new(http_body_util::BodyExt::boxed(
                                Full::new(body_bytes).map_err(|never| match never {}),
                            ));
                            *out.status_mut() = status;
                            if let Ok(hv) = HeaderValue::from_str(&ct) {
                                out.headers_mut().insert(CONTENT_TYPE, hv);
                            }
                            return out;
                        }
                        if let Some(parsed) = parsed_opt {
                            reset_circuit(&state, cand.id());
                            let parsed_has_usage = has_usage_field(&parsed);
                            let (final_json, (in_t, out_t, cr_t, cw_t)) =
                                translate_response(incoming, cand_proto, parsed, &cand.model);
                            let known =
                                parsed_has_usage || in_t > 0 || out_t > 0 || cr_t > 0 || cw_t > 0;
                            state.record_usage(&cand.model, in_t, out_t, cr_t, cw_t);
                            let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                            state.record_log(RequestLogEntry {
                                id: log_id,
                                at_ms: now_ms(),
                                incoming_protocol: incoming.into(),
                                combo: combo_id.clone(),
                                provider_name: cand.name().into(),
                                profile_id: cand.id().into(),
                                model: cand.model.clone(),
                                status: code,
                                ms: call_start.elapsed().as_millis() as u64,
                                attempts,
                                input_tokens: in_t,
                                output_tokens: out_t,
                                usage_known: known,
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

                        // Never forward raw unparsed SSE to a non-streaming client as HTTP 200 (BUG-36).
                        if !wants_stream && is_sse {
                            last_status = 502;
                            last_error = "Phản hồi SSE không thể chuyển sang JSON.".into();
                            candidate_failed = Some((
                                502,
                                oauth_pool::RateLimitKind::ServerError,
                                last_error.clone(),
                                None,
                            ));
                            break;
                        }
                        reset_circuit(&state, cand.id());
                        let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                        state.record_log(RequestLogEntry {
                            id: log_id,
                            at_ms: now_ms(),
                            incoming_protocol: incoming.into(),
                            combo: combo_id.clone(),
                            provider_name: cand.name().into(),
                            profile_id: cand.id().into(),
                            model: cand.model.clone(),
                            status: code,
                            ms: call_start.elapsed().as_millis() as u64,
                            attempts,
                            input_tokens: 0,
                            output_tokens: 0,
                            usage_known: false,
                            error: String::new(),
                        });
                        return full_resp(status, body_bytes, &ct);
                    }

                    // Non-2xx response — read body strictly bounded before allocating (BUG-31).
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                        .map(|s| s.clamp(1, 86400));
                    let upstream_ct = resp
                        .headers()
                        .get(CONTENT_TYPE)
                        .and_then(|h| h.to_str().ok())
                        .unwrap_or("application/json; charset=utf-8")
                        .to_owned();
                    let raw = match read_body_bounded(resp, 256 * 1024).await {
                        Ok(b) => b,
                        Err(read_err) => {
                            if is_retryable_status(code) {
                                last_status = code;
                                last_error = read_err.into();
                                candidate_failed = Some((
                                    code,
                                    oauth_pool::RateLimitKind::ServerError,
                                    last_error.clone(),
                                    retry_after,
                                ));
                                break;
                            }
                            return json_resp(
                                StatusCode::BAD_GATEWAY,
                                json!({"error": {"message": read_err, "type": "upstream_read_error"}}),
                            );
                        }
                    };
                    let body_snippet = String::from_utf8_lossy(&raw[..raw.len().min(65536)]);
                    let (kind, reset_secs) =
                        oauth_pool::classify_error(code, &body_snippet, retry_after);
                    let reason = match kind {
                        oauth_pool::RateLimitKind::QuotaExhausted => "quota exhausted",
                        oauth_pool::RateLimitKind::RateLimitExceeded => "rate limit",
                        oauth_pool::RateLimitKind::ModelCapacity => "model capacity",
                        oauth_pool::RateLimitKind::VerificationRequired => "verification required",
                        oauth_pool::RateLimitKind::AuthFailed => "authorization",
                        oauth_pool::RateLimitKind::ServerError => "upstream server",
                        _ => "request",
                    };
                    let err_msg = format!("HTTP {code} · {reason}");
                    last_status = code;
                    last_error = err_msg.clone();
                    if matches!(code, 401 | 403)
                        || matches!(
                            kind,
                            oauth_pool::RateLimitKind::AuthFailed
                                | oauth_pool::RateLimitKind::VerificationRequired
                        )
                    {
                        if can_failover_next(kind, oauth_app.is_some()) {
                            // OAuth AuthFailed may only rotate within the same OAuth app (BUG-32).
                            candidate_failed = Some((code, kind, err_msg, reset_secs));
                            locked_oauth_app = oauth_app;
                            break;
                        }
                        trip_circuit(&state, cand.id(), code, kind, &err_msg, reset_secs);
                        let log_id = state.log_seq.fetch_add(1, Ordering::SeqCst);
                        state.record_log(RequestLogEntry {
                            id: log_id,
                            at_ms: now_ms(),
                            incoming_protocol: incoming.into(),
                            combo: combo_id.clone(),
                            provider_name: cand.name().into(),
                            profile_id: cand.id().into(),
                            model: cand.model.clone(),
                            status: code,
                            ms: call_start.elapsed().as_millis() as u64,
                            attempts,
                            input_tokens: 0,
                            output_tokens: 0,
                            usage_known: false,
                            error: err_msg,
                        });
                        return full_resp(status, raw, &upstream_ct);
                    }
                    if is_retryable_status(code) {
                        candidate_failed = Some((code, kind, err_msg, reset_secs));
                        let hard_stop = kind == oauth_pool::RateLimitKind::QuotaExhausted;
                        if hard_stop || try_idx + 1 >= tries {
                            break;
                        }
                        if cache_first && !grace_used && retry_after.is_none_or(|s| s <= 10) {
                            grace_used = true;
                            let delay_ms = retry_after
                                .map(|s| (s * 1000).min(10_000))
                                .unwrap_or(grace_retry_ms);
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            continue;
                        }
                        if code == 429 || (code == 503 && retry_after.is_some()) {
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
                        provider_name: cand.name().into(),
                        profile_id: cand.id().into(),
                        model: cand.model.clone(),
                        status: code,
                        ms: call_start.elapsed().as_millis() as u64,
                        attempts,
                        input_tokens: 0,
                        output_tokens: 0,
                        usage_known: false,
                        error: err_msg,
                    });
                    return full_resp(status, raw, &upstream_ct);
                }
                Err(e) => {
                    last_status = if e.is_timeout() { 504 } else { 502 };
                    last_error = if e.is_timeout() {
                        "Hết thời gian chờ phản hồi".into()
                    } else {
                        "Lỗi kết nối tới nhà cung cấp".into()
                    };
                    candidate_failed = Some((
                        last_status,
                        oauth_pool::RateLimitKind::ServerError,
                        last_error.clone(),
                        None,
                    ));
                    if try_idx + 1 >= tries {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
        if let Some((code, kind, msg, reset_secs)) = candidate_failed {
            trip_circuit(&state, cand.id(), code, kind, &msg, reset_secs);
        }
    }

    if attempts == 0 && uses_tools {
        return json_resp(
            StatusCode::BAD_REQUEST,
            json!({
                "error": {
                    "message": "Yêu cầu có công cụ (tools) cần nhà cung cấp cùng giao thức.",
                    "type": "incompatible_tool_protocol",
                }
            }),
        );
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
        usage_known: false,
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
    let cfg = rm
        .state
        .config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let running = rm.is_running();
    let bound_port = rm.state.bound_port.load(Ordering::SeqCst);
    let circuits = rm
        .state
        .circuits
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let logs: Vec<RequestLogEntry> = rm
        .state
        .logs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect();
    let usage = rm
        .state
        .usage
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let oauth_accounts = oauth_dirs()
        .map(|(dir, _)| oauth_pool::list_oauth_accounts(&dir))
        .unwrap_or_default();
    Ok(json!({
        "running": running,
        "bound_port": bound_port,
        "config": cfg,
        "circuits": circuits,
        "logs": logs,
        "usage": usage,
        "oauth_accounts": oauth_accounts,
        "now_ms": now_ms(),
    }))
}

#[tauri::command]
pub fn router_save_config(rm: tauri::State<'_, RouterManager>, config: RouterConfig) -> R<Value> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    fs::create_dir_all(&dir).map_err(|_| "Không tạo được kho Orbit")?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("lock"))
        .map_err(|_| "Không mở được kho")?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "Orbit đang bận")?;
    let mut cfg = config;
    validate_config(&mut cfg)?;
    save_config(&dir, &cfg)?;
    *rm.state.config.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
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
    let mut map = rm.state.circuits.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(id) = profile_id {
        map.remove(&id);
    } else {
        map.clear();
    }
    Ok(Value::Null)
}

#[tauri::command]
pub fn router_clear_logs(rm: tauri::State<'_, RouterManager>) -> R<Value> {
    rm.state
        .logs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    Ok(Value::Null)
}

#[tauri::command]
pub fn router_regenerate_token(rm: tauri::State<'_, RouterManager>) -> R<Value> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    fs::create_dir_all(&dir).map_err(|_| "Không tạo được kho Orbit")?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("lock"))
        .map_err(|_| "Không mở được kho")?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "Orbit đang bận")?;
    let mut cfg = rm
        .state
        .config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    cfg.token = generate_local_token();
    save_config(&dir, &cfg)?;
    *rm.state.config.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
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
            affinity_scope: AffinityScope::Session,
            grace_retry_ms: 200,
            stream_peek_secs: 10,
            quota_reserve_pct: 5,
            oauth_pools: oauth_pool::OAuthPoolConfig::default(),
            allow_global_fallback: false,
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
            lifecycle: tokio::sync::Mutex::new(()),
        };
        let first = |mode, id| {
            rm.state.config.write().unwrap().scheduling = mode;
            let (_, mut choices) = resolve_candidates(&rm.state, "orbit/default", "chat");
            schedule(&rm.state, &mut choices, id, Some("key-hash-1"));
            choices[0].id().to_owned()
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
        assert_eq!(
            first(Scheduling::CacheFirst, Some("conversation")),
            first(Scheduling::CacheFirst, Some("conversation"))
        );
        assert_eq!(first(Scheduling::Sticky, None), "p1");
        assert_eq!(first(Scheduling::Fastest, None), "p1");
        rm.state.config.write().unwrap().scheduling = Scheduling::Ordered;
        let proxy_port = rm.start_on(Some(0), None).await.unwrap();
        let client = reqwest::Client::new();

        // 0. /orbit/status requires token and returns non-secret pool state
        let status_unauth = client
            .get(format!("http://127.0.0.1:{proxy_port}/orbit/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(status_unauth.status().as_u16(), 401);
        let status_ok = client
            .get(format!("http://127.0.0.1:{proxy_port}/orbit/status"))
            .bearer_auth("orbit-local-testtoken")
            .send()
            .await
            .unwrap();
        assert_eq!(status_ok.status().as_u16(), 200);
        let status_json: Value = status_ok.json().await.unwrap();
        assert_eq!(status_json["ok"], true);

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

    #[test]
    fn responses_sse_and_security_helpers() {
        let sse = synthetic_sse_from_response(
            "responses",
            &json!({"id":"r1","model":"gpt-5","output":[{"type":"message","content":[{"type":"output_text","text":"hello world"}]}]}),
        );
        let text = String::from_utf8_lossy(&sse);
        assert!(text.contains("event: response.created"));
        assert!(text.contains("event: response.output_text.delta"));
        assert!(text.contains("hello world"));
        assert!(text.contains("event: response.completed"));
        assert!(ct_eq("orbit-local-abc", "orbit-local-abc"));
        assert!(!ct_eq("orbit-local-abc", "orbit-local-abd"));
        assert!(!ct_eq("short", "longer"));
        let mut bad = RouterConfig::default();
        bad.combos[0].id = "bad/id".into();
        assert!(validate_config(&mut bad).is_err());
        let mut bad_port = RouterConfig {
            port: 80,
            ..Default::default()
        };
        assert!(validate_config(&mut bad_port).is_err());
        let mut bad_tok = RouterConfig {
            token: "abc\r\ndef".into(),
            ..Default::default()
        };
        assert!(validate_config(&mut bad_tok).is_err());
    }

    #[tokio::test]
    async fn compact_endpoint_forwards_to_responses_compact_and_rejects_non_responses() {
        let seen_path = Arc::new(Mutex::new(String::new()));
        let seen_stream = Arc::new(Mutex::new(None::<Value>));
        let path_ref = seen_path.clone();
        let stream_ref = seen_stream.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                let path = req.uri().path().to_owned();
                let path_ref = path_ref.clone();
                let stream_ref = stream_ref.clone();
                async move {
                    let b = Limited::new(req.into_body(), 1024 * 1024)
                        .collect()
                        .await
                        .unwrap()
                        .to_bytes();
                    let body: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    *path_ref.lock().unwrap() = path;
                    *stream_ref.lock().unwrap() = body.get("stream").cloned();
                    Ok::<_, std::convert::Infallible>(json_resp(
                        StatusCode::OK,
                        json!({"object": "response.compaction", "output": []}),
                    ))
                }
            });
            let mut stop_rx = std::pin::pin!(stop_rx);
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    Ok((stream, _)) = listener.accept() => {
                        let io = TokioIo::new(stream);
                        let svc = svc.clone();
                        tokio::spawn(async move {
                            let _ = http1::Builder::new().serve_connection(io, svc).await;
                        });
                    }
                }
            }
        });

        let cfg = RouterConfig {
            port: 0,
            token: "orbit-local-compacttest".into(),
            active_combo: "default".into(),
            combos: vec![Combo {
                id: "default".into(),
                name: "Default".into(),
                steps: vec![ComboStep {
                    profile_id: "r1".into(),
                    model_override: String::new(),
                    tier: "tier1".into(),
                    enabled: true,
                }],
            }],
            ..Default::default()
        };
        let resp_profile = Profile {
            id: "r1".into(),
            name: "Responses Upstream".into(),
            vendor: "Custom".into(),
            protocol: "responses".into(),
            url: format!("http://127.0.0.1:{port}/v1"),
            model: "gpt-5".into(),
            extra: vec![],
            contexts: Default::default(),
            key: String::new(),
            tier: "cheap".into(),
            note: String::new(),
        };
        let rm = RouterManager {
            state: Arc::new(RuntimeState::new(cfg, vec![resp_profile])),
            shutdown: Mutex::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
        };
        let proxy_port = rm.start_on(Some(0), None).await.unwrap();
        let client = reqwest::Client::new();
        let res = client
            .post(format!(
                "http://127.0.0.1:{proxy_port}/v1/responses/compact"
            ))
            .bearer_auth("orbit-local-compacttest")
            .json(&json!({"model": "orbit/default", "input": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let j: Value = res.json().await.unwrap();
        assert_eq!(j["object"], "response.compaction");
        assert_eq!(seen_path.lock().unwrap().as_str(), "/v1/responses/compact");
        assert!(seen_stream.lock().unwrap().is_none());

        // Switching to a chat-only provider must return 501 Not Implemented (never silently proxy to /responses).
        let chat_profile = Profile {
            id: "r1".into(),
            name: "Chat Only".into(),
            vendor: "Custom".into(),
            protocol: "chat".into(),
            url: format!("http://127.0.0.1:{port}/v1"),
            model: "gpt-5".into(),
            extra: vec![],
            contexts: Default::default(),
            key: String::new(),
            tier: "cheap".into(),
            note: String::new(),
        };
        rm.sync_profiles(vec![chat_profile]);
        let res_501 = client
            .post(format!(
                "http://127.0.0.1:{proxy_port}/v1/responses/compact"
            ))
            .bearer_auth("orbit-local-compacttest")
            .json(&json!({"model": "orbit/default", "input": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(res_501.status().as_u16(), 501);
        rm.stop_sync();
        let _ = stop_tx.send(());
    }

    #[test]
    fn stream_usage_tracker_records_all_protocols_once() {
        let state = Arc::new(RuntimeState::new(RouterConfig::default(), vec![]));
        let make_log = |id: u64, model: &str| {
            state.record_log(RequestLogEntry {
                id,
                at_ms: 0,
                incoming_protocol: "chat".into(),
                combo: "default".into(),
                provider_name: "p".into(),
                profile_id: "p1".into(),
                model: model.into(),
                status: 200,
                ms: 1,
                attempts: 1,
                input_tokens: 0,
                output_tokens: 0,
                usage_known: false,
                error: String::new(),
            });
        };

        // Responses API
        make_log(1, "gpt-5");
        let mut t1 = StreamUsageTracker::new(state.clone(), 1, "gpt-5".into());
        t1.feed(b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":120,\"output_tokens\":45,\"input_tokens_details\":{\"cached_tokens\":30}}}}\n\n");
        t1.flush();
        t1.flush(); // idempotent

        // Chat Completions
        make_log(2, "chat-m");
        let mut t2 = StreamUsageTracker::new(state.clone(), 2, "chat-m".into());
        t2.feed(b"data: {\"usage\":{\"prompt_tokens\":50,\"completion_tokens\":20}}\n\n");
        drop(t2); // records on drop too

        // Anthropic
        make_log(3, "claude-m");
        let mut t3 = StreamUsageTracker::new(state.clone(), 3, "claude-m".into());
        t3.feed(b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":80,\"cache_read_input_tokens\":10,\"cache_creation_input_tokens\":5}}}\n\n");
        t3.feed(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":33}}\n\n");
        t3.flush();

        // Gemini
        make_log(4, "gemini-m");
        let mut t4 = StreamUsageTracker::new(state.clone(), 4, "gemini-m".into());
        t4.feed(b"data: {\"usageMetadata\":{\"promptTokenCount\":40,\"candidatesTokenCount\":15,\"cachedContentTokenCount\":8}}\n\n");
        t4.flush();

        {
            let usage = state.usage.lock().unwrap();
            assert_eq!(usage["gpt-5"], [120, 45, 30, 0, 1]);
            assert_eq!(usage["chat-m"], [50, 20, 0, 0, 1]);
            assert_eq!(usage["claude-m"], [80, 33, 10, 5, 1]);
            assert_eq!(usage["gemini-m"], [40, 15, 8, 0, 1]);
        }
        {
            let logs = state.logs.lock().unwrap();
            assert_eq!(logs.iter().find(|e| e.id == 1).unwrap().input_tokens, 120);
            assert!(logs.iter().find(|e| e.id == 1).unwrap().usage_known);
            assert_eq!(logs.iter().find(|e| e.id == 3).unwrap().output_tokens, 33);
        }

        // BUG-19: multiline CRLF SSE event with split UTF-8 and >64 KiB payload
        make_log(5, "gpt-big");
        let mut t5 = StreamUsageTracker::new(state.clone(), 5, "gpt-big".into());
        let pad = "a".repeat(70_000);
        let big_event = format!(
            "data: {{\"type\":\"response.completed\",\r\ndata: \"pad\":\"{pad} 🚀\",\r\ndata: \"response\":{{\"usage\":{{\"input_tokens\":77,\"output_tokens\":19}}}}}}\r\n\r\n"
        );
        for chunk in big_event.as_bytes().chunks(13) {
            t5.feed(chunk);
        }
        t5.flush();
        let logs2 = state.logs.lock().unwrap();
        let e5 = logs2.iter().find(|e| e.id == 5).unwrap();
        assert_eq!(
            (e5.input_tokens, e5.output_tokens, e5.usage_known),
            (77, 19, true)
        );
    }

    #[test]
    fn resolve_candidates_never_falls_back_to_disabled_or_missing_combo() {
        let p_other = Profile {
            id: "other-prof".into(),
            name: "Other".into(),
            vendor: "Custom".into(),
            protocol: "chat".into(),
            url: "http://127.0.0.1:9999/v1".into(),
            model: "m".into(),
            extra: vec![],
            contexts: Default::default(),
            key: String::new(),
            tier: "cheap".into(),
            note: String::new(),
        };
        // All steps disabled -> MUST NOT fall back to `other-prof`
        let cfg_disabled = RouterConfig {
            active_combo: "c1".into(),
            combos: vec![Combo {
                id: "c1".into(),
                name: "Scoped".into(),
                steps: vec![ComboStep {
                    profile_id: "other-prof".into(),
                    model_override: String::new(),
                    tier: "tier1".into(),
                    enabled: false,
                }],
            }],
            ..Default::default()
        };
        let s1 = RuntimeState::new(cfg_disabled, vec![p_other.clone()]);
        assert!(resolve_candidates(&s1, "orbit/c1", "chat").1.is_empty());
        assert!(resolve_candidates(&s1, "", "chat").1.is_empty());

        // Deleted profile referenced in combo -> MUST NOT fall back to `other-prof`
        let cfg_deleted = RouterConfig {
            active_combo: "c2".into(),
            combos: vec![Combo {
                id: "c2".into(),
                name: "Deleted".into(),
                steps: vec![ComboStep {
                    profile_id: "missing-id".into(),
                    model_override: String::new(),
                    tier: "tier1".into(),
                    enabled: true,
                }],
            }],
            ..Default::default()
        };
        let s2 = RuntimeState::new(cfg_deleted, vec![p_other.clone()]);
        assert!(resolve_candidates(&s2, "orbit/c2", "chat").1.is_empty());

        // Unknown explicit orbit/<combo> -> MUST NOT fall back
        assert!(resolve_candidates(&s2, "orbit/nope", "chat").1.is_empty());

        // Global fallback opt-in allows falling back when combo has enabled-but-deleted steps
        let mut cfg_opt_in = RouterConfig {
            active_combo: "c2".into(),
            allow_global_fallback: true,
            combos: vec![Combo {
                id: "c2".into(),
                name: "OptIn".into(),
                steps: vec![ComboStep {
                    profile_id: "missing-id".into(),
                    model_override: String::new(),
                    tier: "tier1".into(),
                    enabled: true,
                }],
            }],
            ..Default::default()
        };
        let _ = &mut cfg_opt_in;
        let s3 = RuntimeState::new(cfg_opt_in, vec![p_other.clone()]);
        assert_eq!(resolve_candidates(&s3, "orbit/c2", "chat").1.len(), 1);

        // BUG-39: direct model name MUST NOT bypass active Combo scope or disabled steps
        let p_allowed = Profile {
            id: "p1".into(),
            name: "P1".into(),
            vendor: "Custom".into(),
            protocol: "chat".into(),
            url: "http://127.0.0.1:9998/v1".into(),
            model: "model-p1".into(),
            extra: vec![],
            contexts: Default::default(),
            key: String::new(),
            tier: "cheap".into(),
            note: String::new(),
        };
        let cfg_scoped = RouterConfig {
            active_combo: "only-p1".into(),
            combos: vec![Combo {
                id: "only-p1".into(),
                name: "Only P1".into(),
                steps: vec![ComboStep {
                    profile_id: "p1".into(),
                    model_override: String::new(),
                    tier: "tier1".into(),
                    enabled: true,
                }],
            }],
            ..Default::default()
        };
        let s4 = RuntimeState::new(cfg_scoped, vec![p_allowed.clone(), p_other.clone()]);
        // Requesting model belonging to P2 (`m`) when Combo only allows P1 must NOT select P2
        let picked = resolve_candidates(&s4, "m", "chat").1;
        assert!(picked.iter().all(|c| c.id() == "p1"));
        // All-disabled Combo requesting P1's model directly must return empty
        let s5 = RuntimeState::new(
            RouterConfig {
                active_combo: "c1".into(),
                combos: vec![Combo {
                    id: "c1".into(),
                    name: "Off".into(),
                    steps: vec![ComboStep {
                        profile_id: "p1".into(),
                        model_override: String::new(),
                        tier: "tier1".into(),
                        enabled: false,
                    }],
                }],
                ..Default::default()
            },
            vec![p_allowed.clone()],
        );
        assert!(resolve_candidates(&s5, "model-p1", "chat").1.is_empty());
        // Empty Combo with non-matching model and allow_global_fallback=false returns empty
        let s6 = RuntimeState::new(RouterConfig::default(), vec![p_allowed, p_other]);
        assert!(resolve_candidates(&s6, "unknown-model", "chat")
            .1
            .is_empty());
    }

    #[test]
    fn failover_policy_blocks_verification_and_api_auth_errors() {
        assert!(!can_failover_next(
            oauth_pool::RateLimitKind::VerificationRequired,
            false
        ));
        assert!(!can_failover_next(
            oauth_pool::RateLimitKind::VerificationRequired,
            true
        ));
        assert!(!can_failover_next(
            oauth_pool::RateLimitKind::AuthFailed,
            false
        ));
        assert!(can_failover_next(
            oauth_pool::RateLimitKind::AuthFailed,
            true
        ));
        assert!(can_failover_next(
            oauth_pool::RateLimitKind::QuotaExhausted,
            false
        ));
        assert!(!is_retryable_status(401));
        assert!(!is_retryable_status(403));
        assert!(is_retryable_status(429));
    }

    #[tokio::test]
    async fn bounded_error_body_and_auth_no_failover() {
        use std::sync::atomic::AtomicUsize;
        let second_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = second_hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                let path = req.uri().path().to_owned();
                let hits_clone = hits_clone.clone();
                async move {
                    if path == "/second/v1/chat/completions" {
                        hits_clone.fetch_add(1, Ordering::SeqCst);
                        return Ok::<_, std::convert::Infallible>(json_resp(
                            StatusCode::OK,
                            json!({"id":"ok","choices":[]}),
                        ));
                    }
                    if path == "/big/v1/chat/completions" {
                        let big = Bytes::from(vec![b'x'; 512 * 1024]);
                        return Ok(full_resp(StatusCode::BAD_GATEWAY, big, "text/plain"));
                    }
                    Ok(json_resp(
                        StatusCode::UNAUTHORIZED,
                        json!({"error": {"message": "bad key"}}),
                    ))
                }
            });
            let mut stop_rx = std::pin::pin!(stop_rx);
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    Ok((stream, _)) = listener.accept() => {
                        let io = TokioIo::new(stream);
                        let svc = svc.clone();
                        tokio::spawn(async move {
                            let _ = http1::Builder::new().serve_connection(io, svc).await;
                        });
                    }
                }
            }
        });

        let mk_prof = |id: &str, prefix: &str| Profile {
            id: id.into(),
            name: id.into(),
            vendor: "Custom".into(),
            protocol: "chat".into(),
            url: format!("http://127.0.0.1:{port}{prefix}/v1"),
            model: "m".into(),
            extra: vec![],
            contexts: Default::default(),
            key: String::new(),
            tier: "cheap".into(),
            note: String::new(),
        };
        let cfg = RouterConfig {
            port: 0,
            token: "orbit-local-test32".into(),
            active_combo: "default".into(),
            combos: vec![Combo {
                id: "default".into(),
                name: "Default".into(),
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
                        tier: "tier1".into(),
                        enabled: true,
                    },
                ],
            }],
            ..Default::default()
        };
        let rm = RouterManager {
            state: Arc::new(RuntimeState::new(
                cfg,
                vec![mk_prof("p1", "/auth"), mk_prof("p2", "/second")],
            )),
            shutdown: Mutex::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
        };
        let proxy_port = rm.start_on(Some(0), None).await.unwrap();
        let client = reqwest::Client::new();
        let res = client
            .post(format!("http://127.0.0.1:{proxy_port}/v1/chat/completions"))
            .bearer_auth("orbit-local-test32")
            .json(&json!({"model":"orbit/default","messages":[{"role":"user","content":"hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 401);
        assert_eq!(second_hits.load(Ordering::SeqCst), 0);

        // Oversized 502 error body is rejected cleanly by read_body_bounded
        let big_resp = client
            .get(format!("http://127.0.0.1:{port}/big/v1/chat/completions"))
            .send()
            .await
            .unwrap();
        assert!(read_body_bounded(big_resp, 256 * 1024).await.is_err());

        rm.stop_sync();
        let _ = stop_tx.send(());
    }
}
