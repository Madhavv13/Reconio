import { useEffect, useRef, useState } from "react";
import { resultsQuery, type Sort, type View } from "../../ipc";
import { announce } from "../../ui/a11y";
import { fmt } from "../../ui/format";
import type { Totals } from "./usePagedRows";

/** How often the totals are read while a run is going (RES-10). */
const POLL_MS = 2000;
/** NFR-A3: the screen reader hears about new rows at most this often. */
const ANNOUNCE_MS = 5000;

type Args = {
  view: View;
  sort: Sort | null;
  filter: string;
  /** A run is adding rows now. */
  running: boolean;
  /** Rows in the snapshot the table shows. */
  shown: number | null;
  /** The newest totals, for the count in the bar. */
  onTotals: (t: Totals) => void;
  /** True when new rows can replace the table's rows without moving anything the user is using. */
  canLoad: () => boolean;
  /** Takes a new snapshot: the table starts again from the top with the new rows in it. */
  load: () => void;
};

// RES-10: while a run goes, asks Rust for the view's totals every couple of seconds. The table
// keeps its snapshot, so rows never appear above the viewport and the row the user selected or
// is reading stays where it is. Returns how many rows the run has added since: the "N new rows,
// show" button loads them. If the user is at the top with nothing checked or open, they load by
// themselves.
export function useNewRows({ view, sort, filter, running, shown, onTotals, canLoad, load }: Args): number {
  const key = `${view}|${sort?.col ?? ""}|${sort?.desc ?? ""}|${filter}`;
  const [latest, setLatest] = useState<{ key: string; total: number } | null>(null);
  const cb = useRef({ onTotals, canLoad, load });
  cb.current = { onTotals, canLoad, load };
  const wasRunning = useRef(false);
  const lastAnnounced = useRef(0);

  useEffect(() => {
    // One more read after the run ends, for the rows of its last moments.
    if (!running && !wasRunning.current) return;
    wasRunning.current = running;
    let live = true;
    const read = () =>
      resultsQuery({ view, sort, filter, offset: 0, limit: 1, as_of: null })
        .then((p) => {
          if (!live) return;
          setLatest({ key, total: p.total });
          cb.current.onTotals({ total: p.total, unfiltered: p.unfiltered, hidden: p.hidden });
        })
        // A read that fails is only a missed update: the next one tries again.
        .catch(() => {});
    read();
    if (!running) return () => void (live = false);
    const t = window.setInterval(read, POLL_MS);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, [running, view, sort, filter, key]);

  const pending = latest && latest.key === key && shown != null ? Math.max(0, latest.total - shown) : 0;

  useEffect(() => {
    if (pending <= 0) return;
    if (cb.current.canLoad()) {
      cb.current.load();
      return;
    }
    const now = Date.now();
    if (now - lastAnnounced.current < ANNOUNCE_MS) return;
    lastAnnounced.current = now;
    announce(`${fmt(pending)} new ${pending === 1 ? "row" : "rows"}. Use Show new rows to load them.`);
  }, [pending]);

  return pending;
}
