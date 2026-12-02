import { useId, useLayoutEffect, useRef } from 'react';
import { createPortal } from 'react-dom';
import { AlertTriangle, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { cn } from '../../lib/utils';

export interface ConfirmDialogProps {
  isOpen: boolean;
  title: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  variant?: 'default' | 'danger';
  onConfirm: () => void;
  onCancel: () => void;
}

export function ConfirmDialog({ isOpen, title, message, confirmLabel, cancelLabel, variant = 'default', onConfirm, onCancel }: ConfirmDialogProps) {
  const { t } = useTranslation();
  const dialog = useRef<HTMLDialogElement>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const titleId = useId();
  const messageId = useId();
  const topLayer = typeof HTMLDialogElement !== 'undefined' && typeof HTMLDialogElement.prototype.showModal === 'function';

  useLayoutEffect(() => {
    const panel = dialog.current;
    if (!isOpen || !panel) return;
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    // showModal keeps nested confirmations above menus and makes the workspace inert.
    if (topLayer) panel.showModal();
    const root = !topLayer ? document.getElementById('root') : null;
    const wasInert = root?.inert;
    if (root) root.inert = true;
    cancelButton.current?.focus({ preventScroll: true });
    return () => {
      if (topLayer && panel.open) panel.close();
      if (root) root.inert = !!wasInert;
      if (previous?.isConnected) previous.focus({ preventScroll: true });
    };
  }, [isOpen, topLayer]);

  if (!isOpen) return null;
  return createPortal(<>
    {!topLayer && <div className="glass-confirm-backdrop glass-scrim" onClick={onCancel} />}
    <dialog ref={dialog} open={topLayer ? undefined : true} role="alertdialog" aria-modal="true"
      aria-labelledby={titleId} aria-describedby={messageId} className="glass-dialog glass-form glass-confirm"
      onCancel={(event) => { event.preventDefault(); onCancel(); }}
      onKeyDown={(event) => {
        // Don't let the underlying preview/terminal act on this dialog's shortcuts.
        event.stopPropagation();
        if (event.key === 'Escape') { event.preventDefault(); onCancel(); }
        if (event.key === 'Tab') {
          const buttons = event.currentTarget.querySelectorAll('button');
          const first = buttons[0], last = buttons[buttons.length - 1];
          if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
          if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
        }
      }}
      onClick={(event) => {
        event.stopPropagation();
        // Backdrop clicks on a modal HTML dialog are retargeted to the panel.
        if (event.target !== event.currentTarget) return;
        const r = event.currentTarget.getBoundingClientRect();
        if (event.clientX < r.left || event.clientX > r.right || event.clientY < r.top || event.clientY > r.bottom) onCancel();
      }}>
      <header className="flex items-center justify-between gap-3 border-b border-tokyo-bg-hl px-4 py-3">
        <div className="flex min-w-0 items-center gap-2">
          {variant === 'danger' && <AlertTriangle className="h-5 w-5 shrink-0 text-tokyo-red" aria-hidden="true" />}
          <h2 id={titleId} className="text-base font-semibold text-tokyo-fg">{title}</h2>
        </div>
        <button type="button" className="icon-button shrink-0" aria-label={t('common.close', 'Close')} onClick={onCancel}><X className="h-4 w-4" aria-hidden="true" /></button>
      </header>
      <p id={messageId} className="whitespace-pre-wrap px-4 py-4 text-sm leading-6 text-tokyo-fg [overflow-wrap:anywhere]">{message}</p>
      <footer className="flex flex-wrap justify-end gap-2 border-t border-tokyo-bg-hl px-4 py-3">
        <button ref={cancelButton} type="button" className="glass-dialog-action bg-tokyo-bg-hl text-tokyo-fg hover:bg-tokyo-selection" onClick={onCancel}>
          {cancelLabel ?? t('common.cancel', 'Cancel')}
        </button>
        <button type="button" className={cn('glass-dialog-action', variant === 'danger' ? 'bg-tokyo-red text-tokyo-on-accent hover:bg-tokyo-red/90' : 'bg-tokyo-blue text-tokyo-on-accent hover:bg-tokyo-blue/90')} onClick={onConfirm}>
          {confirmLabel ?? t('common.confirm', 'Confirm')}
        </button>
      </footer>
    </dialog>
  </>, document.body);
}
