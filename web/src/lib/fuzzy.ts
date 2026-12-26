// A tiny fuzzy matcher: every word of the query must be found in the text — best as the start
// of a word, then anywhere inside one, then as letters in order. No dependency.

const norm = (s: string): string => s.toLowerCase().normalize('NFKD').replace(/[̀-ͯ]/g, '');

function subsequence(needle: string, hay: string): boolean {
  let i = 0;
  for (let j = 0; j < hay.length && i < needle.length; j++) if (hay[j] === needle[i]) i++;
  return i === needle.length;
}

function wordScore(word: string, text: string, compact: string): number {
  if (text.startsWith(word)) return 100;
  const at = text.indexOf(word);
  if (at > 0) return /[\s\-_./:(]/.test(text[at - 1]) ? 80 : 50;
  // "signups" finds "sign-ups", "pageview" finds "page views"
  if (compact.includes(word.replace(/[\s\-_.]/g, ''))) return 45;
  return word.length >= 3 && subsequence(word, compact) ? 12 : 0;
}

/** 0 when `query` does not match `text`; higher is better. An empty query matches everything. */
export function fuzzyScore(query: string, text: string): number {
  const q = norm(query).trim();
  if (!q) return 1;
  const t = norm(text);
  const compact = t.replace(/[\s\-_.]/g, '');
  if (t === q) return 1000;
  let total = 0;
  for (const w of q.split(/\s+/)) {
    const s = wordScore(w, t, compact);
    if (!s) return 0;
    total += s;
  }
  // shorter texts are closer matches
  return total + Math.max(0, 20 - t.length / 4);
}

export interface Ranked<T> {
  item: T;
  score: number;
}

/** Items that match, best first; `texts` lists what to match against, most important first. */
export function fuzzyRank<T>(items: T[], query: string, texts: (item: T) => (string | undefined)[], limit = 50): Ranked<T>[] {
  if (!query.trim()) return items.slice(0, limit).map((item) => ({ item, score: 1 }));
  const out: Ranked<T>[] = [];
  for (const item of items) {
    let best = 0;
    const list = texts(item);
    for (let i = 0; i < list.length; i++) {
      const t = list[i];
      if (!t) continue;
      const s = fuzzyScore(query, t) * (i === 0 ? 1 : 0.7);
      if (s > best) best = s;
    }
    if (best > 0) out.push({ item, score: best });
  }
  return out.sort((a, b) => b.score - a.score).slice(0, limit);
}
