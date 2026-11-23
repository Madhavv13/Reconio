import { useLayoutEffect, useRef, useState } from "react";
import gsap from "gsap";
import { AlertCircle, Ban, Check, Pause, Square } from "lucide-react";
import { useRun } from "../state/run";
import { asAppError, isActiveRun, type RunView, type StageView } from "../ipc";
import { Dialog } from "../ui/Dialog";
import { announce } from "../ui/a11y";
import { fmt } from "../ui/format";
import { Progress, STAGE_NAME, stageOf, stageProgress } from "../screens/pipeline/parts";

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
// stage's progress, the drop count and Stop. Shown on every screen while a run is going.
export function PipelineBar() {
  const { view } = useRun();
  const [stopping, setStopping] = useState(false);
  const stages = useRef<HTMLDivElement>(null);
  const thumb = useRef<HTMLSpanElement>(null);
  const placed = useRef(false);
  const cur = view && isActiveRun(view) ? currentStage(view) : null;

  useLayoutEffect(() => {
    const el = stages.current?.querySelector<HTMLElement>('[aria-current="step"]');
    if (!el || !thumb.current) return;
    const to = { x: el.offsetLeft, width: el.offsetWidth };
    if (!placed.current || reduced()) gsap.set(thumb.current, to);
    else gsap.to(thumb.current, { ...to, duration: 0.34, ease: "expo.out" });
    placed.current = true;
  }, [cur?.stage, cur?.out_count]);

  if (!view || !cur) return null;
  const shown = view.stages.filter((s) => s.stage !== "bruteforce" && s.state !== "skipped");
  const p = stageProgress(cur);
  const dropped = view.stages.reduce((n, s) => n + s.drop_count, 0);
  const isStopping = view.state === "stopping";
  // Short, as in the mockup: "Probe, chunk 7 of 10".
  const meterText = isStopping
    ? "Stopping"
    : cur.stage === "enumerate"
      ? `Enumerate, ${fmt(cur.chunks_done)} of ${fmt(cur.in_count)} roots`
      : cur.total_known
        ? `${STAGE_NAME[cur.stage]}, chunk ${fmt(Math.min(cur.chunks_done + (cur.state === "running" ? 1 : 0), cur.chunks_total))} of ${fmt(cur.chunks_total)}`
        : `${STAGE_NAME[cur.stage]}, ${fmt(cur.chunks_done)} chunks done`;

  // The dialog is a sibling, not a child: the bar's backdrop-filter would contain a fixed scrim.
  return (
    <>
    <div className="pipebar float-bottom" role="region" aria-label="Pipeline">
      <div className="pipe-stages" ref={stages}>
        <span className="pipe-thumb" ref={thumb} />
        {shown.map((s) => {
          const current = s.stage === cur.stage && !isStopping;
          const mark =
            s.state === "done" ? <Check {...ic} /> :
            s.state === "failed" ? <AlertCircle {...ic} /> :
            s.state === "paused" ? <Pause {...ic} /> :
            current ? <span className="live" aria-hidden="true" /> : null;
          return (
            <span key={s.stage} className="pipe-stage" data-state={s.state} aria-current={current ? "step" : undefined}>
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
          {p?.value != null && !isStopping && <span>{Math.round(p.value * 100)}%</span>}
        </div>
        <Progress label="Current stage progress" value={isStopping ? null : p?.value ?? null} />
      </div>
      <span className="label muted row" style={{ gap: 6, whiteSpace: "nowrap" }} title="Dropped by scope this run">
        <Ban {...ic} />
        {fmt(dropped)} dropped
      </span>
      <button
        type="button"
        className="btn btn-icon btn-sm"
        aria-label={`Stop run ${view.run_id}`}
        title="Stop run"
        aria-disabled={isStopping}
        onClick={() => !isStopping && setStopping(true)}
      >
        <Square {...ic} />
      </button>
    </div>
    {stopping && <StopDialog v={view} onClose={() => setStopping(false)} />}
    </>
  );
}
