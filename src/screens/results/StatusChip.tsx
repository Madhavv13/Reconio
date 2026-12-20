const shapeOf = (s: number | null) => (s == null ? "serr" : s < 300 ? "s2xx" : s < 400 ? "s3xx" : s < 500 ? "s4xx" : "s5xx");
const ERROR_WORD: Record<string, string> = { timeout: "Timeout", reset: "Reset", tls: "TLS error", refused: "Refused", dns: "DNS error" };

export function statusWord(s: number | null, error: string | null): string {
  // `error` comes from the core: "constructor", "toString" or "" must not read inherited keys.
  // (Object.hasOwn needs lib ES2022; this project's lib is ES2020.)
  if (s == null) return error && Object.prototype.hasOwnProperty.call(ERROR_WORD, error) ? ERROR_WORD[error] : "No response";
  return s < 200 ? "Info" : s < 300 ? "OK" : s < 400 ? "Redirect" : s < 500 ? "Client error" : "Server error";
}

/** RES-09: a status shows its shape, its code and its class in words, never colour alone. */
export function StatusChip({ status, error }: { status: number | null; error: string | null }) {
  return <span className={`status ${shapeOf(status)}`}>{status ?? "err"} {statusWord(status, error)}</span>;
}
