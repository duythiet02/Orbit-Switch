import React, { useEffect, useRef, useState } from "react";
import { Eye, EyeOff, RefreshCw, ArrowUpRight } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { APP_ORDER, APPS } from "../data/catalog.js";
import { tr, locale } from "../lib/i18n.js";
import { QuotaDisplay } from "../components/AppAccountsPanel.jsx";
import { Meter } from "../components/AccountsPanel.jsx";
import AccountPlan from "../components/AccountPlan.jsx";

const stamp = (ms) =>
  new Date(ms).toLocaleString(locale(), {
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
const keyOf = (app, card) => JSON.stringify([app, card.id, card.captured_at]);
const canRead = (app, card) => app === "claude" || card.has_snapshot;

export default function QuotaDashboard({
  google,
  agyAutoEnabled = false,
  codexResume = null,
  dark = false,
  privacy,
  togglePrivacy,
  refreshGoogle,
  open,
}) {
  const [state, set] = useState(null);
  const [results, save] = useState({});
  const [generation, restart] = useState(0);
  const [loading, wait] = useState(true);
  const [error, fail] = useState("");
  const [filter, search] = useState("");
  const refresh = useRef(refreshGoogle);
  refresh.current = refreshGoogle;
  useEffect(() => {
    let stopped = false,
      timer;
    async function poll() {
      wait(true);
      fail("");
      try {
        refresh.current();
        const data = await invoke("account_overview");
        if (stopped) return;
        set(data);
        const queue = [{ app: "desktop", key: "desktop" }];
        for (const [app, details] of Object.entries(data)) {
          for (const card of details.list) {
            if (canRead(app, card))
              queue.push({ app, key: keyOf(app, card), id: card.id });
          }
        }
        const valid = new Set(queue.map((job) => job.key));
        save((old) =>
          Object.fromEntries(Object.entries(old).filter(([k]) => valid.has(k))),
        );
        async function worker() {
          while (!stopped && queue.length) {
            const { app, id, key } = queue.shift();
            try {
              const result = await (app === "desktop"
                ? invoke("claude_desktop_usage")
                : app === "codex"
                  ? invoke("codex_quota", { id })
                  : invoke("provider_quota", { app, id }));
              if (!stopped)
                save((old) => ({ ...old, [key]: { result, at: Date.now() } }));
            } catch (e) {
              if (!stopped)
                save((old) => ({
                  ...old,
                  [key]: { ...old[key], error: String(e) },
                }));
            }
          }
        }
        await Promise.all([worker(), worker(), worker()]);
      } catch (e) {
        if (!stopped) fail(String(e));
      } finally {
        if (!stopped) {
          wait(false);
          timer = setTimeout(poll, 120000);
        }
      }
    }
    poll();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [generation]);
  const query = privacy ? "" : filter.toLowerCase().trim();
  return (
    <section className="quotaDashboard">
      <div className="toolsRow">
        {!privacy && (
          <input
            type="search"
            value={filter}
            onChange={(e) => search(e.target.value)}
            placeholder={tr("Tìm tài khoản hoặc nền tảng")}
            aria-label={tr("Tìm tài khoản hoặc nền tảng")}
          />
        )}
        <button
          onClick={() => {
            search("");
            togglePrivacy();
          }}
        >
          {privacy ? <Eye /> : <EyeOff />}
          {tr(privacy ? "Hiện danh tính" : "Ẩn danh tính")}
        </button>
        <button
          disabled={loading}
          onClick={() => {
            wait(true);
            restart((n) => n + 1);
          }}
        >
          <RefreshCw className={loading ? "spin" : ""} />
          {tr("Cập nhật")}
        </button>
      </div>
      {error && <p role="alert">{tr(error)}</p>}
      <div className="overviewGrid">
        {APP_ORDER.map((app) => {
          const info = APPS[app],
            agy = app === "agy";
          const data = agy ? google : state?.[app];
          const all = data?.list || [];
          const match = info.name.toLowerCase().includes(query);
          const cards = all.filter(
            (c) =>
              match ||
              [c.email, c.label, c.plan, c.manual_plan, c.group].some((s) =>
                s?.toLowerCase().includes(query),
              ),
          );
          if (!match && !cards.length) return null;
          const desktop = results.desktop;
          return (
            <section key={app} className="card overviewApp">
              <button className="overviewHeader" onClick={() => open(app)}>
                <img
                  src={
                    dark && app === "open"
                      ? "/brands/opencode-dark.svg"
                      : info.icon
                  }
                  alt=""
                  width={20}
                  height={20}
                />
                {info.name} · {cards.length}
                {app === "agy" && agyAutoEnabled && (
                  <span className="autoSwitchBadge on">{tr("Tự chuyển")}</span>
                )}
                {app === "codex" &&
                  codexResume?.state?.continuous &&
                  codexResume.working && (
                    <span className="autoSwitchBadge on">
                      {codexResume.switching
                        ? tr("Đang chuyển")
                        : codexResume.state.phase === "countdown"
                          ? tr("Đếm ngược")
                          : codexResume.state.wait_reason === "quota_exhausted"
                            ? tr("Đang chờ quota")
                            : ["client_busy", "history_busy", "lock_busy"].includes(codexResume.state.wait_reason)
                              ? tr("Đang xử lý khác · đợi thử lại")
                              : codexResume.state.wait_reason
                                ? tr("Cần kiểm tra")
                                : tr("Đang theo dõi")}
                    </span>
                  )}
                {app === "codex" && codexResume?.error && (
                  <span className="autoSwitchBadge warn">{tr("Gặp lỗi")}</span>
                )}
                <ArrowUpRight size={14} />
              </button>
              {!data && !error && <small>{tr("Đang đọc hạn mức…")}</small>}
              {data?.notice && !privacy && <small>{tr(data.notice)}</small>}
              {data && !all.length && <small>{tr("Chưa có thẻ đã lưu")}</small>}
              {data?.has_live && !all.some((c) => c.id === data.active_id) && (
                <p>
                  {privacy ? "••••" : data.active_label} ·{" "}
                  {tr("Chưa lưu phiên")}
                </p>
              )}
              {app === "claude" && match && (
                <>
                  {desktop?.result?.cards?.map((item, i) => (
                    <div className="overviewEntry" key={item.organization}>
                      <b>
                        {tr("Tổ chức")} {privacy ? i + 1 : item.organization}
                      </b>
                      <QuotaDisplay result={item} desktop />
                    </div>
                  ))}
                  {(desktop?.error || desktop?.result?.note) && (
                    <small>{tr(desktop.error || desktop.result.note)}</small>
                  )}
                </>
              )}
              {cards.map((c, i) => {
                const current = agy
                  ? c.email === data.active
                  : c.id === data.active_id;
                const entry = results[keyOf(app, c)];
                const at = agy ? c.at * 1000 : entry?.at;
                return (
                  <div
                    className="overviewEntry"
                    key={`${c.id || c.email}-${i}`}
                  >
                    <div className="toolsRow">
                      <b>{privacy ? "#" + (i + 1) : c.email || c.label}</b>
                      <AccountPlan
                        app={app}
                        card={
                          entry?.result?.plan
                            ? {
                                ...c,
                                detected_plan: entry.result.plan,
                                plan: String(entry.result.plan).toLowerCase(),
                              }
                            : c
                        }
                        compact
                      />
                      {current && (
                        <span className="badge">{tr("Đang dùng")}</span>
                      )}
                    </div>
                    {agy ? (
                      c.rows?.length ? (
                        c.rows.map((r, j) => <Meter row={r} key={j} />)
                      ) : (
                        <small>{tr("Chưa có hạn mức")}</small>
                      )
                    ) : !canRead(app, c) ? (
                      <small>{tr("Chưa lưu phiên")}</small>
                    ) : (
                      <QuotaDisplay
                        result={
                          entry?.result ||
                          (entry?.error ? { error: entry.error } : null)
                        }
                      />
                    )}
                    {entry?.error && entry.result && (
                      <small>{tr(entry.error)}</small>
                    )}
                    {!!at && (
                      <small>
                        {tr(
                          agy || entry?.error || loading
                            ? "Bản ghi"
                            : "Đã kiểm tra",
                        )}{" "}
                        · {stamp(at)}
                      </small>
                    )}
                  </div>
                );
              })}
            </section>
          );
        })}
      </div>
    </section>
  );
}
