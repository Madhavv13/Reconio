import { useEffect, useRef } from "react";
import { ArrowDown, ArrowUp, Columns3, RotateCcw } from "lucide-react";
import { announce } from "../../ui/a11y";
import { Popover } from "../../ui/Popover";
import { colName } from "./columns";
import type { LayoutState } from "./useColumnLayout";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

type Col = { id: string; header: string; width: number };

// RES-02: show, hide and reorder columns. Move up and Move down are buttons, so reordering needs
// no dragging (2.5.7). The host column stays: it is the row's name.
export function ColumnsMenu({ layout }: { layout: LayoutState<Col> }) {
  // After a move, focus stays on the button that was used, or goes to its partner when the
  // column reached an end and the button is now disabled.
  const refocus = useRef<{ id: string; by: -1 | 1 } | null>(null);
  const root = useRef<HTMLUListElement>(null);

  useEffect(() => {
    const r = refocus.current;
    if (!r) return;
    refocus.current = null;
    const i = layout.all.findIndex((p) => p.col.id === r.id);
    const edge = r.by < 0 ? i === 0 : i === layout.all.length - 1;
    const want = edge ? (r.by < 0 ? "down" : "up") : r.by < 0 ? "up" : "down";
    root.current?.querySelector<HTMLElement>(`[data-col="${r.id}"] [data-move="${want}"]`)?.focus();
  });

  const move = (id: string, name: string, by: -1 | 1) => {
    const i = layout.all.findIndex((p) => p.col.id === id);
    refocus.current = { id, by };
    layout.move(id, by);
    announce(`${name} moved to position ${i + by + 1} of ${layout.all.length}.`);
  };

  return (
    <Popover
      trigger={<Columns3 {...ic} />}
      label="Columns"
      iconOnly
      panelLabel="Columns"
      width={320}
      // The saved layout is still being read: an edit now would be overwritten when it arrives.
      unavailable={!layout.ready}
    >
      {() => (
        <>
          <div className="meta muted popover-note">Show, hide and reorder columns.</div>
          <ul className="col-list" ref={root}>
            {layout.all.map((p, i) => {
              const name = colName(p.col);
              // The first column in the layout order is not special: the host column is, wherever it sits.
              const fixed = p.col.id === "host";
              return (
                <li key={p.col.id} data-col={p.col.id} className="col-item">
                  <label className="choice col-name">
                    <input
                      type="checkbox"
                      className="check"
                      checked={!p.hidden}
                      disabled={fixed}
                      onChange={(e) => {
                        layout.setHidden(p.col.id, !e.target.checked);
                        announce(`${name} column ${e.target.checked ? "shown" : "hidden"}.`);
                      }}
                    />
                    <span>{name}</span>
                    {fixed && <span className="meta faint">Always shown</span>}
                  </label>
                  <button
                    type="button"
                    className="btn btn-plain btn-icon btn-sm"
                    data-move="up"
                    aria-label={`Move ${name} up`}
                    disabled={i === 0}
                    onClick={() => move(p.col.id, name, -1)}
                  >
                    <ArrowUp {...ic} />
                  </button>
                  <button
                    type="button"
                    className="btn btn-plain btn-icon btn-sm"
                    data-move="down"
                    aria-label={`Move ${name} down`}
                    disabled={i === layout.all.length - 1}
                    onClick={() => move(p.col.id, name, 1)}
                  >
                    <ArrowDown {...ic} />
                  </button>
                </li>
              );
            })}
          </ul>
          <div className="menu-sep" role="separator" />
          <button
            type="button"
            className="menu-item"
            onClick={() => {
              layout.reset();
              announce("Columns reset to their default order and widths.");
            }}
          >
            <RotateCcw {...ic} />Reset columns
          </button>
        </>
      )}
    </Popover>
  );
}
