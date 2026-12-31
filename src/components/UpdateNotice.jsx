import React, { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Download, X } from "lucide-react";
import { tr } from "../lib/i18n.js";

const checkInterval = 6 * 60 * 60 * 1000;

export function useUpdates() {
  const [state, setState] = useState({});
  const locked = useRef(false);
  const managed = useRef(false);
  const check = useCallback(async (manual = false) => {
    if (managed.current) {
      if (manual) setState({ store: true });
      return;
    }
    if (locked.current) return;
    locked.current = true;
    if (manual) setState({ checking: true });
    try {
      const tag = await invoke("check_update");
      if (tag && localStorage.orbitAlerts === "yes" && localStorage.orbitAlertedTag !== tag) {
        invoke("quota_status", { event: "update", left: null })
          .then(() => { localStorage.orbitAlertedTag = tag; })
          .catch(() => {});
      }
      setState(tag ? { tag } : { current: manual });
    } catch (error) {
      if (manual) setState({ error: String(error) });
      else setState((old) => ({ ...old, offline: true }));
    } finally {
      locked.current = false;
    }
  }, []);

  useEffect(() => {
    let stopped = false;
    let timer;
    invoke("finish_update").then((store) => {
      if (stopped) return;
      managed.current = store === true;
      if (!managed.current) {
        timer = setInterval(check, checkInterval);
        return check();
      }
    }).catch((error) => {
      if (!stopped) setState({ error: String(error) });
    });
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  }, [check]);

  async function install() {
    if (!state.tag || locked.current) return;
    locked.current = true;
    setState({ installing: true });
    try {
      await invoke("install_update", { tag: state.tag });
      setState({ installed: state.tag });
    } catch (error) {
      locked.current = false;
      setState({ error: String(error) });
    }
  }

  return { state, install, check, dismiss: () => setState({}) };
}

export function UpdateNotice({ updates }) {
  const { state, install, dismiss } = updates;
  let message;
  if (state.store) message = tr("Microsoft Store quản lý cập nhật cho phiên bản này.");
  else if (state.installed)
    message =
      tr("Đang khởi động lại Orbit…") +
      " " +
      state.installed;
  else if (state.error) message = tr(state.error);
  else if (state.checking) message = tr("Đang kiểm tra phiên bản…");
  else if (state.installing) message = tr("Đang cập nhật Orbit…");
  else if (state.tag)
    message = tr("Có phiên bản mới") + " · Orbit " + state.tag;
  else if (state.current) message = tr("Orbit đang ở phiên bản mới nhất.");
  else return null;

  return (
    <div className={state.error ? "warn" : "infoBanner"} role="status">
      <span style={{ flex: 1 }}>{message}</span>
      {state.tag && (
        <button className="primary" onClick={install}>
          <Download size={15} /> {tr("Cập nhật Orbit")}
        </button>
      )}
      {!state.installing && !state.checking && !state.installed && (
        <button onClick={dismiss} aria-label={tr("Đóng")}>
          <X size={14} />
        </button>
      )}
    </div>
  );
}
