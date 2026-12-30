import { tr, locale } from "../lib/i18n.js";
import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { FileEdit, History, Plus, RefreshCw, Save, Trash2 } from "lucide-react";
import { MCP_SCOPES } from "../data/catalog.js";

export default function WorkspaceToolsView({ onMessage }) {
  const [tab, setTab] = useState("mcp");
  const [scope, setScope] = useState("agy");
  const [data, setData] = useState(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [pending, setPending] = useState(null);

  // MCP form state
  const [mcpName, setMcpName] = useState("");
  const [transport, setTransport] = useState("http");
  const [mcpUrl, setMcpUrl] = useState("");
  const [mcpCmd, setMcpCmd] = useState("");
  const [mcpArgs, setMcpArgs] = useState("");
  const [mcpEnv, setMcpEnv] = useState("");

  // Skill form / editor state
  const [skillName, setSkillName] = useState("");
  const [skillDesc, setSkillDesc] = useState("");
  const [skillBody, setSkillBody] = useState("");
  const [editingSkill, setEditingSkill] = useState(null);

  // Prompts editor state
  const [promptScope, setPromptScope] = useState("agy");
  const [promptDraft, setPromptDraft] = useState("");
  const loadSeqRef = React.useRef(0);

  async function load(nextTab = tab, nextScope = scope) {
    const seq = ++loadSeqRef.current;
    setBusy(true);
    setError("");
    try {
      const res = await invoke("library", {
        kind: nextTab,
        op: "list",
        name: "",
        content: "",
        revision: "",
        scope: nextTab === "mcp" ? nextScope : "agy",
      });
      if (seq !== loadSeqRef.current) return;
      setData(res);
      if (nextTab === "prompts") {
        const cur =
          res.items?.find((x) => x.scope === promptScope) || res.items?.[0];
        if (cur) {
          setPromptScope(cur.scope);
          setPromptDraft(cur.content || "");
        }
      }
    } catch (e) {
      if (seq === loadSeqRef.current) setError(String(e));
    } finally {
      if (seq === loadSeqRef.current) setBusy(false);
    }
  }

  useEffect(() => {
    setData(null);
    setPending(null);
    setEditingSkill(null);
    load(tab, scope);
  }, [tab, scope]);

  function splitArgs(raw) {
    const out = [];
    const re = /"([^"]*)"|'([^']*)'|(\S+)/g;
    let m;
    while ((m = re.exec(raw)) !== null) {
      out.push(m[1] ?? m[2] ?? m[3]);
    }
    return out;
  }

  function buildMcpPayload() {
    if (transport === "stdio") {
      const env = {};
      mcpEnv
        .split("\n")
        .map((l) => l.trim())
        .filter(Boolean)
        .forEach((line) => {
          const i = line.indexOf("=");
          if (i > 0) env[line.slice(0, i).trim()] = line.slice(i + 1).trim();
        });
      return JSON.stringify({
        transport: "stdio",
        command: mcpCmd.trim(),
        args: splitArgs(mcpArgs),
        env,
      });
    }
    return JSON.stringify({ transport, url: mcpUrl.trim() });
  }

  async function exec(kind, op, name, content, revision, targetScope = scope) {
    setBusy(true);
    setError("");
    try {
      await invoke("library", {
        kind,
        op,
        name,
        content,
        revision,
        scope: targetScope,
      });
      setPending(null);
      if (kind === "mcp" && op === "add") {
        setMcpName("");
        setMcpUrl("");
        setMcpCmd("");
        setMcpArgs("");
        setMcpEnv("");
      }
      if (kind === "skills" && op === "add") {
        setSkillName("");
        setSkillDesc("");
        setSkillBody("");
      }
      if (kind === "skills" && (op === "update" || op === "remove")) {
        setEditingSkill(null);
      }
      await load(kind, targetScope);
      onMessage?.(tr("Đã cập nhật thành công."));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function openSkillEditor(name) {
    setBusy(true);
    setError("");
    try {
      const res = await invoke("library", {
        kind: "skills",
        op: "read",
        name,
        content: "",
        revision: "",
        scope: "agy",
      });
      setEditingSkill({
        name: res.name,
        content: res.content,
        revision: res.revision,
      });
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  const promptItem =
    tab === "prompts"
      ? data?.items?.find((x) => x.scope === promptScope)
      : null;

  return (
    <>
      <div
        className="actions"
        style={{ justifyContent: "space-between", flexWrap: "wrap" }}
      >
        <div className="subtabs">
          <button
            className={tab === "mcp" ? "active" : ""}
            onClick={() => setTab("mcp")}
          >
            MCP Servers
          </button>
          <button
            className={tab === "skills" ? "active" : ""}
            onClick={() => setTab("skills")}
          >
            Skills
          </button>
          <button
            className={tab === "prompts" ? "active" : ""}
            onClick={() => setTab("prompts")}
          >
            System Prompts
          </button>
        </div>
        <button disabled={busy} onClick={() => load(tab, scope)}>
          <RefreshCw className={busy ? "spin" : ""} /> {tr("Đọc lại")}
        </button>
      </div>

      {error && <div className="warn">{tr(error)}</div>}

      {pending && (
        <div
          className="card"
          style={{ marginBottom: 14, borderColor: "var(--warn-border)" }}
        >
          <h3>
            {tr("Xác nhận:")} {pending.label} {pending.name}
          </h3>
          <p style={{ marginTop: 4 }}>
            {tr(
              "Hãy lưu công việc và đóng ứng dụng liên quan trước khi ghi tệp cấu hình. Chỉ bật máy chủ MCP và hướng dẫn bạn tin tưởng.",
            )}
          </p>
          <footer>
            <button disabled={busy} onClick={() => setPending(null)}>
              {tr("Hủy")}
            </button>
            <button
              className="primary"
              disabled={busy}
              onClick={() =>
                exec(
                  pending.kind,
                  pending.op,
                  pending.name,
                  pending.content,
                  pending.revision,
                  pending.scope,
                )
              }
            >
              {tr("Xác nhận ghi")}
            </button>
          </footer>
        </div>
      )}

      {tab === "mcp" && (
        <div className="grid2">
          <div className="card">
            <div
              className="actions"
              style={{
                justifyContent: "space-between",
                flexWrap: "wrap",
                marginBottom: 10,
              }}
            >
              <h3>{tr("Danh sách MCP")}</h3>
              <select
                value={scope}
                style={{ width: 170, minHeight: 32 }}
                onChange={(e) => setScope(e.target.value)}
              >
                {MCP_SCOPES.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.label}
                  </option>
                ))}
              </select>
            </div>
            {data?.path && (
              <code style={{ marginBottom: 10 }}>{data.path}</code>
            )}
            {!data?.items?.length ? (
              <p>{tr("Chưa có máy chủ MCP nào trong ứng dụng này.")}</p>
            ) : (
              <div className="rows">
                {data.items.map((x) => (
                  <div className="row" key={x.name}>
                    <div className="grow">
                      <div className="rowTitle">
                        <b>{x.name}</b>
                        <span className="pill local">
                          {(x.transport || "http").toUpperCase()}
                        </span>
                        <span
                          className={"latency " + (x.disabled ? "mid" : "fast")}
                        >
                          {x.disabled ? tr("Đã tắt") : tr("Đã bật")}
                        </span>
                      </div>
                      <div className="rowSub">{x.summary}</div>
                    </div>
                    <button
                      disabled={busy}
                      onClick={() =>
                        setPending({
                          kind: "mcp",
                          op: "toggle",
                          name: x.name,
                          content: "",
                          revision: data.revision,
                          scope,
                          label: x.disabled ? tr("Bật MCP") : tr("Tắt MCP"),
                        })
                      }
                    >
                      {x.disabled ? tr("Bật") : tr("Tắt")}
                    </button>
                    <button
                      className="ghost"
                      title={tr("Gỡ máy chủ")}
                      disabled={busy}
                      onClick={() =>
                        setPending({
                          kind: "mcp",
                          op: "remove",
                          name: x.name,
                          content: "",
                          revision: data.revision,
                          scope,
                          label: tr("Gỡ MCP"),
                        })
                      }
                    >
                      <Trash2 />
                    </button>
                  </div>
                ))}
              </div>
            )}
            {data?.undo && (
              <div style={{ marginTop: 12 }}>
                <button
                  disabled={busy}
                  onClick={() =>
                    setPending({
                      kind: "mcp",
                      op: "undo",
                      name:
                        MCP_SCOPES.find((s) => s.id === scope)?.label || scope,
                      content: "",
                      revision: data.revision,
                      scope,
                      label: tr("Hoàn tác MCP của"),
                    })
                  }
                >
                  <History /> {tr("Hoàn tác lần ghi trước")}
                </button>
              </div>
            )}
          </div>

          <form
            className="card"
            onSubmit={(e) => {
              e.preventDefault();
              setPending({
                kind: "mcp",
                op: "add",
                name: mcpName.trim(),
                content: buildMcpPayload(),
                revision: data?.revision || "",
                scope,
                label: tr("Thêm MCP"),
              });
            }}
          >
            <h3>{tr("Thêm máy chủ MCP")}</h3>
            <label>
              {tr("Tên định danh")}
              <input
                required
                pattern="[a-zA-Z0-9_\-]+"
                maxLength={64}
                value={mcpName}
                onChange={(e) => setMcpName(e.target.value)}
                placeholder={tr("Chữ không dấu, số, - hoặc _")}
              />
            </label>
            <label>
              {tr("Giao thức kết nối")}
              <select
                value={transport}
                onChange={(e) => setTransport(e.target.value)}
              >
                <option value="http">HTTP / Streamable HTTP</option>
                <option value="sse">SSE</option>
                <option value="stdio">{tr("STDIO (Lệnh chạy cục bộ)")}</option>
              </select>
            </label>
            {transport === "stdio" ? (
              <>
                <label>
                  {tr("Lệnh khởi chạy (command)")}
                  <input
                    required
                    value={mcpCmd}
                    onChange={(e) => setMcpCmd(e.target.value)}
                    placeholder={tr("Ví dụ: npx hoặc python")}
                  />
                </label>
                <label>
                  {tr("Tham số (cách nhau bằng dấu cách)")}
                  <input
                    value={mcpArgs}
                    onChange={(e) => setMcpArgs(e.target.value)}
                    placeholder="-y @modelcontextprotocol/server-filesystem ."
                  />
                </label>
                <label>
                  {tr("Biến môi trường (KEY=VALUE, mỗi dòng 1 biến)")}
                  <textarea
                    rows={3}
                    value={mcpEnv}
                    onChange={(e) => setMcpEnv(e.target.value)}
                    placeholder="GITHUB_TOKEN=..."
                  />
                </label>
              </>
            ) : (
              <label>
                {tr("URL máy chủ MCP")}
                <input
                  required
                  type="url"
                  value={mcpUrl}
                  onChange={(e) => setMcpUrl(e.target.value)}
                  placeholder={tr(
                    "https://example.com/mcp hoặc http://127.0.0.1:8080/mcp",
                  )}
                />
              </label>
            )}
            <footer>
              <button className="primary" disabled={busy || !mcpName.trim()}>
                <Plus /> {tr("Thêm MCP")}
              </button>
            </footer>
          </form>
        </div>
      )}

      {tab === "skills" && (
        <div className="grid2">
          <div className="card">
            <h3 style={{ marginBottom: 10 }}>Skills Antigravity</h3>
            {!data?.items?.length ? (
              <p>{tr("Chưa có skill cá nhân nào trong thư mục này.")}</p>
            ) : (
              <div className="rows">
                {data.items.map((x) => (
                  <div className="row" key={x.name}>
                    <div className="grow">
                      <div className="rowTitle">
                        <b>{x.name}</b>
                        <span
                          className={"latency " + (x.disabled ? "mid" : "fast")}
                        >
                          {x.disabled ? tr("Đã tắt") : tr("Đã bật")}
                        </span>
                      </div>
                      {x.description && (
                        <div className="rowSub">{x.description}</div>
                      )}
                    </div>
                    <button
                      className="ghost"
                      title={tr("Xem / Sửa SKILL.md")}
                      onClick={() => openSkillEditor(x.name)}
                    >
                      <FileEdit />
                    </button>
                    <button
                      disabled={busy}
                      onClick={() =>
                        setPending({
                          kind: "skills",
                          op: "toggle",
                          name: x.name,
                          content: "",
                          revision: data.revision,
                          scope: "agy",
                          label: x.disabled ? tr("Bật skill") : tr("Tắt skill"),
                        })
                      }
                    >
                      {x.disabled ? tr("Bật") : tr("Tắt")}
                    </button>
                    <button
                      className="ghost"
                      title={tr("Xóa skill")}
                      onClick={() =>
                        setPending({
                          kind: "skills",
                          op: "remove",
                          name: x.name,
                          content: "",
                          revision: data.revision,
                          scope: "agy",
                          label: tr("Xóa vĩnh viễn skill"),
                        })
                      }
                    >
                      <Trash2 />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>

          {editingSkill ? (
            <div className="card">
              <div
                className="actions"
                style={{ justifyContent: "space-between" }}
              >
                <h3>
                  {tr("Chỉnh sửa:")} {editingSkill.name}
                </h3>
                <button className="ghost" onClick={() => setEditingSkill(null)}>
                  {tr("Đóng")}
                </button>
              </div>
              <textarea
                className="monoEditor"
                style={{ marginTop: 10 }}
                value={editingSkill.content}
                onChange={(e) =>
                  setEditingSkill({ ...editingSkill, content: e.target.value })
                }
              />
              <footer>
                <button onClick={() => setEditingSkill(null)}>
                  {tr("Hủy")}
                </button>
                <button
                  className="primary"
                  disabled={busy}
                  onClick={() =>
                    exec(
                      "skills",
                      "update",
                      editingSkill.name,
                      editingSkill.content,
                      editingSkill.revision,
                      "agy",
                    )
                  }
                >
                  <Save /> {tr("Lưu SKILL.md")}
                </button>
              </footer>
            </div>
          ) : (
            <form
              className="card"
              onSubmit={(e) => {
                e.preventDefault();
                const content = `---\nname: ${skillName.trim()}\ndescription: ${JSON.stringify(skillDesc.trim())}\n---\n\n${skillBody.trim()}\n`;
                setPending({
                  kind: "skills",
                  op: "add",
                  name: skillName.trim(),
                  content,
                  revision: data?.revision || "",
                  scope: "agy",
                  label: tr("Tạo skill"),
                });
              }}
            >
              <h3>{tr("Tạo skill cá nhân")}</h3>
              <label>
                {tr("Tên thư mục skill")}
                <input
                  required
                  pattern="[a-zA-Z0-9_\-]+"
                  maxLength={64}
                  value={skillName}
                  onChange={(e) => setSkillName(e.target.value)}
                  placeholder={tr("Chữ không dấu, số, - hoặc _")}
                />
              </label>
              <label>
                {tr("Mô tả ngắn (khi nào nên dùng skill?)")}
                <input
                  required
                  value={skillDesc}
                  onChange={(e) => setSkillDesc(e.target.value)}
                  placeholder={tr(
                    "Ví dụ: Hướng dẫn kiểm tra bảo mật API trước khi bàn giao",
                  )}
                />
              </label>
              <label>
                {tr("Nội dung hướng dẫn (Markdown)")}
                <textarea
                  required
                  className="monoEditor"
                  style={{ minHeight: 190 }}
                  value={skillBody}
                  onChange={(e) => setSkillBody(e.target.value)}
                  placeholder={tr("# Quy trình\n1. ...")}
                />
              </label>
              <footer>
                <button
                  className="primary"
                  disabled={
                    busy ||
                    !skillName.trim() ||
                    !skillDesc.trim() ||
                    !skillBody.trim()
                  }
                >
                  <Plus /> {tr("Tạo skill")}
                </button>
              </footer>
            </form>
          )}
        </div>
      )}

      {tab === "prompts" && (
        <div className="card">
          <div
            className="actions"
            style={{ flexWrap: "wrap", marginBottom: 10 }}
          >
            {(data?.items || []).map((item) => (
              <button
                key={item.scope}
                className={
                  "chip" + (promptScope === item.scope ? " active" : "")
                }
                onClick={() => {
                  setPromptScope(item.scope);
                  setPromptDraft(item.content || "");
                }}
              >
                {item.label}
              </button>
            ))}
          </div>
          {promptItem && (
            <>
              <div
                className="actions"
                style={{
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  marginBottom: 8,
                }}
              >
                <code>{promptItem.path}</code>
                <small>
                  {promptItem.exists
                    ? `${promptItem.bytes.toLocaleString(locale())} byte`
                    : tr("Chưa tạo tệp")}
                </small>
              </div>
              <textarea
                className="monoEditor"
                style={{ minHeight: 340 }}
                value={promptDraft}
                onChange={(e) => setPromptDraft(e.target.value)}
                placeholder={tr("# Quy tắc làm việc toàn cục\n...")}
              />
              <footer>
                {promptItem.undo && (
                  <button
                    disabled={busy}
                    onClick={() =>
                      exec(
                        "prompts",
                        "undo",
                        "",
                        "",
                        promptItem.revision,
                        promptItem.scope,
                      )
                    }
                  >
                    <History /> {tr("Hoàn tác")}
                  </button>
                )}
                <button
                  className="primary"
                  disabled={busy}
                  onClick={() =>
                    exec(
                      "prompts",
                      "save",
                      "",
                      promptDraft,
                      promptItem.revision,
                      promptItem.scope,
                    )
                  }
                >
                  <Save /> {tr("Lưu Prompt")}
                </button>
              </footer>
            </>
          )}
        </div>
      )}
    </>
  );
}
