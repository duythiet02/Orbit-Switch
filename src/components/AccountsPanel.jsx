import SafeSwitch from "./SafeSwitch.jsx";
import React, { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import AccountPlan from "./AccountPlan.jsx";
import { tr, locale } from "../lib/i18n.js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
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
  X,
} from "lucide-react";
import { useAntigravitySetup } from "../lib/useAntigravitySetup.js";
import { resolveGoogleSwitchAction, switchAccount } from "../lib/googleFlow.js";
import {
  applyAutoSwitchToggle,
  chooseAccount,
  thresholds,
  rotationAction,
  quotaLevel,
  nextPoll,
} from "../lib/quotaSwitch.js";
import AccountTools from "./AccountTools.jsx";
import AutoSwitchToggle from "./AutoSwitchToggle.jsx";

const thresholdKey = "orbit.agy.switchThreshold";
const lastThresholdKey = "orbit.agy.lastThreshold";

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

export function Meter({ row: r }) {
  const reset = Date.parse(r.time),
    hasReset = Number.isFinite(reset),
    expired = hasReset && reset <= Date.now() && Number(r.left) < 100,
    label = quotaName(r),
    meta = (r.group || "") + (hasReset ? ` · ${fmt(reset)}` : "");
  return (
    <div className="quota">
      <div className="quotaTop">
        <span title={label}>{label}</span>
        {meta && <small title={meta}>{meta}</small>}
        <strong>
          {expired ? tr("Đã đặt lại · chờ làm mới") : `${r.left}%`}
        </strong>
      </div>
      <progress
        className={!expired && r.left < 20 ? "low" : ""}
        max="100"
        value={expired ? 100 : r.left}
      />
    </div>
  );
}

export default function AccountsPanel({
  quotaRequest,
  traySync = 0,
  lang,
  privacy, togglePrivacy, blocked,
  onState,
  onAutoChange,
  focus,
  hidden,
  agyExternalGateway,
  onResetOfficial,
}) {
  const [data, set] = useState({ list: [], active: "" }),
    [busy, wait] = useState(tr("Đọc tài khoản…")),
    [login, setLogin] = useState(null),
    [error, fail] = useState(""),
    [profiles, setProfiles] = useState([]),
    [edit, form] = useState(null),
    [confirm, ask] = useState(null),
    [notice, say] = useState("");
  const box = useRef(null);
  const tools = useRef(null);
  const failures = useRef(0);
  const switchPendingRef = useRef(false);
  const [options, configure] = useState(() => ({
    background: localStorage.orbitBackground === "yes",
    rotation: localStorage.orbitRotation === "yes",
    hotSwitch: localStorage.orbitHotSwitch === "yes",
    alerts: localStorage.orbitAlerts === "yes",
    model: localStorage.orbitModel || "",
  }));
  const change = (key, value) => {
    const storage = {background:"orbitBackground",rotation:"orbitRotation",hotSwitch:"orbitHotSwitch",alerts:"orbitAlerts",model:"orbitModel"};
    if(key==="background" && !value) {
      localStorage.removeItem("orbitRotation");
      configure(old=>({...old,rotation:false}));
    }
    localStorage.setItem(storage[key], key === "model" ? value : value ? "yes" : "no");
    configure(old => ({...old,[key]:value}));
  };
  const report = (event, left = null) => {
    if (event === "tray" || options.alerts)
      invoke("quota_status", {event,left}).catch(e => fail(String(e)));
  };
  const currentCard = data.list.find(c => c.email === data.active);
  const prior = useRef(null);
  const pendingProbe = useRef(false);
  useEffect(() => {
    const level = quotaLevel(currentCard);
    report("tray", level);
  }, [data, traySync, lang]);
  useEffect(() => {
    const level = quotaLevel(currentCard);
    const last = prior.current;
    if (last?.email && !data.active && data.cli_found && !data.notice) report("login");
    if (level != null) {
      const same = last?.email === data.active && last.level != null;
      if ([20,10,5].some(n=>level<=n && (!same || last.level>n))) report("low",level);
      else if (same && level>20 && last.level<=20) report("reset",level);
    }
    if (level != null || data.active !== last?.email) prior.current = {email:data.active,level};
  },[data]);
  const [threshold, setThreshold] = useState(() => {
    const value = Number(localStorage.getItem(thresholdKey));
    return thresholds.includes(value) ? value : 0;
  });
  useEffect(() => {
    onAutoChange?.(threshold > 0);
  }, [threshold, onAutoChange]);
  const savedSnapCount = data.list.filter((c) => c.has_snapshot).length;
  const toggleAutoSwitch = (enabled) => {
    const result = applyAutoSwitchToggle(
      localStorage,
      options,
      threshold,
      enabled,
      thresholdKey,
      lastThresholdKey,
    );
    configure(result.options);
    setThreshold(result.threshold);
    if (enabled && !running.current && data.active) refresh(false, false);
  };
  const lastAttempt = useRef(0);
  const running = useRef(false);
  const [resumeInstalled, setResumeInstalled] = useState(false);
  const [resumeHookMismatch, setResumeHookMismatch] = useState(false);
  const [welcomeEnabled, setWelcomeEnabled] = useState(false);
  const [welcomeUncovered, setWelcomeUncovered] = useState(0);
  const [resumeListening, setResumeListening] = useState(false);
  const [resumePending, setResumePending] = useState(false);
  const [resumeStatus, setResumeStatus] = useState("");
  const [resumeRefresh, setResumeRefresh] = useState(false);
  const configQueue = useRef(Promise.resolve());
  const [watchDesktop, watch] = useState(0);
  const [desktopHint, setDesktopHint] = useState("");
  const missing = data.cli_found === false;
  const { setup, prepare } = useAntigravitySetup(
    missing && !hidden && data.desktop_found && !agyExternalGateway,
  );
  const pending = setup?.stage === "download" || setup?.stage === "verify";
  const wasHidden = useRef(hidden);
  const handled = useRef(null);
  const queuedChrome = useRef(null);
  const signedOut = missing ? tr("Chưa xác minh phiên") : tr("Chưa đăng nhập CLI");
  const resumeReady = !!(threshold && options.hotSwitch && options.rotation &&
    options.background && !agyExternalGateway && !missing && data.active &&
    savedSnapCount >= 2 && !login && !edit && !confirm && !watchDesktop);

  function syncResume(change = null, welcome = null, relink = false) {
    const saving = change !== null || welcome !== null || relink;
    const settings = {
      change,
      welcome,
      relink: relink ? true : null,
      account: resumeReady ? data.active : "",
      threshold: resumeReady ? threshold : 0,
      model: options.model,
    };
    if (saving) setResumePending(true);
    configQueue.current = configQueue.current.then(async () => {
      try {
        const state = await invoke("agy_resume_config", settings);
        setResumeInstalled(!!state.installed);
        setResumeHookMismatch(!!state.hook_mismatch);
        setWelcomeEnabled(!!state.welcome);
        setWelcomeUncovered(Number(state.welcome_uncovered) || 0);
        setResumeListening(!!state.ready);
        if (saving) setResumeStatus("");
      } catch (e) {
        setResumeListening(false);
        setResumeStatus(String(e));
      } finally {
        if (saving) setResumePending(false);
      }
    });
  }

  useEffect(() => {
    syncResume();
  }, [resumeReady, threshold, data.active, options.model, savedSnapCount]);

  useEffect(() => {
    const subscription = listen("agy-stop-result", ({ payload }) => {
      const messages = {
        requested: "Đã yêu cầu Antigravity tiếp tục đúng tác vụ. Kiểm tra tiến độ trong Desktop.",
        backup: "Không có phiên dự phòng cùng nhóm đủ hạn mức cho tác vụ này.",
        busy: "Antigravity còn tác vụ khác đang chạy hoặc đang chờ. Chưa tự tiếp tục.",
        blocked: "Chưa đủ điều kiện để tiếp tục tác vụ Antigravity an toàn.",
        welcome: "Hãy kiểm tra màn hình chào trong Antigravity. Orbit chưa thể xác nhận để tiếp tục.",
        check: "Chưa xác minh được việc tiếp tục. Kiểm tra tài khoản và tác vụ trong Antigravity.",
        offline: "Kết nối với Antigravity bị ngắt. Hãy mở lại Orbit.",
      };
      if (messages[payload]) setResumeStatus(messages[payload]);
      if (payload === "offline") setResumeListening(false);
      if (payload !== "offline") setResumeRefresh(true);
    });
    const cleanup = subscription.catch(e => setResumeStatus(String(e)));
    return () => { cleanup.then(unlisten => unlisten?.()); };
  }, []);

  const publish = (result) => {
    set(result);
    setDesktopHint(result.desktop_hint || "");
    onState?.(result);
  };

  const call = async (
    op = "read",
    email = "",
    profile = "",
    subscription = null,
  ) => {
    const automatic = op === "auto_switch" || op === "background_switch";
    const switching = op === "quick_switch" || automatic;
    const result = await invoke("google_accounts", {
      op,
      email,
      profile,
      subscription,
      expected: switching ? data.active : null,
      hotSwitch: automatic && !!options.hotSwitch,
    }).catch(e => {
      if (switching) {
        if (automatic && /^(Đã hoãn chuyển nền|Đã hoãn chuyển nhanh|Smart Safe Switch)/.test(String(e))) lastAttempt.current = 0;
        else report("failed");
      }
      throw e;
    });
    if (switching) report("switch");
    publish(result);
    return result;
  };

  async function run(title, fn) {
    if (running.current) return;
    running.current = true;
    wait(title);
    fail("");
    say("");
    try {
      await fn();
    } catch (e) {
      fail(String(e));
    } finally {
      running.current = false;
      wait("");
    }
  }

  const refresh = (reuseRecent = false, automatic = false) =>
    run(tr("Đang cập nhật…"), async () => {
      let d;
      try {
        d = await call();
      } catch (e) {
        failures.current++;
        throw e;
      }
      const current = d.list.find((c) => c.email === d.active);
      const age = Date.now() / 1000 - current?.at;
      if (reuseRecent === true && current?.rows?.length && age >= 0 && age < 60) return;
      if (!d.active) return;
      let fresh;
      try {
        fresh = await call(automatic ? "refresh_auto" : "refresh", d.active);
        failures.current = 0;
      } catch(e) {
        failures.current++;
        throw e;
      }
      const background = outside.current || document.hidden || !document.hasFocus();
      const action = rotationAction({automatic,eligible:eligible.current,background,options,
        expected:d.active,actual:fresh.active,lastAttempt:lastAttempt.current});
      if (!action) return;
      const freshSource = fresh.list.find((c) => c.email === fresh.active);
      const freshLevel = quotaLevel(freshSource);
      if (freshLevel != null && freshLevel <= threshold) {
        const nowSec = Date.now() / 1000;
        const staleBackup = fresh.list.some(
          (c) =>
            c.has_snapshot &&
            c.email !== fresh.active &&
            (c.group || "") === (freshSource?.group || "") &&
            !(nowSec - c.at <= 90),
        );
        if (staleBackup) {
          try {
            fresh = await call("refresh", d.active);
          } catch {}
        }
      }
      const target = chooseAccount(fresh, threshold, Date.now(), options.model);
      if (!target) return;
      lastAttempt.current = Date.now();
      wait(tr("Đang chuyển sang") + " " + target.email);
      const result = await call(action, target.email);
      say(result.notice || tr("Đã chuyển sang") + " " + target.email);
    });

  const eligible = useRef(false);
  const outside = useRef(hidden);
  outside.current = hidden;
  eligible.current = !blocked && (!hidden || (options.background && options.rotation)) && !agyExternalGateway && !edit && !confirm && !login &&
    !watchDesktop && !missing && !!threshold;

  useEffect(() => {
    if (busy || blocked || edit || confirm || login || watchDesktop || missing || agyExternalGateway ||
        (!options.background && !eligible.current) || !data.active) return;
    const timer = setTimeout(() => {
      if (options.background || (!document.hidden && eligible.current)) refresh(false,true);
      else document.addEventListener("visibilitychange", resume);
    }, nextPoll(currentCard, failures.current));
    function resume() {
      if (!document.hidden && eligible.current) {
        document.removeEventListener("visibilitychange",resume);
        refresh(false,true);
      }
    }
    return () => { clearTimeout(timer); document.removeEventListener("visibilitychange",resume); };
  }, [hidden, blocked, agyExternalGateway, edit, confirm, login, watchDesktop, missing, threshold, busy, data, options]);

  useEffect(() => {
    refresh(true);
  }, []);

  useEffect(() => {
    if (!resumeRefresh || busy || running.current || login || edit || confirm) return;
    setResumeRefresh(false);
    run(tr("Đọc tài khoản…"), () => call("read"));
  }, [resumeRefresh, busy, login, edit, confirm]);

  const seenRequest = useRef(0);
  useEffect(() => {
    if(!quotaRequest || seenRequest.current===quotaRequest || busy || edit || confirm || blocked) return;
    seenRequest.current=quotaRequest;
    run(tr("Đang cập nhật…"),()=>call("overview"));
  },[quotaRequest,busy,edit,confirm,blocked]);

  useEffect(() => {
    if (focus) {
      if (tools.current) tools.current.open = true;
      box.current?.scrollIntoView({ behavior: "smooth", block: "start" });
    }
  }, [focus]);

  useEffect(() => {
    if (busy || hidden || setup?.stage !== "ready" || handled.current === setup) return;
    handled.current = setup;
    if (missing) refresh(true);
  }, [busy, hidden, setup, missing]);

  async function openDesktop() {
    queuedChrome.current = null;
    try {
      await invoke("launch");
      if (data.desktop_found && !data.active) {
        watch(Date.now() + 180000);
        if (missing && !pending) prepare();
      }
    } catch (e) {
      fail(String(e));
    }
  }

  useEffect(() => {
    if (wasHidden.current && !hidden) pendingProbe.current = true;
    wasHidden.current = hidden;
    if (data.active && watchDesktop) {
      watch(0);
      return;
    }
    if (!data.desktop_found || busy || hidden || agyExternalGateway) return;
    const returned = pendingProbe.current;
    pendingProbe.current = false;
    let cancelled = false;
    let probing = false;
    let timer;
    async function checkDesktop() {
      if (probing || cancelled) return;
      clearTimeout(timer);
      if (watchDesktop && Date.now() >= watchDesktop) {
        watch(0);
        return;
      }
      probing = true;
      try {
        const { active, hint } = await invoke("desktop_status");
        if (cancelled) return;
        setDesktopHint(hint || "");
        if (active !== null && (missing || active !== data.active)) {
          if (active) watch(0);
          refresh();
          return;
        }
      } catch (e) {
        if (cancelled) return;
        watch(0);
        fail(String(e));
        return;
      } finally {
        probing = false;
      }
      if (watchDesktop) timer = setTimeout(checkDesktop, 5000);
    }
    if (returned || watchDesktop) timer = setTimeout(checkDesktop, returned ? 0 : 1500);
    window.addEventListener("focus", checkDesktop);
    return () => {
      cancelled = true;
      clearTimeout(timer);
      window.removeEventListener("focus", checkDesktop);
    };
  }, [watchDesktop, busy, hidden, data.active, data.desktop_found, missing, agyExternalGateway]);

  async function link(email = "") {
    await run(tr("Đọc danh sách hồ sơ…"), async () => {
      const list = await invoke("chrome_profiles");
      if (!list.length) throw tr("Hãy tạo hồ sơ trong Chrome trước.");
      setProfiles(list);
      const existingCard = email
        ? data.list.find((c) => c.email.toLowerCase() === email.toLowerCase())
        : null;
      const match =
        (existingCard?.profile &&
          list.find((p) => p.id === existingCard.profile)) ||
        list.find((p) => p.email?.toLowerCase() === email.toLowerCase()) ||
        list[0];
      form({ id: match.id, email: email || match.email || "", fixed: !!email });
    });
  }

  const submit = () =>
    run(tr("Đang lưu…"), async () => {
      await call("link", edit.email, edit.id);
      form(null);
    });

  function loginTarget(target) {
    watch(0);
    const update = ({ stage, percent }) => {
      const text = tr(loginStages[stage]);
      wait(text);
      setLogin({ text, percent, profile: target.profile });
    };
    run(tr(loginStages.checking), async () => {
      let expected = data.active;
      if (missing) {
        queuedChrome.current = target;
        wait(tr("Đang chuẩn bị đăng nhập Chrome…") + " · " + target.profile);
        try {
          if (!(await prepare()) || queuedChrome.current !== target) return;
          const verified = await call();
          if (queuedChrome.current !== target) return;
          if (verified.notice) throw verified.notice;
          expected = verified.active;
        } finally {
          queuedChrome.current = null;
        }
      }
      update({ stage: "checking" });
      const result = await switchAccount(target, expected, update).finally(
        () => setLogin(null),
      );
      if (result.state) publish(result.state);
      if (result.message) say(result.message);
      if (!result.ok) throw result.error;
    });
  }

  function quickSwitch(card) {
    watch(0);
    const title = data.cli_found === false
      ? tr("Đang cài Antigravity CLI và chuyển phiên…")
      : `${tr("Đang chuyển sang")} ${card.email}…`;
    run(title, async () => {
      const res = await call("quick_switch", card.email, "");
      say(res.notice || `${tr("Đã chuyển sang")} ${card.email}.`);
    });
  }

  async function handleSwitchClick(card) {
    if (card.has_snapshot) {
      quickSwitch(card);
      return;
    }
    if (running.current || switchPendingRef.current) return;
    switchPendingRef.current = true;
    try {
      // Re-read saved state before opening Chrome so stale UI or read errors never trigger unnecessary re-login (BUG-33).
      const resolved = await resolveGoogleSwitchAction(card, () =>
        invoke("google_accounts", {
          op: "read",
          email: "",
          profile: "",
          subscription: null,
          expected: null,
          hotSwitch: false,
        }),
      );
      if (resolved.fresh) publish(resolved.fresh);
      if (resolved.action === "switch") {
        quickSwitch(resolved.card);
      } else if (resolved.action === "login") {
        loginTarget(resolved.target);
      } else if (resolved.action === "link") {
        link(resolved.email);
      } else if (resolved.action === "error") {
        fail(
          resolved.error ||
            tr("Không kiểm tra được trạng thái tài khoản lúc này. Hãy thử lại."),
        );
      } else {
        fail(tr("Tài khoản này chưa có trong danh sách hiện tại."));
      }
    } finally {
      switchPendingRef.current = false;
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
              title={privacy ? "" : data.active || signedOut}
            >
              {data.active ? (
                <>
                  <span className="dot" />
                  <Check /> {privacy ? "••••••" : data.active}
                </>
              ) : (
                signedOut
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
          <button disabled={!!busy || !!edit || !!confirm} onClick={() => refresh()}>
            <RefreshCw
              className={busy === tr("Đang cập nhật…") ? "spin" : ""}
            />{" "}
            {tr("Cập nhật")}
          </button>
          <button
            disabled={!!busy && !queuedChrome.current}
            onClick={openDesktop}
          >
            {data.desktop_found && !data.active ? tr("Đăng nhập bằng Desktop") : tr("Mở Antigravity")} <ArrowUpRight />
          </button>
        </div>
      </div>
      {data.list.length > 0 && !agyExternalGateway && (
        <AutoSwitchToggle
          checked={threshold > 0}
          disabled={!!busy || !!edit || !!confirm}
          title={tr("Tự động chuyển tài khoản")}
          switchLabel={tr("Tự động chuyển tài khoản")}
          badge={threshold > 0 ? tr("Đang bật") : tr("Đang tắt")}
          subtitle={
            threshold > 0
              ? savedSnapCount < 2
                ? tr("Cần lưu phiên ít nhất 2 tài khoản để tự chuyển.")
                : `${tr("Tự làm mới 2 phút (45s khi ≤ 20%)")} · ${
                    options.hotSwitch
                      ? tr("Cho phép chuyển phiên CLI khi Antigravity đang mở nhưng không có tác vụ đang chạy hoặc đang chờ.")
                      : tr("Chuyển nền khi đã đóng Antigravity và agy")
                  }`
              : tr("Gạt bật để tự làm mới quota & gói, tự chuyển sang tài khoản còn nhiều hạn mức nhất khi rảnh.")
          }
          onChange={toggleAutoSwitch}
        >
          {threshold > 0 && (
            <label>
              <span>{tr("Khi còn")}</span>
              <select
                disabled={!!busy || !!edit || !!confirm}
                value={threshold}
                aria-label={tr("Tự chuyển khi còn")}
                onChange={(e) => {
                  const value = Number(e.target.value);
                  if (!thresholds.includes(value) || value === 0) return;
                  localStorage.setItem(thresholdKey, String(value));
                  localStorage.setItem(lastThresholdKey, String(value));
                  setThreshold(value);
                }}
              >
                {thresholds
                  .filter((value) => value > 0)
                  .map((value) => (
                    <option key={value} value={value}>
                      ≤ {value}%
                    </option>
                  ))}
              </select>
            </label>
          )}
          {threshold > 0 && savedSnapCount >= 2 && (
            <div className="agyRecoveryBar">
              {resumeHookMismatch ? (
                <>
                  <small className="warnText">
                    {tr("Hook đang trỏ bản Orbit.exe khác.")}
                  </small>
                  <button
                    type="button"
                    disabled={!!busy || resumePending}
                    onClick={() => syncResume(true, null, true)}
                  >
                    {tr("Cập nhật hook")}
                  </button>
                </>
              ) : resumeReady && resumeListening && welcomeEnabled && welcomeUncovered === 0 ? (
                <small className="okText">
                  {tr("Tự tiếp tục tác vụ & bỏ qua màn hình chào: Sẵn sàng")}
                </small>
              ) : resumeReady && resumeListening && welcomeEnabled && welcomeUncovered > 0 ? (
                <>
                  <small className="warnText">
                    {tr("Có tài khoản mới chưa xác nhận màn hình chào.")}
                  </small>
                  <button
                    type="button"
                    disabled={!!busy || resumePending}
                    onClick={() => syncResume(null, true)}
                  >
                    {tr("Cập nhật đồng ý")}
                  </button>
                </>
              ) : resumeReady && resumeListening && !welcomeEnabled ? (
                <>
                  <small>
                    {tr("Tự tiếp tục tác vụ đang bật · chưa tự bấm Continue màn hình chào")}
                  </small>
                  <button
                    type="button"
                    disabled={!!busy || resumePending}
                    onClick={() => syncResume(null, true)}
                  >
                    {tr("Bật tự bấm Continue")}
                  </button>
                </>
              ) : (
                <button
                  type="button"
                  disabled={!!busy || resumePending}
                  onClick={() => {
                    if (!options.hotSwitch) change("hotSwitch", true);
                    syncResume(true, null);
                  }}
                >
                  {tr("Bật tự tiếp tục tác vụ Desktop")}
                </button>
              )}
            </div>
          )}
        </AutoSwitchToggle>
      )}
      <SafeSwitch app="agy" busy={busy} />
      {!edit && !confirm && <AccountTools toolsRef={tools} data={data} busy={busy}
        resume={{ installed: resumeInstalled, hookMismatch: resumeHookMismatch, pending: resumePending, ready: resumeReady && resumeListening,
          welcome: welcomeEnabled, uncovered: welcomeUncovered, canEnableWelcome: savedSnapCount >= 2, toggle: syncResume }}
        privacy={privacy} togglePrivacy={togglePrivacy} options={options} change={change}
        switchTo={quickSwitch} action={(op,email,profile)=>run(tr("Đang cập nhật…"),()=>call(op,email,profile))}/>}
      {resumeStatus && <p role="status" className="googleStatus">{tr(resumeStatus)}
        <button type="button" className="iconMiniBtn" aria-label={tr("Đóng")} onClick={() => setResumeStatus("")}>
          <X size={13} />
        </button>
      </p>}
      {!privacy && desktopHint && !data.active && (
        <p className="googleStatus">{tr("Lần đăng nhập Desktop gần nhất")} · <strong>{desktopHint}</strong></p>
      )}
      {missing && pending && (
        <div className="agySetup" role="status">
          <RefreshCw size={14} className="spin" />
          <span>{tr(loginStages[setup.stage])}</span>
          {setup.percent != null && (
            <>
              <progress aria-label={tr(loginStages.download)} max={100} value={setup.percent} />
              <strong>{setup.percent}%</strong>
            </>
          )}
        </div>
      )}
      {missing && setup?.error && (
        <div className="warn">
          {tr(setup.error)} <button onClick={prepare} disabled={!!busy}>{tr("Thử lại")}</button>
        </div>
      )}
      {missing && data.desktop_found && !data.active && (
        <p className="googleStatus">
          {tr("Desktop dùng trình duyệt riêng. Chọn Thêm từ Chrome để dùng đúng hồ sơ khi CLI sẵn sàng.")}
        </p>
      )}
      {watchDesktop > 0 && !data.active && (
        <p className="googleStatus" role="status">{tr("Đang chờ xác nhận phiên Desktop…")}</p>
      )}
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
          <button
            type="button"
            onClick={() => invoke("cancel_login").catch(() => {})}
          >
            {tr("Hủy")}
          </button>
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
      {error === "Không đọc được danh sách Google. Có bản sao mã hóa." && (
        <button disabled={!!busy} onClick={()=>run(tr("Đang cập nhật…"),()=>call("repair"))}>
          {tr("Khôi phục danh sách từ bản sao và giữ tệp lỗi (không bao gồm thùng rác)")}
        </button>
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
            <button type="button" disabled={!!busy} onClick={()=>run(tr("Đang mở Chrome…"),async()=>{
              await invoke("open_chrome",{profile:edit.id});
              say(tr("Đã mở đăng nhập web. Phiên CLI vẫn giữ nguyên."));
            })}>{tr("Chỉ mở web")}</button>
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
          <b>{privacy ? "••••••" : confirm.email}</b>
          <p>{tr("Có thể khôi phục trong 7 ngày.")}</p>
          <footer>
            <button disabled={!!busy} onClick={() => ask(null)}>
              {tr("Hủy")}
            </button>
            <button
              className="primary"
              disabled={!!busy}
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
              {data.list.map((card, idx) => {
                const current = card.email === data.active;
                return (
                  <section
                    key={`${card.email}-${idx}`}
                    className={"account" + (current ? " current" : "")}
                  >
                    <div className="identity">
                      <div className="profileRing">
                        <span className="profilePhoto">
                          {privacy ? "•" : card.email[0].toUpperCase()}
                          {!privacy && card.avatar && <img src={card.avatar} alt="" />}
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
                        <b title={privacy ? "" : card.display_name || card.email}>
                          {privacy ? "••••••" : card.display_name || card.email}
                        </b>
                        {!privacy && card.display_name && (
                          <small className="profileEmail" title={card.email}>
                            {card.email}
                          </small>
                        )}
                        <div className="profileDetails">
                          <AccountPlan
                            privacy={privacy}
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
                            {privacy ? "•••" : card.profile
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
                        className={card.has_snapshot ? "ghost" : ""}
                        title={
                          card.has_snapshot
                            ? tr("Chỉ dùng khi phiên hết hạn hoặc cần đổi hồ sơ Chrome")
                            : undefined
                        }
                        disabled={!!busy}
                        onClick={() => handleRelogin(card)}
                      >
                        <Chrome /> {tr("Đăng nhập lại")}
                      </button>
                      {current ? (
                        <button disabled={!!busy} onClick={() => refresh()}>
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
