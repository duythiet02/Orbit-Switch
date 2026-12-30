import { tr } from "./i18n.js";
import { Channel, invoke } from "@tauri-apps/api/core";

/**
 * Re-reads Google account state before opening Chrome so stale UI cards or
 * transient read errors never trigger an unnecessary re-login (BUG-33).
 */
export async function resolveGoogleSwitchAction(card, readFresh) {
  if (card?.has_snapshot) {
    return { action: "switch", card };
  }
  let fresh;
  try {
    fresh = await readFresh();
  } catch (e) {
    return { action: "error", error: String(e) };
  }
  const updated = fresh?.list?.find(
    (c) => c.email.toLowerCase() === card.email.toLowerCase(),
  );
  if (!updated) {
    return { action: "missing", fresh };
  }
  if (updated.has_snapshot) {
    return { action: "switch", card: updated, fresh };
  }
  if (updated.profile) {
    return {
      action: "login",
      target: { email: updated.email, profile: updated.profile },
      fresh,
    };
  }
  return { action: "link", email: updated.email, fresh };
}

// Only Google's official CLI performs logout/login. Re-read the live status after
// every attempt so cached state can never claim a session that no longer exists.
export async function switchAccount(target, previousActive, onProgress) {
  let actual = "";
  let saved = false;
  let error = "";
  const progress = new Channel();
  try {
    progress.onmessage = onProgress;
    const result = await invoke("google_login", {
      includeSnapshot: true,
      profile: target.profile,
      expected: previousActive,
      confirmed: true,
      progress,
    });
    actual = typeof result === "string" ? result : result?.email || "";
    saved = result?.saved === true;
  } catch (e) {
    error = String(e);
  } finally {
    progress.onmessage = () => {};
  }
  onProgress({ stage: "refresh" });
  let state = null;
  let message = "";
  if (!error && actual) {
    try {
      state = await invoke("google_accounts", {
        op: "refresh",
        email: actual,
        profile: "",
      });
    } catch (e) {
      error = String(e);
    }
    if (!state) {
      try {
        state = await invoke("google_accounts", {
          op: "read",
          email: "",
          profile: "",
        });
      } catch (e) {
        error = [error, String(e)].filter(Boolean).join(" ");
      }
    }
    const savedCard = state?.list?.find(
      (c) => c.email.toLowerCase() === actual.toLowerCase(),
    );
    if (!error) {
      if (
        target.email &&
        actual.toLowerCase() !== target.email.trim().toLowerCase()
      ) {
        message =
          tr("Bạn đã chọn email khác trên Google. Orbit chỉ lưu hạn mức cho") +
          " " +
          actual +
          ".";
      } else if (saved && savedCard?.has_snapshot) {
        // Verify snapshot actually exists in the vault before claiming it was saved (BUG-37).
        message =
          tr("Đã đăng nhập & lưu phiên cho") +
          " " +
          actual +
          tr(". Các lần sau chỉ cần bấm Chuyển.");
      } else {
        message =
          tr("Đã đăng nhập") +
          " " +
          actual +
          tr(", nhưng chưa lưu được phiên tự động. Hãy bấm Lưu phiên để lưu lại.");
      }
    }
  } else if (!error) {
    error = tr("Chưa hoàn tất đăng nhập. Có thể thử lại qua Chrome.");
  }
  if (!state) {
    try {
      state = await invoke("google_accounts", {
        op: "read",
        email: "",
        profile: "",
      });
    } catch (e) {
      error = [error, String(e)].filter(Boolean).join(" ");
    }
  }
  return { ok: !error, error, message, active: actual, state };
}
