// Accessibility check (WCAG 2.2 AA through WCAG2ICT; rules in ../../legal/01-accessibility-wcag.md).
//
// Renders the real React app against a fake Rust core (tests/a11y/mock.ts) in Microsoft Edge,
// walks every screen and dialog, and fails if any of these are found:
//   - an axe-core violation of WCAG 2.0, 2.1 or 2.2 level A or AA;
//   - content cut off or scrolling sideways at 720 x 450 (a 1440 x 900 window at 200% zoom);
//   - a keyboard path that does not work (menu, dialog, focus after a step or a delete).
// Screenshots of every state go to test-results/a11y/<viewport>/ for a visual check.
//
// Usage: npm run test:a11y            (needs Microsoft Edge or Google Chrome installed)
//        npm run test:a11y -- --only scope   (run scenarios whose name contains "scope")
import { mkdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { chromium } from "playwright-core";
import { AxeBuilder } from "@axe-core/playwright";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "test-results", "a11y");
const only = process.argv.includes("--only") ? process.argv[process.argv.indexOf("--only") + 1] : null;
const TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22a", "wcag22aa"];
const VIEWPORTS = [
  { label: "1440x900", width: 1440, height: 900 },
  { label: "720x450-zoom200", width: 720, height: 450 },
];

const failures = [];
const fail = (where, what) => failures.push(`${where}: ${what}`);

/** Elements that are cut off or scroll sideways. Wide data tables may scroll inside .table-wrap. */
async function clipped(page) {
  return page.evaluate(() => {
    const bad = [];
    const doc = document.documentElement;
    if (doc.scrollWidth > window.innerWidth + 1) bad.push(`page scrolls sideways (${doc.scrollWidth} > ${window.innerWidth})`);
    const sel = ".scrim, .scroll, .panel, .dialog, .bar, .sidebar, .set-row, .scope-row, .onb-card, .callout, .well, .pipebar";
    // Anything that sits partly off screen sideways (for example a dialog wider than the window).
    for (const el of document.querySelectorAll(".dialog, .panel, .bar, .sidebar, .menu, .pipebar")) {
      const r = el.getBoundingClientRect();
      if (r.width && (r.left < -1 || r.right > window.innerWidth + 1)) {
        bad.push(`.${el.className.toString().split(" ")[0]} runs off screen (${Math.round(r.left)} to ${Math.round(r.right)} of ${window.innerWidth})`);
      }
    }
    for (const el of document.querySelectorAll(sel)) {
      if (el.closest(".table-wrap") || el.closest(".preview")) continue;
      if (el.scrollWidth > el.clientWidth + 1) {
        const name = el.className.toString().split(" ").slice(0, 2).join(".");
        const text = (el.textContent ?? "").trim().slice(0, 40);
        bad.push(`.${name} is ${el.scrollWidth - el.clientWidth}px too wide ("${text}")`);
      }
    }
    return bad;
  });
}

async function scan(page, vp, name) {
  await page.waitForTimeout(350); // debounced previews (200 ms) and the GSAP thumb
  const where = `${vp.label} ${name}`;
  const r = await new AxeBuilder({ page }).withTags(TAGS).analyze();
  for (const v of r.violations) {
    for (const n of v.nodes) fail(where, `[${v.id}] ${v.help}: ${n.target.join(" ")}`);
  }
  if (vp.width < 1000) for (const c of await clipped(page)) fail(where, c);
  const dir = join(out, vp.label);
  mkdirSync(dir, { recursive: true });
  await page.screenshot({ path: join(dir, `${name}.png`) });
}

const activeIs = (page, js) => page.evaluate(js);
/** Waits up to 2 s for the focused element to match: focus that moves in the next frame. */
const focusMoves = (page, js) => page.waitForFunction(js, null, { timeout: 2000 }).then(() => true, () => false);
/** The host of a results row (Live hosts shows the URL, so its host is read from the URL). */
const sheetHost = async (_page, row) => {
  const t = ((await row.locator("td.host").textContent()) ?? "").trim();
  return t.includes("://") ? new URL(t).hostname : t;
};
const focusLost = (page) => activeIs(page, () => !document.activeElement || document.activeElement === document.body);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
/** Waits up to 3 s for the clipboard to hold exactly `text`: a copy finishes after Rust answers. */
const clipIs = (page, text) => page.waitForFunction(async (t) => (await navigator.clipboard.readText()) === t, text, { timeout: 3000 }).then(() => true, () => false);

async function expect(where, cond, what) {
  if (!(await cond)) fail(where, what);
}

// ---------- scenarios ----------

const scenarios = [
  {
    name: "onboarding",
    state: "fresh",
    async run(page, vp) {
      await page.getByRole("button", { name: "Get started" }).waitFor();
      await scan(page, vp, "onb-1-welcome");
      await page.getByRole("button", { name: "Get started" }).press("Enter");
      await page.getByText("3 of 3 tools ready").waitFor();
      await expect(`${vp.label} onboarding`, focusLost(page).then((x) => !x), "focus fell to the page body after Get started");
      await scan(page, vp, "onb-2-tools");
      await page.getByRole("button", { name: "Continue" }).click();
      await page.getByRole("heading", { name: "API keys for passive sources" }).waitFor();
      await scan(page, vp, "onb-3-keys");
      await page.getByRole("button", { name: "Continue" }).click();
      await page.getByLabel("Name", { exact: true }).fill("acme.example");
      await page.getByLabel("In scope", { exact: true }).fill("acme.example\n*.acme.example\nhttps://portal.acme.example/login\nnot a host");
      await page.getByLabel("Out of scope", { exact: true }).fill("- *.legacy.acme.example");
      await page.getByText("Exclude it too").waitFor();
      await scan(page, vp, "onb-4-engagement");
      await page.getByRole("checkbox", { name: /I am authorized/ }).check();
      await page.getByRole("button", { name: "Create engagement" }).click();
      // J1 step 5: the user lands on the Pipeline screen.
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByText("No runs yet").waitFor();
      await scan(page, vp, "pipeline-first");
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await scan(page, vp, "scope-first");
    },
  },
  {
    name: "scope",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await scan(page, vp, "scope");
      await page.getByLabel("Host, URL or IP to test").fill("www.acme.example");
      await page.getByText("Decided by").waitFor();
      await scan(page, vp, "scope-test");

      await page.getByRole("button", { name: "Add rule" }).focus();
      await page.keyboard.press("Enter");
      await page.getByRole("dialog", { name: "Add rule" }).waitFor();
      await page.getByLabel("Pattern").fill("*.shop.acme.example");
      await scan(page, vp, "dialog-add-rule");
      for (let i = 0; i < 12; i++) await page.keyboard.press("Tab");
      await expect(`${vp.label} add rule`, activeIs(page, () => !!document.activeElement?.closest(".dialog")), "Tab left the dialog");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} add rule`, activeIs(page, () => document.activeElement?.textContent?.includes("Add rule")), "Esc did not return focus to Add rule");

      await page.getByRole("button", { name: "Bulk paste" }).click();
      await page.getByLabel("In-scope rules").fill("api.acme.example\n*.dev.acme.example");
      await page.getByText(/new in-scope rule/).waitFor();
      await scan(page, vp, "dialog-bulk-paste");
      await page.keyboard.press("Escape");

      // Deleting a rule removes the focused button; focus must stay on the screen.
      await page.getByRole("button", { name: "Remove status.acme.example" }).focus();
      await page.keyboard.press("Enter");
      await page.locator(".content").getByText("status.acme.example removed.").waitFor();
      // keepFocus() moves focus in the next frame: wait for it rather than a fixed delay.
      await expect(`${vp.label} delete rule`, focusMoves(page, () => !!document.activeElement && document.activeElement !== document.body), "focus fell to the page body after removing a rule");
    },
  },
  {
    name: "pipeline",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByText("Run 3, completed").waitFor();
      await scan(page, vp, "pipeline");
      await page.getByRole("group", { name: "Profile" }).getByRole("button", { name: "Passive only" }).click();
      await page.getByText("No HTTP request is sent to the target").first().waitFor();
      await scan(page, vp, "pipeline-passive");
    },
  },
  {
    name: "pipeline-run",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByText("No runs yet").waitFor();
      await scan(page, vp, "pipeline-empty");
      // Ctrl+Enter starts the run, as the mockup shows.
      await page.keyboard.press("Control+Enter");
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByText("Found 1,284 subdomains").waitFor();
      await expect(`${vp.label} start run`, focusLost(page).then((x) => !x), "focus fell to the page body after the run started");
      await scan(page, vp, "pipeline-running");
      const stop = page.getByRole("button", { name: "Stop run 4" });
      await stop.focus();
      await page.keyboard.press("Enter");
      await page.getByRole("alertdialog", { name: "Stop run 4" }).waitFor();
      await scan(page, vp, "dialog-stop");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} stop dialog`, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Stop run 4"), "Esc did not return focus to the Stop button");
      await stop.click();
      await page.getByRole("alertdialog").getByRole("button", { name: "Stop run" }).click();
      await page.locator(".pipe-count").getByText("Stopping").waitFor();
      await expect(`${vp.label} stop run`, focusLost(page).then((x) => !x), "focus fell to the page body after Stop");
    },
  },
  {
    name: "pipeline-running",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByText("Probe chunk 3 failed").waitFor();
      await scan(page, vp, "pipeline-running-reopened");
      // The pipeline bar stays on every screen while the run is going.
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByRole("region", { name: "Pipeline" }).waitFor();
      await scan(page, vp, "scope-with-pipebar");
    },
  },
  {
    name: "pipeline-interrupted",
    state: "seeded",
    query: "&run=interrupted",
    async run(page, vp) {
      // J3: the interrupted run asks to be resumed or discarded on launch.
      await page.getByRole("alertdialog", { name: "Run 4 was interrupted" }).waitFor();
      await scan(page, vp, "dialog-interrupted");
      await page.getByRole("button", { name: "Decide later" }).click();
      await expect(`${vp.label} decide later`, focusLost(page).then((x) => !x), "focus fell to the page body after Decide later");
      await page.getByText("Run interrupted at").waitFor();
      await scan(page, vp, "pipeline-interrupted");
      await page.locator(".banner").getByRole("button", { name: "Discard the rest" }).click();
      await page.getByRole("alertdialog", { name: "Discard the rest of run 4" }).waitFor();
      await scan(page, vp, "dialog-discard");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} discard dialog`, activeIs(page, () => document.activeElement?.textContent === "Discard the rest"), "Esc did not return focus to Discard the rest");
      await page.locator(".banner").getByRole("button", { name: "Resume run" }).click();
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await expect(`${vp.label} resume`, focusLost(page).then((x) => !x), "focus fell to the page body after Resume");
    },
  },
  {
    name: "pipeline-pause",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      // RUN-09: Skip removes the failed-chunk banner; focus stays on the screen.
      await page.getByText("Probe chunk 3 of 10 failed").waitFor();
      await page.locator(".banner").getByRole("button", { name: "Skip" }).click();
      await page.getByText("Probe chunk 3 of 10 failed").waitFor({ state: "detached" });
      await expect(`${vp.label} skip chunk`, focusLost(page).then((x) => !x), "focus fell to the page body after Skip");
      // RUN-06: Pause, then the paused state with Resume on the pipeline bar.
      await page.getByRole("button", { name: "Pause run 4" }).click();
      await page.getByText("Run 4 is paused").waitFor();
      await scan(page, vp, "pipeline-paused");
      await page.getByRole("region", { name: "Pipeline" }).getByRole("button", { name: "Resume" }).click();
      await page.getByText("Run 4 is paused").waitFor({ state: "detached" });
    },
  },
  {
    name: "pipeline-queued",
    state: "seeded",
    query: "&run=queued",
    async run(page, vp) {
      await page.getByText("Run 4 is queued, position 1").waitFor();
      await scan(page, vp, "pipeline-queued");
    },
  },
  {
    name: "run-details",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByRole("button", { name: "Run details" }).click();
      await page.getByRole("heading", { level: 1, name: "Run details" }).waitFor();
      await page.getByText("Exact arguments").waitFor();
      await scan(page, vp, "run-details");
      await page.getByRole("group", { name: "Stage" }).getByRole("button", { name: "Resolve" }).click();
      await page.getByRole("heading", { name: "Resolve chunks" }).waitFor();
      await page.getByRole("button", { name: "Back to pipeline" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    name: "results",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      // Rows are virtualized: wait for the first data row, not a host further down.
      await page.locator('tr[aria-rowindex="2"] td.host').getByText("admin-1.acme.example").waitFor();
      await scan(page, vp, "subdomains");
      // Sorting by keyboard: Enter on a header button sorts and keeps focus on it.
      const first = page.getByRole("button", { name: "First seen", exact: true });
      await first.focus();
      await page.keyboard.press("Enter");
      await expect(where, page.locator("th[aria-sort=ascending]").textContent().then((t) => t?.includes("First seen")), "First seen is not marked ascending");
      await page.keyboard.press("Enter");
      await expect(where, page.locator("th[aria-sort=descending]").textContent().then((t) => t?.includes("First seen")), "First seen is not marked descending");
      await expect(where, activeIs(page, () => document.activeElement?.classList.contains("th-sort")), "focus left the sort button");

      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Resolved/ }).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await scan(page, vp, "resolved");

      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await scan(page, vp, "live");
      await page.getByRole("button", { name: "Status", exact: true }).click();
      await page.locator("th[aria-sort=ascending]").waitFor();
      // RES-03: scrolling to the end loads the last page; the last row knows its place.
      const total = Number(await page.locator("table.dt").getAttribute("aria-rowcount"));
      await page.locator(".scroll.table-view").evaluate((el) => el.scrollTo({ top: el.scrollHeight }));
      await page.locator(`tr[aria-rowindex="${total}"] td.host`).waitFor();
      await scan(page, vp, "live-end");
    },
  },
  {
    name: "results-filter",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-filter`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      const count = page.locator("header.bar .count");
      const q = page.getByRole("searchbox", { name: "Filter query" }).or(page.getByRole("textbox", { name: "Filter query" }));
      // "/" jumps to the filter from anywhere that isn't a text field.
      await page.locator("h1").focus();
      await page.keyboard.press("/");
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Filter query"), '"/" did not focus the filter');
      await page.keyboard.type("status:2xx tech:nginx");
      await count.getByText(/ of /).waitFor();
      await scan(page, vp, "live-filtered");

      // RES-04: an error shows where and what, and the last valid rows stay.
      const before = await count.textContent();
      await q.fill("status:2xx tech:nginx status:abc");
      await page.keyboard.press("Enter");
      await page.locator(".filter-error").getByText(/Character 30/).waitFor();
      await expect(where, q.getAttribute("aria-invalid").then((v) => v === "true"), "the filter field is not marked invalid");
      await expect(where, count.textContent().then((t) => t === before), "the previous result did not stay on screen");
      await expect(where, page.locator('tr[aria-rowindex="2"] td.host').isVisible(), "rows disappeared on a filter error");
      await scan(page, vp, "live-filter-error");

      // Escape clears the filter; the chips edit the status term by keyboard.
      await page.keyboard.press("Escape");
      await page.locator(".filter-error").waitFor({ state: "detached" });
      await count.getByText(/ of /).waitFor({ state: "detached" });
      const chip = page.getByRole("group", { name: "Status class" }).getByRole("button", { name: "4xx" });
      await chip.focus();
      await page.keyboard.press("Space");
      await expect(where, chip.getAttribute("aria-pressed").then((v) => v === "true"), "the 4xx chip is not pressed");
      await expect(where, q.inputValue().then((v) => v === "status:4xx"), "the chip did not write status:4xx");
      await count.getByText(/ of /).waitFor();
      await page.keyboard.press("Enter");
      await count.getByText(/ of /).waitFor({ state: "detached" });

      // A filter that keeps nothing says so and offers to clear it.
      await q.fill("zzzz-nothing-matches");
      await page.getByText("No rows match this filter").waitFor();
      await scan(page, vp, "live-filter-none");
      await page.getByRole("button", { name: "Clear filter" }).click();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await expect(where, q.inputValue().then((v) => v === ""), "Clear filter left text in the field");

      // Each view keeps its own filter for the session.
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await q.fill("source:github");
      await count.getByText(/ of /).waitFor();
      await scan(page, vp, "subdomains-filtered");
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Resolved/ }).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await expect(where, q.inputValue().then((v) => v === ""), "Resolved took the Subdomains filter");
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await count.getByText(/ of /).waitFor();
    },
  },
  {
    name: "results-inspector",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-inspector`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const sheet = page.getByRole("complementary", { name: "Inspector" });
      const q = page.getByRole("searchbox", { name: "Filter query" }).or(page.getByRole("textbox", { name: "Filter query" }));
      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      await row(2).locator("td.host").waitFor();

      // RES-06: a click opens the host in the inspector and marks its row.
      const wide = vp.width >= 1000;
      const host2 = await sheetHost(page, row(2));
      await row(2).click();
      await sheet.getByRole("heading", { level: 2, name: host2 }).waitFor();
      await sheet.getByRole("heading", { name: "DNS records" }).waitFor();
      if (wide) await expect(where, row(2).getAttribute("aria-selected").then((v) => v === "true"), "the clicked row is not selected");
      // Narrow: the inspector replaces the table, so focus moves into it.
      else await expect(where, focusMoves(page, () => document.activeElement?.classList.contains("insp-title")), "focus did not move into the inspector");
      await scan(page, vp, "live-inspector");

      // The arrow keys move between rows (and the inspector follows while open); Enter moves
      // into the sheet; Escape closes it and returns to the row.
      if (wide) await row(2).focus();
      else {
        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });
        await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "2"), "Escape did not return focus to the row");
      }
      await page.keyboard.press("ArrowDown");
      const host3 = await sheetHost(page, row(3));
      if (wide) await sheet.getByRole("heading", { level: 2, name: host3 }).waitFor();
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "3"), "focus did not move to the next row");
      await page.keyboard.press("Enter");
      await sheet.getByRole("heading", { level: 2, name: host3 }).waitFor();
      await expect(where, focusMoves(page, () => document.activeElement?.classList.contains("insp-title")), "Enter did not move focus into the inspector");
      await page.keyboard.press("Escape");
      await sheet.waitFor({ state: "detached" });
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "3"), "Escape did not return focus to the row");

      // A host on two ports shows both responses, every technology and its own Open button.
      await q.fill("host:auth-1.acme.example");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      await row(2).click();
      await sheet.getByRole("heading", { name: "HTTP responses (2)" }).waitFor();
      await sheet.getByRole("button", { name: "Open in browser: https://auth-1.acme.example:8443" }).click();
      await scan(page, vp, "live-inspector-ports");

      // Show in Resolved opens that view filtered to the host.
      await sheet.getByRole("button", { name: "Show in Resolved" }).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await expect(where, q.inputValue().then((v) => v === "host:auth-1.acme.example"), "Show in Resolved did not filter to the host");
      await row(2).locator("td.host").getByText("auth-1.acme.example").waitFor();

      // A third-party host shows its CNAME chain and who decided.
      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await q.fill("host:shop.acme.example");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      await row(2).click();
      await sheet.getByRole("heading", { name: "Third party" }).waitFor();
      await sheet.getByText("Decided by").waitFor();
      await scan(page, vp, "subdomains-inspector-third-party");
      await sheet.getByRole("button", { name: "Close inspector" }).click();
      await sheet.waitFor({ state: "detached" });
    },
  },
  {
    // RES-08: checked rows are separate from the row open in the inspector; copy builds its text in Rust.
    name: "results-select",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-select`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const sheet = page.getByRole("complementary", { name: "Inspector" });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const info = page.locator(".sel-info");
      const sel = (text) => page.locator(".sel-info", { hasText: new RegExp(`^${text}$`) });
      const count = page.locator("header.bar .count");
      const q = page.getByRole("textbox", { name: "Filter query" });
      const hostOf = async (n) => ((await row(n).locator("td.host").textContent()) ?? "").trim();
      const sorted = (list) => [...list].sort().join("\n");
      const header = page.getByRole("checkbox", { name: /^Select all/ });

      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await row(2).locator("td.host").waitFor();
      const h = [];
      for (let n = 2; n <= 6; n++) h[n] = await hostOf(n);

      // The mouse: tick two rows. Ticking never opens the inspector.
      await row(2).getByRole("checkbox").check();
      await row(3).getByRole("checkbox").check();
      await sel("2 selected").waitFor();
      await expect(where, sheet.count().then((n) => n === 0), "ticking a row opened the inspector");
      await expect(where, row(2).getAttribute("data-checked").then((v) => v === "true"), "a ticked row is not marked");
      await expect(where, header.evaluate((el) => el.indeterminate && !el.checked), "the header checkbox is not in the mixed state");
      await scan(page, vp, "subdomains-checked");
      await page.getByRole("button", { name: "Copy hosts" }).click();
      await expect(where, clipIs(page, sorted([h[2], h[3]])), "Copy hosts did not copy the two ticked hosts");
      await sel("2 hosts copied").waitFor();

      // The keyboard: Space ticks the focused row, Shift and an arrow key extends it.
      await row(5).focus();
      await page.keyboard.press("Space");
      await sel("3 selected").waitFor();
      await page.keyboard.press("Shift+ArrowDown");
      await sel("4 selected").waitFor();
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "6"), "Shift+Down did not move to the next row");
      await expect(where, row(6).getByRole("checkbox").isChecked(), "Shift+Down did not tick the row it reached");
      await expect(where, sheet.count().then((n) => n === 0), "Space or Shift+Down opened the inspector");
      // The shortcut copies the first kind of the view.
      await page.keyboard.press("Control+Shift+C");
      await expect(where, clipIs(page, sorted([h[2], h[3], h[5], h[6]])), "Ctrl+Shift+C did not copy the four ticked hosts");
      // Escape clears the ticks when no inspector is open.
      await page.keyboard.press("Escape");
      await info.waitFor({ state: "detached" });

      // Select all covers every row the filter keeps, loaded or not.
      await header.check();
      await sel("1,284 selected").waitFor();
      await expect(where, header.isChecked(), "select all did not tick the header");
      await row(2).getByRole("checkbox").uncheck();
      await sel("1,283 selected").waitFor();
      await expect(where, header.evaluate((el) => el.indeterminate), "unticking one row did not give the header a dash");
      await page.keyboard.press("Control+Shift+C");
      await expect(
        where,
        page.waitForFunction(async (host) => {
          const lines = (await navigator.clipboard.readText()).split("\n");
          return lines.length === 1283 && !lines.includes(host);
        }, h[2], { timeout: 3000 }).then(() => true, () => false),
        "copying after select all and one untick did not give 1,283 hosts without the unticked one",
      );
      await scan(page, vp, "subdomains-select-all");
      // Clear: focus must not fall to the page body.
      await page.getByRole("button", { name: "Clear selection" }).click();
      await info.waitFor({ state: "detached" });
      await expect(where, focusLost(page).then((x) => !x), "focus fell to the page body after Clear");

      // A new filter drops the ticks; select all then means the filtered rows only.
      await row(2).getByRole("checkbox").check();
      await sel("1 selected").waitFor();
      await q.fill("source:github");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor();
      await info.waitFor({ state: "detached" });
      const kept = Number(((await count.textContent()) ?? "").split(" of ")[0].replace(/,/g, ""));
      await header.check();
      await sel(`${kept.toLocaleString("en-US")} selected`).waitFor();
      await page.getByRole("button", { name: "Copy hosts" }).click();
      await expect(
        where,
        page.waitForFunction(async (n) => (await navigator.clipboard.readText()).split("\n").length === n, kept, { timeout: 3000 }).then(() => true, () => false),
        "select all under a filter did not copy exactly the filtered rows",
      );
      await q.fill("");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor({ state: "detached" });

      // Resolved offers hosts and IP addresses in a menu.
      await nav(/^Resolved/).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await row(2).getByRole("checkbox").check();
      await row(3).getByRole("checkbox").check();
      const copy = page.getByRole("button", { name: "Copy", exact: true });
      await copy.click();
      const menu = page.getByRole("group", { name: "Copy checked rows" });
      await scan(page, vp, "resolved-copy-menu");
      await menu.getByRole("button", { name: "Copy IP addresses" }).click();
      await expect(
        where,
        page.waitForFunction(async () => {
          const lines = (await navigator.clipboard.readText()).split("\n");
          return lines.length >= 2 && lines.every((l) => /^[0-9a-f:.]+$/i.test(l));
        }, null, { timeout: 3000 }).then(() => true, () => false),
        "Copy IP addresses did not copy addresses",
      );
      await expect(where, activeIs(page, () => document.activeElement?.textContent?.trim() === "Copy"), "focus did not return to the Copy button");

      // Live hosts: the inspector row and the ticked rows are different things; Ctrl+O opens a URL.
      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await row(4).getByRole("checkbox").check();
      await row(3).focus();
      await page.keyboard.press("Control+o");
      await page.locator("#announcer").getByText(/^Opened https:\/\/.+ in your browser\.$/).waitFor();
      if (vp.width >= 1000) {
        await row(2).click();
        await sheet.getByRole("heading", { level: 2 }).first().waitFor();
        await expect(where, row(2).getAttribute("aria-selected").then((v) => v === "true"), "the clicked row is not open in the inspector");
        await expect(where, row(2).getAttribute("data-checked").then((v) => v === null), "opening a row in the inspector ticked it");
        await expect(where, row(4).getAttribute("aria-selected").then((v) => v === "false"), "a ticked row opened in the inspector");
        await expect(where, row(4).getAttribute("data-checked").then((v) => v === "true"), "opening another row unticked the ticked row");
        await scan(page, vp, "live-checked-and-inspected");
      }
    },
  },
  {
    // RES-05: save a filter, apply it, delete it.
    name: "results-saved",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-saved`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const count = page.locator("header.bar .count");
      const q = page.getByRole("textbox", { name: "Filter query" });
      const button = page.getByRole("button", { name: "Saved filters" });
      const panel = page.getByRole("group", { name: "Saved filters" });
      const onButton = () => activeIs(page, () => document.activeElement?.textContent?.includes("Saved filters") === true);

      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await row(2).locator("td.host").waitFor();

      // Nothing saved and no filter: the menu says so and Save is off.
      await button.click();
      await panel.getByText("No saved filters in this view yet.").waitFor();
      await expect(where, panel.getByRole("button", { name: "Save current filter" }).isDisabled(), "Save current filter is on with no filter");
      await expect(where, button.getAttribute("aria-expanded").then((v) => v === "true"), "the button does not say the menu is open");
      await scan(page, vp, "live-saved-empty");
      await page.keyboard.press("Escape");
      await panel.waitFor({ state: "detached" });
      await expect(where, onButton(), "Esc did not return focus to Saved filters");

      // Save the current filter under a name.
      await q.fill("status:2xx tech:nginx");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor();
      await button.click();
      await panel.getByRole("button", { name: "Save current filter" }).click();
      const dialog = page.getByRole("dialog", { name: "Save filter" });
      await dialog.waitFor();
      await expect(where, dialog.getByRole("button", { name: "Save filter" }).isDisabled(), "Save filter is on with no name");
      await scan(page, vp, "dialog-save-filter");
      await dialog.getByLabel("Name").fill("Nginx 2xx");
      await dialog.getByLabel("Name").press("Enter");
      await dialog.waitFor({ state: "detached" });
      await expect(where, focusMoves(page, () => document.activeElement?.textContent?.includes("Saved filters") === true), "focus did not return to Saved filters after saving");

      // A name that is taken (ignoring case) is refused where the user is looking.
      await button.click();
      await panel.getByRole("button", { name: "Save current filter" }).click();
      await dialog.getByLabel("Name").fill("nginx 2XX");
      await dialog.getByRole("button", { name: "Save filter" }).click();
      await dialog.getByRole("alert").getByText(/already exists/).waitFor();
      await expect(where, dialog.getByLabel("Name").getAttribute("aria-invalid").then((v) => v === "true"), "the name field is not marked invalid");
      await scan(page, vp, "dialog-save-filter-error");
      await dialog.getByRole("button", { name: "Cancel" }).click();
      await dialog.waitFor({ state: "detached" });

      // Apply it again after clearing the filter.
      await q.fill("");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor({ state: "detached" });
      await button.click();
      await scan(page, vp, "live-saved-menu");
      await panel.getByRole("button", { name: /^Nginx 2xx/ }).click();
      await panel.waitFor({ state: "detached" });
      await expect(where, q.inputValue().then((v) => v === "status:2xx tech:nginx"), "the saved filter was not applied");
      await count.getByText(/ of /).waitFor();
      await expect(where, onButton(), "focus did not return to Saved filters after applying");

      // Delete it: the menu is empty again and focus stays on the button.
      await button.click();
      await panel.getByRole("button", { name: "Delete saved filter Nginx 2xx" }).click();
      await panel.waitFor({ state: "detached" });
      await expect(where, onButton(), "focus did not return to Saved filters after deleting");
      await button.click();
      await panel.getByText("No saved filters in this view yet.").waitFor();
      await page.keyboard.press("Escape");
    },
  },
  {
    // RES-02: show, hide, reorder and resize columns; the layout is kept for the view.
    name: "results-columns",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-columns`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const heads = () => page.locator("thead th:not(.check-col):not(.fill)").evaluateAll((els) => els.map((e) => (e.textContent ?? "").trim()));
      const button = page.getByRole("button", { name: "Columns", exact: true });
      const panel = page.getByRole("group", { name: "Columns" });
      const sep = page.getByRole("separator", { name: "Resize Host column" });
      const widthOf = (loc) => loc.evaluate((el) => Math.round(el.parentElement.getBoundingClientRect().width));

      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await expect(where, heads().then((h) => same(h, ["Host", "Sources", "Resolved", "First seen", "Last seen", "Notes"])), "the default columns are wrong");

      await button.click();
      await expect(where, panel.getByRole("checkbox", { name: "Host" }).isDisabled(), "the host column can be hidden");
      await scan(page, vp, "subdomains-columns-menu");
      // Hide a column with the keyboard.
      await panel.getByRole("checkbox", { name: "Sources" }).focus();
      await page.keyboard.press("Space");
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "First seen", "Last seen", "Notes"])), "unticking Sources did not hide the column");
      // Move Last seen before First seen; focus stays on the button used.
      await panel.getByRole("button", { name: "Move Last seen up" }).click();
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "Last seen", "First seen", "Notes"])), "Move Last seen up did not reorder");
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Move Last seen up"), "focus left the Move up button");
      // A column that reaches the top: its Move up button turns off, so focus passes to Move down.
      await panel.getByRole("button", { name: "Move Sources up" }).click();
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Move Sources down"), "focus was lost when Move Sources up turned off");
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "Last seen", "First seen", "Notes"])), "moving a hidden column changed the visible order");
      await page.keyboard.press("Escape");
      await panel.waitFor({ state: "detached" });
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Columns"), "Esc did not return focus to Columns");

      // Resize with the keyboard: Left and Right, Shift for bigger steps, Home and End.
      const w0 = Number(await sep.getAttribute("aria-valuenow"));
      await sep.focus();
      for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowRight");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0 + 30), "ArrowRight did not widen the column by 10 px each");
      await expect(where, widthOf(sep).then((w) => Math.abs(w - (w0 + 30)) <= 1), "the header cell is not as wide as aria-valuenow says");
      await page.keyboard.press("Shift+ArrowLeft");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0 - 20), "Shift+ArrowLeft did not narrow the column by 50 px");
      await page.keyboard.press("Home");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === 80), "Home did not set the narrowest width");
      await expect(where, sep.getAttribute("aria-valuemax").then((v) => Number(v) === 800), "the separator does not give its largest width");
      await scan(page, vp, "subdomains-resize-focus");
      // The pointer: drag the edge 100 px to the right.
      const box = await sep.boundingBox();
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await page.mouse.down();
      await page.mouse.move(box.x + box.width / 2 + 100, box.y + box.height / 2, { steps: 4 });
      await page.mouse.up();
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Math.abs(Number(v) - 180) <= 1), "dragging 100 px did not widen the column by 100 px");
      // Double click puts the column back to its own width.
      await sep.dblclick();
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0), "double click did not reset the width");
      await page.keyboard.press("ArrowRight");
      await page.keyboard.press("ArrowRight");

      // The layout is kept for the view: leave and come back.
      await nav(/^Resolved/).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await expect(where, heads().then((h) => same(h, ["Host", "A", "AAAA", "CNAME", "Records", "First seen", "Notes"])), "Resolved took the Subdomains layout");
      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "Last seen", "First seen", "Notes"])), "the column layout was not kept");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0 + 20), "the column width was not kept");

      // Reset brings every column back.
      await button.click();
      await panel.getByRole("button", { name: "Reset columns" }).click();
      await expect(where, heads().then((h) => same(h, ["Host", "Sources", "Resolved", "First seen", "Last seen", "Notes"])), "Reset columns did not restore the default");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0), "Reset columns did not restore the widths");
    },
  },
  {
    // RES-10: a run adds rows; they are counted, not inserted above the viewport.
    name: "results-new-rows",
    state: "seeded",
    query: "&run=running&grow=1",
    async run(page, vp) {
      const where = `${vp.label} results-new-rows`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const info = page.locator(".sel-info");
      const sel = (text) => page.locator(".sel-info", { hasText: new RegExp(`^${text}$`) });
      const pill = page.getByRole("button", { name: /new rows?, show$/ });
      const rowCount = async () => Number(await page.locator("table.dt").getAttribute("aria-rowcount"));
      const firstHosts = () => page.locator("tbody tr[data-key] td.host").evaluateAll((els) => els.slice(0, 8).map((e) => (e.textContent ?? "").trim()));
      // Everything the live region says, with the time it said it.
      await page.evaluate(() => {
        window.__said = [];
        let last = "";
        new MutationObserver(() => {
          const t = document.getElementById("announcer")?.textContent ?? "";
          if (t && t !== last) window.__said.push({ t, at: Date.now() });
          last = t;
        }).observe(document.body, { childList: true, characterData: true, subtree: true });
      });

      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await row(2).locator("td.host").waitFor();
      const start = await rowCount();

      // A ticked row is in use, so new rows wait behind the button. The keyboard ticks it: the
      // table must not load new rows in the middle of a click, so a click could race with that.
      await row(3).focus();
      await page.keyboard.press("Space");
      await sel("1 selected").waitFor();
      const before = await firstHosts();
      await pill.waitFor({ timeout: 15000 });
      await expect(where, firstHosts().then((h) => same(h, before)), "rows moved while new rows were waiting");
      await expect(where, rowCount().then((n) => n === start), "the table grew before the button was used");
      await scan(page, vp, "live-new-rows");

      // The screen reader hears about them, but not more often than every 5 seconds (NFR-A3).
      await page.waitForTimeout(7000);
      const said = (await page.evaluate(() => window.__said)).filter((m) => /new rows?\. Use Show new rows/.test(m.t));
      await expect(where, said.length >= 1, "new rows were not announced");
      for (let i = 1; i < said.length; i++) {
        await expect(where, said[i].at - said[i - 1].at >= 4800, `new rows were announced twice within ${said[i].at - said[i - 1].at} ms`);
      }
      await expect(where, pill.evaluate((el) => !el.closest("[aria-live]")), "the button is inside a live region");

      // The button loads them: focus goes to the first row, and the tick stays.
      const shown = Number((await pill.textContent())?.replace(/[^0-9]/g, ""));
      await pill.click();
      // The run keeps adding rows, so a new count may already be on the button: the table is what shows it worked.
      await expect(
        where,
        page.waitForFunction((n) => Number(document.querySelector("table.dt")?.getAttribute("aria-rowcount")) > n, start, { timeout: 5000 }).then(() => true, () => false),
        "show did not load the new rows",
      );
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "2"), "focus did not move to the first row after show");
      await expect(where, info.textContent().then((t) => t?.includes("1 selected")), "the tick was lost when new rows loaded");
      await expect(where, shown > 0, "the button did not say how many rows");

      // At the top with nothing ticked, new rows just load.
      await page.getByRole("button", { name: "Clear selection" }).click();
      await info.waitFor({ state: "detached" });
      await page.locator("h1").focus();
      const loaded = await rowCount();
      await expect(
        where,
        page.waitForFunction((n) => Number(document.querySelector("table.dt")?.getAttribute("aria-rowcount")) > n, loaded, { timeout: 15000 }).then(() => true, () => false),
        "rows did not load by themselves at the top with nothing ticked",
      );
    },
  },
  {
    name: "results-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByText("No live hosts yet").waitFor();
      await scan(page, vp, "live-empty");
      await page.getByRole("button", { name: "Go to pipeline" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    name: "dropped",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("button", { name: /^Dropped by scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Dropped by scope" }).waitFor();
      await page.getByText("*.legacy.acme.example").first().waitFor();
      await scan(page, vp, "dropped");
      await page.getByRole("group", { name: "Stage" }).getByRole("button", { name: /Check 3, resolve/ }).click();
      await page.getByText("203.0.113.200/29").first().waitFor();
      await scan(page, vp, "dropped-resolve");
    },
  },
  {
    name: "dropped-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("button", { name: /^Dropped by scope/ }).click();
      await page.getByText("Nothing dropped by scope").waitFor();
      await scan(page, vp, "dropped-empty");
    },
  },
  {
    name: "third-party",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByRole("button", { name: "7 held, review" }).click();
      await page.getByRole("heading", { level: 1, name: "Third-party hosts" }).waitFor();
      await page.getByText("7 hosts point to a third party").waitFor();
      await scan(page, vp, "third-party");
      // J6: Skip for Shopify, Probe for one unknown host, remembered.
      await page.getByRole("button", { name: "Skip all 2" }).first().click();
      await page.getByRole("group", { name: "Decision for careers.acme.example" }).getByRole("button", { name: "Probe" }).click();
      await page.getByRole("checkbox", { name: "Remember for this engagement" }).check();
      await page.getByRole("button", { name: "Apply 3 decisions" }).click();
      await page.getByText("4 hosts point to a third party").waitFor();
      await expect(`${vp.label} apply decisions`, focusLost(page).then((x) => !x), "focus fell to the page body after Apply");
      await page.getByRole("group", { name: "Show" }).getByRole("button", { name: "All" }).click();
      await page.getByRole("heading", { name: "Decided in this run" }).waitFor();
      await scan(page, vp, "third-party-all");
      await page.getByRole("button", { name: "Forget Heroku" }).click();
      await page.getByRole("button", { name: "Forget Heroku" }).waitFor({ state: "detached" });
      await expect(`${vp.label} forget`, focusLost(page).then((x) => !x), "focus fell to the page body after Forget");
    },
  },
  {
    name: "third-party-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("button", { name: "Engagement settings" }).click();
      await page.getByRole("heading", { name: "Third-party hosts" }).waitFor();
      await page.getByRole("group", { name: "Hosts that point to a third party" }).getByRole("button", { name: "Skip" }).click();
      await page.getByText(/Hosts that point to a third party: Skip/).waitFor({ state: "attached" });
      await page.getByRole("button", { name: "Manage" }).click();
      await page.getByRole("heading", { level: 1, name: "Third-party hosts" }).waitFor();
      await page.getByText("No hosts are held").waitFor();
      await scan(page, vp, "third-party-empty");
    },
  },
  {
    name: "export",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} export`;
      await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
      const nav = page.getByRole("navigation", { name: "Main" });
      const tag = page.locator(".panel-head .tag .mono");
      const preview = page.locator("pre.preview");
      const spoken = page.locator("#announcer");
      const radio = (name) => page.getByRole("radio", { name: new RegExp(`^${name}`) });
      const pressed = (name) => page.getByRole("group", { name: "Format" }).getByRole("button", { name }).getAttribute("aria-pressed");

      // A filter set on Live hosts is the one the export uses (EXP-01).
      await nav.getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await page.getByRole("searchbox", { name: "Filter query" }).or(page.getByRole("textbox", { name: "Filter query" })).fill("status:2xx tech:nginx");
      await page.keyboard.press("Enter");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();

      await nav.getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await tag.getByText("acme.example-live-urls.txt").waitFor();
      await expect(where, preview.textContent().then((t) => /^https:\/\/\S+\n/.test(t ?? "")), "the URL list preview does not start with a URL");
      await expect(where, page.locator(".panel-head .meta").textContent().then((t) => /^First 50 of [\d,]+ lines$/.test(t ?? "")), "the preview does not say how many lines it shows");
      await expect(where, page.getByRole("group", { name: "Filter" }).textContent().then((t) => /status:2xx tech:nginx/.test(t ?? "") && /\d URLs?/.test(t ?? "")), "the view's filter and the row count are not shown");
      await expect(where, radio("URL list").isChecked(), "URL list is not the default preset");
      await scan(page, vp, "export");

      // Preset, format and view change with the keyboard alone, and the preview follows.
      await radio("URL list").focus();
      await page.keyboard.press("ArrowUp");
      await tag.getByText("acme.example-live-hosts.txt").waitFor();
      await expect(where, preview.textContent().then((t) => !t?.includes("://") && /^\S+\.acme\.example\n/.test(t ?? "")), "Host list does not show host names");
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("type") === "radio"), "focus left the preset group");
      for (let i = 0; i < 2; i++) await page.keyboard.press("ArrowDown");
      await tag.getByText("acme.example-live-nuclei.txt").waitFor();
      await page.keyboard.press("ArrowDown");
      await tag.getByText("acme.example-live-csv.csv").waitFor();
      // Choosing a preset sets its format; txt can't hold every column.
      await expect(where, pressed("csv").then((v) => v === "true"), "Full CSV did not set the csv format");
      await expect(where, page.getByRole("button", { name: "txt", exact: true }).isDisabled(), "txt is offered for Full CSV");
      await expect(where, preview.textContent().then((t) => /^url,host,status,/.test(t ?? "")), "Full CSV preview has no header row");
      const format = page.getByRole("group", { name: "Format" });
      await format.getByRole("button", { name: "json", exact: true }).focus();
      await page.keyboard.press("Enter");
      await tag.getByText("acme.example-live-csv.json").waitFor();
      await expect(where, preview.textContent().then((t) => t?.includes('"meta"') && t.includes('"rows"')), "JSON preview has no meta header");
      await scan(page, vp, "export-json");
      for (const f of ["jsonl", "md"]) {
        await format.getByRole("button", { name: f, exact: true }).click();
        await tag.getByText(`acme.example-live-csv.${f}`).waitFor();
      }
      await expect(where, preview.textContent().then((t) => t?.startsWith("| url | host |")), "Markdown preview is not a table");

      // URL lists exist only for Live hosts: another view falls back to the host list, and says so.
      await radio("URL list").check();
      await page.getByLabel("View", { exact: true }).selectOption("resolved");
      await tag.getByText("acme.example-resolved-hosts.txt").waitFor();
      await expect(where, radio("Host list").isChecked(), "Resolved did not fall back to Host list");
      await expect(where, radio("URL list").isDisabled(), "URL list is offered for Resolved");
      await expect(where, spoken.textContent().then((t) => /Preset changed to Host list/.test(t ?? "")), "the preset change was not announced");
      await scan(page, vp, "export-resolved");
      await page.getByLabel("View", { exact: true }).selectOption("live");
      await radio("URL list").check();
      await tag.getByText("acme.example-live-urls.txt").waitFor();

      // EXP-06: Copy puts the export on the clipboard and reads out the result.
      const copy = page.getByRole("button", { name: "Copy" });
      await copy.focus();
      await page.keyboard.press("Enter");
      await expect(where, page.waitForFunction(() => /^[\d,]+ URLs? copied\.$/.test(document.querySelector("#announcer")?.textContent ?? ""), null, { timeout: 3000 }).then(() => true, () => false), "Copy did not announce that it copied the URLs");
      const clip = await page.evaluate(() => navigator.clipboard.readText()).catch((e) => `error: ${e.message}`);
      await expect(where, /^https:\/\/\S+\r?\n/.test(clip), `the clipboard does not hold the URL list: ${JSON.stringify(clip.slice(0, 80))}`);
      await expect(where, focusLost(page).then((x) => !x), "focus fell to the page body after Copy");

      // EXP-01: Save asks Rust for a file, then says where it went.
      const save = page.getByRole("button", { name: "Save file" });
      await save.focus();
      await page.keyboard.press("Enter");
      await page.getByText(/Saved [\d,]+ URLs? to/).waitFor();
      // The announcer fills a moment after the message is sent (a11y.ts clears it first).
      await expect(where, page.waitForFunction(() => /^Saved [\d,]+ URLs? to .*acme\.example-live-urls\.txt\.$/.test(document.querySelector("#announcer")?.textContent ?? ""), null, { timeout: 3000 }).then(() => true, () => false), "Save did not announce the file");
      await expect(where, activeIs(page, () => document.activeElement?.textContent?.includes("Save file")), "focus left the Save button");
      await scan(page, vp, "export-saved");

      // "Change it in Live hosts" goes to the view that owns the filter.
      await page.getByRole("button", { name: "Change it in Live hosts" }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
    },
  },
  {
    name: "export-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await page.getByText("Nothing to export").waitFor();
      for (const name of ["Copy", "Save file"]) {
        await expect(`${vp.label} export-empty`, page.getByRole("button", { name }).getAttribute("aria-disabled").then((v) => v === "true"), `${name} is not disabled when there is nothing to export`);
      }
      await scan(page, vp, "export-empty");
    },
  },
  {
    name: "switcher",
    state: "seeded",
    async run(page, vp) {
      const sw = page.locator(".switcher");
      await sw.waitFor();
      await sw.focus();
      await page.keyboard.press("Enter");
      await page.getByRole("menu").waitFor();
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.getAttribute("role") === "menuitemradio"), "Enter did not move focus into the menu");
      await page.keyboard.press("ArrowDown");
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.textContent?.includes("globex.example")), "ArrowDown did not move to the next engagement");
      await page.keyboard.press("End");
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.textContent?.includes("New engagement")), "End did not move to the last item");
      await scan(page, vp, "switcher-menu");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.classList.contains("switcher")), "Esc did not return focus to the switcher");

      await sw.click();
      await page.getByRole("menuitem", { name: "New engagement" }).click();
      await page.getByRole("heading", { level: 1, name: "New engagement" }).waitFor();
      await scan(page, vp, "engagement-new");
    },
  },
  {
    name: "engagement-settings",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("button", { name: "Engagement settings" }).click();
      await page.getByRole("heading", { level: 1, name: "Engagement settings" }).waitFor();
      await scan(page, vp, "engagement-settings");
      await page.getByRole("button", { name: "Delete engagement" }).click();
      await page.getByRole("alertdialog").waitFor();
      await page.getByLabel(/to confirm/).fill("acme.example");
      await scan(page, vp, "dialog-delete");
      await page.getByRole("alertdialog").getByRole("button", { name: "Delete engagement" }).click();
      await page.getByText("globex.example").first().waitFor();
      await page.waitForTimeout(200);
      await expect(`${vp.label} delete engagement`, page.getByRole("alertdialog").count().then((n) => n === 0), "the delete dialog stayed open after deleting");
    },
  },
  {
    // NFR-R3: a database that failed its integrity check after an unclean exit opens read-only.
    name: "integrity",
    state: "seeded",
    query: "&integrity=damaged",
    async run(page, vp) {
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      const notice = page.getByRole("region", { name: /read-only because its database may be damaged/ });
      await notice.waitFor();
      await expect(`${vp.label} integrity`, notice.getByText("backups", { exact: true }).count().then((n) => n > 0), "the notice does not name the backups folder");
      await scan(page, vp, "integrity-pipeline");
      // It stays on the other engagement screens, below the same landmarks.
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await notice.waitFor();
      await scan(page, vp, "integrity-live");
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await notice.waitFor();
      // The button works from the keyboard and focus stays on it.
      const open = notice.getByRole("button", { name: "Open engagement folder" });
      await open.focus();
      await page.keyboard.press("Enter");
      await expect(`${vp.label} integrity`, activeIs(page, () => document.activeElement?.textContent?.includes("Open engagement folder")), "focus left the Open engagement folder button");
      // Settings is not about the engagement, so the notice is not there.
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await expect(`${vp.label} integrity`, notice.count().then((n) => n === 0), "the notice shows on Settings");
    },
  },
  {
    name: "settings",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      for (const section of ["API keys", "Tools", "Resolvers", "Performance", "Data", "Privacy", "About"]) {
        await page.locator(".subnav").getByRole("button", { name: section }).click();
        await page.waitForTimeout(150);
        await scan(page, vp, `settings-${section.toLowerCase().replace(" ", "-")}`);
      }
      // A rejected value marks its field invalid and points it at the error.
      await page.locator(".subnav").getByRole("button", { name: "Tools" }).click();
      const f = page.getByLabel("httpx threads");
      await f.fill("999");
      await f.press("Enter");
      await page.getByRole("alert").waitFor();
      await expect(`${vp.label} settings`, f.getAttribute("aria-invalid").then((v) => v === "true"), "rejected field is not marked aria-invalid");
      await scan(page, vp, "settings-tools-error");
    },
  },
  {
    // ENG-09, ENG-10: the optional Program section of New engagement, with problems on three fields.
    name: "program-new",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} program on new engagement`;
      await page.locator(".switcher").click();
      await page.getByRole("menuitem", { name: "New engagement" }).click();
      await page.getByRole("heading", { level: 1, name: "New engagement" }).waitFor();
      const toggle = page.getByRole("button", { name: "Program (optional)" });
      await expect(w, toggle.getAttribute("aria-expanded").then((v) => v === "false"), "the Program section is not collapsed at first");
      await toggle.click();
      await expect(w, toggle.getAttribute("aria-expanded").then((v) => v === "true"), "aria-expanded did not change when the section opened");
      await page.getByLabel("Platform").selectOption("intigriti");
      await page.getByLabel("Program URL").fill("ftp://app.intigriti.com/programs/acme");
      await page.getByLabel("Your handle").fill("pentester");
      await page.getByLabel("Program rules").fill("Automated tooling: max. 10 requests /sec.\nNo denial-of-service testing.");
      await page.getByLabel("httpx rate cap").fill("10");
      await page.getByRole("button", { name: "Add header" }).click();
      await expect(w, focusMoves(page, () => document.activeElement?.getAttribute("aria-label") === "Header 1 name"), "focus did not move to the new header row");
      await page.getByLabel("Header 1 name").fill("Host");
      await page.getByLabel("Header 1 value").fill("{handle}");
      await scan(page, vp, "program-new-filled");

      // Create with problems: nothing is created, the problems sit on their fields, focus goes to the first.
      await page.getByLabel("Name", { exact: true }).fill("initech.example");
      await page.getByLabel("In scope", { exact: true }).fill("initech.example");
      await page.getByRole("checkbox", { name: /I am authorized/ }).check();
      await page.getByRole("button", { name: "Create engagement" }).click();
      await page.getByText("The program URL must start with https://").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.id === "e-pu"), "focus did not move to the first invalid field");
      await expect(w, page.getByLabel("Program URL").getAttribute("aria-invalid").then((v) => v === "true"), "the URL field is not marked aria-invalid");
      await expect(w, page.getByLabel("Program URL").getAttribute("aria-describedby").then((v) => v === "e-pu-h"), "the URL field is not described by its error");
      await expect(w, page.getByLabel("Header 1 name").getAttribute("aria-invalid").then((v) => v === "true"), "the Host header is not marked aria-invalid");
      await expect(w, page.getByRole("alert").count().then((n) => n === 2), "each problem should be one role=alert message");
      await expect(w, page.getByRole("heading", { level: 1, name: "New engagement" }).count().then((n) => n === 1), "the engagement was created although the program had problems");
      await scan(page, vp, "program-new-errors");

      // Fixing a field clears its message. Removing the row puts focus on Add header.
      await page.getByLabel("Program URL").fill("https://app.intigriti.com/programs/acme/acme");
      await expect(w, page.getByLabel("Program URL").getAttribute("aria-invalid").then((v) => v === null), "a fixed field still shows its error");
      await page.getByRole("button", { name: "Remove header 1" }).click();
      await expect(w, activeIs(page, () => document.activeElement?.textContent?.includes("Add header")), "focus did not move to Add header after removing a row");
      await page.getByRole("button", { name: "Create engagement" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    // ENG-09, ENG-10: the Program panel of Engagement settings.
    name: "program-settings",
    state: "seeded",
    query: "&program=set",
    async run(page, vp) {
      const w = `${vp.label} program settings`;
      await page.getByRole("button", { name: "Engagement settings" }).click();
      await page.getByRole("heading", { level: 1, name: "Engagement settings" }).waitFor();
      await page.getByLabel("Program URL").waitFor();
      await scan(page, vp, "program-settings");
      await expect(w, page.getByRole("button", { name: "Save program" }).getAttribute("aria-disabled").then((v) => v === "true"), "Save program is available with nothing changed");

      await page.getByLabel("httpx rate cap").fill("5000");
      await page.getByLabel("Program URL").fill("ftp://app.intigriti.com/programs/acme");
      await page.getByRole("button", { name: "Add header" }).click();
      await page.getByLabel("Header 2 name").fill("Host");
      await page.getByLabel("Header 2 value").fill("acme.example");
      await page.getByRole("button", { name: "Save program" }).click();
      await page.getByText("Not saved. Fix the 3 fields marked above.").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.id === "s-pu"), "focus did not move to the first invalid field");
      await expect(w, page.locator('[aria-invalid="true"]').count().then((n) => n === 3), "three fields should be marked aria-invalid");
      await scan(page, vp, "program-settings-errors");

      await page.getByLabel("Program URL").fill("https://app.intigriti.com/programs/acme/acme");
      await page.getByLabel("httpx rate cap").fill("10");
      await page.getByRole("button", { name: "Remove header 2" }).click();
      await page.getByLabel("Your handle").fill("pentester-2");
      const save = page.getByRole("button", { name: "Save program" });
      await save.click();
      await page.getByText("Saved.", { exact: true }).waitFor();
      await expect(w, activeIs(page, () => document.activeElement?.textContent?.includes("Save program")), "focus left Save program after saving");
      await expect(w, save.getAttribute("aria-disabled").then((v) => v === "true"), "Save program stayed available after saving");
    },
  },
  {
    // ENG-09: the program card on Scope: rules as plain text, the page link, the stale hint.
    name: "program-scope",
    state: "seeded",
    query: "&program=set",
    async run(page, vp) {
      const w = `${vp.label} program card`;
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByRole("heading", { level: 2, name: "Program", exact: true }).waitFor();
      await expect(w, page.getByText("It may have changed.").count().then((n) => n === 0), "the stale hint shows for a scope copied 18 days ago");
      await page.getByText("httpx 10/s · 1 header").waitFor();
      await scan(page, vp, "program-card");
      const more = page.getByRole("button", { name: "Show all 5 lines" });
      await expect(w, more.getAttribute("aria-expanded").then((v) => v === "false"), "Show all is not collapsed at first");
      await more.click();
      await page.getByRole("button", { name: "Show fewer" }).waitFor();
      // Rules are plain text: a tag-like word stays as typed.
      await page.getByText("<security@acme.example>").waitFor();
      await scan(page, vp, "program-card-all");
      await page.getByRole("button", { name: /Open in browser/ }).click();
      await expect(w, page.getByRole("alert").count().then((n) => n === 0), "opening the program page showed an error");
    },
  },
  {
    name: "program-scope-stale",
    state: "seeded",
    query: "&program=stale",
    async run(page, vp) {
      const w = `${vp.label} stale program scope`;
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByText("Program scope copied 92 days ago. It may have changed.").waitFor();
      await scan(page, vp, "program-card-stale");
      await page.getByRole("button", { name: "Update the date" }).click();
      await page.getByRole("heading", { level: 1, name: "Engagement settings" }).waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.id === "s-prog-t"), "focus did not move to the Program panel");
      await scan(page, vp, "program-settings-from-scope");
    },
  },
  {
    // ENG-10, RUN-11: the caps line on the pipeline bar and the Program caps panel of run details.
    name: "program-caps",
    state: "seeded",
    query: "&run=running&program=set",
    async run(page, vp) {
      const w = `${vp.label} program caps`;
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByRole("region", { name: "Pipeline" }).getByText("Program caps applied: httpx 10/s · 1 header").waitFor();
      await scan(page, vp, "program-caps-pipebar");
      await page.getByRole("button", { name: "Run details" }).click();
      await page.getByRole("heading", { level: 1, name: "Run details" }).waitFor();
      await page.getByRole("heading", { level: 2, name: "Program caps" }).waitFor();
      await expect(w, page.getByText("X-Intigriti-Username: pentester").count().then((n) => n === 1), "the header sent is not listed once");
      await scan(page, vp, "program-caps-details");
    },
  },
];

// ---------- run ----------

rmSync(out, { recursive: true, force: true });
const server = await createServer({ root, logLevel: "error", server: { port: 1431, strictPort: false } });
await server.listen();
const base = server.resolvedUrls.local[0];

let browser;
for (const channel of ["msedge", "chrome"]) {
  try {
    browser = await chromium.launch({ channel });
    break;
  } catch {
    /* try the next installed browser */
  }
}
if (!browser) {
  console.error("Microsoft Edge or Google Chrome is needed to run the accessibility check.");
  process.exit(2);
}

for (const vp of VIEWPORTS) {
  for (const s of scenarios) {
    if (only && !s.name.includes(only)) continue;
    // axe needs a page that belongs to an explicit browser context.
    // The clipboard is read back to check what the copy commands wrote.
    const context = await browser.newContext({ viewport: { width: vp.width, height: vp.height }, permissions: ["clipboard-read", "clipboard-write"] });
    const page = await context.newPage();
    page.on("pageerror", (e) => fail(`${vp.label} ${s.name}`, `page error: ${e.message}`));
    await page.goto(`${base}tests/a11y/harness.html?state=${s.state}${s.query ?? ""}`);
    try {
      await s.run(page, vp);
    } catch (e) {
      fail(`${vp.label} ${s.name}`, `scenario stopped: ${e.message.split("\n")[0]}`);
      await page.screenshot({ path: join(out, `${vp.label}-${s.name}-stopped.png`) }).catch(() => {});
    }
    await context.close();
    console.log(`${failures.length ? "…" : "✓"} ${vp.label} ${s.name}`);
  }
}

await browser.close();
await server.close();

if (failures.length) {
  console.error(`\n${failures.length} accessibility problem(s):\n`);
  for (const f of failures) console.error(`  ✗ ${f}`);
  console.error(`\nScreenshots: ${out}`);
  process.exit(1);
}
console.log(`\nNo accessibility problems found. Screenshots: ${out}`);
