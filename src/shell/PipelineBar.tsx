import { useLayoutEffect, useRef, useState } from "react";
import gsap from "gsap";
import { AlertCircle, AlertTriangle, Ban, Check, Pause, Play, RotateCcw, Square } from "lucide-react";
import { useRun } from "../state/run";
import { asAppError, isActiveRun, type RunView, type StageView } from "../ipc";
import { Dialog } from "../ui/Dialog";
import { announce, keepFocus } from "../ui/a11y";
import { fmt } from "../ui/format";
import { Progress, STAGE_NAME, stageOf, stageProgress } from "../screens/pipeline/parts";
import { DiscardDialog, stoppedStage } from "../screens/pipeline/RunBanners";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;
const reduced = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

/** The stage the run is working on: the last one that is running, else the last one started. */
function currentStage(v: RunView): StageView {
  const shown = v.stages.filter((s) => s.stage !== "bruteforce" && s.state !== "skipped");
  return [...shown].reverse().find((s) => s.state === "running") ?? [...shown].reverse().find((s) => s.state !== "pending") ?? shown[0];
}

function StopDialog({ v, onClose }: { v: RunView; onClose: () => void }) {
  const { stop } = useRun();
  const [error, setError] = useState<string | null>(null);
  const found = stageOf(v, "enumerate").out_count;
  const resolved = stageOf(v, "resolve").out_count;
  const live = stageOf(v, "probe").out_count;
  const kept = found + resolved + live;
  const doStop = async () => {
    try {
      await stop();
      announce(`Stopping run ${v.run_id}. ${fmt(kept)} results are kept.`);
      onClose();
    } catch (e) {
      setError(asAppError(e).message);
    }
  };
  return (
    <Dialog
      title={`Stop run ${v.run_id}`}
      alert
      onClose={onClose}
      actions={
        <>
          <button type="button" className="btn" onClick={onClose}>Keep running</button>
          <button type="button" className="btn btn-danger" onClick={doStop}><Square {...ic} />Stop run</button>
        </>
      }
    >
      <p className="dialog-text">Stop run. {fmt(kept)} results are kept. Unfinished chunks are not run, and tool processes end at once.</p>
      <div className="well">
        <dl className="kv">
          <dt>Subdomains</dt><dd>{fmt(found)}</dd>
          <dt>Resolved</dt><dd>{fmt(resolved)}</dd>
          <dt>Live hosts</dt><dd>{v.profile === "passive" ? "Not probed" : fmt(live)}</dd>
        </dl>
      </div>
      {error && <p className="field-error" role="alert">{error}</p>}
    </Dialog>
  );
}

// The floating pipeline bar (design system: pipebar): each stage with its count, the current
// stage's progress, the drop count and the run's actions. Shown on every screen while a run is
// going, paused, interrupted or queued.
export type RunDialog = null | "stop" | "discard";

// The Stop and Discard dialogs are owned by the shell, so that the palette's Stop run opens the
// same confirmation as the Stop button (RUN-05).
export function PipelineBar({ onDropped, onThirdParty, dialog, setDialog }: { onDropped: () => void; onThirdParty: () => void; dialog: RunDialog; setDialog: (d: RunDialog) => void }) {
  const { view, pause, resume, stop } = useRun();
  const [busy, setBusy] = useState(false);
  const stages = useRef<HTMLDivElement>(null);
  const thumb = useRef<HTMLSpanElement>(null);
  const placed = useRef(false);
  const waiting = view?.state === "paused" || view?.state === "interrupted";
  const cur = view && isActiveRun(view) ? (waiting ? stageOf(view, stoppedStage(view)) : currentStage(view)) : null;

  useLayoutEffect(() => {
    const el = stages.current?.querySelector<HTMLElement>('[aria-current="step"]');
    if (!el || !thumb.current) return;
    const to = { x: el.offsetLeft, width: el.offsetWidth };
    if (!placed.current || reduced()) gsap.set(thumb.current, to);
    else gsap.to(thumb.current, { ...to, duration: 0.34, ease: "expo.out" });
    placed.current = true;
  }, [cur?.stage, cur?.out_count, view?.state]);

  if (!view || !cur) return null;
  const act = async (f: () => Promise<void>, done: string) => {
    if (busy) return;
    setBusy(true);
    try {
      await f();
      announce(done);
    } catch (e) {
      announce(asAppError(e).message);
    } finally {
      setBusy(false);
      keepFocus();
    }
  };
  const shown = view.stages.filter((s) => s.stage !== "bruteforce" && s.state !== "skipped");
  const p = stageProgress(cur);
  const dropped = view.stages.reduce((n, s) => n + s.drop_count, 0);
  const st = view.state;
  const settling = st === "stopping" || st === "pausing";
  const name = STAGE_NAME[cur.stage];
  const done = cur.chunks_total ? cur.chunks_done / cur.chunks_total : null;
  // Short, as in the mockup: "Probe, chunk 7 of 10", "Paused, probe", "Interrupted, probe".
  const meterText =
    st === "stopping" ? "Stopping" :
    st === "pausing" ? "Pausing" :
    st === "queued" ? `Queued, position ${view.queue_position ?? 1}` :
    st === "paused" ? `Paused, ${name.toLowerCase()}` :
    st === "interrupted" ? `Interrupted, ${name.toLowerCase()}` :
    cur.stage === "enumerate" ? `Enumerate, ${fmt(cur.chunks_done)} of ${fmt(cur.in_count)} roots` :
    cur.total_known ? `${name}, chunk ${fmt(Math.min(cur.chunks_done + (cur.state === "running" ? 1 : 0), cur.chunks_total))} of ${fmt(cur.chunks_total)}` :
    `${name}, ${fmt(cur.chunks_done)} chunks done`;
  const value = settling || st === "queued" ? null : waiting ? done : p?.value ?? null;

  // The dialogs are siblings, not children: the bar's backdrop-filter would contain a fixed scrim.
  return (
    <>
    <div className="pipebar float-bottom" role="region" aria-label="Pipeline">
      <div className="pipe-stages" ref={stages}>
        <span className="pipe-thumb" ref={thumb} />
        {shown.map((s) => {
          const current = s.stage === cur.stage && !settling && st !== "queued";
          const mark =
            s.state === "done" ? <Check {...ic} /> :
            s.state === "failed" ? <AlertCircle {...ic} /> :
            s.state === "paused" || (current && waiting) ? <Pause {...ic} /> :
            current ? <span className="live" aria-hidden="true" /> : null;
          return (
            <span key={s.stage} className="pipe-stage" data-state={current && waiting ? "paused" : s.state} aria-current={current ? "step" : undefined}>
              {mark}
              {STAGE_NAME[s.stage]} <span className="mono">{fmt(s.out_count)}</span>
              <span className="sr-only">, {s.state}</span>
            </span>
          );
        })}
      </div>
      <div className="pipe-meter">
        <div className="pipe-count">
          <span>{meterText}</span>
          {value != null && <span>{Math.round(value * 100)}%</span>}
        </div>
        <Progress label="Current stage progress" value={value} />
        {view.caps && <span className="meta muted pipe-caps">Program caps applied: {view.caps.line}</span>}
      </div>
      <button type="button" className="btn btn-sm btn-plain" style={{ whiteSpace: "nowrap" }} title="Dropped by scope this run" onClick={onDropped}>
        <Ban {...ic} />
        {fmt(dropped)} dropped
      </button>
      {view.held > 0 && (
        <button
          type="button"
          className="btn btn-sm"
          style={{ whiteSpace: "nowrap" }}
          title={`${view.held} hosts point to a third party and wait for your decision before the probe stage`}
          onClick={onThirdParty}
        >
          <AlertTriangle {...ic} />
          {fmt(view.held)} held, review
        </button>
      )}
      {waiting && (
        <button type="button" className="btn btn-sm" aria-disabled={busy} onClick={() => act(resume, `Run ${view.run_id} resumed.`)}>
          {st === "interrupted" ? <RotateCcw {...ic} /> : <Play {...ic} />}Resume
        </button>
      )}
      {(st === "running" || st === "pausing") && (
        <button
          type="button"
          className="btn btn-icon btn-sm"
          aria-label={`Pause run ${view.run_id}`}
          title="Pause run"
          aria-disabled={st !== "running" || busy}
          onClick={() => st === "running" && act(pause, `Pausing run ${view.run_id}. Unfinished chunks wait for Resume.`)}
        >
          <Pause {...ic} />
        </button>
      )}
      {st === "queued" ? (
        <button type="button" className="btn btn-icon btn-sm" aria-label={`Remove run ${view.run_id} from the queue`} title="Remove from queue" aria-disabled={busy} onClick={() => act(stop, `Run ${view.run_id} removed from the queue.`)}>
          <Square {...ic} />
        </button>
      ) : st !== "interrupted" && (
        <button
          type="button"
          className="btn btn-icon btn-sm"
          aria-label={`Stop run ${view.run_id}`}
          title="Stop run"
          aria-disabled={settling}
          onClick={() => !settling && setDialog(st === "paused" ? "discard" : "stop")}
        >
          <Square {...ic} />
        </button>
      )}
    </div>
    {dialog === "stop" && <StopDialog v={view} onClose={() => setDialog(null)} />}
    {dialog === "discard" && <DiscardDialog v={view} onClose={() => setDialog(null)} />}
    </>
  );
}
