import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { asAppError, uiLayoutGet, uiLayoutSet, type View, type ViewLayout } from "../../ipc";
import { announce } from "../../ui/a11y";

/** Narrowest and widest a column may be, in pixels. Rust accepts 60 to 800 (results/layout.rs);
 *  the webview keeps 80 to 800, so a column is never too narrow to show its resize handle and a
 *  width it saves is always one Rust keeps as given. */
export const MIN_WIDTH = 80;
export const MAX_WIDTH = 800;

/** A pause after the last change before the layout is saved, so a drag is one save. */
const SAVE_DELAY = 400;

type Def = { id: string; header: string; width: number };

export type Placed<C> = {
  col: C;
  hidden: boolean;
  /** Width in pixels: the user's, or the column's own. */
  width: number;
};

export type LayoutState<C> = {
  /** False until the saved layout has been read: the table waits so its columns don't jump. */
  ready: boolean;
  /** Every column in display order, shown or not (the Columns menu). */
  all: Placed<C>[];
  /** The columns the table shows, in order. */
  shown: Placed<C>[];
  setWidth: (id: string, px: number | null) => void;
  setHidden: (id: string, hidden: boolean) => void;
  /** Moves a column one place earlier (-1) or later (1) among all columns. */
  move: (id: string, by: -1 | 1) => void;
  reset: () => void;
};

const clampWidth = (px: number) => Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, Math.round(px)));

const defaults = (defs: Def[]): ViewLayout => ({ columns: defs.map((c) => ({ id: c.id, hidden: false, width: null })) });

// Which columns a view shows, in what order and how wide (RES-02). Read from app.db once and
// saved a moment after each change. The host column is never hidden: it is the row's name.
export function useColumnLayout<C extends Def>(view: View, defs: C[]): LayoutState<C> {
  const [layout, setLayout] = useState<ViewLayout | null>(null);
  const latest = useRef<ViewLayout | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const dirty = useRef(false);

  const flush = useCallback(() => {
    window.clearTimeout(timer.current);
    if (!dirty.current || !latest.current) return;
    dirty.current = false;
    uiLayoutSet(view, latest.current).catch((e) => announce(`The column layout could not be saved. ${asAppError(e).message}`));
  }, [view]);

  useEffect(() => {
    let live = true;
    uiLayoutGet(view)
      .catch(() => defaults(defs))
      .then((l) => live && setLayout(l));
    // A change made just before leaving the screen is still saved.
    return () => {
      live = false;
      flush();
    };
    // `defs` is a constant of the view, so it is not a dependency.
  }, [view, flush]);

  const change = useCallback(
    (next: ViewLayout) => {
      latest.current = next;
      dirty.current = true;
      setLayout(next);
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(flush, SAVE_DELAY);
    },
    [flush],
  );

  const all = useMemo<Placed<C>[]>(() => {
    const by = new Map(defs.map((c) => [c.id, c]));
    const placed: Placed<C>[] = [];
    for (const l of layout?.columns ?? defaults(defs).columns) {
      const col = by.get(l.id);
      if (!col) continue;
      by.delete(l.id);
      placed.push({ col, hidden: l.hidden, width: l.width ?? col.width });
    }
    // A column the saved layout doesn't know yet goes last.
    for (const col of by.values()) placed.push({ col, hidden: false, width: col.width });
    return placed;
  }, [layout, defs]);

  const shown = useMemo(() => all.filter((p) => !p.hidden), [all]);

  const edit = useCallback(
    (f: (cols: ViewLayout["columns"]) => ViewLayout["columns"]) => {
      // Until the saved layout is read there is nothing to edit: an edit made on the defaults
      // would be overwritten when the saved layout arrives. The table and the Columns menu wait
      // for `ready`, so this is only a guard.
      const base = latest.current ?? layout;
      if (!base) return;
      change({ columns: f(base.columns) });
    },
    [change, layout, defs],
  );

  const setWidth = useCallback(
    (id: string, px: number | null) => edit((cols) => cols.map((c) => (c.id === id ? { ...c, width: px == null ? null : clampWidth(px) } : c))),
    [edit],
  );
  const setHidden = useCallback(
    (id: string, hidden: boolean) => edit((cols) => cols.map((c) => (c.id === id ? { ...c, hidden } : c))),
    [edit],
  );
  const move = useCallback(
    (id: string, by: -1 | 1) =>
      edit((cols) => {
        const i = cols.findIndex((c) => c.id === id);
        const j = i + by;
        if (i < 0 || j < 0 || j >= cols.length) return cols;
        const next = [...cols];
        [next[i], next[j]] = [next[j], next[i]];
        return next;
      }),
    [edit],
  );
  const reset = useCallback(() => {
    if (layout || latest.current) change(defaults(defs));
  }, [change, defs, layout]);

  return { ready: layout !== null, all, shown, setWidth, setHidden, move, reset };
}
