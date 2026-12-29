import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { language, tr } from "../lib/i18n.js";

const commands = {
  agy: "agy --conversation <ID>",
  codex: "codex resume",
  claude_code: "claude --resume",
  gemini_cli: "gemini --resume",
  open: "opencode",
};

export default function SafeSwitch({ app, busy }) {
  const [path, setPath] = useState("");
  const [id, setId] = useState("");
  const [message, setMessage] = useState("");
  const [opening, setOpening] = useState(false);
  const vi = language === "vi";
  const command = commands[app];
  async function resume(event) {
    event.preventDefault();
    if (busy || opening) return;
    setOpening(true);
    setMessage("");
    try {
      await invoke("resume_task", { app, path: path.trim(), id: id.trim() });
      setMessage(vi ? "Đã mở CLI. Kiểm tra tài khoản và cuộc trò chuyện trước khi tiếp tục." :
        "CLI launched. Verify the account and conversation before continuing.");
    } catch (error) {
      setMessage(tr(String(error)));
    } finally {
      setOpening(false);
    }
  }

  return (
    <details className="accountTools" onToggle={e => {
      if (!e.currentTarget.open) { setPath(""); setId(""); setMessage(""); }
    }}>
      <summary>Smart Safe Switch · {vi ? "Tiếp tục công việc" : "Resume a task"}</summary>
      <p>{vi ? "Đợi task hoàn tất hoặc lưu tiến độ, rồi thoát ứng dụng và CLI trước khi chuyển. Mở lại cuộc trò chuyện từ lịch sử nếu tài khoản mới có quyền truy cập." :
        "Finish or save your task and exit the app and CLI before switching. Reopen the conversation from history if the new account has access."}</p>
      {command && <>
        <p>{vi ? "Dùng thư mục dự án gốc đáng tin cậy. Với CLI dạng script, chạy trong terminal" :
          "Use the original trusted project folder. For script installations, run in your terminal"} <code>{command}</code>
          {app === "open" && <> → <code>/sessions</code></>}
        </p>
        <form className="toolsRow" onSubmit={resume}>
          <input required aria-label={vi ? "Thư mục dự án gốc" : "Original project folder"}
            placeholder={vi ? "Thư mục dự án gốc" : "Original project folder"} value={path}
            onChange={e => setPath(e.target.value)} />
          {app === "agy" && <input required maxLength={128} aria-label="Conversation ID"
            placeholder="Conversation ID" value={id} onChange={e => setId(e.target.value)} />}
          <button disabled={!!busy || opening || !path.trim() || (app === "agy" && !id.trim())}>
            {vi ? "Mở CLI" : "Open CLI"}
          </button>
        </form>
        {message && <p role="status">{message}</p>}
      </>}
    </details>
  );
}
