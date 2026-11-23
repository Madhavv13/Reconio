import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  isActiveRun, onRunLog, onRunState, runCurrent, runHistory, runLogTail, runStart, runStop,
  type LogLine, type ProfileName, type RunSummary, type RunView,
} from "../ipc";
import { useEngagement } from "./engagement";
import { announce } from "../ui/a11y";
import { fmt } from "../ui/format";

/** The log keeps at most this many lines in the DOM (RUN-10); the full log is on disk. */
export const LOG_MAX = 2000;

type Ctx = {
  /** The open engagement's active run, or else its last run. Null before the first run. */
  view: RunView | null;
  history: RunSummary[] | null;
  log: LogLine[];
  /** Lines received so far for this run, including ones trimmed from `log`. */
  logCount: number;
  start: (profile: ProfileName) => Promise<void>;
  stop: () => Promise<void>;
  refresh: () => Promise<void>;
};

const RunContext = createContext<Ctx | null>(null);

const ENDED: Record<string, string> = { completed: "completed", stopped: "stopped", failed: "failed", interrupted: "was interrupted" };

// Follows the run of the open engagement through run:state and run:log events (NFR-P4).
// Runs in other engagements keep going; their events are ignored here (ENG-04).
export function RunProvider({ children }: { children: ReactNode }) {
  const { active } = useEngagement();
  const engagementId = active?.engagement.id ?? null;
  const [view, setView] = useState<RunView | null>(null);
  const [history, setHistory] = useState<RunSummary[] | null>(null);
  const [log, setLog] = useState<LogLine[]>([]);
  const [logCount, setLogCount] = useState(0);
  const current = useRef<{ eng: string | null; run: number | null; state: string | null }>({ eng: null, run: null, state: null });

  const refresh = useCallback(async () => {
    if (!engagementId) {
      setView(null);
      setHistory(null);
      return;
    }
    const [v, h] = await Promise.all([runCurrent(), runHistory()]);
    setView(v);
    setHistory(h);
    current.current = { eng: engagementId, run: v?.run_id ?? null, state: v?.state ?? null };
    if (v && isActiveRun(v)) {
      const tail = await runLogTail(v.run_id);
      setLog(tail.slice(-LOG_MAX));
      setLogCount(tail.length);
    } else {
      setLog([]);
      setLogCount(0);
    }
  }, [engagementId]);

  useEffect(() => {
    current.current = { eng: engagementId, run: null, state: null };
    refresh().catch(() => {});
  }, [refresh, engagementId]);

  useEffect(() => {
    const offState = onRunState((v) => {
      const c = current.current;
      if (v.engagement_id !== c.eng) return;
      const prev = c.state;
      current.current = { ...c, run: v.run_id, state: v.state };
      setView(v);
      if (!isActiveRun(v) && prev !== v.state && ENDED[v.state]) {
        // NFR-A3: only the end of a run is announced; progress is on screen.
        announce(`Run ${v.run_id} ${ENDED[v.state]}. ${fmt(v.stages[0].out_count)} subdomains found.`);
        runHistory().then(setHistory).catch(() => {});
      }
    });
    const offLog = onRunLog((e) => {
      const c = current.current;
      if (e.engagement_id !== c.eng || (c.run !== null && e.run_id !== c.run)) return;
      setLog((l) => {
        const next = l.concat(e.lines);
        return next.length > LOG_MAX ? next.slice(next.length - LOG_MAX) : next;
      });
      setLogCount((n) => n + e.lines.length);
    });
    return () => {
      offState.then((f) => f());
      offLog.then((f) => f());
    };
  }, []);

  const value = useMemo<Ctx>(
    () => ({
      view,
      history,
      log,
      logCount,
      refresh,
      start: async (profile) => {
        setLog([]);
        setLogCount(0);
        const v = await runStart(profile);
        current.current = { eng: v.engagement_id, run: v.run_id, state: v.state };
        setView(v);
        announce(`Run ${v.run_id} started.`);
      },
      stop: async () => {
        setView(await runStop());
      },
    }),
    [view, history, log, logCount, refresh],
  );

  return <RunContext.Provider value={value}>{children}</RunContext.Provider>;
}

export function useRun(): Ctx {
  const c = useContext(RunContext);
  if (!c) throw new Error("useRun outside RunProvider");
  return c;
}
