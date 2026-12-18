import { useEffect, useRef, useState } from "react";
import { asAppError, programGet, programSet, type ProgramIssue } from "../../ipc";
import { useEngagement } from "../../state/engagement";
import { announce } from "../../ui/a11y";
import { plural } from "../../ui/format";
import { draftOf, emptyDraft, profileOf, type ProgramDraft } from "../program/draft";
import { ProgramForm, focusFirstInvalid } from "../program/ProgramForm";

// The Program panel of Engagement settings (ENG-09, ENG-10; mockup engagement-settings.html).
// `focus`: the person came from "Edit program" on the Scope screen, so the panel is shown and
// its title takes focus.
export function ProgramSettings({ focus }: { focus: boolean }) {
  const { active } = useEngagement();
  const engagementId = active?.engagement.id;
  const [stored, setStored] = useState<ProgramDraft | null>(null);
  const [draft, setDraft] = useState<ProgramDraft>(() => emptyDraft());
  const [issues, setIssues] = useState<ProgramIssue[]>([]);
  const [saving, setSaving] = useState(false);
  const [status, setStatus] = useState("");
  const form = useRef<HTMLDivElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const shown = useRef(false);

  useEffect(() => {
    let live = true;
    setStored(null);
    setIssues([]);
    setStatus("");
    programGet().then(
      (v) => {
        if (!live) return;
        const d = draftOf(v.profile);
        setStored(d);
        setDraft(d);
      },
      (e) => live && setStatus(asAppError(e).message),
    );
    return () => {
      live = false;
    };
  }, [engagementId]);

  useEffect(() => {
    if (!focus || !stored || shown.current) return;
    shown.current = true;
    title.current?.scrollIntoView({ block: "start" });
    title.current?.focus();
  }, [focus, stored]);

  const dirty = stored != null && JSON.stringify(draft) !== JSON.stringify(stored);

  const save = async () => {
    setSaving(true);
    setStatus("");
    try {
      const r = await programSet(profileOf(draft));
      if (r.issues.length) {
        const m = `Not saved. Fix the ${plural(r.issues.length, "field")} marked above.`;
        setIssues(r.issues);
        setStatus(m);
        announce(m);
        focusFirstInvalid(form.current);
      } else if (r.program) {
        const d = draftOf(r.program.profile);
        setStored(d);
        setDraft(d);
        setIssues([]);
        setStatus("Saved.");
        announce("Program saved.");
      }
    } catch (e) {
      setStatus(asAppError(e).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <section className="panel" id="program" aria-labelledby="s-prog-t">
      <div className="panel-head">
        <h2 className="panel-title" id="s-prog-t" tabIndex={-1} ref={title}>Program</h2>
        <span className="meta muted">Optional. Never exported.</span>
      </div>
      <div className="panel-body stack" style={{ gap: "var(--space-5)" }}>
        {stored && (
          <div className="stack" style={{ gap: "var(--space-5)" }} ref={form}>
            <ProgramForm prefix="s" draft={draft} onChange={(d) => { setDraft(d); setStatus(""); }} issues={issues} onIssues={setIssues} />
          </div>
        )}
        <div className="row">
          <span className="meta muted">{status}</span>
          <span className="spacer" />
          {/* aria-disabled, not disabled: a button that disables itself on save would drop focus. */}
          <button type="button" className="btn btn-primary" aria-disabled={!dirty || saving || undefined} onClick={() => dirty && !saving && save()}>
            {saving ? "Saving" : "Save program"}
          </button>
        </div>
      </div>
    </section>
  );
}
