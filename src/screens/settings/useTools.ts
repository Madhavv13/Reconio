import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { toolsStatus, type ToolStatus } from "../../ipc";

// The last tool check, shared: the shell reads it for Run full pipeline (palette and Ctrl+Enter),
// the Pipeline screen for its button, and a recheck in Settings updates all of them.
let shared: ToolStatus[] | null = null;
const subs = new Set<() => void>();
const subscribe = (cb: () => void) => {
  subs.add(cb);
  return () => subs.delete(cb);
};

/** The tool check (ONB-02): runs on mount and on `recheck`. */
export function useTools() {
  const status = useSyncExternalStore(subscribe, () => shared, () => shared);
  const [checking, setChecking] = useState(false);

  const recheck = useCallback(async () => {
    setChecking(true);
    try {
      shared = await toolsStatus();
      subs.forEach((cb) => cb());
    } finally {
      setChecking(false);
    }
  }, []);

  useEffect(() => {
    recheck();
  }, [recheck]);

  const failed = status?.filter((s) => s.state !== "ok") ?? [];
  /** Why a run cannot start because of the tools, or null. */
  const block = failed[0] ? (failed[0].problem ?? `${failed[0].tool} is not ready.`) : null;
  return { status, checking, recheck, failed, block, allOk: !!status && failed.length === 0 };
}
