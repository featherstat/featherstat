# Privacy and data protection: what Featherstat does with data

For the person who runs a Featherstat server. This page states what the software
collects, derives, stores and deletes, and which switches change that. It
describes the software. It is **not legal advice**, and it makes no claim that
running Featherstat makes you compliant with any law: whether you need consent,
what you must disclose and what you may keep depends on your jurisdiction, on
what you send, and on how you use it. The last section lists what stays your
job.

Everything here can be checked: the code paths are named, and
`cargo test` plus the tools under `tools/` exercise them.

## 1. What is collected and stored

All data lives in one DuckDB file (`FEATHERSTAT_DB`), next to it a journal
directory (`<db>.journal/`, rows waiting to be applied), a salt file
(`<db>.salt`, section 3) and, if you configure them, backups. Nothing is sent
anywhere else: the server makes no calls to outside services to enrich data (no
GeoIP lookups, no bot-list downloads). The only outbound requests are the ones
you configure: uptime monitors, alert webhooks / email and the heartbeat URL.

| dataset | where rows come from | what a row holds |
| --- | --- | --- |
| `events` | the browser tracker (`POST /e`), your backend (`POST /api/ingest/events`) | site, event name, **visitor id** (a number, section 3), session id, **user id** (only if you send one), platform, page hostname and path, referrer **host**, source / channel, `utm_source` / `utm_medium` / `utm_campaign`, country, region, city, device class, browser family, OS family, language, optional latitude / longitude rounded to 0.1°, value, duration, scroll depth, and the **properties you attach** |
| `sessions` | derived from events | one row per visit: the same dimensions, entry and exit path, duration, pageviews, events, bounce, visitor id, user id |
| `requests` | your backend, OpenTelemetry spans | service, host, kind, method, **route**, status, duration, bytes |
| `logs` | your backend, OpenTelemetry, the agent's log files | service, host, level, **message**, **attributes** |
| `metrics` | your backend, OpenTelemetry, the agent | name, host, service, value, **tags** |
| `spans` | OpenTelemetry | one row per step of a traced request: service, host, name, kind, status, duration, trace and span ids, **message**, **attributes** |
| `checks` | the uptime prober | monitor name, URL, result, latency, error text |

Bold fields are free-form: they hold whatever is sent. Section 4 (scrubbing) is
about them.

Rollups (the `r_*`, `d_*`, `q_*`, `l_*` tables) are counts, sums, minima /
maxima and histograms per time bucket and dimension value. They contain no
visitor id, session id or user id, but they do contain dimension *values*: a
path, a route, or a property value that identifies a person identifies them in
a rollup too.

The server also keeps, about the people who operate it (not visitors): accounts
(email, name, password hash), dashboard sessions (with the address and user
agent that signed in) and an audit log of administrative actions. See
`docs/API.md` §12.

### From a browser beacon, specifically

| the browser sends | used for | stored? |
| --- | --- | --- |
| IP address (the TCP peer, or what a trusted proxy reports) | input to the visitor id hash; the key of the per-address rate limit (hashed, in memory) | **no**: not in the database, the journal, a backup or the server's log |
| `User-Agent` header | input to the visitor id hash; device class, browser family, OS family; bot detection | **no**: only the three derived labels (`desktop`, `Chrome`, `macOS`) |
| page URL (`u`) | hostname and path; `utm_source`, `utm_medium`, `utm_campaign` and `ref` from the query string | hostname, path and those four values. **The rest of the query string and the fragment are discarded**: `?token=…`, `?email=…`, `?code=…` never reach storage. The path itself goes through the scrubber (section 4) |
| referrer (`r`) | source / channel classification | the **host only** (`google.com`), never the full URL |
| timezone (`t`) | country, when no CDN header gives one | the country code only |
| language (`l`), viewport width (`w`) | language is stored; width is not used | language tag |
| `uid` (only if your page calls `featherstat.identify`) | the `user_id` column | yes, as sent, except that a value that is an email address (or trips another detector) is stored as `u-<hash>` (section 4) |
| properties (`p`) | free-form event properties | yes, after scrubbing, within limits (64 keys, 2 kB per string) |
| `Origin` / `Referer` headers | the site allowlist check | no |
| `Sec-GPC`, `DNT` headers | the opt-out check (section 7) | no |
| `CF-IPCountry`, `CF-Region`, `CF-IPCity`, `CF-IPLatitude`, `CF-IPLongitude` (from a trusted proxy only) | location | country, region, city; latitude / longitude rounded to one decimal (about 11 km) |

The tracker script (`/t.js`) sets **no cookie** and writes nothing to
`localStorage`, `sessionStorage` or IndexedDB, and reads nothing from them
(`tracker/README.md`). There is no identifier that persists on the device.

## 2. What is derived and then discarded

- The **IP address** and the raw **user agent** exist in memory for the duration
  of one request. They are not written to the journal (it holds finished rows,
  section 6) and not logged.
- The **query string** and **fragment** of the page URL, and everything but the
  host of the referrer.
- The **daily salt** (next section), when the day ends.
- Whatever the **scrubber** replaces (section 4): the original text is gone
  before the row is journaled.

## 3. The visitor id and its salt

A visitor id is

    SipHash-2-4( key = today's salt,  day number ‖ site ‖ IP address ‖ user agent )

a 64-bit number (`src/enrich.rs`, `visitor_id`). For events sent by your backend
it is the same function over the `visitor` string you pass (or `ip` + `ua`, or
`user_id`).

- The **salt** is 16 random bytes, created the first time it is needed on a
  given day in the server's home timezone (`FEATHERSTAT_TZ_OFFSET_MIN`).
- It lives in **one place on disk: `<db>.salt`**, a file next to the database,
  readable by the owner only (mode 0600): and in the server's memory. It is
  **not in the database**, so it is not in any backup of the database, and it is
  not in the journal. (`src/ingest.rs`, `App::salt`.)
- **Rotation**: within a minute after midnight (home timezone), or at the first
  beacon of the new day if that comes sooner, the file is overwritten in place
  with a new salt. The server keeps no copy of the old one.
- Consequences: the same browser gets a different id every day and on every
  site; ids of different days cannot be linked to each other by the software;
  and once the salt is gone, an id cannot be recomputed from an address and a
  user agent, by you or by anyone who obtains the database.
- **While the salt exists** (the current day), someone who has both the salt
  file and the database can test whether a given address + user agent produced
  a given id. Protect the file like the database.

Limits you should know:

- The id is 64 bits and is a pseudonym for "this browser, today, on this site".
  All events of one visitor on one day can be read together (pages, times,
  coarse location, device labels). That is how unique-visitor counts and
  sessions work.
- "Overwritten in place" is what the server asks the filesystem to do.
  Copy-on-write filesystems, snapshots, SSD wear-levelling and your own file
  backups can keep old blocks. **Exclude `<db>.salt` from file-level backups**;
  nothing is lost by not restoring it (a missing salt file means a new salt:
  today's visitors get new ids once).
- **Databases written by earlier versions** kept the day's salt inside the
  database (`meta_kv`, key `salt:<day>`). This version moves it out on first
  start and deletes the row, but a backup *taken by an earlier version* still
  contains the salt of the day it was taken, and with it the ids of that day can
  be tested against guessed addresses. Delete such backups when you no longer
  need them. (DuckDB does not zero freed blocks: `featherstat compact`, section
  8, rewrites the file without them.)
- On the day you upgrade from a version that used the previous hash function,
  visitors seen before and after the restart get two ids (unique visitors for
  that one day are counted somewhat high).

A `user_id` is different: it is whatever your site sends, it does not rotate,
and it links a person's events across days. Send an opaque account id, not an
email address or a name.

## 4. Scrubbing at ingest

Every row from every source (beacons, `/api/ingest/*`, OpenTelemetry, the
agent) passes through the scrubber inside `App::ingest`, **before**
it is journaled, stored, shown in the live tail or rolled up
(`src/scrub.rs`, `src/ingest.rs` `accept`). What it replaces never reaches a
file. It looks at: log messages and attributes, event names, paths, UTM values
and properties, the `user_id`, request routes, metric tags, uptime URLs and
error texts.

| detector | default | finds | becomes |
| --- | --- | --- | --- |
| `email` | **on** | `name@domain.tld` | `[email]` |
| `jwt` | **on** | `eyJ….….…` (three base64url segments) | `[jwt]` |
| `token` | **on** | `Bearer …` / `Basic …` credentials (16+ characters); API keys with a well-known prefix (`sk_live_`, `sk-`, `ghp_`, `github_pat_`, `glpat-`, `xoxb-`, `AKIA…`, `AIza…`, `npm_`, `SG.` …); PEM private keys | `[token]` |
| `secret` | **on** | values of secret-looking names in `name=value`, `name: value`, `"name":"value"` (`password`, `passwd`, `pwd`, `secret`, `…token`, `api_key`, `apikey`, `…secret_key`, `private_key`, `access_key`, `authorization`, `signature`, `cookie`); and of secret-looking **URL query parameters**: those names plus `key`, `code`, `sig`, `auth`, `session`, `sid`, `otp`, `pass`, `pin`, `ticket`, `jwt`, `state`, `hash`, `nonce`, `X-Amz-Signature`, `X-Amz-Credential`, `X-Amz-Security-Token`, `X-Goog-Signature` … | `[redacted]` |
| `card` | **on** | 13–19 digits (plain, or grouped by spaces or dashes) that start like a card of that length (Visa, Mastercard, Amex, Discover, JCB, UnionPay, Diners) **and** pass the Luhn check | `[card]` |
| `ip` | **off** | IPv4 and IPv6 addresses | `[ip]` |
| denied keys | **on** | properties / attributes / tags whose **key** is `password`, `passwd`, `pwd`, `secret`, `token`, `access_token`, `refresh_token`, `id_token`, `api_key`, `apikey`, `authorization`, `cookie`, `set_cookie`, `client_secret`, `private_key`, `credit_card`, `card_number`, `cvv`, `cvc`, `ssn` (case-insensitive, `-` = `_`, at any depth) | the key is dropped |
| `hash_user_id` | **on** | a `user_id` that is an email address or trips another detector | `u-<16 hex digits>` |
| your rules | none | regular expressions you define | `[<rule name>]`, or your replacement |

Why these defaults:

- **Email, JWT, tokens, secrets, cards: on.** They are credentials or direct
  identifiers, they have no analytical value in a log line or a property, and
  the patterns are specific enough that false positives are rare. Card numbers
  are a special case: storing them brings a system into PCI DSS scope.
- **IP addresses: off.** In logs and routes most addresses are infrastructure
  (upstreams, peers, pods), they are what you search for during an incident,
  and the pattern also matches four-part version strings. Turn it on
  (`FEATHERSTAT_SCRUB=+ip`) if your logs carry client addresses and you do not
  want them kept. Visitor addresses from the tracker are never stored either
  way.
- **`hash_user_id`: on.** Sites do send email addresses as user ids. Replacing
  one with `[email]` would merge every user into one; the hash keeps them apart
  without storing the address. The hash is `xxh3` of the lower-cased address,
  with no secret key: it is a pseudonym, and anyone who has a list of candidate
  addresses can test them against it. Export and erase (section 5) accept the
  address and look up its hash.

What it does not do: do not rely on it for these:

- It does not know **names, phone numbers, postal addresses, national id
  numbers**, or free text that describes a person. Add rules for the formats
  you have, or better, do not send them.
- It cannot tell a card number from another 16-digit number that happens to
  start like one and pass Luhn (about one in ten such numbers does). It does
  leave alone: timestamps, UUIDs, hex hashes, floats, version strings, digit
  runs glued to letters (`src/scrub.rs` tests).
- `token: expired` and other plain words after `:` are kept as prose; a value
  after `=` is always replaced. `password=x` is not a real secret and is left.
- Markers are fixed strings: after scrubbing you can count how many lines had
  an email, not which.
- Scrubbing applies to data **arriving from now on**. Rows already stored are
  not rewritten when you change the settings.
- Turning scrubbing off (`FEATHERSTAT_SCRUB=off`, or `scrub.enabled=false`)
  stores everything as sent.

Settings: `FEATHERSTAT_SCRUB` for the built-ins (`off`; a list such as
`email,jwt,token,secret,card`; or adjustments such as `+ip` or `-card`), and
`PUT /api/admin/settings` (`scrub.*`: each detector, `deny_keys`, `url_params`,
`rules`) for everything, at runtime (`docs/API.md` §13).
`POST /api/admin/scrub/test` shows what a given text or object would be stored
as. `GET /api/admin/ingest-stats` → `scrubbed` counts how often each detector
has fired since the server started.

Cost, measured on this code (`cargo test --release scrub_speed -- --ignored
--nocapture`, a laptop under load): about 120–190 ns for a 110-byte log line
with nothing to find (1.1–1.7 ns per byte), about 200 ns for a line with two or
three findings, about 80–110 ns for a small attribute object.

## 5. Data subject requests: export and erase

Both are admin endpoints (`docs/API.md` §13) and both take a `user_id`: the
value your site sent as `uid` / `user_id`. If you send email addresses as user
ids, pass the address: its stored hash is looked up as well. A `visitor_id` can
be given instead of or in addition (useful only for the current day: visitor
ids are not linked across days).

What "about this user" means to the software:

- every **event** that carries the user id, **and every other event of the same
  visits** (sessions): including the pages viewed before the person signed in
  during that visit;
- every **session** of theirs;
- every **log line** whose attributes carry the id under one of the keys in
  `privacy.user_attr_keys` (default `user_id`, `user.id`, `enduser.id`; a dotted
  key also matches the nested form OpenTelemetry attributes are stored in).

It does **not** find: visits on days when the person never signed in (the
software cannot know they were the same person: that is the point of the
rotating id); log lines that mention them only in the message text or under
another attribute key; `requests`, `metrics` and `checks` rows (they have no
user field); anything inside rollups.

**`POST /api/admin/privacy/export`** returns those rows as JSON, or NDJSON with
`"format":"ndjson"`, together with a list of what is not included.

**`POST /api/admin/privacy/erase`** (`"dry_run": true` only counts) does, on the
writer thread between two flushes (`src/privacy.rs`):

1. forgets the person's open visits and writes out everything accepted so far;
2. deletes the rows above from `events`, `sessions` and `logs`, and **rebuilds
   the rollups of every day that lost rows** from the rows that remain: closed
   days in the same transaction as the delete, the current day right after;
3. closes the current journal segment, applies and checkpoints it, and deletes
   it, so **no copy of the erased rows remains in the journal**;
4. writes a line to the erasure log: when, who asked (the signed-in account or
   API key), a **hash** of the id, and the row counts.
   `GET /api/admin/privacy/erasures` lists it.

Afterwards the rollups agree with the raw rows again: `tools/verify.py` reports
0 disagreements (checked in the tests and live; a unit test compares rollups
and raw rows for a closed day and the current day after an erasure). While step
2 runs (seconds; proportional to the number of affected days and to today's
event count), `/api/health` says `"rebuilding": true` and answers for the
affected days can be momentarily incomplete. If the server is killed in the
middle, the next start rebuilds all rollups from the raw rows.

**What remains after an erasure**: the response says so too:

- **Aggregates.** For days whose raw rows had already expired (retention), the
  rollups cannot be recomputed and are left as they are: counts and sums per
  time bucket and dimension value, with no user, visitor or session id.
- **Backups.** A backup taken before the erasure still contains the rows.
  Backups are deleted by count: with `FEATHERSTAT_BACKUP_EVERY=6h` and
  `FEATHERSTAT_BACKUP_KEEP=7` (the default keep), a backup lives 42 hours;
  with backups only on request, old ones go only when new ones are taken. The
  erase response states the numbers for your configuration. To be rid of them
  sooner, delete the files and take a new backup. **If you restore a backup
  from before an erasure, the erased rows are back: repeat the erasure** (the
  erasure log in the restored database will not have it: keep your own record
  of requests).
- **The database file.** Deleted rows stop being readable through the server at
  once; DuckDB reuses their blocks for new data but does not overwrite them
  immediately. `featherstat compact` (section 8) rewrites the file.
- **New data.** If your site keeps sending events with the same user id, they
  are stored as usual. Stop it at the source.
- **Other systems**: your web server's access logs, your reverse proxy, your own
  database. Featherstat knows nothing about them.

## 6. The journal and backups

- The **journal** (`<db>.journal/*.fsj`) holds the rows that were acknowledged
  but are not yet in the database: the same finished, scrubbed rows the tables
  hold: no IP address, no user agent, no salt. A segment is deleted once its
  rows are in the database and checkpointed (normally within five minutes).
  It also holds the idempotency keys of recent requests as 64-bit hashes.
- A **backup** is a copy of the database file: everything in section 1,
  including accounts and the audit log, as of that moment, with no salt in it.
  It is not encrypted. Put the backup directory on storage you control and
  protect it like the database.

## 7. Opt-outs

- **`Sec-GPC: 1` (Global Privacy Control): honoured by default.** A beacon from
  a browser that sends it is not recorded (answered `202
  {"accepted":0,"dropped":"opt_out"}` and counted). Reasoning: it is an
  explicit, machine-readable request from the visitor that some jurisdictions
  give legal weight to, and the cost of honouring it is a small undercount.
  Since Featherstat stores no cookie and no persistent identifier, you may
  conclude that the signal does not apply to what it does: that is your call:
  `FEATHERSTAT_HONOR_GPC=false`, `ingest.honor_gpc`, or `honor_gpc` on a single
  site.
- **`DNT: 1` (Do Not Track): not honoured by default.** The header was never
  standardised, browsers have removed or are removing it, and some sent it
  without the user choosing to. Turn it on with `FEATHERSTAT_HONOR_DNT=true`,
  `ingest.honor_dnt`, or per site.
- **`window.featherstatDisabled = true`** in the page makes the tracker send
  nothing at all (it is read on every send, so your consent banner or a
  "do not track me" link can set and clear it at any time). This is the hook
  for a consent mechanism if you need one. `navigator.webdriver` browsers send
  nothing either.
- The opt-out signals are checked on the server, so they also apply to copies
  of the tracker you did not update.

## 8. Retention and disk space

- By default **raw rows are kept for ever**, except traces (`spans`), which go
  after 7 days. Set `FEATHERSTAT_RAW_RETENTION_DAYS`
  (all datasets) and / or `FEATHERSTAT_RETENTION` (per dataset, e.g.
  `logs=14,requests=30,metrics=30,events=400`), or `PUT /api/admin/settings`
  (`retention.*`) at runtime. `sessions` follow `events` unless set.
- Rows expire by whole days when a day closes (home timezone);
  `POST /api/admin/retention/run` does it now. `GET /api/admin/retention` shows
  what is kept and what is there.
- **Rollups are not expired.** Dashboards keep their history; the per-row detail
  (and everything free-form: messages, properties, user ids) is what goes.
- **Disk space.** Deleting rows frees blocks *inside* the database file; DuckDB
  reuses them for new data but the file does not get smaller unless the freed
  blocks are at its end. Measured on a test database (6 days, 4.3 million raw
  rows, 270 MB): expiring 2.3 million rows left the file at 270 MB with 32 MB
  on the free list. To shrink the file (and to make sure deleted bytes are
  really gone from it) stop the server and run

      featherstat --db data/featherstat.duckdb compact

  which copies the live data into a new file (the same test database: 270 MB →
  193 MB) and keeps the old one as `*.before-compact-<time>` for you to delete.
- The audit log has its own retention (`FEATHERSTAT_AUDIT_DAYS`); alert history
  is kept 90 days; the erasure log is kept.

## 9. Protecting what comes in

Not privacy as such, but it decides whose data ends up in your numbers
(`docs/API.md` §9 and §13): per-site allowlists of page domains, "known sites
only", rate limits per address and per site, a daily quota per site, bot and
referrer-spam filters, and a circuit breaker. A browser beacon can be forged by
anyone with `curl`; the allowlist stops other people's *pages* from reporting
into your site, the limits bound what a script can add.

## 10. What you are still responsible for

A plain checklist. None of it is done by the software.

- [ ] **Tell your visitors.** Describe in your privacy policy what you collect
      with Featherstat (section 1 is the list), why, and for how long.
- [ ] **Decide your lawful basis** (and whether you need consent) for your
      jurisdiction and your use. "No cookies" does not settle this everywhere:
      some rules are about reading from or storing on the device, others about
      processing personal data at all, and an IP address is processed (briefly)
      to compute the visitor id. If you need consent, load the tracker after it
      is given or use `featherstatDisabled`. This document is not legal advice.
- [ ] **Decide about `user_id`.** Identified events are personal data about
      known people. Send an opaque id; know why you need it.
- [ ] **Watch what you put in event properties, paths, log messages and
      attributes.** The scrubber catches the formats in section 4, not names,
      phone numbers, addresses, health or financial details, or free text.
      Paths like `/users/jane.doe/` are stored as they are.
- [ ] **Set retention** (section 8). The default keeps everything.
- [ ] **Answer requests** from people about their data: export and erase
      (section 5) are the tools; keeping a record of requests, verifying who is
      asking, and covering your other systems are yours.
- [ ] **Secure the server**: create the first admin (nothing is shown or accepted
      until you do), give every sender its own ingest key, run it behind TLS,
      restrict who can reach it, keep the OS patched. Protect the database
      file, the salt file, the journal directory and the backups: none of them
      is encrypted by Featherstat.
- [ ] **Set `FEATHERSTAT_TRUSTED_PROXIES`** correctly if you run behind a
      proxy, or every visitor will look like one address (and share one rate
      limit).
- [ ] **Handle backups**: where they are stored, who can read them, when they
      are deleted, and repeating erasures after a restore.
- [ ] **Agreements and transfers**: if someone else hosts the machine, your
      contract with them, and where the machine is, are yours to sort out.
- [ ] **Register the sites you track** and give them an allowlist
      (`/api/admin/sites`), so strangers cannot add to your numbers.
- [ ] **Review after upgrades**: read the release notes for changes to what is
      collected or to these defaults.
