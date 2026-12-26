/**
 * Typings for the Featherstat browser tracker (`/t.js`).
 *
 *   <script defer src="https://HOST/t.js" data-site="my-site" data-key="fs_ingest_…"></script>
 *
 * Script attributes: `data-site`, `data-key`, `data-api`, `data-auto="false"`,
 * `data-hash="true"`, `data-exclude="/admin/*,/internal/*"`.
 */

/** Free-form event properties. Keep values small and flat; never personal data. */
export type FeatherstatProps = Record<string, string | number | boolean | null>;

export interface Featherstat {
  /**
   * Queue-compatible call form, valid before and after the script has loaded:
   * `featherstat('track', 'signup', { plan: 'pro' })`.
   */
  (method: 'track', name: string, props?: FeatherstatProps | null, value?: number): void;
  (method: 'page', url?: string): void;
  (method: 'identify', hashedUserId: string | null): void;

  /**
   * Send a custom event. `value` is the event's numeric measure (`v` on the
   * wire, `value` in the `events` dataset). Only after the script has loaded.
   */
  track(name: string, props?: FeatherstatProps | null, value?: number): void;

  /**
   * Record a pageview by hand (always sent, never de-duplicated). `url` may be
   * relative; it defaults to the current location. Ends the previous page
   * first (its `engage` and web vitals go out).
   */
  page(url?: string): void;

  /**
   * Attach a HASHED account id to every later event (`uid` on the wire), or
   * clear it with `null`. Held in memory only: call it again on each page load.
   */
  identify(hashedUserId: string | null): void;

  /** Calls made before the script loaded (the stub's queue). */
  q?: IArguments[];
}

declare global {
  interface Window {
    featherstat: Featherstat;
    /** Set to `true` (before or after load) and nothing is sent. */
    featherstatDisabled?: boolean;
  }
  const featherstat: Featherstat;
}

/** The body of `POST /e`, as the tracker sends it (docs/API.md §9). */
export interface FeatherstatBeacon {
  /** site (`data-site`); absent when the attribute is */
  s?: string;
  /** event name */
  n: 'pageview' | 'engage' | 'outbound' | 'download' | 'js_error' | 'web_vital' | (string & {});
  /** page URL, without the fragment unless `data-hash="true"` */
  u: string;
  /** `document.referrer`, absent when empty or same-host */
  r?: string;
  /** IANA time zone */
  t?: string;
  /** `navigator.language` */
  l?: string;
  /** viewport width, px */
  w?: number;
  /** value: `track`'s third argument; the metric value of a `web_vital` */
  v?: number;
  /** `engage`: visible ms since the previous `engage` of this pageview */
  d?: number;
  /** `engage`: deepest scroll so far on this pageview, 0–100 */
  sc?: number;
  /** hashed account id from `identify` */
  uid?: string;
  /** props */
  p?: FeatherstatProps;
}

export {};
