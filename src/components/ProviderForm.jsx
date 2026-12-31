import { tr, locale } from "../lib/i18n.js";
import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowLeft, ArrowRight, Radio, Search } from "lucide-react";
import {
  APPS,
  PRESETS,
  PRESET_BY_VENDOR,
  PRESET_CATEGORIES,
  PROTOCOLS,
  compatible,
  isLoopbackUrl,
} from "../data/catalog.js";
import { Glyph, TierBadge } from "./Icons.jsx";

export default function ProviderForm({
  app,
  start,
  edit,
  done,
  onCancel,
  onDirty,
  onBusyChange,
}) {
  const buildFromPreset = (vendor) => {
    const preset = PRESET_BY_VENDOR[vendor] || PRESET_BY_VENDOR["Tùy chỉnh"];
    const appInfo = APPS[app];
    const protocol =
      vendor === "Tùy chỉnh" ? appInfo.allowed[0] : preset.protocol;
    return {
      name: vendor === "Tùy chỉnh" ? "" : vendor,
      vendor,
      url: preset.url,
      model: preset.model,
      contexts: {},
      extra: [],
      protocol,
      key: "",
      tier: preset.tier || "cheap",
      note: "",
    };
  };

  const [step, setStep] = useState(edit || start ? "form" : "gallery");
  const [cat, setCat] = useState("Tất cả");
  const [query, setQuery] = useState("");
  const [p, set] = useState(() =>
    edit
      ? {
          tier: "",
          note: "",
          contexts: {},
          extra: [],
          ...edit,
          key: "",
        }
      : buildFromPreset(start || "Gemini"),
  );
  const [more, setMore] = useState((edit?.extra || []).join(", "));
  const [info, setInfo] = useState("");
  const [models, setModels] = useState([]);
  const [busy, setBusy] = useState(false);
  const searchRef = useRef(null);

  useEffect(() => {
    if (step === "gallery") {
      searchRef.current?.focus();
    }
    const onKey = (e) => {
      if (
        step === "gallery" &&
        (e.ctrlKey || e.metaKey) &&
        e.key.toLowerCase() === "f"
      ) {
        e.preventDefault();
        searchRef.current?.focus();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [step]);

  const markDirty = () => onDirty?.(true);

  const change = (k) => (e) => {
    markDirty();
    set((prev) => ({ ...prev, [k]: e.target.value }));
    if (k !== "model" && k !== "tier" && k !== "note" && k !== "name") {
      setInfo("");
      setModels([]);
    }
  };

  const pickPreset = (preset) => {
    markDirty();
    set(buildFromPreset(preset.vendor));
    setMore("");
    setModels([]);
    setInfo("");
    setStep("form");
  };

  const filteredPresets = PRESETS.filter((preset) => {
    if (!compatible(app, preset) && preset.vendor !== "Tùy chỉnh") return false;
    if (cat !== "Tất cả" && preset.category !== cat) return false;
    if (!query.trim()) return true;
    const q = query.trim().toLowerCase();
    return (
      tr(preset.vendor).toLowerCase().includes(q) ||
      preset.url.toLowerCase().includes(q) ||
      preset.model.toLowerCase().includes(q) ||
      tr(preset.freeBadge).toLowerCase().includes(q)
    );
  });

  const loopback = isLoopbackUrl(p.url);
  const presetInfo = PRESET_BY_VENDOR[p.vendor];

  async function run(test) {
    setBusy(true);
    onBusyChange?.(true);
    setInfo("");
    try {
      const profile = {
        ...p,
        name: p.name.trim(),
        url: p.url.trim().replace(/\/+$/, ""),
        model: p.model.trim(),
        key: p.key.trim(),
        note: (p.note || "").trim(),
      };
      profile.extra = [
        ...new Set(
          more
            .split(/[,;\n]+/)
            .map((x) => x.trim())
            .filter((x) => x && x !== profile.model),
        ),
      ];
      profile.contexts = Object.fromEntries(
        Object.entries(p.contexts || {}).filter(([id]) =>
          [profile.model, ...profile.extra].includes(id),
        ),
      );
      if (test) {
        const res = await invoke("models", {
          profile: { ...profile, name: "probe", model: "probe" },
        });
        setModels(res.names);
        set((prev) => ({
          ...prev,
          contexts: { ...prev.contexts, ...res.contexts },
        }));
        setInfo(
          `${res.ms} ${tr("ms · Đã nhận")} ${res.names.length} ${tr("model. Thời gian đo cho API danh sách model.")}`,
        );
      } else {
        await done(profile);
      }
    } catch (e) {
      setInfo(tr(String(e)));
    } finally {
      setBusy(false);
      onBusyChange?.(false);
    }
  }

  if (step === "gallery") {
    return (
      <div>
        <h2>{tr("Chọn nhà cung cấp API")}</h2>
        <div className="searchInput" style={{ marginTop: 12 }}>
          <Search />
          <input
            ref={searchRef}
            placeholder={tr("Tìm Gemini, Groq, OpenRouter, Ollama, 9Router...")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        <div className="chipBar">
          {PRESET_CATEGORIES.map((c) => (
            <button
              type="button"
              key={c}
              className={"chip" + (cat === c ? " active" : "")}
              onClick={() => setCat(c)}
            >
              {tr(c)}
            </button>
          ))}
        </div>
        <div className="presetGrid">
          {filteredPresets.map((preset) => (
            <button
              type="button"
              key={preset.vendor}
              className="presetCard"
              onClick={() => pickPreset(preset)}
            >
              <div className="presetCardHead">
                <Glyph vendor={preset.vendor} color={preset.color} />
                <b>{tr(preset.vendor)}</b>
              </div>
              {preset.freeBadge ? (
                <small style={{ color: "var(--ok-text)" }}>
                  {tr(preset.freeBadge)}
                </small>
              ) : (
                <small>{PROTOCOLS[preset.protocol]}</small>
              )}
              <div style={{ marginTop: "auto" }}>
                <TierBadge tier={preset.tier} />
              </div>
            </button>
          ))}
        </div>
        <footer>
          <button type="button" onClick={onCancel}>
            {tr("Đóng")}
          </button>
        </footer>
      </div>
    );
  }

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        run(false);
      }}
    >
      <div
        className="actions"
        style={{ justifyContent: "space-between", marginBottom: 4 }}
      >
        <div className="actions">
          {!edit && (
            <button
              type="button"
              className="ghost"
              title={tr("Quay lại danh mục mẫu")}
              onClick={() => setStep("gallery")}
            >
              <ArrowLeft /> {tr("Mẫu khác")}
            </button>
          )}
          <h2>
            {edit ? tr("Sửa") : tr("Thêm")} {tr("kết nối API")}
          </h2>
        </div>
      </div>
      {presetInfo?.freeBadge && (
        <div className="notice" style={{ marginTop: 8 }}>
          <span>{tr(presetInfo.freeBadge)}</span>
        </div>
      )}
      <div className="fieldGrid">
        <label>
          {tr("Nhà cung cấp")}
          <select
            disabled={busy}
            value={PRESET_BY_VENDOR[p.vendor] ? p.vendor : "Tùy chỉnh"}
            onChange={(e) => {
              markDirty();
              const next = buildFromPreset(e.target.value);
              set({ ...next, id: p.id || "", key: edit ? "" : p.key });
              setMore("");
              setModels([]);
              setInfo("");
            }}
          >
            {PRESETS.filter(
              (pr) => compatible(app, pr) || pr.vendor === "Tùy chỉnh",
            ).map((pr) => (
              <option key={pr.vendor} value={pr.vendor}>
                {tr(pr.vendor)}
              </option>
            ))}
          </select>
        </label>
        <label>
          {tr("Phân tầng ưu tiên (Router)")}
          <select value={p.tier || "cheap"} onChange={change("tier")}>
            <option value="subscription">{tr("Tầng 1 · Gói chính")}</option>
            <option value="cheap">{tr("Tầng 2 · Giá tốt")}</option>
            <option value="free">{tr("Tầng 3 · Miễn phí")}</option>
            <option value="local">{tr("Cục bộ (Localhost)")}</option>
          </select>
        </label>
      </div>
      <label>
        {tr("Tên kết nối")}
        <input
          required
          autoComplete="off"
          spellCheck="false"
          value={p.name}
          onChange={change("name")}
          placeholder={tr("Ví dụ: Groq miễn phí dự phòng")}
        />
      </label>
      <label>
        {tr("Giao thức")}
        <select disabled={busy} value={p.protocol} onChange={change("protocol")}>
          {Object.entries(PROTOCOLS).map(([k, label]) => (
            <option key={k} value={k}>
              {label}
              {!APPS[app].allowed.includes(k)
                ? ` (${tr("chỉ dùng qua Router")})`
                : ""}
            </option>
          ))}
        </select>
      </label>
      <label>
        {tr("Địa chỉ API (Base URL)")}
        <input
          required
          type="url"
          disabled={busy}
          autoComplete="off"
          spellCheck="false"
          value={p.url}
          onChange={change("url")}
          placeholder={
            p.protocol === "genai" || p.protocol === "anthropic"
              ? "https://example.com"
              : tr("https://example.com/v1 hoặc http://127.0.0.1:11434/v1")
          }
        />
      </label>
      <label>
        API key {loopback && tr("(không bắt buộc cho localhost)")}
        <input
          required={!edit && !loopback}
          type="password"
          disabled={busy}
          autoComplete="off"
          spellCheck="false"
          value={p.key}
          onChange={change("key")}
          placeholder={
            edit
              ? tr("Để trống để giữ khóa cũ")
              : loopback
                ? tr("Để trống nếu dùng Ollama / LM Studio")
                : tr("Nhập khóa của bạn")
          }
        />
      </label>
      <div className="inline">
        <label>
          Model ID
          <input
            required
            autoComplete="off"
            spellCheck="false"
            value={p.model}
            onChange={change("model")}
            placeholder={tr("Nhập ID chính xác")}
            list="orbit-model-choices"
          />
        </label>
        <button
          type="button"
          disabled={busy || (!edit && !loopback && !p.key) || !p.url}
          onClick={() => run(true)}
        >
          <Radio /> {busy ? tr("Đang xử lý") : tr("Lấy model")}
        </button>
      </div>
      <datalist id="orbit-model-choices">
        {models.map((m) => (
          <option key={m} value={m} />
        ))}
      </datalist>
      {app === "codex" && models.length > 0 && p.model.trim() && !models.includes(p.model.trim()) && (
        <div className="notice" role="status">
          <span>{tr("Model này không có trong danh sách API vừa trả về. Hãy kiểm tra Model ID trước khi lưu.")}</span>
        </div>
      )}
      {models.length > 0 && (
        <select
          aria-label={tr("Chọn model")}
          value=""
          onChange={change("model")}
          style={{ marginTop: 7 }}
        >
          <option disabled value="">
            {tr("Chọn trong")} {models.length} model
          </option>
          {models.map((m) => (
            <option value={m} key={m}>
              {m}
              {p.contexts?.[m]
                ? ` · ${p.contexts[m].toLocaleString(locale())} token`
                : ""}
            </option>
          ))}
        </select>
      )}
      {p.contexts?.[p.model] && (
        <small style={{ marginTop: 5 }}>
          {tr("Context / đầu vào:")}{" "}
          {p.contexts[p.model].toLocaleString(locale())} token
        </small>
      )}
      <label>
        {tr("Model bổ sung")}
        <textarea
          rows={2}
          value={more}
          onChange={(e) => {
            markDirty();
            setMore(e.target.value);
          }}
          placeholder={tr("Các ID cách nhau bằng dấu phẩy hoặc xuống dòng")}
        />
      </label>
      {models.length > 0 && (
        <select
          aria-label={tr("+ Thêm model từ danh sách")}
          value=""
          style={{ marginTop: 6 }}
          onChange={(e) => {
            const val = e.target.value;
            const existing = more
              .split(/[,\n]/)
              .map((s) => s.trim())
              .filter(Boolean);
            if (!existing.includes(val)) {
              markDirty();
              setMore([...existing, val].join(", "));
            }
          }}
        >
          <option value="" disabled>
            {tr("+ Thêm model từ danh sách")}
          </option>
          {models
            .filter((m) => m !== p.model)
            .map((m) => (
              <option key={m}>{m}</option>
            ))}
        </select>
      )}
      <label>
        {tr("Ghi chú (tùy chọn)")}
        <input
          value={p.note || ""}
          onChange={change("note")}
          placeholder={tr(
            "Ví dụ: hạn mức reset lúc 7h sáng, ưu tiên viết code",
          )}
        />
      </label>
      {info && (
        <div
          role="status"
          className={info.includes("ms ·") ? "notice" : "warn"}
        >
          <span>{info}</span>
        </div>
      )}
      <footer>
        <button type="button" onClick={onCancel}>
          {tr("Hủy")}
        </button>
        <button disabled={busy} className="primary">
          {tr("Lưu kết nối")} <ArrowRight />
        </button>
      </footer>
    </form>
  );
}
