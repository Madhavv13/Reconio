import { useEffect, useRef, useState, type CSSProperties } from "react";
import { Activity, AlertCircle, AlertTriangle, ArrowRight, Check, History, Play } from "lucide-react";
import { Screen } from "../../shell/Screen";
import { useRun } from "../../state/run";
import { asAppError, isActiveRun, runProfiles, scopeList, type ProfileView, type RunView, type ScopeView } from "../../ipc";
import { Segmented } from "../../ui/Segmented";
import { TableWrap } from "../../ui/TableWrap";
import { fmt, fmtTime } from "../../ui/format";
import { LogPanel } from "./LogPanel";
import { Funnel, PROFILE_LABEL, STAGE_NAME, StageCard, fmtClock, fmtDur, funnelOf, stageOf, useNow } from "./parts";
import { FailedChunkBanner, StateBanner, stoppedStage } from "./RunBanners";
import { useTools } from "../settings/useTools";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

type Nav = {
  onEditScope: () => void; onCustomize: () => void; onDetails: (id: number) => void; onThirdParty: () => void;
  /** Counts the times a start was refused somewhere else in the app: the error here takes focus. */
  focusError?: number;
};

const STATE_WORD: Record<string, string> = {
  completed: "Completed",
  stopped: "Stopped",
  failed: "Failed",
  interrupted: "Interrupted",
  running: "Running",
  stopping: "Stopping",
  queued: "Queued",
  paused: "Paused",
  pausing: "Pausing",
};

function summaryNote(v: RunView, running: boolean): string {
  const parts: string[] = [];
  if (!running) parts.push(`Run ${v.run_id} used the ${PROFILE_LABEL[v.profile]} profile.`);
  if (v.wildcard) parts.push(`${fmt(v.wildcard)} wildcard answer${v.wildcard === 1 ? " is" : "s are"} hidden and not probed.`);
  const dropped = v.stages.reduce((n, s) => n + s.drop_count, 0);
  parts.push(`${fmt(dropped)} item${dropped === 1 ? " was" : "s were"} dropped by scope.`);
  if (v.held) parts.push(`${fmt(v.held)} host${v.held === 1 ? " points" : "s point"} to a third party and ${v.held === 1 ? "is" : "are"} held for review.`);
  if (v.profile === "passive") parts.push("Passive only sends no HTTP request, so Live stays empty.");
  else if (running) {
    const p = stageOf(v, "probe");
    if (p.state === "running" && p.total_known && p.chunks_total) parts.push(`Probe is ${Math.round((p.chunks_done / p.chunks_total) * 100)}% done, so Live keeps growing.`);
    else if (p.state !== "done") parts.push("Live grows as the probe stage gets responses.");
  }
  return parts.join(" ");
}

// While a run is going: results so far, the four stage cards and the live log (pipeline-running).
function RunningView({ v, onDetails }: { v: RunView; onDetails: (id: number) => void }) {
  const now = useNow(1000);
  const f = funnelOf(v);
  const started = v.started_at ?? now;
  const where = STAGE_NAME[stoppedStage(v)].toLowerCase();
  const meta =
    v.state === "interrupted" ? `Interrupted, Reconio exited during the ${where} stage` :
    v.state === "paused" ? `Paused during the ${where} stage` :
    v.state === "queued" ? `${PROFILE_LABEL[v.profile]} profile, waiting for a free slot` :
    `${PROFILE_LABEL[v.profile]} profile, started ${fmtClock(started)}, ${fmtDur(now - started)} elapsed${v.state === "stopping" ? ", stopping" : v.state === "pausing" ? ", pausing" : ""}`;
  const waiting = v.state === "interrupted" || v.state === "paused";
  return (
    <Screen
      title="Pipeline"
      count={`Run ${v.run_id}`}
      meta={meta}
      actions={<button type="button" className="btn btn-sm" onClick={() => onDetails(v.run_id)}><History {...ic} />Run details</button>}
    >
      <div className="page">
        <StateBanner v={v} />
        <FailedChunkBanner v={v} />
        <section className="panel" aria-labelledby="so-far">
          <div className="panel-head"><h2 className="panel-title" id="so-far">{waiting ? "Results kept" : "Results so far"}</h2></div>
          <Funnel {...f} note={waiting ? "Counts are from the last committed chunk. Repeated output after Resume is removed by deduplication." : summaryNote(v, true)} />
        </section>
        <div className="stage-grid" style={{ "--n": 4 } as CSSProperties}>
          {v.stages.map((s) => <StageCard key={s.stage} s={s} v={v} now={now} />)}
        </div>
        <LogPanel runId={v.run_id} />
      </div>
    </Screen>
  );
}

function RootRow({ root, view }: { root: string; view: ScopeView }) {
  const rule = view.rules.find((r) => r.effect === "in" && (r.normalized === root || r.normalized === `*.${root}`));
  return (
    <div className="scope-row" style={{ borderBottom: 0 }}>
      <span className="data grow">{root}</span>
      <span className="row meta" style={{ gap: 6, color: "var(--text-2)" }}>
        <span style={{ color: "var(--success)" }}><Check {...ic} /></span>
        In scope{rule ? <>, rule <span className="mono">{rule.normalized}</span></> : null}
      </span>
    </div>
  );
}

// No run going: pick a profile and start (pipeline.html), the last run and the history.
function IdleView({ onEditScope, onCustomize, onDetails, onThirdParty, focusError }: Nav) {
  const { view: last, history, profile, setProfile, starting, startError: error, startPicked } = useRun();
  const [profiles, setProfiles] = useState<ProfileView[] | null>(null);
  const [scope, setScope] = useState<ScopeView | null>(null);
  const [scopeError, setScopeError] = useState<string | null>(null);
  // ONB-02: the run button stays disabled until every tool passes the tool check.
  const { block: toolBlock } = useTools();

  useEffect(() => {
    runProfiles().then(setProfiles).catch(() => {});
    scopeList().then(setScope).catch((e) => setScopeError(asAppError(e).message));
  }, []);

  const blocked = !!scope?.block;
  const shownError = error ?? scopeError;

  // M6: a start refused from another screen (Ctrl+Enter, the palette) lands here, and the reason
  // takes focus. The scope and tool callouts load a moment after the screen, so wait for one.
  const handled = useRef(0);
  useEffect(() => {
    if (!focusError || handled.current === focusError) return;
    const el = document.querySelector<HTMLElement>("[data-run-alert]");
    if (!el) return;
    handled.current = focusError;
    el.focus();
  }, [focusError, scope, toolBlock, shownError]);
  // Ctrl+Enter and the palette's Run full pipeline start the same run through the shell's
  // command (NAV-03); the button does it here. The core checks scope and the tools again.
  const go = () => {
    if (!starting && !blocked && scope && !toolBlock) void startPicked();
  };

  const p = profiles?.find((x) => x.name === profile);
  const disabled = starting || blocked || !scope || !!toolBlock;
  return (
    <Screen title="Pipeline" meta="Ready. No run is active in this engagement.">
      <div className="page">
        {last && last.failed_chunks.length > 0 && <FailedChunkBanner v={last} />}
        {last && last.held > 0 && (
          <div className="callout callout-warn banner" role="status">
            <span><AlertTriangle {...ic} /></span>
            <div className="grow">
              <div className="callout-title">{last.held === 1 ? "1 host points" : `${fmt(last.held)} hosts point`} to a third party</div>
              <div className="muted">Run {last.run_id} held {last.held === 1 ? "it" : "them"} before the probe stage. Choose Probe to probe only {last.held === 1 ? "that host" : "those hosts"} as part of the same run, or Skip.</div>
            </div>
            <div className="callout-actions"><button type="button" className="btn btn-sm" onClick={onThirdParty}>Review</button></div>
          </div>
        )}
        <div className="cols-side">
          <section className="panel" aria-labelledby="new-run">
            <div className="panel-head"><h2 className="panel-title" id="new-run">New run</h2></div>
            <div className="panel-body stack" style={{ gap: "var(--space-5)" }}>
              <div className="field">
                <span className="field-label" id="profile-label">Profile</span>
                <div>
                  <Segmented
                    label="Profile"
                    value={profile}
                    onChange={setProfile}
                    options={[
                      { value: "default", label: "Default" },
                      { value: "passive", label: "Passive only" },
                      { value: "thorough", label: "Thorough" },
                    ]}
                  />
                </div>
                <span className="field-hint">{p?.hint ?? ""}</span>
              </div>
              <div className="field">
                <span className="field-label">Root domains</span>
                <div className="well" style={{ padding: 0 }}>
                  {scope?.roots.length ? (
                    scope.roots.map((r) => <RootRow key={r} root={r} view={scope} />)
                  ) : (
                    <div className="scope-row" style={{ borderBottom: 0 }}><span className="meta muted">{scope ? "No root domain in scope. Add a domain rule in Scope, then come back to run." : "Loading root domains"}</span></div>
                  )}
                </div>
                <span className="field-hint">Every root domain must pass scope check 1. Change roots in Scope.</span>
              </div>
              {scope?.block && (
                <div className="callout callout-err" role="alert" tabIndex={-1} data-run-alert>
                  <span><AlertCircle {...ic} /></span>
                  <div className="grow">
                    <div className="callout-title">The run cannot start</div>
                    <div className="muted">{scope.block.message}</div>
                  </div>
                  <div className="callout-actions"><button type="button" className="btn btn-sm" onClick={onEditScope}>Edit scope</button></div>
                </div>
              )}
              {toolBlock && !scope?.block && (
                <div className="callout callout-err" role="alert" tabIndex={-1} data-run-alert>
                  <span><AlertCircle {...ic} /></span>
                  <div className="grow">
                    <div className="callout-title">The run cannot start: the tool check failed</div>
                    <div className="muted">{toolBlock}</div>
                  </div>
                  <div className="callout-actions"><button type="button" className="btn btn-sm" onClick={onCustomize}>Open Settings</button></div>
                </div>
              )}
              {shownError && !scope?.block && (
                <div className="callout callout-err" role="alert" tabIndex={-1} data-run-alert>
                  <span><AlertCircle {...ic} /></span>
                  <div className="grow">
                    <div className="callout-title">The run cannot start</div>
                    <div className="muted">{shownError}</div>
                  </div>
                </div>
              )}
              <div className="row wrap">
                <button
                  type="button"
                  className="btn btn-primary btn-lg"
                  aria-disabled={disabled}
                  onClick={go}
                  aria-keyshortcuts="Control+Enter"
                >
                  <Play {...ic} />
                  {starting ? "Starting" : "Run full pipeline"}
                </button>
                <button type="button" className="btn btn-lg btn-plain" onClick={onCustomize}>Customize profile</button>
                <span className="spacer" />
                <span className="meta muted" aria-hidden="true"><span className="kbd">Ctrl</span> <span className="kbd">Enter</span></span>
              </div>
            </div>
          </section>
          <section className="panel" aria-labelledby="profile-settings">
            <div className="panel-head"><h2 className="panel-title" id="profile-settings">Profile settings</h2></div>
            <div className="panel-body">
              <dl className="kv">
                {p?.kv.map(([k, val]) => (
                  <div key={k} style={{ display: "contents" }}>
                    <dt>{k}</dt>
                    <dd>{val}</dd>
                  </div>
                ))}
              </dl>
            </div>
          </section>
        </div>

        <section className="panel" aria-labelledby="last-run">
          <div className="panel-head">
            <h2 className="panel-title" id="last-run">Last run</h2>
            {last && (
              <span className="meta muted">
                Run {last.run_id}, {STATE_WORD[last.state]?.toLowerCase() ?? last.state}
                {last.ended_at ? ` ${fmtTime(last.ended_at)}` : ""}
                {last.started_at && last.ended_at ? `, ${fmtDur(last.ended_at - last.started_at)}` : ""}
              </span>
            )}
            {last && (
              <>
                <span className="spacer" />
                <button type="button" className="btn btn-sm btn-plain" onClick={() => onDetails(last.run_id)}>Run details<ArrowRight {...ic} /></button>
              </>
            )}
          </div>
          {last ? (
            <Funnel {...funnelOf(last)} note={summaryNote(last, false)} />
          ) : (
            <div className="state">
              <Activity {...ic} />
              <div className="state-title">No runs yet</div>
              <div className="state-text">Pick a profile and press Run full pipeline. The stages, counts and log show here while the run continues.</div>
            </div>
          )}
        </section>

        <section className="panel" aria-labelledby="history">
          <div className="panel-head"><h2 className="panel-title" id="history">Run history</h2></div>
          {history && history.length > 0 ? (
            <TableWrap label="Run history">
              <table className="dt">
                <thead>
                  <tr>
                    <th>Run</th><th>Profile</th><th>Started</th><th>Duration</th><th>Result</th>
                    <th className="num">Found</th><th className="num">Resolved</th><th className="num">Live</th><th className="num">Dropped</th>
                  </tr>
                </thead>
                <tbody>
                  {history.map((r) => (
                    <tr key={r.run_id}>
                      <td>Run {r.run_id}</td>
                      <td>{PROFILE_LABEL[r.profile]}</td>
                      <td className="data">{r.started_at ? fmtTime(r.started_at) : "–"}</td>
                      <td className="data">{r.started_at && r.ended_at ? fmtDur(r.ended_at - r.started_at) : "–"}</td>
                      <td>{STATE_WORD[r.state] ?? r.state}</td>
                      <td className="num">{fmt(r.found)}</td>
                      <td className="num">{fmt(r.resolved)}</td>
                      <td className="num">{r.probed ? fmt(r.live) : "–"}</td>
                      <td className="num">{fmt(r.dropped)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </TableWrap>
          ) : (
            <div className="state" style={{ padding: "var(--space-6)" }}>
              <div className="state-text">Nothing has run in this engagement yet. Finished, stopped and interrupted runs are listed here, so start one above.</div>
            </div>
          )}
        </section>
      </div>
    </Screen>
  );
}

export function PipelineScreen(nav: Nav) {
  const { view } = useRun();
  return isActiveRun(view) ? <RunningView v={view!} onDetails={nav.onDetails} /> : <IdleView {...nav} />;
}
