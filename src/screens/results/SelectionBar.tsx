import { Copy } from "lucide-react";
import { showKeys } from "../../state/commands";
import { fmt } from "../../ui/format";
import { Popover } from "../../ui/Popover";
import type { CopyKind } from "./columns";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** Copies the first kind of the view: what the shortcut does. */
export const COPY_KEYS = "Ctrl+Shift+C";

type Props = {
  count: number;
  kinds: CopyKind[];
  /** What the last copy did, shown for a few seconds in place of the count. */
  status: string | null;
  onCopy: (kind: CopyKind) => void;
  onClear: () => void;
};

const label = (k: CopyKind) => `Copy ${k.many}`;

// RES-08: what to do with the checked rows. It shows only while rows are checked (live-hosts.html:
// "3 selected" and "Copy URLs"). A view with one kind to copy gets a button; one with several, a
// menu, so the bar keeps its width beside the filter.
export function SelectionBar({ count, kinds, status, onCopy, onClear }: Props) {
  if (count === 0) return null;
  const [main] = kinds;
  return (
    <>
      <span className="label muted sel-info">
        {/* The screen reader hears each change through the status message, not this text. */}
        {status ?? `${fmt(count)} selected`}
      </span>
      {kinds.length === 1 ? (
        <button type="button" className="btn btn-sm" aria-keyshortcuts="Control+Shift+C" title={`${label(main)} (${showKeys(COPY_KEYS)})`} onClick={() => onCopy(main)}>
          <Copy {...ic} />{label(main)}
        </button>
      ) : (
        <Popover trigger={<><Copy {...ic} />Copy</>} panelLabel="Copy checked rows" width={260}>
          {(close) => (
            <ul className="saved-list">
              {kinds.map((k, i) => (
                <li key={k.what}>
                  <button
                    type="button"
                    className="menu-item"
                    aria-keyshortcuts={i === 0 ? "Control+Shift+C" : undefined}
                    onClick={() => {
                      close();
                      onCopy(k);
                    }}
                  >
                    {label(k)}
                    {i === 0 && <span className="kbd" aria-hidden="true">{showKeys(COPY_KEYS)}</span>}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </Popover>
      )}
      <button type="button" className="btn btn-sm btn-plain" aria-label="Clear selection" onClick={onClear}>Clear</button>
    </>
  );
}
