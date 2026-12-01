import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { AlertCircle, ArrowDown, ArrowUp, RefreshCw, type LucideIcon } from "lucide-react";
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

type Props<R> = {
  view: View;
  cols: Col<R>[];
  /** The Screen's scroll area: the table virtualizes against it. */
  scroller: HTMLDivElement | null;
  /** Called with the view's row count whenever a page arrives. */
  onTotal: (n: number | null) => void;
  empty: Empty;
};

// A results view (RES-01, RES-02, RES-03): rows come from Rust a page at a time, only the rows on
// screen are in the DOM, and sorting runs in SQL. aria-rowcount and aria-rowindex give screen
// readers each row's place in the whole view, not just in the rows that are rendered.
export function ResultsTable<R extends { id: number }>({ view, cols, scroller, onTotal, empty }: Props<R>) {
  const [sort, setSort] = useState<Sort | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [, setTick] = useState(0);
  const pages = useRef(new Map<number, R[]>());
  const loading = useRef(new Set<number>());
  // Bumped on every sort change: an answer for an older order is dropped.
  const gen = useRef(0);
  const body = useRef<HTMLTableSectionElement>(null);
  const [margin, setMargin] = useState(0);
  const scrollerRef = useRef(scroller);
  scrollerRef.current = scroller;

  const ensure = useCallback(
    (page: number) => {
      if (pages.current.has(page) || loading.current.has(page)) return;
      loading.current.add(page);
      const g = gen.current;
      resultsQuery({ view, sort, offset: page * PAGE, limit: PAGE })
        .then((p) => {
          if (g !== gen.current) return;
          pages.current.set(page, p.rows.rows as unknown as R[]);
          setTotal(p.total);
          setError(null);
          setTick((t) => t + 1);
        })
        .catch((e) => g === gen.current && setError(asAppError(e).message))
        .finally(() => g === gen.current && loading.current.delete(page));
    },
    [view, sort],
  );

  // A new order starts again from the top.
  useEffect(() => {
    gen.current += 1;
    pages.current.clear();
    loading.current.clear();
    setTotal(null);
    scrollerRef.current?.scrollTo({ top: 0 });
    ensure(0);
  }, [ensure]);

  useEffect(() => onTotal(total), [total, onTotal]);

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
    for (let p = Math.floor(first / PAGE); p <= Math.floor(last / PAGE); p++) ensure(p);
  }, [first, last, total, ensure]);

  const rowAt = (i: number): R | undefined => pages.current.get(Math.floor(i / PAGE))?.[i % PAGE];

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
            <button type="button" className="btn" onClick={() => { setError(null); gen.current += 1; pages.current.clear(); loading.current.clear(); ensure(0); }}>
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
    const top = items.length ? items[0].start - margin : 0;
    const bottom = items.length ? v.getTotalSize() - (items[items.length - 1].end - margin) : 0;
    rows = (
      <>
        {top > 0 && <tr aria-hidden="true"><td colSpan={span} style={{ height: top, padding: 0, border: 0 }} /></tr>}
        {items.map((it) => {
          const r = rowAt(it.index);
          return (
            <tr key={r ? r.id : `p${it.index}`} data-index={it.index} ref={v.measureElement} aria-rowindex={it.index + 2}>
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
      <table className="dt" aria-rowcount={total != null && total > 0 ? total + 1 : undefined}>
        {head}
        <tbody ref={body}>{rows}</tbody>
      </table>
    </>
  );
}
