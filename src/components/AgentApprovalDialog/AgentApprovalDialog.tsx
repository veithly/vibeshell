import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AlertTriangle, Clock, ShieldX, ShieldCheck } from 'lucide-react';
import { cn } from '../../lib/utils';
import { useAgentApprovalStore } from '../../stores/agentApprovalStore';

const decisionButton = 'glass-dialog-action disabled:opacity-60';

/**
 * Modal that gates dangerous agent commands. Shows the head of the approval
 * queue and offers deny / allow-once / allow-and-auto-confirm actions.
 *
 * The backdrop is intentionally inert (no click-to-dismiss) so a decision is
 * always explicit; Escape denies as the safe default.
 */
export function AgentApprovalDialog() {
  const { t } = useTranslation();
  const request = useAgentApprovalStore((s) => s.queue[0] ?? null);
  const queueLength = useAgentApprovalStore((s) => s.queue.length);
  const autoApproveUntil = useAgentApprovalStore((s) => s.autoApproveUntil);
  const resolvingIds = useAgentApprovalStore((s) => s.resolvingIds);
  const error = useAgentApprovalStore((s) => s.error);
  const initialize = useAgentApprovalStore((s) => s.initialize);
  const refresh = useAgentApprovalStore((s) => s.refresh);
  const approveOnce = useAgentApprovalStore((s) => s.approveOnce);
  const deny = useAgentApprovalStore((s) => s.deny);
  const approveWithAutoConfirm = useAgentApprovalStore((s) => s.approveWithAutoConfirm);
  const cancelAutoApprove = useAgentApprovalStore((s) => s.cancelAutoApprove);

  const titleId = useId();
  const descriptionId = useId();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const denyButtonRef = useRef<HTMLButtonElement>(null);
  const expiredWindowHandledRef = useRef<number | null>(null);
  const [now, setNow] = useState(Date.now());
  const isResolving = request ? resolvingIds.includes(request.id) : false;
  const autoApproveActive = autoApproveUntil !== null && autoApproveUntil > now;

  useEffect(() => {
    void initialize();
    if (!('__TAURI_INTERNALS__' in window)) return;
    // The CLI keeps waiting even if a minimized WebView missed the push.
    const check = () => { void refresh(); };
    const timer = window.setInterval(check, 3000);
    window.addEventListener('focus', check);
    document.addEventListener('visibilitychange', check);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', check);
      document.removeEventListener('visibilitychange', check);
    };
  }, [initialize, refresh]);

  useEffect(() => {
    if (!autoApproveUntil) return;
    const interval = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(interval);
  }, [autoApproveUntil]);

  useEffect(() => {
    if (autoApproveUntil !== null && autoApproveUntil <= now) {
      if (expiredWindowHandledRef.current !== autoApproveUntil) {
        expiredWindowHandledRef.current = autoApproveUntil;
        void cancelAutoApprove();
      }
    } else {
      expiredWindowHandledRef.current = null;
    }
  }, [autoApproveUntil, cancelAutoApprove, now]);

  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    // The browser top layer sits above workspace overlays and makes the
    // terminal inert, so keystrokes cannot leak into the shell underneath.
    if (typeof dialog.showModal === 'function') dialog.showModal();
    else dialog.open = true;
    denyButtonRef.current?.focus();
    return () => { if (dialog.open) dialog.close?.(); };
  }, [request?.id]);

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      e.stopPropagation();
      if (request && e.key === 'Escape') {
        e.preventDefault();
        void deny(request.id);
      }
    },
    [request, deny]
  );

  return (
    <>
      {autoApproveActive && autoApproveUntil && (
        <div
          role="status"
          className="glass-dialog glass-form fixed left-4 right-4 top-12 z-[55] ml-auto flex max-w-sm items-center gap-3 px-4 py-3"
        >
          <Clock className="h-4 w-4 flex-shrink-0 text-tokyo-yellow" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <p className="text-sm font-medium text-tokyo-fg">{t('agentApproval.autoActive')}</p>
            <p className="text-xs text-tokyo-comment">
              {t('agentApproval.autoActiveUntil', {
                time: new Date(autoApproveUntil).toLocaleTimeString(),
              })}
            </p>
          </div>
          <button
            type="button"
            onClick={() => void cancelAutoApprove()}
            className="workspace-action shrink-0 text-tokyo-fg"
          >
            {t('agentApproval.cancelAuto')}
          </button>
        </div>
      )}

      {request && (
        <dialog
          ref={dialogRef}
          role="alertdialog"
          aria-modal="true"
          aria-labelledby={titleId}
          aria-describedby={descriptionId}
          className="responsive-dialog-layer fixed inset-0 z-[100] m-0 flex h-full max-h-none w-full max-w-none items-center justify-center border-0 bg-transparent text-inherit backdrop:bg-transparent"
          onKeyDown={handleKeyDown}
          onCancel={(event) => { event.preventDefault(); void deny(request.id); }}
        >
          <div className="glass-scrim absolute inset-0" />

          <div className="responsive-dialog-panel glass-dialog glass-form relative mx-4 flex w-full min-w-0 max-w-lg flex-col overflow-hidden">
            <header className="flex shrink-0 items-start gap-3 border-b border-tokyo-bg-hl px-5 py-4">
              <span className="rounded-lg border border-tokyo-red/30 bg-tokyo-red/10 p-2 text-tokyo-red">
                <AlertTriangle className="h-5 w-5" aria-hidden="true" />
              </span>
              <div>
                <h2 id={titleId} className="text-lg font-semibold leading-6 text-tokyo-fg">{t('agentApproval.title')}</h2>
                <p id={descriptionId} className="mt-1 text-sm text-tokyo-comment">{t('agentApproval.description')}</p>
              </div>
            </header>

            <div className="min-h-0 space-y-4 overflow-y-auto px-5 py-4 [overflow-wrap:anywhere]">
              <dl className="flex flex-wrap gap-x-5 gap-y-1 text-xs">
                <div className="flex min-w-0 items-baseline gap-1.5">
                  <dt className="shrink-0 text-tokyo-comment">{t('agentApproval.toolLabel')}</dt>
                  <dd className="font-mono text-tokyo-fg">{request.tool}</dd>
                </div>
                {request.sessionId && (
                  <div className="flex min-w-0 items-baseline gap-1.5">
                    <dt className="shrink-0 text-tokyo-comment">{t('agentApproval.sessionLabel')}</dt>
                    <dd className="font-mono text-tokyo-fg">{request.sessionId}</dd>
                  </div>
                )}
              </dl>
              <div>
                <p className="text-xs font-medium text-tokyo-comment">{t('agentApproval.commandLabel')}</p>
                <pre className="glass-code-output mt-1.5 max-h-40 overflow-auto whitespace-pre-wrap px-3 py-2.5 font-mono text-sm leading-6 text-tokyo-fg"><code>{request.command}</code></pre>
              </div>
              {request.reasons.length > 0 && (
                <div>
                  <p className="text-xs font-medium text-tokyo-comment">{t('agentApproval.reasonsLabel')}</p>
                  <ul className="mt-1 list-disc space-y-1 pl-4 text-sm text-tokyo-fg marker:text-tokyo-red">
                    {request.reasons.map((reason, index) => <li key={index}>{reason}</li>)}
                  </ul>
                </div>
              )}
              {queueLength > 1 && <p className="text-xs text-tokyo-comment">{t('agentApproval.pendingCount', { count: queueLength })}</p>}
              {error && <p role="alert" className="rounded-md border border-tokyo-red/40 bg-tokyo-red/10 px-3 py-2 text-sm text-tokyo-fg">{error}</p>}
            </div>

            <footer className="grid shrink-0 grid-cols-2 gap-2 border-t border-tokyo-bg-hl px-5 py-3 sm:flex sm:flex-wrap sm:justify-end">
              <button
                ref={denyButtonRef}
                type="button"
                disabled={isResolving}
                onClick={() => void deny(request.id)}
                className={cn(decisionButton, 'bg-tokyo-bg-hl text-tokyo-fg hover:bg-tokyo-bg sm:mr-auto')}
              >
                <ShieldX className="h-4 w-4" aria-hidden="true" />
                {t('agentApproval.deny')}
              </button>
              <button
                type="button"
                disabled={isResolving}
                onClick={() => void approveOnce(request.id)}
                className={cn(decisionButton, 'bg-tokyo-blue text-tokyo-on-accent hover:bg-tokyo-blue/90')}
              >
                <ShieldCheck className="h-4 w-4" aria-hidden="true" />
                {t('agentApproval.approveOnce')}
              </button>
              <button
                type="button"
                disabled={isResolving}
                onClick={() => void approveWithAutoConfirm(request.id)}
                className={cn(decisionButton, 'col-span-2 border border-tokyo-yellow/40 text-tokyo-fg hover:bg-tokyo-yellow/10')}
              >
                <Clock className="h-4 w-4 text-tokyo-yellow" aria-hidden="true" />
                {t('agentApproval.approveAuto')}
              </button>
            </footer>
          </div>
        </dialog>
      )}
    </>
  );
}
