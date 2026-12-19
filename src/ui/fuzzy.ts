// Fuzzy matching for the command palette (NAV-02): the query's characters must appear in order
// in the text, not necessarily next to each other ("gl" finds "Go to live hosts"). Matches rank
// higher when characters sit together, start words, or start the text.

export type Match = {
  /** Higher is better. */
  score: number;
  /** Indexes in the text of the matched characters, for highlighting. */
  marks: number[];
};

const WORD_START = /[\s\-_./:,]/;

const isWordStart = (t: string, i: number) => i === 0 || WORD_START.test(t[i - 1]);

/** Best alignment of `q` as a subsequence of `t` (both lower case), or null. A small dynamic
 *  programme: the texts are labels, so this is a few hundred steps at most. */
function align(q: string, t: string): Match | null {
  const n = q.length;
  const m = t.length;
  if (n === 0) return { score: 0, marks: [] };
  if (n > m) return null;
  // best[i][j]: best score with q[i] matched at t[j]; from[i][j]: where q[i-1] matched.
  const best: number[][] = [];
  const from: number[][] = [];
  for (let i = 0; i < n; i++) {
    best.push(new Array<number>(m).fill(-Infinity));
    from.push(new Array<number>(m).fill(-1));
    for (let j = i; j < m; j++) {
      if (q[i] !== t[j]) continue;
      // Every match scores 1, a word start 6 more, and the very first character 8 more.
      const here = 1 + (isWordStart(t, j) ? 6 : 0) + (j === 0 ? 8 : 0);
      if (i === 0) {
        // Starting late costs a little, so a prefix beats the same letters further in.
        best[0][j] = here - j * 0.05;
        continue;
      }
      for (let k = i - 1; k < j; k++) {
        const prev = best[i - 1][k];
        if (prev === -Infinity) continue;
        // Characters side by side are worth the most; a gap costs a little per skipped character.
        const link = k === j - 1 ? 5 : -0.1 * (j - k - 1);
        const s = prev + here + link;
        if (s > best[i][j]) {
          best[i][j] = s;
          from[i][j] = k;
        }
      }
    }
  }
  let end = -1;
  let score = -Infinity;
  for (let j = n - 1; j < m; j++) {
    if (best[n - 1][j] > score) {
      score = best[n - 1][j];
      end = j;
    }
  }
  if (end < 0) return null;
  const marks: number[] = [];
  for (let i = n - 1, j = end; i >= 0; i--) {
    marks.unshift(j);
    j = from[i][j];
  }
  return { score, marks };
}

/** Matches `query` against a command's label first, then against label and keywords together.
 *  Spaces in the query are ignored, so "go live" and "golive" match the same. Only characters
 *  of the label are marked. Returns null when the query is not found. */
export function fuzzyMatch(query: string, label: string, keywords = ""): Match | null {
  const q = query.toLowerCase().replace(/\s+/g, "");
  if (!q) return { score: 0, marks: [] };
  const l = label.toLowerCase();
  const inLabel = align(q, l);
  // A label match beats a keyword match; a whole-label prefix beats both.
  if (inLabel) return { score: inLabel.score + 40 + (l.replace(/\s+/g, "").startsWith(q) ? 20 : 0), marks: inLabel.marks };
  if (!keywords) return null;
  const both = align(q, `${l} ${keywords.toLowerCase()}`);
  if (!both) return null;
  return { score: both.score, marks: both.marks.filter((i) => i < l.length) };
}

/** Splits `text` into runs, flagging the ones that are matched, for <mark> rendering. */
export function highlight(text: string, marks: number[]): { text: string; hit: boolean }[] {
  const set = new Set(marks);
  const out: { text: string; hit: boolean }[] = [];
  for (let i = 0; i < text.length; i++) {
    const hit = set.has(i);
    const last = out[out.length - 1];
    if (last && last.hit === hit) last.text += text[i];
    else out.push({ text: text[i], hit });
  }
  return out;
}
