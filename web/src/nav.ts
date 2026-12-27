// The left navigation. Routes are declared in App.tsx; each entry here maps to one file in pages/.

export interface NavItem {
  path: string;
  label: string;
  icon: string;
  group: 'Overview' | 'Product' | 'Observability' | 'Tools';
}

export const NAV: NavItem[] = [
  { path: '/dashboards', label: 'Dashboards', icon: 'dashboards', group: 'Overview' },
  { path: '/insights', label: 'Insights', icon: 'insights', group: 'Overview' },
  { path: '/explore', label: 'Explore', icon: 'explore', group: 'Overview' },
  { path: '/examples', label: 'Examples', icon: 'examples', group: 'Overview' },
  { path: '/live', label: 'Live', icon: 'live', group: 'Overview' },
  { path: '/events', label: 'Events', icon: 'events', group: 'Product' },
  { path: '/funnels', label: 'Funnels', icon: 'funnels', group: 'Product' },
  { path: '/retention', label: 'Retention', icon: 'retention', group: 'Product' },
  { path: '/flows', label: 'Flows', icon: 'flows', group: 'Product' },
  { path: '/sessions', label: 'Sessions', icon: 'sessions', group: 'Product' },
  { path: '/logs', label: 'Logs', icon: 'logs', group: 'Observability' },
  { path: '/traces', label: 'Traces', icon: 'traces', group: 'Observability' },
  { path: '/uptime', label: 'Uptime', icon: 'uptime', group: 'Observability' },
  { path: '/alerts', label: 'Alerts', icon: 'bell', group: 'Observability' },
  { path: '/sql', label: 'SQL', icon: 'sql', group: 'Tools' },
  { path: '/performance', label: 'Performance', icon: 'perf', group: 'Tools' },
  { path: '/projects', label: 'Projects', icon: 'project', group: 'Tools' },
  { path: '/settings', label: 'Settings', icon: 'settings', group: 'Tools' },
  { path: '/help', label: 'Help', icon: 'help', group: 'Tools' },
];

export const NAV_GROUPS: NavItem['group'][] = ['Overview', 'Product', 'Observability', 'Tools'];
