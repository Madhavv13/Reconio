import { useEffect, useState, type CSSProperties } from "react";
import { AlertCircle, CheckCircle2, Clock, Loader, Pause, SkipForward } from "lucide-react";
import type { RunView, Stage, StageView, StatusClasses } from "../../ipc";
import { fmt } from "../../ui/format";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

export const STAGE_NAME: Record<Stage, string> = { enumerate: "Enumerate", bruteforce: "Bruteforce", resolve: "Resolve", probe: "Probe" };
export const PROFILE_LABEL = { default: "Default", passive: "Passive only", thorough: "Thorough" } as const;

/** 1h 12m, 2m 41s, 41s. */
export function fmtDur(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  if (s >= 3600) return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
  if (s >= 60) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  return `${s}s`;
}

/** 14:02, local time. */
export function fmtClock(unixSeconds: number): string {
  const d = new Date(unixSeconds * 1000);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

/** The current Unix time in seconds, updated every `ms`. */
export function useNow(ms = 1000): number {
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now() / 1000), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}

export const stageOf = (v: RunView, s: Stage) => v.stages.find((x) => x.stage === s)!;

/** A determinate or indeterminate bar (RUN-04: never a made-up percentage). */
export function Progress({ label, value }: { label: string; value: number | null }) {
  const pct = value == null ? null : Math.round(Math.min(1, Math.max(0, value)) * 100);
  return (
    <div
      className={`progress${pct == null ? " indeterminate" : ""}`}
      role="progressbar"
      aria-label={label}
      aria-valuemin={pct == null ? undefined : 0}
      aria-valuemax={pct == null ? undefined : 100}
      aria-valuenow={pct ?? undefined}
    >
      <span style={{ "--v": `${pct ?? 0}%` } as CSSProperties} />
    </div>
  );
}

/** Stage progress: chunks done over known chunks, determinate once the total is final. */
export function stageProgress(s: StageView): { text: string; value: number | null } | null {
  if (s.state === "skipped" || s.state === "pending") return null;
  const done = s.chunks_done;
  if (s.stage === "enumerate") {
    const total = s.in_count;
    const text = `${fmt(done)} of ${fmt(total)} root domain${total === 1 ? "" : "s"}`;
    return { text, value: s.state === "running" ? null : total ? done / total : 1 };
  }
  if (s.total_known) {
    const total = s.chunks_total;
    return { text: `${fmt(done)} of ${fmt(total)} chunk${total === 1 ? "" : "s"}`, value: total ? done / total : 1 };
  }
  return { text: `${fmt(done)} chunk${done === 1 ? "" : "s"} done, more coming`, value: null };
}

function Mark({ s, waiting }: { s: StageView; waiting: boolean }) {
  if (waiting) return <span style={{ color: "var(--warning)" }}><Pause {...ic} /></span>;
  switch (s.state) {
    case "done":
      return <span style={{ color: "var(--success)" }}><CheckCircle2 {...ic} /></span>;
    case "running":
      return <span style={{ color: "var(--accent)" }}><Loader {...ic} /></span>;
    case "failed":
      return <span style={{ color: "var(--danger)" }}><AlertCircle {...ic} /></span>;
    case "paused":
      return <span style={{ color: "var(--warning)" }}><Pause {...ic} /></span>;
    case "pending":
      return <span className="faint"><Clock {...ic} /></span>;
    default:
      return <span className="faint"><SkipForward {...ic} /></span>;
  }
}

function stageWord(s: StageView, now: number, v: RunView): string {
  if (s.state === "paused" || (s.state === "pending" && v.pending_chunks.some((c) => c.stage === s.stage))) {
    if (v.state === "interrupted") return "Interrupted";
    if (v.state === "paused") return "Paused";
  }
  switch (s.state) {
    case "done":
      return s.started_at && s.ended_at ? `Done in ${fmtDur(s.ended_at - s.started_at)}` : "Done";
    case "running":
      return s.started_at ? `Running for ${fmtDur(now - s.started_at)}` : "Running";
    case "failed":
      return "Failed: every chunk failed";
    case "paused":
      return "Paused";
    case "pending":
      return "Waiting for input";
    default:
      return "Off";
  }
}

function offText(s: StageView, v: RunView): string {
  if (s.stage === "bruteforce") return "DNS bruteforce is not available yet. It is off in every profile.";
  if (s.stage === "probe" && v.profile === "passive") return "Off in the Passive only profile. No HTTP request is sent to the target.";
  return "Not run.";
}

// One pipeline stage on the Pipeline screen (design system: stage card).
export function StageCard({ s, v, now }: { s: StageView; v: RunView; now: number }) {
  const p = stageProgress(s);
  const name = STAGE_NAME[s.stage];
  // A paused or interrupted run shows how many chunks Resume will run (pipeline-interrupted).
  const waiting = v.state === "paused" || v.state === "interrupted";
  const pending = waiting ? v.pending_chunks.find((c) => c.stage === s.stage) : undefined;
  const state = pending && v.state === "interrupted" ? "interrupted" : s.state;
  return (
    <div className="stage" data-state={state}>
      <div className="stage-head">
        <Mark s={s} waiting={!!pending} />
        <h2 className="section">{name}</h2>
        <span className="spacer" />
        <span className="tag mono">{s.tool}</span>
      </div>
      <p className="meta muted" style={{ marginTop: "calc(var(--space-2) * -1)" }}>{stageWord(s, now, v)}</p>
      {s.state === "skipped" && s.in_count === 0 ? (
        <p className="meta faint">{offText(s, v)}</p>
      ) : (
        <dl className="stage-stats">
          <div><dt>In</dt><dd>{fmt(s.in_count)}</dd></div>
          <div><dt>Out</dt><dd>{fmt(s.out_count)}</dd></div>
          <div><dt>Dropped</dt><dd>{fmt(s.drop_count)}</dd></div>
          {pending ? (
            <div><dt>Pending</dt><dd>{fmt(pending.chunks)}</dd></div>
          ) : (
            <div><dt>Errors</dt><dd>{fmt(s.error_count)}</dd></div>
          )}
        </dl>
      )}
      {p && (
        <div style={{ display: "grid", gap: 6 }}>
          <div className="row meta muted">
            <span>{p.text}</span>
            <span className="spacer" />
            {p.value != null && <span className="mono">{Math.round(p.value * 100)}%</span>}
          </div>
          <Progress label={`${name} progress`} value={p.value} />
        </div>
      )}
    </div>
  );
}

const CLASSES: { k: keyof StatusClasses; label: string; color: string; shape: string }[] = [
  { k: "s2xx", label: "2xx", color: "var(--status-2xx)", shape: "s2xx" },
  { k: "s3xx", label: "3xx", color: "var(--status-3xx)", shape: "s3xx" },
  { k: "s4xx", label: "4xx", color: "var(--status-4xx)", shape: "s4xx" },
  { k: "s5xx", label: "5xx", color: "var(--status-5xx)", shape: "s5xx" },
  { k: "err", label: "err", color: "var(--status-err)", shape: "serr" },
];

// Found → Resolved → Live (design system: funnel). Colour only on the Live bar.
export function Funnel({ found, resolved, live, classes, note }: { found: number; resolved: number; live: number; classes: StatusClasses; note: string }) {
  const pct = (n: number) => (found ? `${Math.round((n / found) * 100)}%` : "0%");
  const w = (n: number) => (found ? `${((n / found) * 100).toFixed(2)}%` : "0%");
  const seg = (width: string, color?: string) => <span className="fn-seg" style={{ "--w": width, ...(color ? { "--c": color } : {}) } as CSSProperties} />;
  return (
    <div className="funnel">
      <div className="fn-row">
        <span className="fn-label">Found</span>
        <div className="fn-track" aria-hidden="true">{seg(found ? "100%" : "0%")}</div>
        <span className="fn-num">{fmt(found)}</span>
        <span className="fn-pct">{found ? "100%" : "0%"}</span>
      </div>
      <div className="fn-row">
        <span className="fn-label">Resolved</span>
        <div className="fn-track" aria-hidden="true">{seg(w(resolved))}</div>
        <span className="fn-num">{fmt(resolved)}</span>
        <span className="fn-pct">{pct(resolved)}</span>
      </div>
      <div className="fn-row">
        <span className="fn-label">Live</span>
        <div className="fn-track" aria-hidden="true">{CLASSES.map((c) => <span key={c.k} style={{ display: "contents" }}>{seg(w(classes[c.k]), c.color)}</span>)}</div>
        <span className="fn-num">{fmt(live)}</span>
        <span className="fn-pct">{pct(live)}</span>
      </div>
      <div className="row wrap fn-legend" style={{ gap: "var(--space-4)" }}>
        {CLASSES.map((c) => (
          <span key={c.k} className="row meta" style={{ gap: 6 }}>
            <span className={`shape ${c.shape}`} aria-hidden="true" />
            <span className="mono">{c.label}</span>
            <span className="muted">{fmt(classes[c.k])}</span>
          </span>
        ))}
      </div>
      <p className="fn-note">{note}</p>
    </div>
  );
}

/** Found, Resolved and Live for a run, from its stage counters. */
export function funnelOf(v: RunView) {
  return {
    found: stageOf(v, "enumerate").out_count,
    resolved: stageOf(v, "resolve").out_count,
    live: stageOf(v, "probe").out_count,
    classes: v.classes,
  };
}
