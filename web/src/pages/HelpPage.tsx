// Help: the tutorial and reference a new user needs, inside the product.
// Snippets use this server's own address, so they can be pasted as they are.
import { useEffect, useState, type ReactNode } from 'react';
import { Link } from 'react-router-dom';
import { getHealth } from '../api/client';
import { Icon } from '../components/Icon';
import { usePoll } from '../lib/hooks';
import { SERVER_ORIGIN, trackerSnippet } from '../lib/snippet';
import './HelpPage.css';

const ORIGIN = SERVER_ORIGIN;

function Code({ children, label }: { children: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    navigator.clipboard?.writeText(children).then(
      () => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      },
      () => undefined,
    );
  };
  return (
    <div className="help__code">
      {label && <span className="help__code-label">{label}</span>}
      <button type="button" className="help__copy" onClick={copy} aria-label="Copy to clipboard">
        <Icon name={copied ? 'check' : 'copy'} size={14} />
        {copied ? 'Copied' : 'Copy'}
      </button>
      <pre tabIndex={0}>{children}</pre>
    </div>
  );
}

function Rows({ head, rows }: { head: [string, string]; rows: [ReactNode, ReactNode][] }) {
  return (
    <div className="help__tablewrap">
      <table className="help__table">
        <thead>
          <tr><th>{head[0]}</th><th>{head[1]}</th></tr>
        </thead>
        <tbody>
          {rows.map((r, i) => (
            <tr key={i}><td>{r[0]}</td><td>{r[1]}</td></tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Live proof that data is arriving: row counts straight from the server. */
function Arriving() {
  const { data } = usePoll((signal) => getHealth(signal), 5000);
  const rows = data?.rows ?? {};
  const names: [string, string][] = [
    ['events', 'Events'],
    ['sessions', 'Sessions'],
    ['requests', 'Requests'],
    ['logs', 'Log lines'],
    ['metrics', 'Metric samples'],
    ['checks', 'Uptime checks'],
  ];
  return (
    <div className="help__arriving" aria-live="polite">
      {names.map(([k, label]) => {
        const n = rows[k] ?? 0;
        return (
          <div className={`help__count${n > 0 ? ' is-on' : ''}`} key={k}>
            <span className="help__count-n">{data ? n.toLocaleString('en-US') : '–'}</span>
            <span className="help__count-l">{label}</span>
          </div>
        );
      })}
    </div>
  );
}

interface Section {
  id: string;
  title: string;
  body: ReactNode;
}

const TRACKER = trackerSnippet('my-project', 'fs_ingest_YOUR_SOURCE_KEY');

const TRACK_JS = `// anything a visitor does
featherstat.track('signup', { plan: 'pro' });

// with a number you want to sum or average later
featherstat.track('purchase', { sku: 'A-12' }, 49.0);

// once you know who is signed in (pass an account id, not an email address)
featherstat.identify('u_9f2c41');`;

const TRACK_HTML = `<button data-fs-event="cta_click" data-fs-prop-place="hero">Start free</button>`;

const EARLY = `<script>window.featherstat=window.featherstat||function(){(featherstat.q=featherstat.q||[]).push(arguments)}</script>`;

const CURL_EVENTS = `curl -X POST ${ORIGIN}/api/ingest/events \\
  -H 'authorization: Bearer YOUR_KEY' \\
  -H 'content-type: application/json' \\
  -d '{"events":[{"name":"invoice_paid","user_id":"u_9f2c41","value":49,"props":{"plan":"pro"}}]}'`;

const CURL_REQUESTS = `curl -X POST ${ORIGIN}/api/ingest/requests \\
  -H 'authorization: Bearer YOUR_KEY' \\
  -H 'content-type: application/json' \\
  -d '{"requests":[{"service":"api","method":"GET","route":"/orders/:id","status":200,"duration_ms":12.4}]}'`;

const CURL_LOGS = `curl -X POST ${ORIGIN}/api/ingest/logs \\
  -H 'authorization: Bearer YOUR_KEY' \\
  -H 'content-type: application/json' \\
  -d '{"logs":[{"service":"api","level":"error","message":"payment provider timed out","attrs":{"order":"o_81"}}]}'`;

const CURL_METRICS = `curl -X POST ${ORIGIN}/api/ingest/metrics \\
  -H 'authorization: Bearer YOUR_KEY' \\
  -H 'content-type: application/json' \\
  -d '{"metrics":[{"name":"queue.depth","service":"worker","value":42}]}'`;

const AGENT = `featherstat agent --url ${ORIGIN} --log api=/var/log/api.log`;

const FILTERS = `name:pageview country:IN          space means AND
country:(IN OR AE)                 alternatives
-device:bot                        NOT
path:/pricing/*   path:*checkout*  wildcards
status:>=500   duration_ms:>250    number comparisons
city:"New York"                    quoted values
props.plan:pro                     your own event properties
name:signup OR name:login          OR, with ( ) for grouping
timeout                            bare word: text search
user_id:*      -user_id:*          is set / is not set
project:acme origin:web         one project, one source of it`;

const SQL = `select country, count(*) as views
from events
where name = 'pageview' and ts >= $from and ts < $to
  and ($project is null or site = $project)
group by 1 order by 2 desc`;

const BACKUP_NOW = `curl -X POST -H 'Authorization: Bearer YOUR_ADMIN_KEY' ${ORIGIN}/api/admin/backup`;

const RESTORE = `featherstat --db /var/lib/featherstat/featherstat.duckdb restore --from backups/NAME.duckdb --force`;

const OTEL_ENV = `OTEL_EXPORTER_OTLP_ENDPOINT=${ORIGIN}
OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf
OTEL_EXPORTER_OTLP_HEADERS="Authorization=Bearer YOUR_KEY"`;

const SERVE = `FEATHERSTAT_BIND=0.0.0.0 \\
FEATHERSTAT_DB=/var/lib/featherstat/featherstat.duckdb \\
featherstat serve`;

const USER_CLI = `featherstat --db /var/lib/featherstat/featherstat.duckdb user list
featherstat --db /var/lib/featherstat/featherstat.duckdb user passwd --email you@example.com
featherstat --db /var/lib/featherstat/featherstat.duckdb user add --email you@example.com --role admin`;

const MOVE_CLI = `# old server (stopped)
featherstat --db data/featherstat.duckdb project export acme --out /tmp/acme-export

# new server (stopped)
featherstat --db data/featherstat.duckdb project import /tmp/acme-export [--as acme-app]`;

const KEY_CURL = `curl ${ORIGIN}/api/dashboards -H 'Authorization: Bearer YOUR_KEY'`;

const SECTIONS: Section[] = [
  {
    id: 'start',
    title: 'Start in five minutes',
    body: (
      <>
        <p>Three steps take you from an empty server to a working dashboard.</p>
        <ol className="help__steps">
          <li>
            <h3>Add a website source and paste its script</h3>
            <p>Setup made your first project and its first source. An admin adds more on the <Link to="/projects">Projects</Link> page: choose the project, add a source of the type Website, and copy the snippet that is shown with the source’s key in it. Paste it into the <code>&lt;head&gt;</code> of every page. It is 2.5 KB, sets no cookies and stores nothing in the browser.</p>
            <Code>{TRACKER}</Code>
            <p><code>data-key</code> is the source’s key. It decides which project and source the events belong to; without it nothing is accepted. <code>data-site</code> names the project (its slug). The full key is shown only when it is made: if it is lost, rotate the key on the Projects page.</p>
          </li>
          <li>
            <h3>Open your website, then check that data is arriving</h3>
            <p>Load a page of your website in a normal browser window. Within a second the counts below go up and you appear on the <Link to="/live">Live</Link> page.</p>
            <Arriving />
            <p className="help__note">Nothing moving? See <a href="#trouble">Troubleshooting</a>.</p>
          </li>
          <li>
            <h3>Look at a dashboard</h3>
            <p><Link to="/dashboards">Dashboards</Link> has ready-made ones for web traffic, events and engagement, and services. Open one, pick a time range at the top right, and drag across any chart to zoom in.</p>
          </li>
        </ol>
        <p>Pageviews, time on page, scroll depth, outbound links, file downloads, JavaScript errors and web vitals are recorded without any more code. Single-page apps are handled: a route change counts as a pageview.</p>
      </>
    ),
  },
  {
    id: 'events',
    title: 'Track your own events',
    body: (
      <>
        <p>An event is a name plus optional properties. Send one whenever something happens that you will want to count: a sign-up, a search, a purchase.</p>
        <Code label="JavaScript">{TRACK_JS}</Code>
        <p>For clicks you do not need JavaScript at all:</p>
        <Code label="HTML">{TRACK_HTML}</Code>
        <p>Properties become filters and group-bys straight away. The example above can be charted as <code>name:signup</code> grouped by <code>props.plan</code>.</p>
        <p>If your code may call <code>featherstat</code> before the script has loaded, put this line above the script tag. Calls are queued and replayed.</p>
        <Code>{EARLY}</Code>
        <Rows
          head={['Script attribute', 'What it does']}
          rows={[
            [<code>data-key</code>, 'The key of the source. It decides the project and the source of every event.'],
            [<code>data-site</code>, 'The project’s slug. With a key, the key decides and this is only a label in your page.'],
            [<code>data-api</code>, 'Address of this server, if the script is served from somewhere else.'],
            [<code>data-auto="false"</code>, <>No automatic pageviews. Call <code>featherstat.page()</code> yourself.</>],
            [<code>data-hash="true"</code>, <>Treat the part after <code>#</code> as part of the page.</>],
            [<code>data-exclude="/admin/*"</code>, 'Comma-separated paths that are never tracked.'],
          ]}
        />
        <p>To keep your own visits out, run <code>window.featherstatDisabled = true</code> before the script loads.</p>
      </>
    ),
  },
  {
    id: 'backend',
    title: 'Send data from your backend',
    body: (
      <>
        <p>Anything that can make an HTTP request can send data. Four endpoints take four kinds of rows. Each accepts a JSON object, a bare array or one JSON object per line, and answers <code>202</code> with how many rows it accepted.</p>
        <Code label="Events: what users did">{CURL_EVENTS}</Code>
        <Code label="Requests: what your services handled">{CURL_REQUESTS}</Code>
        <Code label="Logs">{CURL_LOGS}</Code>
        <Code label="Metrics: any number over time">{CURL_METRICS}</Code>
        <ul>
          <li><b>Time.</b> Add <code>"ts"</code> in seconds or milliseconds to record when it happened. Without it, the row is stamped on arrival.</li>
          <li><b>Who.</b> For events, give <code>user_id</code>, or <code>visitor</code> (any stable string), or the caller's <code>ip</code> and <code>ua</code>. Featherstat hashes them.</li>
          <li><b>Batches.</b> Send many rows per request. A request body may be up to 32 MB.</li>
          <li><b>Key.</b> Every request needs a key. Add a source of the type Backend service, Mobile app or Database on the <Link to="/projects">Projects</Link> page: its key files everything sent with it under that project and that source, whatever the sender names. Send it as <code>Authorization: Bearer …</code>.</li>
          <li><b>Retries.</b> A <code>202</code> means the rows are safely on disk. If you get anything else, or no answer, send the request again.</li>
        </ul>
        <h3>OpenTelemetry</h3>
        <p>If your services already use an OpenTelemetry SDK or Collector, point it here instead of writing code. Logs and metrics are stored as they are; each incoming request and outgoing call becomes a row under Requests, and the whole trace opens on the <Link to="/traces">Traces</Link> page.</p>
        <Code>{OTEL_ENV}</Code>
        <p>Only OTLP over HTTP is accepted; a Collector can convert from gRPC. Traces are kept for 7 days unless you change it under Settings, Retention.</p>
      </>
    ),
  },
  {
    id: 'servers',
    title: 'Watch servers and uptime',
    body: (
      <>
        <h3>Host metrics and log files</h3>
        <p>Run the agent on each machine. It reports CPU, memory, disk and network every 10 seconds, and follows any log files you name.</p>
        <Code>{AGENT}</Code>
        <p>Metrics appear under names such as <code>system.cpu.user</code>, grouped by <code>host</code>. Log lines appear on the <Link to="/logs">Logs</Link> page with search and a live tail.</p>
        <h3>Uptime monitors</h3>
        <p>On the <Link to="/uptime">Uptime</Link> page, add the address of anything that should answer over HTTP. Featherstat requests it on a schedule (every 30 seconds unless you change it) and records whether it answered, the status and how long it took.</p>
        <p>To be told when one goes down, edit the monitor and switch on <b>Notify when this monitor is down</b>. Pick where the message should go and how many checks must fail in a row first. See <a href="#alerts">Alerts</a> below.</p>
      </>
    ),
  },
  {
    id: 'alerts',
    title: 'Get alerts',
    body: (
      <>
        <p>An alert watches one number and sends a message when it crosses a line you set, and again when it is back to normal. Alerts live on the <Link to="/alerts">Alerts</Link> page.</p>
        <h3>1. Say where messages should go</h3>
        <p>Open <Link to="/alerts?tab=channels">Alerts → Channels</Link> and add a channel:</p>
        <ul>
          <li><b>Slack.</b> Paste an incoming webhook URL for the Slack channel you want.</li>
          <li><b>Webhook.</b> Any URL that accepts a JSON <code>POST</code>, for your own service, a chat tool or an on-call system. You can add one request header, such as a token.</li>
          <li><b>Email.</b> One or more addresses. The server needs a mail server first: start it with <code>FEATHERSTAT_SMTP_URL</code> and <code>FEATHERSTAT_SMTP_FROM</code>.</li>
        </ul>
        <p>Press <b>Send test</b> to check that a message arrives. If it does not, the reason is shown next to the channel.</p>
        <h3>2. Create an alert</h3>
        <p>Press <b>New alert</b>, or start from a template such as “Error rate above 5%” or “Disk above 90%”. An alert has three parts:</p>
        <ul>
          <li><b>What to watch.</b> The same builder as a dashboard widget. Add a group-by (service, host, monitor) and each one is watched on its own.</li>
          <li><b>When to alert.</b> A comparison and a threshold, the stretch of time the value is worked out over, and how long the problem must last before anyone is told. A short wait here stops brief spikes from waking people up.</li>
          <li><b>Who to tell.</b> One or more channels. With none, the alert is only shown on the Alerts page.</li>
        </ul>
        <p>The chart at the top of the form shows the value over the past hours or days with your threshold drawn in, and shades the times the alert would have fired. Move the threshold until it catches the real problems and nothing else.</p>
        <h3>3. When it fires</h3>
        <ul>
          <li><b>Pending</b> means the line is crossed but not yet for long enough. <b>Firing</b> means a message has gone out. When the value recovers, a second message says it is <b>resolved</b>.</li>
          <li>The Alerts item in the menu shows how many alerts are firing. Open an alert to see its history: every change, every message sent, and any that could not be delivered.</li>
          <li><b>Mute</b> an alert to stop its messages for an hour, a day, or until you unmute it. It keeps being checked.</li>
        </ul>
        <h3>If Featherstat itself goes down</h3>
        <p className="help__note">A server that is down cannot send alerts about anything, including itself. Start Featherstat with <code>FEATHERSTAT_HEARTBEAT_URL</code> set to a check-in address at a service that runs somewhere else. Featherstat calls that address every minute while it is healthy, and the other service tells you when the calls stop.</p>
      </>
    ),
  },
  {
    id: 'insights',
    title: 'Ask why',
    body: (
      <>
        <p>The <Link to="/insights">Insights</Link> page answers three kinds of question from the data you already send. Nothing leaves your server, and the answers are plain arithmetic on your own rows.</p>
        <ul>
          <li><b>What is unusual.</b> Once an hour every key number (visitors, each of your events, errors and response time of each service, uptime, disks) is compared with the same hour of the week in earlier weeks. Anything far outside its usual range is listed with where the change is, for example <i>"sign-ups are 63% below a normal Tuesday 2 pm: 9 vs 21–27 expected"</i>. It needs three days of data before it says anything.</li>
          <li><b>Explain a change.</b> <Link to="/insights?tab=explain">Why did visitors change this week?</Link> Pick a number and it shows which country, source, device, page or service accounts for the change. On a dashboard, the same is under a widget's menu.</li>
          <li><b>Impact.</b> <Link to="/insights?tab=impact">Do visitors who hit a JavaScript error bounce more?</Link> Do slow pages end visits sooner? Two groups are compared, with a range that says how sure the numbers are. It shows that two things go together, not that one leads to the other, and it tells you when there is too little data to say.</li>
        </ul>
        <p className="help__note">A finding can be turned into an <a href="#alerts">alert</a>: "Create alert" opens the alert form filled in, and nothing is saved until you save it.</p>
      </>
    ),
  },
  {
    id: 'dashboards',
    title: 'Build dashboards',
    body: (
      <>
        <p>A dashboard is a grid of widgets. Each widget asks one question of your data and draws the answer.</p>
        <ol>
          <li>On <Link to="/dashboards">Dashboards</Link>, choose <b>New dashboard</b>.</li>
          <li>Choose <b>Add widget</b> and pick a type.</li>
          <li>In the editor, build the question as a sentence: what to show, an optional filter, what to split it by and the chart type. Each highlighted word opens a list you can search. The preview updates as you go, and <b>Advanced</b> shows the same question in full detail.</li>
          <li>Choose <b>Edit layout</b> to drag and resize widgets, then save.</li>
        </ol>
        <Rows
          head={['Widget', 'Use it for']}
          rows={[
            ['Time series', 'How something changes over time, as lines, areas or bars.'],
            ['Value', 'One number, with its change from the previous period.'],
            ['Top list', 'A ranking: top pages, top countries, slowest routes.'],
            ['Table', 'Several measures side by side for each group.'],
            ['Donut', 'Shares of a whole with a handful of parts.'],
            ['World map', 'Anything split by country.'],
            ['Funnel', 'How many people get through a series of steps.'],
            ['Live stream', 'Rows as they arrive, such as error logs.'],
            ['Uptime', 'Status bars for your monitors.'],
            ['Note', 'Text and links.'],
          ]}
        />
        <h3>Asking a question</h3>
        <p><Link to="/explore">Explore</Link> asks one question at a time with the same sentence, suggests what to split by, and lets you click a bar to narrow down. <Link to="/examples">Examples</Link> has ready-made questions answered with your own data: open one to change it, or add it to a dashboard. Press <kbd>⌘K</kbd> or <kbd>Ctrl K</kbd> anywhere to jump to a page or dashboard, or to type a question such as <i>pageviews by country last 30 days</i>.</p>
        <h3>What you can measure</h3>
        <p>Count, unique visitors, sum, average, minimum, maximum, rate per second and the 50th, 75th, 90th, 95th and 99th percentiles. A widget can hold several measures and combine them with a formula such as <code>b / a * 100</code>.</p>
        <h3>Time</h3>
        <ul>
          <li>The picker at the top right sets the range for every widget on the page.</li>
          <li>Drag across a chart to zoom in; the magnifier button zooms back out.</li>
          <li>The refresh control next to it re-asks every widget on a timer, down to once a second.</li>
          <li>The time range is part of the address, so a copied link shows the same view.</li>
        </ul>
        <h3>Variables</h3>
        <p>A variable puts a drop-down at the top of a dashboard. Choose <b>Add variable</b>, pick a field such as <code>country</code>, then write <code>country:$country</code> in a widget's filter. Every widget that uses it follows the drop-down.</p>
        <h3>The number on each widget</h3>
        <p>Every widget shows how long the server took to answer, in milliseconds. The <Link to="/performance">Performance</Link> page shows the same across all questions.</p>
      </>
    ),
  },
  {
    id: 'filters',
    title: 'Write filters',
    body: (
      <>
        <p>Every filter box takes the same small language. It suggests fields and values as you type.</p>
        <Code>{FILTERS}</Code>
        <p>The <Link to="/explore">Explore</Link> page is the quickest place to try one: it is the widget editor without a dashboard around it.</p>
      </>
    ),
  },
  {
    id: 'product',
    title: 'Understand behaviour',
    body: (
      <>
        <Rows
          head={['Page', 'Question it answers']}
          rows={[
            [<Link to="/funnels">Funnels</Link>, 'Of the people who did step one, how many went on to step two, three and so on, and where do they drop out?'],
            [<Link to="/retention">Retention</Link>, 'Of the people who first showed up in a given week, how many came back in the weeks after?'],
            [<Link to="/flows">Flows</Link>, 'What do people do right after, or right before, a given page or event?'],
            [<Link to="/sessions">Sessions</Link>, 'What did one visit look like, event by event?'],
            [<Link to="/events">Events</Link>, 'What exactly was recorded? Every row, searchable.'],
          ]}
        />
        <p className="help__note">Retention and multi-day funnels follow signed-in users, so they need <code>featherstat.identify()</code> or a <code>user_id</code> on your events. Anonymous visitors cannot be followed from one day to the next; see <a href="#privacy">Privacy</a>.</p>
      </>
    ),
  },
  {
    id: 'sql',
    title: 'Ask anything with SQL',
    body: (
      <>
        <p>When the builder cannot express a question, the <Link to="/sql">SQL</Link> page runs read-only DuckDB SQL against the stored rows.</p>
        <Code>{SQL}</Code>
        <ul>
          <li>Tables: <code>events</code>, <code>sessions</code>, <code>requests</code>, <code>logs</code>, <code>metrics</code>, <code>checks</code>.</li>
          <li><code>ts</code> is milliseconds since 1970. <code>epoch_ms(ts)</code> turns it into a timestamp.</li>
          <li><code>$from</code> and <code>$to</code> are replaced with the range in the time picker.</li>
          <li><code>$project</code> and <code>$source</code> are replaced with the project and source chosen at the top left (their slugs), or <code>NULL</code> when all are shown. In the tables the project is the column <code>site</code> and the source is <code>origin</code>.</li>
          <li>Only reading is allowed: <code>SELECT</code>, <code>WITH</code>, <code>DESCRIBE</code>, <code>SHOW</code>, <code>EXPLAIN</code>, <code>SUMMARIZE</code>.</li>
        </ul>
      </>
    ),
  },
  {
    id: 'privacy',
    title: 'Privacy and how visitors are counted',
    body: (
      <>
        <ul>
          <li><b>No cookies, no browser storage.</b> The script reads and writes neither.</li>
          <li><b>A visitor</b> is a number worked out from the IP address, the browser's user agent, the project, the day and a random salt. The salt is replaced at the server's midnight and no copy of the old one is kept, so the same browser gets a new, unrelated id every day and in every project, and an old id cannot be worked out again from an address. The IP address and the full user agent are not stored; only a device class, a browser family and an operating system family are.</li>
          <li><b>The salt</b> lives in a small file next to the database (<code>&lt;database&gt;.salt</code>), not in the database and so not in its backups. Leave that file out of your own file backups; nothing is lost if it is missing.</li>
          <li><b>Visitors over several days</b> is therefore the sum of each day's visitors. Someone who comes on Monday and Tuesday counts twice. Plausible and Fathom count the same way.</li>
          <li><b>A session</b> is a run of activity from one visitor with no gap longer than 30 minutes.</li>
          <li><b>Signed-in users</b> can be followed across days through the id you pass to <code>identify</code>. Unlike a visitor id it does not change. Pass an account id that means nothing outside your system, not an email address or phone number. If an email address is sent anyway, a code made from it is stored in its place (unless you switch that off under <Link to="/settings/data-protection">Settings → Data protection</Link>).</li>
          <li><b>Page addresses</b> are stored as host and path, plus the <code>utm_source</code>, <code>utm_medium</code>, <code>utm_campaign</code> and <code>ref</code> parameters. The rest of the query string and everything after <code>#</code> are dropped. Of the referrer only the host is kept.</li>
          <li><b>Location</b> is the country implied by the browser's timezone, or the country, region and city your CDN reports, with coordinates rounded to about 11 km. No location lookup by IP address is made.</li>
          <li><b>Opt-outs.</b> Browsers that send the Global Privacy Control signal are not recorded unless you change that; Do Not Track is ignored unless you turn it on. Both are under <Link to="/settings/ingest">Settings → Ingest rules</Link>. Your pages can switch the script off for a visitor with <code>window.featherstatDisabled = true</code>, for example until they agree in a consent banner.</li>
          <li><b>Automated browsers</b>, crawlers and link previewers are not counted.</li>
        </ul>
        <p className="help__note">Whether you need a consent banner depends on the law that applies to you and on what you send. No cookies does not settle it everywhere. This page describes the software and is not legal advice.</p>
      </>
    ),
  },
  {
    id: 'protect',
    title: 'Protect your data',
    body: (
      <>
        <p>Four pages under Settings, for admins, decide what gets in, what is kept and for how long. Changes take effect at once, without a restart.</p>
        <h3>Allowed domains and limits</h3>
        <p>A website source lists the domains its pages live on (<code>example.com</code>, or <code>*.example.com</code> for every subdomain): set them when you add the source on the <Link to="/projects">Projects</Link> page, or edit it later. A beacon sent with that source’s key is only counted when it comes from one of those domains. Under <Link to="/settings/ingest">Settings → Ingest rules</Link> you can also give a project a daily quota and a domain list for all of its websites, and change the rate limits. The same page shows how many beacons each project has had accepted and dropped, and why, since the server last started.</p>
        <p className="help__note">The domain list stops other people's pages from reporting into your project. It cannot stop someone who builds a request by hand; the rate limits and the quota bound what that can add.</p>
        <h3>What is scrubbed by default</h3>
        <p>Before a row is stored, Featherstat replaces things that should not be in analytics or logs: email addresses, sign-in tokens, API keys and credentials, passwords and other secrets given by name, and payment card numbers. Properties named like <code>password</code> or <code>token</code> are dropped. IP addresses in logs are left alone unless you turn that on. This applies to everything that arrives: events, logs, requests and metrics, from the script, your backend and OpenTelemetry.</p>
        <p><Link to="/settings/data-protection">Settings → Data protection</Link> has a switch for each check, a list for your own patterns, and a box to try a sample and see what would be stored. The checks do not know names, phone numbers or postal addresses, so do not send those. Changes apply to new data; rows already stored are not rewritten.</p>
        <h3>Retention</h3>
        <p>By default every individual row is kept forever. Under <Link to="/settings/retention">Settings → Retention</Link> you can set a number of days per kind of data, for example 14 days of logs and 400 days of events. Expired rows are deleted once a day. Dashboard totals are kept, so charts keep their history; pages that read single rows, such as Events, Logs, Sessions and Funnels, only reach back as far as the rows do. The database file does not shrink by itself: run <code>featherstat compact</code> with the server stopped to make it smaller.</p>
        <h3>Export or erase one person's data</h3>
        <p>Under <Link to="/settings/privacy">Settings → Privacy requests</Link>, enter the user id your product sends for a person to download everything stored for it, or to erase it. This covers the events of that user and of the visits they signed in during, their sessions, and log lines that carry the id as an attribute. It cannot find visits on days when the person never signed in, because anonymous visitor ids are not linked to anyone.</p>
        <p>After an erasure the totals are recounted without the person. Two things stay: totals for days whose individual rows had already expired, and backups taken earlier, which keep the rows until they rotate out. Each erasure is listed in a log that holds a fingerprint of the id, not the id.</p>
      </>
    ),
  },
  {
    id: 'access',
    title: 'Projects, sources and people',
    body: (
      <>
        <p>One Featherstat server is for one team. Its data is organised in <b>projects</b> and <b>sources</b>.</p>
        <Rows
          head={['', 'What it is']}
          rows={[
            ['Project', 'One product, for example Acme. It has a name, which you can change, and a slug such as acme, which is permanent because every stored row carries it.'],
            ['Source', 'One part of a project that sends data: web, android, admin-service, db. Each source has a type (website, mobile app, backend service, database, other) and its own key.'],
          ]}
        />
        <h3>Choosing what you look at</h3>
        <p>The picker at the top left chooses a project, or <b>All projects</b>. With a project chosen, a second picker next to it narrows to one of its sources. The choice applies to every page: dashboards, Explore, Insights, Live, logs, funnels, SQL. It is kept in the page address, so a link you share opens the same project, and it is remembered in your browser.</p>
        <p>A dashboard can be <b>pinned</b> to a project (Edit → Pinned to). A pinned dashboard always shows that project, and the picker shows a lock while it is open. An alert rule can watch one project or source, and an uptime monitor belongs to a project.</p>
        <h3>The fields Project, Source and Traffic source</h3>
        <p>Every row carries its project and its source. In filters and group-bys they are the fields <b>Project</b> (<code>site</code>, also spelled <code>project</code>) and <b>Source</b> (<code>origin</code>): <code>project:acme origin:web</code>. <b>Traffic source</b> (<code>source</code>) is something else: where a visit came from, such as Google or a newsletter.</p>
        <h3>Adding a project or a source</h3>
        <p>An admin does this on the <Link to="/projects">Projects</Link> page. Adding a source shows its key and a ready-to-paste snippet for its type: the tracking script for a website, OpenTelemetry settings for a backend service or database, a <code>curl</code> line for the others. <b>The key is shown once.</b> Featherstat keeps only a fingerprint of it. If it is lost, use <b>Rotate key</b>: you get a new key and the old one stops working at once.</p>
        <p>The key decides the project and the source of everything sent with it. A sender cannot file data under another project: what it names is replaced by what the key says.</p>
        <h3>Removing</h3>
        <p>Removing a project or a source stops it accepting data: its keys are refused. Nothing that is stored is deleted, it can still be read, and it can be restored (Projects → Show removed). To delete data, use <Link to="/settings/retention">Retention</Link> or <Link to="/settings/privacy">Privacy requests</Link>.</p>
        <h3>Moving a project to another server</h3>
        <p>A project can be taken out of one Featherstat and put into another, for example when a product gets a new owner who runs their own server. This is done on the command line, with both servers stopped:</p>
        <Code>{MOVE_CLI}</Code>
        <p>The export is a directory of Parquet and JSON files with the project’s rows, sources, pinned dashboards, alert rules and monitors. Accounts and other projects are not in it. The keys travel as fingerprints, so the deployed website and apps keep working once they point at the new address; rotate them there if the old owner should no longer be able to send. If the slug is taken on the new server, <code>--as</code> gives the project another one. <code>docs/PROJECTS.md</code> has the details.</p>
        <h3>Roles</h3>
        <p>Everyone signs in with their own email and password. A person has one role for the whole server, and the server checks it on every request. <b>Everyone who is signed in sees every project.</b></p>
        <Rows
          head={['Role', 'May']}
          rows={[
            ['Viewer', 'Open dashboards and explore the data of every project. Cannot change anything, and cannot run SQL unless the server is set to allow it.'],
            ['Editor', 'Also create and change dashboards, alerts, channels and monitors, and run SQL.'],
            ['Admin', 'Also people and invitations, projects, sources and their keys, API keys, retention, data protection, privacy requests, backups and the audit log.'],
          ]}
        />
        <p>The server always keeps one admin who can sign in: the last one cannot be removed, disabled or given another role.</p>
        <h3>Inviting people</h3>
        <p>An admin invites people under <Link to="/settings/users">Settings → People</Link>: choose a role and how long the link works, and pass the link on. Whoever opens it creates their own account with that role. A link works once. With an email address on the invitation only that person can use it. Open invitations are listed there and can be revoked. Everyone can change their password and see where they are signed in under <Link to="/settings/account">Settings → My account</Link>.</p>
        <h3>The first start</h3>
        <p>A new server shows nothing and accepts no data until it is set up. Open the dashboard: one screen asks for the admin’s email and password, the first project and its first source, and ends with that source’s key and snippet. From the server’s own machine this works directly; from anywhere else it also asks for the setup token printed in the server’s log.</p>
        <h3>Keys for servers and scripts</h3>
        <p>Programs use keys instead of passwords. A key is shown once, when you make it. The keys that send data belong to sources and are made on the <Link to="/projects">Projects</Link> page. Keys for scripts are made under <Link to="/settings/keys">Settings → API keys</Link>:</p>
        <ul>
          <li><b>Send data</b>: can send and nothing else. Made here it can decide the project but not the source; a source’s own key is usually the better choice.</li>
          <li><b>Read</b>: for scripts that query. It may do what a viewer may.</li>
          <li><b>Admin</b>: for automation you fully trust, such as a backup job.</li>
        </ul>
        <Code>{KEY_CURL}</Code>
        <h3>The audit log</h3>
        <p><Link to="/settings/audit">Settings → Audit log</Link>, for admins, records sign-ins and failed sign-ins, changes to people, invitations, projects, sources and keys, dashboards, alerts, channels, monitors and settings, exports and erasures of a person's data, backups, every SQL statement that was run, and everything done on the command line. Entries are kept for a year unless the server sets <code>FEATHERSTAT_AUDIT_DAYS</code>.</p>
        <h3>Locked out</h3>
        <p>Stop the server and manage accounts directly on the database file, then start it again:</p>
        <Code>{USER_CLI}</Code>
        <h3>Coming from the shared password</h3>
        <p>On servers that set <code>FEATHERSTAT_PASSWORD</code>, the sign-in screen still offers that password once the server is set up. Invite everyone under Settings → People, then remove the setting and restart. Until you do, anyone with the shared password has its role.</p>
      </>
    ),
  },
  {
    id: 'production',
    title: 'Run it in production',
    body: (
      <>
        <Code>{SERVE}</Code>
        <p>The first time it starts, the log shows a setup token. Open the dashboard, enter the token and create the first admin account; see <a href="#access">Projects, sources and people</a>.</p>
        <Rows
          head={['Setting', 'Meaning']}
          rows={[
            [<code>FEATHERSTAT_DB</code>, 'Where the single database file lives.'],
            [<><code>FEATHERSTAT_PORT</code>, <code>FEATHERSTAT_BIND</code></>, <>Default <code>7700</code> on <code>127.0.0.1</code>, which only this machine can reach.</>],
            [<code>FEATHERSTAT_SETUP_TOKEN</code>, 'The token asked for when the first admin account is created from another machine. If you do not set one, a random one is printed in the log each time the server starts without accounts.'],
            [<code>FEATHERSTAT_INGEST_TOKEN</code>, <>A built-in “Send data” key without a project, for <code>/api/ingest/*</code> and the OpenTelemetry endpoints. Usually you add sources on the <Link to="/projects">Projects</Link> page instead: each has its own key.</>],
            [<><code>FEATHERSTAT_PASSWORD</code>, <code>FEATHERSTAT_PASSWORD_ROLE</code></>, <>Deprecated: one password shared by everyone, signing in with the given role (default <code>admin</code>). It still works; create accounts and remove it. See <a href="#access">Projects, sources and people</a>.</>],
            [<code>FEATHERSTAT_SQL_ROLE</code>, <>The lowest role that may use the SQL page: <code>admin</code>, <code>editor</code> (default) or <code>viewer</code>.</>],
            [<><code>FEATHERSTAT_SESSION_DAYS</code>, <code>FEATHERSTAT_AUDIT_DAYS</code></>, 'Days without activity before someone is signed out (default 14), and how long audit log entries are kept (default 365).'],
            [<code>FEATHERSTAT_TZ_OFFSET_MIN</code>, 'Your home timezone as minutes east of UTC. Days start, and visitor ids change, at its midnight.'],
            [<><code>FEATHERSTAT_BACKUP_EVERY</code>, <code>FEATHERSTAT_BACKUP_DIR</code></>, 'How often to take a backup, and where to put it.'],
            [<code>FEATHERSTAT_TRUSTED_PROXIES</code>, 'Addresses of your own proxies. Only they are believed about who the visitor is. Default: this machine and private networks.'],
            [<code>FEATHERSTAT_RAW_RETENTION_DAYS</code>, <>Delete individual rows older than this. Dashboard totals are kept. <Link to="/settings/retention">Settings → Retention</Link> sets it per kind of data without a restart.</>],
            [<><code>FEATHERSTAT_THREADS</code>, <code>FEATHERSTAT_MEMORY_MB</code></>, 'Limits for the database engine. Default 4 threads and 3 GB.'],
          ]}
        />
        <h3>Put it behind HTTPS</h3>
        <p>Run a reverse proxy such as Caddy or nginx in front, and have it pass the visitor's address in <code>X-Forwarded-For</code> or <code>X-Real-IP</code>. Without that header every visitor appears to come from the proxy and is counted as one person. Have it also send <code>X-Forwarded-Proto</code> (Caddy does; in nginx add <code>proxy_set_header X-Forwarded-Proto $scheme;</code>) so the sign-in cookie is only ever sent over HTTPS.</p>
        <h3>Back it up</h3>
        <p>Backups are taken while the server runs. Set <code>FEATHERSTAT_BACKUP_EVERY</code> (for example <code>6h</code>) and each backup is written to <code>FEATHERSTAT_BACKUP_DIR</code> as one complete database file; the newest seven are kept unless you change <code>FEATHERSTAT_BACKUP_KEEP</code>. Copy that folder to another machine or to object storage with whatever tool you already use: a backup on the same disk does not survive the disk.</p>
        <Code label="Take one now">{BACKUP_NOW}</Code>
        <Code label="Restore (with the server stopped)">{RESTORE}</Code>
        <p>Restoring keeps the database it replaces next to it under a new name.</p>
        <h3>Upgrade</h3>
        <p>Replace the program and restart. If the new version stores its summaries differently it rebuilds them from the individual rows in the background. Rows already deleted by the retention setting cannot be rebuilt, so take a backup first.</p>
        <h3>Know the limits</h3>
        <ul>
          <li>One server, one database file. There is no clustering or standby yet.</li>
          <li>While the server is down nothing is recorded. The browser script holds up to 30 events in memory and sends them when the server is back, as long as the page stays open. Backends should retry.</li>
          <li>Everything the server has answered <code>202</code> to survives a crash. What a dead disk costs you is whatever arrived since the last backup you copied elsewhere.</li>
          <li>It is sized for about a million events a day on a small machine.</li>
        </ul>
      </>
    ),
  },
  {
    id: 'trouble',
    title: 'Troubleshooting',
    body: (
      <>
        <dl className="help__faq">
          <dt>I added the script but nothing shows up.</dt>
          <dd>
            Open your website's developer tools, Network tab, and reload. You should see <code>t.js</code> load and a request to <code>/e</code> answered with <code>202</code>.
            <ul>
              <li><b>No <code>t.js</code>:</b> the page cannot reach this server. Check the address in the script tag and that the server is reachable from the internet.</li>
              <li><b><code>t.js</code> blocked:</b> an ad blocker or a Content-Security-Policy is stopping it. Allow this server in <code>script-src</code> and <code>connect-src</code>.</li>
              <li><b>No request to <code>/e</code>:</b> the path matches <code>data-exclude</code>, <code>featherstatDisabled</code> is set, or the browser is automated.</li>
              <li><b><code>/e</code> answers <code>202</code> with <code>"dropped"</code>:</b> the server received the beacon and did not store it. The answer names the reason: <code>origin_not_allowed</code> means the page's domain is not on the source's or the project's list, <code>unknown_site</code> that only projects with rules are accepted, <code>opt_out</code> that your browser sends Global Privacy Control, <code>bot</code> that it looks automated. <Link to="/settings/ingest">Settings → Ingest rules</Link> counts these per project.</li>
              <li><b><code>/e</code> answers <code>401</code> or <code>403</code>:</b> the snippet has no key or an old one (<code>401</code>), or its source or project was removed (<code>403</code>). Rotate the key on the <Link to="/projects">Projects</Link> page and paste the new snippet.</li>
            </ul>
          </dd>
          <dt>Every visitor looks like the same person.</dt>
          <dd>Your reverse proxy is not passing the visitor's address. See <a href="#production">Run it in production</a>.</dd>
          <dt>My numbers are lower than another tool's.</dt>
          <dd>Automated browsers are left out, browsers that send Global Privacy Control are not recorded (unless you changed that), and visitors who block the script are not seen. Serving the script from your own domain reduces blocking.</dd>
          <dt>Days start at the wrong hour.</dt>
          <dd>Set <code>FEATHERSTAT_TZ_OFFSET_MIN</code> to your timezone and restart.</dd>
          <dt>A widget is slow.</dt>
          <dd>Most answers come from summaries kept up to date as data arrives. A question that combines several unrelated fields, or filters on a property as a number, reads individual rows instead and takes longer over long ranges. Shorten the range, or split it into simpler widgets.</dd>
          <dt><code>/api/ingest</code> answers 401.</dt>
          <dd>The server asks for a key before it accepts data. An admin adds a source on the <Link to="/projects">Projects</Link> page and gets its key; send it as <code>authorization: Bearer YOUR_KEY</code>. A <code>403</code> means the key’s source or project was removed.</dd>
          <dt>I cannot sign in, or nobody knows the admin password.</dt>
          <dd>After five wrong passwords sign-in pauses for a while; wait and try again. Another admin can set a new password for you under Settings → People. If no admin can get in, see “Locked out” under <a href="#access">Projects, sources and people</a>.</dd>
          <dt>It says my role does not allow something.</dt>
          <dd>Viewers can look but not change; editors cannot manage people, projects, sources, keys, backups, retention or privacy requests. Ask an admin to change your role under Settings → People.</dd>
        </dl>
      </>
    ),
  },
];

export default function HelpPage() {
  const [active, setActive] = useState(SECTIONS[0].id);

  useEffect(() => {
    const els = SECTIONS.map((s) => document.getElementById(s.id)).filter((e): e is HTMLElement => !!e);
    if (typeof IntersectionObserver === 'undefined') return;
    const seen = new Map<string, boolean>();
    const io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) seen.set(e.target.id, e.isIntersecting);
        const first = SECTIONS.find((s) => seen.get(s.id));
        if (first) setActive(first.id);
      },
      { rootMargin: '-80px 0px -55% 0px' },
    );
    els.forEach((e) => io.observe(e));
    return () => io.disconnect();
  }, []);

  useEffect(() => {
    const id = window.location.hash.slice(1);
    if (id) document.getElementById(id)?.scrollIntoView();
  }, []);

  const go = (id: string) => (e: React.MouseEvent) => {
    e.preventDefault();
    document.getElementById(id)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    window.history.replaceState(null, '', `${window.location.pathname}${window.location.search}#${id}`);
    setActive(id);
  };

  // in-text links to other sections (href="#id") scroll the same way
  const onProseClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const a = (e.target as HTMLElement).closest('a');
    const href = a?.getAttribute('href');
    if (href?.startsWith('#') && SECTIONS.some((s) => s.id === href.slice(1))) go(href.slice(1))(e);
  };

  return (
    <div className="page page--help">
      <header className="page__head">
        <div>
          <h1 className="page__title">Help</h1>
          <p className="page__sub">Set up tracking, build dashboards and run Featherstat in production</p>
        </div>
      </header>
      <div className="help">
        <nav className="help__toc" aria-label="On this page">
          {SECTIONS.map((s) => (
            <a key={s.id} href={`#${s.id}`} onClick={go(s.id)} className={active === s.id ? 'is-active' : undefined} aria-current={active === s.id ? 'true' : undefined}>
              {s.title}
            </a>
          ))}
        </nav>
        <div className="help__body" onClick={onProseClick}>
          {SECTIONS.map((s) => (
            <section key={s.id} id={s.id} className="help__section">
              <h2>{s.title}</h2>
              {s.body}
            </section>
          ))}
        </div>
      </div>
    </div>
  );
}
