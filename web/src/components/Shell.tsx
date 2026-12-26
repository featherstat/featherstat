// App shell: left navigation, top bar with the global time controls, URL sync.
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom';
import { getAlertSummary, getHealth } from '../api/client';
import { usePoll } from '../lib/hooks';
import { ROLE_WORD, signOut, useAuth, useCanSql } from '../store/auth';
import { scopeFromParams, scopeToParams, useScope } from '../store/scope';
import { NAV, NAV_GROUPS } from '../nav';
import { TIME_PARAMS, timeFromParams, timeToParams, useTime } from '../store/time';
import { useUi } from '../store/ui';
import { Brand, SetupScreen, SignIn } from './AuthScreens';
import { CommandPalette, openPalette, PALETTE_KEYS } from './CommandPalette';
import { Icon } from './Icon';
import { Popover } from './Overlay';
import { LatencyBadge } from './LatencyBadge';
import { DemoPill, ScopePicker } from './ProjectBits';
import { Loading } from './States';
import { RefreshControl, TimePicker, useTimeTicker, ZoomOutButton } from './TimePicker';

const timePart = (sp: URLSearchParams): string => TIME_PARAMS.map((k) => `${k}=${sp.get(k) ?? ''}`).join('&');

/** Mirrors the time store and the chosen project / source into the query string, and back on
 *  navigation (shared links, back/forward). */
function useUrlSync(): void {
  const location = useLocation();
  const navigate = useNavigate();
  const range = useTime((s) => s.range);
  const absFrom = useTime((s) => (s.range ? 0 : s.from));
  const absTo = useTime((s) => (s.range ? 0 : s.to));
  const live = useTime((s) => s.live);
  const refreshMs = useTime((s) => s.refreshMs);
  const explicit = useTime((s) => s.explicit);
  const project = useScope((s) => s.project);
  const source = useScope((s) => s.source);
  const lastKey = useRef<string | null>(null);

  useEffect(() => {
    const state = useTime.getState();
    const current = new URLSearchParams(location.search);
    const want = new URLSearchParams(location.search);
    timeToParams(state, want);
    const scope = useScope.getState();
    scopeToParams(scope, want);

    const navigated = lastKey.current !== null && lastKey.current !== location.key;
    lastKey.current = location.key;
    if (navigated) {
      // A link (or back / forward) that names a project wins over what was chosen before.
      const scopeUrl = scopeFromParams(current);
      const scopeDiffers = scopeUrl !== null && (scopeUrl.project !== scope.project || scopeUrl.source !== scope.source);
      if (scopeDiffers) scope.choose(scopeUrl.project, scopeUrl.source);
      const fromUrl = timeFromParams(current);
      const timeDiffers = fromUrl !== null && timePart(current) !== timePart(want);
      if (timeDiffers) state.hydrate(fromUrl);
      // `choose` settles the name against the list: only wait for the re-run if it changed something
      const after = useScope.getState();
      if (timeDiffers || (scopeDiffers && (after.project !== scope.project || after.source !== scope.source))) return;
    }
    if (want.toString() !== current.toString()) {
      const search = want.toString();
      navigate({ pathname: location.pathname, search: search ? `?${search}` : '', hash: location.hash }, { replace: true });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [location.key, location.search, range, absFrom, absTo, live, refreshMs, explicit, project, source]);
}

function BatchLatency() {
  const ms = useUi((s) => s.batchMs);
  const n = useUi((s) => s.batchQueries);
  if (ms === null) return null;
  return (
    <div className="topbar__batch" title={`The last /api/query batch answered ${n} ${n === 1 ? 'query' : 'queries'} in ${ms.toFixed(2)} ms on the server`}>
      <span className="topbar__batch-label">batch</span>
      <LatencyBadge ms={ms} />
      <span className="topbar__batch-n">{n}q</span>
    </div>
  );
}

function ServerStatus({ collapsed }: { collapsed: boolean }) {
  const online = useUi((s) => s.online);
  const { data } = usePoll((signal) => getHealth(signal), 30_000);
  const rows = data?.rows ? Object.values(data.rows).reduce((a, b) => a + b, 0) : null;
  const state = online === false ? 'down' : online === null ? 'unknown' : 'up';
  const text = online === false ? 'Server unreachable' : online === null ? 'Connecting…' : data ? `v${data.version}` : 'Connected';
  return (
    <div className="nav__status" title={online === false ? 'Requests to the Featherstat server are failing' : rows !== null ? `${rows.toLocaleString('en-US')} rows stored on this server, all projects together` : undefined}>
      <span className={`status status--${state}`}><i aria-hidden="true" />{!collapsed && text}</span>
      {!collapsed && rows !== null && online !== false && <span className="nav__rows">{Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 }).format(rows)} rows</span>}
    </div>
  );
}

/** Firing (or, failing that, pending) alert count on the Alerts nav item. One cheap request every 10 s. */
function AlertBadge() {
  const { data } = usePoll((signal) => getAlertSummary(signal), 10_000);
  if (!data || (data.firing === 0 && data.pending === 0)) return null;
  const firing = data.rules_firing > 0;
  const n = firing ? data.rules_firing : data.pending;
  return (
    <span className={`nav__badge${firing ? '' : ' nav__badge--pending'}`} title={firing ? `${n} ${n === 1 ? 'alert is' : 'alerts are'} firing` : `${n} pending`} aria-label={firing ? `${n} firing` : `${n} pending`}>
      {n > 99 ? '99+' : n}
    </span>
  );
}

function LoginGate({ children }: { children: ReactNode }) {
  // Nothing is rendered until /api/me has answered: rendering the app first would fire a
  // screenful of requests that all come back 401 and leave error tiles behind the form.
  const me = useAuth((s) => s.me);
  const loaded = useAuth((s) => s.loaded);
  useEffect(() => {
    void useAuth.getState().load();
  }, []);
  if (!loaded) return <div className="login" aria-busy="true" />;
  if (me && (me.mode === 'setup' || (!me.authenticated && me.setup.available && !me.demo))) return <SetupScreen me={me} />;
  if (me && !me.authenticated) return <SignIn me={me} />;
  return <>{children}</>;
}

const initials = (name: string): string =>
  name.split(/[\s@.]+/).filter(Boolean).slice(0, 2).map((w) => w[0]!.toUpperCase()).join('') || '?';

/** Top-right: who is signed in, with the way to their account and out. */
function UserMenu() {
  const me = useAuth((s) => s.me);
  const navigate = useNavigate();
  if (!me || !me.user) return null;
  // demo mode: nobody signs in, and there is nothing to set up from here
  if (me.demo || me.user.kind === 'local') return <DemoPill />;
  const u = me.user;
  const label = u.kind === 'shared' ? 'Shared password' : u.name || u.email;
  const canManage = u.role === 'admin';
  return (
    <Popover
      align="end"
      className="menu usermenu"
      trigger={({ toggle, open }) => (
        <button type="button" className={`usermenu__btn${open ? ' is-open' : ''}`} onClick={toggle} aria-haspopup="menu" aria-expanded={open} aria-label={`Account: ${label}`} title={label}>
          <span className="usermenu__avatar" aria-hidden="true">{u.kind === 'shared' ? <Icon name="key" size={13} /> : initials(label)}</span>
        </button>
      )}
    >
      {(close) => (
        <div role="menu">
          <div className="usermenu__who">
            <span className="usermenu__name">{label}</span>
            {u.email && <span className="usermenu__email">{u.email}</span>}
            <span className="usermenu__tags">
              {u.role && <span className="tag tag--static" title="Your role on this server">{ROLE_WORD[u.role]}</span>}
            </span>
          </div>
          {u.kind === 'user' && (
            <button type="button" role="menuitem" className="menu__item menu__item--divider" onClick={() => { close(); navigate('/settings/account'); }}>
              <Icon name="user" size={14} /><span>My account</span>
            </button>
          )}
          {canManage && (
            <button type="button" role="menuitem" className="menu__item" onClick={() => { close(); navigate('/settings/users'); }}>
              <Icon name="users" size={14} /><span>People</span>
            </button>
          )}
          <button type="button" role="menuitem" className="menu__item menu__item--divider" onClick={() => { close(); void signOut(); }}>
            <Icon name="logout" size={14} /><span>Sign out</span>
          </button>
        </div>
      )}
    </Popover>
  );
}

/** True while the window is narrower than a phone in landscape. */
function useNarrow(): boolean {
  const query = '(max-width: 720px)';
  const [narrow, setNarrow] = useState(() => typeof window !== 'undefined' && window.matchMedia(query).matches);
  useEffect(() => {
    const m = window.matchMedia(query);
    const on = () => setNarrow(m.matches);
    m.addEventListener('change', on);
    on();
    return () => m.removeEventListener('change', on);
  }, []);
  return narrow;
}

export function Shell() {
  return (
    <LoginGate>
      <Frame />
    </LoginGate>
  );
}

function Frame() {
  useUrlSync();
  useTimeTicker();
  const location = useLocation();
  // On a phone the navigation is a drawer over the page, opened with the same button.
  const narrow = useNarrow();
  const [drawer, setDrawer] = useState(false);
  const navCollapsed = useUi((s) => s.navCollapsed);
  const toggleWide = useUi((s) => s.toggleNav);
  const collapsed = narrow ? false : navCollapsed;
  const toggleNav = narrow ? () => setDrawer((d) => !d) : toggleWide;
  useEffect(() => setDrawer(false), [location.pathname, narrow]);
  const theme = useUi((s) => s.theme);
  const toggleTheme = useUi((s) => s.toggleTheme);
  const canSql = useCanSql();
  const scopeLoaded = useScope((s) => s.loaded);
  // The page is built afresh when another project or source is chosen: every request it made
  // (also the ones outside the shared hooks: tails, value lists, tables) was about the old one.
  const chosenKey = useScope((s) => `${s.project ?? ''}|${s.source ?? ''}`);
  const nav = NAV.filter((n) => n.path !== '/sql' || canSql);
  const current = NAV.find((n) => location.pathname === n.path || location.pathname.startsWith(`${n.path}/`));
  // Pages that are not about one project's data: no picker.
  const plain = /^\/(settings|help|projects|performance)(\/|$)/.test(location.pathname);

  // The list of projects comes first: a remembered project that no longer exists must be
  // dropped before any page asks for its data.
  useEffect(() => {
    void useScope.getState().load();
  }, []);

  useEffect(() => {
    document.title = current ? `${current.label} · Featherstat` : 'Featherstat';
  }, [current]);

  return (
    <div className={`shell${collapsed ? ' shell--collapsed' : ''}${narrow ? ' shell--narrow' : ''}${narrow && drawer ? ' shell--drawer' : ''}`}>
      {narrow && drawer && <div className="nav-scrim" onClick={() => setDrawer(false)} aria-hidden="true" />}
      <nav className="nav" aria-label="Main" hidden={narrow && !drawer}>
        <NavLink to="/" className="nav__brand" aria-label="Featherstat home"><Brand collapsed={collapsed} /></NavLink>
        <div className="nav__scroll">
          {NAV_GROUPS.map((g) => {
            const items = nav.filter((n) => n.group === g);
            if (items.length === 0) return null;
            return (
              <div className="nav__group" key={g}>
                {!collapsed && <div className="nav__grouplabel">{g}</div>}
                {items.map((n) => (
                  <NavLink key={n.path} to={n.path} className={({ isActive }) => `nav__item${isActive ? ' is-active' : ''}`} title={collapsed ? n.label : undefined}>
                    <Icon name={n.icon} />
                    {!collapsed && <span>{n.label}</span>}
                    {n.path === '/alerts' && <AlertBadge />}
                  </NavLink>
                ))}
              </div>
            );
          })}
        </div>
        <ServerStatus collapsed={collapsed} />
      </nav>

      <div className="shell__main">
        <header className="topbar">
          <button type="button" className="iconbtn" onClick={toggleNav} aria-label={narrow ? (drawer ? 'Close navigation' : 'Open navigation') : collapsed ? 'Expand navigation' : 'Collapse navigation'} aria-expanded={narrow ? drawer : !collapsed} title="Toggle navigation">
            <Icon name="sidebar" />
          </button>
          {!plain && scopeLoaded && <ScopePicker />}
          <span className="topbar__where">{current?.label ?? 'Featherstat'}</span>
          <span className="topbar__spacer" />
          <button type="button" className="cmdk-btn" onClick={openPalette} aria-label={`Search or ask a question (${PALETTE_KEYS})`} title={`Search or ask a question (${PALETTE_KEYS})`} aria-keyshortcuts="Meta+K Control+K">
            <Icon name="search" size={14} /><span className="cmdk-btn__text">Search or ask</span><kbd>{PALETTE_KEYS}</kbd>
          </button>
          <BatchLatency />
          <span className="topbar__time">
            <ZoomOutButton />
            <TimePicker />
            <RefreshControl />
          </span>
          <button type="button" className="iconbtn topbar__theme" onClick={toggleTheme} aria-label={`Switch to ${theme === 'dark' ? 'light' : 'dark'} theme`} title="Toggle theme">
            <Icon name={theme === 'dark' ? 'sun' : 'moon'} />
          </button>
          <span className="topbar__user"><UserMenu /></span>
        </header>
        <main className="shell__content">
          {scopeLoaded ? <Outlet key={chosenKey} /> : <div className="page"><Loading /></div>}
        </main>
      </div>
      <CommandPalette />
    </div>
  );
}
