import { Fragment, memo, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { defaultRangeExtractor, useVirtualizer, type Range } from "@tanstack/react-virtual";
import { AlertCircle, ArrowDown, ArrowUp, RefreshCw, SearchX, type LucideIcon } from "lucide-react";
import type { Sort } from "../../ipc";
import { ROW_HEIGHT, useDensity } from "../../state/prefs";
import { announce } from "../../ui/a11y";
import { countRender } from "../../ui/renderCount";
import { fmt } from "../../ui/format";
import { ColumnResizer } from "./ColumnResizer";
import { colName, type Col } from "./columns";
import type { Placed } from "./useColumnLayout";
import type { Paged } from "./usePagedRows";
import type { RowSelection } from "./useSelection";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** Rows the table keeps rendered beyond the screen, above and below. */
const OVERSCAN = 12;
/** The checkbox column, as wide as the design system's .check-col. */
const CHECK_W = 44;

type Empty = { icon: LucideIcon; title: string; text: string; action?: ReactNode };

type Props<R> = {
  /** False until the saved column layout is read: the table shows its skeleton so columns don't jump. */
  ready: boolean;
  /** The columns to show, in order, with their widths (RES-02). */
  cols: Placed<Col<R>>[];
  pager: Paged<R>;
  sort: Sort | null;
  onSort: (s: Sort | null) => void;
  /** A valid filter in the §13 language (RES-04); empty for none. */
  filter: string;
  /** The Screen's scroll area: the table virtualizes against it. */
  scroller: HTMLDivElement | null;
  /** Shown in the no-match state when a filter leaves no rows. */
  onClearFilter: () => void;
  empty: Empty;
  /** The host a row belongs to: every row of one host is open together in the inspector (all its ports). */
  rowKey: (row: R) => number;
  /** What the row's checkbox is called. */
  rowName: (row: R) => string;
  /** The host open in the inspector, if any (RES-06). It is not the same as the checked rows. */
  selected: number | null;
  /** A row was chosen: by pointer, by an arrow key while the inspector is open, or by Enter
   *  (which also moves focus into the inspector). */
  onSelect: (row: R, how: "pointer" | "arrow" | "enter") => void;
  /** Escape on a row closes the inspector. */
  onClose: () => void;
  /** The checked rows (RES-08). */
  selection: RowSelection;
  /** A column was dragged or keyed to a new width; null puts it back to its own width. */
  onResize: (id: string, px: number | null) => void;
  /** Changes when focus should move to the first row ("show new rows"). */
  focusToken: number;
  /** The row that has focus, or null: Ctrl+O opens it. */
  onCursor: (row: R | null) => void;
};

// A results view (RES-01, RES-02, RES-03, RES-08): rows come from Rust a page at a time, only the
// rows on screen are in the DOM, and sorting runs in SQL. aria-rowcount and aria-rowindex give
// screen readers each row's place in the whole view, not just in the rows that are rendered.
//
// It stays a table with one tab stop on its rows rather than role="grid" (NFR-A2): a grid asks for
// cell-by-cell arrow navigation and puts a screen reader into forms mode, which would cost its
// users the table reading commands they use on these results.
//
// Memoised: Results passes stable props, so a render of the screen that changes nothing the table
// shows (a run's state, the sidebar counts) does not redraw the rows.
function ResultsTableImpl<R extends { id: number }>({
  ready, cols, pager, sort, onSort, filter, scroller, onClearFilter, empty, rowKey, rowName, selected, onSelect, onClose, selection, onResize, focusToken, onCursor,
}: Props<R>) {
  countRender("ResultsTable");
  const { total, unfiltered, error, stale, rowAt } = pager;
  const density = useDensity();
  const rowH = ROW_HEIGHT[density];
  // The row that has keyboard focus, or null when focus is outside the rows. It is kept in the
  // DOM however far it scrolls, so scrolling never drops focus to the page body (2.4.3).
  const [focusedRow, setFocusedRow] = useState<number | null>(null);
  const body = useRef<HTMLTableSectionElement>(null);
  const [margin, setMargin] = useState(0);
  const scrollerRef = useRef(scroller);
  scrollerRef.current = scroller;
  // Roving focus: one row is in the Tab order; the arrow keys move it (2.1.1).
  const [focusIdx, setFocusIdx] = useState(0);
  const wantFocus = useRef<number | null>(null);
  const cursorCb = useRef(onCursor);
  cursorCb.current = onCursor;
  const help = useId();
  const all = useRef<HTMLInputElement>(null);

  // A restart (new order, filter or snapshot) goes back to the top.
  useEffect(() => {
    scrollerRef.current?.scrollTo({ top: 0 });
    setFocusIdx(0);
    cursorCb.current(null);
  }, [pager.epoch]);

  useEffect(() => {
    if (focusToken > 0) {
      wantFocus.current = 0;
      setFocusIdx(0);
    }
  }, [focusToken]);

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

  const rangeExtractor = useCallback(
    (range: Range) => {
      const idx = defaultRangeExtractor(range);
      if (focusedRow == null || focusedRow >= range.count || idx.includes(focusedRow)) return idx;
      return [...idx, focusedRow].sort((a, b) => a - b);
    },
    [focusedRow],
  );
  const v = useVirtualizer({
    count: total ?? 0,
    getScrollElement: () => scroller,
    estimateSize: () => rowH,
    overscan: OVERSCAN,
    scrollMargin: margin,
    rangeExtractor,
  });
  // A new density is a new row height: measure the rows again.
  useEffect(() => v.measure(), [rowH]); // eslint-disable-line react-hooks/exhaustive-deps
  const items = v.getVirtualItems();
  // The rows around the screen. The focused row may be far from them and must not make the
  // pager load every page in between.
  const near = v.range ? items.filter((it) => it.index >= v.range!.startIndex - OVERSCAN && it.index <= v.range!.endIndex + OVERSCAN) : items;
  const first = near[0]?.index ?? 0;
  const last = near[near.length - 1]?.index ?? 0;

  useEffect(() => {
    if (total) pager.ensure(first, last);
  }, [first, last, total, stale, pager.ensure]);

  // After an arrow key, focus follows to the new row once it is rendered. Rows from the order
  // before a restart don't count: they are about to be replaced.
  useEffect(() => {
    const n = wantFocus.current;
    if (n == null || stale) return;
    const tr = body.current?.querySelector<HTMLTableRowElement>(`tr[data-index="${n}"][data-key]`);
    if (tr) {
      wantFocus.current = null;
      tr.focus({ preventScroll: true });
    }
  });

  // The header checkbox shows a dash when only some rows are checked. Only a script can set that.
  useEffect(() => {
    if (all.current) all.current.indeterminate = selection.count > 0 && !selection.all;
  });

  const move = (to: number) => {
    setFocusIdx(to);
    wantFocus.current = to;
    v.scrollToIndex(to, { align: "auto" });
  };

  /** Rows that fit on screen, less one so the last row stays in view after PageDown. */
  const pageRows = () => Math.max(1, Math.floor((scrollerRef.current?.clientHeight ?? 0) / rowH) - 1);

  const onRowKey = (e: KeyboardEvent<HTMLTableRowElement>, i: number, r: R) => {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "a") {
      e.preventDefault();
      selection.selectAll();
      return;
    }
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const jump: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: pageRows(), PageUp: -pageRows() };
    if (e.key === "Home" || e.key === "End" || e.key in jump) {
      e.preventDefault();
      const last = (total ?? 1) - 1;
      const next = Math.max(0, Math.min(last, e.key === "Home" ? 0 : e.key === "End" ? last : i + jump[e.key]));
      if (next === i) return;
      const nr = rowAt(next);
      // Shift and an arrow key check the row left and the row reached: a range, one step at a time.
      const step = e.key === "ArrowDown" || e.key === "ArrowUp";
      if (e.shiftKey && nr && step) selection.check([r.id, nr.id]);
      move(next);
      if (selected != null && nr && !e.shiftKey) onSelect(nr, "arrow");
    } else if (e.key === " ") {
      // Space checks the row, as in a list box with several choices; Enter opens it. On the row's
      // own checkbox (after a click) the checkbox does it, and doing it twice would undo it.
      if (e.target !== e.currentTarget) return;
      e.preventDefault();
      selection.toggle(r.id);
    } else if (e.key === "Enter") {
      e.preventDefault();
      onSelect(r, "enter");
    } else if (e.key === "Escape") {
      if (selected != null) {
        e.preventDefault();
        onClose();
      } else if (selection.count > 0) {
        e.preventDefault();
        selection.clear();
      }
    }
  };

  // Ctrl+A in the table region (the header, the scroll area, a sort button) checks every row, as it
  // does on a row; left alone it would select all the text of the page. Rows handle it themselves.
  const selectAll = selection.selectAll;
  useEffect(() => {
    if (!scroller) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || e.key.toLowerCase() !== "a" || e.defaultPrevented) return;
      const t = e.target as HTMLElement;
      if (t.closest("tr[data-key]") || ["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName) && !t.classList.contains("check")) return;
      e.preventDefault();
      selectAll();
    };
    scroller.addEventListener("keydown", onKey);
    return () => scroller.removeEventListener("keydown", onKey);
  }, [scroller, selectAll]);

  const onRowClick = (e: MouseEvent, r: R) => {
    // Ctrl or Cmd and a click checks the row without opening it, as in a file list.
    if (e.ctrlKey || e.metaKey) selection.toggle(r.id);
    else onSelect(r, "pointer");
  };

  const sortBy = (c: Col<R>) => {
    if (!c.sort) return;
    // Ascending, then descending, then the view's natural order.
    const next: Sort | null = sort?.col !== c.sort ? { col: c.sort, desc: false } : !sort.desc ? { col: c.sort, desc: true } : null;
    onSort(next);
    announce(next ? `Sorted by ${c.header}, ${next.desc ? "descending" : "ascending"}.` : "Sort cleared.");
  };

  // Columns plus the checkbox column and the filler that takes the width the columns leave.
  const span = cols.length + 2;
  const minWidth = CHECK_W + cols.reduce((n, p) => n + p.width, 0);
  const head = (
    <thead>
      <tr aria-rowindex={1}>
        <th className="check-col">
          <input
            ref={all}
            type="checkbox"
            className="check"
            aria-label={total ? `Select all ${fmt(total)} ${total === 1 ? "row" : "rows"}` : "Select all rows"}
            checked={selection.all}
            disabled={!total}
            onChange={() => (selection.all ? selection.clear() : selection.selectAll())}
          />
        </th>
        {cols.map((p) => {
          const c = p.col;
          const on = c.sort && sort?.col === c.sort;
          return (
            <th key={c.id} className={["rz", c.num && "num"].filter(Boolean).join(" ")} aria-sort={on ? (sort!.desc ? "descending" : "ascending") : undefined}>
              {c.header === "" ? (
                <span className="sr-only">Notes</span>
              ) : c.sort ? (
                <button type="button" className="th-sort" onClick={() => sortBy(c)}>
                  <span className="th-label">{c.header}</span>
                  {on && (sort!.desc ? <ArrowDown {...ic} /> : <ArrowUp {...ic} />)}
                </button>
              ) : (
                c.header
              )}
              <ColumnResizer name={colName(c)} width={p.width} onResize={(px) => onResize(c.id, px)} onReset={() => onResize(c.id, null)} />
            </th>
          );
        })}
        <th className="fill" aria-hidden="true" />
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
            <button
              type="button"
              className="btn"
              onClick={() => {
                // The Retry button goes when the rows reload: keep focus in the table region (2.4.3).
                scrollerRef.current?.focus({ preventScroll: true });
                pager.retry();
              }}
            >
              <RefreshCw {...ic} />Retry
            </button>
          </div>
        </td>
      </tr>
    );
  } else if (total === null || !ready) {
    rows = Array.from({ length: 16 }, (_, i) => (
      <tr key={i} aria-hidden="true">
        <td className="check-col"><div className="skeleton" style={{ width: 16, height: 16 }} /></td>
        {cols.map((p, j) => <td key={p.col.id}><div className="skeleton" style={{ height: 10, width: `${30 + ((i * 13 + j * 29) % 60)}%` }} /></td>)}
        <td className="fill" />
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
        {items.map((it, n) => {
          const r = rowAt(it.index);
          const key = r ? rowKey(r) : undefined;
          const checked = r ? selection.has(r.id) : false;
          // The focused row can be far from the others: a spacer stands in for the rows between.
          const gap = n > 0 && it.index !== items[n - 1].index + 1 ? it.start - items[n - 1].end : 0;
          return (
            <Fragment key={r ? r.id : `p${it.index}`}>
            {gap > 0 && <tr aria-hidden="true"><td colSpan={span} style={{ height: gap, padding: 0, border: 0 }} /></tr>}
            <tr
              data-index={it.index}
              data-key={key}
              data-checked={checked || undefined}
              ref={v.measureElement}
              aria-rowindex={it.index + 2}
              aria-selected={r ? key === selected : undefined}
              tabIndex={r ? (it.index === tabIdx ? 0 : -1) : undefined}
              onFocus={
                r
                  ? () => {
                      setFocusIdx(it.index);
                      setFocusedRow(it.index);
                      cursorCb.current(r);
                    }
                  : undefined
              }
              onBlur={(e) => {
                if (!body.current?.contains(e.relatedTarget as Node | null)) setFocusedRow(null);
              }}
              onClick={r ? (e) => onRowClick(e, r) : undefined}
              onKeyDown={r ? (e) => onRowKey(e, it.index, r) : undefined}
            >
              <td className="check-col">
                {r ? (
                  // Not a Tab stop: Space on the row does the same, and 40 rows of stops would bury the table.
                  <input
                    type="checkbox"
                    className="check"
                    tabIndex={-1}
                    aria-label={`Select ${rowName(r)}`}
                    checked={checked}
                    onChange={() => selection.toggle(r.id)}
                    onClick={(e) => e.stopPropagation()}
                  />
                ) : (
                  <div className="skeleton" style={{ width: 16, height: 16 }} />
                )}
              </td>
              {cols.map((p, j) => {
                const c = p.col;
                const cls = [c.num && "num", c.data && "data", c.id === "host" && "host"].filter(Boolean).join(" ") || undefined;
                if (!r) return <td key={c.id}><div className="skeleton" style={{ height: 10, width: `${30 + ((it.index * 13 + j * 29) % 60)}%` }} /></td>;
                return <td key={c.id} className={cls} title={c.title?.(r)}>{c.cell(r)}</td>;
              })}
              <td className="fill" />
            </tr>
            </Fragment>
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
      <p className="sr-only" id={help}>
        Up and Down move between rows. Home and End go to the first and last row, Page Up and Page Down move a page. Enter opens a row in the inspector. Space checks a row. Shift with Up or Down checks rows as you move. Control and A checks every row.
      </p>
      <table className={density === "compact" ? "dt selectable fixed compact" : "dt selectable fixed"} style={{ minWidth }} aria-describedby={help} aria-rowcount={total != null && total > 0 ? total + 1 : undefined} aria-busy={stale || undefined}>
        <colgroup>
          <col style={{ width: CHECK_W }} />
          {cols.map((p) => <col key={p.col.id} style={{ width: p.width }} />)}
          <col />
        </colgroup>
        {head}
        <tbody ref={body}>{rows}</tbody>
      </table>
    </>
  );
}

export const ResultsTable = memo(ResultsTableImpl) as typeof ResultsTableImpl;
