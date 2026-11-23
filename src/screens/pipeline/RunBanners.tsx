import { useState } from "react";
import { AlertCircle, AlertTriangle, Clock, Pause, Play, RotateCcw, SkipForward } from "lucide-react";
import { useRun } from "../../state/run";
import { asAppError, type ChunkRef, type RunView, type Stage } from "../../ipc";
import { Dialog } from "../../ui/Dialog";
import { announce, keepFocus } from "../../ui/a11y";
import { fmt } from "../../ui/format";
import { PROFILE_LABEL, STAGE_NAME, fmtClock, stageOf } from "./parts";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

const TOOL: Record<Stage, string> = { enumerate: "subfinder", bruteforce: "dnsx", resolve: "dnsx", probe: "httpx" };
const NOT_DONE: Record<Stage, string> = { enumerate: "enumerated", bruteforce: "tried", resolve: "resolved", probe: "probed" };

/** Results a Stop or a discard keeps: subdomains, resolved hosts and live hosts (RUN-05). */
export const keptOf = (v: RunView) => stageOf(v, "enumerate").out_count + stageOf(v, "resolve").out_count + stageOf(v, "probe").out_count;

/** "the 3 unfinished probe chunks", or "the 5 unfinished chunks" across stages. */
export function pendingText(v: RunView): string | null {
  const p = v.pending_chunks;
  const n = p.reduce((a, c) => a + c.chunks, 0);
  if (!n) return null;
  const stage = p.length === 1 ? ` ${STAGE_NAME[p[0].stage].toLowerCase()}` : "";
  return `the ${n === 1 ? "" : `${fmt(n)} `}unfinished${stage} chunk${n === 1 ? "" : "s"}`;
}

/** The stage a paused or interrupted run stopped in. */
export function stoppedStage(v: RunView): Stage {
  const last = v.pending_chunks[v.pending_chunks.length - 1];
  if (last) return last.stage;
  const going = [...v.stages].reverse().find((s) => s.state === "paused" || s.state === "running");
  return going?.stage ?? "enumerate";
}

function useAct() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const act = async (f: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(asAppError(e).message);
    } finally {
      setBusy(false);
      keepFocus();
    }
  };
  return { busy, error, act };
}

function failedText(c: ChunkRef, running: boolean): string {
  const err = c.error ?? "an error";
  const how = err.startsWith("exit status") ? `exited with ${err.replace("exit ", "")}` : `failed (${err})`;
  const tries = c.attempts > 1 ? " on the first try and on both retries" : "";
  const what = c.stage === "enumerate" ? "This root domain is not enumerated." : `The ${fmt(c.hosts)} host${c.hosts === 1 ? " in this chunk is" : "s in this chunk are"} not ${NOT_DONE[c.stage]}.`;
  return `${TOOL[c.stage]} ${how}${tries}. ${what} ${running ? "The run continues with the other chunks." : "Retry runs it again; Skip leaves it out."}`;
}

// RUN-09: a chunk that failed after every retry, with Retry and Skip (pipeline-running).
export function FailedChunkBanner({ v }: { v: RunView }) {
  const { retry, skip } = useRun();
  const { busy, error, act } = useAct();
  const c = v.failed_chunks[0];
  if (!c) return null;
  const more = v.failed_chunks.length - 1;
  const running = v.state === "running";
  return (
    <div className="callout callout-err banner" role="alert">
      <span><AlertCircle {...ic} /></span>
      <div className="grow">
        <div className="callout-title">
          {STAGE_NAME[c.stage]} chunk {c.seq} of {c.of} failed{more > 0 ? `, and ${fmt(more)} more chunk${more === 1 ? "" : "s"}` : ""}
        </div>
        <div className="muted">{failedText(c, running)}</div>
        {error && <div className="field-error">{error}</div>}
      </div>
      <div className="callout-actions">
        <button type="button" className="btn btn-sm" aria-disabled={busy} onClick={() => act(() => retry(c.stage, c.seq))}>
          <RotateCcw {...ic} />Retry chunk
        </button>
        <button type="button" className="btn btn-sm btn-plain" aria-disabled={busy} onClick={() => act(() => skip(c.stage, c.seq))}>
          <SkipForward {...ic} />Skip
        </button>
      </div>
    </div>
  );
}

export function DiscardDialog({ v, onClose }: { v: RunView; onClose: () => void }) {
  const { stop } = useRun();
  const { error, act } = useAct();
  const pending = pendingText(v);
  return (
    <Dialog
      title={`Discard the rest of run ${v.run_id}`}
      alert
      onClose={onClose}
      actions={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button
            type="button"
            className="btn btn-danger"
            onClick={() =>
              act(async () => {
                await stop();
                announce(`Run ${v.run_id} stopped. ${fmt(keptOf(v))} results are kept.`);
                onClose();
              })
            }
          >
            Discard the rest
          </button>
        </>
      }
    >
      <p className="dialog-text">
        The run ends as Stopped. Every result found so far is kept.{pending ? ` ${pending[0].toUpperCase()}${pending.slice(1)} are not run.` : ""}
      </p>
      {error && <p className="field-error" role="alert">{error}</p>}
    </Dialog>
  );
}

// J3: the run was interrupted, paused, or is waiting in the queue (pipeline-interrupted).
export function StateBanner({ v }: { v: RunView }) {
  const { resume, stop } = useRun();
  const { busy, error, act } = useAct();
  const [discard, setDiscard] = useState(false);
  const pending = pendingText(v);
  const kept = fmt(keptOf(v));
  const resumeText = pending ? `Resume runs only ${pending}. It does not start over.` : "Resume continues where the run stopped. It does not start over.";

  if (v.state === "queued") {
    return (
      <div className="callout banner" role="status">
        <span><Clock {...ic} /></span>
        <div className="grow">
          <div className="callout-title">Run {v.run_id} is queued{v.queue_position ? `, position ${v.queue_position}` : ""}</div>
          <div className="muted">It starts when a run in another engagement ends. The number of runs at once is set in Settings → Performance.</div>
          {error && <div className="field-error">{error}</div>}
        </div>
        <div className="callout-actions">
          <button type="button" className="btn btn-sm btn-plain" aria-disabled={busy} onClick={() => act(stop)}>Remove from queue</button>
        </div>
      </div>
    );
  }
  if (v.state !== "interrupted" && v.state !== "paused") return null;
  const interrupted = v.state === "interrupted";
  return (
    <>
      <div className="callout callout-warn banner" role="status">
        <span>{interrupted ? <AlertTriangle {...ic} /> : <Pause {...ic} />}</span>
        <div className="grow">
          <div className="callout-title">
            {interrupted ? `Run interrupted${v.ended_at ? ` at ${fmtClock(v.ended_at)}` : ""}` : `Run ${v.run_id} is paused`}
          </div>
          <div className="muted">{kept} results are kept. {resumeText}</div>
          {error && <div className="field-error">{error}</div>}
        </div>
        <div className="callout-actions">
          <button type="button" className="btn btn-sm" aria-disabled={busy} onClick={() => act(resume)}>
            {interrupted ? <RotateCcw {...ic} /> : <Play {...ic} />}Resume run
          </button>
          <button type="button" className="btn btn-sm btn-plain" onClick={() => setDiscard(true)}>Discard the rest</button>
        </div>
      </div>
      {discard && <DiscardDialog v={v} onClose={() => setDiscard(false)} />}
    </>
  );
}

// J3 step 2: on the next launch, "Run interrupted at 14:02. 8,210 results are kept. Resume or
// discard the rest of the run." Shown once per app session for each interrupted run.
const decided = new Set<number>();

export function InterruptedDialog({ v, engagement }: { v: RunView; engagement: string }) {
  const { resume } = useRun();
  const { error, act } = useAct();
  const [open, setOpen] = useState(() => !decided.has(v.run_id));
  const [discard, setDiscard] = useState(false);
  if (discard) return <DiscardDialog v={v} onClose={() => setDiscard(false)} />;
  if (!open) return null;
  const close = () => {
    decided.add(v.run_id);
    setOpen(false);
  };
  const stage = stoppedStage(v);
  const s = stageOf(v, stage);
  const p = v.pending_chunks.reduce((a, c) => ({ chunks: a.chunks + c.chunks, hosts: a.hosts + c.hosts }), { chunks: 0, hosts: 0 });
  return (
    <Dialog
      title={`Run ${v.run_id} was interrupted`}
      alert
      onClose={close}
      actions={
        <>
          <button type="button" className="btn btn-plain" onClick={close}>Decide later</button>
          <button type="button" className="btn" onClick={() => { decided.add(v.run_id); setOpen(false); setDiscard(true); }}>Discard the rest</button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() =>
              act(async () => {
                await resume();
                close();
              })
            }
          >
            <RotateCcw {...ic} />Resume run
          </button>
        </>
      }
    >
      <p className="dialog-text">
        Run interrupted{v.ended_at ? ` at ${fmtClock(v.ended_at)}` : ""}. {fmt(keptOf(v))} results are kept. Resume or discard the rest of the run.
      </p>
      <div className="well">
        <dl className="kv">
          <dt>Engagement</dt><dd>{engagement}</dd>
          <dt>Stage</dt><dd>{STAGE_NAME[stage]}, {fmt(s.chunks_done)} of {fmt(s.chunks_total)} chunks done</dd>
          <dt>Pending</dt><dd>{p.chunks ? `${fmt(p.chunks)} chunk${p.chunks === 1 ? "" : "s"}, ${fmt(p.hosts)} host${p.hosts === 1 ? "" : "s"}` : "No chunks; unsent hosts only"}</dd>
          <dt>Profile</dt><dd>{PROFILE_LABEL[v.profile]}</dd>
        </dl>
      </div>
      {error && <p className="field-error" role="alert">{error}</p>}
    </Dialog>
  );
}
