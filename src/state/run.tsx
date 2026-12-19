import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  asAppError, isActiveRun, onRunLog, onRunState, runChunkRetry, runChunkSkip, runCurrent, runHistory, runLogTail, runPause, runResume, runStart, runStop,
  type LogLine, type ProfileName, type RunSummary, type RunView, type Stage,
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
  /** The profile picked on the Pipeline screen; Run full pipeline from the palette or Ctrl+Enter uses it. */
  profile: ProfileName;
  setProfile: (p: ProfileName) => void;
  /** True while a start is in flight, and the core's reason when one was refused. */
  starting: boolean;
  startError: string | null;
  /** Starts a run with the picked profile, from the Pipeline button, Ctrl+Enter or the palette. */
  startPicked: () => Promise<void>;
  stop: () => Promise<void>;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  retry: (stage: Stage, seq: number) => Promise<void>;
  skip: (stage: Stage, seq: number) => Promise<void>;
  refresh: () => Promise<void>;
};

const RunContext = createContext<Ctx | null>(null);

const ENDED: Record<string, string> = { completed: "completed", stopped: "stopped", failed: "failed", paused: "paused" };

// Follows the run of the open engagement through run:state and run:log events (NFR-P4).
// Runs in other engagements keep going; their events are ignored here (ENG-04).
export function RunProvider({ children }: { children: ReactNode }) {
  const { active } = useEngagement();
  const engagementId = active?.engagement.id ?? null;
  const [view, setView] = useState<RunView | null>(null);
  const [history, setHistory] = useState<RunSummary[] | null>(null);
  const [log, setLog] = useState<LogLine[]>([]);
  const [logCount, setLogCount] = useState(0);
  const [profile, setProfile] = useState<ProfileName>("default");
  const [starting, setStarting] = useState(false);
  const [startError, setStartError] = useState<string | null>(null);
  const startingNow = useRef(false);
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
      if (prev !== v.state && ENDED[v.state]) {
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

  // Another engagement, another start: forget a refusal that belonged to the one just left.
  useEffect(() => setStartError(null), [engagementId]);

  const value = useMemo<Ctx>(
    () => ({
      view,
      profile,
      setProfile: (p) => {
        setProfile(p);
        setStartError(null);
      },
      starting,
      startError,
      startPicked: async () => {
        if (startingNow.current) return;
        startingNow.current = true;
        setStarting(true);
        setStartError(null);
        try {
          setLog([]);
          setLogCount(0);
          const v = await runStart(profile);
          current.current = { eng: v.engagement_id, run: v.run_id, state: v.state };
          setView(v);
          announce(`Run ${v.run_id} started.`);
        } catch (e) {
          const message = asAppError(e).message;
          setStartError(message);
          announce(`The run cannot start. ${message}`);
        } finally {
          startingNow.current = false;
          setStarting(false);
        }
      },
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
        const v = await runStop();
        if (v) setView(v);
        if (v && !isActiveRun(v)) runHistory().then(setHistory).catch(() => {});
      },
      pause: async () => {
        setView(await runPause());
      },
      resume: async () => {
        if (!view) return;
        const v = await runResume(view.run_id);
        current.current = { eng: v.engagement_id, run: v.run_id, state: v.state };
        setView(v);
        announce(`Run ${v.run_id} resumed. Only the unfinished chunks run.`);
      },
      retry: async (stage, seq) => {
        const v = await runChunkRetry(stage, seq);
        if (v) {
          current.current = { eng: v.engagement_id, run: v.run_id, state: v.state };
          setView(v);
        }
        announce(`Chunk ${seq} is running again.`);
      },
      skip: async (stage, seq) => {
        const v = await runChunkSkip(stage, seq);
        if (v) setView(v);
        announce(`Chunk ${seq} skipped.`);
      },
    }),
    [view, history, log, logCount, refresh, profile, starting, startError],
  );

  return <RunContext.Provider value={value}>{children}</RunContext.Provider>;
}

export function useRun(): Ctx {
  const c = useContext(RunContext);
  if (!c) throw new Error("useRun outside RunProvider");
  return c;
}
