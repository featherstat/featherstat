// Markdown-ish text: headings, lists, **bold**, *italic*, `code`, [links](https://…).
// Rendered as React elements — never as HTML — so a note cannot inject markup.
import type { ReactNode } from 'react';

const INLINE = /(\*\*[^*\n]+\*\*|\*[^*\n]+\*|`[^`\n]+`|\[[^\]\n]+\]\([^)\s]+\)|https?:\/\/[^\s)]+)/g;

function safeHref(url: string): string | null {
  return /^(https?:\/\/|\/|mailto:)/i.test(url) ? url : null;
}

function inline(text: string, keyBase: string): ReactNode[] {
  return text.split(INLINE).map((part, i) => {
    const key = `${keyBase}-${i}`;
    if (!part) return null;
    if (part.startsWith('**') && part.endsWith('**') && part.length > 4) return <strong key={key}>{part.slice(2, -2)}</strong>;
    if (part.startsWith('`') && part.endsWith('`') && part.length > 2) return <code key={key}>{part.slice(1, -1)}</code>;
    if (part.startsWith('*') && part.endsWith('*') && part.length > 2) return <em key={key}>{part.slice(1, -1)}</em>;
    const link = /^\[([^\]]+)\]\(([^)\s]+)\)$/.exec(part);
    if (link) {
      const href = safeHref(link[2]);
      return href ? <a key={key} href={href} target={href.startsWith('/') ? undefined : '_blank'} rel="noreferrer noopener">{link[1]}</a> : link[1];
    }
    if (/^https?:\/\//.test(part)) return <a key={key} href={part} target="_blank" rel="noreferrer noopener">{part}</a>;
    return part;
  });
}

export function NoteView({ text }: { text: string }) {
  const blocks: ReactNode[] = [];
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  let para: string[] = [];
  let list: { ordered: boolean; items: string[] } | null = null;
  const flushPara = () => {
    if (para.length) blocks.push(<p key={`p${blocks.length}`}>{inline(para.join(' '), `p${blocks.length}`)}</p>);
    para = [];
  };
  const flushList = () => {
    if (list) {
      const L = list.ordered ? 'ol' : 'ul';
      const k = `l${blocks.length}`;
      blocks.push(<L key={k}>{list.items.map((it, i) => <li key={i}>{inline(it, `${k}-${i}`)}</li>)}</L>);
    }
    list = null;
  };
  for (const line of lines) {
    const h = /^(#{1,3})\s+(.*)$/.exec(line);
    const li = /^\s*(?:([-*])|(\d+)[.)])\s+(.*)$/.exec(line);
    if (h) {
      flushPara();
      flushList();
      const H = h[1].length === 1 ? 'h3' : h[1].length === 2 ? 'h4' : 'h5';
      blocks.push(<H key={`h${blocks.length}`}>{inline(h[2], `h${blocks.length}`)}</H>);
    } else if (li) {
      flushPara();
      const ordered = !!li[2];
      if (list && list.ordered !== ordered) flushList();
      list ??= { ordered, items: [] };
      list.items.push(li[3]);
    } else if (!line.trim()) {
      flushPara();
      flushList();
    } else {
      flushList();
      para.push(line.trim());
    }
  }
  flushPara();
  flushList();
  return <div className="note">{blocks.length ? blocks : <p className="note__empty">Empty note</p>}</div>;
}
