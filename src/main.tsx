import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@fontsource/geist-mono/400.css";
import "@fontsource/geist-mono/500.css";
import "@fontsource/geist-mono/600.css";
import "@fontsource/geist-mono/700.css";
import "./index.css";
import App from "./App";
import { isTauri } from "./lib/bridge";

async function mount() {
  if (isTauri() && !new URLSearchParams(location.search).has("hud")) {
    try {
      window.__clipflowResume = (await window.__TAURI__!.core.invoke<Record<string, unknown> | null>("get_studio_draft")) ?? undefined;
    } catch {
      // A missing draft starts a fresh Studio session.
    }
  }
  createRoot(document.getElementById("root")!).render(<StrictMode><App /></StrictMode>);
}

void mount();
