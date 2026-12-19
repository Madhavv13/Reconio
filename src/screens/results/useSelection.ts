import { useCallback, useMemo, useState } from "react";
import type { Selection } from "../../ipc";

/** Checked rows, kept by id (RES-08). `all` means every row the filter keeps, and `ids` are then
 *  the rows unchecked since: "select all" never has to know which rows are loaded. */
type Checked = { all: boolean; ids: ReadonlySet<number> };

const NONE: Checked = { all: false, ids: new Set() };

export type RowSelection = {
  /** How many rows are checked. */
  count: number;
  /** Every row is checked, or none. The header checkbox shows a dash in between. */
  all: boolean;
  has: (id: number) => boolean;
  toggle: (id: number) => void;
  /** Checks rows, such as the ones a Shift+arrow key passes over. */
  check: (ids: number[]) => void;
  selectAll: () => void;
  clear: () => void;
  /** What Rust copies from: the same rows the count describes. */
  request: Selection;
};

// Which rows are checked in a results view. The checked rows are separate from the row open in
// the inspector (RES-06): checking never opens it, and opening it never checks.
export function useSelection(total: number | null): RowSelection {
  const [s, setS] = useState<Checked>(NONE);

  const toggle = useCallback((id: number) => {
    setS((o) => {
      const ids = new Set(o.ids);
      if (!ids.delete(id)) ids.add(id);
      return { all: o.all, ids };
    });
  }, []);

  const check = useCallback((ids: number[]) => {
    setS((o) => {
      const next = new Set(o.ids);
      // With "all", a row is checked when it is not in the set.
      for (const id of ids) {
        if (o.all) next.delete(id);
        else next.add(id);
      }
      return { all: o.all, ids: next };
    });
  }, []);

  const selectAll = useCallback(() => setS({ all: true, ids: new Set() }), []);
  const clear = useCallback(() => setS((o) => (o === NONE || (!o.all && !o.ids.size) ? o : NONE)), []);

  return useMemo(() => {
    const count = s.all ? Math.max(0, (total ?? 0) - s.ids.size) : s.ids.size;
    const request: Selection = s.all ? (s.ids.size ? { kind: "except", ids: [...s.ids] } : { kind: "all" }) : { kind: "ids", ids: [...s.ids] };
    return { count, all: total != null && total > 0 && count === total, has: (id) => s.all !== s.ids.has(id), toggle, check, selectAll, clear, request };
  }, [s, total, toggle, check, selectAll, clear]);
}
