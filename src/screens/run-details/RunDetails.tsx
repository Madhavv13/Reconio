import { useEffect, useMemo, useState } from "react";
import { ArrowLeft, Copy } from "lucide-react";
import { Screen } from "../../shell/Screen";
import { useRun } from "../../state/run";
import { asAppError, runDetails, type ChunkRow, type RunDetailsView, type Stage } from "../../ipc";
import { Segmented } from "../../ui/Segmented";
import { TableWrap } from "../../ui/TableWrap";
import { copyText } from "../../ui/clipboard";
import { fmt, fmtTime } from "../../ui/format";
import { PROFILE_LABEL, STAGE_NAME, fmtDur, useNow } from "../pipeline/parts";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

const STATE_WORD: Record<string, string> = {
  completed: "Completed", stopped: "Stopped", failed: "Failed", interrupted: "Interrupted",
  running: "Running", stopping: "Stopping", queued: "Queued", paused: "Paused", pausing: "Pausing",
};
const CHUNK_WORD: Record<string, string> = { done: "Done", failed: "Failed", pending: "Pending", running: "Running", skipped: "Skipped" };
const OUT_LABEL: Record<Stage, string> = { enumerate: "Found", bruteforce: "Found", resolve: "Resolved", probe: "Responses" };

function inputLabel(stage: Stage, roots: number): string {
  if (stage === "enumerate") return `stdin: ${fmt(roots)} root domain${roots === 1 ? "" : "s"}, one per chunk`;
  if (stage === "resolve") return "stdin: chunks of up to 1,000 hosts";
  return "stdin: chunks of up to 100 hosts";
}

function ChunkState({ c }: { c: ChunkRow }) {
  if (c.state === "failed") return <span className="status s5xx" title={c.error ?? undefined}>Failed</span>;
  return <>{CHUNK_WORD[c.state] ?? c.state}</>;
}

// RUN-11: what a run did, exactly (run-details.html): tools and versions, arguments, chunks, profile.
export function RunDetailsScreen({ runId, onRun, onBack }: { runId: number; onRun: (id: number) => void; onBack: () => void }) {
  const { history, view } = useRun();
  const [d, setD] = useState<RunDetailsView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [stage, setStage] = useState<Stage | null>(null);
  const now = useNow(5000);
  const live = view?.run_id === runId ? view : null;

  useEffect(() => {
    let off = false;
    const load = () => runDetails(runId).then((x) => !off && setD(x)).catch((e) => !off && setError(asAppError(e).message));
    load();
    // While the run goes on, chunks and counts move: refresh every few seconds.
    const t = live && ["running", "pausing", "stopping"].includes(live.state) ? setInterval(load, 3000) : undefined;
    return () => {
      off = true;
      if (t) clearInterval(t);
    };
  }, [runId, live?.state]);

  const stages = useMemo(() => {
    const s = new Set(d?.details.chunks.map((c) => c.stage));
    return (["enumerate", "resolve", "probe"] as Stage[]).filter((x) => s.has(x));
  }, [d]);
  const shown = stage && stages.includes(stage) ? stage : stages[stages.length - 1] ?? null;
  const chunks = d?.details.chunks.filter((c) => c.stage === shown) ?? [];
  const tally = (st: string) => chunks.filter((c) => c.state === st).length;

  const r = d?.details.run;
  const runState = live?.state ?? r?.state;
  const started = r?.started_at ?? null;
  const ended = live ? null : r?.ended_at ?? null;
  const roots = d?.details.chunks.filter((c) => c.stage === "enumerate").length ?? 0;
  let profileVersion = 1;
  try {
    profileVersion = JSON.parse(d?.details.profile_json ?? "{}").version ?? 1;
  } catch {
    /* keep 1 */
  }

  const copyAll = async () => {
    const text = d?.details.args.map((a) => a.command).join("\n") ?? "";
    if (!text) return;
    await copyText(text, "Arguments");
  };

  // The run going on may not be in the history list yet; it is still a choice here.
  const runOptions = [...(history ?? [])];
  if (!runOptions.some((h) => h.run_id === runId) && r) runOptions.unshift(r);
  return (
    <Screen
      title="Run details"
      actions={
        <>
          {runOptions.length > 0 && (
            <select
              className="select"
              aria-label="Run"
              value={runId}
              onChange={(e) => onRun(Number(e.target.value))}
              style={{ width: 220, height: "var(--size-control-sm)", borderRadius: "var(--radius-pill)" }}
            >
              {runOptions.map((h) => (
                <option key={h.run_id} value={h.run_id}>
                  Run {h.run_id}{h.started_at ? `, ${fmtTime(h.started_at)}` : ""}
                </option>
              ))}
            </select>
          )}
          <button type="button" className="btn btn-sm" onClick={onBack}><ArrowLeft {...ic} />Back to pipeline</button>
        </>
      }
    >
      <div className="page">
        {error && <div className="callout callout-err" role="alert"><span>{error}</span></div>}
        {d && r && (
          <>
            <div className="cols">
              <section className="panel" aria-labelledby="rd-run">
                <div className="panel-head">
                  <h2 className="panel-title" id="rd-run">Run {r.run_id}</h2>
                  <span className="tag">{STATE_WORD[runState ?? ""] ?? runState}</span>
                </div>
                <div className="panel-body">
                  <dl className="kv">
                    <dt>Engagement</dt><dd>{d.engagement}</dd>
                    <dt>Profile</dt><dd>{PROFILE_LABEL[r.profile]}, version {profileVersion}</dd>
                    <dt>Started</dt><dd>{started ? fmtTime(started) : "Not started"}</dd>
                    <dt>{ended ? "Duration" : "Elapsed"}</dt><dd>{started ? fmtDur((ended ?? now) - started) : "–"}</dd>
                    <dt>Reconio</dt><dd>{d.app_version}</dd>
                    <dt>Root domains</dt><dd>{live?.roots.join(", ") ?? `${fmt(roots)}`}</dd>
                  </dl>
                </div>
              </section>
              <section className="panel" aria-labelledby="rd-tools">
                <div className="panel-head"><h2 className="panel-title" id="rd-tools">Tools</h2></div>
                {d.details.tools.length === 0 ? (
                  <div className="state" style={{ padding: "var(--space-6)" }}>
                    <div className="state-text">No stage has started, so no tool has been used yet. The tools and their versions are listed here once the run begins.</div>
                  </div>
                ) : (
                <TableWrap label="Tools">
                  <table className="dt">
                    <thead><tr><th>Tool</th><th>Stage</th><th>Version</th><th>Binary</th><th>Status</th></tr></thead>
                    <tbody>
                      {d.details.tools.map((t) => (
                        <tr key={t.stage}>
                          <td className="data">{t.tool}</td>
                          <td>{STAGE_NAME[t.stage]}</td>
                          <td className="data">{t.version || "–"}</td>
                          <td>Bundled</td>
                          <td>Verified</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </TableWrap>
                )}
              </section>
            </div>

            <section className="panel" aria-labelledby="rd-args">
              <div className="panel-head">
                <h2 className="panel-title" id="rd-args">Exact arguments</h2>
                <span className="spacer" />
                <button type="button" className="btn btn-sm" onClick={copyAll} aria-disabled={d.details.args.length === 0}><Copy {...ic} />Copy all</button>
              </div>
              <div className="panel-body stack">
                {d.details.args.length === 0 && <p className="meta muted">No stage has started yet. The exact arguments of each tool are shown here once the run begins, so you can repeat them by hand.</p>}
                {d.details.args.map((a) => (
                  <div className="field" key={a.stage}>
                    <span className="field-label">{STAGE_NAME[a.stage]}, {a.tool}, {inputLabel(a.stage, roots)}</span>
                    <pre className="well" style={{ margin: 0, whiteSpace: "pre-wrap", wordBreak: "break-all" }}>{a.command}</pre>
                  </div>
                ))}
                <p className="meta faint">API keys go to subfinder in a temporary provider config that is deleted after the stage. They never appear in arguments or logs.</p>
              </div>
            </section>

            {d.details.caps && (
              <section className="panel" aria-labelledby="rd-caps">
                <div className="panel-head">
                  <h2 className="panel-title" id="rd-caps">Program caps</h2>
                  <span className="meta muted">Taken from the engagement's Program settings when the run started</span>
                </div>
                <div className="panel-body stack">
                  <p className="body-strong">Program caps applied: {d.details.caps.line}</p>
                  <dl className="kv">
                    <dt>httpx rate</dt><dd>{d.details.caps.rate_note}</dd>
                    {d.details.caps.headers.length > 0 && (
                      <>
                        <dt>Headers sent</dt>
                        <dd>{d.details.caps.headers.map((h, i) => <div key={i}>{h.name}: {h.value}</div>)}</dd>
                      </>
                    )}
                  </dl>
                  <p className="meta faint">Caps and headers change only the probe stage. subfinder and dnsx do not contact the target. They are not part of any export.</p>
                </div>
              </section>
            )}

            <div className="cols">
              <section className="panel" aria-labelledby="rd-chunks">
                <div className="panel-head wrap-head">
                  <h2 className="panel-title" id="rd-chunks">{shown ? `${STAGE_NAME[shown]} chunks` : "Chunks"}</h2>
                  {shown && (
                    <span className="meta muted">
                      {fmt(tally("done"))} done{tally("failed") ? `, ${fmt(tally("failed"))} failed` : ""}
                      {tally("pending") + tally("running") ? `, ${fmt(tally("pending") + tally("running"))} left` : ""}
                    </span>
                  )}
                  <span className="spacer" />
                  {stages.length > 1 && shown && (
                    <Segmented
                      label="Stage"
                      size="sm"
                      value={shown}
                      onChange={setStage}
                      options={stages.map((s) => ({ value: s, label: STAGE_NAME[s] }))}
                    />
                  )}
                </div>
                {chunks.length ? (
                  <TableWrap label={`${shown ? STAGE_NAME[shown] : ""} chunks`}>
                    <table className="dt">
                      <thead>
                        <tr>
                          <th>Chunk</th><th className="num">Hosts</th><th>State</th><th className="num">Tries</th>
                          <th className="num">{shown ? OUT_LABEL[shown] : "Out"}</th><th>Finished</th>
                        </tr>
                      </thead>
                      <tbody>
                        {chunks.map((c) => (
                          <tr key={`${c.stage}-${c.seq}`}>
                            <td className="data">{c.seq} of {chunks.length}</td>
                            <td className="num">{fmt(c.hosts)}</td>
                            <td><ChunkState c={c} /></td>
                            <td className="num">{fmt(c.attempts)}</td>
                            <td className="num">{c.state === "done" ? fmt(c.out_count) : "–"}</td>
                            <td className="data">{c.finished_at ? fmtTime(c.finished_at) : <span className="faint">–</span>}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </TableWrap>
                ) : (
                  <div className="state" style={{ padding: "var(--space-6)" }}><div className="state-text">No chunks yet.</div></div>
                )}
              </section>
              <section className="panel" aria-labelledby="rd-profile">
                <div className="panel-head"><h2 className="panel-title" id="rd-profile">Profile</h2><span className="meta muted">Saved with the run</span></div>
                <div className="panel-body"><pre className="well" style={{ margin: 0, overflow: "auto" }} tabIndex={0} aria-label="Profile JSON">{d.details.profile_json}</pre></div>
              </section>
            </div>
          </>
        )}
      </div>
    </Screen>
  );
}
