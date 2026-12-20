import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, Copy, FileText, Search } from "lucide-react";
import { runOpenLog, type Level } from "../../ipc";
import { useRunLog } from "../../state/run";
import type { LogEntry } from "../../state/logStore";
import { countRender } from "../../ui/renderCount";
import { Segmented } from "../../ui/Segmented";
import { announce } from "../../ui/a11y";
import { copyText } from "../../ui/clipboard";
import { fmt } from "../../ui/format";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

type Filter = "all" | "info" | "warn" | "error";
const MATCH: Record<Filter, (l: Level) => boolean> = {
  all: () => true,
  info: (l) => l === "info" || l === "ok",
  warn: (l) => l === "warn",
  error: (l) => l === "error",
};
const CLS: Record<Level, string> = { info: "", ok: " log-ok", warn: " log-warn", error: " log-err" };

function clock(ms: number) {
  const d = new Date(ms);
  return [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, "0")).join(":");
}

/** One log line. Memoised on the line itself, so a batch of new lines draws only the new rows. */
const LogRow = memo(function LogRow({ l }: { l: LogEntry }) {
  return (
    <div className={`log-line${CLS[l.level]}`}>
      <span className="log-time">{clock(l.t)}</span>
      <span className="log-tool">{l.tool}</span>
      <span className="log-lvl">{l.level}</span>
      <span className="log-msg">{l.msg}</span>
    </div>
  );
});

// The live log (RUN-10): timestamp, tool, level and message; level filter, search, copy, stick
// to bottom and an "N new lines" button. The DOM keeps at most 2,000 lines; the file has all.
// It reads the log itself (useRunLog), so lines arriving re-render this panel and nothing else.
export function LogPanel({ runId }: { runId: number }) {
  countRender("LogPanel");
  const { lines, count: total } = useRunLog();
  const [filter, setFilter] = useState<Filter>("all");
  const [query, setQuery] = useState("");
  const [stick, setStick] = useState(true);
  const [seenTotal, setSeenTotal] = useState(total);
  const box = useRef<HTMLDivElement>(null);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    return lines.filter((l) => MATCH[filter](l.level) && (!q || l.msg.toLowerCase().includes(q) || l.tool.includes(q)));
  }, [lines, filter, query]);

  useLayoutEffect(() => {
    if (stick && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [visible, stick]);

  useEffect(() => {
    if (stick) setSeenTotal(total);
  }, [stick, total]);

  const newLines = stick ? 0 : Math.max(0, total - seenTotal);

  const copy = async () => {
    const text = visible.map((l) => `${clock(l.t)}  ${l.tool}  ${l.level}  ${l.msg}`).join("\n");
    await copyText(text, `${fmt(visible.length)} log lines`);
  };

  const openFile = async () => {
    try {
      await runOpenLog(runId);
    } catch (e) {
      announce((e as { message?: string }).message ?? "The log file could not be opened.");
    }
  };

  return (
    <section className="panel" aria-labelledby="log-title">
      <div className="panel-head log-head">
        <h2 className="panel-title" id="log-title">Log</h2>
        <Segmented
          label="Log level"
          size="sm"
          value={filter}
          onChange={setFilter}
          options={[
            { value: "all", label: "All" },
            { value: "info", label: "Info" },
            { value: "warn", label: "Warnings" },
            { value: "error", label: "Errors" },
          ]}
        />
        <label className="search" style={{ height: "var(--size-control-sm)", width: 220 }}>
          <Search {...ic} />
          <input placeholder="Search log" aria-label="Search log" value={query} onChange={(e) => setQuery(e.target.value)} />
        </label>
        <span className="spacer" />
        <label className="choice label muted">
          <input type="checkbox" className="switch" checked={stick} onChange={(e) => setStick(e.target.checked)} />
          Stick to bottom
        </label>
        <button type="button" className="btn btn-sm btn-icon" aria-label="Copy visible log lines" title="Copy visible lines" onClick={copy}>
          <Copy {...ic} />
        </button>
        <button type="button" className="btn btn-sm btn-icon" aria-label="Open the full log file" title="Open the full log file" onClick={openFile}>
          <FileText {...ic} />
        </button>
      </div>
      <div className="log-wrap">
        <div
          ref={box}
          className="log log-box"
          style={{ border: 0, borderRadius: 0 }}
          role="region"
          aria-label="Run log lines"
          tabIndex={0}
          onWheel={(e) => e.deltaY < 0 && setStick(false)}
          onKeyDown={(e) => ["ArrowUp", "PageUp", "Home"].includes(e.key) && setStick(false)}
        >
          {visible.length === 0 ? (
            <div className="log-line"><span className="log-msg muted" style={{ gridColumn: "1 / -1" }}>{lines.length ? "No lines match." : "Waiting for the first log line."}</span></div>
          ) : (
            // seq is assigned when a line is received and only grows: trimming the oldest lines
            // never changes the key of a row that stays, so the DOM keeps those rows (and the
            // user's text selection in them).
            visible.map((l) => <LogRow key={l.seq} l={l} />)
          )}
        </div>
        {newLines > 0 && (
          <button type="button" className="btn btn-sm" onClick={() => setStick(true)}>
            <ArrowDown {...ic} />
            {fmt(newLines)}&nbsp;new line{newLines === 1 ? "" : "s"}
          </button>
        )}
      </div>
    </section>
  );
}
