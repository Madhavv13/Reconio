import { useRef, type ChangeEvent, type ReactNode } from "react";
import { Plus, X } from "lucide-react";
import type { ProgramField, ProgramIssue } from "../../ipc";
import { Segmented } from "../../ui/Segmented";
import { announce } from "../../ui/a11y";
import { MAX_HEADERS, PLATFORMS, type ProgramDraft } from "./draft";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;
const MONO = { fontFamily: "var(--font-mono)", fontSize: 13 } as const;

type Props = {
  /** Makes the element ids unique when two forms could be on screen. */
  prefix: string;
  draft: ProgramDraft;
  onChange: (d: ProgramDraft) => void;
  /** The problems Rust found with the last save or check. */
  issues: ProgramIssue[];
  onIssues: (issues: ProgramIssue[]) => void;
};

type Aria = { id: string; "aria-invalid"?: true; "aria-describedby": string };

/** One labelled control with its hint, or its error in place of the hint (3.3.1, 3.3.3). */
function Field({ id, label, hint, error, wide, children }: { id: string; label: string; hint: ReactNode; error?: string; wide?: boolean; children: (a: Aria) => ReactNode }) {
  return (
    <div className="field" style={wide ? { gridColumn: "1 / -1" } : undefined}>
      <label className="field-label" htmlFor={id}>{label}</label>
      {children({ id, "aria-invalid": error ? true : undefined, "aria-describedby": `${id}-h` })}
      {error ? <span className="field-error" id={`${id}-h`} role="alert">{error}</span> : <span className="field-hint" id={`${id}-h`}>{hint}</span>}
    </div>
  );
}

/** Moves focus to the first field marked invalid, so the person lands on the first thing to fix (3.3.1). */
export function focusFirstInvalid(root: HTMLElement | null) {
  requestAnimationFrame(() => root?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus());
}

// The program profile form (ENG-09, ENG-10), used by New engagement and Engagement settings
// (mockups engagement-new.html and engagement-settings.html). Rust validates; the form shows
// each problem on its field.
export function ProgramForm({ prefix: p, draft, onChange, issues, onIssues }: Props) {
  const addButton = useRef<HTMLButtonElement>(null);
  const msg = (f: ProgramField) => issues.find((i) => i.field === f)?.message;
  const rowMsg = (f: ProgramField, i: number) => issues.find((x) => x.field === f && x.index === i)?.message;

  /** Applies a change and drops the problems it answers, so a fixed field stops showing its error. */
  const edit = (patch: Partial<ProgramDraft>, ...fields: ProgramField[]) => {
    onChange({ ...draft, ...patch });
    if (issues.some((i) => fields.includes(i.field))) onIssues(issues.filter((i) => !fields.includes(i.field)));
  };
  /** The value and change handler of a text control; a change clears that field's problem. */
  const bind = (key: "url" | "handle" | "scopeCopiedAt" | "rules" | "userAgent", field: ProgramField) => ({
    value: draft[key],
    onChange: (e: ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) => edit({ [key]: e.target.value }, field),
  });

  const editHeader = (i: number, patch: Partial<ProgramDraft["headers"][number]>) => {
    onChange({ ...draft, headers: draft.headers.map((h, k) => (k === i ? { ...h, ...patch } : h)) });
    onIssues(issues.filter((x) => x.index !== i || (x.field !== "header_name" && x.field !== "header_value")));
  };
  const addHeader = () => {
    const n = draft.headers.length;
    if (n >= MAX_HEADERS) return;
    onChange({ ...draft, headers: [...draft.headers, { name: "", value: "" }] });
    announce(`Header ${n + 1} added. ${n + 1} of ${MAX_HEADERS}.`);
    requestAnimationFrame(() => document.getElementById(`${p}-hn${n}`)?.focus());
  };
  const removeHeader = (i: number) => {
    onChange({ ...draft, headers: draft.headers.filter((_, k) => k !== i) });
    // Rows shift up, so the row numbers in the problems no longer point at the same rows.
    onIssues(issues.filter((x) => x.field !== "headers" && x.field !== "header_name" && x.field !== "header_value"));
    announce(`Header ${i + 1} removed. ${draft.headers.length - 1} of ${MAX_HEADERS}.`);
    addButton.current?.focus();
  };

  const capError = msg("rate_cap");
  const headersError = msg("headers");

  return (
    <>
      <div className="cols" style={{ gap: "var(--space-4)" }}>
        <Field id={`${p}-pf`} label="Platform" hint="Where the program is run.">
          {(a) => (
            <select className="select" {...a} value={draft.platform} onChange={(e) => edit({ platform: e.target.value as ProgramDraft["platform"] })}>
              <option value="">Not set</option>
              {PLATFORMS.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
            </select>
          )}
        </Field>
        <Field id={`${p}-pu`} label="Program URL" hint="The program page. It opens in your browser." error={msg("url")}>
          {(a) => <input className="input" {...a} {...bind("url", "url")} placeholder="https://app.intigriti.com/programs/…" spellCheck={false} style={MONO} />}
        </Field>
        <Field id={`${p}-ph`} label="Your handle" hint={<>Replaces <span className="mono">{"{handle}"}</span> in the header values and the User-Agent below.</>} error={msg("handle")}>
          {(a) => <input className="input" {...a} {...bind("handle", "handle")} placeholder="Your username on the platform" spellCheck={false} />}
        </Field>
        <Field id={`${p}-pd`} label="Scope copied on" hint="The day you copied the scope from the program page. Format YYYY-MM-DD." error={msg("scope_copied_at")}>
          {(a) => <input className="input" {...a} {...bind("scopeCopiedAt", "scope_copied_at")} inputMode="numeric" placeholder="YYYY-MM-DD" style={MONO} />}
        </Field>
      </div>

      <Field id={`${p}-pr`} label="Program rules" hint="Paste the rules word for word. They are kept as plain text, with line breaks, next to the scope. Up to 50,000 characters." error={msg("rules")}>
        {(a) => <textarea className="textarea" {...a} rows={6} {...bind("rules", "rules")} spellCheck={false} style={{ fontFamily: "var(--font-sans)", fontSize: 14 }} />}
      </Field>

      <div className="stack" style={{ gap: "var(--space-2)" }}>
        <span className="field-label" id={`${p}-lim`}>Limits for every run</span>
        <div className="row wrap" role="group" aria-labelledby={`${p}-lim`}>
          <div className="field" style={{ width: 140 }}>
            <label className="field-label" htmlFor={`${p}-rc`}>httpx rate cap</label>
            <input
              className="input"
              type="number"
              id={`${p}-rc`}
              min={1}
              step={1}
              value={draft.rateCap}
              onChange={(e) => edit({ rateCap: e.target.value }, "rate_cap")}
              placeholder="No cap"
              aria-invalid={capError ? true : undefined}
              aria-describedby={`${p}-rc-h`}
              style={MONO}
            />
          </div>
          <div className="field">
            <span className="field-label">Per</span>
            <div>
              <Segmented label="Per" value={draft.rateUnit} options={[{ value: "second", label: "second" }, { value: "minute", label: "minute" }]} onChange={(rateUnit) => edit({ rateUnit }, "rate_cap")} />
            </div>
          </div>
        </div>
        {capError ? (
          <span className="field-error" id={`${p}-rc-h`} role="alert">{capError}</span>
        ) : (
          <span className="field-hint" id={`${p}-rc-h`}>
            A run uses the lower of this and the profile's httpx rate, so a cap can slow a run but never speed it up. subfinder and dnsx do not contact the target, so they are not capped.
          </span>
        )}
      </div>

      <div className="stack" style={{ gap: "var(--space-2)" }}>
        <div className="row">
          <span className="field-label" id={`${p}-hl`}>Headers</span>
          <span className="spacer" />
          <span className="meta muted">{draft.headers.length} of {MAX_HEADERS}</span>
        </div>
        <div className="stack" style={{ gap: "var(--space-2)" }} role="group" aria-labelledby={`${p}-hl`}>
          {draft.headers.map((h, i) => {
            const nameErr = rowMsg("header_name", i);
            const valueErr = rowMsg("header_value", i);
            return (
              <div className="hdr-row" key={i}>
                <div className="field">
                  <input
                    className="input"
                    id={`${p}-hn${i}`}
                    aria-label={`Header ${i + 1} name`}
                    value={h.name}
                    onChange={(e) => editHeader(i, { name: e.target.value })}
                    placeholder="Name"
                    spellCheck={false}
                    aria-invalid={nameErr ? true : undefined}
                    aria-describedby={nameErr ? `${p}-hn${i}-h` : undefined}
                    style={MONO}
                  />
                  {nameErr && <span className="field-error" id={`${p}-hn${i}-h`} role="alert">{nameErr}</span>}
                </div>
                <div className="field">
                  <input
                    className="input"
                    id={`${p}-hv${i}`}
                    aria-label={`Header ${i + 1} value`}
                    value={h.value}
                    onChange={(e) => editHeader(i, { value: e.target.value })}
                    placeholder="Value"
                    spellCheck={false}
                    aria-invalid={valueErr ? true : undefined}
                    aria-describedby={valueErr ? `${p}-hv${i}-h` : undefined}
                    style={MONO}
                  />
                  {valueErr && <span className="field-error" id={`${p}-hv${i}-h`} role="alert">{valueErr}</span>}
                </div>
                <button type="button" className="btn btn-icon btn-plain" aria-label={`Remove header ${i + 1}`} title="Remove header" onClick={() => removeHeader(i)}>
                  <X {...ic} />
                </button>
              </div>
            );
          })}
        </div>
        <div className="row">
          {/* aria-disabled, not disabled: the button the person just used must keep focus. */}
          <button type="button" className="btn btn-sm" ref={addButton} aria-disabled={draft.headers.length >= MAX_HEADERS || undefined} onClick={addHeader}>
            <Plus {...ic} />Add header
          </button>
        </div>
        {headersError && <span className="field-error" role="alert">{headersError}</span>}
        <span className="field-hint" id={`${p}-hh`}>
          Sent with every httpx request, up to {MAX_HEADERS}. <span className="mono">{"{handle}"}</span> in a value is replaced with your handle. Host, Authorization, Cookie, Proxy-* and framing headers are not allowed.
        </span>
      </div>

      <Field id={`${p}-ua`} label="User-Agent" hint={<>Some programs ask for a fixed value, for example <span className="mono">Infomaniak-YWH-Bugbounty/{"{handle}"}</span>. It replaces httpx's random User-Agent.</>} error={msg("user_agent")}>
        {(a) => <input className="input" {...a} {...bind("userAgent", "user_agent")} placeholder="Leave empty to let httpx pick one" spellCheck={false} style={MONO} />}
      </Field>
    </>
  );
}
