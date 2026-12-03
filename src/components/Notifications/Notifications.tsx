import { useEffect } from 'react';
import { X, AlertCircle, CheckCircle, Info, AlertTriangle } from 'lucide-react';
import { cn } from '../../lib/utils';
import { useNotificationStore, type NotificationType } from '../../stores/notificationStore';
import { isTauriAvailable } from '../../lib/tauri';

const TYPES: Record<NotificationType, { icon: typeof AlertCircle; color: string }> = {
  info: { icon: Info, color: 'text-tokyo-blue' },
  success: { icon: CheckCircle, color: 'text-tokyo-green' },
  warning: { icon: AlertTriangle, color: 'text-tokyo-orange' },
  error: { icon: AlertCircle, color: 'text-tokyo-red' },
};

/**
 * Single toast notification component
 */
interface ToastProps {
  id: string;
  type: NotificationType;
  title: string;
  message: string;
  dismissible: boolean;
  onDismiss: (id: string) => void;
}

function Toast({ id, type, title, message, dismissible, onDismiss }: ToastProps) {
  const { icon: Icon, color } = TYPES[type];

  return (
    <div
      className="notification-toast glass-form flex w-full min-w-0 max-w-[420px] animate-slide-in-right items-start gap-3 p-4"
      role="alert"
    >
      <Icon className={cn('mt-0.5 h-5 w-5 shrink-0', color)} aria-hidden="true" />
      <div className="flex-1 min-w-0">
        <p className="text-sm font-medium text-tokyo-fg">{title}</p>
        <p className="mt-1 text-sm text-tokyo-fg break-words">{message}</p>
      </div>
      {dismissible && (
        <button
          onClick={() => onDismiss(id)}
          className={cn(
            'notification-dismiss flex-shrink-0 p-1 rounded-md',
            'text-tokyo-comment hover:text-tokyo-fg',
            'hover:bg-tokyo-bg-hl transition-colors'
          )}
          aria-label="Dismiss notification"
        >
          <X className="w-4 h-4" />
        </button>
      )}
    </div>
  );
}

/**
 * Tauri unavailable warning banner
 */
function TauriBanner() {
  const { showTauriBanner, dismissTauriBanner } = useNotificationStore();

  if (!showTauriBanner) {
    return null;
  }

  return (
    <div
      className={cn(
        'tauri-banner flex min-w-0 items-start justify-between gap-3 px-4 py-2 sm:items-center sm:gap-4',
        'bg-tokyo-orange/20 border-b border-tokyo-orange/30'
      )}
      role="alert"
    >
      <div className="flex min-w-0 items-start gap-2 sm:items-center">
        <AlertTriangle className="w-4 h-4 text-tokyo-orange flex-shrink-0" />
        <span className="min-w-0 break-words text-sm text-tokyo-orange">
          Running in browser mode. Tauri backend is not available - SSH connections will not work.
        </span>
      </div>
      <button
        onClick={dismissTauriBanner}
        className={cn(
          'notification-dismiss p-1 rounded-md flex-shrink-0',
          'text-tokyo-orange hover:text-tokyo-fg',
          'hover:bg-tokyo-orange/20 transition-colors'
        )}
        aria-label="Dismiss banner"
      >
        <X className="w-4 h-4" />
      </button>
    </div>
  );
}

/**
 * Toast container that renders all active notifications
 */
function ToastContainer() {
  const { notifications, removeNotification } = useNotificationStore();

  if (notifications.length === 0) {
    return null;
  }

  return (
    <div
      className={cn(
        'notification-stack fixed z-50',
        'flex flex-col items-end gap-2'
      )}
      aria-live="polite"
      aria-label="Notifications"
    >
      {notifications.map((notification) => (
        <Toast
          key={notification.id}
          id={notification.id}
          type={notification.type}
          title={notification.title}
          message={notification.message}
          dismissible={notification.dismissible}
          onDismiss={removeNotification}
        />
      ))}
    </div>
  );
}

/**
 * Main notifications component that includes both the banner and toast container
 * Also handles initial Tauri availability check
 */
export function Notifications() {
  const { setTauriAvailable } = useNotificationStore();

  // Check Tauri availability on mount
  useEffect(() => {
    isTauriAvailable().then(setTauriAvailable);
  }, [setTauriAvailable]);

  return (
    <>
      <TauriBanner />
      <ToastContainer />
    </>
  );
}

/**
 * Export individual components for flexible usage
 */
export { TauriBanner, ToastContainer, Toast };
