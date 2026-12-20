import { useEffect, useRef, useState } from "react";
import brandStamp from "../assets/subbrand.png";
import { clipflow } from "../lib/bridge";
import type { CaptureProfile } from "../lib/types";
import { cn } from "../utils/cn";

interface Props {
  armed: boolean;
  native: boolean;
  version: string;
  miniMode?: boolean;
  onToggleMini?: () => void;
  profiles?: CaptureProfile[];
  activeProfileId?: string | null;
  busy?: boolean;
  onSelectProfile?: (id: string) => void;
  onManageProfiles?: () => void;
  onOpenSettings?: () => void;
}

export default function TitleBar({
  armed,
  native,
  version,
  miniMode = false,
  onToggleMini,
  profiles = [],
  activeProfileId,
  busy,
  onSelectProfile,
  onManageProfiles,
  onOpenSettings,
}: Props) {
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!menuOpen) return;
    const onDown = (e: PointerEvent) => {
      if (!menuRef.current?.contains(e.target as Node)) setMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    window.addEventListener("pointerdown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("pointerdown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [menuOpen]);

  const activeProfile = profiles.find((p) => p.id === activeProfileId);

  return (
    <header
      className="drag-region relative z-20 flex h-10 shrink-0 items-center justify-between bg-transparent px-3"
      onPointerDown={(e) => {
        if (e.button !== 0 || (e.target as HTMLElement).closest(".no-drag")) return;
        void clipflow.startDragging();
      }}
    >
      <div className="flex items-center gap-2">
        <img
          src={brandStamp}
          alt="Sub Shots"
          className="h-6 w-6 object-contain drop-shadow-[0_0_12px_rgba(139,92,246,0.75)]"
        />
        <span className="font-mono text-[11px] font-semibold tracking-[0.22em] text-violet-100">
          {miniMode ? "SUB SHOTS" : "SUB SHOTS"}
        </span>
        {!miniMode && (
          <>
            <span className="font-mono text-[10px] tracking-[0.14em] text-slate-600">
              v{version}
            </span>
            <span
              className={cn(
                "border px-2 py-0.5 font-mono text-[9px] tracking-[0.16em]",
                armed
                  ? "border-lime-400/40 bg-lime-400/10 text-lime-300"
                  : "border-white/10 bg-white/5 text-slate-500",
              )}
            >
              {armed ? "● BUFFER LIVE" : "○ IDLE"}
            </span>
          </>
        )}
        {!native && !miniMode && (
          <span className="border border-amber-400/30 bg-amber-400/10 px-2 py-0.5 font-mono text-[9px] tracking-[0.16em] text-amber-200">
            WEB PREVIEW · SIMULATED ENGINE
          </span>
        )}
      </div>

      <div className="no-drag flex items-center gap-1">
        {!miniMode && profiles.length > 0 && onSelectProfile && (
          <div ref={menuRef} className="relative mr-1 hidden sm:block">
            <button
              type="button"
              disabled={busy}
              onClick={() => setMenuOpen((o) => !o)}
              title="Switch active capture profile"
              className={cn(
                "flex h-7 items-center gap-2 border px-2.5 font-mono text-[9px] tracking-[0.14em] transition disabled:opacity-50",
                menuOpen
                  ? "border-violet-400/60 bg-violet-500/15 text-violet-100"
                  : "border-white/10 bg-[#14161B] text-slate-200 hover:border-violet-400/50 hover:text-white",
              )}
            >
              <span>{activeProfile ? activeProfile.name.toUpperCase() : "CUSTOM"}</span>
              <svg
                viewBox="0 0 24 24"
                className={cn("h-3 w-3 text-slate-400 transition-transform", menuOpen && "rotate-180")}
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
              >
                <path d="M6 9l6 6 6-6" />
              </svg>
            </button>

            {menuOpen && (
              <div className="absolute right-0 top-[calc(100%+4px)] z-[80] min-w-[180px] border border-white/12 bg-[#17191F] p-1 shadow-[0_18px_40px_-10px_rgba(0,0,0,0.85)]">
                {profiles.map((p) => {
                  const isActive = activeProfile?.id === p.id;
                  return (
                    <button
                      key={p.id}
                      type="button"
                      onClick={() => {
                        setMenuOpen(false);
                        onSelectProfile(p.id);
                      }}
                      className={cn(
                        "flex w-full items-center justify-between gap-3 px-2.5 py-1.5 text-left font-mono text-[10px] tracking-[0.12em] transition",
                        isActive
                          ? "bg-violet-500/20 text-violet-100"
                          : "text-slate-300 hover:bg-white/[0.06] hover:text-white",
                      )}
                    >
                      <span className="truncate">{p.name.toUpperCase()}</span>
                      {isActive && <span className="text-[9px] text-violet-300">●</span>}
                    </button>
                  );
                })}
                {onManageProfiles && (
                  <>
                    <div className="my-1 border-t border-white/[0.08]" />
                    <button
                      type="button"
                      onClick={() => {
                        setMenuOpen(false);
                        onManageProfiles();
                      }}
                      className="flex w-full items-center gap-1.5 px-2.5 py-1.5 text-left font-mono text-[9px] tracking-[0.12em] text-violet-300 transition hover:bg-violet-500/15 hover:text-violet-100"
                    >
                      <span>MANAGE PROFILES…</span>
                    </button>
                  </>
                )}
              </div>
            )}
          </div>
        )}
        {onOpenSettings && (
          <button
            onClick={onOpenSettings}
            className={cn(
              "flex h-7 items-center gap-1.5 border border-white/10 bg-white/[0.04] font-mono text-[9px] tracking-[0.14em] text-slate-200 transition hover:border-violet-400/50 hover:bg-violet-500/15 hover:text-white",
              miniMode ? "w-7 justify-center px-0" : "px-2.5",
            )}
            title="Open Settings"
          >
            <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.8">
              <circle cx="12" cy="12" r="3" />
              <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.66.08 1.21.5 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
            </svg>
            {!miniMode && <span>SETTINGS</span>}
          </button>
        )}
        {onToggleMini && (
          <button
            onClick={onToggleMini}
            className={cn(
              "flex h-7 items-center gap-1.5 border border-violet-400/35 bg-violet-500/12 font-mono text-[9px] tracking-[0.14em] text-violet-200 transition hover:border-violet-300/70 hover:bg-violet-500/22",
              miniMode ? "w-7 justify-center px-0" : "px-2.5",
            )}
            title={miniMode ? "Expand to full window" : "Switch to compact taskbar popup"}
          >
            {miniMode ? (
              <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.9">
                <path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7" />
              </svg>
            ) : (
              <>
                <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.9">
                  <path d="M4 14h6v6M20 10h-6V4M14 10l7-7M10 14l-7 7" />
                </svg>
                <span>MINI</span>
              </>
            )}
          </button>
        )}
        <button
          onClick={() => void clipflow.hideToTray()}
          className="grid h-7 w-7 place-items-center text-slate-400 transition hover:bg-white/5 hover:text-slate-100"
          title="Minimize to tray"
        >
          —
        </button>
        {!miniMode && (
          <button
            onClick={() => void clipflow.toggleMaximize()}
            className="grid h-7 w-7 place-items-center text-slate-400 transition hover:bg-white/5 hover:text-slate-100"
            title="Maximize"
          >
            ▢
          </button>
        )}
        <button
          onClick={() => void clipflow.hideToTray()}
          className="grid h-7 w-7 place-items-center text-rose-400/80 transition hover:bg-rose-500/20 hover:text-rose-200"
          title="Hide to tray (keeps recording)"
        >
          ✕
        </button>
      </div>
    </header>
  );
}
