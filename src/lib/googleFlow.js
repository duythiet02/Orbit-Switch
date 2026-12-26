import { tr } from "./i18n.js";
import { Channel, invoke } from "@tauri-apps/api/core";

// Only Google's official CLI performs logout/login. Re-read the live status after
// every attempt so cached state can never claim a session that no longer exists.
export async function switchAccount(target, previousActive, onProgress) {
  let actual = "";
  let error = "";
  const progress = new Channel();
  try {
    progress.onmessage = onProgress;
    actual = await invoke("google_login", {
      profile: target.profile,
      expected: previousActive,
      confirmed: true,
      progress,
    });
  } catch (e) {
    error = String(e);
  } finally {
    progress.onmessage = () => {};
  }
  onProgress({ stage: "refresh" });
  let state = null;
  try {
    state = await invoke("google_accounts", {
      op: "read",
      email: "",
      profile: "",
    });
  } catch (e) {
    if (!error) error = String(e);
  }
  let message = "";
  if (!error && actual) {
    if (
      target.email &&
      actual.toLowerCase() !== target.email.trim().toLowerCase()
    ) {
      message =
        tr("Bạn đã chọn email khác trên Google. Orbit chỉ lưu hạn mức cho") +
        " " +
        actual +
        ".";
    } else {
      try {
        state = await invoke("google_accounts", {
          op: "link",
          email: actual,
          profile: target.profile,
        });
        message =
          tr("Đã đăng nhập & lưu phiên cho") +
          " " +
          actual +
          tr(". Các lần sau chỉ cần bấm Chuyển.");
      } catch (e) {
        error = String(e);
      }
    }
    if (!error) {
      try {
        state = await invoke("google_accounts", {
          op: "refresh",
          email: actual,
          profile: "",
        });
      } catch (e) {
        error = String(e);
        message = "";
      }
    }
  } else if (!error) {
    error = tr("Chưa hoàn tất đăng nhập. Có thể thử lại qua Chrome.");
  }
  return { ok: !error, error, message, active: actual, state };
}
