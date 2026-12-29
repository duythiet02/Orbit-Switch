import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { language, locale } from "../lib/i18n.js";
import { forecast, quotaLevel, chooseAccount } from "../lib/quotaSwitch.js";

const t = (en, vi) => (language === "vi" ? vi : en);
const date = (ms) =>
  new Date(ms).toLocaleString(locale(), {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });

export default function AccountTools({
  toolsRef,
  data,
  busy,
  action,
  options,
  change,
  switchTo,
  privacy,
  togglePrivacy,
}) {
  const [path, setPath] = useState("");
  const [launching, setLaunching] = useState(false);
  const [status, setStatus] = useState("");
  const source = data.list.find((c) => c.email === data.active);
  const models = [...new Set(source?.rows.map((r) => r.group).filter(Boolean))];
  const target = chooseAccount(data, 25, Date.now(), options.model);
  const events = {
    login: t("Signed in", "Đăng nhập"),
    switch: t("Switched", "Đã chuyển"),
    failed: t("Switch failed", "Chuyển thất bại"),
    expired: t("Session not verified", "Chưa xác minh được phiên"),
    pending: t("Switch not confirmed", "Chưa xác nhận chuyển"),
    remove: t("Removed", "Đã gỡ"),
    restore: t("Restored", "Khôi phục"),
  };
  async function launch() {
    setLaunching(true);
    try {
      await invoke("launch_project", { path: path.trim() });
      setStatus(t("Codex started", "Đã mở Codex"));
    } catch (e) {
      setStatus(String(e));
    } finally {
      setLaunching(false);
    }
  }
  return (
    <details ref={toolsRef} className="accountTools">
      <summary>
        {t("Account tools", "Công cụ tài khoản")} · Ctrl + Shift + K
      </summary>
      <div className="toolsRow">
        <label>
          <input type="checkbox" checked={privacy} onChange={togglePrivacy} />
          {t("Hide identities", "Ẩn danh tính")} · Ctrl + Shift + H
        </label>
        {["background", "alerts"].map((key) => (
          <label key={key}>
            <input
              type="checkbox"
              checked={options[key]}
              disabled={!!busy}
              onChange={(e) => change(key, e.target.checked)}
            />
            {key === "background"
              ? t("Background refresh", "Cập nhật nền")
              : t("Windows alerts", "Thông báo Windows")}
          </label>
        ))}
        {options.background && <label><input type="checkbox" disabled={!!busy}
          checked={options.rotation} onChange={e=>change("rotation",e.target.checked)}/>
          {t("Allow background switching when Antigravity and agy are closed","Cho phép chuyển nền khi đã đóng Antigravity và agy")}</label>}
        <select
          aria-label={t("Quota group", "Nhóm hạn mức")}
          value={options.model}
          disabled={!!busy}
          onChange={(e) => change("model", e.target.value)}
        >
          <option value="">{t("All models", "Tất cả mô hình")}</option>
          {options.model && !models.includes(options.model) && (
            <option disabled>{options.model}</option>
          )}
          {models.map((m) => (
            <option key={m}>{m}</option>
          ))}
        </select>
      </div>
      <p>
        {t(
          "Rotation stays within the same group. Blank groups match each other. Alerts use 20%, 10% and 5%.",
          "Chỉ chuyển trong cùng nhóm, kể cả nhóm để trống. Cảnh báo ở 20%, 10% và 5%.",
        )}
      </p>
      <p>
        {data.cli_found ? "CLI ✓" : t("CLI missing", "Thiếu CLI")} ·{" "}
        {data.desktop_found
          ? "Desktop ✓"
          : t("Desktop not detected", "Chưa tìm thấy Desktop")}{" "}
        ·{" "}
        {data.active
          ? t("Signed in", "Đã đăng nhập")
          : t("Verify sign-in", "Cần xác minh")}
      </p>
      {data.list.map((c, i) => {
        const duplicate = data.list.some((other, j) => j !== i && other.email.trim().toLowerCase() === c.email.trim().toLowerCase());
        const level = quotaLevel(c),
          end = forecast(c);
        return (
          <div key={c.email + i} className="toolsRow toolAccount">
            {duplicate && <strong>{t("Duplicate account", "Tài khoản trùng")}</strong>}
            <b>{privacy ? "#" + (i + 1) : c.email}</b>
            <span>
              {c.profile_ok
                ? "Chrome ✓"
                : t("Check Chrome profile", "Kiểm tra hồ sơ Chrome")}
            </span>
            <span>
              {c.has_snapshot
                ? t("Saved", "Đã lưu")
                : t("No saved session", "Chưa lưu phiên")}
            </span>
            <span>
              {level == null
                ? t("Refresh needed", "Cần cập nhật")
                : level + "%"}
            </span>
            {end && (
              <span>
                ≈ {t("Empty by ", "Hết lúc ")}
                {date(end)}
              </span>
            )}
            {!privacy && (
              <form
                key={c.group}
                onSubmit={(e) => {
                  e.preventDefault();
                  action(
                    "group",
                    c.email,
                    e.currentTarget.elements.group.value,
                  );
                }}
              >
                <input
                  name="group"
                  maxLength={32}
                  aria-label={t("Group", "Nhóm")}
                  placeholder={t("Group", "Nhóm")}
                  defaultValue={c.group}
                />
                <button disabled={!!busy}>{t("Save", "Lưu")}</button>
              </form>
            )}
            {!privacy && c.has_snapshot && c.email !== data.active && (
              <button disabled={!!busy} onClick={() => switchTo(c)}>
                {target === c
                  ? t("Switch to recommended", "Chuyển sang đề xuất")
                  : t("Quick switch", "Chuyển nhanh")}
              </button>
            )}
          </div>
        );
      })}
      {!privacy && (
        <>
          <details>
            <summary>
              {t("Recycle bin · 7 days", "Thùng rác · 7 ngày")} (
              {data.trash?.length || 0})
            </summary>
            {data.trash?.map((c) => (
              <div className="toolsRow" key={c.email}>
                {c.email} · {date(c.until * 1000)}
                <button
                  disabled={!!busy}
                  onClick={() => action("restore", c.email)}
                >
                  {t("Restore", "Khôi phục")}
                </button>
              </div>
            ))}
          </details>
          <details>
            <summary>
              {t("Account history", "Lịch sử tài khoản")} (
              {data.history?.length || 0})
            </summary>
            {data.history?.map((h, i) => (
              <p key={i}>
                {date(h.at * 1000)} · {events[h.event]} · {h.email}
              </p>
            ))}
          </details>
          <details>
            <summary>
              {t("Codex CLI project profiles", "Hồ sơ dự án Codex CLI")}
            </summary>
            <p>
              {t(
                "One separate Codex home per local folder. Sign in separately on first use. Only open trusted projects.",
                "Mỗi thư mục có cấu hình Codex riêng. Đăng nhập riêng lần đầu. Chỉ mở dự án đáng tin cậy.",
              )}
            </p>
            <div className="toolsRow">
              <input
                aria-label={t("Project folder", "Thư mục dự án")}
                placeholder={t("Full local folder path", "Đường dẫn đầy đủ")}
                value={path}
                onChange={(e) => setPath(e.target.value)}
              />
              <button
                disabled={!path.trim() || launching || !!busy}
                onClick={launch}
              >
                {t("Launch Codex", "Mở Codex")}
              </button>
              <span role="status">{status}</span>
            </div>
          </details>
        </>
      )}
    </details>
  );
}
