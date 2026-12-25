import { tr } from "../lib/i18n.js";
import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Check,
  Download,
  History,
  Moon,
  RefreshCw,
  Sun,
  Upload,
} from "lucide-react";
import { APPS } from "../data/catalog.js";

function fmtBytes(n) {
  if (!n) return "0 B";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(2)} MB`;
}

export default function SettingsView({
  language,
  onLanguage,
  dark,
  onToggleDark,
  onOpenHistory,
  onImported,
  onMessage,
}) {
  const [diag, setDiag] = useState(null);
  const [includeKeys, setIncludeKeys] = useState(false);
  const [overwriteRouter, setOverwriteRouter] = useState(true);
  const [bundleText, setBundleText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function loadDiag() {
    try {
      setDiag(await invoke("diagnostics"));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    loadDiag();
  }, []);

  async function handleExport() {
    setBusy(true);
    setError("");
    try {
      const jsonStr = await invoke("export_bundle", { includeKeys });
      setBundleText(jsonStr);
      const blob = new Blob([jsonStr], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = includeKeys
        ? "orbit-backup-full.json"
        : "orbit-backup-safe.json";
      a.click();
      URL.revokeObjectURL(url);
      onMessage?.(
        includeKeys
          ? tr(
              "Đã xuất bản sao lưu đầy đủ (có API key). Hãy bảo quản tệp cẩn thận.",
            )
          : tr("Đã xuất bản sao lưu an toàn (đã lược bỏ API key)."),
      );
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function handleImport() {
    if (!bundleText.trim()) {
      setError(tr("Hãy chọn tệp JSON hoặc dán nội dung bản xuất Orbit."));
      return;
    }
    setBusy(true);
    setError("");
    try {
      const res = await invoke("import_bundle", {
        payload: bundleText,
        overwriteRouter,
      });
      await onImported?.();
      await loadDiag();
      onMessage?.(
        `${tr("Đã nhập: thêm")} ${res.added}${tr(", cập nhật")} ${res.updated}${tr(", bỏ qua")} ${res.skipped}${res.combos_imported ? `, combo: ${res.combos_imported}` : ""}.`,
      );
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  function onFileChange(e) {
    const file = e.target.files?.[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => setBundleText(String(reader.result || ""));
    reader.readAsText(file);
  }

  return (
    <>
      {error && <div className="warn">{tr(error)}</div>}

      <div className="card">
        <h3>{tr("Giao diện & Môi trường")}</h3>
        <div
          className="actions"
          style={{
            justifyContent: "space-between",
            marginTop: 10,
            flexWrap: "wrap",
          }}
        >
          <div>
            <b>{tr("Chế độ màu sắc")}</b>
          </div>
          <button onClick={onToggleDark}>
            {dark ? <Sun /> : <Moon />}
            {dark ? tr("Chuyển giao diện sáng") : tr("Chuyển giao diện tối")}
          </button>
        </div>

        <label className="languagePicker">
          {tr("Ngôn ngữ")}
          <select value={language} onChange={(e) => onLanguage(e.target.value)}>
            <option value="vi" lang="vi">
              Tiếng Việt
            </option>
            <option value="en" lang="en">
              English
            </option>
          </select>
        </label>
        {diag && (
          <div
            style={{
              marginTop: 14,
              paddingTop: 12,
              borderTop: "1px solid var(--border)",
            }}
          >
            <div className="fieldGrid">
              <div>
                <small>{tr("Phiên bản")}</small>
                <div>
                  <b>Orbit {diag.version}</b>
                </div>
              </div>
              <div>
                <small>Antigravity CLI (agy)</small>
                <div>
                  <span
                    className={
                      "latency " + (diag.agy_cli_found ? "fast" : "mid")
                    }
                  >
                    {diag.agy_cli_found ? (
                      <>
                        <Check size={11} /> {tr("Sẵn sàng")}
                      </>
                    ) : (
                      tr("Chưa cài đặt")
                    )}
                  </span>
                </div>
              </div>
              <div>
                <small>Google Chrome</small>
                <div>
                  <span
                    className={
                      "latency " + (diag.chrome_found ? "fast" : "mid")
                    }
                  >
                    {diag.chrome_found ? (
                      <>
                        <Check size={11} /> {tr("Đã tìm thấy")}
                      </>
                    ) : (
                      tr("Không tìm thấy")
                    )}
                  </span>
                </div>
              </div>
            </div>
            <div style={{ marginTop: 10 }}>
              <small>{tr("Thư mục dữ liệu")}</small>
              <code>{diag.data_dir}</code>
            </div>
          </div>
        )}
      </div>

      <div className="card">
        <h3>{tr("Xuất / Nhập cấu hình Orbit")}</h3>

        <label className="checkRow">
          <input
            type="checkbox"
            checked={includeKeys}
            onChange={(e) => setIncludeKeys(e.target.checked)}
          />
          {tr("Bao gồm API key khi xuất (chỉ bật khi tự sao lưu cá nhân)")}
        </label>
        <label className="checkRow">
          <input
            type="checkbox"
            checked={overwriteRouter}
            onChange={(e) => setOverwriteRouter(e.target.checked)}
          />
          {tr("Nhập cả Combo và thông số Bộ định tuyến cục bộ")}
        </label>

        <div className="actions" style={{ marginTop: 12, flexWrap: "wrap" }}>
          <button className="primary" disabled={busy} onClick={handleExport}>
            <Download /> {tr("Xuất JSON")}
          </button>
          <label
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 6,
              margin: 0,
              cursor: "pointer",
              padding: "7px 11px",
              borderRadius: 8,
              border: "1px solid var(--border)",
              background: "var(--surface)",
              fontSize: 13,
              fontWeight: 560,
            }}
          >
            <Upload size={15} /> {tr("Chọn tệp JSON")}
            <input
              type="file"
              accept=".json,application/json"
              style={{ display: "none" }}
              onChange={onFileChange}
            />
          </label>
          <button disabled={busy || !bundleText.trim()} onClick={handleImport}>
            <Upload /> {tr("Nhập từ ô bên dưới")}
          </button>
        </div>

        <textarea
          className="monoEditor"
          style={{ minHeight: 160, marginTop: 12 }}
          placeholder='{"format": "orbit-bundle-v1", ...}'
          value={bundleText}
          onChange={(e) => setBundleText(e.target.value)}
        />
      </div>

      <div className="card">
        <div
          className="actions"
          style={{ justifyContent: "space-between", marginBottom: 10 }}
        >
          <div>
            <h3>{tr("Bản sao lưu cục bộ")}</h3>
          </div>
          <button onClick={loadDiag}>
            <RefreshCw /> {tr("Quét lại")}
          </button>
        </div>
        {!diag?.backups?.length ? (
          <p>{tr("Chưa có bản sao lưu cấu hình nào được ghi nhận.")}</p>
        ) : (
          <div className="rows">
            {diag.backups.map((b) => (
              <div className="row" key={b.app}>
                <div className="grow">
                  <b>{APPS[b.app]?.title || b.app}</b>
                  <div className="rowSub">
                    {b.count} {tr("bản khôi phục ·")} {fmtBytes(b.size)}
                  </div>
                </div>
                <button onClick={() => onOpenHistory(b.app)}>
                  <History /> {tr("Xem lịch sử")}
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </>
  );
}
