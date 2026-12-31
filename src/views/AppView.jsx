import { tr, locale } from "../lib/i18n.js";
import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowUpRight,
  Check,
  ChevronRight,
  FileText,
  Gauge,
  History,
  KeyRound,
  Plus,
  Route,
  Search,
  Settings2,
  ShieldCheck,
  Trash2,
  Users,
} from "lucide-react";
import {
  APPS,
  PRESETS,
  PRESET_BY_VENDOR,
  compatible,
} from "../data/catalog.js";
import { Glyph, Sky, TierBadge } from "../components/Icons.jsx";

function latencyClass(res) {
  if (!res) return "";
  if (!res.ok) return "err";
  if (res.ms < 400) return "fast";
  if (res.ms <= 1200) return "mid";
  return "slow";
}

function safeHost(url) {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

export default function AppView({
  appId,
  data,
  busy,
  routerStatus,
  onGoAccounts,
  onGoRouter,
  onAdd,
  onEdit,
  onRemove,
  onPreview,
  onHistory,
  onDetails,
  onLaunch,
  children,
}) {
  const [query, setQuery] = useState("");
  const [testing, setTesting] = useState({});
  const [batchBusy, setBatchBusy] = useState(false);
  const [latencies, setLatencies] = useState({});

  useEffect(() => {
    setQuery("");
  }, [appId]);

  const info = APPS[appId];
  const open = appId === "open";
  const s = data?.state;
  const allCompat = (data?.profiles || []).filter((p) => compatible(appId, p));
  const list = allCompat.filter((p) => {
    if (allCompat.length < 4 || !query.trim()) return true;
    const q = query.trim().toLowerCase();
    return (
      p.name.toLowerCase().includes(q) ||
      p.model.toLowerCase().includes(q) ||
      p.vendor.toLowerCase().includes(q) ||
      safeHost(p.url).toLowerCase().includes(q)
    );
  });

  const currentLabel =
    s?.mode === "router"
      ? "Orbit Local Router"
      : s?.official
        ? info.official || tr("Mặc định")
        : allCompat.find((p) => p.id === s?.active)?.name || s?.label;

  async function testOne(id) {
    setTesting((prev) => ({ ...prev, [id]: true }));
    try {
      const res = await invoke("speed_test", { id });
      setLatencies((prev) => ({ ...prev, [id]: res }));
    } catch (e) {
      setLatencies((prev) => ({
        ...prev,
        [id]: { ok: false, ms: 0, error: String(e) },
      }));
    } finally {
      setTesting((prev) => ({ ...prev, [id]: false }));
    }
  }

  async function testAll() {
    if (!allCompat.length) return;
    setBatchBusy(true);
    try {
      await Promise.all(allCompat.map((p) => testOne(p.id)));
    } finally {
      setBatchBusy(false);
    }
  }

  const quickPresets = PRESETS.filter(
    (p) =>
      p.vendor === "Tùy chỉnh" ||
      (compatible(appId, p) &&
        [
          "Gemini",
          "Groq",
          "Cerebras",
          "OpenRouter Free",
          "DeepSeek",
          "OpenAI",
          "Anthropic",
          "Ollama Local",
          "9Router Local",
        ].includes(p.vendor)),
  );

  return (
    <>
      {data && (
        <>
          <section className="hero">
            <Sky />
            <div className="front">
              <div className="heroMeta">
                <span className="dot" />
                {s?.mode === "router"
                  ? tr("ĐANG DÙNG BỘ ĐỊNH TUYẾN CỤC BỘ")
                  : data.exists
                    ? tr("CẤU HÌNH HIỆN TẠI")
                    : tr("CẤU HÌNH MẶC ĐỊNH")}
              </div>
              <h2>
                {currentLabel === "orbit_direct"
                  ? "Orbit Direct"
                  : currentLabel}
              </h2>
              <div className="sub">
                {s?.model ||
                  (s?.official
                    ? tr("Đăng nhập chính thức trong ứng dụng")
                    : open
                      ? `${s?.ids?.length || 0} ${tr("nhà cung cấp trong cấu hình")}`
                      : tr("Model do ứng dụng chọn"))}
              </div>
              <div className="actions">
                {appId === "codex" && s?.official === false && (
                  <button
                    className="heroPrimary"
                    disabled={busy}
                    onClick={() => onPreview("official")}
                  >
                    <Users /> {tr("Chuyển về ChatGPT")}
                  </button>
                )}
                {s?.mode !== "router" && (
                  <button
                    className={appId === "codex" && s?.official === false ? "" : "heroPrimary"}
                    disabled={busy}
                    onClick={() => onPreview("router")}
                  >
                    <Route /> {tr("Dùng Local Router")}
                  </button>
                )}
                {s?.mode === "router" && (
                  <button className="heroPrimary" onClick={onGoRouter}>
                    <Route /> {tr("Quản lý Router")}
                  </button>
                )}
                {appId === "agy" && (
                  <button onClick={onGoAccounts}>
                    <Users /> {tr("Tài khoản")}
                  </button>
                )}
                <button onClick={onDetails}>
                  <FileText /> {tr("Xem cấu hình")}
                </button>
                {appId === "agy" && data.launch && (
                  <button onClick={onLaunch}>
                    {tr("Mở Antigravity")} <ArrowUpRight />
                  </button>
                )}
              </div>
            </div>
          </section>

          {open && s?.jsonc_warning && (
            <div className="warn">
              <span>
                {tr("Phát hiện tệp")} <code>opencode.jsonc</code>{" "}
                {tr("bên cạnh")} <code>opencode.json</code>
                {tr(". Orbit chỉ chỉnh sửa tệp")} <code>opencode.json</code>{" "}
                {tr("để giữ nguyên chú thích JSONC của bạn.")}
              </span>
            </div>
          )}

          {children}

          <div className="heading">
            <h2>{tr("Kết nối tương thích")}</h2>
            <div className="actions" style={{ flexWrap: "wrap" }}>
              {allCompat.length >= 4 && (
                <div className="searchInput" style={{ width: 200 }}>
                  <Search />
                  <input
                    aria-label={tr("Lọc kết nối...")}
                    placeholder={tr("Lọc kết nối...")}
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                  />
                </div>
              )}
              {allCompat.length > 0 && (
                <button
                  disabled={batchBusy || busy}
                  onClick={testAll}
                  title={tr("Đo độ trễ HTTP tới tất cả kết nối tương thích")}
                >
                  <Gauge className={batchBusy ? "spin" : ""} />{" "}
                  {tr("Đo tốc độ")}
                </button>
              )}
              <button
                disabled={!data.undo || busy}
                title={
                  data.undo
                    ? tr("Xem trước khôi phục")
                    : tr("Chưa có bản sao lưu")
                }
                onClick={onHistory}
              >
                <History /> {tr("Khôi phục")}
              </button>
            </div>
          </div>

          <section className="rows">
            {!open && (
              <div className="row">
                <span className="glyph">
                  <ShieldCheck />
                </span>
                <div className="grow">
                  <div className="rowTitle">
                    <b>
                      {info.official} {tr("· Chính thức")}
                    </b>
                  </div>
                  <div className="rowSub">
                    {tr("Dùng tài khoản đăng nhập gốc trong")} {info.name}
                  </div>
                </div>
                {s?.official ? (
                  <span className="badge">
                    <Check /> {tr("Đang chọn")}
                  </span>
                ) : (
                  <button disabled={busy} onClick={() => onPreview("official")}>
                    {tr("Chuyển về")}
                  </button>
                )}
              </div>
            )}

            <div className="row">
              <span className="glyph" style={{ "--color": "#0f7660" }}>
                <Route />
              </span>
              <div className="grow">
                <div className="rowTitle">
                  <b>Orbit Local Router</b>
                  <span className="pill local">
                    127.0.0.1:{routerStatus?.config?.port || 15721}
                  </span>
                  {routerStatus?.running ? (
                    <span className="latency fast">{tr("Đang chạy")}</span>
                  ) : (
                    <span className="latency mid">{tr("Chưa bật")}</span>
                  )}
                </div>
                <div className="rowSub">
                  Combo:{" "}
                  <code>
                    orbit/{routerStatus?.config?.active_combo || "default"}
                  </code>
                </div>
              </div>
              <button
                className="ghost"
                onClick={onGoRouter}
                title={tr("Mở cấu hình Router")}
              >
                <Settings2 />
              </button>
              {s?.mode === "router" ? (
                <span className="badge">
                  <Check /> {tr("Đang chọn")}
                </span>
              ) : (
                <button disabled={busy} onClick={() => onPreview("router")}>
                  {tr("Áp dụng")} <ChevronRight />
                </button>
              )}
            </div>

            {list.map((p) => {
              const lat = latencies[p.id];
              const isActive = s?.active === p.id;
              const openHas = open && s?.ids?.includes("orbit-" + p.id);
              const preset = PRESET_BY_VENDOR[p.vendor];
              return (
                <div className="row" key={p.id}>
                  <Glyph vendor={p.vendor} color={preset?.color} />
                  <div className="grow">
                    <div className="rowTitle">
                      <b>{p.name}</b>
                      <TierBadge tier={p.tier || preset?.tier} />
                      {lat && (
                        <span
                          className={`latency ${latencyClass(lat)}`}
                          title={
                            lat.ok ? `${lat.count || 0} model` : tr(lat.error)
                          }
                        >
                          {lat.ok ? `${lat.ms} ms` : tr(lat.error) || tr("Lỗi")}
                        </span>
                      )}
                    </div>
                    <div className="rowSub">
                      <span>
                        {p.model}
                        {p.extra?.length ? ` +${p.extra.length}` : ""}
                      </span>
                      <span>· {safeHost(p.url)}</span>
                      {p.contexts?.[p.model] && (
                        <span>
                          · {p.contexts[p.model].toLocaleString(locale())} token
                        </span>
                      )}
                      {p.note && <span>· {p.note}</span>}
                    </div>
                  </div>
                  <button
                    className="ghost"
                    title={tr("Đo độ trễ kết nối")}
                    disabled={testing[p.id]}
                    onClick={() => testOne(p.id)}
                  >
                    <Gauge className={testing[p.id] ? "spin" : ""} />
                  </button>
                  <button
                    className="ghost"
                    title={tr("Sửa kết nối")}
                    disabled={busy}
                    onClick={() => onEdit(p)}
                  >
                    <Settings2 />
                  </button>
                  {openHas ? (
                    <button
                      disabled={busy}
                      onClick={() => onPreview("drop:orbit-" + p.id)}
                    >
                      {tr("Gỡ")}
                    </button>
                  ) : (
                    <button
                      className="ghost"
                      title={tr("Xóa khỏi Orbit")}
                      disabled={busy}
                      onClick={() => onRemove(p)}
                    >
                      <Trash2 />
                    </button>
                  )}
                  {open && openHas && !isActive && (
                    <button
                      disabled={busy}
                      onClick={() =>
                        onPreview(`set-model:orbit-${p.id}/${p.model}`)
                      }
                      title={tr("Đặt làm model mặc định trong OpenCode")}
                    >
                      {tr("Đặt mặc định")}
                    </button>
                  )}
                  {isActive ? (
                    <span className="badge">
                      <Check /> {tr("Đang chọn")}
                    </span>
                  ) : (
                    <button disabled={busy} onClick={() => onPreview(p.id)}>
                      {open
                        ? openHas
                          ? tr("Cập nhật")
                          : tr("Thêm vào app")
                        : tr("Áp dụng")}
                      <ChevronRight />
                    </button>
                  )}
                </div>
              );
            })}

            {open &&
              s?.ids
                ?.filter(
                  (id) =>
                    id === "orbit-router" ||
                    (/^orbit-[a-f0-9]{14,}$/.test(id) &&
                      !allCompat.some((p) => "orbit-" + p.id === id)),
                )
                .map((id) => (
                  <div className="row" key={id}>
                    <div className="grow">
                      <b>{id}</b>
                      <div className="rowSub">
                        {tr("Đang lưu trong OpenCode")}
                      </div>
                    </div>
                    <button
                      disabled={busy}
                      onClick={() => onPreview("drop:" + id)}
                    >
                      {tr("Gỡ")}
                    </button>
                  </div>
                ))}

            {!allCompat.length && (
              <div className="row">
                <span className="glyph neutral">
                  <KeyRound />
                </span>
                <div className="grow">
                  <b>{tr("Chưa có API riêng tương thích")}</b>
                  <div className="rowSub">{tr("Chưa có kết nối API.")}</div>
                </div>
                <button disabled={busy} onClick={() => onAdd()}>
                  <Plus /> {tr("Thêm khóa")}
                </button>
              </div>
            )}
          </section>

          <h3 style={{ margin: "24px 0 10px" }}>{tr("Thiết lập nhanh")}</h3>
          <div className="tiles">
            {quickPresets.map((preset) => (
              <button
                key={preset.vendor}
                disabled={busy}
                onClick={() => onAdd(preset.vendor)}
              >
                <Glyph vendor={preset.vendor} color={preset.color} />
                <span className="tileText">
                  <b>{tr(preset.vendor)}</b>
                  <small>
                    {preset.freeBadge
                      ? tr(preset.freeBadge).split(" (")[0]
                      : tr(preset.category)}
                  </small>
                </span>
              </button>
            ))}
          </div>
        </>
      )}
    </>
  );
}
