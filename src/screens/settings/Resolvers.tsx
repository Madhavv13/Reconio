import { useEffect, useRef, useState } from "react";
import { CircleAlert, CircleCheck, RefreshCw, TriangleAlert } from "lucide-react";
import { asAppError, resolversTest, type ResolverResult, type Settings as S } from "../../ipc";
import { announce } from "../../ui/a11y";
import { Panel } from "./panel";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** The list as the box holds it: one per line or comma, blanks and `#` comments left out. */
const parseList = (text: string) => text.split(/[\n,]/).map((x) => x.trim()).filter((x) => x && !x.startsWith("#"));

const SECONDS = 3;

// Resolvers (SET-04; mockup settings.html). Test resolvers asks each address one DNS question and
// offers to remove the ones that do not answer. A run uses the saved list and cannot start empty.
export function ResolversSection({ s, save }: { s: S; save: (n: S) => Promise<boolean> }) {
  const box = useRef<HTMLTextAreaElement>(null);
  const [text, setText] = useState(s.resolvers.join("\n"));
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<ResolverResult[] | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => setText(s.resolvers.join("\n")), [s.resolvers]);
  const dirty = text.trim() !== s.resolvers.join("\n");

  const test = async () => {
    if (testing) return;
    const list = parseList(text);
    if (!list.length) {
      setFailure("Add at least one resolver first.");
      setResult(null);
      return;
    }
    setTesting(true);
    setFailure(null);
    setResult(null);
    announce("Testing resolvers.");
    try {
      const r = await resolversTest(list);
      setResult(r);
      const bad = r.filter((x) => !x.answered).length;
      announce(bad === 0 ? `All ${r.length} resolvers answered.` : r.some((x) => x.answered) ? `${r.length - bad} of ${r.length} resolvers answered.` : "No resolver answered.");
    } catch (e) {
      setFailure(asAppError(e).message);
    } finally {
      setTesting(false);
    }
  };

  const answered = result?.filter((x) => x.answered) ?? [];
  const silent = result?.filter((x) => !x.answered) ?? [];

  const removeSilent = async () => {
    const keep = answered.map((x) => x.resolver);
    setText(keep.join("\n"));
    if (await save({ ...s, resolvers: keep })) {
      setResult(null);
      announce(`Removed ${silent.length} ${silent.length === 1 ? "resolver" : "resolvers"} that did not answer. The list is saved.`);
      box.current?.focus();
    }
  };

  const actions = (
    <>
      <button type="button" className="btn btn-sm" onClick={test} aria-disabled={testing || undefined}><RefreshCw {...ic} />{testing ? "Testing" : "Test resolvers"}</button>
      <button type="button" className="btn btn-sm btn-primary" disabled={!dirty} onClick={async () => { if (await save({ ...s, resolvers: text.split(/[\n,]/) })) { setResult(null); box.current?.focus(); } }}>Save</button>
    </>
  );

  return (
    <Panel title="Resolvers" actions={actions}>
      <div className="panel-body stack">
        <textarea ref={box} className="textarea" rows={8} aria-label="Resolvers, one per line" spellCheck={false} value={text} onChange={(e) => { setText(e.target.value); setResult(null); }} />
        {failure && <div className="callout callout-err" role="alert"><CircleAlert {...ic} /><div>{failure}</div></div>}
        {result && silent.length === 0 && (
          <div className="callout callout-ok" role="status"><CircleCheck {...ic} /><div className="grow"><div className="callout-title">{result.length === 1 ? "The resolver answered" : `All ${result.length} resolvers answered`}</div></div></div>
        )}
        {result && silent.length > 0 && answered.length > 0 && (
          <div className="callout callout-warn" role="status">
            <TriangleAlert {...ic} />
            <div className="grow">
              <div className="callout-title">{answered.length} of {result.length} resolvers answered</div>
              <div className="muted">{silent.map((x, i) => <span key={x.resolver}>{i > 0 && ", "}<span className="mono">{x.resolver}</span></span>)} did not answer within {SECONDS} s.</div>
            </div>
            <div className="callout-actions"><button type="button" className="btn btn-sm" onClick={removeSilent}>{silent.length === 1 ? "Remove it" : "Remove them"}</button></div>
          </div>
        )}
        {result && answered.length === 0 && (
          <div className="callout callout-err" role="status">
            <CircleAlert {...ic} />
            <div className="grow">
              <div className="callout-title">No resolver answered</div>
              <div className="muted">Nothing was removed. Check your network connection, then test again.</div>
            </div>
          </div>
        )}
        <p className="meta faint">One IP address per line, optionally with a port. Test resolvers sends each one a single DNS question for example.com. Runs use this saved list. A run cannot start with an empty list.</p>
      </div>
    </Panel>
  );
}
