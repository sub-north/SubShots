import { memo, useEffect, useState } from "react";
import { clipflow } from "../lib/bridge";
import type { AppSettings, ClipMetadata, EngineStats } from "../lib/types";
import { cn } from "../utils/cn";
import { formatDuration } from "../lib/format";

const miniThumbCache = new Map<string, string>();

const MiniClipTile = memo(function MiniClipTile({
  clip,
  onSelect,
}: {
  clip: ClipMetadata;
  onSelect: (clip: ClipMetadata) => void;
}) {
  const [thumb, setThumb] = useState<string | null>(
    () => clip.thumbnail ?? miniThumbCache.get(clip.path) ?? null,
  );

  useEffect(() => {
    if (clip.thumbnail) {
      setThumb(clip.thumbnail);
      return;
    }
    const cached = miniThumbCache.get(clip.path);
    if (cached) {
      setThumb(cached);
      return;
    }
    let alive = true;
    void clipflow
      .getClipThumbnail(clip.path, 1)
      .then((t) => {
        if (!alive || !t) return;
        miniThumbCache.set(clip.path, t);
        setThumb(t);
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [clip.path, clip.thumbnail]);

  return (
    <button
      type="button"
      onClick={() => onSelect(clip)}
      title={clip.title || clip.file_name}
      className="group overflow-hidden border border-white/[0.06] bg-black/30 text-left transition hover:border-violet-400/50"
    >
      <div className="relative aspect-video w-full overflow-hidden bg-[#14161B]">
        {thumb ? (
          <img
            src={thumb}
            alt={clip.title || clip.file_name}
            loading="lazy"
            className="h-full w-full object-cover transition-transform duration-200 group-hover:scale-[1.03]"
          />
        ) : (
          <div className="grid h-full w-full place-items-center font-mono text-[8px] text-slate-600">
            ·
          </div>
        )}
        <span className="absolute bottom-1 right-1 bg-black/75 px-1 py-0.5 font-mono text-[8px] leading-none text-slate-100">
          {formatDuration(clip.duration_seconds)}
        </span>
      </div>
      <div className="truncate px-1.5 py-1 font-mono text-[9.5px] text-slate-300 group-hover:text-white">
        {clip.title || clip.file_name}
      </div>
    </button>
  );
});

const REPLAY_STOPS = [15, 30, 60, 120, 180, 360, 480, 600] as const;
type ReplayStop = (typeof REPLAY_STOPS)[number];

function formatStop(sec: number): string {
  return sec >= 60 ? `${sec / 60}m` : `${sec}s`;
}

interface Props {
  stats: EngineStats;
  settings: AppSettings;
  clips: ClipMetadata[];
  replaySlice: number;
  busy: boolean;
  onReplaySlice: (sec: ReplayStop) => void;
  onSave: (sec: number) => void;
  onToggleArm: () => void;
  onToggleMic: () => void;
  onOpenFolder: () => void;
  onSelectClip: (clip: ClipMetadata) => void;
  onExpand: () => void;
  onOpenHotkeys: () => void;
}

export default function MiniView({
  stats,
  settings,
  clips,
  replaySlice,
  busy,
  onReplaySlice,
  onSave,
  onToggleArm,
  onToggleMic,
  onOpenFolder,
  onSelectClip,
  onExpand,
  onOpenHotkeys,
}: Props) {
  const [query, setQuery] = useState("");
  const [favsOnly, setFavsOnly] = useState(false);
  const armed = stats.state === "buffering" || stats.state === "flushing";
  const pct =
    settings.bufferSeconds > 0
      ? Math.min(1, stats.buffered_seconds / settings.bufferSeconds)
      : 0;
  const r = 20;
  const circ = 2 * Math.PI * r;
  const dash = circ * (1 - pct);
  const stopIdx = Math.max(0, REPLAY_STOPS.indexOf(replaySlice as (typeof REPLAY_STOPS)[number]));
  const needle = query.trim().toLowerCase();
  const visibleClips = clips.filter((c) => {
    if (favsOnly && !c.favorite) return false;
    if (!needle) return true;
    const hay = `${c.title || ""} ${c.file_name} ${c.game || ""}`.toLowerCase();
    return hay.includes(needle);
  });

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden px-3 pb-3 pt-1">
      {/* Compact status & dial row */}
      <div className="flex items-center justify-between gap-2 border border-white/[0.08] bg-[#212227]/90 px-3 py-2.5">
        <div className="flex items-center gap-2.5">
          <div className="relative grid h-12 w-12 shrink-0 place-items-center">
            <svg viewBox="0 0 48 48" className="h-12 w-12 -rotate-90">
              <circle
                cx="24"
                cy="24"
                r={r}
                fill="none"
                stroke="rgba(255,255,255,0.08)"
                strokeWidth="3.5"
              />
              <circle
                cx="24"
                cy="24"
                r={r}
                fill="none"
                stroke={armed ? "#a78bfa" : "#475569"}
                strokeWidth="3.5"
                strokeDasharray={circ}
                strokeDashoffset={dash}
                strokeLinecap="round"
              />
            </svg>
            <span className="absolute font-mono text-[10px] font-semibold text-white">
              {formatDuration(stats.buffered_seconds)}
            </span>
          </div>

          <div className="min-w-0">
            <div className="flex items-center gap-1.5">
              <span
                className={cn(
                  "h-1.5 w-1.5 rounded-full",
                  armed ? "bg-lime-400 shadow-[0_0_6px_#a3e635]" : "bg-slate-600",
                )}
              />
              <span className="font-mono text-[10px] font-semibold tracking-[0.14em] text-slate-200">
                {armed ? "LIVE" : "IDLE"}
              </span>
              <span className="font-mono text-[9px] text-slate-500">
                / {formatStop(settings.bufferSeconds)}
              </span>
            </div>
            <div className="mt-1 flex items-center gap-2 font-mono text-[9px] text-slate-400">
              <span>{Math.round(stats.process_rss_bytes / (1024 * 1024))} MB</span>
              <span className="text-slate-600">·</span>
              <span>{stats.capture_fps.toFixed(0)} FPS</span>
            </div>
          </div>
        </div>

        <button
          type="button"
          onClick={onToggleArm}
          className={cn(
            "shrink-0 border px-2.5 py-1.5 font-mono text-[9px] font-semibold tracking-[0.14em] transition",
            armed
              ? "border-rose-400/40 bg-rose-500/15 text-rose-200 hover:bg-rose-500/25"
              : "border-lime-400/40 bg-lime-500/15 text-lime-200 hover:bg-lime-500/25",
          )}
        >
          {armed ? "STOP" : "ARM"}
        </button>
      </div>

      {/* Icon-driven quick strip: audio, mic, hotkey, folder */}
      <div className="grid grid-cols-4 gap-1.5">
        <div
          title={settings.captureSystemAudio ? "System audio on" : "System audio off"}
          className={cn(
            "flex h-8 items-center justify-center gap-1 border font-mono text-[9px]",
            settings.captureSystemAudio
              ? "border-lime-400/30 bg-lime-400/10 text-lime-200"
              : "border-white/10 bg-white/[0.03] text-slate-500",
          )}
        >
          <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.8">
            <path d="M11 5L6 9H2v6h4l5 4V5z" />
            {settings.captureSystemAudio && <path d="M15.5 8.5a5 5 0 0 1 0 7" />}
          </svg>
          <span>SYS</span>
        </div>

        <button
          type="button"
          onClick={onToggleMic}
          title={settings.captureMicrophone ? "Mute mic" : "Unmute mic"}
          className={cn(
            "flex h-8 items-center justify-center gap-1 border font-mono text-[9px] transition",
            settings.captureMicrophone
              ? "border-violet-400/50 bg-violet-500/20 text-violet-100 hover:bg-violet-500/30"
              : "border-white/10 bg-white/[0.03] text-slate-500 hover:border-white/25 hover:text-slate-200",
          )}
        >
          <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.8">
            <rect x="9" y="3" width="6" height="11" rx="3" />
            <path d="M5 10a7 7 0 0 0 14 0M12 17v4" />
            {!settings.captureMicrophone && <path d="M4 4l16 16" />}
          </svg>
          <span>MIC</span>
        </button>

        <button
          type="button"
          onClick={onOpenHotkeys}
          title={`Hotkey: ${settings.hotkeySave} (click to edit)`}
          className="flex h-8 items-center justify-center gap-1 border border-white/10 bg-white/[0.03] px-1 font-mono text-[9px] text-slate-300 transition hover:border-violet-400/50 hover:text-white"
        >
          <svg viewBox="0 0 24 24" className="h-3.5 w-3.5 shrink-0" fill="none" stroke="currentColor" strokeWidth="1.8">
            <rect x="2" y="6" width="20" height="12" rx="2" />
            <path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M8 14h8" />
          </svg>
          <span>KEYS</span>
        </button>

        <button
          type="button"
          onClick={onOpenFolder}
          title="Open clips folder"
          className="flex h-8 items-center justify-center gap-1 border border-white/10 bg-white/[0.03] font-mono text-[9px] text-slate-300 transition hover:border-violet-400/50 hover:text-white"
        >
          <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.8">
            <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z" />
          </svg>
          <span>DIR</span>
        </button>
      </div>

      {/* Clean Save button + magnetic slider */}
      <div className="border border-white/[0.08] bg-[#212227]/90 p-2.5">
        <button
          type="button"
          onClick={() => onSave(replaySlice)}
          disabled={!armed || busy}
          className={cn(
            "flex w-full items-center justify-between border border-violet-400/50 bg-violet-500/22 px-3 py-2.5 font-mono transition",
            armed && !busy
              ? "hover:border-violet-300/80 hover:bg-violet-500/32"
              : "cursor-not-allowed opacity-45",
          )}
        >
          <span className="flex items-center gap-2 text-[12px] font-semibold tracking-[0.14em] text-white">
            <span
              className={cn(
                "h-2 w-2 rounded-full",
                armed
                  ? "animate-[pulse_2.4s_ease-in-out_infinite] will-change-[opacity] bg-violet-400 shadow-[0_0_8px_#a78bfa]"
                  : "bg-slate-600",
              )}
            />
            SAVE LAST {formatStop(replaySlice).toUpperCase()}
          </span>
          <kbd className="border border-white/15 bg-black/40 px-1.5 py-0.5 text-[9px] tracking-[0.1em] text-slate-200">
            {settings.hotkeySave}
          </kbd>
        </button>

        <div className="mt-2.5 px-0.5">
          <div className="relative flex items-center">
            <div className="pointer-events-none absolute inset-x-0 h-[2px] bg-white/10" />
            <div
              className="pointer-events-none absolute left-0 h-[2px] bg-gradient-to-r from-violet-500 to-fuchsia-400 transition-[width] duration-150 ease-out"
              style={{ width: `${(stopIdx / (REPLAY_STOPS.length - 1)) * 100}%` }}
            />
            <div className="pointer-events-none absolute inset-x-0 flex justify-between">
              {REPLAY_STOPS.map((s) => (
                <span
                  key={s}
                  className={cn(
                    "h-2 w-2 border transition",
                    s === replaySlice
                      ? "scale-125 border-violet-200 bg-violet-400 shadow-[0_0_8px_rgba(167,139,250,0.9)]"
                      : "border-white/20 bg-[#17191F]",
                  )}
                />
              ))}
            </div>
            <input
              type="range"
              min={0}
              max={REPLAY_STOPS.length - 1}
              step={1}
              value={stopIdx}
              onChange={(e) => onReplaySlice(REPLAY_STOPS[Number(e.target.value)])}
              aria-label="Replay duration"
              className="no-drag relative z-10 h-5 w-full cursor-pointer opacity-0"
            />
          </div>
          <div className="mt-1 flex justify-between font-mono text-[8px] tracking-[0.04em]">
            {REPLAY_STOPS.map((s) => (
              <button
                key={s}
                type="button"
                onClick={() => onReplaySlice(s)}
                className={cn(
                  "transition",
                  replaySlice === s
                    ? "font-semibold text-violet-200"
                    : "text-slate-500 hover:text-slate-300",
                )}
              >
                {formatStop(s)}
              </button>
            ))}
          </div>
        </div>
      </div>

      {/* Compact clip list (Sub MCP Manager row style) */}
      <div className="flex min-h-0 flex-1 flex-col border border-white/[0.08] bg-[#212227]/90">
        <div className="flex items-center justify-between gap-2 border-b border-white/[0.06] px-2.5 py-1.5">
          <span className="shrink-0 font-mono text-[9px] font-semibold tracking-[0.14em] text-slate-400">
            CLIPS · {visibleClips.length}
          </span>
          <div className="flex min-w-0 flex-1 items-center gap-1">
            <div className="relative min-w-0 flex-1">
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Filter…"
                className="w-full border border-white/10 bg-black/35 px-1.5 py-0.5 pr-4 font-mono text-[9.5px] text-slate-200 outline-none placeholder:text-slate-600 focus:border-violet-400/50"
              />
              {query && (
                <button
                  type="button"
                  onClick={() => setQuery("")}
                  title="Clear filter"
                  className="absolute right-1 top-1/2 -translate-y-1/2 font-mono text-[9px] text-slate-500 hover:text-slate-200"
                >
                  ×
                </button>
              )}
            </div>
            <button
              type="button"
              onClick={() => setFavsOnly((v) => !v)}
              title="Favorites only"
              className={cn(
                "grid h-5 w-5 shrink-0 place-items-center border text-[10px] transition",
                favsOnly
                  ? "border-amber-400/50 bg-amber-400/15 text-amber-200"
                  : "border-white/10 bg-black/25 text-slate-500 hover:border-white/25 hover:text-slate-200",
              )}
            >
              ★
            </button>
          </div>
          <button
            type="button"
            onClick={onExpand}
            className="shrink-0 font-mono text-[9px] tracking-[0.12em] text-violet-300 transition hover:text-violet-100"
          >
            FULL ↗
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-1.5">
          {visibleClips.length === 0 ? (
            <div className="py-6 text-center font-mono text-[10px] text-slate-500">
              {clips.length === 0 ? "No clips yet" : "No matches"}
            </div>
          ) : (
            <div className="grid grid-cols-2 gap-1.5">
              {visibleClips.slice(0, 24).map((clip) => (
                <MiniClipTile key={clip.path} clip={clip} onSelect={onSelectClip} />
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
