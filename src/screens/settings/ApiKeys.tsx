import { useEffect, useId, useRef, useState } from "react";
import { AlertCircle, CheckCircle2, HelpCircle, Lock, Trash2 } from "lucide-react";
import { keyTest, keysDelete, keysList, keysSet, keysStorage, keysUseSessionOnly, type AppError, type KeyStatus, type KeyStorage, type KeyTestResult } from "../../ipc";
import { announce } from "../../ui/a11y";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** The result shown next to the key: an icon and words, so colour is never the only signal. */
function ResultLine({ r }: { r: KeyTestResult }) {
  const [Icon, color] =
    r.verdict === "works" ? [CheckCircle2, "var(--success)"] : r.verdict === "rejected" ? [AlertCircle, "var(--danger)"] : [HelpCircle, "var(--warning)"];
  return (
    <span className="meta" style={{ color }}>
      <Icon {...ic} style={{ verticalAlign: "-2px", marginRight: 4 }} />
      {verdictText(r)}
      {r.verdict === "rejected" ? ". Replace the key, or check that you copied all of it." : r.verdict === "could_not_check" ? "." : ". The source accepted it."}
    </span>
  );
}

/** What a test result says, in the words the screen and the screen reader share (SET-01). */
function verdictText(r: KeyTestResult): string {
  if (r.verdict === "works") return "Works";
  if (r.verdict === "rejected") return `Rejected by ${r.label}`;
  return `Couldn't check: ${r.reason ?? "no answer"}`;
}

function KeyRow({
  k,
  onChange,
  disabled,
  testing,
  setTesting,
}: {
  k: KeyStatus;
  onChange: (k: KeyStatus) => void;
  disabled?: boolean;
  /** The source being tested now, in any row: one test runs at a time. */
  testing: string | null;
  setTesting: (s: string | null) => void;
}) {
  const [editing, setEditing] = useState(!k.masked);
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<KeyTestResult | null>(null);
  const errorId = useId();
  // After Save, Replace or Delete the control the user pressed is replaced by another one;
  // move focus to its replacement so it never falls to the page body (2.4.3).
  const focusNext = useRef<null | "input" | "replace">(null);
  const input = useRef<HTMLInputElement>(null);
  const replace = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    setEditing(!k.masked);
    setResult(null);
  }, [k.masked]);
  useEffect(() => {
    if (focusNext.current === "input") input.current?.focus();
    if (focusNext.current === "replace") replace.current?.focus();
    focusNext.current = null;
  }, [editing, k.masked]);

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const saved = await keysSet(k.source, value);
      setValue("");
      focusNext.current = "replace";
      onChange(saved);
      announce(`${k.label} key saved.`);
    } catch (e) {
      setError((e as AppError).message);
    } finally {
      setBusy(false);
    }
  };

  const test = async () => {
    if (testing) return;
    setTesting(k.source);
    setResult(null);
    setError(null);
    announce(`Testing the ${k.label} key.`);
    try {
      const r = await keyTest(k.source);
      setResult(r);
      announce(`${k.label} key: ${verdictText(r)}.`);
    } catch (e) {
      setError((e as AppError).message);
    } finally {
      setTesting(null);
    }
  };

  const remove = async () => {
    setError(null);
    try {
      await keysDelete(k.source);
      focusNext.current = "input";
      onChange({ ...k, masked: null });
      announce(`${k.label} key deleted.`);
    } catch (e) {
      setError((e as AppError).message);
    }
  };

  return (
    <div className="set-row">
      <div className="set-text">
        <span className="body-strong">{k.label}</span>
        {error ? (
          <span className="meta" role="alert" id={errorId} style={{ color: "var(--danger)" }}>{error}</span>
        ) : testing === k.source ? (
          <span className="meta muted">Testing the key with {k.label}. This can take up to 25 seconds.</span>
        ) : result ? (
          <ResultLine r={result} />
        ) : k.masked ? (
          <span className="meta muted">Saved. subfinder uses this source.</span>
        ) : (
          <span className="meta faint">Not set. subfinder skips this source.</span>
        )}
      </div>
      {editing ? (
        <>
          <input
            ref={input}
            className="input"
            type="password"
            placeholder={k.placeholder}
            aria-label={`${k.label} API key`}
            aria-invalid={error ? true : undefined}
            aria-describedby={error ? errorId : undefined}
            value={value}
            disabled={disabled}
            onChange={(e) => setValue(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && value && save()}
            autoComplete="off"
            spellCheck={false}
            style={{ width: 240, maxWidth: "100%", height: "var(--size-control-sm)" }}
          />
          <button type="button" className="btn btn-sm" disabled={!value || busy || disabled} onClick={save}>
            Save<span className="sr-only"> {k.label} key</span>
          </button>
          {k.masked && (
            <button
              type="button"
              className="btn btn-sm btn-plain"
              onClick={() => { focusNext.current = "replace"; setEditing(false); setValue(""); setError(null); }}
            >
              Cancel
            </button>
          )}
        </>
      ) : (
        <>
          <span className="data-sm muted">{k.masked}</span>
          <button type="button" className="btn btn-sm" onClick={test} aria-disabled={!!testing || undefined}>
            {testing === k.source ? "Testing" : "Test"}<span className="sr-only"> {k.label} key</span>
          </button>
          <button type="button" ref={replace} className="btn btn-sm btn-plain" onClick={() => { focusNext.current = "input"; setEditing(true); }}>
            Replace<span className="sr-only"> {k.label} key</span>
          </button>
          <button type="button" className="btn btn-sm btn-plain btn-icon" aria-label={`Delete ${k.label} key`} title="Delete key" onClick={remove}>
            <Trash2 {...ic} />
          </button>
        </>
      )}
    </div>
  );
}

// API keys for passive sources (SET-01), stored only in the OS keychain.
export function ApiKeys() {
  const [keys, setKeys] = useState<KeyStatus[] | null>(null);
  const [storage, setStorage] = useState<KeyStorage | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [testing, setTesting] = useState<string | null>(null);

  useEffect(() => {
    keysList().then(setKeys).catch((e) => setError((e as AppError).message));
    keysStorage().then(setStorage).catch(() => {});
  }, []);

  // SET-02: with no keychain, session-only keys are offered, and only when the user asks for them.
  const useSession = async () => {
    try {
      const next = await keysUseSessionOnly();
      setStorage(next);
      setError(null);
      announce("Keys are now kept in memory for this session only.");
      setKeys(await keysList());
      // The button that was pressed is gone: continue at the first key field.
      requestAnimationFrame(() => document.querySelector<HTMLInputElement>("input[aria-label$='API key']")?.focus());
    } catch (e) {
      setError((e as AppError).message);
    }
  };
  const unavailable = storage?.kind === "unavailable";

  return (
    <>
      <div className="panel-body">
        {error ? (
          <div className="callout callout-warn" role="alert"><Lock {...ic} /><div>{error}</div></div>
        ) : unavailable ? (
          <div className="callout callout-warn" role="status">
            <Lock {...ic} />
            <div className="grow">{storage.message}</div>
            {storage.can_use_session_only && (
              <div className="callout-actions"><button type="button" className="btn btn-sm" onClick={useSession}>Keep keys for this session only</button></div>
            )}
          </div>
        ) : (
          <div className="callout"><Lock {...ic} /><div>{storage?.message ?? "Keys are saved in the OS keychain. They never reach the engagement database, logs, exports or crash reports."}</div></div>
        )}
      </div>
      {keys?.map((k) => (
        <KeyRow key={k.source} k={k} disabled={unavailable} testing={testing} setTesting={setTesting} onChange={(n) => setKeys(keys.map((x) => (x.source === n.source ? n : x)))} />
      ))}
    </>
  );
}
