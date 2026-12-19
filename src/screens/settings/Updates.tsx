import { useEffect, useState } from "react";
import { Info, RefreshCw } from "lucide-react";
import { asAppError, updateCheck, updateInstall, updateStatus, type Settings as S, type UpdateStatus } from "../../ipc";
import { announce } from "../../ui/a11y";
import { Panel, SetRow } from "./panel";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

// Updates (UPD-01, UPD-03). Groundwork only: no update service or signing key exists yet, so the
// status says "not set up in this build" and the check is refused. When they exist, this panel shows
// the available version and its release notes, and installs only while no run is active.
export function UpdatesPanel({ s, save }: { s: S; save: (n: S) => Promise<boolean> }) {
  const [st, setSt] = useState<UpdateStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const on = s.privacy.check_for_updates;

  useEffect(() => {
    updateStatus().then(setSt, (e) => setError(asAppError(e).message));
  }, [on]);

  const run = async (what: "check" | "install") => {
    setBusy(true);
    setError(null);
    try {
      if (what === "check") {
        const next = await updateCheck();
        setSt(next);
        announce(next.message);
      } else {
        await updateInstall();
      }
    } catch (e) {
      setError(asAppError(e).message);
    } finally {
      setBusy(false);
    }
  };

  const notSetUp = st?.state === "not_configured";
  const canCheck = !!st && st.state !== "not_configured" && st.state !== "off";

  return (
    <Panel title="Updates">
      <div className="panel-body stack">
        {notSetUp ? (
          <div className="callout" role="status"><Info {...ic} /><div><div className="callout-title">Updates are not set up in this build</div><div className="muted">{st?.message} Reconio makes no connection to check for one.</div></div></div>
        ) : (
          st && <p className="meta muted" role="status">{st.message}</p>
        )}
        {error && <span className="field-error" role="alert">{error}</span>}
        {st?.available_version && (
          <div className="stack" style={{ gap: "var(--space-2)" }}>
            <span className="body-strong">Version {st.available_version} is available</span>
            {st.notes && <div className="well" style={{ whiteSpace: "pre-wrap" }}>{st.notes}</div>}
            {st.run_active && <span className="meta muted">A run is active. The update waits until it ends or you stop it.</span>}
          </div>
        )}
      </div>
      <SetRow title="Check for updates" hint="On launch and every 24 hours, when an update service exists. The same switch as in Privacy.">
        <input type="checkbox" className="switch" checked={on} onChange={(e) => save({ ...s, privacy: { ...s.privacy, check_for_updates: e.target.checked } })} aria-label="Check for updates, in Updates" />
      </SetRow>
      <div className="panel-body row">
        <button type="button" className="btn" onClick={() => canCheck && !busy && run("check")} aria-disabled={!canCheck || busy || undefined}><RefreshCw {...ic} />Check now</button>
        {st?.available_version && (
          <button type="button" className="btn btn-primary" onClick={() => !busy && !st.run_active && run("install")} aria-disabled={busy || st.run_active || undefined}>Install and restart</button>
        )}
        {!notSetUp && st?.state === "off" && <span className="meta muted">Turn on Check for updates first.</span>}
      </div>
    </Panel>
  );
}
