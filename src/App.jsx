import { tr, locale, language, setLanguage } from "./lib/i18n.js";
import React, { useEffect, useRef, useState } from "react";
import { invoke, Channel } from "@tauri-apps/api/core";
import {
  ChartColumn,
  LayoutDashboard,
  ChevronRight,
  Coffee,
  ExternalLink,
  Moon,
  PanelBottomClose,
  Plug,
  Plus,
  RefreshCw,
  Route,
  Settings,
  ShieldCheck,
  Sun,
  Users,
  X,
} from "lucide-react";
import { APPS, APP_ORDER } from "./data/catalog.js";
import AccountPlan from "./components/AccountPlan.jsx";
import AccountsPanel from "./components/AccountsPanel.jsx";
import AppAccountsPanel from "./components/AppAccountsPanel.jsx";
import { GlobalCountdownBanner, useCodexResume } from "./components/CodexResume.jsx";
import ProviderForm from "./components/ProviderForm.jsx";
import AppView from "./views/AppView.jsx";
import RouterView from "./views/RouterView.jsx";
import WorkspaceToolsView from "./views/WorkspaceToolsView.jsx";
import UsageView from "./views/UsageView.jsx";
import QuotaDashboard from "./views/QuotaDashboard.jsx";
import SettingsView from "./views/SettingsView.jsx";
import { UpdateNotice, useUpdates } from "./components/UpdateNotice.jsx";
import { version } from "../package.json";

const channel = new Channel();

export default function App() {
  const updates = useUpdates();
  const [lang, setLang] = useState(language);
  const [dark, setDark] = useState(localStorage.orbitDark === "yes");
  const [section, setSection] = useState("app"); // app | router | tools | usage | settings
  const [appId, setAppId] = useState("agy");
  const [data, setData] = useState(null);
  const [appModes, setAppModes] = useState({});
  const [routerStatus, setRouterStatus] = useState(null);
  const [google, setGoogle] = useState(null);
  const [agyAutoEnabled, setAgyAutoEnabled] = useState(
    () => Number(localStorage.getItem("orbit.agy.switchThreshold")) > 0,
  );
  const [quotaRequest, requestQuota] = useState(0);
  const codexRefreshRef = useRef(null);
  const codexResume = useCodexResume(
    true,
    () => codexRefreshRef.current?.(),
    (status) => {
      const target = privacy ? "••••••" : status?.last_switched_to || "";
      const msg = target
        ? `${tr("Đã tự chuyển sang")} ${target} ${tr("và gửi lệnh tiếp tục cho agent.")}`
        : tr("Đã tự chuyển tài khoản và gửi lệnh tiếp tục cho agent.");
      setNote(msg);
      if (localStorage.orbitAlerts === "yes") {
        invoke("quota_status", { event: "switch", left: null }).catch(() => {});
      }
    },
  );
  const [privacy, setPrivacy] = useState(localStorage.orbitPrivacy === "yes");
  const togglePrivacy = () => {
    localStorage.orbitPrivacy = privacy ? "no" : "yes";
    setPrivacy(!privacy);
  };
  const googleProfile = google?.list?.find(
    (card) => card.email === google.active,
  );
  const [focusAccounts, setFocusAccounts] = useState(0);
  const [traySync, setTraySync] = useState(0);
  const [formBusy, setFormBusy] = useState(false);
  const loadSeq = useRef(0);
  const modalRef = useRef(null);
  const busyRef = useRef(false);
  const [quick, setQuick] = useState(null);
  const [modal, setModal] = useState(null);
  const [formDirty, setFormDirty] = useState(false);
  const [error, setError] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  modalRef.current = modal;
  busyRef.current = busy;
  const trayReady = useRef(false);

  useEffect(() => {
    document.body.classList.toggle("dark", dark);
    localStorage.orbitDark = dark ? "yes" : "no";
  }, [dark]);

  async function refreshRouter() {
    try {
      const rs = await invoke("router_status");
      setRouterStatus(rs);
      return rs;
    } catch (e) {
      setError(String(e));
      return null;
    }
  }

  async function loadApp(targetApp = appId, keepView = false) {
    const seq = ++loadSeq.current;
    if (!keepView) setData(null);
    setError("");
    try {
      const res = await invoke("manage", {
        app: targetApp,
        action: "read",
      });
      if (seq !== loadSeq.current) return null;
      setData({ ...res, app: targetApp });
      setAppModes((prev) => ({
        ...prev,
        [targetApp]: res.state?.mode || "official",
      }));
      return res;
    } catch (e) {
      if (seq === loadSeq.current) setError(String(e));
      return null;
    }
  }

  useEffect(() => {
    refreshRouter();
    // Lightweight badge scan for all apps
    APP_ORDER.forEach((id) => {
      invoke("manage", { app: id, action: "read" })
        .then((res) =>
          setAppModes((prev) => ({
            ...prev,
            [id]: res.state?.mode || "official",
          })),
        )
        .catch(() => {});
    });
    if (localStorage.getItem("orbit.codex.autoSwitch") === "yes") {
      Promise.all([
        invoke("codex_resume_status"),
        invoke("app_accounts", { app: "codex", op: "read", id: "", label: "", profile: "" }),
      ])
        .then(([st, accountsRes]) => {
          const activePhase = [
            "watching",
            "checking",
            "countdown",
            "restarting",
            "submitting",
          ].includes(st?.phase);
          const snapCount = (accountsRes?.list || []).filter((c) => c.has_snapshot).length;
          if (!activePhase && snapCount >= 2) {
            return codexResume.armAuto(true);
          }
        })
        .catch((e) => {
          setError(`${tr("Không thể khôi phục tự động chuyển tài khoản Codex:")} ${String(e)}`);
        });
    }
  }, []);

  useEffect(() => {
    loadApp(appId);
    setNote("");
  }, [appId]);

  useEffect(() => {
    if (data) {
      (trayReady.current
        ? invoke("refresh_tray", { lang })
        : invoke("connect", { channel, lang })
      )
        .then(() => {
          trayReady.current = true;
          setTraySync((n) => n + 1);
        })
        .catch((e) => setError(String(e)));
    }
  }, [data, routerStatus?.running, routerStatus?.config?.port, lang]);

  useEffect(() => {
    if (
      quick &&
      section === "app" &&
      appId === quick.app &&
      data?.app === quick.app
    ) {
      const target = quick.id;
      setQuick(null);
      preview(target, quick.app, data);
    }
  }, [quick, section, appId, data]);

  function closeModal(force = false) {
    if (!force && formBusy) return;
    if (
      !force &&
      modal?.add &&
      formDirty &&
      !window.confirm(tr("Bạn có thay đổi chưa lưu. Bỏ thay đổi và đóng?"))
    ) {
      return;
    }
    setFormDirty(false);
    setFormBusy(false);
    setModal(null);
    setError("");
  }

  useEffect(() => {
    const onKey = (e) => {
      if (e.ctrlKey && e.shiftKey && !e.repeat && !busy && !formBusy && !modal) {
        if (e.code === "KeyK") { e.preventDefault(); goAccounts(); }
        if (e.code === "KeyH") { e.preventDefault(); togglePrivacy(); }
      }
      if (e.key === "Escape" && !busy && !formBusy && modal) closeModal();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, formBusy, modal, formDirty, privacy]);

  function goAccounts() {
    if (busy || formBusy) return;
    setModal(null);
    setError("");
    setNote("");
    setSection("app");
    setAppId("agy");
    setFocusAccounts((n) => n + 1);
  }

  useEffect(() => {
    channel.onmessage = (id) => {
      if (id === "accounts") {
        goAccounts();
        return;
      }
      if (id === "router-view") {
        setModal(null);
        setSection("router");
        refreshRouter();
        return;
      }
      if (modalRef.current || busyRef.current) {
        setError(tr("Đóng hộp thoại hiện tại trước khi chuyển nhanh."));
        return;
      }
      setSection("app");
      setAppId("agy");
      setQuick({ app: "agy", id });
    };
  }, []);

  async function act(action, id, targetApp = appId, snap = data) {
    setBusy(true);
    setError("");
    try {
      const res = await invoke("manage", {
        app: targetApp,
        action,
        id,
        revision: snap?.revision,
      });
      if (action === "preview") {
        setModal({ ...res, id, targetApp, snap });
        return;
      }
      setFormDirty(false);
      setModal(null);
      if (targetApp === appId) {
        await loadApp(targetApp);
      } else {
        try {
          const fresh = await invoke("manage", {
            app: targetApp,
            action: "read",
          });
          setAppModes((prev) => ({
            ...prev,
            [targetApp]: fresh.state?.mode || "official",
          }));
        } catch {}
      }
      await refreshRouter();
      setNote(
        action === "delete"
          ? targetApp === "codex" && snap?.state?.mode === "direct"
            ? tr("Đã xóa khỏi kho. Codex vẫn dùng API. Chọn Chuyển trên thẻ tài khoản để dùng ChatGPT.")
            : tr("Đã xóa kết nối khỏi kho Orbit.")
          : id === "router" || id.startsWith("router:")
            ? `${tr("Đã trỏ")} ${APPS[targetApp].name} ${tr("về Local Router. Hãy bật Router và khởi động lại ứng dụng nếu cần.")}`
            : targetApp === "open"
              ? tr("Đã ghi cấu hình. Mở lại OpenCode để cập nhật.")
              : `${tr("Đã ghi cấu hình. Hãy thoát hẳn rồi mở lại")} ${APPS[targetApp].name} ${tr("để áp dụng.")}`,
      );
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  const preview = (id, targetApp = appId, snap = data) =>
    act("preview", id, targetApp, snap);

  async function saveProfile(profile) {
    await invoke("manage", {
      app: appId,
      action: "save",
      profile,
      revision: data?.revision,
    });
    setFormDirty(false);
    setModal(null);
    await loadApp(appId);
    await refreshRouter();
    setNote(tr("Đã lưu trong kho Orbit. Chọn kết nối bên dưới để áp dụng."));
  }

  async function applyFromRouter(targetApp, targetId) {
    setBusy(true);
    setError("");
    try {
      const snap = await invoke("manage", { app: targetApp, action: "read" });
      await act("preview", targetId, targetApp, snap);
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  }

  async function openHistoryFor(targetApp) {
    setBusy(true);
    setError("");
    try {
      const snap =
        targetApp === appId && data
          ? data
          : await invoke("manage", { app: targetApp, action: "read" });
      setModal({ history: true, targetApp, snap });
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  const activeInfo = APPS[appId];
  const modalTargetApp = modal?.targetApp || appId;
  const modalTargetInfo = APPS[modalTargetApp];
  const targetProfile = (modal?.snap?.profiles || data?.profiles)?.find(
    (p) => p.id === modal?.id,
  );

  const pageTitle =
    section === "overview" ? tr("Tổng quan hạn mức") : section === "router"
      ? tr("Bộ định tuyến cục bộ")
      : section === "tools"
        ? "MCP, Skills & Prompts"
        : section === "usage"
          ? tr("Token & chi phí")
          : section === "settings"
            ? tr("Cài đặt & Sao lưu")
            : activeInfo.title;

  const pageGroup =
    section === "overview"
      ? tr("Tổng quan")
      : section === "app"
        ? tr("Ứng dụng")
        : tr("Định tuyến & Hệ sinh thái");

  return (
    <div className={"layout" + (privacy ? " privateOrbit" : "")}>
      <aside>
        <div className="brand">
          <img src="/orbit.svg" width="34" height="34" alt="" />
          <span className="neonText">Orbit Switch</span>
        </div>

        <button className={"navItem"+(section==="overview"?" selected":"")}
          disabled={busy||!!modal} onClick={()=>{setError("");setNote("");setSection("overview");}}>
          <LayoutDashboard/>{tr("Tổng quan")}
        </button>
        <h5>{tr("ỨNG DỤNG")}</h5>
        {APP_ORDER.map((id) => {
          const item = APPS[id];
          const mode = appModes[id];
          return (
            <button
              key={id}
              className={
                "navItem" +
                (section === "app" && appId === id ? " selected" : "")
              }
              disabled={busy || !!modal}
              onClick={() => {
                setSection("app");
                setAppId(id);
                setError("");
                setNote("");
              }}
            >
              <img
                className="appLogo"
                src={
                  dark && id === "open"
                    ? "/brands/opencode-dark.svg"
                    : item.icon
                }
                width="20"
                height="20"
                alt=""
              />
              {item.name}
              <span className="navRight">
                {mode === "router" && (
                  <span
                    className="dot router"
                    title={tr("Đang dùng Local Router")}
                  />
                )}
                {mode === "direct" && (
                  <span
                    className="dot direct"
                    title={tr("Đang dùng API trực tiếp")}
                  />
                )}
              </span>
            </button>
          );
        })}

        <h5>{tr("ĐỊNH TUYẾN & HỆ SINH THÁI")}</h5>
        <button
          className={"navItem" + (section === "router" ? " selected" : "")}
          disabled={busy || !!modal}
          onClick={() => {
            setSection("router");
            setError("");
            setNote("");
            refreshRouter();
          }}
        >
          <Route />
          {tr("Bộ định tuyến")}
          {routerStatus?.running && (
            <span className="navRight">
              <span
                className="dot router pulse"
                title={tr("Local Router đang chạy")}
              />
            </span>
          )}
        </button>
        <button
          className={"navItem" + (section === "tools" ? " selected" : "")}
          disabled={busy || !!modal}
          onClick={() => {
            setSection("tools");
            setError("");
            setNote("");
          }}
        >
          <Plug />
          MCP & Skills
        </button>
        <button
          className={"navItem" + (section === "usage" ? " selected" : "")}
          disabled={busy || !!modal}
          onClick={() => {
            setSection("usage");
            setError("");
            setNote("");
            refreshRouter();
          }}
        >
          <ChartColumn />
          {tr("Token & chi phí")}
        </button>
        <button
          className={"navItem" + (section === "settings" ? " selected" : "")}
          disabled={busy || !!modal}
          onClick={() => {
            setSection("settings");
            setError("");
            setNote("");
          }}
        >
          <Settings />
          {tr("Cài đặt & Sao lưu")}
        </button>

        <div className="sideGoogle">
          <button
            className="coffeeButton"
            type="button"
            disabled={!!modal}
            title={tr("Mở trang ủng hộ Orbit Switch trên GitHub")}
            onClick={() =>
              invoke("open_support_page").catch((e) => setError(String(e)))
            }
          >
            <Coffee aria-hidden="true" />
            Buy Me a Coffee
            <ExternalLink aria-hidden="true" />
          </button>
          <button
            className="sideGoogleMain"
            title={
              google?.active
                ? tr("Xem tài khoản Google trong trang Antigravity")
                : tr("Thêm tài khoản Google từ Chrome")
            }
            disabled={busy || !!modal}
            onClick={goAccounts}
          >
            {privacy ? <Users /> : <><span className="googleAvatar profilePhoto">
              {google?.active ? google.active[0].toUpperCase() : <Users />}
              {googleProfile?.avatar && (
                <img src={googleProfile.avatar} alt="" />
              )}
            </span>
            <span className="grow">
              <span className="sideProfileName">
                <b title={google?.active || tr("Chưa đăng nhập Google")}>
                  {googleProfile?.display_name ||
                    google?.active ||
                    tr("Chưa đăng nhập Google")}
                </b>
                {googleProfile && (
                  <AccountPlan app="agy" card={googleProfile} compact />
                )}
              </span>
              <small>
                {google?.active
                  ? googleProfile?.display_name
                    ? google.active
                    : tr("Google · Đang đăng nhập")
                  : tr("Antigravity · Tài khoản")}
              </small>
            </span>
            </>}
            {privacy && <span>Orbit · {tr("Ẩn danh tính")}</span>}
            <ChevronRight className="profileArrow" aria-hidden="true" />
          </button>
        </div>

        <div className="sideFooter">
          <ShieldCheck />
          <span>Orbit</span>
          <button
            className="sideVersion"
            title={tr("Kiểm tra cập nhật")}
            aria-label={tr("Kiểm tra cập nhật")}
            disabled={!!(updates.state.installing || updates.state.checking || updates.state.installed)}
            onClick={() => updates.check(true)}
          >
            v{version}{updates.state.offline ? " !" : ""}
          </button>
        </div>
        <div className="sideCredit">
          Developed by <strong className="neonText">Duy Thiết</strong>
        </div>
      </aside>

      <main inert={!!modal}>
        <div className="wrap">
          <div className="topbar">
            <div>
              <div className="breadcrumb">
                {pageGroup} <ChevronRight size={12} />{" "}
                {section === "app" ? activeInfo.name : pageTitle}
              </div>
              <h1>{pageTitle}</h1>
            </div>
            <div className="actions">
              <button
                title={tr("Ẩn xuống khay hệ thống")}
                aria-label={tr("Ẩn xuống khay hệ thống")}
                onClick={() => invoke("hide").catch((e) => setError(String(e)))}
              >
                <PanelBottomClose />
              </button>
              <button
                title={dark ? tr("Giao diện sáng") : tr("Giao diện tối")}
                aria-label={dark ? tr("Giao diện sáng") : tr("Giao diện tối")}
                onClick={() => setDark(!dark)}
              >
                {dark ? <Sun /> : <Moon />}
              </button>
              {section === "app" && (
                <>
                  <button
                    title={tr("Đọc lại cấu hình")}
                    aria-label={tr("Đọc lại cấu hình")}
                    disabled={busy}
                    onClick={() => {
                      setNote("");
                      loadApp(appId);
                      refreshRouter();
                    }}
                  >
                    <RefreshCw />
                  </button>
                  <button
                    className="primary"
                    disabled={!data}
                    onClick={() => setModal({ add: true })}
                  >
                    <Plus /> {tr("Thêm API")}
                  </button>
                </>
              )}
            </div>
          </div>

          <UpdateNotice updates={updates} />
          <GlobalCountdownBanner
            control={codexResume}
            privacy={privacy}
            showSwitching={section !== "app" || appId !== "codex"}
          />
          {error && !modal && <div className="warn">{tr(error)}</div>}
          {note && (
            <div className="notice">
              <span>{tr(note)}</span>
              <button
                aria-label={tr("Đóng")}
                title={tr("Đóng")}
                onClick={() => setNote("")}
              >
                <X size={14} />
              </button>
            </div>
          )}

          {/* Keep AccountsPanel mounted across tabs so state never resets or re-runs CLI */}
          <div hidden={section !== "app"}>
            <AppView
              appId={appId}
              data={data}
              busy={busy}
              routerStatus={routerStatus}
              onGoAccounts={goAccounts}
              onGoRouter={() => {
                setSection("router");
                refreshRouter();
              }}
              onAdd={(vendor) => setModal({ add: true, vendor })}
              onEdit={(profile) => setModal({ add: true, edit: profile })}
              onRemove={(profile) => setModal({ remove: profile })}
              onPreview={(id) => preview(id)}
              onHistory={() =>
                setModal({ history: true, targetApp: appId, snap: data })
              }
              onDetails={() => setModal({ details: true })}
              onLaunch={() =>
                invoke("launch").catch((e) => setError(String(e)))
              }
            >
              <AccountsPanel
                quotaRequest={quotaRequest}
                traySync={traySync}
                lang={lang}
                privacy={privacy}
                togglePrivacy={togglePrivacy}
                blocked={!!modal || busy}
                onState={setGoogle}
                onAutoChange={setAgyAutoEnabled}
                focus={focusAccounts}
                hidden={section !== "app" || appId !== "agy"}
                agyExternalGateway={
                  appId === "agy"
                    ? data?.state?.official === false
                    : Boolean(appModes.agy && appModes.agy !== "official")
                }
                onResetOfficial={() => preview("official", "agy", data)}
              />
              {section === "app" && appId !== "agy" && (
                <AppAccountsPanel
                  privacy={privacy}
                  key={appId}
                  appId={appId}
                  codexResume={codexResume}
                  codexApi={appId === "codex" && data?.app === appId && data.state?.official === false}
                  onProviderReset={() => loadApp(appId, true)}
                  onRegisterRefresh={(fn) => {
                    codexRefreshRef.current = fn;
                  }}
                  onMessage={(msg) => setNote(msg)}
                />
              )}
            </AppView>
          </div>

          {section === "overview" && (
            <QuotaDashboard
              google={google}
              agyAutoEnabled={agyAutoEnabled}
              codexResume={codexResume}
              dark={dark}
              privacy={privacy}
              togglePrivacy={togglePrivacy}
              refreshGoogle={() => requestQuota((n) => n + 1)}
              open={(id) => {
                setSection("app");
                setAppId(id);
                setError("");
                setNote("");
              }}
            />
          )}
          {section === "router" && (
            <RouterView
              profiles={data?.profiles || []}
              status={routerStatus}
              onRefresh={refreshRouter}
              onApplyToApp={applyFromRouter}
              onMessage={(msg) => setNote(msg)}
            />
          )}

          {section === "tools" && (
            <WorkspaceToolsView onMessage={(msg) => setNote(msg)} />
          )}

          {section === "usage" && (
            <UsageView
              routerUsage={routerStatus?.usage || {}}
              onRefreshRouter={refreshRouter}
              onMessage={(msg) => setNote(msg)}
            />
          )}

          {section === "settings" && (
            <SettingsView
              language={lang}
              onLanguage={(value) => {
                try {
                  setLanguage(value);
                  setLang(value);
                  setNote("");
                } catch {
                  setError(tr("Không thể lưu ngôn ngữ."));
                }
              }}
              dark={dark}
              onToggleDark={() => setDark(!dark)}
              onOpenHistory={openHistoryFor}
              onImported={async () => {
                await loadApp(appId);
                await refreshRouter();
              }}
              onMessage={(msg) => setNote(msg)}
            />
          )}
        </div>
      </main>

      {modal && (
        <div className="overlay">
          <article
            className={"modal" + (modal.add ? " wide" : "")}
            role="dialog"
            aria-modal="true"
          >
            <button
              className="close ghost"
              aria-label={tr("Đóng")}
              disabled={busy || formBusy}
              onClick={() => closeModal()}
            >
              <X />
            </button>

            {modal.add ? (
              <ProviderForm
                app={appId}
                start={modal.vendor}
                edit={modal.edit}
                done={saveProfile}
                onCancel={() => closeModal()}
                onDirty={setFormDirty}
                onBusyChange={setFormBusy}
              />
            ) : modal.history ? (
              <>
                <h2>
                  {tr("Lịch sử ·")} {modalTargetInfo.name}
                </h2>
                <div style={{ marginTop: 12 }}>
                  {(modal.snap?.history || []).map(({ at, state }, i) => (
                    <button
                      key={i}
                      className="version"
                      disabled={busy}
                      onClick={() =>
                        preview("undo:" + i, modalTargetApp, modal.snap)
                      }
                    >
                      <span className="grow">
                        <b>{state?.label || tr("Cấu hình")}</b> ·{" "}
                        {state?.model || tr("Mặc định")}
                        <div className="muted">
                          {at
                            ? new Date(at).toLocaleString(locale())
                            : tr("Từ bản 0.1")}
                        </div>
                      </span>
                      <ChevronRight />
                    </button>
                  ))}
                </div>
              </>
            ) : modal.details ? (
              <>
                <h2>
                  {lang === "en"
                    ? activeInfo.title + " configuration"
                    : tr("Cấu hình") + " " + activeInfo.title}
                </h2>
                <p style={{ marginBottom: 8 }}>
                  {tr("Các tệp Orbit quản lý trên máy này:")}
                </p>
                {(data?.paths || []).map((p) => (
                  <code key={p} style={{ marginBottom: 6 }}>
                    {p.replaceAll("/", "\\")}
                  </code>
                ))}
                <p style={{ marginTop: 10 }}>
                  {tr("Các trường có thể thay đổi:")} {activeInfo.fields}.
                </p>
              </>
            ) : modal.remove ? (
              <>
                <h2>
                  {tr("Xóa")} {modal.remove.name}?
                </h2>
                <footer>
                  <button onClick={() => closeModal(true)}>{tr("Hủy")}</button>
                  <button
                    className="primary"
                    disabled={busy}
                    onClick={() => act("delete", modal.remove.id)}
                  >
                    {tr("Xóa khỏi Orbit")}
                  </button>
                </footer>
              </>
            ) : (
              <>
                <h2>
                  {modal.id.startsWith("undo")
                    ? tr("Khôi phục cấu hình")
                    : modal.id.startsWith("drop:")
                      ? tr("Gỡ") + " " + modal.id.slice(5)
                      : modal.id.startsWith("set-model:")
                        ? tr("Đặt model mặc định")
                        : tr("Xem trước thay đổi")}
                </h2>
                <p>
                  {modalTargetInfo.name} ·{" "}
                  {modal.id === "router" || modal.id.startsWith("router:")
                    ? "Orbit Local Router"
                    : targetProfile?.name || modal.state.label}{" "}
                  ·{" "}
                  {targetProfile?.model || modal.state.model || tr("Mặc định")}
                </p>
                {targetProfile && (
                  <code style={{ marginTop: 8 }}>{targetProfile.url}</code>
                )}
                {(modal.changes || []).map((c) => (
                  <code key={c.path} style={{ marginTop: 6 }}>
                    <b>{tr(c.op)}</b> · {c.path}
                  </code>
                ))}
                <footer>
                  <button onClick={() => closeModal(true)}>{tr("Hủy")}</button>
                  <button
                    disabled={busy}
                    className="primary"
                    onClick={() =>
                      act("apply", modal.id, modalTargetApp, modal.snap)
                    }
                  >
                    {tr("Xác nhận ghi")}
                  </button>
                </footer>
              </>
            )}

            {error && <div className="warn">{tr(error)}</div>}
          </article>
        </div>
      )}
    </div>
  );
}
