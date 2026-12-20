import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  asAppError, isActiveRun, onRunLog, onRunState, runChunkRetry, runChunkSkip, runCurrent, runHistory, runLogTail, runPause, runResume, runStart, runStop,
  type LogLine, type ProfileName, type RunSummary, type RunView, type Stage,
} from "../ipc";
import { useEngagement } from "./engagement";
import { announce } from "../ui/a11y";
import { fmt } from "../ui/format";
import { LOG_MAX, createLogStore, useLogSnapshot, type LogSnapshot, type LogStore } from "./logStore";

export { LOG_MAX };

type Ctx = {
  /** The open engagement's active run, or else its last run. Null before the first run. */
  view: RunView | null;
  history: RunSummary[] | null;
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
/** The live log has its own context, so a log batch re-renders only the components that read it. */
const LogContext = createContext<LogStore | null>(null);

/** How long lines of a run the core has not told us about yet are held, in ms. */
const HOLD_MS = 5000;

const ENDED: Record<string, string> = { completed: "completed", stopped: "stopped", failed: "failed", paused: "paused" };

// Follows the run of the open engagement through run:state and run:log events (NFR-P4).
// Runs in other engagements keep going; their events are ignored here (ENG-04).
export function RunProvider({ children }: { children: ReactNode }) {
  const { active } = useEngagement();
  const engagementId = active?.engagement.id ?? null;
  const [view, setView] = useState<RunView | null>(null);
  const [history, setHistory] = useState<RunSummary[] | null>(null);
  const logStore = useMemo(createLogStore, []);
  // Lines of a run that is not the current one yet. The core can emit a new run's first log batch
  // before run_start answers or before its run:state arrives; they wait here and are taken in when
  // the run becomes the current one. Anything older than HOLD_MS is dropped.
  const held = useRef(new Map<number, { at: number; lines: LogLine[] }>());
  // Bumped by every refresh: an answer for an older engagement is dropped.
  const generation = useRef(0);
  const [profile, setProfile] = useState<ProfileName>("default");
  const [starting, setStarting] = useState(false);
  const [startError, setStartError] = useState<string | null>(null);
  const startingNow = useRef(false);
  const current = useRef<{ eng: string | null; run: number | null; state: string | null }>({ eng: null, run: null, state: null });

  const refresh = useCallback(async () => {
    const g = ++generation.current;
    if (!engagementId) {
      setView(null);
      setHistory(null);
      return;
    }
    const [v, h] = await Promise.all([runCurrent(), runHistory()]);
    if (g !== generation.current) return;
    setView(v);
    setHistory(h);
    current.current = { eng: engagementId, run: v?.run_id ?? null, state: v?.state ?? null };
    held.current.clear();
    if (v && isActiveRun(v)) {
      const tail = await runLogTail(v.run_id);
      if (g !== generation.current) return;
      logStore.replace(tail);
    } else {
      logStore.reset();
    }
  }, [engagementId, logStore]);

  useEffect(() => {
    current.current = { eng: engagementId, run: null, state: null };
    refresh().catch(() => {});
  }, [refresh, engagementId]);

  /** The run this view follows is now `v`. A different run starts with an empty log and takes in
   *  the lines that arrived for it before the core said it exists. */
  const follow = useCallback(
    (v: RunView) => {
      const changed = current.current.run !== v.run_id;
      current.current = { eng: v.engagement_id, run: v.run_id, state: v.state };
      if (!changed) return;
      logStore.reset();
      const early = held.current.get(v.run_id);
      held.current.clear();
      if (early) logStore.append(early.lines);
    },
    [logStore],
  );

  useEffect(() => {
    const offState = onRunState((v) => {
      const c = current.current;
      if (v.engagement_id !== c.eng) return;
      const prev = c.run === v.run_id ? c.state : null;
      follow(v);
      setView(v);
      if (prev !== v.state && ENDED[v.state]) {
        // NFR-A3: only the end of a run is announced; progress is on screen.
        announce(`Run ${v.run_id} ${ENDED[v.state]}. ${fmt(v.stages[0].out_count)} subdomains found.`);
        runHistory().then(setHistory).catch(() => {});
      }
    });
    const offLog = onRunLog((e) => {
      const c = current.current;
      if (e.engagement_id !== c.eng) return;
      if (c.run === e.run_id) {
        logStore.append(e.lines);
        return;
      }
      // Not the run this view follows (yet): hold the lines for a moment, and let go of old ones.
      const now = Date.now();
      for (const [id, h] of held.current) if (now - h.at > HOLD_MS) held.current.delete(id);
      const h = held.current.get(e.run_id) ?? { at: now, lines: [] };
      h.lines = h.lines.concat(e.lines).slice(-LOG_MAX);
      held.current.set(e.run_id, h);
    });
    return () => {
      offState.then((f) => f());
      offLog.then((f) => f());
    };
  }, [follow, logStore]);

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
          const v = await runStart(profile);
          // The core may already have sent this run's first log lines: follow() takes them in.
          follow(v);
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
      refresh,
      start: async (profile) => {
        const v = await runStart(profile);
        follow(v);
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
        follow(v);
        setView(v);
        announce(`Run ${v.run_id} resumed. Only the unfinished chunks run.`);
      },
      retry: async (stage, seq) => {
        const v = await runChunkRetry(stage, seq);
        if (v) {
          follow(v);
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
    [view, history, refresh, follow, profile, starting, startError],
  );

  return (
    <RunContext.Provider value={value}>
      <LogContext.Provider value={logStore}>{children}</LogContext.Provider>
    </RunContext.Provider>
  );
}

/** The live log. Only the component that calls this re-renders when lines arrive. */
export function useRunLog(): LogSnapshot {
  const store = useContext(LogContext);
  if (!store) throw new Error("useRunLog outside RunProvider");
  return useLogSnapshot(store);
}

export function useRun(): Ctx {
  const c = useContext(RunContext);
  if (!c) throw new Error("useRun outside RunProvider");
  return c;
}
