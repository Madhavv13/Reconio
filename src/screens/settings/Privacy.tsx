import { useEffect, useState } from "react";
import { privacyDestinations, type DestinationView, type DestState, type Settings as S } from "../../ipc";
import { TableWrap } from "../../ui/TableWrap";
import { Panel, SetRow } from "./panel";

/** What the "When" column says. "Not set up in this build" means there is no endpoint, so the
 *  destination cannot be contacted at all, whatever the switch says (SET-08). */
function when(d: DestinationView): string {
  const states: Record<DestState, string> = {
    not_set_up: "Not set up in this build",
    off: `${d.switch} is off`,
    on: `${d.switch} is on`,
    on_request: "Only when you press the button",
    during_runs: "During runs",
  };
  return states[d.state];
}

export function useDestinations(refresh: unknown): DestinationView[] | null {
  const [list, setList] = useState<DestinationView[] | null>(null);
  useEffect(() => {
    privacyDestinations().then(setList, () => setList(null));
  }, [refresh]);
  return list;
}

// Privacy (SET-08). The destinations table comes from one table in Rust, the same one the code that
// makes a connection checks, so this list cannot drift from what Reconio does.
export function PrivacySection({ s, save }: { s: S; save: (n: S) => Promise<boolean> }) {
  const p = s.privacy;
  const set = (patch: Partial<S["privacy"]>) => save({ ...s, privacy: { ...p, ...patch } });
  const dests = useDestinations(p);
  const notSetUp = (id: string) => dests?.find((d) => d.id === id)?.state === "not_set_up";
  return (
    <Panel title="Privacy">
      <SetRow title="Check for updates" hint={`On launch and every 24 hours. Release notes are shown before anything installs.${notSetUp("update_check") ? " Not set up in this build: there is no update service yet, so nothing is contacted." : ""}`}>
        <input type="checkbox" className="switch" checked={p.check_for_updates} onChange={(e) => set({ check_for_updates: e.target.checked })} aria-label="Check for updates" />
      </SetRow>
      <SetRow title="Send crash reports" hint={`Off by default. Reports never contain keys, hosts or results.${notSetUp("crash_reports") ? " Not set up in this build: crashes are written to a local file and nothing is sent." : ""}`}>
        <input type="checkbox" className="switch" checked={p.send_crash_reports} onChange={(e) => set({ send_crash_reports: e.target.checked })} aria-label="Send crash reports" />
      </SetRow>
      <SetRow title="Send anonymous usage statistics" hint={`Off by default.${notSetUp("usage_statistics") ? " Not set up in this build: nothing is collected or sent." : ""}`}>
        <input type="checkbox" className="switch" checked={p.send_usage_statistics} onChange={(e) => set({ send_usage_statistics: e.target.checked })} aria-label="Send anonymous usage statistics" />
      </SetRow>
      <div className="panel-body stack" style={{ borderTop: "1px solid var(--line-1)" }}>
        <span className="section">Network destinations other than recon traffic</span>
        <TableWrap label="Network destinations">
          <table className="dt compact">
            <thead><tr><th>Destination</th><th>Why, and what is sent</th><th>When</th></tr></thead>
            <tbody>
              {dests?.map((d) => (
                <tr key={d.id}>
                  <td><span className="body-strong">{d.name}</span>{d.host && <><br /><span className="data-sm muted">{d.host}</span></>}</td>
                  <td>{d.purpose}<br /><span className="muted">Sends: {d.sends}</span></td>
                  <td>{when(d)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </TableWrap>
        <p className="meta faint">The bundled tools are always run with <span className="mono">-duc</span> (disable update check), so subfinder, dnsx and httpx contact no update server. Their recon traffic goes only to the targets in scope, the resolvers in your list and the passive sources you enable.</p>
        <p className="meta faint">Target data and results never leave this computer, except as the recon itself requires.</p>
      </div>
    </Panel>
  );
}
