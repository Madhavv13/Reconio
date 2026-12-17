import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { AlertCircle, ArrowDown, ArrowUp, RefreshCw, SearchX, type LucideIcon } from "lucide-react";
import { asAppError, resultsQuery, type Sort, type SortCol, type View } from "../../ipc";
import { announce } from "../../ui/a11y";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** Rows fetched per request. The view asks only for the pages it shows (RES-03). */
const PAGE = 200;
/** A row's height before it is measured: --size-row plus its border. */
const ROW_H = 37;

export type Col<R> = {
  id: string;
  /** Text in the header. An empty string becomes a header only screen readers hear. */
  header: string;
  /** Sortable in SQL by this column. */
  sort?: SortCol;
  /** Right-aligned mono numbers. */
  num?: boolean;
  /** Mono data (hosts, URLs, addresses, times). */
  data?: boolean;
  cell: (row: R) => ReactNode;
  /** Full text on hover when a cell may be cut off. */
  title?: (row: R) => string | undefined;
};

type Empty = { icon: LucideIcon; title: string; text: string; action?: ReactNode };

export type Totals = { total: number; unfiltered: number };

type Props<R> = {
  view: View;
  cols: Col<R>[];
  /** A valid filter in the §13 language (RES-04); empty for none. */
  filter: string;
  /** The Screen's scroll area: the table virtualizes against it. */
  scroller: HTMLDivElement | null;
  /** Called with the view's totals each time a page arrives. */
  onTotals: (t: Totals) => void;
  /** Shown in the no-match state when a filter leaves no rows. */
  onClearFilter: () => void;
  empty: Empty;
  /** The host a row belongs to: every row of one host is selected together (all its ports). */
  rowKey: (row: R) => number;
  /** The host open in the inspector, if any (RES-06). */
  selected: number | null;
  /** A row was chosen: by pointer, by an arrow key while the inspector is open, or by Enter
   *  (which also moves focus into the inspector). */
  onSelect: (row: R, how: "pointer" | "arrow" | "enter") => void;
  /** Escape on a row closes the inspector. */
  onClose: () => void;
};

// A results view (RES-01, RES-02, RES-03): rows come from Rust a page at a time, only the rows on
// screen are in the DOM, and sorting runs in SQL. aria-rowcount and aria-rowindex give screen
// readers each row's place in the whole view, not just in the rows that are rendered.
export function ResultsTable<R extends { id: number }>({ view, cols, filter, scroller, onTotals, onClearFilter, empty, rowKey, selected, onSelect, onClose }: Props<R>) {
  const [sort, setSort] = useState<Sort | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [unfiltered, setUnfiltered] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [, setTick] = useState(0);
  const pages = useRef(new Map<number, R[]>());
  const loading = useRef(new Set<number>());
  // Bumped on every sort or filter change: an answer for an older order or filter is dropped.
  const gen = useRef(0);
  // After a sort or filter change the old rows stay on screen until the new first page
  // arrives, so typing a filter doesn't flash the table empty.
  const [stale, setStale] = useState(false);
  const staleRef = useRef(false);
  const totalsCb = useRef(onTotals);
  totalsCb.current = onTotals;
  const body = useRef<HTMLTableSectionElement>(null);
  const [margin, setMargin] = useState(0);
  const scrollerRef = useRef(scroller);
  scrollerRef.current = scroller;
  // Roving focus: one row is in the Tab order; the arrow keys move it (2.1.1).
  const [focusIdx, setFocusIdx] = useState(0);
  const wantFocus = useRef<number | null>(null);

  const load = useCallback(
    (page: number, fresh = false) => {
      if (!fresh && (staleRef.current || pages.current.has(page))) return;
      if (loading.current.has(page)) return;
      loading.current.add(page);
      const g = gen.current;
      resultsQuery({ view, sort, filter, offset: page * PAGE, limit: PAGE })
        .then((p) => {
          if (g !== gen.current) return;
          if (staleRef.current) {
            pages.current.clear();
            staleRef.current = false;
            setStale(false);
          }
          pages.current.set(page, p.rows.rows as unknown as R[]);
          setTotal(p.total);
          setUnfiltered(p.unfiltered);
          setError(null);
          setTick((t) => t + 1);
          totalsCb.current({ total: p.total, unfiltered: p.unfiltered });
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

  // A new order or filter starts again from the top.
  useEffect(() => {
    gen.current += 1;
    loading.current.clear();
    if (pages.current.size) {
      staleRef.current = true;
      setStale(true);
    }
    scrollerRef.current?.scrollTo({ top: 0 });
    setFocusIdx(0);
    load(0, true);
  }, [load]);

  // Where the rows start inside the scroll area: under the top space and the header row.
  useLayoutEffect(() => {
    if (!scroller) return;
    const measure = () => {
      const b = body.current;
      if (b) setMargin(b.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(scroller);
    return () => ro.disconnect();
  }, [scroller, total === null]);

  const v = useVirtualizer({
    count: total ?? 0,
    getScrollElement: () => scroller,
    estimateSize: () => ROW_H,
    overscan: 12,
    scrollMargin: margin,
  });
  const items = v.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? 0;

  useEffect(() => {
    if (!total) return;
    for (let p = Math.floor(first / PAGE); p <= Math.floor(last / PAGE); p++) load(p);
  }, [first, last, total, load]);

  const rowAt = (i: number): R | undefined => pages.current.get(Math.floor(i / PAGE))?.[i % PAGE];

  // After an arrow key, focus follows to the new row once it is rendered.
  useEffect(() => {
    const n = wantFocus.current;
    if (n == null) return;
    const tr = body.current?.querySelector<HTMLTableRowElement>(`tr[data-index="${n}"][data-key]`);
    if (tr) {
      wantFocus.current = null;
      tr.focus({ preventScroll: true });
    }
  });

  const onRowKey = (e: KeyboardEvent<HTMLTableRowElement>, i: number, r: R) => {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const next = Math.max(0, Math.min((total ?? 1) - 1, i + (e.key === "ArrowDown" ? 1 : -1)));
      if (next === i) return;
      setFocusIdx(next);
      wantFocus.current = next;
      v.scrollToIndex(next, { align: "auto" });
      const nr = rowAt(next);
      if (selected != null && nr) onSelect(nr, "arrow");
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onSelect(r, "enter");
    } else if (e.key === "Escape" && selected != null) {
      e.preventDefault();
      onClose();
    }
  };

  const sortBy = (c: Col<R>) => {
    if (!c.sort) return;
    // Ascending, then descending, then the view's natural order.
    const next: Sort | null = sort?.col !== c.sort ? { col: c.sort, desc: false } : !sort.desc ? { col: c.sort, desc: true } : null;
    setSort(next);
    announce(next ? `Sorted by ${c.header}, ${next.desc ? "descending" : "ascending"}.` : "Sort cleared.");
  };

  const span = cols.length;
  const head = (
    <thead>
      <tr aria-rowindex={1}>
        {cols.map((c) => {
          const on = c.sort && sort?.col === c.sort;
          return (
            <th key={c.id} className={c.num ? "num" : undefined} aria-sort={on ? (sort!.desc ? "descending" : "ascending") : undefined}>
              {c.header === "" ? (
                <span className="sr-only">Notes</span>
              ) : c.sort ? (
                <button type="button" className="th-sort" onClick={() => sortBy(c)}>
                  {c.header}
                  {on && (sort!.desc ? <ArrowDown {...ic} /> : <ArrowUp {...ic} />)}
                </button>
              ) : (
                c.header
              )}
            </th>
          );
        })}
      </tr>
    </thead>
  );

  let rows: ReactNode;
  if (error && total === null) {
    rows = (
      <tr className="inline-state">
        <td colSpan={span}>
          <div className="state" role="alert">
            <AlertCircle {...ic} />
            <div className="state-title">Results could not be loaded</div>
            <div className="state-text">{error}</div>
            <button type="button" className="btn" onClick={() => { setError(null); gen.current += 1; pages.current.clear(); loading.current.clear(); load(0, true); }}>
              <RefreshCw {...ic} />Retry
            </button>
          </div>
        </td>
      </tr>
    );
  } else if (total === null) {
    rows = Array.from({ length: 16 }, (_, i) => (
      <tr key={i} aria-hidden="true">
        {cols.map((c, j) => <td key={c.id}><div className="skeleton" style={{ height: 10, width: `${30 + ((i * 13 + j * 29) % 60)}%` }} /></td>)}
      </tr>
    ));
  } else if (total === 0 && filter && unfiltered) {
    // RES-04: the filter leaves no rows, but the view has some.
    rows = (
      <tr className="inline-state">
        <td colSpan={span}>
          <div className="state" style={{ padding: "var(--space-8) var(--space-6)" }}>
            <SearchX {...ic} />
            <div className="state-title">No rows match this filter</div>
            <div className="state-text">None of the {unfiltered.toLocaleString("en-US")} rows in this view match. Change the filter or clear it.</div>
            <div style={{ paddingTop: "var(--space-2)" }}>
              <button type="button" className="btn" onClick={onClearFilter}>Clear filter</button>
            </div>
          </div>
        </td>
      </tr>
    );
  } else if (total === 0) {
    rows = (
      <tr className="inline-state">
        <td colSpan={span}>
          <div className="state" style={{ padding: "var(--space-8) var(--space-6)" }}>
            <empty.icon {...ic} />
            <div className="state-title">{empty.title}</div>
            <div className="state-text">{empty.text}</div>
            {empty.action && <div style={{ paddingTop: "var(--space-2)" }}>{empty.action}</div>}
          </div>
        </td>
      </tr>
    );
  } else {
    // The roving row, or the first loaded row on screen when it has scrolled out of the DOM.
    const tabIdx = items.some((it) => it.index === focusIdx && rowAt(it.index)) ? focusIdx : items.find((it) => rowAt(it.index))?.index;
    const top = items.length ? items[0].start - margin : 0;
    const bottom = items.length ? v.getTotalSize() - (items[items.length - 1].end - margin) : 0;
    rows = (
      <>
        {top > 0 && <tr aria-hidden="true"><td colSpan={span} style={{ height: top, padding: 0, border: 0 }} /></tr>}
        {items.map((it) => {
          const r = rowAt(it.index);
          const key = r ? rowKey(r) : undefined;
          return (
            <tr
              key={r ? r.id : `p${it.index}`}
              data-index={it.index}
              data-key={key}
              ref={v.measureElement}
              aria-rowindex={it.index + 2}
              aria-selected={r ? key === selected : undefined}
              tabIndex={r ? (it.index === tabIdx ? 0 : -1) : undefined}
              onFocus={r ? () => setFocusIdx(it.index) : undefined}
              onClick={r ? () => onSelect(r, "pointer") : undefined}
              onKeyDown={r ? (e) => onRowKey(e, it.index, r) : undefined}
            >
              {cols.map((c, j) => {
                const cls = [c.num && "num", c.data && "data", c.id === "host" && "host"].filter(Boolean).join(" ") || undefined;
                if (!r) return <td key={c.id}><div className="skeleton" style={{ height: 10, width: `${30 + ((it.index * 13 + j * 29) % 60)}%` }} /></td>;
                return <td key={c.id} className={cls} title={c.title?.(r)}>{c.cell(r)}</td>;
              })}
            </tr>
          );
        })}
        {bottom > 0 && <tr aria-hidden="true"><td colSpan={span} style={{ height: bottom, padding: 0, border: 0 }} /></tr>}
      </>
    );
  }

  return (
    <>
      {error && total !== null && (
        <div className="page" style={{ paddingBottom: "var(--space-3)" }}>
          <div className="callout callout-err" role="alert"><span>{error}</span></div>
        </div>
      )}
      <table className="dt selectable" aria-rowcount={total != null && total > 0 ? total + 1 : undefined} aria-busy={stale || undefined}>
        {head}
        <tbody ref={body}>{rows}</tbody>
      </table>
    </>
  );
}
