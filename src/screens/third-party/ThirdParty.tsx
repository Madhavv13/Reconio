import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, Check, CheckCircle2, Play, SkipForward, X } from "lucide-react";
import { Screen } from "../../shell/Screen";
import { useRun } from "../../state/run";
import {
  asAppError, thirdPartyDecide, thirdPartyForget, thirdPartyList,
  type HostChoice, type ProviderChoice, type ProviderClass, type ThirdPartyView, type TpGroup, type TpHost,
} from "../../ipc";
import { Segmented } from "../../ui/Segmented";
import { TableWrap } from "../../ui/TableWrap";
import { announce, keepFocus } from "../../ui/a11y";
import { fmt, fmtTime } from "../../ui/format";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;
type Choice = "held" | "probe" | "skip";
type Show = "held" | "all";

const CLASS_LABEL: Record<ProviderClass, string> = {
  hosted: "Hosted service",
  cdn: "CDN",
  cloud: "Cloud infrastructure",
  unknown: "Not in the provider list",
};
const POLICY_LABEL = { ask: "Ask", probe: "Probe", skip: "Skip" } as const;

function Chain({ chain }: { chain: string[] }) {
  return (
    <span className="data">
      {chain.map((t, i) => (
        <span key={t}>
          {i > 0 && <span className="faint"> → </span>}
          {t}
        </span>
      ))}
    </span>
  );
}

function how(h: TpHost, provider: string): string {
  const who = h.decided_by && h.decided_at ? ` by ${h.decided_by} at ${fmtTime(h.decided_at)}` : "";
  switch (h.how) {
    case "remembered_host": return "Remembered, this host";
    case "remembered_provider": return `Remembered, provider ${provider}`;
    case "policy": return "Engagement policy";
    case "provider": return `Chosen for ${provider}${who}`;
    case "host": return `Chosen${who}`;
    default: return "";
  }
}

function outcome(h: TpHost): string {
  if (h.decision === "skip") return "Skipped, not probed";
  if (h.decision === "probe") return h.probed ? "Probed" : "Probe queued";
  return "Held";
}

// SCOPE-11 / J6: hosts in scope by name whose CNAME points to a third party, held before the
// probe stage until the user chooses Probe or Skip (third-party.html).
export function ThirdPartyScreen({ onPolicy, focusRemembered }: { onPolicy: () => void; focusRemembered?: boolean }) {
  const { view: run, refresh } = useRun();
  const [v, setV] = useState<ThirdPartyView | null>(null);
  const [show, setShow] = useState<Show>("held");
  const [hostChoice, setHostChoice] = useState<Record<string, Choice>>({});
  const [provChoice, setProvChoice] = useState<Record<string, Exclude<Choice, "held">>>({});
  const [remember, setRemember] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setV(await thirdPartyList());
      setError(null);
    } catch (e) {
      setError(asAppError(e).message);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load, run?.held, run?.state]);

  useEffect(() => {
    if (focusRemembered && v) document.getElementById("remembered")?.scrollIntoView();
  }, [focusRemembered, v]);

  const choiceOf = (g: TpGroup, h: TpHost): Choice => hostChoice[h.host] ?? provChoice[g.provider] ?? "held";
  const groups = (v?.groups ?? [])
    .map((g) => ({ ...g, hosts: g.hosts.filter((h) => h.decision === "held") }))
    .filter((g) => g.hosts.length > 0);
  const decided = (v?.groups ?? []).flatMap((g) => g.hosts.filter((h) => h.decision !== "held").map((h) => ({ g, h })));
  const pending = groups.flatMap((g) => g.hosts.filter((h) => choiceOf(g, h) !== "held")).length;

  const all = (g: TpGroup, d: "probe" | "skip") => {
    setProvChoice((p) => ({ ...p, [g.provider]: d }));
    setHostChoice((c) => {
      const next = { ...c };
      for (const h of g.hosts) delete next[h.host];
      return next;
    });
    announce(`${g.hosts.length} ${g.provider} host${g.hosts.length === 1 ? "" : "s"} set to ${d}.`);
  };

  const apply = async () => {
    if (busy || pending === 0) return;
    setBusy(true);
    setError(null);
    // A provider choice covers its hosts; a host choice that differs from it is sent on its own.
    const providers: ProviderChoice[] = Object.entries(provChoice).map(([provider, decision]) => ({ provider, decision }));
    const hosts: HostChoice[] = [];
    for (const g of groups) {
      for (const h of g.hosts) {
        const c = hostChoice[h.host];
        if (c && c !== "held" && c !== provChoice[g.provider]) hosts.push({ host: h.host, decision: c });
      }
    }
    try {
      const probe = await thirdPartyDecide(hosts, providers, remember);
      setHostChoice({});
      setProvChoice({});
      announce(`${fmt(pending)} decision${pending === 1 ? "" : "s"} applied. ${fmt(probe.length)} host${probe.length === 1 ? "" : "s"} will be probed${remember ? ", and the choices are remembered for this engagement" : ""}.`);
      await Promise.all([load(), refresh()]);
    } catch (e) {
      setError(asAppError(e).message);
    } finally {
      setBusy(false);
      keepFocus();
    }
  };

  const forget = async (id: number, value: string) => {
    try {
      await thirdPartyForget(id);
      announce(`Forgot the decision for ${value}.`);
      await load();
    } catch (e) {
      setError(asAppError(e).message);
    } finally {
      keepFocus();
    }
  };

  const held = v?.held ?? 0;
  const policy = v ? POLICY_LABEL[v.policy.policy] : "Ask";
  return (
    <Screen
      title="Third-party hosts"
      count={v?.run_id != null ? `Run ${v.run_id}` : undefined}
      actions={
        <>
          <Segmented
            label="Show"
            value={show}
            onChange={setShow}
            options={[
              { value: "held", label: `Held ${fmt(held)}` },
              { value: "all", label: "All" },
            ]}
          />
          <span className="spacer" />
          <label className="choice label">
            <input type="checkbox" className="check" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
            Remember for this engagement
          </label>
          <button type="button" className="btn btn-sm btn-primary" aria-disabled={pending === 0 || busy} onClick={apply}>
            <Check {...ic} />
            {pending ? `Apply ${fmt(pending)} decision${pending === 1 ? "" : "s"}` : "Apply decisions"}
          </button>
        </>
      }
    >
      <div className="page">
        {error && <div className="callout callout-err" role="alert"><span>{error}</span></div>}
        {held > 0 && (
          <div className="callout callout-warn" role="status">
            <span><AlertTriangle {...ic} /></span>
            <div className="grow">
              <div className="callout-title">{held === 1 ? "1 host points to a third party" : `${fmt(held)} hosts point to a third party`}</div>
              <div className="muted">
                They are in scope by name, but their CNAME points to a service the client may not own, so probing them sends requests to
                that provider. Check the program rules, then choose Probe or Skip. The rest of the run continues while they wait.
              </div>
            </div>
            <div className="callout-actions"><button type="button" className="btn btn-sm btn-plain" onClick={onPolicy}>Policy: {policy}</button></div>
          </div>
        )}

        {v && groups.length === 0 ? (
          <section className="panel">
            <div className="state">
              <CheckCircle2 {...ic} />
              <div className="state-title">No hosts are held</div>
              <div className="state-text">
                {v.run_id == null
                  ? "Run the pipeline first. Hosts whose CNAME points to a third party are held here before the probe stage."
                  : "Every host in this run either points to an in-scope name, a CDN, or a provider with a decision. Hosts that point to a third party are held here before the probe stage."}
              </div>
            </div>
          </section>
        ) : (
          groups.map((g, gi) => {
            const n = g.hosts.length;
            return (
              <section className="panel" aria-labelledby={`tp-g${gi}`} key={g.provider}>
                <div className="panel-head wrap-head">
                  <h2 className="panel-title" id={`tp-g${gi}`}>{g.provider}</h2>
                  <span className="tag">{CLASS_LABEL[g.class]}</span>
                  {g.out_rule && <span className="tag tag-out">Target is out of scope: {g.out_rule}</span>}
                  <span className="meta muted">{n === 1 ? "1 host" : `${fmt(n)} hosts`}</span>
                  <span className="spacer" />
                  <button type="button" className="btn btn-sm" onClick={() => all(g, "probe")}><Play {...ic} />Probe all {fmt(n)}</button>
                  <button type="button" className="btn btn-sm" onClick={() => all(g, "skip")}><SkipForward {...ic} />Skip all {fmt(n)}</button>
                </div>
                <TableWrap label={`${g.provider} hosts`}>
                  <table className="dt">
                    <thead><tr><th>Host</th><th>CNAME chain</th><th>Resolved IP</th><th style={{ width: 240 }}>Decision</th></tr></thead>
                    <tbody>
                      {g.hosts.map((h) => (
                        <tr key={h.host}>
                          <td className="data">{h.host}</td>
                          <td><Chain chain={h.chain} /></td>
                          <td className="data">{h.ips.slice(0, 2).join(", ")}{h.ips.length > 2 ? ` +${h.ips.length - 2}` : ""}</td>
                          <td>
                            <Segmented
                              label={`Decision for ${h.host}`}
                              size="sm"
                              value={choiceOf(g, h)}
                              onChange={(c) => setHostChoice((x) => ({ ...x, [h.host]: c }))}
                              options={[
                                { value: "held", label: "Held" },
                                { value: "probe", label: "Probe" },
                                { value: "skip", label: "Skip" },
                              ]}
                            />
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </TableWrap>
              </section>
            );
          })
        )}

        {show === "all" && (
          <section className="panel" aria-labelledby="tp-decided">
            <div className="panel-head"><h2 className="panel-title" id="tp-decided">Decided in this run</h2><span className="meta muted">{fmt(decided.length)} hosts</span></div>
            {decided.length ? (
              <TableWrap label="Decided in this run">
                <table className="dt">
                  <thead><tr><th>Host</th><th>Provider</th><th>CNAME chain</th><th>Decision</th><th>How</th></tr></thead>
                  <tbody>
                    {decided.map(({ g, h }) => (
                      <tr key={h.host}>
                        <td className="data">{h.host}</td>
                        <td>{g.provider}</td>
                        <td><Chain chain={h.chain} /></td>
                        <td><span className="tag">{outcome(h)}</span></td>
                        <td className="muted">{how(h, g.provider)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </TableWrap>
            ) : (
              <div className="state" style={{ padding: "var(--space-6)" }}><div className="state-text">No third-party host has been decided in this run yet.</div></div>
            )}
          </section>
        )}

        <section className="panel" id="remembered" aria-labelledby="tp-remembered">
          <div className="panel-head wrap-head">
            <h2 className="panel-title" id="tp-remembered">Remembered for this engagement</h2>
            <span className="meta muted">Applied automatically in later runs. A host choice wins over a provider choice.</span>
          </div>
          {v && v.remembered.length ? (
            <TableWrap label="Remembered decisions">
              <table className="dt">
                <thead><tr><th>Applies to</th><th>Value</th><th>Decision</th><th>Decided by</th><th>Time</th><th><span className="sr-only">Actions</span></th></tr></thead>
                <tbody>
                  {v.remembered.map((r) => (
                    <tr key={r.id}>
                      <td>{r.match_kind === "host" ? "Host" : "Provider"}</td>
                      <td className={r.match_kind === "host" ? "data" : ""}>{r.value}</td>
                      <td>{r.decision === "probe" ? "Probe" : "Skip"}</td>
                      <td className="data">{r.decided_by}</td>
                      <td className="data">{fmtTime(r.decided_at)}</td>
                      <td className="num">
                        <button type="button" className="btn btn-sm btn-plain" aria-label={`Forget ${r.value}`} onClick={() => forget(r.id, r.value)}>
                          <X {...ic} />Forget
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </TableWrap>
          ) : (
            <div className="state" style={{ padding: "var(--space-6)" }}>
              <div className="state-text">No remembered decisions. Tick Remember for this engagement when you apply a choice.</div>
            </div>
          )}
        </section>
      </div>
    </Screen>
  );
}
