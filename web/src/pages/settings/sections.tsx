// The sections of the Settings page. To add one: write a component in this folder and add
// one entry to SETTINGS_SECTIONS — the page, its side list and its URLs (/settings/<id>)
// follow from this list.
import { lazy, type ComponentType, type LazyExoticComponent } from 'react';
import type { Me } from '../../api/types';
import { roleAtLeast } from '../../store/auth';

export interface SettingsSection {
  /** The URL segment: /settings/<id>. */
  id: string;
  label: string;
  icon: string;
  group: 'You' | 'Team and access' | 'Data and privacy' | 'Servers';
  /** One line under the section's title. */
  blurb: string;
  /** Who gets to see it. The server enforces the same rule on the endpoints behind it. */
  visible: (me: Me | null) => boolean;
  component: LazyExoticComponent<ComponentType> | ComponentType;
}

const admin = (me: Me | null) => roleAtLeast(me, 'admin');

export const SETTINGS_SECTIONS: SettingsSection[] = [
  {
    id: 'account',
    label: 'My account',
    icon: 'user',
    group: 'You',
    blurb: 'Your name and password, and the places you are signed in.',
    visible: () => true,
    component: lazy(() => import('./AccountSection')),
  },
  {
    id: 'users',
    label: 'People',
    icon: 'users',
    group: 'Team and access',
    blurb: 'Who can sign in, what each person may do, and the invitations that are out. Everyone sees every project.',
    visible: admin,
    component: lazy(() => import('./UsersSection')),
  },
  {
    id: 'keys',
    label: 'API keys',
    icon: 'key',
    group: 'Team and access',
    blurb: 'Keys for scripts that read data or manage the server. The keys that send data belong to sources: see the Projects page.',
    visible: admin,
    component: lazy(() => import('./KeysSection')),
  },
  {
    id: 'audit',
    label: 'Audit log',
    icon: 'shield',
    group: 'Team and access',
    blurb: 'Who did what on this server, and when: sign-ins, people, projects, keys, settings, and everything done on the command line.',
    visible: admin,
    component: lazy(() => import('./AuditSection')),
  },
  {
    id: 'ingest',
    label: 'Ingest rules',
    icon: 'globe',
    group: 'Data and privacy',
    blurb: 'What is accepted: allowed domains and quotas per project, who is recorded, rate limits and the circuit breaker.',
    visible: admin,
    component: lazy(() => import('./SitesSection')),
  },
  {
    id: 'data-protection',
    label: 'Data protection',
    icon: 'lock',
    group: 'Data and privacy',
    blurb: 'What is taken out of incoming data before it is stored: email addresses, tokens, card numbers and your own patterns.',
    visible: admin,
    component: lazy(() => import('./ScrubSection')),
  },
  {
    id: 'retention',
    label: 'Retention',
    icon: 'clock',
    group: 'Data and privacy',
    blurb: 'How long individual rows are kept, and what stays after they are deleted.',
    visible: admin,
    component: lazy(() => import('./RetentionSection')),
  },
  {
    id: 'privacy',
    label: 'Privacy requests',
    icon: 'eraser',
    group: 'Data and privacy',
    blurb: 'Export or erase what is stored about one person, and see what has been erased.',
    visible: admin,
    component: lazy(() => import('./PrivacySection')),
  },
  {
    id: 'servers',
    label: 'Servers',
    icon: 'server',
    group: 'Servers',
    blurb: 'The servers that hold this data, and whether another one can take over.',
    visible: admin,
    component: lazy(() => import('./ServersSection')),
  },
];

export const SETTINGS_GROUPS: SettingsSection['group'][] = ['You', 'Team and access', 'Data and privacy', 'Servers'];
