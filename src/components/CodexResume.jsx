import React, { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { PlayCircle, RotateCw } from "lucide-react";
import { tr } from "../lib/i18n.js";
import {
  active,
  busySwitch,
  createCodexResumePoller,
  executeResumeAction,
  formatResumePhase as formatPhaseCore,
  formatRollbackNotice,
  formatWaitReason,
  messages,
  resolveTargetLabel,
} from "../lib/codexResumeLogic.js";

export { resolveTargetLabel };

export function formatResumePhase(state, translate = tr) {
  return formatPhaseCore(state, translate);
}

const describe = (code) => tr(messages[code] ?? String(code));

export function useCodexResume(enabled, refresh, onSwitched) {
  const [state, set] = useState(null);
  const [draft, edit] = useState(null);
  const [actionError, fail] = useState("");
  const [statusError, setStatusError] = useState("");
  const error = actionError || statusError;
  const [pending, wait] = useState(false);
  const banner = useRef(null);
  const refreshRef = useRef(refresh);
  const onSwitchedRef = useRef(onSwitched);
  const mountedRef = useRef(true);
  const pollerRef = useRef(null);
  const [pollKey, setPollKey] = useState(0);
  refreshRef.current = refresh;
  onSwitchedRef.current = onSwitched;
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const phase = state?.phase;
  useEffect(() => {
    if (!enabled) return;
    const poller = createCodexResumePoller({
      fetchStatus: () => invoke("codex_resume_status"),
      onState: (next) => {
        if (mountedRef.current) {
          setStatusError("");
          set(next);
        }
      },
      onRefresh: () => refreshRef.current?.(),
      onSwitched: (next) => {
        if (mountedRef.current) onSwitchedRef.current?.(next);
      },
      onError: (msg) => {
        if (mountedRef.current) setStatusError(msg);
      },
      onCountdownNotify: (next) => {
        const left = next.countdown_until
          ? Math.max(0, next.countdown_until - Math.floor(Date.now() / 1000))
          : null;
        if (
          document.hidden ||
          !document.hasFocus() ||
          localStorage.orbitAlerts === "yes"
        ) {
          invoke("quota_status", { event: "countdown", left }).catch(() => {});
        }
      },
    });
    pollerRef.current = poller;
    const onFocus = () => poller.trigger();
    poller.trigger();
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onFocus);
    return () => {
      poller.stop();
      if (pollerRef.current === poller) pollerRef.current = null;
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onFocus);
    };
  }, [enabled, pollKey]);
  const run = async (fn) => {
    if (!mountedRef.current) return false;
    wait(true);
    fail("");
    try {
      await fn();
      return true;
    } catch (e) {
      if (mountedRef.current) fail(String(e));
      return false;
    } finally {
      if (mountedRef.current) wait(false);
    }
  };
  const prepare = (card) =>
    run(async () => {
      edit({ card, choices: [], selected: "" });
      const choices = await invoke("codex_resume_choices");
      if (mountedRef.current)
        edit({
          card,
          choices,
          selected: choices.length === 1 ? choices[0].id : "",
        });
    });
  const arm = async () => {
    if (!mountedRef.current || !draft) return false;
    wait(true);
    fail("");
    try {
      const selected = draft.choices.find((x) => x.id === draft.selected);
      return await executeResumeAction({
        action: () =>
          invoke("codex_resume_arm", {
            id: draft.card.id,
            thread: draft.selected,
            waitSecs: selected?.failed ? 0 : 12,
            continuous: false,
          }),
        fetchStatus: () => invoke("codex_resume_status"),
        onMutated: () => edit(null),
        onStatusError: setStatusError,
        onStatus: (next) => {
          setStatusError("");
          pollerRef.current?.invalidate(next);
          set(next);
        },
        onError: (msg) => fail(msg),
        onRestartPoller: () => setPollKey((k) => k + 1),
        isMounted: () => mountedRef.current,
      });
    } finally {
      if (mountedRef.current) wait(false);
    }
  };
  const armAuto = async (continuous = true) => {
    if (!mountedRef.current) return false;
    wait(true);
    fail("");
    try {
      return await executeResumeAction({
        action: () =>
          invoke("codex_resume_arm", {
            id: "auto",
            thread: "auto",
            waitSecs: continuous ? 12 : 10,
            continuous,
          }),
        fetchStatus: () => invoke("codex_resume_status"),
        onMutated: () => edit(null),
        onStatusError: setStatusError,
        onStatus: (next) => {
          setStatusError("");
          pollerRef.current?.invalidate(next);
          set(next);
        },
        onError: (msg) => fail(msg),
        onRestartPoller: () => setPollKey((k) => k + 1),
        isMounted: () => mountedRef.current,
      });
    } finally {
      if (mountedRef.current) wait(false);
    }
  };
  const defer = async (mode) => {
    if (!mountedRef.current || !state?.countdown_id) return false;
    wait(true);
    fail("");
    try {
      return await executeResumeAction({
        action: () =>
          invoke("codex_resume_defer", {
            countdownId: state.countdown_id,
            mode,
          }),
        fetchStatus: () => invoke("codex_resume_status"),
        onStatusError: setStatusError,
        onStatus: (next) => {
          setStatusError("");
          pollerRef.current?.invalidate(next);
          set(next);
        },
        onError: (msg) => fail(msg),
        onRestartPoller: () => setPollKey((k) => k + 1),
        isMounted: () => mountedRef.current,
      });
    } finally {
      if (mountedRef.current) wait(false);
    }
  };
  const cancel = async () => {
    if (!mountedRef.current) return false;
    if (draft) {
      edit(null);
      return true;
    }
    wait(true);
    fail("");
    try {
      return await executeResumeAction({
        action: async () => {
          await invoke("codex_resume_cancel");
          localStorage.setItem("orbit.codex.autoSwitch", "no");
        },
        onMutated: () => {
          pollerRef.current?.invalidate(null);
          set(null);
          edit(null);
        },
        onError: (msg) => fail(msg),
        onRestartPoller: () => setPollKey((k) => k + 1),
        isMounted: () => mountedRef.current,
      });
    } finally {
      if (mountedRef.current) wait(false);
    }
  };
  const clearError = () => {
    setStatusError("");
    fail("");
  };
  useEffect(() => {
    if (draft) banner.current?.scrollIntoView({ block: "nearest" });
  }, [draft?.card]);
  const working = active(phase);
  const switching = busySwitch(phase);
  return {
    state,
    draft,
    edit,
    error,
    pending,
    banner,
    prepare,
    arm,
    armAuto,
    defer,
    cancel,
    clearError,
    working,
    switching,
  };
}

export function GlobalCountdownBanner({
  control: c,
  privacy,
  showSwitching = true,
}) {
  const { state, pending } = c;
  const [, setTick] = useState(0);
  useEffect(() => {
    if (state?.phase !== "countdown") return;
    const t = setInterval(() => setTick((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [state?.phase]);
  if (!state) return null;
  const isCountdown = state.phase === "countdown";
  if (!isCountdown && !(showSwitching && c.switching)) return null;
  const leftSecs = state.countdown_until
    ? Math.max(0, state.countdown_until - Math.floor(Date.now() / 1000))
    : 0;
  const targetLabel = privacy ? "••••••" : state.target_label || "";
  return createPortal(
    <section
      className={"globalCountdown" + (isCountdown ? "" : " busy")}
      role="alert"
      aria-live="assertive"
    >
      <div className="globalCountdownBody">
        <strong>
          <RotateCw size={14} className={c.switching ? "spin" : ""} />{" "}
          {isCountdown
            ? tr("Đếm ngược chuyển tài khoản Codex")
            : tr("Đang chuyển tài khoản Codex")}
          {isCountdown && <> · {leftSecs}s</>}
          {targetLabel && <> · {targetLabel}</>}
        </strong>
        <small>{formatResumePhase(state)}</small>
      </div>
      {isCountdown && state.countdown_id && (
        <div className="toolsRow">
          <button
            className="primary"
            disabled={pending}
            onClick={() => c.defer("now")}
          >
            {tr("Chuyển ngay")}
          </button>
          <button disabled={pending} onClick={() => c.defer("wait_for_idle")}>
            {tr("Đợi rảnh")}
          </button>
          <button disabled={pending} onClick={() => c.defer("cancel")}>
            {tr("Hủy")}
          </button>
        </div>
      )}
    </section>,
    document.body,
  );
}

export function AutoResumeButton({ control, card, busy }) {
  return (
    <button
      disabled={!!busy || control.pending || control.working}
      onClick={() => control.prepare(card)}
    >
      <PlayCircle size={13} /> {tr("Tự tiếp tục")}
    </button>
  );
}

export function CodexResume({ control: c, privacy, list }) {
  const { draft, state, error, pending } = c;
  const [, setTick] = useState(0);
  useEffect(() => {
    if (state?.phase !== "countdown") return;
    const t = setInterval(() => setTick((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [state?.phase]);
  if (!draft && !state && !error) return null;
  if (
    state?.continuous &&
    state?.phase === "watching" &&
    !draft &&
    !error &&
    !state?.next_retry_at &&
    !state?.wait_reason &&
    !state?.rollback_state
  )
    return null;
  // Countdown itself is rendered globally by GlobalCountdownBanner so it stays visible on every tab.
  if (state?.phase === "countdown" && !draft && !error) return null;
  const item = draft?.choices.find((x) => x.id === draft.selected);
  const label = (x) =>
    privacy
      ? "•••• · " + x.id.slice(-6)
      : (x.title || "Codex") + " · " + x.id.slice(-6);
  const leftSecs = state?.countdown_until
    ? Math.max(0, state.countdown_until - Math.floor(Date.now() / 1000))
    : 0;
  const targetLabel = resolveTargetLabel(draft, state, list, privacy);
  const retryTime = state?.next_retry_at
    ? new Date(state.next_retry_at * 1000).toLocaleTimeString([], {
        hour: "2-digit",
        minute: "2-digit",
      })
    : "";
  const waitMsg =
    state?.phase === "watching" ? formatWaitReason(state, retryTime, tr) : "";
  const rollbackMsg = formatRollbackNotice(state, privacy, tr);
  return (
    <section
      ref={c.banner}
      className="accountTools codexResume"
      aria-live="polite"
    >
      <strong>
        <RotateCw size={14} /> Smart Auto Resume{" "}
        {state?.auto_pool && !draft && <> · Auto Pool</>}
        {targetLabel && <> · {targetLabel}</>}
      </strong>
      {draft ? (
        <>
          {pending && <p>{tr("Đang kiểm tra…")}</p>}
          {!pending && !error && !draft.choices.length && (
            <p>
              {tr(
                "Hãy mở cuộc trò chuyện cục bộ trên Codex Desktop bằng tài khoản hiện tại.",
              )}
            </p>
          )}
          {draft.choices.length > 1 && (
            <select
              aria-label={tr("Cuộc trò chuyện")}
              value={draft.selected}
              onChange={(e) => c.edit({ ...draft, selected: e.target.value })}
            >
              <option value="">{tr("Chọn cuộc trò chuyện")}</option>
              {draft.choices.map((x) => (
                <option key={x.id} value={x.id}>
                  {label(x)}
                </option>
              ))}
            </select>
          )}
          {item && (
            <>
              {draft.choices.length === 1 && <p>{label(item)}</p>}
              <p>
                {item.failed
                  ? tr("Đã hết quota. Thực hiện ngay.")
                  : tr(
                      "Khi hết quota trong 8 giờ tới, hãy để Orbit chạy.",
                    )}{" "}
                {tr(
                  "Orbit sẽ đóng và mở lại Codex Desktop, chuyển sang tài khoản trên và gửi ngữ cảnh cuộc trò chuyện gốc để tiếp tục một lần. Lưu công việc ở các cửa sổ khác trước.",
                )}
              </p>
            </>
          )}
        </>
      ) : (
        state && (
          <>
            <p>
              {formatResumePhase(state)}
              {state.phase === "countdown" && <> ({leftSecs}s)</>}
            </p>
            {waitMsg && <p>{waitMsg}</p>}
            {rollbackMsg && <p>{rollbackMsg}</p>}
          </>
        )
      )}
      {error && <p role="alert">{describe(error)}</p>}
      <div className="toolsRow">
        {draft && item && (
          <button
            className="primary"
            disabled={pending || privacy}
            onClick={c.arm}
          >
            {item.failed ? tr("Tiếp tục ngay") : tr("Bật theo dõi")}
          </button>
        )}
        {!draft && state?.phase === "countdown" && state?.countdown_id && (
          <>
            <button
              className="primary"
              disabled={pending}
              onClick={() => c.defer("now")}
            >
              {tr("Chuyển ngay")}
            </button>
            <button disabled={pending} onClick={() => c.defer("wait_for_idle")}>
              {tr("Đợi rảnh")}
            </button>
            <button disabled={pending} onClick={() => c.defer("cancel")}>
              {tr("Hủy")}
            </button>
          </>
        )}
        {(draft || !c.working || state?.phase === "watching") && (
          <button disabled={pending} onClick={c.cancel}>
            {c.working ? tr("Dừng theo dõi") : tr("Đóng")}
          </button>
        )}
      </div>
    </section>
  );
}
