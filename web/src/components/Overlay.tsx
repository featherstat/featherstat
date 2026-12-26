// Modal, popover menu and segmented control — the three bits of chrome everything else reuses.
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { useDismiss } from '../lib/hooks';
import { Icon } from './Icon';

export interface ModalProps {
  title: ReactNode;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
  /** `full` fills the viewport (widget editor, full-screen widget). */
  size?: 'sm' | 'md' | 'lg' | 'full';
  headerExtra?: ReactNode;
  className?: string;
}

export function Modal({ title, onClose, children, footer, size = 'md', headerExtra, className }: ModalProps) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented) onClose();
    };
    document.addEventListener('keydown', onKey);
    const prev = document.activeElement as HTMLElement | null;
    ref.current?.focus();
    return () => {
      document.removeEventListener('keydown', onKey);
      prev?.focus?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return createPortal(
    <div className="modal-scrim" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={ref} className={`modal modal--${size}${className ? ` ${className}` : ''}`} role="dialog" aria-modal="true" tabIndex={-1}>
        <header className="modal__head">
          <h2 className="modal__title">{title}</h2>
          <div className="modal__extra">{headerExtra}</div>
          <button type="button" className="iconbtn" onClick={onClose} aria-label="Close"><Icon name="x" /></button>
        </header>
        <div className="modal__body">{children}</div>
        {footer && <footer className="modal__foot">{footer}</footer>}
      </div>
    </div>,
    document.body,
  );
}

export interface MenuItem {
  label: string;
  icon?: string;
  onSelect: () => void;
  danger?: boolean;
  disabled?: boolean;
  /** Draw a hairline above this item. */
  divider?: boolean;
  hint?: string;
}

export interface PopoverProps {
  /** The trigger; receives the toggle handler and the open state. */
  trigger: (p: { toggle: () => void; open: boolean }) => ReactNode;
  children: (close: () => void) => ReactNode;
  align?: 'start' | 'end';
  className?: string;
}

/** A trigger with a floating panel, positioned in a portal so grid items cannot clip it. */
export function Popover({ trigger, children, align = 'start', className }: PopoverProps) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<CSSProperties>({ visibility: 'hidden' });
  useDismiss(open, () => setOpen(false), [anchor, panel]);

  useLayoutEffect(() => {
    if (!open || !anchor.current || !panel.current) return;
    const place = () => {
      if (!anchor.current || !panel.current) return;
      const a = anchor.current.getBoundingClientRect();
      const p = panel.current.getBoundingClientRect();
      let left = align === 'end' ? a.right - p.width : a.left;
      left = Math.max(8, Math.min(left, window.innerWidth - p.width - 8));
      let top = a.bottom + 4;
      if (top + p.height > window.innerHeight - 8 && a.top - p.height - 4 > 8) top = a.top - p.height - 4;
      setStyle({ left, top, visibility: 'visible' });
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [open, align]);

  return (
    <>
      <span ref={anchor} className="popover-anchor">
        {trigger({ toggle: () => setOpen((o) => !o), open })}
      </span>
      {open &&
        createPortal(
          <div ref={panel} className={`popover${className ? ` ${className}` : ''}`} style={style}>
            {children(() => setOpen(false))}
          </div>,
          document.body,
        )}
    </>
  );
}

export function Menu({ items, trigger, align = 'end' }: { items: MenuItem[]; trigger: PopoverProps['trigger']; align?: 'start' | 'end' }) {
  return (
    <Popover trigger={trigger} align={align} className="menu">
      {(close) => (
        <div role="menu">
          {items.map((it) => (
            <button
              key={it.label}
              type="button"
              role="menuitem"
              className={`menu__item${it.danger ? ' menu__item--danger' : ''}${it.divider ? ' menu__item--divider' : ''}`}
              disabled={it.disabled}
              onClick={() => {
                close();
                it.onSelect();
              }}
            >
              {it.icon && <Icon name={it.icon} size={14} />}
              <span>{it.label}</span>
              {it.hint && <kbd>{it.hint}</kbd>}
            </button>
          ))}
        </div>
      )}
    </Popover>
  );
}

export interface SegmentedProps<T extends string | number> {
  value: T;
  options: readonly { value: T; label: ReactNode; title?: string }[];
  onChange: (v: T) => void;
  size?: 'sm' | 'md';
  ariaLabel?: string;
}

export function Segmented<T extends string | number>({ value, options, onChange, size = 'md', ariaLabel }: SegmentedProps<T>) {
  return (
    <div className={`seg seg--${size}`} role="radiogroup" aria-label={ariaLabel}>
      {options.map((o) => (
        <button
          key={String(o.value)}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          title={o.title}
          className={`seg__btn${o.value === value ? ' is-on' : ''}`}
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

export function Field({ label, children, hint, grow }: { label: string; children: ReactNode; hint?: string; grow?: boolean }) {
  return (
    <label className={`field${grow ? ' field--grow' : ''}`}>
      <span className="field__label">{label}</span>
      {children}
      {hint && <span className="field__hint">{hint}</span>}
    </label>
  );
}

export function Toggle({ checked, onChange, label }: { checked: boolean; onChange: (v: boolean) => void; label: string }) {
  return (
    <label className="toggle">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      <span className="toggle__track" aria-hidden="true" />
      <span className="toggle__label">{label}</span>
    </label>
  );
}
