import { createContext, useCallback, useContext, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { ConfirmDialog, type ConfirmDialogProps } from './ConfirmDialog';

type Options = Partial<Pick<ConfirmDialogProps, 'title' | 'confirmLabel' | 'variant'>>;
type Ask = (message: string, options: Options, owner: AbortSignal) => Promise<boolean>;
const Confirmation = createContext<Ask>(async () => false);

/** A decision belongs to this caller and target, not to a later tab or session. */
export function useConfirm(target?: string) {
  const ask = useContext(Confirmation);
  const owner = useRef<AbortController | null>(null);
  useLayoutEffect(() => {
    const controller = new AbortController();
    owner.current = controller;
    return () => controller.abort();
  }, [target]);
  return useCallback((message: string, options: Options = {}) => owner.current
    ? ask(message, options, owner.current.signal) : Promise.resolve(false), [ask]);
}

type Pending = Options & { message: string; finish: (accepted: boolean) => void };

/** Each webview has one confirmation surface. Never queue a second mutation
 * behind the one being reviewed, or resolve two actions with the same click. */
export function ConfirmationProvider({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  const active = useRef<Pending | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const ask = useCallback<Ask>((message, options, owner) => {
    if (active.current || owner.aborted) return Promise.resolve(false);
    return new Promise<boolean>((resolve) => {
      const cancel = () => request.finish(false);
      const request: Pending = {
        ...options,
        message,
        finish(accepted) {
          if (active.current !== request) return;
          active.current = null;
          owner.removeEventListener('abort', cancel);
          setPending(null);
          resolve(accepted && !owner.aborted);
        },
      };
      active.current = request;
      owner.addEventListener('abort', cancel, { once: true });
      setPending(request);
    });
  }, []);

  return (
    <Confirmation.Provider value={ask}>
      {children}
      {pending && (
        <ConfirmDialog
          isOpen
          title={pending.title ?? t('common.confirm')}
          message={pending.message}
          confirmLabel={pending.confirmLabel}
          variant={pending.variant}
          onConfirm={() => pending.finish(true)}
          onCancel={() => pending.finish(false)}
        />
      )}
    </Confirmation.Provider>
  );
}
