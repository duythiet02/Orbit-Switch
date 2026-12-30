import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { FolderOpen, RefreshCw, X } from "lucide-react";
import { tr } from "../lib/i18n.js";

const commands = {
  agy: "agy --conversation <ID>",
  codex: "codex resume",
  claude_code: "claude --resume",
  gemini_cli: "gemini --resume",
  open: "opencode",
};

const scannableApps = new Set(["agy", "codex", "open", "claude_code"]);

function shortFolder(fullPath) {
  if (!fullPath) return "";
  const parts = fullPath.replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts.length >= 2 ? parts.slice(-2).join("\\") : fullPath;
}

export default function SafeSwitch({ app, busy }) {
  const [path, setPath] = useState("");
  const [id, setId] = useState("");
  const [message, setMessage] = useState("");
  const [opening, setOpening] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const [candidates, setCandidates] = useState([]);
  const [scanning, setScanning] = useState(false);
  const [scanError, setScanError] = useState("");
  const [selectedKey, setSelectedKey] = useState("");
  const command = commands[app];
  const canScan = scannableApps.has(app);

  async function scanCandidates() {
    if (!canScan || scanning) return;
    setScanning(true);
    setScanError("");
    try {
      const list = await invoke("resume_candidates", { app });
      setCandidates(Array.isArray(list) ? list : []);
    } catch (error) {
      setCandidates([]);
      setScanError(String(error));
    } finally {
      setScanning(false);
    }
  }

  function handleSelectCandidate(nextId) {
    setSelectedKey(nextId);
    if (!nextId) {
      if (app === "codex") setId("");
      return;
    }
    const item = candidates.find((c) => c.id === nextId);
    if (!item) return;
    if (item.path) setPath(item.path);
    setId(app === "agy" || app === "codex" ? item.id : "");
    setMessage("");
  }

  async function browseFolder() {
    if (busy || browsing) return;
    setBrowsing(true);
    setMessage("");
    try {
      const picked = await invoke("pick_folder", {
        initial: path.trim() || null,
      });
      if (picked) setPath(picked);
    } catch (error) {
      setMessage(String(error));
    } finally {
      setBrowsing(false);
    }
  }

  async function resume(event) {
    event.preventDefault();
    if (busy || opening) return;
    setOpening(true);
    setMessage("");
    try {
      await invoke("resume_task", { app, path: path.trim(), id: id.trim() });
      setMessage("Đã mở CLI. Kiểm tra tài khoản và cuộc trò chuyện trước khi tiếp tục.");
    } catch (error) {
      setMessage(String(error));
    } finally {
      setOpening(false);
    }
  }

  return (
    <details
      className="accountTools"
      onToggle={(e) => {
        if (e.currentTarget.open) {
          if (canScan) scanCandidates();
        } else {
          setPath("");
          setId("");
          setMessage("");
          setSelectedKey("");
          setScanError("");
        }
      }}
    >
      <summary>
        Smart Safe Switch ·{" "}
        {app === "codex" ? tr("Mở CLI thủ công") : tr("Tiếp tục công việc")}
      </summary>
      <p>
        {tr("Bạn có thể chuyển tay khi ứng dụng và CLI vẫn mở. Cửa sổ đang chạy có thể vẫn dùng tài khoản cũ. Hãy kiểm tra tài khoản trước khi tiếp tục.")}
      </p>
      {command && (
        <>
          <p>
            {tr("Dùng thư mục dự án gốc đáng tin cậy. Với CLI dạng script, chạy trong terminal")}{" "}
            <code>{command}</code>
            {app === "open" && (
              <>
                {" "}
                → <code>/sessions</code>
              </>
            )}
          </p>
          {canScan && (
            <div className="toolsRow">
              <select
                className="resumeSelect"
                aria-label={tr("Chọn cuộc trò chuyện")}
                value={selectedKey}
                disabled={!!busy || opening}
                onChange={(e) => handleSelectCandidate(e.target.value)}
              >
                <option value="">
                  {scanning
                    ? tr("Đang quét cuộc trò chuyện…")
                    : candidates.length
                      ? tr("Chọn cuộc trò chuyện đang làm / gần đây…")
                      : tr("Chưa tìm thấy cuộc trò chuyện nào (nhập thủ công)")}
                </option>
                {candidates.map((item) => {
                  const folderShort = shortFolder(item.path);
                  const prefix = item.active
                    ? `● ${tr("Đang chạy")} · `
                    : "";
                  const label = `${prefix}${item.title || item.id}${folderShort ? " — " + folderShort : ""} (${item.id.slice(0, 8)})`;
                  return (
                    <option key={item.id} value={item.id}>
                      {label}
                    </option>
                  );
                })}
              </select>
              <button
                type="button"
                className="iconMiniBtn"
                aria-label={tr("Quét lại")}
                title={tr("Quét lại cuộc trò chuyện")}
                disabled={!!busy || scanning}
                onClick={scanCandidates}
              >
                <RefreshCw size={13} className={scanning ? "spin" : ""} />
              </button>
            </div>
          )}
          {scanError && <p role="status">{tr(scanError)}</p>}
          <form className="toolsRow" onSubmit={resume}>
            <input
              required
              aria-label={tr("Thư mục dự án gốc")}
              placeholder={tr("Thư mục dự án gốc")}
              value={path}
              onChange={(e) => setPath(e.target.value)}
            />
            <button
              type="button"
              className="browseBtn"
              title={tr("Chọn thư mục dự án")}
              disabled={!!busy || browsing}
              onClick={browseFolder}
            >
              <FolderOpen size={13} /> {tr("Chọn…")}
            </button>
            {app === "agy" && (
              <input
                required
                maxLength={128}
                aria-label="Conversation ID"
                placeholder="Conversation ID"
                value={id}
                onChange={(e) => {
                  setId(e.target.value);
                  setSelectedKey("");
                }}
              />
            )}
            {app === "codex" && id && (
              <button
                type="button"
                className="browseBtn"
                title={tr("Bỏ chọn cuộc trò chuyện")}
                onClick={() => {
                  setId("");
                  setSelectedKey("");
                }}
              >
                ID: {id.slice(0, 8)}… <X size={12} />
              </button>
            )}
            <button
              disabled={
                !!busy ||
                opening ||
                !path.trim() ||
                (app === "agy" && !id.trim())
              }
            >
              {tr("Mở CLI")}
            </button>
          </form>
          {message && <p role="status">{tr(message)}</p>}
        </>
      )}
    </details>
  );
}
