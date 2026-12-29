import { useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";

// Keep the installer independent of account operations and React re-renders.
export function useAntigravitySetup(enabled) {
  const [setup, setSetup] = useState(null);
  const task = useRef(null);

  function prepare() {
    if (task.current) return task.current;
    const progress = new Channel();
    progress.onmessage = setSetup;
    setSetup({ stage: "download", percent: 0 });
    task.current = invoke("prepare_agy", { progress })
      .then(() => {
        setSetup({ stage: "ready" });
        return true;
      })
      .catch((error) => {
        setSetup({ stage: "error", error: String(error) });
        return false;
      })
      .finally(() => {
        progress.onmessage = () => {};
        task.current = null;
      });
    return task.current;
  }

  useEffect(() => {
    if (enabled && !setup) prepare();
  }, [enabled, setup]);

  return { setup, prepare };
}
