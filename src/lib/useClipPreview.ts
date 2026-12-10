import { useEffect, useState } from "react";
import { assetUrl, isTauri } from "./bridge";
import type { ClipMetadata } from "./types";

/** Native asset grants belong to one Studio process. Grant on playback so a
 * reopened trimmer and a fresh hotkey clip work before any gallery rescan. */
export function useClipPreview(clip: ClipMetadata, requested = true): string {
  const [allowed, setAllowed] = useState("");
  const path = clip.path;
  useEffect(() => {
    if (!requested || !isTauri() || !path || path === allowed) return;
    let current = true;
    void window.__TAURI__!.core.invoke("authorize_clip_preview", { path }).then(() => {
      if (current) setAllowed(path);
    }).catch(() => { /* Missing or inaccessible clips have no video preview. */ });
    return () => { current = false; };
  }, [requested, path, allowed]);
  return clip.preview_url ?? (path && path === allowed ? assetUrl(path) : "");
}
