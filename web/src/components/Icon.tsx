// A small hand-drawn stroke icon set (16px grid). No icon dependency.
import type { ReactNode } from 'react';

const P: Record<string, ReactNode> = {
  dashboards: <><rect x="2" y="2" width="5" height="6" rx="1" /><rect x="9" y="2" width="5" height="3.5" rx="1" /><rect x="9" y="7.5" width="5" height="6.5" rx="1" /><rect x="2" y="10" width="5" height="4" rx="1" /></>,
  examples: <><path d="M8 2.2 9.300 6.700 13.800 8 9.300 9.300 8 13.800 6.700 9.300 2.200 8 6.700 6.700z" /><path d="M12.800 2v2.400M11.600 3.200H14" /></>,
  explore: <><circle cx="8" cy="8" r="6" /><path d="m10.5 5.5-1.4 3.6-3.6 1.4 1.4-3.6z" /></>,
  live: <path d="M1.5 8h3l1.7-4.5 3 9L11 8h3.5" />,
  events: <><path d="M5.5 4h8.5M5.5 8h8.5M5.5 12h8.5" /><circle cx="2.5" cy="4" r=".6" /><circle cx="2.5" cy="8" r=".6" /><circle cx="2.5" cy="12" r=".6" /></>,
  funnels: <path d="M2 3h12l-4.5 5.5V13l-3 1V8.5z" />,
  retention: <><rect x="2" y="2" width="3" height="3" /><rect x="6.5" y="2" width="3" height="3" /><rect x="11" y="2" width="3" height="3" /><rect x="2" y="6.5" width="3" height="3" /><rect x="6.5" y="6.5" width="3" height="3" /><rect x="2" y="11" width="3" height="3" /></>,
  flows: <><path d="M2 4h3c3 0 3 8 6 8h3M2 12h3c1.2 0 1.9-1.2 2.5-2.6M14 4h-3c-1.2 0-1.9 1.2-2.5 2.6" /></>,
  sessions: <><circle cx="8" cy="5.5" r="2.5" /><path d="M3 14c.5-2.8 2.4-4.2 5-4.2s4.500 1.400 5 4.200" /></>,
  logs: <><rect x="2" y="2" width="12" height="12" rx="1.5" /><path d="M4.500 5.500h4M4.500 8h7M4.500 10.500h5.500" /></>,
  traces: <path d="M2 3.500h8M4 6.500h5M7 9.500h5M9 12.500h5" />,
  uptime: <path d="M8 13.500S2.500 10.300 2.500 6.300A2.800 2.800 0 0 1 8 5.200a2.800 2.800 0 0 1 5.500 1.100c0 4-5.500 7.200-5.500 7.200z" />,
  sql: <><rect x="1.500" y="2.500" width="13" height="11" rx="1.500" /><path d="m4.500 6.500 2 1.800-2 1.700M8.500 10.500h3" /></>,
  perf: <><path d="M2.500 11.500a6 6 0 1 1 11 0" /><path d="m8 9 2.800-3.800" /><circle cx="8" cy="9.500" r=".9" /></>,
  help: <><circle cx="8" cy="8" r="6" /><path d="M6.200 6.300a1.900 1.900 0 1 1 2.700 1.700c-.6.3-.9.700-.9 1.300M8 11.400v.1" /></>,
  plus: <path d="M8 3v10M3 8h10" />,
  x: <path d="m3.500 3.500 9 9M12.500 3.500l-9 9" />,
  more: <><circle cx="3.500" cy="8" r=".9" /><circle cx="8" cy="8" r=".9" /><circle cx="12.500" cy="8" r=".9" /></>,
  edit: <path d="M10.800 2.700 13.300 5.200 5.500 13H3v-2.500zM9.300 4.200l2.500 2.500" />,
  copy: <><rect x="5.500" y="5.500" width="8" height="8" rx="1.200" /><path d="M10.500 5.500V3.700a1.200 1.200 0 0 0-1.200-1.200H3.700a1.200 1.200 0 0 0-1.200 1.200v5.600a1.200 1.200 0 0 0 1.200 1.200h1.800" /></>,
  trash: <path d="M2.500 4.500h11M6 4.500V3h4v1.500M4 4.500l.6 8.500h6.800l.6-8.500M6.700 7v3.500M9.300 7v3.500" />,
  download: <path d="M8 2.500v8M4.800 7.500 8 10.700l3.200-3.200M2.500 13.500h11" />,
  upload: <path d="M8 10.700v-8M4.800 5.700 8 2.500l3.200 3.200M2.500 13.500h11" />,
  expand: <path d="M9.500 2.500h4v4M6.500 13.500h-4v-4M13.500 2.500 9 7M2.500 13.500 7 9" />,
  play: <path d="M4.500 3v10l8.500-5z" />,
  pause: <path d="M5 3v10M11 3v10" />,
  refresh: <path d="M13.500 8a5.500 5.500 0 1 1-1.600-3.900M13.500 2.500v3h-3" />,
  chevron: <path d="m4 6 4 4 4-4" />,
  back: <path d="M9.500 3.500 5 8l4.500 4.500" />,
  zoomout: <><circle cx="7" cy="7" r="4.500" /><path d="m10.300 10.300 3.200 3.200M5 7h4" /></>,
  sun: <><circle cx="8" cy="8" r="2.800" /><path d="M8 1.500v1.700M8 12.800v1.700M1.500 8h1.700M12.800 8h1.700M3.400 3.400l1.200 1.200M11.400 11.400l1.200 1.200M3.400 12.600l1.200-1.200M11.400 4.600l1.200-1.200" /></>,
  moon: <path d="M13 9.500A5.500 5.500 0 0 1 6.500 3a5.500 5.500 0 1 0 6.500 6.500z" />,
  check: <path d="m3 8.500 3.200 3.200L13 4.800" />,
  search: <><circle cx="7" cy="7" r="4.500" /><path d="m10.300 10.300 3.200 3.200" /></>,
  grip: <><circle cx="6" cy="4" r=".8" /><circle cx="10" cy="4" r=".8" /><circle cx="6" cy="8" r=".8" /><circle cx="10" cy="8" r=".8" /><circle cx="6" cy="12" r=".8" /><circle cx="10" cy="12" r=".8" /></>,
  clock: <><circle cx="8" cy="8" r="6" /><path d="M8 4.500V8l2.300 1.500" /></>,
  alert: <><path d="M8 2 14.500 13.500h-13z" /><path d="M8 6.500v3.200M8 11.600v.1" /></>,
  save: <path d="M3 2.500h8l2.500 2.500v8.500h-11zM5.500 2.500v3.500h4.500V2.500M5 13.500V9.500h6v4" />,
  code: <path d="m5.500 4.500-3.500 3.500 3.500 3.500M10.500 4.500 14 8l-3.500 3.500" />,
  table: <><rect x="2" y="2.500" width="12" height="11" rx="1.200" /><path d="M2 6.500h12M2 10h12M6.500 6.500v7" /></>,
  sidebar: <><rect x="2" y="2.500" width="12" height="11" rx="1.500" /><path d="M6 2.500v11" /></>,
  bell: <><path d="M4 11.500V7.200a4 4 0 0 1 8 0v4.300l1.200 1.500H2.800z" /><path d="M6.600 13.800a1.500 1.500 0 0 0 2.800 0" /></>,
  bellOff: <><path d="M4 11.500V7.200a4 4 0 0 1 .7-2.300M6.200 3.700A4 4 0 0 1 12 7.200v3.600M10.500 13H2.800L4 11.500" /><path d="m2.500 2.500 11 11" /></>,
  send: <path d="M14 2 7.200 8.800M14 2l-4.200 11.500-2.600-4.700L2.500 6.200z" />,
  mail: <><rect x="2" y="3.500" width="12" height="9" rx="1.200" /><path d="m2.500 4.500 5.500 4.300 5.500-4.300" /></>,
  link: <path d="M6.800 9.200a2.800 2.800 0 0 0 4 0l2-2a2.800 2.800 0 0 0-4-4l-.8.800M9.200 6.800a2.800 2.800 0 0 0-4 0l-2 2a2.800 2.800 0 0 0 4 4l.8-.8" />,
  settings: <><path d="M2.500 4.500h6M12 4.500h1.500M2.500 11.500h1.500M7.500 11.500h6" /><circle cx="10.250" cy="4.500" r="1.750" /><circle cx="5.750" cy="11.500" r="1.750" /></>,
  user: <><circle cx="8" cy="5.500" r="2.700" /><path d="M2.800 13.500c.600-2.600 2.600-4 5.200-4s4.600 1.400 5.200 4" /></>,
  users: <><circle cx="6" cy="5.500" r="2.400" /><path d="M1.500 13.200c.500-2.400 2.200-3.700 4.500-3.700s4 1.300 4.500 3.700M10.300 3.300a2.400 2.400 0 0 1 0 4.500M12.200 9.900c1.200.500 2 1.600 2.300 3.300" /></>,
  key: <><circle cx="5" cy="11" r="2.500" /><path d="m6.800 9.200 6.700-6.700M11 5l2 2M9.200 6.800l1.500 1.500" /></>,
  shield: <path d="M8 1.800 13 3.700v4.100c0 3-2.100 5.300-5 6.400-2.900-1.100-5-3.400-5-6.400V3.700zM5.800 8l1.600 1.600 2.900-3" />,
  logout: <path d="M6.500 2.500h-4v11h4M10 5l3 3-3 3M13 8H6" />,
  globe: <><circle cx="8" cy="8" r="6" /><path d="M2 8h12M8 2c1.800 1.700 2.600 3.700 2.600 6S9.800 12.300 8 14c-1.800-1.700-2.600-3.700-2.600-6S6.200 3.700 8 2z" /></>,
  lock: <><rect x="3" y="7" width="10" height="7" rx="1.500" /><path d="M5.500 7V5a2.500 2.500 0 0 1 5 0v2M8 9.800v1.600" /></>,
  eraser: <><path d="m9.200 2.800 4 4-6 6H4.500l-2-2a1 1 0 0 1 0-1.400z" /><path d="m6.200 5.800 4 4M7 13.500h7" /></>,
  chat: <path d="M2.500 3.500h11v7.500H7l-3 2.500V11H2.500z" />,
  arrowUp: <path d="M8 13V3.500M4 7.500l4-4 4 4" />,
  arrowDown: <path d="M8 3v9.500M4 8.500l4 4 4-4" />,
  insights: <><path d="M5.800 11.200a4.300 4.300 0 1 1 4.400 0v1.300H5.800z" /><path d="M6.300 14.500h3.400M8 9.500V7.200" /></>,
  eye: <><path d="M1.800 8S4 3.800 8 3.800 14.200 8 14.200 8 12 12.200 8 12.200 1.800 8 1.800 8z" /><circle cx="8" cy="8" r="1.800" /></>,
  info: <><circle cx="8" cy="8" r="6" /><path d="M8 7.300v3.700M8 5v.2" /></>,
  project: <><path d="M8 2 14 5 8 8 2 5z" /><path d="m2 8 6 3 6-3M2 11l6 3 6-3" /></>,
  pin: <><path d="M9.500 2.200 13.800 6.500l-2.300.8-2.200 2.200.3 3L8 11.100 4.800 7.900l3-.3L10 5.400z" /><path d="M6.400 9.600 2.500 13.500" /></>,
  server: <><rect x="2" y="2.500" width="12" height="4.500" rx="1.200" /><rect x="2" y="9" width="12" height="4.500" rx="1.200" /><path d="M4.500 4.750v.1M4.500 11.250v.1M7 4.750h4.500M7 11.250h4.500" /></>,
  chevronRight: <path d="m6 3.500 4.500 4.500L6 12.500" />,
};

export type IconName = keyof typeof P;

export function Icon({ name, size = 16, className }: { name: string; size?: number; className?: string }) {
  return (
    <svg
      className={`icon${className ? ` ${className}` : ''}`}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {P[name] ?? null}
    </svg>
  );
}
