import { useLayoutEffect, useRef, useState } from "react";

declare global {
  interface Window {
    __clipflowResume?: Record<string, unknown>;
    __clipflowSnapshot?: () => Record<string, unknown>;
  }
}

// The recorder retains this snapshot between Studio windows in this process.
// A new app launch starts a new editing session. No drafts are written to disk.
const readers = new Map<string, () => unknown>();
window.__clipflowSnapshot = () =>
  Object.fromEntries([...readers].map(([key, read]) => [key, read()]));

export function useRestoredDraft<T>(key: string): T | undefined {
  const [initial] = useState(() => window.__clipflowResume?.[key] as T | undefined);
  useLayoutEffect(() => {
    if (window.__clipflowResume) delete window.__clipflowResume[key];
  }, [key]);
  return initial;
}

export function useCaptureDraft(key: string, read: () => unknown) {
  const latest = useRef(read);
  latest.current = read;
  useLayoutEffect(() => {
    readers.set(key, () => latest.current());
    return () => { readers.delete(key); };
  }, [key]);
}
