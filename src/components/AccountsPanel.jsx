import React, { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import AccountPlan from "./AccountPlan.jsx";
import { tr, locale } from "../lib/i18n.js";
import { invoke } from "@tauri-apps/api/core";
import {
  Chrome,
  Trash2,
  RefreshCw,
  ArrowUpRight,
  ArrowRightLeft,
  Check,
  Pencil,
  Plus,
  Clock3,
  Save,
  Zap,
} from "lucide-react";
import { switchAccount } from "../lib/googleFlow.js";

const loginStages = {
  "download": "Đang tải Antigravity CLI",
  "verify": "Đang xác minh Antigravity CLI…",
  "checking": "Đang kiểm tra phiên Google…",
  "link": "Đang lấy liên kết đăng nhập Google…",
  "opening": "Đang mở Chrome…",
  "confirm": "Đang chờ bạn xác nhận trên Chrome…",
  "refresh": "Đang cập nhật thông tin tài khoản…"
};

const fmt = (date) =>
  new Date(date).toLocaleString(locale(), {
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });

function quotaName(r) {
  const name = (r.name || "").toLowerCase();
  if (name.includes("weekly")) return tr("Hạn mức tuần");
  if (name.includes("five hour") || name.includes("5h"))
    return tr("Hạn mức 5 giờ");
  return r.name || r.group || r.window || "";
}

function Meter({ row: r }) {
  const reset = Date.parse(r.time),
    expired = reset <= Date.now(),
    label = quotaName(r),
    meta = (r.group || "") + (Number.isFinite(reset) ? ` · ${fmt(reset)}` : "");
  return (
    <div className="quota">
      <div className="quotaTop">
        <span title={label}>{label}</span>
        {meta && <small title={meta}>{meta}</small>}
        <strong>{expired ? tr("Đã qua kỳ") : `${r.left}%`}</strong>
      </div>
      <progress
        className={r.left < 20 ? "low" : ""}
        max="100"
        value={expired ? 0 : r.left}
      />
    </div>
  );
}

export default function AccountsPanel({
  onState,
  focus,
  hidden,
  agyExternalGateway,
  onResetOfficial,
}) {
  const [data, set] = useState({ list: [], active: "" }),
    [busy, wait] = useState(tr("Đọc tài khoản…")),
    [login, setLogin] = useState(null),
    [error, fail] = useState(""),
    [profiles, options] = useState([]),
    [edit, form] = useState(null),
    [confirm, ask] = useState(null),
    [notice, say] = useState("");
  const box = useRef(null);

  const publish = (result) => {
    set(result);
    onState?.(result);
  };

  const call = async (
    op = "read",
    email = "",
    profile = "",
    subscription = null,
  ) => {
    const result = await invoke("google_accounts", {
      op,
      email,
      profile,
      subscription,
    });
    publish(result);
    return result;
  };

  async function run(title, fn) {
    wait(title);
    fail("");
    say("");
    try {
      await fn();
    } catch (e) {
      fail(String(e));
    } finally {
      wait("");
    }
  }

  const refresh = () =>
    run(tr("Đang cập nhật…"), async () => {
      const d = await call();
      if (d.active) await call("refresh", d.active);
    });

  useEffect(() => {
    refresh();
  }, []);

  useEffect(() => {
    if (focus)
      box.current?.scrollIntoView({ behavior: "smooth", block: "start" });
  }, [focus]);

  async function link(email = "") {
    await run(tr("Đọc danh sách hồ sơ…"), async () => {
      const list = await invoke("chrome_profiles");
      if (!list.length) throw tr("Hãy tạo hồ sơ trong Chrome trước.");
      options(list);
      const match =
        list.find((p) => p.email?.toLowerCase() === email) || list[0];
      form({ id: match.id, email: email || match.email || "", fixed: !!email });
    });
  }

  const submit = () =>
    run(tr("Đang lưu…"), async () => {
      await call("link", edit.email, edit.id);
      form(null);
    });

  function loginTarget(target) {
    const update = ({ stage, percent }) => {
      const text = tr(loginStages[stage]);
      wait(text);
      setLogin({ text, percent, profile: target.profile });
    };
    run(tr(loginStages.checking), async () => {
      update({ stage: "checking" });
      const result = await switchAccount(target, data.active, update).finally(
        () => setLogin(null),
      );
      if (result.state) publish(result.state);
      if (result.message) say(result.message);
      if (!result.ok) throw result.error;
    });
  }

  function quickSwitch(card) {
    const title = data.cli_found === false
      ? tr("Đang cài Antigravity CLI và chuyển phiên…")
      : `${tr("Đang chuyển sang")} ${card.email}…`;
    run(title, async () => {
      const res = await call("quick_switch", card.email, "");
      say(res.notice || `${tr("Đã chuyển sang")} ${card.email}.`);
    });
  }

  function handleSwitchClick(card) {
    if (card.has_snapshot) {
      quickSwitch(card);
    } else if (card.profile) {
      loginTarget({ email: card.email, profile: card.profile });
    } else {
      link(card.email);
    }
  }

  function handleRelogin(card) {
    if (card.profile) {
      loginTarget({ email: card.email, profile: card.profile });
    } else {
      link(card.email);
    }
  }

  function captureLive() {
    run(tr("Đang lưu phiên…"), async () => {
      await call("capture", data.active, "");
      say(`${tr("Đã lưu phiên")} ${data.active}.`);
    });
  }

  const none = !data.list.length;
  return (
    <section
      className="googleAccounts"
      id="google-accounts"
      ref={box}
      hidden={hidden}
      aria-labelledby="google-accounts-title"
    >
      <div className="googleTop">
        <div className="googleTitle">
          <div className="googleName">
            <h2 id="google-accounts-title">{tr("Tài khoản Google")}</h2>
            <span
              className={"googleNow" + (data.active ? "" : " off")}
              title={data.active || tr("Chưa đăng nhập CLI")}
            >
              {data.active ? (
                <>
                  <span className="dot" />
                  <Check /> {data.active}
                </>
              ) : (
                tr("Chưa đăng nhập CLI")
              )}
            </span>
          </div>
          <small>
            {data.list.length === 1
              ? tr("1 tài khoản")
              : data.list.length + " " + tr("tài khoản")}
          </small>
        </div>
        <div className="actions accountbar">
          <button
            className="primary"
            disabled={!!busy || !!edit || !!confirm}
            onClick={() => link()}
          >
            <Chrome /> {tr("Thêm từ Chrome")}
          </button>
          {data.active && (
            <button
              disabled={!!busy || !!edit || !!confirm}
              onClick={captureLive}
              title={tr("Lưu phiên hiện tại")}
            >
              <Save /> {tr("Lưu phiên")}
            </button>
          )}
          <button disabled={!!busy || !!edit || !!confirm} onClick={refresh}>
            <RefreshCw
              className={busy === tr("Đang cập nhật…") ? "spin" : ""}
            />{" "}
            {tr("Cập nhật")}
          </button>
          <button
            onClick={() => invoke("launch").catch((e) => fail(String(e)))}
          >
            {tr("Mở Antigravity")} <ArrowUpRight />
          </button>
        </div>
      </div>
      {agyExternalGateway && (
        <div className="infoBanner">
          <span>{tr("Antigravity đang dùng gateway API.")}</span>
          {onResetOfficial && (
            <button onClick={onResetOfficial}>{tr("Chuyển về Google")}</button>
          )}
        </div>
      )}
      {login && !hidden && createPortal(
        <div className="loginProgress" role="status" aria-live="polite">
          <RefreshCw className="spin" size={17} aria-hidden="true" />
          <div>
            <strong>{login.text}</strong>
            <small>Chrome · {login.profile}</small>
            {login.percent != null && (
              <progress aria-label={login.text} max={100} value={login.percent} />
            )}
          </div>
          {login.percent != null && <b>{login.percent}%</b>}
        </div>,
        document.body,
      )}
      {busy && !login && (
        <p role="status" className="googleStatus">
          {busy}
        </p>
      )}
      {(error || (!login && data.notice)) && (
        <div className="warn">{tr(error || data.notice)}</div>
      )}
      {notice && <p className="googleNote">{tr(notice)}</p>}
      {edit ? (
        <form
          className="googleForm"
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          <h3>{tr("Chọn hồ sơ Chrome")}</h3>
          <label>
            {tr("Hồ sơ")}
            <select
              value={edit.id}
              onChange={(e) => {
                const profile = profiles.find((x) => x.id === e.target.value);
                form({
                  ...edit,
                  id: profile.id,
                  email: edit.fixed ? edit.email : profile.email || "",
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
            {tr("Email Google")}
            <input
              type="email"
              value={edit.email}
              required
              readOnly={edit.fixed}
              onChange={(e) => form({ ...edit, email: e.target.value })}
            />
          </label>
          <footer>
            <button type="button" onClick={() => form(null)}>
              {tr("Hủy")}
            </button>
            <button disabled={!!busy} className="primary">
              <Plus /> {tr("Lưu thẻ")}
            </button>
            <button
              type="button"
              disabled={!!busy}
              onClick={() => {
                const t = {
                  email: edit.email.trim().toLowerCase(),
                  profile: edit.id,
                };
                form(null);
                loginTarget(t);
              }}
            >
              <Chrome /> {tr("Đăng nhập ngay")}
            </button>
          </footer>
        </form>
      ) : confirm ? (
        <section className="googleForm">
          <h3>{tr("Gỡ thẻ khỏi Orbit?")}</h3>
          <b>{confirm.email}</b>
          <footer>
            <button onClick={() => ask(null)}>{tr("Hủy")}</button>
            <button
              className="primary"
              onClick={() =>
                run(tr("Đang gỡ…"), async () => {
                  await call("remove", confirm.email);
                  ask(null);
                })
              }
            >
              {tr("Gỡ thẻ")}
            </button>
          </footer>
        </section>
      ) : (
        <>
          {!none && (
            <div className="accountgrid">
              {data.list.map((card) => {
                const current = card.email === data.active;
                return (
                  <section
                    key={card.email}
                    className={"account" + (current ? " current" : "")}
                  >
                    <div className="identity">
                      <div className="profileRing">
                        <span className="profilePhoto">
                          {card.email[0].toUpperCase()}
                          {card.avatar && <img src={card.avatar} alt="" />}
                        </span>
                        <button
                          className="profileEdit"
                          title={
                            card.profile
                              ? tr("Đổi hồ sơ Chrome")
                              : tr("Chọn hồ sơ Chrome")
                          }
                          aria-label={
                            card.profile
                              ? tr("Đổi hồ sơ Chrome")
                              : tr("Liên kết Chrome")
                          }
                          disabled={!!busy}
                          onClick={() => link(card.email)}
                        >
                          <Pencil />
                        </button>
                      </div>
                      <div className="grow">
                        <b title={card.display_name || card.email}>
                          {card.display_name || card.email}
                        </b>
                        {card.display_name && (
                          <small className="profileEmail" title={card.email}>
                            {card.email}
                          </small>
                        )}
                        <div className="profileDetails">
                          <AccountPlan
                            app={"agy"}
                            card={card}
                            busy={busy}
                            onChange={(plan) =>
                              run(tr("Đang lưu gói…"), () =>
                                call("set_plan", card.email, plan),
                              )
                            }
                          />
                          <small>
                            {card.profile
                              ? card.profile_name || card.profile
                              : tr("Chưa liên kết Chrome")}
                            {card.has_snapshot
                              ? " " + tr("· Đã lưu phiên")
                              : ""}
                          </small>
                        </div>
                      </div>
                      {current ? (
                        <span
                          className="badge"
                          title={tr("Đang dùng")}
                          aria-label={tr("Đang dùng")}
                        >
                          <Check />
                        </span>
                      ) : (
                        <button
                          title={tr("Gỡ thẻ")}
                          aria-label={tr("Gỡ thẻ")}
                          disabled={!!busy}
                          className="ghost"
                          onClick={() => ask(card)}
                        >
                          <Trash2 />
                        </button>
                      )}
                    </div>

                    <div className="accountBody">
                      {card.rows.length ? (
                        <>
                          <small className="stamp">
                            <Clock3 size={11} />
                            {current ? tr("Đã cập nhật") : tr("Đã lưu")}{" "}
                            {fmt(card.at * 1000)}
                          </small>
                          <div className="quotaList">
                            {card.rows.map((r, i) => (
                              <Meter key={i} row={r} />
                            ))}
                          </div>
                        </>
                      ) : (
                        <p className="quotaEmpty">
                          {card.has_snapshot
                            ? tr("Chưa có hạn mức")
                            : tr("Chưa lưu phiên")}
                        </p>
                      )}
                    </div>
                    <div className="actions">
                      <button
                        disabled={!!busy}
                        onClick={() => handleRelogin(card)}
                      >
                        <Chrome /> {tr("Đăng nhập lại")}
                      </button>
                      {current ? (
                        <button disabled={!!busy} onClick={refresh}>
                          <RefreshCw /> {tr("Làm mới")}
                        </button>
                      ) : (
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
          )}
          {none && <p className="googleEmpty">{tr("Chưa có tài khoản.")}</p>}
        </>
      )}
    </section>
  );
}
