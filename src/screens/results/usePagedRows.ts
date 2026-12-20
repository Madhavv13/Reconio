import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { asAppError, resultsQuery, type Sort, type View } from "../../ipc";

/** Rows fetched per request. The view asks only for the pages it shows (RES-03). */
export const PAGE = 200;

/** `hidden`: rows of this view a scope change put out of scope; they are in no total (SCOPE-07). */
export type Totals = { total: number; unfiltered: number; hidden: number };

export type Paged<R> = {
  /** Rows the snapshot holds for the filter; null before the first page arrives. */
  total: number | null;
  unfiltered: number | null;
  /** The snapshot the rows come from (RES-10): copy reads the same one. */
  snapshot: number | null;
  error: string | null;
  /** The view changed order or filter and the old rows are on screen until the first new page arrives. */
  stale: boolean;
  /** Counts the restarts: the table goes back to its top each time. */
  epoch: number;
  rowAt: (i: number) => R | undefined;
  /** Loads the pages that hold rows `first` to `last`. */
  ensure: (first: number, last: number) => void;
  /** Starts over from the top with a new snapshot: after a sort or filter change, or "show new rows". */
  restart: () => void;
  /** Sets the error aside and asks for the first page again. */
  retry: () => void;
};

// The pages of one results view (RES-03, RES-10). The first page opens a snapshot in Rust: every
// later page is read as of the same cut, so a run that adds rows while the user scrolls can't
// repeat or skip a row. `restart` takes a new snapshot. Answers for an older order, filter or
// snapshot are dropped.
export function usePagedRows<R>(view: View, sort: Sort | null, filter: string, onTotals: (t: Totals) => void): Paged<R> {
  const [total, setTotal] = useState<number | null>(null);
  const [unfiltered, setUnfiltered] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [stale, setStale] = useState(false);
  const [epoch, setEpoch] = useState(0);
  // Re-renders the table when a page arrives: the pages themselves live in a ref.
  const [arrived, setArrived] = useState(0);
  const pages = useRef(new Map<number, R[]>());
  const loading = useRef(new Set<number>());
  const snapshot = useRef<number | null>(null);
  // Bumped on every restart: an answer for an older request is dropped.
  const gen = useRef(0);
  const staleRef = useRef(false);
  const totalsCb = useRef(onTotals);
  totalsCb.current = onTotals;

  const load = useCallback(
    (page: number, fresh: boolean) => {
      // Rows below the first page wait for the first page of the new snapshot.
      if (!fresh && (staleRef.current || pages.current.has(page) || snapshot.current == null)) return;
      if (loading.current.has(page)) return;
      loading.current.add(page);
      const g = gen.current;
      resultsQuery({ view, sort, filter, offset: page * PAGE, limit: PAGE, as_of: fresh ? null : snapshot.current })
        .then((p) => {
          if (g !== gen.current) return;
          if (staleRef.current) {
            pages.current.clear();
            staleRef.current = false;
            setStale(false);
          }
          snapshot.current = p.snapshot;
          pages.current.set(page, p.rows.rows as unknown as R[]);
          setTotal(p.total);
          setUnfiltered(p.unfiltered);
          setError(null);
          setArrived((n) => n + 1);
          totalsCb.current({ total: p.total, unfiltered: p.unfiltered, hidden: p.hidden });
        })
        .catch((e) => {
          if (g !== gen.current) return;
          setError(asAppError(e).message);
          staleRef.current = false;
          setStale(false);
        })
        .finally(() => g === gen.current && loading.current.delete(page));
    },
    [view, sort, filter],
  );

  const restart = useCallback(() => {
    gen.current += 1;
    setEpoch((n) => n + 1);
    loading.current.clear();
    if (pages.current.size) {
      staleRef.current = true;
      setStale(true);
    }
    load(0, true);
  }, [load]);

  // A new order or filter starts again from the top.
  useEffect(restart, [restart]);

  const retry = useCallback(() => {
    setError(null);
    pages.current.clear();
    restart();
  }, [restart]);

  const ensure = useCallback(
    (first: number, last: number) => {
      for (let p = Math.floor(first / PAGE); p <= Math.floor(last / PAGE); p++) load(p, false);
    },
    [load],
  );

  const rowAt = useCallback((i: number): R | undefined => pages.current.get(Math.floor(i / PAGE))?.[i % PAGE], []);

  // One object per change, so a table that is memoised on it redraws only when rows, totals or
  // state really changed. `arrived` counts the pages that came in.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  return useMemo(() => ({ total, unfiltered, snapshot: snapshot.current, error, stale, epoch, rowAt, ensure, restart, retry }), [total, unfiltered, error, stale, epoch, arrived, rowAt, ensure, restart, retry]);
}
