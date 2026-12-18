import type { Header, Platform, ProgramProfile, RateUnit } from "../../ipc";

// The Program form's values as the form holds them: every field is text, so an empty field is
// "" rather than null. Rust validates the profile; nothing here decides what is allowed.
export type ProgramDraft = {
  platform: Platform | "";
  url: string;
  handle: string;
  scopeCopiedAt: string;
  rules: string;
  rateCap: string;
  rateUnit: RateUnit;
  headers: Header[];
  userAgent: string;
};

export const PLATFORMS: { value: Platform; label: string }[] = [
  { value: "hackerone", label: "HackerOne" },
  { value: "bugcrowd", label: "Bugcrowd" },
  { value: "intigriti", label: "Intigriti" },
  { value: "yeswehack", label: "YesWeHack" },
  { value: "vendor", label: "Vendor-run" },
  { value: "private", label: "Private program" },
  { value: "pentest", label: "Pentest" },
];

/** The most headers a program can have; Rust enforces the same limit. */
export const MAX_HEADERS = 10;

/** An empty form. `today` is the "Scope copied on" default, because most people paste the scope
 *  the day they create the engagement. */
export const emptyDraft = (today = ""): ProgramDraft => ({
  platform: "",
  url: "",
  handle: "",
  scopeCopiedAt: today,
  rules: "",
  rateCap: "",
  rateUnit: "second",
  headers: [],
  userAgent: "",
});

export const draftOf = (p: ProgramProfile): ProgramDraft => ({
  platform: p.platform ?? "",
  url: p.url ?? "",
  handle: p.handle ?? "",
  scopeCopiedAt: p.scope_copied_at ?? "",
  rules: p.rules ?? "",
  rateCap: p.rate_cap == null ? "" : String(p.rate_cap),
  rateUnit: p.rate_unit,
  headers: p.headers,
  userAgent: p.user_agent ?? "",
});

const orNull = (s: string) => (s.trim() === "" ? null : s);

/** A cap typed as anything but a whole number goes to Rust as 0, which it refuses with the
 *  message that says what a cap must be. */
function capOf(s: string): number | null {
  const t = s.trim();
  if (t === "") return null;
  return /^\d+$/.test(t) ? Math.min(Number(t), 2 ** 32 - 1) : 0;
}

export const profileOf = (d: ProgramDraft): ProgramProfile => ({
  platform: d.platform || null,
  url: orNull(d.url),
  handle: orNull(d.handle),
  scope_copied_at: orNull(d.scopeCopiedAt),
  rules: orNull(d.rules),
  rate_cap: capOf(d.rateCap),
  rate_unit: d.rateUnit,
  headers: d.headers,
  user_agent: orNull(d.userAgent),
});

/** Nothing was entered beyond the default date, so New engagement saves no program. */
export const isUntouched = (d: ProgramDraft, today: string) => JSON.stringify(d) === JSON.stringify(emptyDraft(today));
