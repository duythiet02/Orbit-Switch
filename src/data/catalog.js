export const PROTOCOLS = {
  chat: "OpenAI · Chat Completions",
  genai: "Google · Gemini",
  responses: "OpenAI · Responses",
  anthropic: "Anthropic · Messages",
};

export const APPS = {
  agy: {
    id: "agy",
    name: "Antigravity",
    title: "Antigravity Desktop",
    icon: "/brands/antigravity.svg",
    official: "Google",
    fields: "gateway, models, caCertPath",
    allowed: ["genai", "chat"],
    routerProtocol: "genai",
    supportsMcp: true,
    mcpScope: "agy",
  },
  claude_code: {
    id: "claude_code",
    name: "Claude Code",
    title: "Claude Code CLI",
    icon: "/brands/claudecode.svg",
    official: "Claude",
    fields: "env.ANTHROPIC_BASE_URL, ANTHROPIC_AUTH_TOKEN, ANTHROPIC_MODEL",
    allowed: ["anthropic"],
    routerProtocol: "anthropic",
    supportsMcp: true,
    mcpScope: "claude_code",
  },
  codex: {
    id: "codex",
    name: "Codex",
    title: "Codex Desktop",
    icon: "/brands/codex.svg",
    official: "OpenAI",
    fields: "model_provider, model, model_providers.orbit_direct",
    allowed: ["responses"],
    routerProtocol: "responses",
    supportsMcp: true,
    mcpScope: "codex",
  },
  gemini_cli: {
    id: "gemini_cli",
    name: "Gemini CLI",
    title: "Gemini CLI",
    icon: "/brands/geminicli.svg",
    official: "Google",
    fields: "security.auth.selectedType, model.name, .env",
    allowed: ["genai"],
    routerProtocol: "genai",
    supportsMcp: true,
    mcpScope: "gemini_cli",
  },
  claude: {
    id: "claude",
    name: "Claude",
    title: "Claude Desktop",
    icon: "/brands/claude.svg",
    official: "Claude",
    fields: "deploymentMode, configLibrary, inferenceModels",
    allowed: ["anthropic"],
    routerProtocol: "anthropic",
    supportsMcp: true,
    mcpScope: "claude_desktop",
  },
  open: {
    id: "open",
    name: "OpenCode",
    title: "OpenCode",
    icon: "/brands/opencode.svg",
    official: "",
    fields: "provider.orbit-…, model",
    allowed: ["chat", "genai", "responses", "anthropic"],
    routerProtocol: "chat",
    supportsMcp: false,
    mcpScope: "",
  },
};

export const APP_ORDER = [
  "agy",
  "claude_code",
  "codex",
  "gemini_cli",
  "claude",
  "open",
];

export const TIER_LABELS = {
  subscription: { text: "Tầng 1 · Chính", cls: "subscription" },
  cheap: { text: "Tầng 2 · Giá tốt", cls: "cheap" },
  free: { text: "Tầng 3 · Miễn phí", cls: "free" },
  local: { text: "Cục bộ", cls: "local" },
};

export const PRESET_CATEGORIES = [
  "Tất cả",
  "Miễn phí",
  "Chính hãng",
  "Giá tốt",
  "Cục bộ",
  "Tùy chỉnh",
];

/**
 * Curated presets inspired by CC Switch & 9Router.
 * Every free-tier preset includes an explicit free badge and estimated quota.
 */
export const PRESETS = [
  {
    vendor: "Gemini",
    category: "Miễn phí",
    protocol: "genai",
    url: "https://generativelanguage.googleapis.com",
    model: "gemini-2.5-flash",
    color: "#3b76e1",
    tier: "free",
    freeBadge: "Miễn phí (~100–250 lượt/ngày · AI Studio)",
  },
  {
    vendor: "Groq",
    category: "Miễn phí",
    protocol: "chat",
    url: "https://api.groq.com/openai/v1",
    model: "llama-3.3-70b-versatile",
    color: "#e05b32",
    tier: "free",
    freeBadge: "Miễn phí (~1.000–14.400 lượt/ngày)",
  },
  {
    vendor: "Cerebras",
    category: "Miễn phí",
    protocol: "chat",
    url: "https://api.cerebras.ai/v1",
    model: "llama-3.3-70b",
    color: "#d44d8f",
    tier: "free",
    freeBadge: "Miễn phí (~1 triệu token/ngày)",
  },
  {
    vendor: "NVIDIA NIM",
    category: "Miễn phí",
    protocol: "chat",
    url: "https://integrate.api.nvidia.com/v1",
    model: "deepseek-ai/deepseek-r1",
    color: "#5fa800",
    tier: "free",
    freeBadge: "Miễn phí (credit khởi tạo ~1.000 lượt)",
  },
  {
    vendor: "OpenRouter Free",
    category: "Miễn phí",
    protocol: "chat",
    url: "https://openrouter.ai/api/v1",
    model: "deepseek/deepseek-chat:free",
    color: "#845ac1",
    tier: "free",
    freeBadge: "Miễn phí (~50 lượt/ngày · model :free)",
  },
  {
    vendor: "GitHub Models",
    category: "Miễn phí",
    protocol: "chat",
    url: "https://models.inference.ai.azure.com",
    model: "gpt-4o-mini",
    color: "#2b3137",
    tier: "free",
    freeBadge: "Miễn phí (~50–150 lượt/ngày · PAT)",
  },
  {
    vendor: "Mistral Free",
    category: "Miễn phí",
    protocol: "chat",
    url: "https://api.mistral.ai/v1",
    model: "mistral-small-latest",
    color: "#ee7b2f",
    tier: "free",
    freeBadge: "Miễn phí (gói Experiment giới hạn RPM)",
  },
  {
    vendor: "SiliconFlow",
    category: "Miễn phí",
    protocol: "chat",
    url: "https://api.siliconflow.com/v1",
    model: "Qwen/Qwen2.5-Coder-7B-Instruct",
    color: "#5b6be1",
    tier: "free",
    freeBadge: "Miễn phí (model nhỏ + credit tân thủ)",
  },
  {
    vendor: "OpenAI",
    category: "Chính hãng",
    protocol: "responses",
    url: "https://api.openai.com/v1",
    model: "gpt-5",
    color: "#203c37",
    tier: "subscription",
    freeBadge: "",
  },
  {
    vendor: "OpenAI Chat",
    category: "Chính hãng",
    protocol: "chat",
    url: "https://api.openai.com/v1",
    model: "gpt-4.1",
    color: "#203c37",
    tier: "subscription",
    freeBadge: "",
  },
  {
    vendor: "Anthropic",
    category: "Chính hãng",
    protocol: "anthropic",
    url: "https://api.anthropic.com",
    model: "claude-sonnet-4-6",
    color: "#ce6946",
    tier: "subscription",
    freeBadge: "",
  },
  {
    vendor: "DeepSeek",
    category: "Giá tốt",
    protocol: "chat",
    url: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
    color: "#466ae9",
    tier: "cheap",
    freeBadge: "",
  },
  {
    vendor: "OpenRouter",
    category: "Giá tốt",
    protocol: "chat",
    url: "https://openrouter.ai/api/v1",
    model: "anthropic/claude-sonnet-4",
    color: "#7a4fc2",
    tier: "cheap",
    freeBadge: "",
  },
  {
    vendor: "xAI Grok",
    category: "Giá tốt",
    protocol: "chat",
    url: "https://api.x.ai/v1",
    model: "grok-3-mini",
    color: "#334155",
    tier: "cheap",
    freeBadge: "",
  },
  {
    vendor: "Moonshot Kimi",
    category: "Giá tốt",
    protocol: "chat",
    url: "https://api.moonshot.ai/v1",
    model: "kimi-k2-0711-preview",
    color: "#1a7f9c",
    tier: "cheap",
    freeBadge: "",
  },
  {
    vendor: "Qwen DashScope",
    category: "Giá tốt",
    protocol: "chat",
    url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
    model: "qwen-coder-plus",
    color: "#615ced",
    tier: "cheap",
    freeBadge: "",
  },
  {
    vendor: "Zhipu GLM",
    category: "Giá tốt",
    protocol: "chat",
    url: "https://open.bigmodel.cn/api/paas/v4",
    model: "glm-4.5-flash",
    color: "#2b6cb0",
    tier: "cheap",
    freeBadge: "Một số model Flash miễn phí (giới hạn luồng)",
  },
  {
    vendor: "MiniMax",
    category: "Giá tốt",
    protocol: "anthropic",
    url: "https://api.minimax.io/anthropic",
    model: "claude-sonnet-4-6",
    color: "#d94f6d",
    tier: "cheap",
    freeBadge: "",
  },
  {
    vendor: "Ollama Local",
    category: "Cục bộ",
    protocol: "chat",
    url: "http://127.0.0.1:11434/v1",
    model: "qwen2.5-coder:7b",
    color: "#475569",
    tier: "local",
    freeBadge: "Miễn phí cục bộ (không cần API key)",
  },
  {
    vendor: "LM Studio",
    category: "Cục bộ",
    protocol: "chat",
    url: "http://127.0.0.1:1234/v1",
    model: "local-model",
    color: "#4f46e5",
    tier: "local",
    freeBadge: "Miễn phí cục bộ (không cần API key)",
  },
  {
    vendor: "9Router Local",
    category: "Cục bộ",
    protocol: "chat",
    url: "http://127.0.0.1:20128/v1",
    model: "auto",
    color: "#0f7660",
    tier: "local",
    freeBadge: "Cổng định tuyến cục bộ ngoài",
  },
  {
    vendor: "Tùy chỉnh",
    category: "Tùy chỉnh",
    protocol: "chat",
    url: "",
    model: "",
    color: "#617583",
    tier: "cheap",
    freeBadge: "",
  },
];

export const PRESET_BY_VENDOR = Object.fromEntries(
  PRESETS.map((p) => [p.vendor, p]),
);

export const compatible = (appId, p) => {
  const app = APPS[appId];
  if (!app || !p) return false;
  if (app.allowed.includes(p.protocol)) return true;
  if (appId === "codex" && p.vendor === "OpenAI") return true;
  return false;
};

export const isLoopbackUrl = (url = "") => {
  try {
    const u = new URL(url);
    return ["localhost", "127.0.0.1", "::1", "[::1]"].includes(u.hostname);
  } catch {
    return false;
  }
};

/**
 * Reference USD / 1M token prices: [input, output, cacheRead, cacheWrite]
 */
export const DEFAULT_MODEL_PRICES = {
  "gemini-2.5-pro": [1.25, 10, 0.31, 0],
  "gemini-2.5-flash": [0.3, 2.5, 0.075, 0],
  "gemini-2.0-flash": [0.1, 0.4, 0.025, 0],
  "claude-opus-4": [15, 75, 1.5, 18.75],
  "claude-sonnet-4": [3, 15, 0.3, 3.75],
  "claude-haiku-4": [0.8, 4, 0.08, 1],
  "claude-3-7-sonnet": [3, 15, 0.3, 3.75],
  "gpt-5": [1.25, 10, 0.125, 0],
  "gpt-4.1": [2, 8, 0.5, 0],
  "gpt-4o-mini": [0.15, 0.6, 0.075, 0],
  "gpt-4o": [2.5, 10, 1.25, 0],
  "o4-mini": [1.1, 4.4, 0.275, 0],
  "deepseek-chat": [0.27, 1.1, 0.07, 0],
  "deepseek-reasoner": [0.55, 2.19, 0.14, 0],
  ":free": [0, 0, 0, 0],
  "local-model": [0, 0, 0, 0],
};

export function findReferencePrice(modelId = "") {
  const lower = modelId.toLowerCase();
  for (const [pattern, rates] of Object.entries(DEFAULT_MODEL_PRICES)) {
    if (lower.includes(pattern)) return { pattern, rates };
  }
  return null;
}

export const MCP_SCOPES = [
  { id: "agy", label: "Antigravity" },
  { id: "claude_code", label: "Claude Code" },
  { id: "claude_desktop", label: "Claude Desktop" },
  { id: "gemini_cli", label: "Gemini CLI" },
  { id: "codex", label: "Codex" },
];
