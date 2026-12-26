// The tracker's script tag and what the server's snippets need filled in, as setup, Help and
// the Projects page show them.
export const SERVER_ORIGIN = typeof window === 'undefined' ? 'https://stats.example.com' : window.location.origin;

const attr = (s: string) => s.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');

/** `site`: the project's slug. `key`: the source's ingest key. Without one the tag only works on a demo-mode server. */
export const trackerSnippet = (site: string, key?: string | null, origin: string = SERVER_ORIGIN): string =>
  `<script defer src="${origin}/t.js" data-site="${attr(site)}"${key ? ` data-key="${attr(key)}"` : ''}></script>`;

/** The server writes this host into snippets and links when it does not know its public address. */
const PLACEHOLDER_HOST = 'https://YOUR-FEATHERSTAT-HOST';

/** A snippet from the server, with this page's own origin where the server left its placeholder. */
export const withOrigin = (snippet: string, origin: string = SERVER_ORIGIN): string => snippet.split(PLACEHOLDER_HOST).join(origin);

/** An invitation link: the server's `url` when it knows its public address, else `path` on this origin. */
export const inviteLink = (inv: { url?: string; path?: string }, origin: string = SERVER_ORIGIN): string =>
  inv.url && /^https?:\/\//.test(inv.url) ? inv.url : `${origin}${inv.path ?? inv.url ?? ''}`;
