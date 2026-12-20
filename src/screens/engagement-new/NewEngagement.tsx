import { useEffect, useRef, useState, type ReactNode } from "react";
import { ArrowLeft, ChevronDown, ChevronRight } from "lucide-react";
import { useEngagement } from "../../state/engagement";
import { programCheck, programSet, type AppError, type ProgramIssue } from "../../ipc";
import { announce } from "../../ui/a11y";
import { localDate, plural } from "../../ui/format";
import { ScopePreview, applyHintAction, usePreview } from "../scope/preview";
import { emptyDraft, isUntouched, profileOf } from "../program/draft";
import { ProgramForm, focusFirstInvalid } from "../program/ProgramForm";

type Props = {
  /** Called after the engagement is created and opened. */
  onCreated: () => void;
  /** App variant: Cancel goes back. Absent when there is no engagement to go back to. */
  onCancel?: () => void;
  /** Onboarding variant (step 4): a Back button and the "First engagement" card. */
  onBack?: () => void;
  /** Extra buttons in the footer, before the primary button. */
  footerExtra?: ReactNode;
};

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

// New engagement (ENG-01, SCOPE-02, SCOPE-12, ENG-04): name, client, the two scope lists
// as the program page publishes them, a live preview, an optional Program section (ENG-09,
// ENG-10), and the authorization checkbox. Used by the app (mockup engagement-new.html) and by
// onboarding step 4 (mockup onboarding-4-engagement.html), which has no Program section.
export function NewEngagement({ onCreated, onCancel, onBack, footerExtra }: Props) {
  const onboarding = !!onBack;
  const { create } = useEngagement();
  const [name, setName] = useState("");
  const [client, setClient] = useState("");
  const [texts, setTexts] = useState({ in: "", out: "" });
  const [authorized, setAuthorized] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<AppError | null>(null);
  const [today] = useState(localDate);
  const [programOpen, setProgramOpen] = useState(false);
  const [program, setProgram] = useState(() => emptyDraft(today));
  const [programIssues, setProgramIssues] = useState<ProgramIssue[]>([]);
  // The engagement exists but its program could not be saved: say so instead of leaving.
  const [programFailed, setProgramFailed] = useState<string | null>(null);
  const programBox = useRef<HTMLDivElement>(null);
  const preview = usePreview(texts.in, texts.out, true, setError);
  const nameField = useRef<HTMLInputElement>(null);
  const failure = useRef<HTMLDivElement>(null);

  // After a refusal focus goes to what it is about: the name field for a name problem, else the
  // message. The Create button keeps focus while it works, so focus is there until then (2.4.3).
  const refusedBySubmit = useRef(false);
  useEffect(() => {
    // Only a refusal of Create takes focus; a preview error appears while the user types.
    if (!error || !refusedBySubmit.current) return;
    refusedBySubmit.current = false;
    const nameProblem = error.code === "name_taken" || error.code === "invalid";
    (nameProblem ? nameField.current : failure.current)?.focus();
  }, [error]);

  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const profile = onboarding || isUntouched(program, today) ? null : profileOf(program);
      const issues = profile ? await programCheck(profile) : [];
      if (issues.length) {
        setProgramIssues(issues);
        setProgramOpen(true);
        announce(`Not created. Fix the ${plural(issues.length, "field")} marked under Program.`);
        focusFirstInvalid(programBox.current);
        return;
      }
      await create({ name, client: client || null, notes: null, in_text: texts.in, out_text: texts.out, authorized });
      if (profile) {
        try {
          await programSet(profile);
        } catch (e) {
          setProgramFailed((e as AppError).message);
          return;
        }
      }
      onCreated();
    } catch (e) {
      refusedBySubmit.current = true;
      setError(e as AppError);
    } finally {
      setBusy(false);
    }
  };

  const nameError = error && (error.code === "name_taken" || error.code === "invalid") ? error.message : null;
  // Not ready while the form is incomplete (disabled); busy only ignores clicks, so focus stays put.
  const ready = authorized && name.trim().length > 0;

  const card = (
    <section className={onboarding ? "panel onb-card" : "panel"} style={onboarding ? { width: 820 } : undefined}>
      <div className="panel-head">
        <h2 className="panel-title">{onboarding ? "First engagement" : "New engagement"}</h2>
        {!onboarding && <span className="meta muted">Creates its own database. Results are never shared between engagements.</span>}
      </div>
      <div className="panel-body stack" style={{ gap: "var(--space-5)" }}>
        <div className="cols" style={{ gap: "var(--space-4)" }}>
          <div className="field">
            <label className="field-label" htmlFor="e-name">Name</label>
            <input
              className="input"
              id="e-name"
              ref={nameField}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="acme.example"
              aria-invalid={nameError ? true : undefined}
              aria-describedby="e-name-h"
              autoFocus
            />
            {nameError ? (
              <span className="field-error" id="e-name-h">{nameError}</span>
            ) : (
              <span className="field-hint" id="e-name-h">Shown in the switcher and the window title.</span>
            )}
          </div>
          <div className="field">
            <label className="field-label" htmlFor="e-client">Client (optional)</label>
            <input className="input" id="e-client" value={client} onChange={(e) => setClient(e.target.value)} placeholder="Company or program" />
          </div>
        </div>

        <div className="stack" style={{ gap: "var(--space-2)" }}>
          <div className="cols" style={{ gap: "var(--space-4)" }}>
            <div className="field">
              <label className="field-label" htmlFor="e-in">In scope</label>
              <textarea className="textarea" id="e-in" rows={6} spellCheck={false} aria-describedby="e-scope-h" value={texts.in} onChange={(e) => setTexts({ ...texts, in: e.target.value })} placeholder={"acme.example\n*.acme.example"} />
            </div>
            <div className="field">
              <label className="field-label" htmlFor="e-out">Out of scope</label>
              <textarea className="textarea" id="e-out" rows={6} spellCheck={false} aria-describedby="e-scope-h" value={texts.out} onChange={(e) => setTexts({ ...texts, out: e.target.value })} placeholder={"- *.legacy.acme.example"} />
            </div>
          </div>
          <span className="field-hint" id="e-scope-h">
            Paste each list from the program page, one rule per line. Domains, wildcards, URLs, IPs and CIDR ranges are detected automatically.{" "}
            {onboarding ? "You can also import a file later in Scope." : "List bullets are ignored."}
          </span>
        </div>

        {preview && (preview.rules.length > 0 || preview.invalid.length > 0) && (
          <ScopePreview
            preview={preview}
            onAction={(a, r) => setTexts(applyHintAction(texts, a, r.source))}
            footnote="Nothing is saved until you create the engagement."
          />
        )}

        {!onboarding && (
          <div className="stack" style={{ gap: "var(--space-3)" }}>
            <div className="row">
              <button type="button" className="btn btn-plain" aria-expanded={programOpen} aria-controls="e-prog" onClick={() => setProgramOpen(!programOpen)}>
                {programOpen ? <ChevronDown {...ic} /> : <ChevronRight {...ic} />}Program (optional)
              </button>
              <span className="meta muted">Platform, rules, rate cap and headers for this program.</span>
            </div>
            <div className="program-box" id="e-prog" ref={programBox} hidden={!programOpen}>
              <ProgramForm prefix="e" draft={program} onChange={setProgram} issues={programIssues} onIssues={setProgramIssues} />
            </div>
          </div>
        )}

        <label className="choice" style={{ alignItems: "flex-start" }}>
          <input type="checkbox" className="check" checked={authorized} onChange={(e) => setAuthorized(e.target.checked)} style={{ marginTop: 2 }} />
          <span>
            <span className="body-strong">I am authorized to test this scope.</span>
            <br />
            <span className="meta muted">Reconio records your OS user name and the time with the engagement.</span>
          </span>
        </label>

        {programFailed && (
          <div className="callout callout-err" role="alert">
            <span>The engagement was created, but its program settings were not saved: {programFailed} Add them in Engagement settings, under Program.</span>
          </div>
        )}
        {error && !nameError && (
          <div className="callout callout-err" role="alert" tabIndex={-1} ref={failure}>
            <span>{error.message}</span>
          </div>
        )}
      </div>
      <div className="onb-foot">
        {onBack && <button type="button" className="btn btn-plain" onClick={onBack}><ArrowLeft {...ic} />Back</button>}
        {onCancel && <button type="button" className="btn btn-plain" onClick={onCancel}>Cancel</button>}
        <span className="spacer" />
        {footerExtra}
        {programFailed ? (
          <button type="button" className="btn btn-primary" onClick={onCreated}>Open engagement</button>
        ) : (
          <button type="button" className="btn btn-primary" disabled={!ready} aria-disabled={busy || undefined} onClick={submit}>
            {busy ? "Creating" : "Create engagement"}
          </button>
        )}
      </div>
    </section>
  );

  return onboarding ? card : <div className="page page-narrow">{card}</div>;
}
