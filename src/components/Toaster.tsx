import React, { createContext, useCallback, useContext, useState } from 'react';

type ToastTone = 'success' | 'error' | 'info';

interface ToastEntry {
  id: number;
  tone: ToastTone;
  text: string;
}

type ToastFn = (tone: ToastTone, text: string) => void;

const ToastContext = createContext<ToastFn>(() => undefined);

export function useToast(): ToastFn {
  return useContext(ToastContext);
}

let nextToastId = 0;

export const ToastProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [toasts, setToasts] = useState<ToastEntry[]>([]);

  const push = useCallback<ToastFn>((tone, text) => {
    const id = ++nextToastId;
    setToasts((prev) => [...prev, { id, tone, text }]);
    window.setTimeout(() => {
      setToasts((prev) => prev.filter((toast) => toast.id !== id));
    }, 4500);
  }, []);

  return (
    <ToastContext.Provider value={push}>
      {children}
      <div className="fixed bottom-4 right-4 z-50 flex w-80 max-w-[calc(100vw-2rem)] flex-col gap-2">
        {toasts.map((toast) => (
          <div
            key={toast.id}
            role={toast.tone === 'error' ? 'alert' : 'status'}
            className={`rounded-lg border px-3 py-2 text-xs shadow-lg backdrop-blur-md ${
              toast.tone === 'error'
                ? 'border-rose-500/40 bg-rose-950/90 text-rose-200'
                : toast.tone === 'success'
                  ? 'border-emerald-500/40 bg-emerald-950/90 text-emerald-200'
                  : 'border-sky-500/40 bg-sky-950/90 text-sky-200'
            }`}
          >
            {toast.text}
          </div>
        ))}
      </div>
    </ToastContext.Provider>
  );
};
