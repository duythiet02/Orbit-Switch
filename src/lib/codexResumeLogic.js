export const messages = {
  resumeHistory:
    "Không đọc được lịch sử. Mở cuộc trò chuyện cục bộ đã lưu trên Codex Desktop mới nhất.",
  resumeProvider: "Codex đang dùng API. Chuyển về ChatGPT để tự tiếp tục.",
  resumeConfig: "Không đọc được cấu hình Codex. Kiểm tra config.toml trước khi tự chuyển.",
  resumeDesktop:
    "Không xác minh được cửa sổ Codex Desktop đang giữ cuộc trò chuyện này.",
  resumeOther: "Còn task khác hoặc tin nhắn đang chờ. Đã dừng tự tiếp tục.",
  resumeChanged:
    "Cuộc trò chuyện hoặc tài khoản đã thay đổi. Hãy kiểm tra Codex.",
  resumeAccount:
    "Chọn phiên ChatGPT khác đã lưu. Cả hai tài khoản cần có mã tài khoản và email khớp.",
  resumeOpen:
    "Chưa xác nhận mở lại đúng cuộc trò chuyện. Kiểm tra tài khoản trong Codex. Chưa gửi tin nhắn.",
  resumeOpenKeptNew:
    "Chưa xác nhận mở lại đúng cuộc trò chuyện. Kiểm tra tài khoản trong Codex. Chưa gửi tin nhắn.",
  resumeLegacyReceipt:
    "Dấu lưu cũ chưa xác định được lượt gửi. Kiểm tra cuộc trò chuyện rồi chọn tiếp tục thủ công.",
  resumeClose:
    "Codex chưa thoát. Phiên vẫn giữ nguyên. Kiểm tra hộp thoại hoặc khay hệ thống.",
  resumeDuplicate: "Lượt này đã được xử lý. Orbit sẽ không gửi lại.",
  resumeUnknown:
    "Chưa xác nhận được lượt tiếp tục. Kiểm tra cuộc trò chuyện và hàng đợi trước khi gửi thêm.",
  resumeQuota:
    "Tài khoản dự phòng chưa có hạn mức khả dụng. Chọn tài khoản khác.",
  resumeBusy: "Orbit đang xử lý một thay đổi khác.",
  resumeFailed: "Lượt mới đã dừng. Orbit sẽ không tự gửi lại.",
  resumeCanceled: "Đã hủy chuyển tài khoản cho lượt này.",
  expired: "Đã dừng theo dõi sau 8 giờ.",
  watching: "Đang theo dõi hết quota · Một lần, tối đa 8 giờ",
  watchingContinuous: "Đang theo dõi liên tục · Tự động chuyển khi hết quota",
  checking: "Đang kiểm tra hạn mức dự phòng và các task khác…",
  countdown: "Đếm ngược trước khi chuyển tài khoản và mở lại Codex Desktop…",
  restarting: "Đang chuyển tài khoản và mở lại cuộc trò chuyện gốc…",
  submitting: "Đang xác nhận Codex đã chạy lượt tiếp theo…",
  started: "Đã bắt đầu lượt mới trong cuộc trò chuyện gốc.",
  completed: "Lượt mới đã hoàn tất trong cuộc trò chuyện gốc.",
};

export const waitReasonMessages = {
  api_mode: messages.resumeProvider,
  config_error: messages.resumeConfig,
  client_busy: "Đang chờ task, hàng đợi hoặc CLI Codex khác hoàn tất. Phiên hiện tại được giữ nguyên.",
  desktop_unverified: "Chưa xác minh được Codex Desktop đang giữ cuộc trò chuyện. Orbit sẽ kiểm tra lại.",
  live_account: "Chưa xác minh được tài khoản Codex hiện tại. Kiểm tra đăng nhập trong Desktop.",
  history_busy: "Lịch sử Codex đang bận. Orbit sẽ thử lại.",
  quota_exhausted: "Tất cả tài khoản dự phòng đang hết hạn mức.",
  quota_read_error:
    "Không đọc được hạn mức tài khoản dự phòng (lỗi kết nối hoặc CLI).",
  backup_auth_error:
    "Một số tài khoản dự phòng cần làm mới hoặc đăng nhập lại.",
  mixed_quota_and_errors:
    "Hạn mức một số tài khoản dự phòng đã hết và một số khác gặp lỗi kiểm tra.",
  no_backups: "Chưa có tài khoản dự phòng phù hợp để chuyển.",
  lock_busy: "Orbit đang bận xử lý khóa phiên. Đợi thử lại.",
};

export const rollbackMessages = {
  restored: "Đã khôi phục tài khoản cũ trước đó.",
  kept_new: "Đã giữ nguyên tài khoản mới để tránh gián đoạn công việc.",
  rollback_failed:
    "Khôi phục tài khoản cũ thất bại. Hãy kiểm tra tài khoản trong Codex.",
  unverified: "Chưa xác minh được tài khoản đang hoạt động trong Codex.",
};

export const active = (phase) =>
  ["watching", "checking", "countdown", "restarting", "submitting"].includes(
    phase,
  );

export const busySwitch = (phase) =>
  ["checking", "restarting", "submitting"].includes(phase);

export function resolveTargetLabel(draft, state, list = [], privacy = false) {
  if (privacy) return "••••••";
  if (draft) return draft.card?.label || "";
  const card = list.find((x) => x.id === state?.target);
  return state?.target_label || card?.label || "";
}

export function formatResumePhase(state, translate = (s) => s) {
  if (!state) return "";
  if (state.phase === "watching" && state.continuous) {
    return translate(messages.watchingContinuous);
  }
  return translate(messages[state.phase] ?? String(state.phase));
}

export function formatWaitReason(state, retryTime = "", translate = (s) => s) {
  if (!state?.wait_reason && !retryTime) return "";
  const key = state?.wait_reason || "quota_exhausted";
  const base = translate(
    waitReasonMessages[key] ?? waitReasonMessages.quota_exhausted,
  );
  return retryTime
    ? `${base} ${translate("Sẽ thử lại lúc")} ${retryTime}.`
    : base;
}

export function formatRollbackNotice(
  state,
  privacy = false,
  translate = (s) => s,
) {
  if (!state?.rollback_state) return "";
  const base = translate(
    rollbackMessages[state.rollback_state] ?? rollbackMessages.unverified,
  );
  if (!state.active_account) return base;
  const acct = privacy ? "••••••" : state.active_account;
  return `${base} (${acct})`;
}

/**
 * Separates a mutating IPC command from the follow-up status read so a transient
 * status IPC error never reports the mutation as failed or stalls polling (BUG-42).
 */
export async function executeResumeAction({
  action,
  fetchStatus,
  onMutated,
  onStatus,
  onError,
  onStatusError = onError,
  onRestartPoller,
  isMounted = () => true,
}) {
  try {
    if ((await action()) === false) {
      if (isMounted()) {
        onError?.("resumeChanged");
        onRestartPoller?.();
      }
      return false;
    }
  } catch (e) {
    if (isMounted()) onError?.(String(e));
    return false;
  }
  if (!isMounted()) return true;
  onMutated?.();
  if (fetchStatus) {
    try {
      const next = await fetchStatus();
      if (isMounted()) onStatus?.(next);
    } catch (e) {
      if (isMounted()) onStatusError?.(String(e));
    } finally {
      if (isMounted()) onRestartPoller?.();
    }
  } else {
    onRestartPoller?.();
  }
  return true;
}

/**
 * Single-flight status poller with monotonic sequence guards and detached refreshes.
 * Guarantees stale responses or slow quota refreshes can never overwrite a newer
 * `countdown` state (BUG-13), and skips initial/quota_failed switch events (BUG-43).
 */
export function createCodexResumePoller({
  fetchStatus,
  onState,
  onRefresh,
  onSwitched,
  onError,
  onCountdownNotify,
  setTimeoutFn = setTimeout,
  clearTimeoutFn = clearTimeout,
}) {
  let canceled = false;
  let seq = 0;
  let errCount = 0;
  let timer = null;
  let inFlight = false;
  let rerunPending = false;
  let refreshInFlight = false;
  let prevPhase = null;
  let prevSwitches = 0;
  let hasSeeded = false;
  let seenSwitchEventId = null;
  let notifiedCountdownId = null;

  const schedule = (ms) => {
    if (canceled) return;
    if (timer != null) clearTimeoutFn(timer);
    timer = setTimeoutFn(() => {
      timer = null;
      trigger();
    }, ms);
  };

  const runDetachedRefresh = (notifySwitched, nextSnapshot) => {
    if (!onRefresh || refreshInFlight || canceled) {
      if (notifySwitched) onSwitched?.(nextSnapshot);
      return;
    }
    refreshInFlight = true;
    Promise.resolve()
      .then(() => onRefresh())
      .catch(() => {})
      .finally(() => {
        refreshInFlight = false;
        if (notifySwitched && !canceled) {
          onSwitched?.(nextSnapshot);
        }
      });
  };

  async function trigger() {
    if (canceled) return;
    if (inFlight) {
      rerunPending = true;
      return;
    }
    if (timer != null) {
      clearTimeoutFn(timer);
      timer = null;
    }
    inFlight = true;
    const mySeq = ++seq;
    try {
      const next = await fetchStatus();
      if (canceled || mySeq !== seq) return;
      if (errCount > 0) {
        errCount = 0;
        onError?.("");
      }
      const wasActive = active(prevPhase);
      prevPhase = next?.phase || null;
      const switches = next?.switches || 0;
      const evId = next?.switch_event_id || null;
      let didSwitch = false;
      if (!hasSeeded) {
        hasSeeded = true;
        prevSwitches = switches;
        seenSwitchEventId = evId;
      } else if (next == null) {
        prevSwitches = 0;
        seenSwitchEventId = null;
      } else if (next.last_outcome === "quota_failed") {
        // BUG-35/BUG-43: continuation hit quota again; never notify as switched.
        if (evId) seenSwitchEventId = evId;
        prevSwitches = switches;
      } else if (evId) {
        if (evId !== seenSwitchEventId) {
          didSwitch = true;
          seenSwitchEventId = evId;
          prevSwitches = switches;
        }
      } else if (switches > prevSwitches) {
        didSwitch = true;
        prevSwitches = switches;
      }
      if (
        next?.phase === "countdown" &&
        next.countdown_id &&
        notifiedCountdownId !== next.countdown_id
      ) {
        notifiedCountdownId = next.countdown_id;
        onCountdownNotify?.(next);
      } else if (next?.phase !== "countdown") {
        notifiedCountdownId = null;
      }
      // Apply state synchronously BEFORE any slow refresh so countdown is never overwritten.
      onState?.(next);
      if (didSwitch) {
        runDetachedRefresh(true, next);
      } else if (wasActive && next && !active(next.phase)) {
        runDetachedRefresh(false, next);
      }
      if (!canceled && mySeq === seq && active(next?.phase)) {
        schedule(next?.phase === "countdown" ? 1000 : 2000);
      }
    } catch (e) {
      if (canceled || mySeq !== seq) return;
      errCount += 1;
      onError?.(String(e));
      const backoff = Math.min(
        30000,
        2000 * 2 ** Math.min(4, errCount - 1),
      );
      schedule(backoff);
    } finally {
      inFlight = false;
      if (rerunPending && !canceled) {
        rerunPending = false;
        trigger();
      }
    }
  }

  return {
    trigger,
    invalidate(nextState) {
      seq += 1;
      rerunPending = false;
      if (timer != null) {
        clearTimeoutFn(timer);
        timer = null;
      }
      if (nextState !== undefined) {
        prevPhase = nextState?.phase || null;
        if (nextState == null) {
          prevSwitches = 0;
          seenSwitchEventId = null;
          notifiedCountdownId = null;
        } else {
          if (typeof nextState.switches === "number") {
            prevSwitches = nextState.switches;
          }
          if (nextState.switch_event_id !== undefined) {
            seenSwitchEventId = nextState.switch_event_id || null;
          }
        }
      }
    },
    stop() {
      canceled = true;
      seq += 1;
      rerunPending = false;
      if (timer != null) {
        clearTimeoutFn(timer);
        timer = null;
      }
    },
  };
}
