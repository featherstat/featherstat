// WebSocket helper for GET /api/live (API.md §8).
//
// The protocol identifies a tail subscription by `ch` + `dataset` only (that is
// all `unsub` carries), so one socket can hold a single tail per dataset and a
// single stats stream. To let several widgets tail the same dataset with
// different filters, each distinct subscription gets its own socket, shared and
// ref-counted between listeners with an identical subscription.
import { withScope } from './client';
import type { LiveClientMessage, LiveServerMessage, LiveStats, LiveSub, LiveTail } from './types';

export type LiveStatus = 'connecting' | 'open' | 'closed';

type Listener = (msg: LiveServerMessage) => void;
type StatusListener = (s: LiveStatus) => void;

/** `/api/live` with the project / source scope: the tail and the stats are limited to it. */
const livePath = (): string => withScope('GET', '/api/live');

// The scope is part of the key: after the project is switched, a subscription gets a socket of its own.
const subKey = (s: LiveSub): string =>
  `${livePath()}|${s.ch === 'stats' ? `stats|${s.site ?? ''}` : `tail|${s.dataset}|${s.filter}`}`;

function liveUrl(path: string): string {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${proto}//${location.host}${path}`;
}

class Channel {
  private ws: WebSocket | null = null;
  private listeners = new Set<Listener>();
  private statusListeners = new Set<StatusListener>();
  private retry = 0;
  private timer: number | null = null;
  private closed = false;
  status: LiveStatus = 'connecting';

  /** Fixed for the life of the channel: reconnects stay in the scope it was opened for. */
  private path = livePath();

  constructor(private sub: LiveSub) {
    this.connect();
    document.addEventListener('visibilitychange', this.onVisibility);
  }

  private setStatus(s: LiveStatus) {
    if (this.status === s) return;
    this.status = s;
    this.statusListeners.forEach((fn) => fn(s));
  }

  private send(msg: LiveClientMessage) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify(msg));
  }

  private connect() {
    if (this.closed || document.hidden) return;
    this.setStatus('connecting');
    let ws: WebSocket;
    try {
      ws = new WebSocket(liveUrl(this.path));
    } catch {
      this.schedule();
      return;
    }
    this.ws = ws;
    ws.onopen = () => {
      this.retry = 0;
      this.setStatus('open');
      this.send({ op: 'sub', ...this.sub } as LiveClientMessage);
    };
    ws.onmessage = (ev) => {
      if (typeof ev.data !== 'string') return;
      let msg: LiveServerMessage;
      try {
        msg = JSON.parse(ev.data) as LiveServerMessage;
      } catch {
        return;
      }
      if (!msg || msg.ch !== this.sub.ch) return;
      this.listeners.forEach((fn) => fn(msg));
    };
    ws.onclose = () => {
      if (this.ws === ws) this.ws = null;
      this.setStatus('closed');
      this.schedule();
    };
    ws.onerror = () => {
      /* onclose follows */
    };
  }

  private schedule() {
    if (this.closed || this.timer !== null || document.hidden) return;
    const delay = Math.min(15000, 500 * 2 ** this.retry) * (0.75 + Math.random() * 0.5);
    this.retry = Math.min(this.retry + 1, 6);
    this.timer = window.setTimeout(() => {
      this.timer = null;
      this.connect();
    }, delay);
  }

  // A hidden tab drops its socket and reconnects when it is looked at again.
  private onVisibility = () => {
    if (document.hidden) {
      if (this.timer !== null) {
        clearTimeout(this.timer);
        this.timer = null;
      }
      this.ws?.close();
    } else if (!this.ws) {
      this.retry = 0;
      this.connect();
    }
  };

  add(fn: Listener, onStatus?: StatusListener) {
    this.listeners.add(fn);
    if (onStatus) {
      this.statusListeners.add(onStatus);
      onStatus(this.status);
    }
  }

  remove(fn: Listener, onStatus?: StatusListener): boolean {
    this.listeners.delete(fn);
    if (onStatus) this.statusListeners.delete(onStatus);
    return this.listeners.size === 0;
  }

  close() {
    this.closed = true;
    document.removeEventListener('visibilitychange', this.onVisibility);
    if (this.timer !== null) clearTimeout(this.timer);
    if (this.sub.ch === 'tail') this.send({ op: 'unsub', ch: 'tail', dataset: this.sub.dataset });
    else this.send({ op: 'unsub', ch: 'stats' });
    const ws = this.ws;
    this.ws = null;
    if (ws) {
      ws.onclose = null;
      ws.close();
    }
  }
}

const channels = new Map<string, Channel>();

/** Subscribe to a live channel. Returns the unsubscribe function. */
export function liveSubscribe(sub: LiveSub, onMessage: Listener, onStatus?: StatusListener): () => void {
  const key = subKey(sub);
  let ch = channels.get(key);
  if (!ch) {
    ch = new Channel(sub);
    channels.set(key, ch);
  }
  const channel = ch;
  channel.add(onMessage, onStatus);
  let done = false;
  return () => {
    if (done) return;
    done = true;
    if (channel.remove(onMessage, onStatus)) {
      channel.close();
      if (channels.get(key) === channel) channels.delete(key);
    }
  };
}

export function subscribeStats(site: string | null, onStats: (s: LiveStats) => void, onStatus?: StatusListener) {
  return liveSubscribe({ ch: 'stats', site }, (m) => m.ch === 'stats' && onStats(m), onStatus);
}

export function subscribeTail(
  dataset: string,
  filter: string,
  onTail: (t: LiveTail) => void,
  onStatus?: StatusListener,
) {
  return liveSubscribe(
    { ch: 'tail', dataset, filter },
    (m) => m.ch === 'tail' && m.dataset === dataset && onTail(m),
    onStatus,
  );
}
