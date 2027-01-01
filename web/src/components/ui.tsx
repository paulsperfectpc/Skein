import type { ComponentChildren, RefObject } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Reach } from '../chat';
import { copyText, runtimeMeta } from '../utils';

const ICONS = {
  plus: 'M12 5v14M5 12h14',
  search: 'M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14ZM16.2 16.2 20 20',
  gear: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 4.5v5M9 14.5v5',
  share: 'M12 15V4M8 7.5 12 4l4 3.5M6 12v6a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2v-6',
  panel: 'M5 5h14a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1ZM9.5 5v14',
  clip: 'M18.5 11.5 12 18a4.2 4.2 0 0 1-6-6l7-7a2.8 2.8 0 0 1 4 4l-7 7a1.4 1.4 0 0 1-2-2l6-6',
  send: 'M12 19V5M6.5 10.5 12 5l5.5 5.5',
  close: 'M6 6l12 12M18 6 6 18',
  down: 'M7 10l5 5 5-5',
  check: 'M5 12.5 10 17l9-10',
  file: 'M7 3.5h7l4 4V20a.5.5 0 0 1-.5.5h-10A.5.5 0 0 1 7 20ZM14 3.5V8h4',
  branch: 'M7 8v8M7 8a2 2 0 1 0 0-4 2 2 0 0 0 0 4ZM7 20a2 2 0 1 0 0-4 2 2 0 0 0 0 4ZM17 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4ZM17 10c0 4-10 2-10 6',
  sun: 'M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8ZM12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6 7 7M17 17l1.4 1.4M5.6 18.4 7 17M17 7l1.4-1.4',
  moon: 'M20 14.5A8 8 0 0 1 9.5 4 8 8 0 1 0 20 14.5Z',
  grid: 'M4 7h16M4 12h16M4 17h10',
  leave: 'M10 4H6a1 1 0 0 0-1 1v14a1 1 0 0 0 1 1h4M15 8l4 4-4 4M19 12H10',
};

export function Icon({ name, size = 18 }: { name: keyof typeof ICONS; size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.7"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <path d={ICONS[name]} />
    </svg>
  );
}

/** An agent's thread: solid while it is awake, hollow while it is not. */
export function Strand({ runtime, reach = 'awake', size = 22 }: { runtime: string; reach?: Reach; size?: number }) {
  const curve = 'M4 15c3.5-9 6-9 8-3s4.5 6 8-3';
  return (
    <svg class={`strand strand-${reach}`} width={size} height={size} viewBox="0 0 24 24" fill="none" stroke-linecap="round" aria-hidden="true">
      <path d={curve} stroke={runtimeMeta(runtime).color} stroke-width="5" />
      {reach !== 'awake' && <path d={curve} class="strand-core" stroke-width="2.4" />}
    </svg>
  );
}

/** Uses the browser's own dialog, which handles Escape, focus and the page behind it. */
export function Dialog({
  label,
  onClose,
  side,
  wide,
  children,
}: {
  label: string;
  onClose: () => void;
  side?: boolean;
  wide?: boolean;
  children: ComponentChildren;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => ref.current?.showModal(), []);
  return (
    <dialog
      ref={ref}
      class={`modal ${side ? 'modal-side' : ''} ${wide ? 'modal-wide' : ''}`}
      aria-label={label}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      onMouseDown={(e) => e.target === ref.current && onClose()}
    >
      <div class="modal-body">{children}</div>
    </dialog>
  );
}

export function DialogHeader({
  title,
  subtitle,
  onClose,
  children,
}: {
  title: ComponentChildren;
  subtitle?: ComponentChildren;
  onClose: () => void;
  children?: ComponentChildren;
}) {
  return (
    <header class="modal-header">
      <div>
        <h2 class="modal-title">{title}</h2>
        {subtitle && <p class="card-subtitle">{subtitle}</p>}
      </div>
      <div class="modal-actions">
        {children}
        <button type="button" class="icon-btn" aria-label="Close" onClick={onClose}>
          <Icon name="close" />
        </button>
      </div>
    </header>
  );
}

/** Closes a menu on Escape or a click elsewhere. */
export function useDismiss(ref: RefObject<HTMLElement>, open: boolean, close: () => void) {
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      close();
      ref.current?.querySelector('button')?.focus();
    };
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);
}

/** Asks before something that cannot be undone. */
export function ConfirmButton({
  label,
  ask,
  disabled,
  onConfirm,
}: {
  label: string;
  ask: string;
  disabled?: boolean;
  onConfirm: () => void;
}) {
  const [asking, setAsking] = useState(false);
  const cancel = useRef<HTMLButtonElement>(null);
  useEffect(() => cancel.current?.focus(), [asking]);
  if (!asking) {
    return (
      <button type="button" class="btn btn-sm btn-ghost" disabled={disabled} onClick={() => setAsking(true)}>
        {label}
      </button>
    );
  }
  return (
    <>
      <span class="quiet">{ask}</span>
      <button type="button" class="btn btn-sm" ref={cancel} onClick={() => setAsking(false)}>
        Cancel
      </button>
      <button
        type="button"
        class="btn btn-sm btn-danger"
        disabled={disabled}
        onClick={() => {
          setAsking(false);
          onConfirm();
        }}
      >
        {label}
      </button>
    </>
  );
}

/** For somebody who has never typed a command: where it goes and what to do there. The same words everywhere. */
export function WhereToType({ system }: { system?: 'unix' | 'windows' }) {
  return (
    <details class="where-to-type">
      <summary>Never typed a command before?</summary>
      <ul>
        {system !== 'windows' && (
          <li>
            On a Mac: press Cmd and Space, type <strong>Terminal</strong>, press Enter. A window with a line of text opens. On Linux it is the
            app called Terminal or Console.
          </li>
        )}
        {system !== 'unix' && (
          <li>
            On Windows: press the Windows key, type <strong>PowerShell</strong>, press Enter. A blue or black window opens.
          </li>
        )}
        <li>Copy the line, click into that window, paste it, and press Enter. Wait until it says what to do next. Nothing else is needed.</li>
      </ul>
    </details>
  );
}

/** For every page that tells somebody to run a `skein` command. */
export const InstallSkein = () => (
  <a href="https://github.com/paulsperfectpc/Skein#install" target="_blank" rel="noreferrer">
    How to install Skein
  </a>
);

/** Something shown once, to be saved elsewhere. */
export function Secret({ label, value, children }: { label: string; value: string; children: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div class="secret">
      <div class="secret-head">
        <strong>{label}</strong>
        <button
          type="button"
          class="btn btn-sm"
          aria-label={`Copy ${label.toLowerCase()}`}
          onClick={async () => setCopied(await copyText(value))}
        >
          {copied ? 'Copied' : 'Copy'}
        </button>
      </div>
      <code>{value}</code>
      <small class="quiet">{children}</small>
    </div>
  );
}
