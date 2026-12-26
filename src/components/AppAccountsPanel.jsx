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

export default function AppAccountsPanel({ appId, onMessage }) {
  const [data, setData] = useState(null);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [profiles, setProfiles] = useState([]);
  const [edit, setEdit] = useState(null);
  const [confirmRemove, setConfirmRemove] = useState(null);

  const info = APPS[appId];

  async function run(title, fn) {
    setBusy(title);
    setError("");
    setNotice("");
    try {
      await fn();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy("");
    }
  }

  async function call(op = "read", id = "", label = "", profile = "") {
    const res = await invoke("app_accounts", {
      app: appId,
      op,
      id,
      label,
      profile,
    });
    setData(res);
    if (res.notice) {
      setNotice(res.notice);
      onMessage?.(res.notice);
    }
    return res;
  }

  useEffect(() => {
    setEdit(null);
    setConfirmRemove(null);
    run(tr("Đang đọc tài khoản…"), () => call("read"));
  }, [appId]);

  async function openLinkForm(existing = null) {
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

  function loginWithChrome(targetProfile, targetLabel) {
    setEdit(null);
    run(`${tr("Đang đăng nhập qua")} ${targetProfile}…`, async () => {
      const res = await invoke("app_account_login", {
        app: appId,
        profile: targetProfile,
        label: targetLabel || "",
      });
      setData(res);
      if (res.notice) {
        setNotice(res.notice);
        onMessage?.(res.notice);
      }
    });
  }

  function captureCurrent() {
    run(tr("Đang lưu phiên…"), async () => {
      await call("capture", "", data?.active_label || "", "");
    });
  }

  function quickSwitch(card) {
    run(`${tr("Đang chuyển sang")} ${card.label}…`, async () => {
      await call("switch", card.id, card.label, card.profile || "");
    });
  }

  function handleSwitchClick(card) {
    if (card.has_snapshot) {
      quickSwitch(card);
    } else if (card.profile) {
      loginWithChrome(card.profile, card.label);
    } else {
      openLinkForm(card);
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

  const list = data?.list || [];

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
              className={"googleNow" + (data?.has_live ? "" : " off")}
              title={data?.active_label || tr("Chưa có phiên đăng nhập")}
            >
              {data?.has_live ? (
                <>
                  <span className="dot" />
                  <Check /> {data.active_label}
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
              ? " " + tr("· Chưa cài CLI")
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

      {busy && (
        <p role="status" className="googleStatus">
          {busy}
        </p>
      )}
      {error && <div className="warn">{tr(error)}</div>}
      {notice && <p className="googleNote">{tr(notice)}</p>}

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
              onClick={() => loginWithChrome(edit.profile, edit.label.trim())}
            >
              <Chrome /> {tr("Đăng nhập ngay")}
            </button>
          </footer>
        </form>
      ) : confirmRemove ? (
        <section className="googleForm">
          <h3>
            {tr("Gỡ thẻ")} {confirmRemove.label}?
          </h3>
          <footer>
            <button onClick={() => setConfirmRemove(null)}>{tr("Hủy")}</button>
            <button
              className="primary"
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
                const isActive = data?.has_live && data?.active_id === card.id;
                return (
                  <section
                    key={card.id}
                    className={"account" + (isActive ? " current" : "")}
                  >
                    <div className="identity">
                      <span>{(card.label || "?")[0].toUpperCase()}</span>
                      <div className="grow">
                        <b title={card.label}>{card.label}</b>
                        <small>
                          {card.profile
                            ? `Chrome · ${card.profile}`
                            : tr("Chưa liên kết Chrome")}
                        </small>
                      </div>
                      {isActive ? (
                        <span className="badge">
                          <Check /> {tr("Đang dùng")}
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
            <p className="googleEmpty">{tr("Chưa có tài khoản.")}</p>
          )}
        </>
      )}
    </section>
  );
}
