import { useMemo, useState } from "react";
import { Check, Clipboard, Download } from "lucide-react";
import { Screen } from "../../shell/Screen";
import { asAppError, exportClipboard, exportWrite, type ExportFormat, type ExportPreset, type ExportSpec, type View } from "../../ipc";
import { useEngagement } from "../../state/engagement";
import { useRun } from "../../state/run";
import { announce } from "../../ui/a11y";
import { copyText } from "../../ui/clipboard";
import { fmt } from "../../ui/format";
import { Segmented } from "../../ui/Segmented";
import { sessionFilter } from "../results/useFilter";
import { FORMATS, PRESETS, VIEWS, formatAllowed, presetAllowed, recordWord } from "./options";
import { usePreview } from "./usePreview";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;
/** The run states in which rows are being added: the same ones the results views watch (RES-10). */
const ADDING = ["running", "pausing", "stopping"];

type Props = {
  /** The preset to start with, such as "Export Nuclei-ready URL list" from the palette. */
  preset?: ExportPreset;
  /** The view to start with: the results view the user came from. */
  view?: View;
  /** Opens a results view, to change its filter there. */
  onView: (v: View) => void;
};

// EXP-01 to EXP-06 (export.html): a full screen with the preview on the left and the choices on
// the right. The webview only names what to export; Rust builds the query and the file.
export function ExportScreen(props: Props) {
  const { active } = useEngagement();
  const scope = active?.engagement.id ?? "";
  // Another engagement starts again with its own filters.
  return <ExportBody key={scope} scope={scope} {...props} />;
}

type Outcome = { error: string } | { saved: string; path: string } | null;

function ExportBody({ scope, preset: startPreset, view: startView, onView }: Props & { scope: string }) {
  // A URL preset only exists for Live hosts, so it brings its view with it. With no preset the
  // screen starts with the URL list, or the host list where that doesn't exist.
  const [view, setView] = useState<View>(startPreset && !presetAllowed(startPreset, startView ?? "live") ? "live" : startView ?? "live");
  const [preset, setPreset] = useState<ExportPreset>(startPreset ?? (presetAllowed("urls", view) ? "urls" : "hosts"));
  const [format, setFormat] = useState<ExportFormat>(PRESETS.find((p) => p.value === preset)!.format);
  const [busy, setBusy] = useState<"copy" | "save" | null>(null);
  const [outcome, setOutcome] = useState<Outcome>(null);

  // EXP-01: the view's active filter, as the results screen holds it.
  const filter = sessionFilter(scope, view);
  const spec = useMemo<ExportSpec>(() => ({ view, filter, preset, format }), [view, filter, preset, format]);
  const run = useRun().view;
  // While a run adds rows the preview is read again, so the counts and lines do not go stale.
  const preview = usePreview(spec, !!run && ADDING.includes(run.state));
  const data = preview.data;
  // Copy and save read the rows of the snapshot the preview showed, so the file matches what was seen
  // and rows a run adds meanwhile are not in it.
  const pinned = useMemo<ExportSpec>(() => ({ ...spec, as_of: data?.snapshot ?? null }), [spec, data?.snapshot]);

  const viewLabel = VIEWS.find((v) => v.value === view)!.label;
  const noun = VIEWS.find((v) => v.value === view)!.noun;
  const records = data?.records ?? 0;
  const empty = data != null && records === 0;
  // Not while the preview for the current choices is still on its way: the lines and counts on
  // screen would be those of other choices.
  const canAct = data != null && !empty && !busy && !preview.loading;

  const pickView = (v: View) => {
    setOutcome(null);
    setView(v);
    if (!presetAllowed(preset, v)) {
      setPreset("hosts");
      setFormat("txt");
      announce("Preset changed to Host list. URL lists come from Live hosts.");
    }
  };

  const pickPreset = (p: ExportPreset) => {
    setOutcome(null);
    setPreset(p);
    // EXP-02: a preset starts with its own format; the format can still be changed after.
    setFormat(PRESETS.find((x) => x.value === p)!.format);
  };

  const pickFormat = (f: ExportFormat) => {
    setOutcome(null);
    setFormat(f);
  };

  const what = `${fmt(records)} ${recordWord(preset, records)}`;

  // EXP-06: Rust returns the text (refused above 50,000 lines) and copyText reads out the result.
  const copy = async () => {
    if (!canAct) return;
    setBusy("copy");
    setOutcome(null);
    try {
      const t = await exportClipboard(pinned);
      await copyText(t.text, `${fmt(t.records)} ${recordWord(preset, t.records)}`);
    } catch (e) {
      setOutcome({ error: asAppError(e).message });
    } finally {
      setBusy(null);
    }
  };

  // EXP-01, EXP-05: Rust opens the save dialog and writes the file off the UI thread.
  const save = async () => {
    if (!canAct) return;
    setBusy("save");
    setOutcome(null);
    try {
      const r = await exportWrite(pinned);
      if (r.outcome === "saved") {
        const saved = `${fmt(r.records)} ${recordWord(preset, r.records)}`;
        setOutcome({ saved, path: r.path });
        announce(`Saved ${saved} to ${r.path}.`);
      } else {
        announce("Save cancelled.");
      }
    } catch (e) {
      setOutcome({ error: asAppError(e).message });
    } finally {
      setBusy(null);
    }
  };

  return (
    <Screen title="Export">
      <div className="page">
        <div className="cols-side">
          <section className="panel" aria-labelledby="export-preview-title">
            <div className="panel-head">
              <h2 className="panel-title" id="export-preview-title">Preview</h2>
              {/* Always mounted, so a change is read out (4.1.3). */}
              <span className="meta muted" aria-live="polite">
                {data && !empty ? `First ${fmt(data.lines.length)} of ${fmt(data.total_lines)} ${data.total_lines === 1 ? "line" : "lines"}` : ""}
              </span>
              <span className="spacer" />
              {data && <span className="tag"><span className="mono">{data.file_name}</span></span>}
            </div>
            <div className="panel-body" aria-busy={preview.loading}>
              {preview.error ? (
                <div className="callout callout-err" role="alert"><span>{preview.error}</span></div>
              ) : empty ? (
                <div className="state">
                  <Download {...ic} />
                  <div className="state-title">Nothing to export</div>
                  <div className="state-text">
                    {filter ? (
                      <>The filter <span className="mono">{filter}</span> matches no {noun}. Change the filter in {viewLabel}.</>
                    ) : (
                      <>{viewLabel} has no rows yet. Run the pipeline to find some.</>
                    )}
                  </div>
                  <button type="button" className="btn" onClick={() => onView(view)}>Go to {viewLabel}</button>
                </div>
              ) : (
                <pre className="well preview" role="region" aria-label="Export preview" tabIndex={0}>{data ? data.lines.join("\n") : ""}</pre>
              )}
            </div>
          </section>

          <section className="panel" aria-labelledby="export-options-title">
            <div className="panel-head"><h2 className="panel-title" id="export-options-title">Export</h2></div>
            <div className="panel-body stack" style={{ gap: "var(--space-5)" }}>
              <div className="field">
                <label className="field-label" htmlFor="export-view">View</label>
                <select id="export-view" className="select" value={view} onChange={(e) => pickView(e.target.value as View)}>
                  {VIEWS.map((v) => <option key={v.value} value={v.value}>{v.label}</option>)}
                </select>
              </div>

              <div className="field">
                <span className="field-label" id="export-filter-label">Filter</span>
                <div className="well row" role="group" aria-labelledby="export-filter-label">
                  {filter ? <span className="grow">{filter}</span> : <span className="grow faint">No filter</span>}
                  {data && <span className="count">{what}</span>}
                </div>
                <span className="field-hint">The active filter of this view.</span>
                <div><button type="button" className="btn btn-plain btn-sm" onClick={() => onView(view)}>Change it in {viewLabel}</button></div>
              </div>

              <div className="field" role="radiogroup" aria-labelledby="export-preset-label">
                <span className="field-label" id="export-preset-label">Preset</span>
                {PRESETS.map((p) => {
                  const allowed = presetAllowed(p.value, view);
                  return (
                    <label key={p.value} className="choice">
                      <input type="radio" className="radio" name="export-preset" value={p.value} checked={preset === p.value} disabled={!allowed} onChange={() => pickPreset(p.value)} />
                      <span>{p.label}</span>
                      {!allowed && <span className="faint">Live hosts only</span>}
                    </label>
                  );
                })}
              </div>

              <div className="field">
                <span className="field-label">Format</span>
                <div>
                  <Segmented label="Format" value={format} onChange={pickFormat} options={FORMATS.map((f) => ({ value: f, label: f, disabled: !formatAllowed(f, preset) }))} />
                </div>
                {!formatAllowed("txt", preset) && <span className="field-hint">A text file holds one value per line, so it can't hold every column.</span>}
              </div>

              <p className="meta faint" id="export-excluded">
                {data && data.pending > 0 && (
                  <>{fmt(data.pending)} pending {data.pending === 1 ? "host" : "hosts"} not included: {data.pending === 1 ? "it is" : "they are"} still waiting for a scope decision. </>
                )}
                Results hidden by scope are never exported.
              </p>

              <div className="row">
                <button type="button" className="btn" aria-disabled={!canAct} onClick={copy}><Clipboard {...ic} />Copy</button>
                <span className="spacer" />
                <button type="button" className="btn btn-primary" aria-disabled={!canAct} onClick={save}><Download {...ic} />Save file</button>
              </div>

              {outcome && "error" in outcome && <div className="callout callout-err" role="alert"><span>{outcome.error}</span></div>}
              {outcome && "saved" in outcome && (
                <div className="callout callout-ok">
                  <Check {...ic} />
                  <span>Saved {outcome.saved} to <span className="mono" style={{ overflowWrap: "anywhere" }}>{outcome.path}</span></span>
                </div>
              )}
            </div>
          </section>
        </div>
      </div>
    </Screen>
  );
}
