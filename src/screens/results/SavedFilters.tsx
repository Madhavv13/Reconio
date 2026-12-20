import { useRef, useState } from "react";
import { Bookmark, BookmarkPlus, Trash2 } from "lucide-react";
import { asAppError, type SavedFilter } from "../../ipc";
import { announce } from "../../ui/a11y";
import { Dialog } from "../../ui/Dialog";
import { Popover } from "../../ui/Popover";
import type { SavedFilters } from "./useSavedFilters";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

type MenuProps = {
  saved: SavedFilters;
  /** The filter the table shows now; it is the one "Save current filter" keeps. */
  active: string;
  onApply: (f: SavedFilter) => void;
  onSave: () => void;
};

// RES-05: the saved filters menu in the bar (live-hosts.html). Choosing one applies it; each has
// its own delete button.
export function SavedFiltersMenu({ saved, active, onApply, onSave }: MenuProps) {
  return (
    <Popover trigger={<><Bookmark {...ic} />Saved filters</>} panelLabel="Saved filters" width={320}>
      {(close) => (
        <>
          {saved.error && <div className="meta popover-note" role="alert">{saved.error}</div>}
          {!saved.error && !saved.list.length && <div className="meta muted popover-note">No saved filters in this view yet.</div>}
          {saved.list.length > 0 && (
            <ul className="saved-list">
              {saved.list.map((f) => (
                <li key={f.id} className="saved-item">
                  <button
                    type="button"
                    className="menu-item saved-apply"
                    aria-current={f.query === active ? "true" : undefined}
                    onClick={() => {
                      close();
                      onApply(f);
                    }}
                  >
                    <span className="saved-name">{f.name}</span>
                    <span className="saved-query mono">{f.query}</span>
                  </button>
                  <button
                    type="button"
                    className="btn btn-plain btn-icon btn-sm"
                    aria-label={`Delete saved filter ${f.name}`}
                    onClick={() => {
                      close();
                      saved
                        .remove(f)
                        .then(() => announce(`Deleted the saved filter ${f.name}.`))
                        .catch((e) => announce(`The saved filter could not be deleted. ${asAppError(e).message}`));
                    }}
                  >
                    <Trash2 {...ic} />
                  </button>
                </li>
              ))}
            </ul>
          )}
          <div className="menu-sep" role="separator" />
          <button
            type="button"
            className="menu-item"
            disabled={!active}
            aria-describedby={active ? undefined : "save-filter-hint"}
            onClick={() => {
              close();
              onSave();
            }}
          >
            <BookmarkPlus {...ic} />Save current filter
          </button>
          {!active && <div className="meta muted popover-note" id="save-filter-hint">Type a filter and press Enter to save it.</div>}
        </>
      )}
    </Popover>
  );
}

type DialogProps = {
  query: string;
  saved: SavedFilters;
  onClose: () => void;
};

/** Names the current filter and saves it. Rust refuses a name that is empty, too long or already used. */
export function SaveFilterDialog({ query, saved, onClose }: DialogProps) {
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const field = useRef<HTMLInputElement>(null);
  const named = name.trim() !== "";

  const save = async () => {
    // While it works the button is aria-disabled, not disabled, so focus stays on it (2.4.3).
    if (!named || busy) return;
    setBusy(true);
    setError(null);
    try {
      const f = await saved.save(name, query);
      announce(`Saved the filter ${f.name}.`);
      onClose();
    } catch (e) {
      setError(asAppError(e).message);
      setBusy(false);
      // Back to the field the message is about.
      field.current?.focus();
    }
  };

  return (
    <Dialog
      title="Save filter"
      onClose={onClose}
      actions={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn-primary" disabled={!named} aria-disabled={busy || undefined} onClick={save}>{busy ? "Saving" : "Save filter"}</button>
        </>
      }
    >
      <div className="field">
        <label className="field-label" htmlFor="sf-name">Name</label>
        <input
          className="input"
          id="sf-name"
          ref={field}
          value={name}
          maxLength={80}
          onChange={(e) => setName(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== "Enter") return;
            // The dialog closes and gives focus back to a button; without this the same Enter
            // would then press that button.
            e.preventDefault();
            void save();
          }}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? "sf-error" : "sf-hint"}
          autoComplete="off"
        />
        {error ? <span className="field-error" id="sf-error" role="alert">{error}</span> : <span className="field-hint" id="sf-hint">Up to 80 characters. Each name is used once per view.</span>}
      </div>
      <div className="field">
        <span className="field-label">Filter</span>
        <code className="mono saved-code">{query}</code>
      </div>
    </Dialog>
  );
}
