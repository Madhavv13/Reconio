import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, EyeOff, Play } from "lucide-react";
import { Screen } from "../../shell/Screen";
import type { FilterError, SavedFilter, Sort, View } from "../../ipc";
import { useEngagement } from "../../state/engagement";
import { useCommands, type Command } from "../../state/commands";
import { useRun } from "../../state/run";
import { announce, keepFocus } from "../../ui/a11y";
import { countRender } from "../../ui/renderCount";
import { fmt } from "../../ui/format";
import { ColumnsMenu } from "./ColumnsMenu";
import { DEFS, type Col } from "./columns";
import { FilterBar, FilterErrorNote } from "./FilterBar";
import { Inspector } from "./Inspector";
import { ResultsTable } from "./ResultsTable";
import { SaveFilterDialog, SavedFiltersMenu } from "./SavedFilters";
import { COPY_KEYS, SelectionBar } from "./SelectionBar";
import { presetFilter, useFilter } from "./useFilter";
import { useColumnLayout } from "./useColumnLayout";
import { useNewRows } from "./useNewRows";
import { usePagedRows, type Totals } from "./usePagedRows";
import { useResultActions } from "./useResultActions";
import { useSavedFilters } from "./useSavedFilters";
import { useSelection } from "./useSelection";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

const rowsWord = (n: number) => (n === 1 ? "row" : "rows");

/** A run in these states is adding rows. */
const ADDING = ["running", "pausing", "stopping"];

// RES-01: the three results views (subdomains.html, resolved.html, live-hosts.html).
export function ResultsScreen({ view, onPipeline, onView }: { view: View; onPipeline: () => void; onView: (v: View) => void }) {
  const { active } = useEngagement();
  const id = active?.engagement.id ?? "";
  // Another engagement starts with its own filters and rows.
  return <ResultsView key={id} scope={id} view={view} onPipeline={onPipeline} onView={onView} />;
}

type Row = { id: number; host: string };

/** Where the inspector replaces the table (layout.css, max-width 760px). */
const NARROW = "(max-width: 760px)";

function ResultsView({ view, scope, onPipeline, onView }: { view: View; scope: string; onPipeline: () => void; onView: (v: View) => void }) {
  countRender("ResultsView");
  const d = DEFS[view];
  const run = useRun().view;
  // The shell hands over a new onPipeline on every render; the table gets a stable one.
  const pipelineRef = useRef(onPipeline);
  pipelineRef.current = onPipeline;
  // RES-06: the host open in the inspector, by subdomain id, so new rows never move it (RES-10).
  // It is a different thing from the checked rows (RES-08), which are kept by row id.
  const [sel, setSel] = useState<{ id: number; host: string } | null>(null);
  const [focusSheet, setFocusSheet] = useState(0);
  const rowKey = d.key as (r: Row) => number;

  const selId = sel?.id;
  const select = useCallback(
    (r: Row, how: "pointer" | "arrow" | "enter") => {
      const id = rowKey(r);
      if (selId !== id) {
        setSel({ id, host: r.host });
        if (how !== "arrow") announce(`Inspector shows ${r.host}.`);
      }
      // In a narrow window the inspector replaces the table, so focus has to move into it.
      if (how === "enter" || (how === "pointer" && window.matchMedia(NARROW).matches)) setFocusSheet((n) => n + 1);
    },
    [selId, rowKey],
  );

  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const close = useCallback(() => {
    const id = selId;
    setSel(null);
    // The request to focus the inspector was for that opening; the next opening starts without it
    // (a later click on a row must not pull focus into the inspector, M4).
    setFocusSheet(0);
    // 2.4.3: back to the host's row (the one in the Tab order, when the host has several), or
    // to the table if it has scrolled away. A table that was hidden needs a few frames to render.
    let tries = 0;
    const back = () => {
      const tr = scroller?.querySelector<HTMLElement>(`tr[data-key="${id}"][tabindex="0"]`) ?? scroller?.querySelector<HTMLElement>(`tr[data-key="${id}"]`);
      if (tr) tr.focus({ preventScroll: true });
      else if (++tries < 10) requestAnimationFrame(back);
      else scroller?.focus();
    };
    requestAnimationFrame(back);
  }, [selId, scroller]);

  const showIn = (v: View, host: string) => {
    presetFilter(scope, v, `host:${host}`);
    onView(v);
  };

  const [totals, setTotals] = useState<Totals | null>(null);
  const [sort, setSort] = useState<Sort | null>(null);
  const f = useFilter(view, scope);
  const input = useRef<HTMLInputElement>(null);
  // Set when Enter, Escape, a chip or Clear applies a filter: the next totals are read out.
  const speak = useRef(false);
  const errorId = `filter-error-${view}`;

  const describe = useCallback(
    (t: Totals) => (f.active ? `${fmt(t.total)} of ${fmt(t.unfiltered)} ${rowsWord(t.unfiltered)} match the filter.` : `${fmt(t.total)} ${rowsWord(t.total)}, no filter.`),
    [f.active],
  );

  const onTotals = useCallback(
    (t: Totals) => {
      setTotals((o) => (o && o.total === t.total && o.unfiltered === t.unfiltered && o.hidden === t.hidden ? o : t));
      if (speak.current) {
        speak.current = false;
        announce(describe(t));
      }
    },
    [describe],
  );

  const onApplied = (e: FilterError | null, text: string) => {
    if (e) announce(`Filter error at character ${fmt(e.pos + 1)}: ${e.message}`);
    // The same filter again: no new rows come, so read out what is on screen now.
    else if (text.trim() === f.active && totals) announce(describe(totals));
    else speak.current = true;
  };

  const appliedRef = useRef(onApplied);
  appliedRef.current = onApplied;
  // The "Clear filter" button goes with the empty result: focus goes to the filter field first (2.4.3).
  const applyFilter = f.apply;
  const clear = useCallback(() => {
    input.current?.focus();
    void applyFilter("").then((e) => appliedRef.current(e, ""));
  }, [applyFilter]);
  const apply = (s: SavedFilter) => void f.apply(s.query).then((e) => onApplied(e, s.query));

  // "/" jumps to the filter (NAV-03): the shell registers that shortcut and focuses #results-filter.

  // ---------- rows, checked rows, columns (RES-02, RES-03, RES-08) ----------
  const pager = usePagedRows<Row>(view, sort, f.active, onTotals);
  const selection = useSelection(pager.total);
  const layout = useColumnLayout(view, d.cols as Col<Row>[]);
  const actions = useResultActions({ view, filter: f.active, snapshot: pager.snapshot, selection });
  // The row that last had focus: Ctrl+O opens its URL.
  const [cursor, setCursor] = useState<{ id: number; name: string } | null>(null);
  const name = d.name as (r: Row) => string;
  const onCursor = useCallback((r: Row | null) => setCursor(r && { id: r.id, name: name(r) }), [name]);
  const empty = useMemo(
    () => ({
      ...d.empty,
      action: (
        <button type="button" className={view === "live" ? "btn btn-lg" : "btn"} onClick={() => pipelineRef.current()}>
          {view === "live" && <Play {...ic} />}Go to pipeline
        </button>
      ),
    }),
    [d, view],
  );
  const [focusFirst, setFocusFirst] = useState(0);

  // Rows checked under another filter are not the rows the count and the copy describe.
  const clearChecked = selection.clear;
  useEffect(() => clearChecked(), [f.active, clearChecked]);
  const said = useRef(0);
  useEffect(() => {
    if (said.current === selection.count) return;
    said.current = selection.count;
    announce(selection.count ? `${fmt(selection.count)} selected.` : "Selection cleared.");
  }, [selection.count]);

  // ---------- saved filters (RES-05) ----------
  const saved = useSavedFilters(view);
  const [saving, setSaving] = useState(false);

  // ---------- new rows while a run goes (RES-10) ----------
  const pending = useNewRows({
    view,
    sort,
    filter: f.active,
    running: !!run && ADDING.includes(run.state),
    shown: pager.total,
    onTotals,
    // Not while the user has rows checked or open, has scrolled, or is working in the table.
    canLoad: () => {
      const at = document.activeElement;
      const inTable = !!scroller && at !== scroller && scroller.contains(at);
      return !pager.stale && selection.count === 0 && sel == null && !inTable && (scroller?.scrollTop ?? 0) < 8;
    },
    load: pager.restart,
  });
  const showNew = () => {
    pager.restart();
    setFocusFirst((n) => n + 1);
  };

  // ---------- commands and shortcuts (NAV-02, NAV-03) ----------
  const checked = selection.count > 0;
  const cmds: Command[] = [
    ...d.copy.map((k, i): Command => ({
      id: `results.copy.${k.what}`, group: "Results", label: `Copy ${k.many}`, keywords: "clipboard checked selected rows",
      keys: i === 0 ? COPY_KEYS : undefined, enabled: checked, run: () => void actions.copy(k),
    })),
    { id: "results.select-all", group: "Results", label: "Select all rows", keywords: "check", enabled: !!pager.total, run: selection.selectAll },
    { id: "results.clear-selection", group: "Results", label: "Clear selection", keywords: "uncheck", enabled: checked, run: selection.clear },
    { id: "results.save-filter", group: "Results", label: "Save current filter", keywords: "bookmark", enabled: !!f.active, run: () => setSaving(true) },
    { id: "results.show-new", group: "Results", label: "Show new rows", enabled: pending > 0, run: showNew },
    ...(view === "live"
      ? [{ id: "results.open", group: "Results", label: "Open in browser", keywords: "url", keys: "Ctrl+O", enabled: cursor != null, run: () => cursor && void actions.open(cursor) } satisfies Command]
      : []),
    ...saved.list.map((s): Command => ({ id: `filter.saved.${s.id}`, group: "Saved filters", label: s.query, keywords: s.name, mono: true, run: () => apply(s) })),
  ];
  useCommands(cmds, [view, checked, !!pager.total, !!f.active, pending > 0, cursor != null, saved.list]);

  const count = totals == null ? undefined : f.active ? `${fmt(totals.total)} of ${fmt(totals.unfiltered)}` : fmt(totals.total);
  return (
    <Screen
      title={d.title}
      count={count}
      tools={<FilterBar ref={input} label={d.title.toLowerCase()} placeholder={d.placeholder} chips={view === "live"} f={f} errorId={errorId} onApplied={onApplied} />}
      actions={
        <>
          <SelectionBar count={selection.count} kinds={d.copy} status={actions.status} onCopy={(k) => void actions.copy(k)} onClear={() => { selection.clear(); keepFocus(); }} />
          <SavedFiltersMenu saved={saved} active={f.active} onApply={apply} onSave={() => setSaving(true)} />
          <ColumnsMenu layout={layout} />
        </>
      }
      table={{ label: `${d.title} table`, ref: setScroller }}
      sheet={sel && <Inspector id={sel.id} host={sel.host} view={view} focusToken={focusSheet} onClose={close} onShowIn={showIn} />}
      overlay={
        pending > 0 && (
          <button type="button" className="btn btn-sm new-rows" onClick={showNew}>
            <ArrowDown {...ic} />{fmt(pending)} new {rowsWord(pending)}, show
          </button>
        )
      }
    >
      {f.error && <FilterErrorNote id={errorId} text={f.text} error={f.error} />}
      {/* SCOPE-07: a scope change put these hosts out of scope. They are kept, and no total counts them. */}
      {totals != null && totals.hidden > 0 && (
        <div className="page" id="hidden-by-scope">
          <div className="callout">
            <EyeOff {...ic} />
            <span>
              {fmt(totals.hidden)} {totals.hidden === 1 ? "host" : "hosts"} hidden by scope. A scope rule now puts {totals.hidden === 1 ? "it" : "them"} out of scope. They are kept and come back if the rule is removed.
            </span>
          </div>
        </div>
      )}
      <ResultsTable
        ready={layout.ready}
        cols={layout.shown}
        pager={pager}
        sort={sort}
        onSort={setSort}
        filter={f.active}
        scroller={scroller}
        onClearFilter={clear}
        rowKey={rowKey}
        rowName={name}
        selected={sel?.id ?? null}
        onSelect={select}
        onClose={close}
        selection={selection}
        onResize={layout.setWidth}
        focusToken={focusFirst}
        onCursor={onCursor}
        empty={empty}
      />
      {saving && <SaveFilterDialog query={f.active} saved={saved} onClose={() => setSaving(false)} />}
    </Screen>
  );
}
