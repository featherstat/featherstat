// Settings: a side list of sections and the chosen one next to it. The sections live in
// pages/settings/ and are listed in pages/settings/sections.tsx — add new ones there.
import { Suspense } from 'react';
import { Navigate, NavLink, useParams } from 'react-router-dom';
import { Icon } from '../components/Icon';
import { Empty, Loading } from '../components/States';
import { roleAtLeast, useAuth } from '../store/auth';
import { SETTINGS_GROUPS, SETTINGS_SECTIONS } from './settings/sections';
import './SettingsPage.css';

export default function SettingsPage() {
  const { section } = useParams();
  const me = useAuth((s) => s.me);
  const visible = SETTINGS_SECTIONS.filter((s) => s.visible(me));
  // old links
  if (section === 'sites') return <Navigate to="/settings/ingest" replace />;
  if (!section) return <Navigate to={`/settings/${visible[0]?.id ?? 'account'}`} replace />;
  const known = SETTINGS_SECTIONS.find((s) => s.id === section);
  const current = visible.find((s) => s.id === section);
  const Section = current?.component;

  return (
    <div className="page page--settings">
      <header className="page__head">
        <div>
          <h1 className="page__title">Settings</h1>
          <p className="page__sub">{roleAtLeast(me, 'admin') ? 'Your account, and this server: its people, keys and what it keeps' : 'Your account'}</p>
        </div>
      </header>
      <div className="set">
        <nav className="set__nav" aria-label="Settings sections">
          {SETTINGS_GROUPS.map((g) => {
            const items = visible.filter((s) => s.group === g);
            if (items.length === 0) return null;
            return (
              <div className="set__group" key={g}>
                <div className="set__grouplabel">{g}</div>
                {items.map((s) => (
                  <NavLink key={s.id} to={`/settings/${s.id}`} className={({ isActive }) => `set__item${isActive ? ' is-active' : ''}`}>
                    <Icon name={s.icon} size={15} />
                    <span>{s.label}</span>
                  </NavLink>
                ))}
              </div>
            );
          })}
        </nav>
        <div className="set__main">
          {current && Section ? (
            <>
              <div className="set__head">
                <h2 className="set__title">{current.label}</h2>
                <p className="set__blurb">{current.blurb}</p>
              </div>
              <Suspense fallback={<section className="panel set__state"><Loading /></section>}>
                <Section />
              </Suspense>
            </>
          ) : known ? (
            <section className="panel set__state">
              <Empty title="Only admins can open this" hint={`“${known.label}” is for admins. Ask one of them if you need something changed here.`} />
            </section>
          ) : (
            <section className="panel set__state">
              <Empty title="No such settings section" hint="Pick a section from the list." />
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
