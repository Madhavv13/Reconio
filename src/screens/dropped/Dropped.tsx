import { useCallback, useEffect, useState } from "react";
import { Ban, Shield } from "lucide-react";
import { Screen } from "../../shell/Screen";
import { useRun } from "../../state/run";
import { asAppError, runDrops, type DropFilter, type DropRow, type Stage } from "../../ipc";
import { Segmented } from "../../ui/Segmented";
import { TableWrap } from "../../ui/TableWrap";
import { announce } from "../../ui/a11y";
import { fmt, fmtTime } from "../../ui/format";
import { STAGE_NAME } from "../pipeline/parts";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;
const PAGE = 500;

// SCOPE-05: every item a scope check dropped in a run, with the rule that dropped it (dropped.html).
export function DroppedScreen({ runId, onRun, onEditScope }: { runId: number | null; onRun: (id: number) => void; onEditScope: () => void }) {
  const { history, view } = useRun();
  const [filter, setFilter] = useState<DropFilter>("all");
  const [rows, setRows] = useState<DropRow[] | null>(null);
  const [total, setTotal] = useState(0);
  const [byStage, setByStage] = useState<[Stage, number][]>([]);
  const [error, setError] = useState<string | null>(null);
  const run = runId ?? view?.run_id ?? null;
  const going = view?.run_id === run && ["running", "pausing", "stopping"].includes(view?.state ?? "");

  const load = useCallback(
    async (offset: number) => {
      if (run == null) return;
      try {
        const p = await runDrops(run, filter, offset, PAGE);
        setRows((r) => (offset === 0 || !r ? p.rows : r.concat(p.rows)));
        setTotal(p.total);
        setByStage(p.by_stage);
        setError(null);
      } catch (e) {
        setError(asAppError(e).message);
      }
    },
    [run, filter],
  );

  useEffect(() => {
    setRows(null);
    load(0);
  }, [load]);

  // While the run goes on, new drops arrive: refresh the first page every few seconds.
  useEffect(() => {
    if (!going) return;
    const t = setInterval(() => load(0), 4000);
    return () => clearInterval(t);
  }, [going, load]);

  const count = (s: Stage) => byStage.find(([x]) => x === s)?.[1] ?? 0;
  const all = byStage.reduce((n, [, c]) => n + c, 0);
  const more = rows ? total - rows.length : 0;

  return (
    <Screen
      title="Dropped by scope"
      count={rows ? fmt(total) : undefined}
      actions={
        <>
          <Segmented
            label="Stage"
            size="sm"
            value={filter}
            onChange={setFilter}
            options={[
              { value: "all", label: `All stages ${fmt(all)}` },
              { value: "enumerate", label: `Check 2, enumerate ${fmt(count("enumerate"))}` },
              { value: "resolve", label: `Check 3, resolve ${fmt(count("resolve"))}` },
              { value: "probe", label: `Check 4, probe ${fmt(count("probe"))}` },
            ]}
          />
          {history && history.length > 0 && run != null && (
            <select
              className="select"
              aria-label="Run"
              value={run}
              onChange={(e) => onRun(Number(e.target.value))}
              style={{ width: 200, height: "var(--size-control-sm)", borderRadius: "var(--radius-pill)" }}
            >
              {history.map((h) => (
                <option key={h.run_id} value={h.run_id}>Run {h.run_id}{h.started_at ? `, ${fmtTime(h.started_at)}` : ""}</option>
              ))}
            </select>
          )}
          <button type="button" className="btn btn-sm" onClick={onEditScope}><Shield {...ic} />Edit scope</button>
        </>
      }
    >
      <div className="page">
        {error && <div className="callout callout-err" role="alert"><span>{error}</span></div>}
        {run == null || (rows && rows.length === 0) ? (
          <section className="panel">
            <div className="state">
              <Ban {...ic} />
              <div className="state-title">Nothing dropped by scope</div>
              <div className="state-text">
                {run == null
                  ? "Run the pipeline first. Items that match an out-of-scope rule, or no in-scope rule, are listed here with the rule that dropped them."
                  : "Every host in this run matched an in-scope rule. Items that match an out-of-scope rule are listed here with the rule that dropped them."}
              </div>
              <button type="button" className="btn" onClick={onEditScope}>Review scope</button>
            </div>
          </section>
        ) : (
          <section className="panel" aria-label="Dropped items">
            <TableWrap label="Dropped items">
              <table className="dt">
                <thead>
                  <tr><th>Value</th><th>Stage</th><th className="num">Check</th><th>Reason</th><th>Rule</th><th>Time</th></tr>
                </thead>
                <tbody>
                  {rows === null
                    ? Array.from({ length: 8 }, (_, i) => (
                        <tr key={i}>{Array.from({ length: 6 }, (_, j) => <td key={j}><div className="skeleton" style={{ height: 10, width: `${30 + ((i * 13 + j * 29) % 60)}%` }} /></td>)}</tr>
                      ))
                    : rows.map((d) => (
                        <tr key={d.id}>
                          <td className="data host" title={d.value}>{d.value}</td>
                          <td>{STAGE_NAME[d.stage]}</td>
                          <td className="num">{d.check}</td>
                          <td>{d.reason}</td>
                          <td className={d.rule ? "data" : "muted"}>{d.rule ?? (d.rule_removed ? "Rule removed" : "No in-scope rule")}</td>
                          <td className="data">{fmtTime(d.at)}</td>
                        </tr>
                      ))}
                </tbody>
              </table>
            </TableWrap>
            {more > 0 && (
              <div className="row" style={{ padding: "var(--space-3) var(--space-4)", borderTop: "1px solid var(--line-1)" }}>
                <span className="meta muted">Showing {fmt(rows?.length ?? 0)} of {fmt(total)}</span>
                <span className="spacer" />
                <button type="button" className="btn btn-sm" onClick={() => load(rows?.length ?? 0).then(() => announce(`${fmt(Math.min(PAGE, more))} more rows shown.`))}>
                  Show {fmt(Math.min(PAGE, more))} more
                </button>
              </div>
            )}
          </section>
        )}
      </div>
    </Screen>
  );
}
