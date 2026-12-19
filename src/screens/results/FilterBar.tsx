import { forwardRef } from "react";
import { AlertCircle, Search } from "lucide-react";
import type { FilterError } from "../../ipc";
import { STATUS_CLASSES, statusValues, toggleStatus, type FilterState } from "./useFilter";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** The filter field's id: the "/" shortcut in the shell focuses it. */
export const FILTER_INPUT_ID = "results-filter";

const SHAPE: Record<string, string> = { "2xx": "s2xx", "3xx": "s3xx", "4xx": "s4xx", "5xx": "s5xx", err: "serr" };

type Props = {
  /** The view's name, for the search landmark ("Filter live hosts"). */
  label: string;
  placeholder: string;
  /** Live hosts shows the status-class chips (RES-04). */
  chips: boolean;
  f: FilterState;
  errorId: string;
  /** Enter, Escape or a chip applied `text` at once. */
  onApplied: (error: FilterError | null, text: string) => void;
};

// The filter controls in the floating bar (subdomains.html, resolved.html, live-hosts.html).
export const FilterBar = forwardRef<HTMLInputElement, Props>(function FilterBar({ label, placeholder, chips, f, errorId, onApplied }, ref) {
  const on = statusValues(f.text);
  const run = (t: string) => void f.apply(t).then((e) => onApplied(e, t));
  return (
    <div className="filter-tools" role="search" aria-label={`Filter ${label}`}>
      <label className="search">
        <Search {...ic} />
        <input
          ref={ref}
          id={FILTER_INPUT_ID}
          value={f.text}
          onChange={(e) => f.type(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              run(f.text);
            } else if (e.key === "Escape" && f.text) {
              e.preventDefault();
              run("");
            }
          }}
          placeholder={placeholder}
          aria-label="Filter query"
          aria-keyshortcuts="/"
          aria-invalid={f.error ? true : undefined}
          aria-describedby={f.error ? errorId : undefined}
          spellCheck={false}
          autoComplete="off"
        />
        <span className="kbd" aria-hidden="true">/</span>
      </label>
      {chips && (
        <div className="row chips" role="group" aria-label="Status class" style={{ gap: 4 }}>
          {STATUS_CLASSES.map((c) => (
            <button key={c} type="button" className="chip" aria-pressed={on.includes(c)} title={c === "err" ? "No response" : undefined} onClick={() => run(toggleStatus(f.text, c))}>
              <span className={`shape ${SHAPE[c]}`} aria-hidden="true" />
              <span className="mono">{c}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
});

/** RES-04: where the filter goes wrong and what was expected. It sticks under the bar, over the
 *  rows of the last valid filter, which stay on screen. */
export function FilterErrorNote({ id, text, error }: { id: string; text: string; error: FilterError }) {
  const chars = Array.from(text);
  const at = Math.min(error.pos, chars.length);
  const end = Math.min(at + error.len, chars.length);
  return (
    <div className="page filter-error">
      <div className="callout callout-err" id={id}>
        <AlertCircle {...ic} />
        <div className="stack" style={{ gap: "var(--space-1)" }}>
          <span>
            <span className="sr-only">Filter error at </span>Character {fmtPos(at)}: {error.message}
          </span>
          {end > at && (
            <code className="mono filter-error-text" aria-hidden="true">
              {chars.slice(0, at).join("")}
              <mark>{chars.slice(at, end).join("")}</mark>
              {chars.slice(end).join("")}
            </code>
          )}
        </div>
      </div>
    </div>
  );
}

const fmtPos = (i: number) => (i + 1).toLocaleString("en-US");
