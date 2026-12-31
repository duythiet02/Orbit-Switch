import { AutoResumeButton, CodexResume, useCodexResume } from "./CodexResume.jsx";
import { formatWaitReason } from "../lib/codexResumeLogic.js";
import AutoSwitchToggle from "./AutoSwitchToggle.jsx";
import SafeSwitch from "./SafeSwitch.jsx";
import React, { useEffect, useState } from "react";
import AccountPlan from "./AccountPlan.jsx";
import { tr, locale } from "../lib/i18n.js";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowRightLeft,
  Check,
  Chrome,
  Clock3,
  Link2,
  Plus,
  RefreshCw,
  Save,
  Trash2,
  Zap,
} from "lucide-react";
import { APPS } from "../data/catalog.js";

const fmt = (sec) =>
  new Date(sec * 1000).toLocaleString(locale(), {
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });

function periodLabel(kind, group, minutes) {
  if (kind === "model" || kind === "balance") return group;
  if (kind === "monthly") return tr("Hạn mức tháng");
  if (kind === "spend_limit") return tr("Chi tiêu");
  if (minutes === 300) return tr("Hạn mức 5 giờ");
  if (minutes === 10080) return tr("Hạn mức tuần");
  if (minutes)
    return minutes % 60 === 0 ? minutes / 60 + "h" : minutes + " min";
  return tr(kind === "primary" ? "Kỳ chính" : "Kỳ phụ");
}

function AccountQuota({ app, card, reportError, refreshKey = 0, onPlan }) {
  const [result, setResult] = useState(null);
  const claude = app === "claude" || app === "claude_code";
  const onPlanRef = React.useRef(onPlan);
  onPlanRef.current = onPlan;
  useEffect(() => {
    let stopped = false,
      timer;
    async function refresh() {
      try {
        const data =
          app === "codex"
            ? await invoke("codex_quota", { id: card.id })
            : await invoke("provider_quota", { app, id: card.id });
        if (!stopped) {
          setResult(data);
          if (data?.plan) onPlanRef.current?.(card.id, data.plan);
        }
      } catch (e) {
        if (!stopped) setResult({ error: String(e) });
      }
      if (!stopped) timer = setTimeout(refresh, claude ? 30000 : 120000);
    }
    setResult(null);
    refresh();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [app, card.id, card.captured_at, card.label, claude, refreshKey]);
  return (
    <div className="quotaList">
      <QuotaDisplay result={result} />
      {claude && card.profile && (
        <button
          type="button"
          onClick={() =>
            invoke("open_claude_usage", { app, id: card.id }).catch((e) =>
              reportError(String(e)),
            )
          }
        >
          {tr("Xem hạn mức trên Claude")}
        </button>
      )}
    </div>
  );
}

export function QuotaDisplay({ result, desktop = false }) {
  const { windows = [], credits, observed, notes = [], error, blocked } = result || {};
  const balance = credits?.unlimited ? tr("Không giới hạn") : credits?.balance;
  return (
    <div className="quotaList">
      {(!result || error) && (
        <small role="status">{tr(error || "Đang đọc hạn mức…")}</small>
      )}
      {blocked && (
        <small role="status">
          {tr("Tài khoản đang chạm giới hạn sử dụng hoặc chi tiêu.")}
        </small>
      )}
      {result &&
        !error &&
        !windows.length &&
        balance == null &&
        !notes.length && <small>{tr("Chưa có hạn mức")}</small>}
      {observed && (
        <small>
          {tr(
            desktop
              ? "Claude Desktop · ghi nhận lúc"
              : "Claude Code · ghi nhận lúc",
          )}{" "}
          {fmt(observed)}
        </small>
      )}
      {windows.map(
        (
          { group, kind, minutes, used, reset, resetIso, remaining, unit },
          i,
        ) => {
          const period = periodLabel(kind, group, minutes);
          const left = Number.isFinite(used)
            ? Math.max(0, Math.round((100 - used) * 100) / 100)
            : null;
          const time = reset || Date.parse(resetIso) / 1000;
          const expired =
            Number.isFinite(time) &&
            time <= Date.now() / 1000 &&
            (left == null || left < 100);
          const meta = [
            kind !== "model" &&
            kind !== "balance" &&
            group.toLowerCase() !== "codex"
              ? group
              : "",
            unit,
            Number.isFinite(time) ? tr("Đặt lại") + " " + fmt(time) : "",
          ]
            .filter(Boolean)
            .join(" · ");
          return (
            <div className="quota" key={i}>
              <div className="quotaTop" style={{ flexWrap: "wrap" }}>
                <span style={{ maxWidth: "100%", overflowWrap: "anywhere" }}>
                  {period}
                </span>
                <strong>
                  {expired
                    ? tr("Đã đặt lại · chờ làm mới")
                    : left == null && remaining == null
                      ? tr("Đang cập nhật")
                      : [left == null ? null : left + "%", remaining]
                          .filter((x) => x != null)
                          .join(" · ") +
                        " " +
                        tr("còn lại")}
                </strong>
              </div>
              {meta && (
                <small style={{ overflowWrap: "anywhere" }}>{meta}</small>
              )}
              {!expired && left != null && (
                <progress
                  aria-label={group + " " + period}
                  className={left < 20 ? "low" : ""}
                  max="100"
                  value={left}
                />
              )}
            </div>
          );
        },
      )}
      {balance != null && (
        <small>
          {tr("Tín dụng còn lại")} · {balance}
        </small>
      )}
      {notes.map(({ provider, message }, i) => (
        <small key={i} style={{ overflowWrap: "anywhere" }}>
          {provider} · {tr(message)}
        </small>
      ))}
    </div>
  );
}

function DesktopUsage({ refreshKey }) {
  const [usage, setUsage] = useState(null);
  useEffect(() => {
    let stopped = false,
      timer;
    async function refresh() {
      try {
        const data = await invoke("claude_desktop_usage");
        if (!stopped) setUsage(data);
      } catch (e) {
        if (!stopped) setUsage({ cards: [], note: String(e) });
      }
      if (!stopped) timer = setTimeout(refresh, 30000);
    }
    refresh();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [refreshKey]);
  return (
    <>
      {usage?.cards.length > 0 && (
        <div className="accountgrid">
          {usage.cards.map((card) => (
            <section key={card.organization} className="account">
              <b>
                Claude Desktop · {tr("Tổ chức")} {card.organization}
              </b>
              <QuotaDisplay result={card} desktop />
            </section>
          ))}
        </div>
      )}
      {(!usage || usage.note) && (
        <p role="status" className="googleNote">
          {tr(usage?.note || "Đang đọc hạn mức…")}
        </p>
      )}
    </>
  );
}
function ClaudeSync({ reportError }) {
  const [enabled, setEnabled] = useState(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let stopped = false;
    invoke("claude_meter_setting", { enabled: null })
      .then((val) => {
        if (!stopped) setEnabled(val);
      })
      .catch((e) => {
        if (!stopped) reportError(String(e));
      });
    return () => {
      stopped = true;
    };
  }, [reportError]);
  async function toggle() {
    setBusy(true);
    reportError("");
    try {
      setEnabled(await invoke("claude_meter_setting", { enabled: !enabled }));
    } catch (e) {
      reportError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="infoBanner">
      <small style={{ flex: 1 }}>
        {tr(
          enabled
            ? "Mở lại Claude Code và sử dụng để cập nhật hạn mức. Claude Desktop dùng chung theo email trên thẻ."
            : "Bật để thêm thanh trạng thái Orbit vào settings.json của Claude Code. Không ghi đè thanh có sẵn.",
        )}
      </small>
      <button
        type="button"
        disabled={enabled === null || busy}
        onClick={toggle}
      >
        {tr(enabled ? "Tắt đồng bộ" : "Bật đồng bộ")}
      </button>
    </div>
  );
}
export default function AppAccountsPanel({
  appId,
  onMessage,
  privacy,
  codexResume,
  codexApi,
  onProviderReset,
  onRegisterRefresh,
}) {
  const [data, setData] = useState(null);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [profiles, setProfiles] = useState([]);
  const [edit, setEdit] = useState(null);
  const [confirmRemove, setConfirmRemove] = useState(null);
  const [preparing, setPreparing] = useState(false);
  const [loggingIn, setLoggingIn] = useState(false);
  const [desktopKey, setDesktopKey] = useState(0);
  const [quotaTick, setQuotaTick] = useState(0);
  const runningRef = React.useRef(false);
  const mountedRef = React.useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const info = APPS[appId];

  async function run(title, fn) {
    if (runningRef.current) return;
    runningRef.current = true;
    if (mountedRef.current) {
      setBusy(title);
      setError("");
      setNotice("");
    }
    try {
      await fn();
    } catch (e) {
      if (mountedRef.current) setError(String(e));
    } finally {
      runningRef.current = false;
      if (mountedRef.current) setBusy("");
    }
  }

  async function showResult(res) {
    if (res.notice) {
      if (!res.provider_reset || !onMessage) setNotice(res.notice);
      onMessage?.(res.notice);
    }
    if (res.provider_reset) await onProviderReset?.();
  }

  async function call(op = "read", id = "", label = "", profile = "") {
    const res = await invoke("app_accounts", {
      app: appId,
      op,
      id,
      label,
      profile,
    });
    if (!mountedRef.current) return res;
    setData(res);
    if (op === "read" || op === "switch" || op === "capture") {
      setDesktopKey((n) => n + 1);
      setQuotaTick((n) => n + 1);
    }
    await showResult(res);
    return res;
  }

  useEffect(() => {
    setEdit(null);
    setConfirmRemove(null);
    run(tr("Đang đọc tài khoản…"), () => call("read"));
  }, [appId]);

  async function openLinkForm(existing = null, switchId = null) {
    await run(tr("Đọc hồ sơ Chrome…"), async () => {
      const list = await invoke("chrome_profiles");
      if (!list.length) throw tr("Hãy tạo hồ sơ trong Chrome trước.");
      setProfiles(list);
      const match =
        list.find((p) => p.id === existing?.profile) ||
        list.find(
          (p) =>
            existing?.label &&
            p.email?.toLowerCase() === existing.label.toLowerCase(),
        ) ||
        list[0];
      setEdit({
        id: existing?.id || "",
        switchId,
        profile: match.id,
        label: existing?.label || match.email || match.name || "",
      });
    });
  }

  function saveCard(e) {
    e.preventDefault();
    run(tr("Đang lưu thẻ…"), async () => {
      await call("save_card", edit.id, edit.label.trim(), edit.profile);
      setEdit(null);
    });
  }

  function loginWithChrome(targetProfile, targetLabel, switchId = null) {
    setEdit(null);
    const title =
      appId === "codex" && data?.cli_found === false
        ? tr("Đang cài Codex CLI và đăng nhập qua Chrome…")
        : `${tr("Đang đăng nhập qua")} ${targetProfile}…`;
    run(title, async () => {
      setLoggingIn(true);
      try {
        const res = await invoke("app_account_login", {
          app: appId,
          profile: targetProfile,
          label: targetLabel || "",
          switchId: appId === "codex" ? switchId : null,
        });
        if (!mountedRef.current) return;
        setData(res);
        if (appId === "codex") setQuotaTick((n) => n + 1);
        await showResult(res);
      } finally {
        setLoggingIn(false);
      }
    });
  }

  function captureCurrent() {
    run(tr("Đang lưu phiên…"), async () => {
      await call("capture", data?.active_id || "", data?.active_label || "", "");
    });
  }

  function quickSwitch(card) {
    run(`${tr("Đang chuyển sang")} ${card.label}…`, () =>
      call("switch", card.id, card.label, card.profile || ""),
    );
  }

  function handleSwitchClick(card) {
    if (card.has_snapshot) {
      quickSwitch(card);
    } else if (card.profile) {
      loginWithChrome(card.profile, card.label, card.id);
    } else {
      openLinkForm(card, card.id);
    }
  }

  function handleRelogin(card) {
    if (card.profile) {
      if (data?.supports_snapshot) {
        loginWithChrome(card.profile, card.label);
      } else {
        invoke("open_app_chrome", {
          app: appId,
          profile: card.profile,
        }).catch((e) => setError(String(e)));
      }
    } else {
      openLinkForm(card);
    }
  }

  const [routerState, setRouterState] = useState(null);
  const [routerBusy, setRouterBusy] = useState(false);

  const handlePlan = React.useCallback((cardId, plan) => {
    if (!plan) return;
    const lower = String(plan).toLowerCase();
    setData((prev) => {
      if (!prev?.list) return prev;
      const idx = prev.list.findIndex((c) => c.id === cardId);
      if (idx === -1) return prev;
      const cur = prev.list[idx];
      if (cur.detected_plan === plan && cur.plan === lower) return prev;
      const nextList = [...prev.list];
      nextList[idx] = { ...cur, detected_plan: plan, plan: lower };
      return { ...prev, list: nextList };
    });
  }, []);

  const fallbackResume = useCodexResume(appId === "codex" && !codexResume, () =>
    call("read"),
  );
  const resume = codexResume || fallbackResume;
  const list = data?.list || [];
  const savedSnapCount = list.filter((c) => c.has_snapshot).length;
  const codexPhase = resume.state?.phase || "";
  const codexErrorPhase =
    codexPhase &&
    ![
      "watching",
      "checking",
      "countdown",
      "restarting",
      "submitting",
      "started",
      "completed",
      "resumeCanceled",
    ].includes(codexPhase);
  const codexAutoOn = Boolean(resume.state?.continuous && resume.working);
  const codexWaitReason = resume.state?.wait_reason || "";
  const codexWaiting =
    codexAutoOn &&
    codexPhase === "watching" &&
    (!!resume.state?.next_retry_at || !!codexWaitReason);
  const codexBadge = resume.switching
    ? tr("Đang chuyển")
    : codexPhase === "countdown"
      ? tr("Đếm ngược")
      : codexWaiting
        ? codexWaitReason === "quota_read_error" ||
          codexWaitReason === "config_error" ||
          codexWaitReason === "backup_auth_error" ||
          codexWaitReason === "mixed_quota_and_errors" ||
          codexWaitReason === "live_account" ||
          codexWaitReason === "desktop_unverified"
          ? tr("Cần kiểm tra")
          : codexWaitReason === "no_backups"
            ? tr("Thiếu dự phòng")
            : codexWaitReason === "api_mode"
              ? tr("Tạm dừng")
              : ["client_busy", "lock_busy", "history_busy"].includes(codexWaitReason)
                ? tr("Đang xử lý khác · đợi thử lại")
                : tr("Đang chờ quota")
        : codexAutoOn
          ? tr("Đang theo dõi")
          : codexErrorPhase || resume.error
            ? tr("Gặp lỗi")
            : tr("Đang tắt");

  useEffect(() => {
    if (appId !== "codex" || !onRegisterRefresh) return;
    onRegisterRefresh(() => call("read"));
    return () => onRegisterRefresh(null);
  }, [appId, onRegisterRefresh]);

  useEffect(() => {
    if (appId !== "gemini_cli") return;
    let canceled = false;
    invoke("router_status")
      .then((rs) => {
        if (!canceled) setRouterState(rs);
      })
      .catch(() => {});
    return () => {
      canceled = true;
    };
  }, [appId]);

  async function toggleCodexAuto(enabled) {
    if (enabled) {
      const ok = await resume.armAuto(true);
      if (ok) localStorage.setItem("orbit.codex.autoSwitch", "yes");
    } else {
      const ok = await resume.cancel();
      if (ok) localStorage.setItem("orbit.codex.autoSwitch", "no");
    }
  }

  async function toggleGeminiPool(enabled) {
    if (!routerState?.config) return;
    setRouterBusy(true);
    setError("");
    try {
      const nextCfg = {
        ...routerState.config,
        oauth_pools: {
          ...(routerState.config.oauth_pools || {}),
          gemini_enabled: enabled,
        },
      };
      const updated = await invoke("router_config", { config: nextCfg });
      setRouterState(updated);
      setNotice(
        enabled
          ? updated?.running
            ? tr("Đã bật Gemini CLI OAuth Pool trên Local Router.")
            : tr("Đã bật Gemini CLI OAuth Pool. Hãy bật Local Router để chuyển 0s.")
          : tr("Đã tắt Gemini CLI OAuth Pool."),
      );
    } catch (e) {
      setError(String(e));
    } finally {
      setRouterBusy(false);
    }
  }

  return (
    <section
      className="googleAccounts"
      style={{ marginTop: 14 }}
      aria-labelledby={`app-accounts-${appId}`}
    >
      <div className="googleTop">
        <div className="googleTitle">
          <div className="googleName">
            <h2 id={`app-accounts-${appId}`}>
              {tr("Tài khoản")} {info.name}
            </h2>
            <span
              className={"googleNow" + (data?.has_live && !codexApi ? "" : " off")}
              title={privacy || codexApi ? "" : data?.active_label || tr("Chưa có phiên đăng nhập")}
            >
              {codexApi ? tr("Đang dùng API") : data?.has_live ? (
                <>
                  <span className="dot" />
                  <Check /> {privacy ? "••••••" : data.active_label}
                </>
              ) : (
                tr("Chưa có phiên")
              )}
            </span>
          </div>
          <small>
            {list.length === 1
              ? tr("1 tài khoản")
              : list.length + " " + tr("tài khoản")}
            {data && !data.cli_found && data.supports_snapshot
              ? " " +
                tr(
                  appId === "codex"
                    ? "· Tự cài CLI khi đăng nhập (393 MiB)"
                    : "· Chưa cài CLI",
                )
              : ""}
          </small>
        </div>
        <div className="actions accountbar">
          <button
            className="primary"
            disabled={!!busy || !!edit || !!confirmRemove}
            onClick={() => openLinkForm(null)}
          >
            <Chrome /> {tr("Thêm từ Chrome")}
          </button>
          {data?.supports_snapshot && data?.has_live && (
            <button
              disabled={!!busy || !!edit || !!confirmRemove}
              onClick={captureCurrent}
              title={tr("Lưu phiên hiện tại")}
            >
              <Save /> {tr("Lưu phiên")}
            </button>
          )}
          <button
            disabled={!!busy || !!edit || !!confirmRemove}
            onClick={() => run(tr("Đang cập nhật…"), () => call("read"))}
          >
            <RefreshCw
              className={busy === tr("Đang cập nhật…") ? "spin" : ""}
            />{" "}
            {tr("Cập nhật")}
          </button>
        </div>
      </div>

      {appId === "codex" && !privacy && (
        <AutoSwitchToggle
          checked={codexAutoOn}
          disabled={!!busy || !!edit || !!confirmRemove || resume.pending || resume.switching}
          title={tr("Tự động chuyển tài khoản & tiếp tục agent")}
          switchLabel={tr("Tự động chuyển tài khoản & tiếp tục agent")}
          badge={codexBadge}
          subtitle={
            resume.switching
              ? tr("Đang kiểm tra và chuyển tài khoản Codex…")
              : codexPhase === "countdown"
                ? tr("Đang đếm ngược trước khi chuyển tài khoản Codex — xem thanh thông báo phía trên.")
                : codexWaiting
                  ? formatWaitReason(resume.state, "", tr) ||
                    tr("Tất cả tài khoản dự phòng đang hết quota — đang chờ tới mốc đặt lại.")
                  : codexAutoOn
                    ? savedSnapCount < 2
                      ? tr("Cần lưu phiên ít nhất 2 tài khoản để tự chuyển.")
                      : resume.state?.switches > 0
                        ? `${tr("Đang theo dõi liên tục")} · ${tr("Số lượt tiếp tục thành công")} ${resume.state.switches}${
                            resume.state.last_switched_to
                              ? ` · ${resume.state.last_switched_to}`
                              : ""
                          }`
                        : tr("Đang theo dõi liên tục · Ưu tiên tài khoản còn quota có giờ đặt lại gần nhất")
                    : codexErrorPhase || resume.error
                      ? tr("Chế độ theo dõi đã dừng do lỗi — kiểm tra chi tiết bên dưới rồi bật lại.")
                      : tr("Gạt bật để tự theo dõi hết quota, đổi sang tài khoản dự phòng và gửi lệnh tiếp tục cho agent.")
          }
          onChange={toggleCodexAuto}
        />
      )}
      {appId === "gemini_cli" && !privacy && routerState?.config && (
        <AutoSwitchToggle
          checked={Boolean(routerState.config.oauth_pools?.gemini_enabled)}
          disabled={routerBusy || !!busy}
          title={tr("Tự động chuyển tài khoản (Local Router Pool)")}
          switchLabel={tr("Tự động chuyển tài khoản (Local Router Pool)")}
          badge={
            routerState.config.oauth_pools?.gemini_enabled
              ? tr("Đang bật")
              : tr("Đang tắt")
          }
          subtitle={
            routerState.config.oauth_pools?.gemini_enabled
              ? routerState.running
                ? tr("Local Router đang chạy · Xoay tua OAuth 0s khi hết quota")
                : tr("Đã bật Pool · Hãy bật Local Router để chuyển 0s")
              : tr("Gạt bật để xoay tua tài khoản OAuth Gemini CLI không gián đoạn qua Local Router.")
          }
          onChange={toggleGeminiPool}
        />
      )}
      {appId === "codex" && <CodexResume control={resume} privacy={privacy} list={list} />}
      <SafeSwitch app={appId} busy={busy} />
      {appId === "claude" && (
        <>
          <DesktopUsage refreshKey={desktopKey} />
          <details>
            <summary>{tr("Đồng bộ Claude Code (tùy chọn)")}</summary>
            <ClaudeSync reportError={setError} />
          </details>
        </>
      )}
      {appId === "claude_code" && <ClaudeSync reportError={setError} />}
      {appId === "codex" && data?.cli_found === false && (
        <div className="toolsRow">
          <button
            disabled={!!busy || preparing}
            onClick={() =>
              run(tr("Đang chuẩn bị Codex CLI…"), async () => {
                setPreparing(true);
                try {
                  await invoke("prepare_codex");
                  if (mountedRef.current)
                    setData((old) => ({ ...old, cli_found: true }));
                } finally {
                  if (mountedRef.current) setPreparing(false);
                }
              })
            }
          >
            {tr(
              preparing
                ? "Đang chuẩn bị Codex CLI…"
                : "Chuẩn bị trước Codex CLI (393 MiB)",
            )}
          </button>
        </div>
      )}
      {busy && (
        <div role="status" className="googleStatus toolsRow">
          <span>{busy}</span>
          {loggingIn && (
            <button
              type="button"
              onClick={() => invoke("cancel_login").catch(() => {})}
            >
              {tr("Hủy đăng nhập")}
            </button>
          )}
        </div>
      )}
      {error && <div className="warn">{tr(error)}</div>}
      {notice && <p className="googleNote">{tr(notice)}</p>}
      {!!data?.trash?.length && !edit && !confirmRemove && !privacy && (
        <details className="accountTools">
          <summary>{tr("Thùng rác · 7 ngày")} ({data.trash.length})</summary>
          {data.trash.map(item=><div className="toolsRow" key={item.id}>
            <b>{item.label}</b> · {fmt(item.until)}
            <button disabled={!!busy} onClick={()=>run(tr("Đang cập nhật…"),()=>call("restore",item.id))}>
              {tr("Khôi phục thẻ")}
            </button>
          </div>)}
        </details>
      )}

      {edit ? (
        <form className="googleForm" onSubmit={saveCard}>
          <h3>
            {tr("Chọn hồ sơ Chrome ·")} {info.name}
          </h3>
          <label>
            {tr("Hồ sơ")}
            <select
              value={edit.profile}
              onChange={(e) => {
                const p = profiles.find((x) => x.id === e.target.value);
                setEdit({
                  ...edit,
                  profile: p.id,
                  label: edit.id ? edit.label : p.email || p.name || p.id,
                });
              }}
            >
              {profiles.map((p) => (
                <option key={p.id} value={p.id}>
                  {[p.name, p.email, p.id].filter(Boolean).join(" · ")}
                </option>
              ))}
            </select>
          </label>
          <label>
            {tr("Email hoặc tên tài khoản")}
            <input
              required
              value={edit.label}
              onChange={(e) => setEdit({ ...edit, label: e.target.value })}
              placeholder={tr("Ví dụ: congviec@example.com")}
            />
          </label>
          <footer>
            <button type="button" onClick={() => setEdit(null)}>
              {tr("Hủy")}
            </button>
            <button className="primary" disabled={!!busy}>
              <Plus /> {tr("Lưu thẻ")}
            </button>
            <button
              type="button"
              disabled={!!busy}
              onClick={() => loginWithChrome(edit.profile, edit.label.trim(), edit.switchId)}
            >
              <Chrome /> {appId === "codex" && edit.switchId ? tr("Đăng nhập và chuyển") : tr("Đăng nhập ngay")}
            </button>
            {appId !== "claude" && (
              <button type="button" disabled={!!busy} onClick={()=>run(tr("Đang mở Chrome…"),async()=>{
                await invoke("open_app_chrome",{app:appId,profile:edit.profile});
                setNotice(tr("Đã mở đăng nhập web. Phiên CLI vẫn giữ nguyên."));
              })}>{tr("Chỉ mở web")}</button>
            )}
          </footer>
        </form>
      ) : confirmRemove ? (
        <section className="googleForm">
          <h3>
            {tr("Gỡ thẻ")} {privacy ? "••••••" : confirmRemove.label}?
          </h3>
          <p>{tr("Có thể khôi phục trong 7 ngày.")}</p>
          <footer>
            <button disabled={!!busy} onClick={() => setConfirmRemove(null)}>
              {tr("Hủy")}
            </button>
            <button
              className="primary"
              disabled={!!busy}
              onClick={() =>
                run(tr("Đang gỡ…"), async () => {
                  await call("remove", confirmRemove.id);
                  setConfirmRemove(null);
                })
              }
            >
              {tr("Gỡ thẻ")}
            </button>
          </footer>
        </section>
      ) : (
        <>
          {list.length > 0 ? (
            <div className="accountgrid">
              {list.map((card) => {
                const isLive = data?.has_live && data?.active_id === card.id;
                const isActive = isLive && !codexApi;
                return (
                  <section
                    key={card.id}
                    className={"account" + (isActive ? " current" : "")}
                  >
                    <div className="identity">
                      <span>{privacy ? "•" : (card.label || "?")[0].toUpperCase()}</span>
                      <div className="grow">
                        <b title={privacy ? "" : card.label}>{privacy ? "••••••" : card.label}</b>
                        {!privacy && <small>
                          {card.profile
                            ? `Chrome · ${card.profile}`
                            : tr("Chưa liên kết Chrome")}
                        </small>}
                      </div>
                      {isLive ? (
                        <span className="badge">
                          {isActive && <Check />}
                          {isActive ? tr("Đang dùng") : tr("Phiên đã lưu")}
                        </span>
                      ) : (
                        <button
                          className="ghost"
                          title={tr("Gỡ thẻ")}
                          disabled={!!busy}
                          onClick={() => setConfirmRemove(card)}
                        >
                          <Trash2 />
                        </button>
                      )}
                    </div>
                    <AccountPlan
                      privacy={privacy}
                      app={appId}
                      card={card}
                      busy={busy}
                      onChange={(plan) =>
                        run(tr("Đang lưu gói…"), () =>
                          call("set_plan", card.id, plan),
                        )
                      }
                    />
                    <div className="accountBody">
                      {(appId === "claude" || card.has_snapshot) && (
                        <AccountQuota
                          app={appId}
                          card={card}
                          reportError={setError}
                          refreshKey={quotaTick}
                          onPlan={handlePlan}
                        />
                      )}
                      {card.has_snapshot ? (
                        <small className="stamp">
                          <Clock3 size={11} /> {tr("Đã lưu phiên ·")}{" "}
                          {fmt(card.captured_at)}
                        </small>
                      ) : (
                        <p className="quotaEmpty">
                          {data?.supports_snapshot
                            ? tr("Chưa lưu phiên")
                            : tr("Đã liên kết Chrome")}
                        </p>
                      )}
                    </div>
                    <div className="actions">
                      <button
                        title={tr("Đổi hồ sơ Chrome")}
                        disabled={!!busy}
                        onClick={() => openLinkForm(card)}
                      >
                        <Link2 />
                      </button>
                      <button
                        disabled={!!busy}
                        onClick={() => handleRelogin(card)}
                      >
                        <Chrome /> {tr("Đăng nhập lại")}
                      </button>
                      {appId === "codex" && !codexApi && !isLive && card.has_snapshot && !privacy && (
                        <AutoResumeButton card={card} control={resume} busy={busy} />
                      )}
                      {isActive
                        ? data?.supports_snapshot && (
                            <button disabled={!!busy} onClick={captureCurrent}>
                              <Save /> {tr("Lưu phiên")}
                            </button>
                          )
                        : data?.supports_snapshot && (
                            <button
                              className="primary"
                              disabled={!!busy}
                              onClick={() => handleSwitchClick(card)}
                            >
                              {card.has_snapshot ? <Zap /> : <ArrowRightLeft />}
                              {tr("Chuyển")}
                            </button>
                          )}
                    </div>
                  </section>
                );
              })}
            </div>
          ) : (
            <p className="googleEmpty">
              {tr(
                appId === "claude"
                  ? "Chưa liên kết Chrome"
                  : "Chưa có tài khoản.",
              )}
            </p>
          )}
        </>
      )}
    </section>
  );
}
