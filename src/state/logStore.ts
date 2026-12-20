// The live run log (RUN-10), kept outside React state. A log batch arrives up to 20 times a second;
// if it lived in RunContext, every batch would re-render the shell, the open screen and the
// virtualized results table. Here only `LogPanel` subscribes (useRunLog), so only it re-renders.
import { useSyncExternalStore } from "react";
import type { LogLine } from "../ipc";

/** The log keeps at most this many lines in the DOM (RUN-10); the full log is on disk. */
export const LOG_MAX = 2000;

/** A line with a number assigned when it was received. The number only grows, so it is a stable
 *  React key: trimming the oldest lines never shifts the keys of the rest. */
export type LogEntry = LogLine & { seq: number };

export type LogSnapshot = {
  lines: LogEntry[];
  /** Lines received so far for this run, including ones trimmed from `lines`. */
  count: number;
};

export type LogStore = {
  get: () => LogSnapshot;
  subscribe: (cb: () => void) => () => void;
  /** Adds lines at the end; the oldest go once there are more than LOG_MAX. */
  append: (lines: LogLine[]) => void;
  /** Empties the log, for a new run. */
  reset: () => void;
  /** Replaces the log with the tail read from disk. */
  replace: (lines: LogLine[]) => void;
};

export function createLogStore(): LogStore {
  let snap: LogSnapshot = { lines: [], count: 0 };
  let seq = 0;
  const subs = new Set<() => void>();
  const emit = () => subs.forEach((cb) => cb());
  const number = (lines: LogLine[]): LogEntry[] => lines.map((l) => ({ ...l, seq: seq++ }));
  return {
    get: () => snap,
    subscribe: (cb) => {
      subs.add(cb);
      return () => subs.delete(cb);
    },
    append: (lines) => {
      if (!lines.length) return;
      const all = snap.lines.concat(number(lines));
      snap = { lines: all.length > LOG_MAX ? all.slice(all.length - LOG_MAX) : all, count: snap.count + lines.length };
      emit();
    },
    reset: () => {
      if (!snap.count && !snap.lines.length) return;
      snap = { lines: [], count: 0 };
      emit();
    },
    replace: (lines) => {
      snap = { lines: number(lines.slice(-LOG_MAX)), count: lines.length };
      emit();
    },
  };
}

export function useLogSnapshot(store: LogStore): LogSnapshot {
  return useSyncExternalStore(store.subscribe, store.get, store.get);
}
