import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { FolderOpen } from "lucide-react";
import { locale, tr } from "../lib/i18n.js";
import { forecast, quotaLevel, chooseAccount } from "../lib/quotaSwitch.js";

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
  resume,
}) {
  const [path, setPath] = useState("");
  const [launching, setLaunching] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const [status, setStatus] = useState("");
  const source = data.list.find((c) => c.email === data.active);
  const models = [...new Set(source?.rows.map((r) => r.group).filter(Boolean))];
  const target = chooseAccount(data, 25, Date.now(), options.model);
  const events = {
    login: tr("Đăng nhập"),
    switch: tr("Đã chuyển"),
    failed: tr("Chuyển thất bại"),
    expired: tr("Chưa xác minh được phiên"),
    pending: tr("Chưa xác nhận chuyển"),
    remove: tr("Đã gỡ"),
    restore: tr("Khôi phục"),
  };
  async function browseFolder() {
    if (busy || browsing) return;
    setBrowsing(true);
    setStatus("");
    try {
      const picked = await invoke("pick_folder", {
        initial: path.trim() || null,
      });
      if (picked) setPath(picked);
    } catch (e) {
      setStatus(String(e));
    } finally {
      setBrowsing(false);
    }
  }
  async function launch() {
    setLaunching(true);
    setStatus("");
    try {
      await invoke("launch_project", { path: path.trim() });
      setStatus("Đã mở Codex");
    } catch (e) {
      setStatus(String(e));
    } finally {
      setLaunching(false);
    }
  }
  return (
    <details ref={toolsRef} className="accountTools">
      <summary>
        {tr("Công cụ tài khoản")} · Ctrl + Shift + K
      </summary>
      <div className="toolsRow">
        <label>
          <input type="checkbox" checked={privacy} onChange={togglePrivacy} />
          {tr("Ẩn danh tính")} · Ctrl + Shift + H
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
              ? tr("Cập nhật nền")
              : tr("Thông báo Windows")}
          </label>
        ))}
        {options.background && <label><input type="checkbox" disabled={!!busy}
          checked={options.rotation} onChange={e=>change("rotation",e.target.checked)}/>
          {tr("Cho phép chuyển nền khi đã đóng Antigravity và agy")}</label>}
        <label>
          <input
            type="checkbox"
            disabled={!!busy}
            checked={!!options.hotSwitch}
            onChange={(e) => change("hotSwitch", e.target.checked)}
          />
          {tr("Cho phép chuyển phiên CLI khi Antigravity đang mở nhưng không có tác vụ đang chạy hoặc đang chờ.")}
        </label>
        <select
          aria-label={tr("Nhóm hạn mức")}
          value={options.model}
          disabled={!!busy}
          onChange={(e) => change("model", e.target.value)}
        >
          <option value="">{tr("Tất cả mô hình")}</option>
          {options.model && !models.includes(options.model) && (
            <option disabled>{options.model}</option>
          )}
          {models.map((m) => (
            <option key={m}>{m}</option>
          ))}
        </select>
      </div>
      <div className="toolsRow">
        <label>
          <input type="checkbox" checked={resume.installed}
            disabled={!!busy || resume.pending}
            onChange={e => resume.toggle(e.target.checked)} />
          {tr("Hết hạn mức, tiếp tục đúng tác vụ trong Antigravity Desktop")}
        </label>
        {resume.hookMismatch && (
          <button
            type="button"
            disabled={!!busy || resume.pending}
            onClick={() => resume.toggle(true, null, true)}
          >
            {tr("Cập nhật đường dẫn hook")}
          </button>
        )}
      </div>
      {resume.hookMismatch && (
        <p className="warnText">
          {tr("Hook đang trỏ bản Orbit.exe khác. Bấm Cập nhật đường dẫn hook để gắn vào bản đang chạy.")}
        </p>
      )}
      <p>
        {tr("Thêm hook Stop của Google. Tài khoản dự phòng cùng nhóm có thể nhận ngữ cảnh tác vụ. Orbit chỉ yêu cầu tiếp tục một lần và giữ Desktop mở.")}
        {resume.installed && " " + tr("Nếu tác vụ đã dừng vì hết hạn mức, Orbit có thể dùng phiên còn dưới ngưỡng khi không có lựa chọn tốt hơn.")}
        {resume.installed && !resume.ready && " " + tr("Đang tạm dừng. Cần hai phiên Google, tự chuyển, chuyển CLI và chuyển nền.")}
      </p>
      {resume.installed && <>
        <div className="toolsRow">
          <label>
            <input type="checkbox" checked={resume.welcome}
              disabled={!!busy || resume.pending || (!resume.welcome && !resume.canEnableWelcome)}
              onChange={e => resume.toggle(null, e.target.checked)} />
            {tr("Tự bấm Continue ở màn hình chào khi tự chuyển tài khoản")}
          </label>
          {resume.welcome && resume.uncovered > 0 && (
            <button
              type="button"
              disabled={!!busy || resume.pending}
              onClick={() => resume.toggle(null, true)}
            >
              {tr("Cập nhật đồng ý")}
            </button>
          )}
        </div>
        {resume.welcome && resume.uncovered > 0 && (
          <p className="warnText">
            {tr("Có tài khoản mới chưa xác nhận màn hình chào.")}
          </p>
        )}
        <p>{tr("Orbit đưa Antigravity lên trước khi tự chuyển giữa các phiên đã lưu lúc bật. Giữ hai ô đã chọn, cho phép Google dùng dữ liệu tương tác và gửi email. Nếu nội dung thay đổi, Orbit sẽ dừng.")}</p>
      </>}
      <p>
        {tr("Chỉ chuyển trong cùng nhóm, kể cả nhóm để trống. Cảnh báo ở 20%, 10% và 5%.")}
      </p>
      <p>
        {data.cli_found ? "CLI ✓" : tr("Thiếu CLI")} ·{" "}
        {data.desktop_found
          ? "Desktop ✓"
          : tr("Chưa tìm thấy Desktop")}{" "}
        ·{" "}
        {data.active
          ? tr("Đã đăng nhập")
          : tr("Cần xác minh")}
      </p>
      {data.list.map((c, i) => {
        const duplicate = data.list.some((other, j) => j !== i && other.email.trim().toLowerCase() === c.email.trim().toLowerCase());
        const level = quotaLevel(c),
          end = forecast(c);
        return (
          <div key={c.email + i} className="toolsRow toolAccount">
            {duplicate && <strong>{tr("Tài khoản trùng")}</strong>}
            <b>{privacy ? "#" + (i + 1) : c.email}</b>
            <span>
              {c.profile_ok
                ? "Chrome ✓"
                : tr("Kiểm tra hồ sơ Chrome")}
            </span>
            <span>
              {c.has_snapshot
                ? tr("Đã lưu")
                : tr("Chưa lưu phiên")}
            </span>
            <span>
              {level == null
                ? tr("Cần cập nhật")
                : level + "%"}
            </span>
            {end && (
              <span>
                ≈ {tr("Hết lúc")}{" "}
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
                  aria-label={tr("Nhóm")}
                  placeholder={tr("Nhóm")}
                  defaultValue={c.group}
                />
                <button disabled={!!busy}>{tr("Lưu")}</button>
              </form>
            )}
            {!privacy && c.has_snapshot && c.email !== data.active && (
              <button disabled={!!busy} onClick={() => switchTo(c)}>
                {target === c
                  ? tr("Chuyển sang đề xuất")
                  : tr("Chuyển nhanh")}
              </button>
            )}
          </div>
        );
      })}
      {!privacy && (
        <>
          <details>
            <summary>
              {tr("Thùng rác · 7 ngày")} (
              {data.trash?.length || 0})
            </summary>
            {data.trash?.map((c) => (
              <div className="toolsRow" key={c.email}>
                {c.email} · {date(c.until * 1000)}
                <button
                  disabled={!!busy}
                  onClick={() => action("restore", c.email)}
                >
                  {tr("Khôi phục")}
                </button>
              </div>
            ))}
          </details>
          <details>
            <summary>
              {tr("Lịch sử tài khoản")} (
              {data.history?.length || 0})
            </summary>
            {data.history?.map((h, i) => (
              <p key={i}>
                {date(h.at * 1000)} · {events[h.event] || h.event} · {h.email}
              </p>
            ))}
          </details>
          <details>
            <summary>
              {tr("Hồ sơ dự án Codex CLI")}
            </summary>
            <p>
              {tr("Mỗi thư mục có cấu hình Codex riêng. Đăng nhập riêng lần đầu. Chỉ mở dự án đáng tin cậy.")}
            </p>
            <div className="toolsRow">
              <input
                aria-label={tr("Thư mục dự án")}
                placeholder={tr("Đường dẫn đầy đủ")}
                value={path}
                onChange={(e) => setPath(e.target.value)}
              />
              <button
                type="button"
                className="browseBtn"
                title={tr("Chọn thư mục dự án")}
                disabled={browsing || !!busy}
                onClick={browseFolder}
              >
                <FolderOpen size={13} /> {tr("Chọn…")}
              </button>
              <button
                disabled={!path.trim() || launching || !!busy}
                onClick={launch}
              >
                {tr("Mở Codex")}
              </button>
              <span role="status">{tr(status)}</span>
            </div>
          </details>
        </>
      )}
    </details>
  );
}
