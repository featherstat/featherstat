// Settings → Ingest rules (admins): per project, which pages may report into it, a daily
// quota and its answer to the opt-out signals; how much each has sent and how much was turned
// away; and the limits that apply to all of them. Keys are not here: they belong to sources
// (the Projects page). The API calls these documents "sites": `/api/admin/sites/{project slug}`.
import { useState } from 'react';
import { Link } from 'react-router-dom';
import { createSite, deleteSite, getIngestStats, listSites, updateSite } from '../../api/client';
import type { BeaconCounters, IngestStats, Site, SiteInput } from '../../api/types';
import { Icon } from '../../components/Icon';
import { Modal } from '../../components/Overlay';
import { ErrorState, Loading } from '../../components/States';
import { formatAgo, formatDateTime } from '../../lib/format';
import { errorMessage, usePoll } from '../../lib/hooks';
import { useScope } from '../../store/scope';
import { Confirm } from './bits';
import { NumberRow, SaveBar, ToggleRow, useServerSettings, type SettingsForm } from './serverSettings';

/** Why a beacon was not stored, in plain words (docs/API.md §9). */
const REASON: Record<string, string> = {
  bot: 'bot or crawler',
  datacenter: 'automated client',
  referrer_spam: 'referrer spam',
  origin_not_allowed: 'page not on the allowed domains',
  unknown_site: 'project without rules',
  opt_out: 'visitor opted out',
  quota: 'daily quota reached',
  rate_limited_ip: 'too many from one address',
  rate_limited_site: 'project rate limit',
  circuit_breaker: 'circuit breaker open',
  malformed: 'could not be read',
  too_large: 'too large',
  bad_name: 'invalid event name',
  bad_url: 'invalid page address',
  unavailable: 'server could not store it',
};
const reasonWord = (r: string) => REASON[r] ?? r.replace(/_/g, ' ');

const n = (v: number) => v.toLocaleString('en-US');
const dropped = (c: BeaconCounters) => c.rejected + c.rate_limited;
const EMPTY: BeaconCounters = { accepted: 0, duplicate: 0, rate_limited: 0, rejected: 0, by_reason: {} };

function Reasons({ c }: { c: BeaconCounters }) {
  const list = Object.entries(c.by_reason).filter(([, v]) => v > 0).sort((a, b) => b[1] - a[1]);
  if (list.length === 0) return null;
  return (
    <span className="list__desc set-reasons">
      {list.map(([r, v]) => <span key={r}>{n(v)} × {reasonWord(r)}</span>)}
    </span>
  );
}

function Counters({ c }: { c: BeaconCounters }) {
  const d = dropped(c);
  return (
    <>
      <td className="is-num is-right">{n(c.accepted)}</td>
      <td>
        <span className={`set-mono set-dropped${d > 0 ? ' is-some' : ''}`}>{n(d)}</span>
        <Reasons c={c} />
      </td>
    </>
  );
}

interface Row {
  slug: string;
  name: string;
  /** The project's rules; null = none set, the server-wide settings apply. */
  site: Site | null;
  /** Not a project on record: a name that sent beacons, or rules left from before. */
  loose: boolean;
}

export default function SitesSection() {
  const sites = usePoll((signal) => listSites(signal), 10_000);
  const stats = usePoll((signal) => getIngestStats(signal), 10_000);
  const settings = useServerSettings();
  const projects = useScope((s) => s.projects);
  const [editing, setEditing] = useState<Row | null>(null);
  const [removing, setRemoving] = useState<Site | null>(null);

  if (!sites.data || !settings.data) {
    const err = sites.error ?? settings.error;
    return <section className="panel set__state">{err ? <ErrorState message={err} onRetry={() => { sites.reload(); settings.reload(); }} /> : <Loading label="Loading ingest rules" />}</section>;
  }
  const list = sites.data.sites;
  const st: IngestStats | null = stats.data;
  const ingest = settings.form('ingest');
  const bySlug = new Map(list.map((s) => [s.id, s]));
  const rows: Row[] = [
    ...projects.map((p) => ({ slug: p.slug, name: p.name, site: bySlug.get(p.slug) ?? null, loose: false })),
    ...list.filter((s) => !projects.some((p) => p.slug === s.id)).map((s) => ({ slug: s.id, name: s.name, site: s, loose: true })),
  ];
  const known = new Set(rows.map((r) => r.slug));
  // names that sent beacons without being on record; "(not read)" and "(other sites)" are buckets, not projects
  const others = Object.entries(st?.beacons.sites ?? {}).filter(([id, c]) => !known.has(id) && c.accepted + c.duplicate + dropped(c) > 0).sort((a, b) => b[1].accepted + dropped(b[1]) - (a[1].accepted + dropped(a[1])));
  const counters = (r: Row): BeaconCounters => r.site?.counters ?? st?.beacons.sites?.[r.slug] ?? EMPTY;
  const reloadAll = () => { sites.reload(); stats.reload(); };

  return (
    <div className="set-stack">
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Rules per project</h3>
            <p className="set-text">
              A project can have a daily quota, its own answer to the opt-out signals, and a list of domains that applies to all of its websites. Keys and each website source’s own domains are on the <Link to="/projects">Projects page</Link>. The counts are browser beacons since the server last started{st ? <> (<span title={formatDateTime(st.since)}>{formatAgo(st.since)}</span>)</> : null}; they start again from zero at every restart.
            </p>
          </div>
        </div>
        {rows.length === 0 && others.length === 0 ? (
          <p className="set-empty">No project yet, and no beacons since the server started.</p>
        ) : (
          <table className="list set-sites">
            <thead>
              <tr>
                <th style={{ width: '20%' }}>Project</th>
                <th>Allowed domains (all websites)</th>
                <th style={{ width: 130 }}>Today</th>
                <th className="is-right" style={{ width: 90 }}>Accepted</th>
                <th style={{ width: '24%' }}>Dropped</th>
                <th style={{ width: 170 }} />
              </tr>
            </thead>
            <tbody>
              {rows.map((r) => (
                <tr key={r.slug}>
                  <td>
                    <span className="list__title">{r.name}</span>
                    <span className="list__desc set-mono">{r.slug}{r.loose ? ' · not a project on record' : ''}</span>
                  </td>
                  <td>
                    {!r.site ? <span className="set-dim">No rules: server settings apply</span> : r.site.domains.length === 0 ? <span className="set-dim">Any page</span> : (
                      <span className="list__tags">{r.site.domains.map((d) => <span className="chip" key={d}>{d}</span>)}</span>
                    )}
                  </td>
                  <td className="set-mono set-nowrap">
                    {!r.site ? <span className="set-dim">–</span> : r.site.daily_quota === null ? <span className="set-dim" title="No daily quota">{r.site.events_today === null ? '–' : n(r.site.events_today)}</span> : (
                      <span title="Events counted against the daily quota so far today">{r.site.events_today === null ? '–' : n(r.site.events_today)} / {n(r.site.daily_quota)}</span>
                    )}
                  </td>
                  <Counters c={counters(r)} />
                  <td className="is-right">
                    <span className="set-card__actions set-card__actions--end">
                      <button type="button" className="btn btn--sm" onClick={() => setEditing(r)}>{r.site ? 'Edit rules' : 'Set rules'}</button>
                      {r.site && <button type="button" className="iconbtn" aria-label={`Remove the rules of ${r.name}`} title="Remove these rules" onClick={() => setRemoving(r.site)}><Icon name="trash" size={14} /></button>}
                    </span>
                  </td>
                </tr>
              ))}
              {others.map(([id, c]) => (
                <tr key={id} className="set-row--other">
                  <td>
                    <span className="list__title set-mono">{id === '(not read)' ? 'Refused before reading' : id === '(other sites)' ? 'Other names' : id}</span>
                    <span className="list__desc">{id === '(not read)' ? 'Too many from one address, too large, or not JSON' : id === '(other sites)' ? 'More than 500 names were seen' : 'Named by a sender without a key'}</span>
                  </td>
                  <td />
                  <td className="set-dim">–</td>
                  <Counters c={c} />
                  <td />
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {(sites.error || stats.error) && <p className="set-error set-error--pad" role="alert">{sites.error ?? stats.error}</p>}
      </section>
      <p className="set-dim set-foot">
        A dropped beacon is still answered normally, so visitors notice nothing. Data sent by a backend with a key is not in these counts. The allowed domains stop other people’s pages from reporting into your project; a request made by hand can still pretend to come from your page, which is what the limits below are for.
      </p>

      <GlobalLimits ingest={ingest} stats={st} />
      <SaveBar s={settings} />

      {editing && (
        <SiteForm
          row={editing}
          globalGpc={settings.data.settings.ingest.honor_gpc}
          globalDnt={settings.data.settings.ingest.honor_dnt}
          onClose={() => setEditing(null)}
          onSaved={() => { setEditing(null); reloadAll(); }}
        />
      )}
      {removing && (
        <Confirm title={`Remove the rules of “${removing.name}”?`} action="Remove rules" run={() => deleteSite(removing.id)} onClose={() => setRemoving(null)} onDone={() => { setRemoving(null); reloadAll(); }}>
          <p>This forgets the project’s allowed domains, quota and limits; the server-wide settings apply again. The project, its sources, their keys and everything stored stay as they are.</p>
        </Confirm>
      )}
    </div>
  );
}

function GlobalLimits({ ingest, stats }: { ingest: SettingsForm<'ingest'>; stats: IngestStats | null }) {
  const b = stats?.breaker;
  return (
    <>
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Who is recorded</h3>
            <p className="set-text">These apply to browser beacons of every project. A project can have its own answer to the two opt-out signals.</p>
          </div>
        </div>
        <div className="set-rows">
          <ToggleRow form={ingest} k="known_sites_only" title="Only projects with rules">
            Drop beacons for a project that has no rules in the list above. Data sent by a backend is not affected; its key decides.
          </ToggleRow>
          <ToggleRow form={ingest} k="honor_gpc" title="Respect Global Privacy Control">
            Do not record browsers that send the <code>Sec-GPC: 1</code> signal. Their visits are missing from every count.
          </ToggleRow>
          <ToggleRow form={ingest} k="honor_dnt" title="Respect Do Not Track">
            Do not record browsers that send <code>DNT: 1</code>. Off by default: the header was never standardised and browsers are removing it.
          </ToggleRow>
          <ToggleRow form={ingest} k="filter_bots" title="Leave out bots and crawlers">
            Drop beacons whose user agent is a crawler, link previewer, uptime probe, HTTP library or headless browser.
          </ToggleRow>
          <ToggleRow form={ingest} k="filter_datacenter" title="Leave out automated clients">
            Drop beacons that carry a header by which automated clients announce themselves, such as prefetching, cron jobs and synthetic checks.
          </ToggleRow>
          <ToggleRow form={ingest} k="filter_referrer_spam" title="Leave out referrer spam">
            Drop beacons whose referrer is on the built-in list of spam hosts.
          </ToggleRow>
        </div>
      </section>

      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Rate limits</h3>
            <p className="set-text">How fast data may arrive. Each limit is a steady rate per second plus a burst allowance for short peaks. Requests over a limit are answered <code>429</code> and not stored. 0 means no limit.</p>
          </div>
        </div>
        <div className="set-rows">
          <NumberRow form={ingest} k="beacon_ip_rate" title="Beacons from one address" unit="per second" zero="no limit">
            What one visitor address may send. One page view sends a handful; the default leaves room for a few hundred people behind one office or mobile carrier address.
          </NumberRow>
          <NumberRow form={ingest} k="beacon_ip_burst" title="Burst from one address" unit="beacons" zero="no burst" />
          <NumberRow form={ingest} k="beacon_site_rate" title="Beacons for one project" unit="per second" zero="no limit">
            What all visitors of one project may send together. A project can have its own limit (its rules above).
          </NumberRow>
          <NumberRow form={ingest} k="beacon_site_burst" title="Burst for one project" unit="beacons" zero="no burst" />
          <NumberRow form={ingest} k="api_ip_rate" title="Backend requests from one address" unit="per second" zero="no limit">
            Requests to <code>/api/ingest/*</code> from one address. No limit by default, because these endpoints are meant to be protected by API keys.
          </NumberRow>
          <NumberRow form={ingest} k="api_ip_burst" title="Burst of backend requests" unit="requests" zero="no burst" />
        </div>
      </section>

      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Traces</h3>
            <p className="set-text">Traces take more room than anything else a busy backend sends. Storing a share of them keeps the picture and saves the disk.</p>
          </div>
        </div>
        <div className="set-rows">
          <NumberRow form={ingest} k="trace_sample_pct" title="Traces to store" unit="percent" max={100} zero="none stored">
            A trace is stored whole or not at all. Request counts, response times and errors always include every request.
          </NumberRow>
        </div>
      </section>

      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Circuit breaker</h3>
            <p className="set-text">A last line of defence against a flood. When more rows arrive than the limit, from all sources together, the server refuses new data for a short while (<code>503</code>, senders retry) and then tries again.</p>
          </div>
          {b && (
            <span className={`tag set-breaker${b.state === 'open' ? ' is-open' : ''}`} title={b.last_trip_at ? `Last tripped ${formatDateTime(b.last_trip_at)}` : undefined}>
              {b.state === 'disabled' ? 'Off' : b.state === 'open' ? 'Open: refusing data' : 'Closed: accepting data'}
              {b.trips > 0 ? ` · tripped ${n(b.trips)}× since start` : ''}
            </span>
          )}
        </div>
        <div className="set-rows">
          <NumberRow form={ingest} k="max_rows_per_s" title="Most rows per second" unit="rows per second" zero="breaker off">
            Averaged over the window below. 0 turns the breaker off.
          </NumberRow>
          <NumberRow form={ingest} k="breaker_window_s" title="Averaging window" unit="seconds" />
          <NumberRow form={ingest} k="breaker_cooldown_s" title="Pause when tripped" unit="seconds" />
        </div>
      </section>
    </>
  );
}

type Follow = 'follow' | 'on' | 'off';
const toFollow = (v: boolean | null): Follow => (v === null ? 'follow' : v ? 'on' : 'off');
const fromFollow = (v: Follow): boolean | null => (v === 'follow' ? null : v === 'on');

/** What the server will make of a typed domain, so the list shows it as it will be stored. */
function cleanDomain(raw: string): string {
  let d = raw.trim().toLowerCase();
  d = d.replace(/^[a-z][a-z0-9+.-]*:\/\//, '');
  const star = d.startsWith('*.');
  if (star) d = d.slice(2);
  d = d.replace(/[/?#].*$/, '');
  if (!d.startsWith('[')) d = d.replace(/:\d+$/, '');
  d = d.replace(/^www\./, '');
  return d ? (star ? `*.${d}` : d) : '';
}

function optNum(text: string, what: string, integer: boolean): number | null {
  const t = text.trim();
  if (t === '') return null;
  const v = Number(t);
  if (!Number.isFinite(v) || v < 0 || (integer && !Number.isInteger(v))) throw new Error(`${what} must be a ${integer ? 'whole ' : ''}number, or empty.`);
  return v;
}

function SiteForm({ row, globalGpc, globalDnt, onClose, onSaved }: {
  row: Row;
  globalGpc: boolean;
  globalDnt: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const site = row.site;
  const [domains, setDomains] = useState((site?.domains ?? []).join('\n'));
  const [quota, setQuota] = useState(site?.daily_quota == null ? '' : String(site.daily_quota));
  const [gpc, setGpc] = useState<Follow>(toFollow(site?.honor_gpc ?? null));
  const [dnt, setDnt] = useState<Follow>(toFollow(site?.honor_dnt ?? null));
  const [rate, setRate] = useState(site?.beacon_rate == null ? '' : String(site.beacon_rate));
  const [burst, setBurst] = useState(site?.beacon_burst == null ? '' : String(site.beacon_burst));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const cleaned = [...new Set(domains.split(/[\s,]+/).map(cleanDomain).filter(Boolean))];

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const body: SiteInput = {
        name: row.name,
        domains: cleaned,
        daily_quota: optNum(quota, 'The daily quota', true),
        honor_gpc: fromFollow(gpc),
        honor_dnt: fromFollow(dnt),
        beacon_rate: optNum(rate, 'The rate', false),
        beacon_burst: optNum(burst, 'The burst', false),
      };
      if (site) await updateSite(site.id, body);
      else await createSite({ ...body, id: row.slug });
      onSaved();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  const ok = true;
  const word = (on: boolean) => (on ? 'respected' : 'not respected');

  return (
    <Modal
      title={`Ingest rules of ${row.name}`}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" disabled={busy || !ok} onClick={() => void save()}>{busy ? 'Saving…' : 'Save rules'}</button>
        </>
      }
    >
      <form className="set-form" onSubmit={(e) => { e.preventDefault(); if (ok && !busy) void save(); }}>
        <label className="field">
          <span className="field__label">Allowed domains for all websites of this project</span>
          <textarea className="input input--mono" rows={3} autoFocus value={domains} placeholder={'example.com\n*.example.com'} spellCheck={false} autoCapitalize="off" onChange={(e) => setDomains(e.target.value)} />
          <span className="field__hint">
            One per line. <code>example.com</code> is that host (with or without <code>www.</code>). <code>*.example.com</code> is the domain and every subdomain, such as <code>app.example.com</code>. <code>localhost</code> works for testing. Leave empty to accept beacons from any page. A website source’s own domains (Projects page) are checked in addition.
          </span>
          {cleaned.length > 0 && cleaned.join('\n') !== domains.trim() && (
            <span className="field__hint">Will be saved as: {cleaned.map((d) => <span className="chip set-chip-gap" key={d}>{d}</span>)}</span>
          )}
        </label>
        <label className="field">
          <span className="field__label">Daily quota (optional)</span>
          <input className="input set-num" style={{ width: 160 }} inputMode="numeric" value={quota} placeholder="no limit" onChange={(e) => setQuota(e.target.value)} />
          <span className="field__hint">The most events stored for this project per day, from pages and from backends together. Events over it are refused until the server’s midnight.</span>
        </label>
        <div className="set-form__two">
          <label className="field">
            <span className="field__label">Global Privacy Control</span>
            <select className="select" value={gpc} onChange={(e) => setGpc(e.target.value as Follow)}>
              <option value="follow">Same as the server ({word(globalGpc)})</option>
              <option value="on">Respect: do not record these visitors</option>
              <option value="off">Ignore the signal</option>
            </select>
          </label>
          <label className="field">
            <span className="field__label">Do Not Track</span>
            <select className="select" value={dnt} onChange={(e) => setDnt(e.target.value as Follow)}>
              <option value="follow">Same as the server ({word(globalDnt)})</option>
              <option value="on">Respect: do not record these visitors</option>
              <option value="off">Ignore the signal</option>
            </select>
          </label>
        </div>
        <details className="set-details" open={rate !== '' || burst !== ''}>
          <summary>Own rate limit for this project</summary>
          <div className="set-form__two">
            <label className="field">
              <span className="field__label">Beacons per second</span>
              <input className="input set-num" inputMode="decimal" value={rate} placeholder="same as the server" onChange={(e) => setRate(e.target.value)} />
            </label>
            <label className="field">
              <span className="field__label">Burst</span>
              <input className="input set-num" inputMode="decimal" value={burst} placeholder="same as the server" onChange={(e) => setBurst(e.target.value)} />
            </label>
          </div>
          <span className="field__hint">Leave empty to use the limit for one project under Rate limits.</span>
        </details>
        {error && <p className="set-error" role="alert">{error}</p>}
      </form>
    </Modal>
  );
}
