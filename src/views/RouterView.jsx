import { tr, locale } from "../lib/i18n.js";
import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowDown,
  ArrowUp,
  Check,
  Copy,
  KeyRound,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  ShieldAlert,
  Square,
  Trash2,
} from "lucide-react";
import { APPS, APP_ORDER } from "../data/catalog.js";

function fmtTime(ms) {
  if (!ms) return "";
  return new Date(ms).toLocaleTimeString(locale(), {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export default function RouterView({
  profiles,
  status,
  onRefresh,
  onApplyToApp,
  onMessage,
}) {
  const [cfg, setCfg] = useState(status?.config || null);
  const [selectedCombo, setSelectedCombo] = useState(
    status?.config?.active_combo || "default",
  );
  const [newComboName, setNewComboName] = useState("");
  const [showToken, setShowToken] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [dirty, setDirty] = useState(false);

  useEffect(() => {
    if (status?.config && !dirty) {
      setCfg(status.config);
      if (!status.config.combos?.some((c) => c.id === selectedCombo)) {
        setSelectedCombo(
          status.config.active_combo ||
            status.config.combos?.[0]?.id ||
            "default",
        );
      }
    }
  }, [status]);

  if (!cfg) {
    return <p>{tr("Đang tải cấu hình bộ định tuyến…")}</p>;
  }

  const running = !!status?.running;
  const port = running ? status.bound_port || cfg.port : cfg.port;
  const combo = cfg.combos.find((c) => c.id === selectedCombo) || cfg.combos[0];

  const updateCfg = (patch) => {
    setDirty(true);
    setCfg((prev) => ({ ...prev, ...patch }));
  };

  const updateComboSteps = (nextSteps) => {
    setDirty(true);
    setCfg((prev) => ({
      ...prev,
      combos: prev.combos.map((c) =>
        c.id === combo.id ? { ...c, steps: nextSteps } : c,
      ),
    }));
  };

  function normalizedConfig() {
    const num = (v, def, min, max) => {
      const n = Number(v);
      return Number.isFinite(n)
        ? Math.min(max, Math.max(min, Math.trunc(n)))
        : def;
    };
    return {
      ...cfg,
      port: num(cfg.port, 15721, 1024, 65535),
      timeout_secs: num(cfg.timeout_secs, 90, 5, 300),
      max_retries: num(cfg.max_retries, 1, 0, 2),
      cb_threshold: num(cfg.cb_threshold, 3, 1, 10),
      cb_cooldown_secs: num(cfg.cb_cooldown_secs, 60, 5, 600),
      affinity_scope: cfg.affinity_scope === "api_key" ? "api_key" : "session",
      grace_retry_ms: num(cfg.grace_retry_ms, 1500, 200, 10000),
      stream_peek_secs: num(cfg.stream_peek_secs, 45, 10, 180),
      quota_reserve_pct: num(cfg.quota_reserve_pct, 5, 0, 50),
      oauth_pools: {
        codex_enabled: !!cfg.oauth_pools?.codex_enabled,
        gemini_enabled: !!cfg.oauth_pools?.gemini_enabled,
        preferred_codex_ids: Array.isArray(cfg.oauth_pools?.preferred_codex_ids)
          ? cfg.oauth_pools.preferred_codex_ids
          : [],
        preferred_gemini_ids: Array.isArray(cfg.oauth_pools?.preferred_gemini_ids)
          ? cfg.oauth_pools.preferred_gemini_ids
          : [],
      },
    };
  }

  async function saveConfig() {
    setBusy(true);
    setError("");
    try {
      const clean = normalizedConfig();
      setCfg(clean);
      await invoke("router_save_config", { config: clean });
      setDirty(false);
      await onRefresh();
      onMessage?.(tr("Đã lưu cấu hình bộ định tuyến cục bộ."));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function toggleServer() {
    setBusy(true);
    setError("");
    try {
      const clean = normalizedConfig();
      if (dirty) {
        setCfg(clean);
        await invoke("router_save_config", { config: clean });
        setDirty(false);
      }
      if (running) {
        await invoke("router_stop");
        onMessage?.(tr("Đã dừng bộ định tuyến cục bộ."));
      } else {
        await invoke("router_start");
        onMessage?.(
          `${tr("Bộ định tuyến cục bộ đã bật tại 127.0.0.1:")}${clean.port}.`,
        );
      }
      await onRefresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function copyText(text, label) {
    try {
      await navigator.clipboard.writeText(text);
      onMessage?.(`${tr("Đã sao chép")} ${label}.`);
    } catch {
      setError(tr("Không sao chép được vào khay nhớ tạm."));
    }
  }

  async function runRouterAction(fn) {
    setBusy(true);
    setError("");
    try {
      await fn();
      await onRefresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function regenerateToken() {
    if (
      dirty &&
      !window.confirm(tr("Bạn có thay đổi chưa lưu. Bỏ thay đổi và tiếp tục?"))
    ) {
      return;
    }
    setBusy(true);
    setError("");
    try {
      await invoke("router_regenerate_token");
      setDirty(false);
      await onRefresh();
      onMessage?.(
        tr(
          "Đã tạo token nội bộ mới. Hãy cập nhật lại các ứng dụng đang dùng Router.",
        ),
      );
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  function addCombo() {
    const label = newComboName.trim();
    if (!label) return;
    const slug =
      label
        .toLowerCase()
        .normalize("NFD")
        .replace(/[\u0300-\u036f]/g, "")
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-|-$/g, "") || `combo-${Date.now()}`;
    const id = cfg.combos.some((c) => c.id === slug)
      ? `${slug}-${Math.floor(Math.random() * 999)}`
      : slug;
    setDirty(true);
    setCfg((prev) => ({
      ...prev,
      combos: [...prev.combos, { id, name: label, steps: [] }],
    }));
    setSelectedCombo(id);
    setNewComboName("");
  }

  function deleteCombo(id) {
    if (cfg.combos.length <= 1) return;
    const rest = cfg.combos.filter((c) => c.id !== id);
    setDirty(true);
    setCfg((prev) => ({
      ...prev,
      combos: rest,
      active_combo: prev.active_combo === id ? rest[0].id : prev.active_combo,
    }));
    setSelectedCombo(rest[0].id);
  }

  function addStep() {
    const first = profiles[0];
    const oauthList = status?.oauth_accounts || [];
    const defaultId = first ? first.id : oauthList.length > 0 ? "oauth:codex" : "";
    if (!defaultId) {
      setError(
        tr("Hãy thêm ít nhất một kết nối API trước khi tạo bước dự phòng."),
      );
      return;
    }
    const next = [
      ...combo.steps,
      {
        profile_id: defaultId,
        model_override: "",
        tier: !first
          ? "tier1"
          : first.tier === "free"
            ? "tier3"
            : first.tier === "cheap"
              ? "tier2"
              : "tier1",
        enabled: true,
      },
    ];
    updateComboSteps(next);
  }

  function moveStep(idx, delta) {
    const j = idx + delta;
    if (j < 0 || j >= combo.steps.length) return;
    const copy = [...combo.steps];
    [copy[idx], copy[j]] = [copy[j], copy[idx]];
    updateComboSteps(copy);
  }

  const circuits = status?.circuits || {};
  const logs = status?.logs || [];
  const oauthAccounts = status?.oauth_accounts || [];
  const codexCount = oauthAccounts.filter((a) => a.app === "codex").length;
  const geminiCount = oauthAccounts.filter((a) => a.app === "gemini_cli").length;
  const nowMs = status?.now_ms || Date.now();
  const oauthPools = cfg.oauth_pools || {
    codex_enabled: false,
    gemini_enabled: false,
    preferred_codex_ids: [],
    preferred_gemini_ids: [],
  };
  const circuitKindLabel = (kind) =>
    ({
      quota_exhausted: tr("Hết quota"),
      rate_limit_exceeded: tr("Giới hạn tốc độ"),
      model_capacity: tr("Quá tải model"),
      verification_required: tr("Cần xác minh"),
      auth_failed: tr("Lỗi xác thực"),
      server_error: tr("Lỗi máy chủ"),
    })[kind] || "";
  const stepLabel = (pid) => {
    if (pid === "oauth:codex") return `Codex OAuth Pool (${codexCount})`;
    if (pid === "oauth:gemini_cli") return `Gemini CLI OAuth Pool (${geminiCount})`;
    const found = oauthAccounts.find((a) => a.pool_id === pid);
    return found ? `${found.label} (${found.app})` : `${tr("Kết nối đã bị xóa")} (${pid})`;
  };

  return (
    <>
      {error && <div className="warn">{tr(error)}</div>}

      <div className="card">
        <div
          className="actions"
          style={{ justifyContent: "space-between", flexWrap: "wrap" }}
        >
          <div>
            <div className="actions">
              <span className={"dot" + (running ? " router" : "")} />
              <h2>
                {running
                  ? `${tr("Đang chạy · 127.0.0.1:")}${port}`
                  : tr("Bộ định tuyến cục bộ đang dừng")}
              </h2>
            </div>
          </div>
          <div className="actions">
            <button onClick={onRefresh} disabled={busy}>
              <RefreshCw /> {tr("Làm mới")}
            </button>
            <button
              className={running ? "danger" : "primary"}
              disabled={busy}
              onClick={toggleServer}
            >
              {running ? (
                <>
                  <Square /> {tr("Dừng Router")}
                </>
              ) : (
                <>
                  <Play /> {tr("Bật Router")}
                </>
              )}
            </button>
          </div>
        </div>

        <div className="fieldGrid" style={{ marginTop: 12 }}>
          <label>
            {tr("Cổng lắng nghe (127.0.0.1)")}
            <input
              type="number"
              min={1024}
              max={65535}
              value={cfg.port}
              onChange={(e) =>
                updateCfg({
                  port: e.target.value === "" ? "" : Number(e.target.value),
                })
              }
            />
          </label>
          <label>
            {tr("Token xác thực nội bộ")}
            <div className="inline">
              <input
                readOnly
                type={showToken ? "text" : "password"}
                value={cfg.token}
              />
              <button type="button" onClick={() => setShowToken(!showToken)}>
                {showToken ? tr("Ẩn") : tr("Hiện")}
              </button>
              <button
                type="button"
                title={tr("Sao chép token")}
                onClick={() => copyText(cfg.token, tr("token nội bộ"))}
              >
                <Copy />
              </button>
              <button
                type="button"
                title={tr("Tạo token mới")}
                disabled={busy}
                onClick={regenerateToken}
              >
                <KeyRound />
              </button>
            </div>
          </label>
        </div>

        <div className="endpointStrip">
          {[
            [`http://127.0.0.1:${port}/v1`, "OpenAI / Codex / OpenCode"],
            [`http://127.0.0.1:${port}/v1/messages`, "Claude Code / Desktop"],
            [`http://127.0.0.1:${port}/v1beta`, "Gemini / Antigravity"],
          ].map(([url, desc]) => (
            <span className="endpointBadge" key={url} title={desc}>
              <span>{url}</span>
              <button type="button" onClick={() => copyText(url, url)}>
                <Copy size={12} />
              </button>
            </span>
          ))}
        </div>

        <div
          style={{
            marginTop: 14,
            paddingTop: 12,
            borderTop: "1px solid var(--border)",
          }}
        >
          <small style={{ marginBottom: 8 }}>
            {tr("Áp dụng nhanh Local Router cho ứng dụng:")}
          </small>
          <div className="actions" style={{ flexWrap: "wrap", marginTop: 4 }}>
            {APP_ORDER.map((id) => (
              <button
                key={id}
                disabled={busy}
                onClick={async () => {
                  if (dirty) {
                    setBusy(true);
                    setError("");
                    try {
                      const clean = normalizedConfig();
                      setCfg(clean);
                      await invoke("router_save_config", { config: clean });
                      setDirty(false);
                      await onRefresh();
                    } catch (e) {
                      setError(String(e));
                      setBusy(false);
                      return;
                    } finally {
                      setBusy(false);
                    }
                  }
                  onApplyToApp(id, `router:${cfg.active_combo}`);
                }}
              >
                <Plus /> {APPS[id].name}
              </button>
            ))}
          </div>
        </div>
      </div>

      <div className="card">
        <div
          className="actions"
          style={{ justifyContent: "space-between", flexWrap: "wrap" }}
        >
          <div>
            <h2>{tr("Combo dự phòng nhiều tầng")}</h2>
          </div>
          <div className="actions">
            {dirty && (
              <button className="primary" disabled={busy} onClick={saveConfig}>
                <Save /> {tr("Lưu thay đổi")}
              </button>
            )}
          </div>
        </div>

        <div
          className="actions"
          style={{ flexWrap: "wrap", marginTop: 12, marginBottom: 10 }}
        >
          {cfg.combos.map((c) => (
            <button
              key={c.id}
              className={"chip" + (c.id === combo.id ? " active" : "")}
              onClick={() => setSelectedCombo(c.id)}
            >
              {c.id === "default" ? tr(c.name) : c.name}
              {c.id === cfg.active_combo && <Check size={12} />}
            </button>
          ))}
          <div className="actions" style={{ marginLeft: "auto" }}>
            <input
              aria-label={tr("Tên combo mới...")}
              placeholder={tr("Tên combo mới...")}
              value={newComboName}
              onChange={(e) => setNewComboName(e.target.value)}
              style={{ width: 170, minHeight: 30, padding: "4px 9px" }}
            />
            <button
              type="button"
              onClick={addCombo}
              disabled={busy || !newComboName.trim()}
            >
              <Plus /> {tr("Tạo")}
            </button>
          </div>
        </div>

        <div
          className="actions"
          style={{
            justifyContent: "space-between",
            paddingBottom: 10,
            marginBottom: 10,
            borderBottom: "1px solid var(--border)",
            flexWrap: "wrap",
          }}
        >
          <div className="actions">
            <span className="pill local">ID: orbit/{combo.id}</span>
            {cfg.active_combo !== combo.id ? (
              <button
                disabled={busy}
                onClick={() => updateCfg({ active_combo: combo.id })}
              >
                {tr("Đặt làm mặc định")}
              </button>
            ) : (
              <span className="badge">
                <Check /> {tr("Mặc định")}
              </span>
            )}
          </div>
          <div className="actions">
            <button disabled={busy} onClick={addStep}>
              <Plus /> {tr("Thêm bước dự phòng")}
            </button>
            {cfg.combos.length > 1 && (
              <button
                className="danger"
                disabled={busy}
                onClick={() => deleteCombo(combo.id)}
              >
                <Trash2 /> {tr("Xóa combo")}
              </button>
            )}
          </div>
        </div>

        {combo.steps.length === 0 ? (
          <p className="muted">{tr("Chưa có bước dự phòng nào.")}</p>
        ) : (
          combo.steps.map((step, idx) => (
            <div className="comboStep" key={`${combo.id}-${idx}`}>
              <span className="prioTag">P{idx + 1}</span>
              <select
                aria-label={tr("Nhà cung cấp")}
                disabled={busy}
                value={step.profile_id}
                style={{ flex: "1 1 200px", minHeight: 32 }}
                onChange={(e) => {
                  const next = [...combo.steps];
                  next[idx] = { ...step, profile_id: e.target.value };
                  updateComboSteps(next);
                }}
              >
                {!profiles.some((p) => p.id === step.profile_id) &&
                  !step.profile_id.startsWith("oauth:") && (
                    <option disabled value={step.profile_id}>
                      {stepLabel(step.profile_id)}
                    </option>
                  )}
                {profiles.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name} ({p.model})
                  </option>
                ))}
                <optgroup label={tr("Tài khoản OAuth (Pool)")}>
                  <option value="oauth:codex">
                    Codex OAuth Pool ({codexCount})
                  </option>
                  <option value="oauth:gemini_cli">
                    Gemini CLI OAuth Pool ({geminiCount})
                  </option>
                  {oauthAccounts.map((acc) => (
                    <option key={acc.pool_id} value={acc.pool_id}>
                      {acc.label} ({acc.app}
                      {acc.remaining_pct != null
                        ? ` · ${Math.round(acc.remaining_pct)}%`
                        : ""}
                      )
                    </option>
                  ))}
                </optgroup>
              </select>
              <select
                aria-label={tr("Phân tầng ưu tiên (Router)")}
                disabled={busy}
                value={step.tier}
                style={{ width: 145, minHeight: 32 }}
                onChange={(e) => {
                  const next = [...combo.steps];
                  next[idx] = { ...step, tier: e.target.value };
                  updateComboSteps(next);
                }}
              >
                <option value="tier1">{tr("Tầng 1 · Chính")}</option>
                <option value="tier2">{tr("Tầng 2 · Giá tốt")}</option>
                <option value="tier3">{tr("Tầng 3 · Miễn phí")}</option>
              </select>
              <input
                aria-label={tr("Ghi đè model (tùy chọn)")}
                disabled={busy}
                placeholder={tr("Ghi đè model (tùy chọn)")}
                value={step.model_override || ""}
                style={{ width: 185, minHeight: 32 }}
                onChange={(e) => {
                  const next = [...combo.steps];
                  next[idx] = { ...step, model_override: e.target.value };
                  updateComboSteps(next);
                }}
              />
              <button
                className="ghost"
                title={tr("Đưa lên ưu tiên cao hơn")}
                disabled={busy || idx === 0}
                onClick={() => moveStep(idx, -1)}
              >
                <ArrowUp />
              </button>
              <button
                className="ghost"
                title={tr("Hạ xuống ưu tiên thấp hơn")}
                disabled={busy || idx === combo.steps.length - 1}
                onClick={() => moveStep(idx, 1)}
              >
                <ArrowDown />
              </button>
              <button
                disabled={busy}
                onClick={() => {
                  const next = [...combo.steps];
                  next[idx] = { ...step, enabled: !step.enabled };
                  updateComboSteps(next);
                }}
              >
                {step.enabled ? tr("Bật") : tr("Tắt")}
              </button>
              <button
                className="ghost"
                title={tr("Gỡ bước")}
                disabled={busy}
                onClick={() =>
                  updateComboSteps(combo.steps.filter((_, i) => i !== idx))
                }
              >
                <Trash2 />
              </button>
            </div>
          ))
        )}
      </div>

      <div className="card" style={{ marginTop: 14 }}>
        <div
          className="actions"
          style={{ justifyContent: "space-between", flexWrap: "wrap" }}
        >
          <div>
            <h3>{tr("OAuth Account Pool (Chuyển không gián đoạn)")}</h3>
            <small>
              {tr("Tự xoay tua tài khoản OAuth đã lưu khi gặp lỗi 429/hết quota mà không cần khởi động lại ứng dụng.")}
            </small>
          </div>
          {dirty && (
            <button className="primary" disabled={busy} onClick={saveConfig}>
              <Save /> {tr("Lưu thay đổi")}
            </button>
          )}
        </div>
        <div className="actions" style={{ flexWrap: "wrap", marginTop: 10 }}>
          <label className="chip">
            <input
              type="checkbox"
              disabled={busy}
              checked={!!oauthPools.codex_enabled}
              onChange={(e) =>
                updateCfg({
                  oauth_pools: { ...oauthPools, codex_enabled: e.target.checked },
                })
              }
            />{" "}
            Codex OAuth Pool ({codexCount})
          </label>
          <label className="chip">
            <input
              type="checkbox"
              disabled={busy}
              checked={!!oauthPools.gemini_enabled}
              onChange={(e) =>
                updateCfg({
                  oauth_pools: { ...oauthPools, gemini_enabled: e.target.checked },
                })
              }
            />{" "}
            Gemini CLI OAuth Pool ({geminiCount})
          </label>
        </div>
        <div className="fieldGrid" style={{ marginTop: 10 }}>
          <label>
            {tr("Dự trữ hạn mức (%)")}
            <input
              type="number"
              min={0}
              max={50}
              value={cfg.quota_reserve_pct ?? 5}
              onChange={(e) =>
                updateCfg({
                  quota_reserve_pct:
                    e.target.value === "" ? "" : Number(e.target.value),
                })
              }
            />
          </label>
          <label>
            {tr("Thử lại nhanh 429 (ms)")}
            <input
              type="number"
              min={200}
              max={10000}
              value={cfg.grace_retry_ms ?? 1500}
              onChange={(e) =>
                updateCfg({
                  grace_retry_ms:
                    e.target.value === "" ? "" : Number(e.target.value),
                })
              }
            />
          </label>
          <label>
            {tr("Chờ byte đầu Stream Peek (s)")}
            <input
              type="number"
              min={10}
              max={180}
              value={cfg.stream_peek_secs ?? 45}
              onChange={(e) =>
                updateCfg({
                  stream_peek_secs:
                    e.target.value === "" ? "" : Number(e.target.value),
                })
              }
            />
          </label>
        </div>
      </div>

      <div className="grid2" style={{ marginTop: 14 }}>
        <div className="card">
          <h3>{tr("Ngắt mạch tự động (Circuit Breaker)")}</h3>
          <div className="fieldGrid">
            <label>
              {tr("Timeout (giây)")}
              <input
                type="number"
                min={5}
                max={300}
                value={cfg.timeout_secs}
                onChange={(e) =>
                  updateCfg({
                    timeout_secs:
                      e.target.value === "" ? "" : Number(e.target.value),
                  })
                }
              />
            </label>
            <label>
              {tr("Điều phối")}
              <select value={cfg.scheduling || "ordered"} onChange={e => updateCfg({ scheduling: e.target.value })}>
                <option value="ordered">{tr("Theo thứ tự")}</option>
                <option value="balanced">{tr("Luân phiên")}</option>
                <option value="sticky">{tr("Theo phiên")} · X-Orbit-Session</option>
                <option value="cache_first">{tr("Ưu tiên Cache · Chuyển ngay khi hết quota")}</option>
                <option value="fastest">{tr("Độ trễ thấp")}</option>
              </select>
            </label>
            <label>
              {tr("Phạm vi bám dính")}
              <select
                value={cfg.affinity_scope || "session"}
                onChange={(e) => updateCfg({ affinity_scope: e.target.value })}
              >
                <option value="session">{tr("Theo phiên")}</option>
                <option value="api_key">{tr("Theo API Key")}</option>
              </select>
            </label>
            <label>
              {tr("Thử lại lỗi tạm")}
              <input
                type="number"
                min={0}
                max={2}
                value={cfg.max_retries}
                onChange={(e) =>
                  updateCfg({
                    max_retries:
                      e.target.value === "" ? "" : Number(e.target.value),
                  })
                }
              />
            </label>
            <label>
              {tr("Ngưỡng lỗi mở mạch")}
              <input
                type="number"
                min={1}
                max={10}
                value={cfg.cb_threshold}
                onChange={(e) =>
                  updateCfg({
                    cb_threshold:
                      e.target.value === "" ? "" : Number(e.target.value),
                  })
                }
              />
            </label>
            <label>
              {tr("Hạ nhiệt (giây)")}
              <input
                type="number"
                min={5}
                max={600}
                value={cfg.cb_cooldown_secs}
                onChange={(e) =>
                  updateCfg({
                    cb_cooldown_secs:
                      e.target.value === "" ? "" : Number(e.target.value),
                  })
                }
              />
            </label>
          </div>
          <footer style={{ marginTop: 14 }}>
            <button className="primary" disabled={busy} onClick={saveConfig}>
              <Save /> {tr("Lưu thông số")}
            </button>
          </footer>
        </div>

        <div className="card">
          <div
            className="actions"
            style={{ justifyContent: "space-between", marginBottom: 8 }}
          >
            <h3>{tr("Sức khỏe nhà cung cấp")}</h3>
            <button
              disabled={busy}
              onClick={() =>
                runRouterAction(() =>
                  invoke("router_reset_circuit", { profileId: null }),
                )
              }
            >
              <RotateCcw /> {tr("Đặt lại tất cả")}
            </button>
          </div>
          {profiles.length === 0 && oauthAccounts.length === 0 ? (
            <p>{tr("Chưa có nhà cung cấp nào trong kho.")}</p>
          ) : (
            <div className="tableWrap">
              <table>
                <thead>
                  <tr>
                    <th>{tr("Kết nối")}</th>
                    <th>{tr("Trạng thái")}</th>
                    <th>{tr("Lỗi")}</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {profiles.map((p) => {
                    const c = circuits[p.id];
                    const cooling = c && c.open_until_ms > nowMs;
                    const leftSec = cooling
                      ? Math.ceil((c.open_until_ms - nowMs) / 1000)
                      : 0;
                    const reason = circuitKindLabel(c?.kind);
                    return (
                      <tr key={p.id}>
                        <td>{p.name}</td>
                        <td>
                          {cooling ? (
                            <span className="latency err" title={c?.last_error || ""}>
                              <ShieldAlert size={11} /> {reason ? `${reason} · ` : `${tr("Hạ nhiệt")} `}
                              {leftSec}s
                            </span>
                          ) : (
                            <span className="latency fast">
                              {tr("Sẵn sàng")}
                            </span>
                          )}
                        </td>
                        <td>{c?.failures || 0}</td>
                        <td>
                          {(c?.failures > 0 || cooling) && (
                            <button
                              className="ghost"
                              disabled={busy}
                              title={tr("Đặt lại mạch")}
                              onClick={() =>
                                runRouterAction(() =>
                                  invoke("router_reset_circuit", {
                                    profileId: p.id,
                                  }),
                                )
                              }
                            >
                              <RotateCcw />
                            </button>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                  {oauthAccounts.map((acc) => {
                    const c = circuits[acc.pool_id];
                    const cooling = c && c.open_until_ms > nowMs;
                    const leftSec = cooling
                      ? Math.ceil((c.open_until_ms - nowMs) / 1000)
                      : 0;
                    const reason = circuitKindLabel(c?.kind);
                    return (
                      <tr key={acc.pool_id}>
                        <td>
                          {acc.label}{" "}
                          <small className="muted">
                            ({acc.app}
                            {acc.remaining_pct != null
                              ? ` · ${Math.round(acc.remaining_pct)}%`
                              : ""}
                            )
                          </small>
                        </td>
                        <td>
                          {cooling ? (
                            <span className="latency err" title={c?.last_error || ""}>
                              <ShieldAlert size={11} /> {reason ? `${reason} · ` : `${tr("Hạ nhiệt")} `}
                              {leftSec}s
                            </span>
                          ) : (
                            <span className="latency fast">
                              {tr("Sẵn sàng")}
                            </span>
                          )}
                        </td>
                        <td>{c?.failures || 0}</td>
                        <td>
                          {(c?.failures > 0 || cooling) && (
                            <button
                              className="ghost"
                              disabled={busy}
                              title={tr("Đặt lại mạch")}
                              onClick={() =>
                                runRouterAction(() =>
                                  invoke("router_reset_circuit", {
                                    profileId: acc.pool_id,
                                  }),
                                )
                              }
                            >
                              <RotateCcw />
                            </button>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>

      <div className="card" style={{ marginTop: 14 }}>
        <div
          className="actions"
          style={{ justifyContent: "space-between", marginBottom: 10 }}
        >
          <div>
            <h3>{tr("Nhật ký yêu cầu gần đây")}</h3>
          </div>
          <div className="actions">
            <button onClick={onRefresh}>
              <RefreshCw /> {tr("Cập nhật")}
            </button>
            <button
              disabled={busy || !logs.length}
              onClick={() =>
                runRouterAction(() => invoke("router_clear_logs"))
              }
            >
              <Trash2 /> {tr("Xóa log")}
            </button>
          </div>
        </div>
        {logs.length === 0 ? (
          <p>{tr("Chưa có yêu cầu nào đi qua bộ định tuyến cục bộ.")}</p>
        ) : (
          <div className="tableWrap">
            <table>
              <thead>
                <tr>
                  <th>{tr("Thời gian")}</th>
                  <th>{tr("Giao thức")}</th>
                  <th>{tr("Nhà cung cấp")}</th>
                  <th>Model</th>
                  <th>HTTP</th>
                  <th>{tr("Độ trễ")}</th>
                  <th>{tr("Lượt thử")}</th>
                  <th>{tr("Token (Vào/Ra)")}</th>
                  <th>{tr("Ghi chú")}</th>
                </tr>
              </thead>
              <tbody>
                {logs.map((l) => (
                  <tr key={l.id}>
                    <td>{fmtTime(l.at_ms)}</td>
                    <td>{l.incoming_protocol}</td>
                    <td>{l.provider_name}</td>
                    <td>{l.model}</td>
                    <td>
                      <span
                        className={
                          "latency " +
                          (l.status >= 200 && l.status < 300 ? "fast" : "err")
                        }
                      >
                        {l.status}
                      </span>
                    </td>
                    <td>{l.ms} ms</td>
                    <td>{l.attempts}</td>
                    <td
                      title={
                        !l.usage_known && !l.input_tokens && !l.output_tokens
                          ? tr("Nhà cung cấp không trả số liệu token")
                          : undefined
                      }
                    >
                      {l.usage_known || l.input_tokens || l.output_tokens
                        ? `${l.input_tokens} / ${l.output_tokens}`
                        : "—"}
                    </td>
                    <td>{tr(l.error) || "OK"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </>
  );
}
