import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { clipflow } from "../lib/bridge";
import { useClipPreview } from "../lib/useClipPreview";
import type { ClipMetadata } from "../lib/types";
import { clamp, formatBytes, formatTimecode } from "../lib/format";
import { cn } from "../utils/cn";
import { useCaptureDraft, useRestoredDraft } from "../lib/studioDraft";

type Thumb = "start" | "end" | "playhead" | null;

export interface TrimmerAction {
  type: "copy" | "save" | "discard" | "reveal";
}

interface Props {
  clip: ClipMetadata;
  flushMs?: number;
  busy?: boolean;
  /** Trim + save. Resolves once the backend stream-copy finishes. */
  onSaveTrimmed: (start: number, end: number) => Promise<void> | void;
  onCopy: () => Promise<void> | void;
  onReveal: () => Promise<void> | void;
  onOpenExternal: () => Promise<void> | void;
  onRename: (newName: string) => Promise<void> | void;
  /** Current frame → PNG data URL (hardware decode on native). */
  onSnapshot: (pngBase64: string) => Promise<void> | void;
  /** Cuts the clip in two at the playhead (two stream-copy trims). */
  onSplit: (splitSeconds: number) => Promise<void> | void;
  /** Exports the selection as an animated GIF (native; errors toast in App). */
  onExportGif: (start: number, end: number, width: number, fps: number) => Promise<void> | void;
  onDiscard: () => Promise<void> | void;
  onClose: () => void;
  /** Stars / unstars this clip (persisted in the local sidecar store). */
  onToggleFavorite: () => Promise<void> | void;
  /** Replaces this clip's custom tags. */
  onUpdateTags: (tags: string[]) => Promise<void> | void;
}

const HANDLE_W = 14;

interface TrimmerDraft {
  start: number;
  end: number;
  playhead: number;
  playing: boolean;
  muted: boolean;
  renaming: boolean;
  nameDraft: string;
  tagDraft: string;
  gifOpen: boolean;
  gifWidth: number;
  gifFps: number;
}

export default function ClipTrimmerModal({
  clip,
  flushMs,
  busy,
  onSaveTrimmed,
  onCopy,
  onReveal,
  onOpenExternal,
  onRename,
  onSnapshot,
  onSplit,
  onExportGif,
  onDiscard,
  onClose,
  onToggleFavorite,
  onUpdateTags,
}: Props) {
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const trackRef = useRef<HTMLDivElement | null>(null);
  const key = `trim:${clip.path}`;
  const previous = useRestoredDraft<TrimmerDraft>(key);

  const [duration, setDuration] = useState(Math.max(clip.duration_seconds, 0.1));
  const [start, setStart] = useState(previous?.start ?? 0);
  const [end, setEnd] = useState(previous?.end ?? Math.max(clip.duration_seconds, 0.1));
  const [playhead, setPlayhead] = useState(previous?.playhead ?? 0);
  const [playing, setPlaying] = useState(false);
  const [dragging, setDragging] = useState<Thumb>(null);
  const [muted, setMuted] = useState(previous?.muted ?? false);
  const [volume, setVolume] = useState(1);
  const [volOpen, setVolOpen] = useState(false);
  const [shareUrl, setShareUrl] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const statusTimerRef = useRef<number | null>(null);
  const setStatusTemp = useCallback((msg: string, ms = 3500) => {
    if (statusTimerRef.current !== null) window.clearTimeout(statusTimerRef.current);
    setStatus(msg);
    statusTimerRef.current = window.setTimeout(() => {
      setStatus(null);
      statusTimerRef.current = null;
    }, ms);
  }, []);
  const isBusy = Boolean(busy || working);
  const [renaming, setRenaming] = useState(previous?.renaming ?? false);
  const [nameDraft, setNameDraft] = useState(previous?.nameDraft ?? clip.file_name);
  const [tagDraft, setTagDraft] = useState(previous?.tagDraft ?? "");
  const [gifOpen, setGifOpen] = useState(previous?.gifOpen ?? false);
  const [gifWidth, setGifWidth] = useState(previous?.gifWidth ?? 480);
  const [gifFps, setGifFps] = useState(previous?.gifFps ?? 15);
  const [wavePeaks, setWavePeaks] = useState<number[] | null>(null);
  useCaptureDraft(key, (): TrimmerDraft => ({
    start, end, playhead: videoRef.current?.currentTime ?? playhead, playing, muted,
    renaming, nameDraft, tagDraft, gifOpen, gifWidth, gifFps,
  }));

  const src = useClipPreview(clip);
  const hasVideo = src.length > 0;

  useEffect(() => {
    if (videoRef.current) videoRef.current.volume = volume;
  }, [volume, src]);

  useEffect(() => {
    setWavePeaks(null);
    if (!clip.has_audio || !src) return;
    let cancelled = false;
    let closed = false;
    const ctrl = new AbortController();
    const ac = new AudioContext();
    const closeAc = () => {
      if (closed) return;
      closed = true;
      void ac.close();
    };
    (async () => {
      try {
        const res = await fetch(src, { signal: ctrl.signal });
        if (!res.ok || cancelled) return;
        const buf = await res.arrayBuffer();
        if (cancelled) return;
        const decoded = await ac.decodeAudioData(buf);
        if (cancelled) return;
        const ch0 = decoded.getChannelData(0);
        const ch1 = decoded.numberOfChannels > 1 ? decoded.getChannelData(1) : null;
        const bars = 120;
        const step = Math.max(1, Math.floor(ch0.length / bars));
        const raw: number[] = [];
        let max = 0.001;
        for (let i = 0; i < bars; i++) {
          const start = i * step;
          const end = Math.min(ch0.length, start + step);
          let peak = 0;
          for (let j = start; j < end; j += 4) {
            const v = ch1 ? Math.max(Math.abs(ch0[j]), Math.abs(ch1[j])) : Math.abs(ch0[j]);
            if (v > peak) peak = v;
          }
          if (peak > max) max = peak;
          raw.push(peak);
        }
        if (!cancelled) {
          setWavePeaks(raw.map((v) => v / max));
        }
      } catch {
        // Aborted or decode failed: leave placeholder flat line.
      } finally {
        closeAc();
      }
    })();
    return () => {
      cancelled = true;
      ctrl.abort();
      closeAc();
    };
  }, [clip.has_audio, src]);

  const commitRename = useCallback(() => {
    const next = nameDraft.trim();
    if (!next || next === clip.file_name) {
      setNameDraft(clip.file_name);
      setRenaming(false);
      return;
    }
    void run("Renaming…", async () => {
      try {
        await onRename(next);
      } finally {
        setRenaming(false);
      }
    });
  }, [nameDraft, clip.file_name, onRename]);

  const handleLoadedMetadata = useCallback(() => {
    const v = videoRef.current;
    if (!v) return;
    // Non-finalised WebM (browser simulation) reports Infinity; fall back to
    // the duration the engine reported.
    const d = Number.isFinite(v.duration) && v.duration > 0 ? v.duration : clip.duration_seconds;
    const safe = Math.max(d, 0.1);
    setDuration(safe);
    setEnd((prev) => (prev <= 0.11 || prev > safe ? safe : prev));
    if (previous) v.currentTime = clamp(previous.playhead, 0, safe);
  }, [clip.duration_seconds, previous]);

  // ------------------------------------------------------- playback loop
  useEffect(() => {
    const v = videoRef.current;
    if (!v) return;
    let raf = 0;
    const tick = () => {
      if (!videoRef.current) return;
      const t = videoRef.current.currentTime;
      setPlayhead(t);
      if (t >= end - 0.02) {
        videoRef.current.currentTime = start;
        if (!videoRef.current.paused) void videoRef.current.play().catch(() => undefined);
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [start, end, src]);

  const seek = useCallback((t: number) => {
    const v = videoRef.current;
    if (!v) return;
    try {
      v.currentTime = t;
    } catch {
      /* seeking a streaming blob can throw before it is seekable */
    }
    setPlayhead(t);
  }, []);

  const togglePlay = useCallback(() => {
    const v = videoRef.current;
    if (!v) return;
    if (v.paused) {
      if (v.currentTime < start || v.currentTime > end) v.currentTime = start;
      void v.play().then(() => setPlaying(true)).catch(() => setPlaying(false));
    } else {
      v.pause();
      setPlaying(false);
    }
  }, [start, end]);

  // ------------------------------------------------------- thumb dragging
  const positionFromEvent = useCallback(
    (clientX: number) => {
      const rect = trackRef.current?.getBoundingClientRect();
      if (!rect) return 0;
      const ratio = clamp((clientX - rect.left) / rect.width, 0, 1);
      return ratio * duration;
    },
    [duration],
  );

  useEffect(() => {
    if (!dragging) return;
    const move = (e: PointerEvent) => {
      const t = positionFromEvent(e.clientX);
      if (dragging === "start") {
        const next = clamp(t, 0, end - 0.2);
        setStart(next);
        seek(next);
      } else if (dragging === "end") {
        const next = clamp(t, start + 0.2, duration);
        setEnd(next);
        seek(Math.max(start, next - 0.15));
      } else {
        seek(clamp(t, start, end));
      }
    };
    const up = () => setDragging(null);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [dragging, positionFromEvent, start, end, duration, seek]);

  // ------------------------------------------------------------- shortcuts
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // Never hijack keys while the rename input (or any other field) is focused.
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (volOpen || gifOpen) {
          setVolOpen(false);
          setGifOpen(false);
        } else {
          onClose();
        }
      } else if (e.code === "Space") {
        e.preventDefault();
        togglePlay();
      } else if (e.key === "i" || e.key === "I") {
        setStart(clamp(playhead, 0, Math.max(0, end - 0.2)));
      } else if (e.key === "o" || e.key === "O") {
        setEnd(clamp(playhead, Math.min(duration, start + 0.2), duration));
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        seek(clamp(playhead - (e.shiftKey ? 1 : 1 / 60), start, end));
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        seek(clamp(playhead + (e.shiftKey ? 1 : 1 / 60), start, end));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, togglePlay, playhead, start, end, duration, seek, volOpen, gifOpen]);

  const selectionSeconds = Math.max(end - start, 0);
  const estimatedBytes = useMemo(
    () =>
      clip.duration_seconds > 0
        ? Math.round(clip.size_bytes * (selectionSeconds / clip.duration_seconds))
        : clip.size_bytes,
    [clip.size_bytes, clip.duration_seconds, selectionSeconds],
  );

  const pct = (t: number) => `${clamp((t / duration) * 100, 0, 100)}%`;

  const run = async (label: string, fn: () => Promise<void> | void) => {
    setWorking(true);
    setStatus(label);
    let failed = false;
    try {
      await fn();
    } catch (e) {
      failed = true;
      const msg = e instanceof Error ? e.message : String(e);
      setStatusTemp(msg || "Action failed", 5000);
    } finally {
      setWorking(false);
      if (!failed) setStatus(null);
    }
  };

  /** Grabs the current frame (hardware decode on native; canvas in browser). */
  const takeSnapshot = () => {
    const v = videoRef.current;
    if (!v) return;
    void run("Capturing frame…", () =>
      clipflow
        .extractFramePng(clip.path, playhead, 0)
        .then((png) => onSnapshot(png)),
    );
  };

  // Ticks every ~1/10 of the timeline.
  const ticks = useMemo(() => {
    const count = 10;
    return Array.from({ length: count + 1 }, (_, i) => (duration * i) / count);
  }, [duration]);

  return (
    // The overlay scrolls (instead of the app behind it) so the trimmer stays
    // reachable on short windows — App locks the gallery scroll while open.
    <div className="fixed inset-0 z-50 overflow-y-auto p-3">
      <div
        className="animate-fade fixed inset-0 bg-[#04050c]/85 backdrop-blur-md"
        onClick={onClose}
      />

      <div className="relative flex min-h-full items-center justify-center">
        <div className="animate-pop panel relative z-10 flex w-full max-w-3xl flex-col overflow-hidden border border-white/12 bg-[#17191F]/95 shadow-[0_32px_90px_-20px_rgba(0,0,0,0.9)]">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-white/[0.08] px-4 py-2">
          <div className="flex items-center gap-3">
            <span className="h-2.5 w-2.5 rounded-full bg-fuchsia-400 shadow-[0_0_14px_#ff4fd8]" />
            <div>
              <div className="font-mono text-[11px] font-semibold tracking-[0.24em] text-fuchsia-200">
                QUICK TRIM
              </div>
              {renaming ? (
                <input
                  name="clip-rename"
                  autoFocus
                  value={nameDraft}
                  onChange={(e) => setNameDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      commitRename();
                    } else if (e.key === "Escape") {
                      setNameDraft(clip.file_name);
                      setRenaming(false);
                    }
                  }}
                  onBlur={commitRename}
                  className="mt-0.5 w-full max-w-[42ch] rounded border border-cyan-300/50 bg-black/50 px-1.5 py-0.5 font-mono text-[11px] text-cyan-100 outline-none"
                  spellCheck={false}
                />
              ) : (
                <button
                  onClick={() => {
                    setNameDraft(clip.file_name);
                    setRenaming(true);
                  }}
                  title="Rename clip"
                  className="group mt-0.5 max-w-[46ch] truncate font-mono text-[11px] text-slate-500 transition hover:text-cyan-200"
                >
                  {clip.file_name}
                  <span className="ml-2 text-[9px] tracking-[0.14em] text-slate-700 transition group-hover:text-cyan-300">
                    RENAME ↵
                  </span>
                </button>
              )}
            </div>
          </div>
          <div className="flex items-center gap-3">
            {typeof flushMs === "number" && (
              <span className="rounded-full border border-lime-400/30 bg-lime-400/10 px-2.5 py-1 font-mono text-[10px] tracking-[0.14em] text-lime-200">
                FLUSHED IN {flushMs.toFixed(1)} MS
              </span>
            )}
            <button
              onClick={() => void onToggleFavorite()}
              title={clip.favorite ? "Remove from favourites" : "Add to favourites"}
              className={cn(
                "no-drag grid h-7 w-7 place-items-center rounded-md border text-[13px] transition",
                clip.favorite
                  ? "border-amber-300/60 bg-amber-400/15 text-amber-200"
                  : "border-white/10 text-slate-400 hover:border-amber-300/50 hover:text-amber-200",
              )}
            >
              {clip.favorite ? "★" : "☆"}
            </button>
            <button
              onClick={onClose}
              className="no-drag grid h-7 w-7 place-items-center rounded-md border border-white/10 text-slate-400 transition hover:border-rose-400/40 hover:text-rose-300"
              aria-label="Close trimmer"
            >
              ✕
            </button>
          </div>
        </div>

        {/* Tags editor */}
        <div className="flex flex-wrap items-center gap-1.5 border-b border-white/[0.06] bg-black/20 px-4 py-1.5">
          <span className="font-mono text-[9px] tracking-[0.18em] text-slate-600">TAGS</span>
          {clip.tags.map((t) => (
            <span
              key={t}
              className="group flex items-center gap-1 rounded-full border border-fuchsia-300/30 bg-fuchsia-500/10 px-2.5 py-0.5 font-mono text-[10px] text-fuchsia-100"
            >
              #{t}
              <button
                onClick={() => void onUpdateTags(clip.tags.filter((x) => x !== t))}
                title={`Remove tag ${t}`}
                className="text-fuchsia-300/50 transition hover:text-rose-300"
              >
                ✕
              </button>
            </span>
          ))}
          <input
            value={tagDraft}
            onChange={(e) => setTagDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter") return;
              e.preventDefault();
              const tag = tagDraft.trim();
              if (!tag || clip.tags.includes(tag)) {
                setTagDraft("");
                return;
              }
              void onUpdateTags([...clip.tags, tag]);
              setTagDraft("");
            }}
            placeholder="+ add tag…"
            spellCheck={false}
            className="w-28 rounded-full border border-white/10 bg-black/40 px-2.5 py-0.5 font-mono text-[10px] text-slate-200 outline-none transition placeholder:text-slate-600 focus:border-fuchsia-300/50"
          />
        </div>

        {/* Player — capped height so timeline + toolbars always fit on screen */}
        <div className="relative h-[min(44vh,420px)] w-full bg-black">
          {hasVideo ? (
            <video
              ref={videoRef}
              src={src}
              className="h-full w-full object-contain"
              onLoadedMetadata={handleLoadedMetadata}
              onPlay={() => setPlaying(true)}
              onPause={() => setPlaying(false)}
              onClick={togglePlay}
              muted={muted}
              playsInline
              autoPlay={previous?.playing ?? true}
              loop={false}
            />
          ) : (
            <div className="grid h-full w-full place-items-center text-center">
              <div>
                <div className="font-mono text-sm text-slate-400">NO PREVIEW STREAM</div>
                <div className="mt-1 font-mono text-[11px] text-slate-600">{clip.path}</div>
              </div>
            </div>
          )}

          {/* Overlay HUD */}
          <div className="pointer-events-none absolute inset-x-0 top-0 flex items-center justify-between p-3 font-mono text-[10px] tracking-[0.14em] text-slate-300">
            <span className="rounded bg-black/55 px-2 py-1">
              {clip.width}×{clip.height} · {clip.fps} FPS · {clip.has_audio ? "AAC 48 kHz" : "NO AUDIO"}
            </span>
            <span className="rounded bg-black/55 px-2 py-1">{formatBytes(clip.size_bytes)}</span>
          </div>

          <button
            onClick={togglePlay}
            className={cn(
              "absolute inset-0 grid place-items-center transition",
              playing ? "opacity-0 hover:opacity-100" : "opacity-100",
            )}
          >
            <span className="grid h-14 w-14 place-items-center rounded-full border border-cyan-300/50 bg-black/55 text-xl text-cyan-200 backdrop-blur">
              {playing ? "❚❚" : "▶"}
            </span>
          </button>
        </div>

        {/* Timeline */}
        <div className="space-y-3 px-5 pt-4">
          <div className="flex items-center justify-between font-mono text-[10px] uppercase tracking-[0.18em] text-slate-500">
            <span>
              in <span className="text-cyan-300">{formatTimecode(start)}</span>
            </span>
            <span className="text-slate-400">
              selection{" "}
              <span className="text-lime-300">{formatTimecode(selectionSeconds)}</span> ·{" "}
              <span className="text-slate-300">~{formatBytes(estimatedBytes)}</span>
            </span>
            <span>
              out <span className="text-fuchsia-300">{formatTimecode(end)}</span>
            </span>
          </div>

          <div
            ref={trackRef}
            className="relative h-16 cursor-pointer select-none rounded-xl border border-white/8 bg-black/45"
            onPointerDown={(e) => {
              const t = positionFromEvent(e.clientX);
              setDragging("playhead");
              seek(clamp(t, start, end));
            }}
          >
            {/* Real decoded audio waveform (120 peak bars) */}
            <div className="pointer-events-none absolute inset-0 flex items-end gap-[2px] overflow-hidden px-1 pb-1">
              {wavePeaks
                ? wavePeaks.map((p, i) => (
                    <span
                      key={i}
                      className="flex-1 bg-gradient-to-t from-violet-500/55 to-cyan-300/65"
                      style={{ height: `${Math.max(4, Math.min(94, p * 92))}%` }}
                    />
                  ))
                : Array.from({ length: 120 }).map((_, i) => (
                    <span
                      key={i}
                      className="flex-1 bg-white/10"
                      style={{ height: clip.has_audio ? "6%" : "2%" }}
                    />
                  ))}
            </div>

            {/* Dimmed outside-selection regions */}
            <div
              className="pointer-events-none absolute inset-y-0 left-0 rounded-l-xl bg-[#05060d]/78"
              style={{ width: pct(start) }}
            />
            <div
              className="pointer-events-none absolute inset-y-0 right-0 rounded-r-xl bg-[#05060d]/78"
              style={{ width: `${clamp(((duration - end) / duration) * 100, 0, 100)}%` }}
            />

            {/* Selection band */}
            <div
              className="pointer-events-none absolute inset-y-0 border-y-2 border-cyan-300/70 bg-cyan-400/10"
              style={{ left: pct(start), width: pct(end - start) }}
            />

            {/* Ticks */}
            <div className="pointer-events-none absolute inset-x-0 bottom-0 flex justify-between px-1 font-mono text-[8px] text-slate-600">
              {ticks.map((t, i) => (
                <span key={i}>{t.toFixed(0)}s</span>
              ))}
            </div>

            {/* Playhead */}
            <div
              className="pointer-events-none absolute inset-y-0 w-px bg-white shadow-[0_0_10px_#fff]"
              style={{ left: pct(playhead) }}
            />

            {/* Thumbs */}
            <button
              onPointerDown={(e) => {
                e.stopPropagation();
                setDragging("start");
              }}
              className="absolute top-0 h-full cursor-ew-resize rounded-l-md border border-cyan-300/80 bg-cyan-400/25 backdrop-blur-sm transition hover:bg-cyan-400/45"
              style={{ left: `calc(${pct(start)} - ${HANDLE_W / 2}px)`, width: HANDLE_W }}
              aria-label="Trim start"
            >
              <span className="mx-auto block h-6 w-px bg-cyan-100" />
            </button>
            <button
              onPointerDown={(e) => {
                e.stopPropagation();
                setDragging("end");
              }}
              className="absolute top-0 h-full cursor-ew-resize rounded-r-md border border-fuchsia-300/80 bg-fuchsia-400/25 backdrop-blur-sm transition hover:bg-fuchsia-400/45"
              style={{ left: `calc(${pct(end)} - ${HANDLE_W / 2}px)`, width: HANDLE_W }}
              aria-label="Trim end"
            >
              <span className="mx-auto block h-6 w-px bg-fuchsia-100" />
            </button>
          </div>

          {/* Micro controls — compact icons */}
          <div className="flex flex-wrap items-center justify-between gap-2 font-mono text-[10px] text-slate-500">
            <div className="flex flex-wrap items-center gap-1">
              <button
                onClick={() => setStart(clamp(playhead, 0, end - 0.2))}
                title="Set In (I)"
                aria-label="Set In"
                className="no-drag grid h-7 w-7 place-items-center border border-white/10 bg-white/[0.03] text-cyan-200 transition hover:border-cyan-300/60 hover:bg-cyan-400/15"
              >
                <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="2">
                  <path d="M9 4H5v16h4" />
                  <path d="M13 12h7M16 9l-3 3 3 3" />
                </svg>
              </button>
              <button
                onClick={() => setEnd(clamp(playhead, start + 0.2, duration))}
                title="Set Out (O)"
                aria-label="Set Out"
                className="no-drag grid h-7 w-7 place-items-center border border-white/10 bg-white/[0.03] text-fuchsia-200 transition hover:border-fuchsia-300/60 hover:bg-fuchsia-500/15"
              >
                <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="2">
                  <path d="M15 4h4v16h-4" />
                  <path d="M11 12H4M8 9l3 3-3 3" />
                </svg>
              </button>
              <div className="mx-0.5 h-4 w-px bg-white/10" />
              {[5, 10, 15, 30].map((s) => (
                <button
                  key={s}
                  onClick={() => {
                    const nextStart = clamp(duration - s, 0, Math.max(duration - 0.2, 0));
                    setStart(nextStart);
                    setEnd(duration);
                    seek(nextStart);
                  }}
                  title={`Select last ${s}s`}
                  className="h-7 border border-white/10 bg-white/[0.02] px-2 text-[9px] tracking-[0.1em] text-slate-300 transition hover:border-violet-400/50 hover:text-violet-100"
                >
                  {s}s
                </button>
              ))}
              <button
                onClick={() => {
                  setStart(0);
                  setEnd(duration);
                  seek(0);
                }}
                title="Reset selection"
                aria-label="Reset selection"
                className="no-drag grid h-7 w-7 place-items-center border border-white/10 bg-white/[0.02] text-slate-400 transition hover:border-white/30 hover:text-white"
              >
                <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.9">
                  <path d="M3 12a9 9 0 1 0 3-6.7L3 8" />
                  <path d="M3 3v5h5" />
                </svg>
              </button>
            </div>
            <div className="relative flex items-center gap-2">
              <button
                onClick={() => setVolOpen((o) => !o)}
                title={`Volume ${muted ? "muted" : `${Math.round(volume * 100)}%`} (click to adjust)`}
                aria-label="Volume"
                className={cn(
                  "no-drag grid h-7 w-7 place-items-center border transition",
                  muted || volume === 0
                    ? "border-rose-400/50 bg-rose-500/15 text-rose-200"
                    : "border-white/10 bg-white/[0.02] text-slate-300 hover:border-violet-400/50 hover:text-white",
                )}
              >
                {muted || volume === 0 ? (
                  <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <path d="M4 9v6h4l5 4V5L8 9H4z" />
                    <path d="M16 9l5 6M21 9l-5 6" />
                  </svg>
                ) : (
                  <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <path d="M4 9v6h4l5 4V5L8 9H4z" />
                    <path d="M16.5 8.5a5 5 0 0 1 0 7" />
                  </svg>
                )}
              </button>
              {volOpen && (
                <div className="no-drag absolute bottom-full right-0 z-30 mb-1.5 flex w-44 items-center gap-2 border border-white/12 bg-[#17191F] px-2.5 py-2 shadow-2xl">
                  <button
                    type="button"
                    onClick={() => setMuted((m) => !m)}
                    title={muted ? "Unmute" : "Mute"}
                    className="font-mono text-[9px] text-slate-400 hover:text-white"
                  >
                    {muted ? "OFF" : "ON"}
                  </button>
                  <input
                    type="range"
                    min={0}
                    max={1}
                    step={0.02}
                    value={muted ? 0 : volume}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      setVolume(v);
                      if (v > 0 && muted) setMuted(false);
                      if (v === 0) setMuted(true);
                    }}
                    className="cf-range flex-1"
                  />
                  <span className="w-8 text-right font-mono text-[9px] text-slate-300">
                    {muted ? 0 : Math.round(volume * 100)}%
                  </span>
                </div>
              )}
              <span className="hidden text-[9px] text-slate-600 sm:inline">SPACE · ←/→ · ESC</span>
            </div>
          </div>
        </div>

        {/* Share link result popup bar */}
        {shareUrl && (
          <div className="mx-4 mt-2 flex items-center justify-between gap-2 border border-violet-400/50 bg-violet-500/12 px-3 py-2 font-mono text-[10px]">
            <span className="shrink-0 text-violet-300">LINK (24H)</span>
            <input
              readOnly
              value={shareUrl}
              onFocus={(e) => e.currentTarget.select()}
              className="min-w-0 flex-1 border border-white/10 bg-black/40 px-2 py-1 text-slate-100 outline-none"
            />
            <button
              type="button"
              onClick={() => {
                void navigator.clipboard?.writeText(shareUrl);
                setStatus("Link copied!");
                window.setTimeout(() => setStatus(null), 2000);
              }}
              className="shrink-0 border border-violet-400/50 bg-violet-500/25 px-2.5 py-1 text-violet-100 hover:bg-violet-500/35"
            >
              COPY
            </button>
            <button
              type="button"
              onClick={() => setShareUrl(null)}
              className="shrink-0 px-1 text-slate-400 hover:text-white"
            >
              ✕
            </button>
          </div>
        )}

        {/* Actions: Red Delete (left) · Utility icons (middle) · Purple SAVE & SAVE & SHARE (right) */}
        <div className="mt-2 flex items-center justify-between gap-3 border-t border-white/[0.08] bg-[#14161B]/90 px-4 py-2.5">
          <div className="flex min-w-0 items-center gap-2">
            <button
              onClick={() => run("Deleting…", onDiscard)}
              disabled={busy}
              title="Delete clip"
              aria-label="Delete clip"
              className="no-drag grid h-9 w-9 shrink-0 place-items-center border border-rose-500/50 bg-rose-500/15 text-rose-200 transition hover:border-rose-400 hover:bg-rose-500/25 disabled:opacity-35"
            >
              <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7">
                <path d="M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6M10 11v6M14 11v6" />
              </svg>
            </button>
            <div className="hidden min-w-0 truncate font-mono text-[10px] tracking-[0.12em] text-slate-500 sm:block">
              {status ? (
                <span className="text-violet-300">{status}</span>
              ) : (
                <>KEYFRAME SAFE</>
              )}
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {/* Utility icons */}
            <button
              onClick={() => run("Splitting at playhead…", () => onSplit(playhead))}
              disabled={busy || playhead < 0.2 || playhead > duration - 0.2}
              title="Split at playhead"
              aria-label="Split at playhead"
              className="no-drag grid h-9 w-9 place-items-center border border-white/10 bg-white/[0.03] text-amber-200 transition hover:border-amber-300/60 hover:bg-amber-400/15 disabled:opacity-35"
            >
              <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7">
                <circle cx="6" cy="6" r="3" />
                <circle cx="6" cy="18" r="3" />
                <path d="M20 4L8.12 15.88M14.47 14.48L20 20M8.12 8.12L12 12" />
              </svg>
            </button>

            <div className="mx-1 h-5 w-px bg-white/10" />

            {/* Utilities & Share */}
            <button
              onClick={() => run("Opening folder…", onReveal)}
              disabled={busy}
              title="Open folder"
              aria-label="Open folder"
              className="no-drag grid h-9 w-9 place-items-center border border-white/10 bg-white/[0.03] text-slate-300 transition hover:border-white/30 hover:text-white disabled:opacity-35"
            >
              <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7">
                <path d="M3 6h7l2 2h9v10H3V6z" />
              </svg>
            </button>
            <button
              onClick={() => run("Opening in player…", onOpenExternal)}
              disabled={busy}
              title="Play in external player"
              aria-label="Play in external player"
              className="no-drag grid h-9 w-9 place-items-center border border-white/10 bg-white/[0.03] text-slate-300 transition hover:border-white/30 hover:text-white disabled:opacity-35"
            >
              <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7">
                <path d="M7 5l12 7-12 7V5z" />
              </svg>
            </button>
            <button
              onClick={takeSnapshot}
              disabled={busy}
              title="Save PNG snapshot"
              aria-label="Save PNG snapshot"
              className="no-drag grid h-9 w-9 place-items-center border border-white/10 bg-white/[0.03] text-slate-300 transition hover:border-amber-300/50 hover:text-amber-200 disabled:opacity-35"
            >
              <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7">
                <path d="M4 7h4l2-2h4l2 2h4v12H4V7z" />
                <circle cx="12" cy="13" r="3" />
              </svg>
            </button>
            <div className="relative">
              <button
                onClick={() => setGifOpen((v) => !v)}
                disabled={busy}
                title="Export GIF"
                aria-label="Export GIF"
                className={cn(
                  "no-drag grid h-9 w-9 place-items-center border transition disabled:opacity-35",
                  gifOpen
                    ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                    : "border-white/10 bg-white/[0.03] text-slate-300 hover:border-violet-400/50 hover:text-violet-200",
                )}
              >
                <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7">
                  <rect x="3" y="5" width="18" height="14" />
                  <path d="M7 5v14M17 5v14M3 10h4M17 10h4M3 14h4M17 14h4" />
                </svg>
              </button>
              {gifOpen && (
                <div className="animate-pop absolute bottom-full right-0 z-20 mb-2 w-60 border border-white/12 bg-[#17191F] p-3 shadow-2xl">
                  <div className="font-mono text-[9px] tracking-[0.2em] text-slate-400">
                    EXPORT GIF
                  </div>
                  <div className="mt-2.5">
                    <div className="font-mono text-[9px] tracking-[0.14em] text-slate-500">
                      WIDTH
                    </div>
                    <div className="mt-1 flex gap-1">
                      {[320, 480, 720].map((w) => (
                        <button
                          key={w}
                          onClick={() => setGifWidth(w)}
                          className={cn(
                            "flex-1 border px-1 py-1 font-mono text-[10px] transition",
                            gifWidth === w
                              ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                              : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                          )}
                        >
                          {w}
                        </button>
                      ))}
                    </div>
                  </div>
                  <div className="mt-2">
                    <div className="font-mono text-[9px] tracking-[0.14em] text-slate-500">FPS</div>
                    <div className="mt-1 flex gap-1">
                      {[10, 15, 20].map((f) => (
                        <button
                          key={f}
                          onClick={() => setGifFps(f)}
                          className={cn(
                            "flex-1 border px-1 py-1 font-mono text-[10px] transition",
                            gifFps === f
                              ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                              : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                          )}
                        >
                          {f}
                        </button>
                      ))}
                    </div>
                  </div>
                  <button
                    onClick={() => {
                      setGifOpen(false);
                      void run(
                        "Exporting GIF…",
                        () => onExportGif(start, end, gifWidth, gifFps),
                      );
                    }}
                    disabled={selectionSeconds < 0.2}
                    className="mt-3 w-full border border-violet-400/50 bg-violet-500/20 px-3 py-1.5 font-mono text-[11px] font-semibold tracking-[0.14em] text-violet-100 transition hover:bg-violet-500/30 disabled:opacity-40"
                  >
                    EXPORT {selectionSeconds.toFixed(1)}s → GIF
                  </button>
                </div>
              )}
            </div>
            <button
              onClick={() => run("Copying video…", onCopy)}
              disabled={busy}
              title="Copy video"
              aria-label="Copy video"
              className="no-drag grid h-9 w-9 place-items-center border border-white/10 bg-white/[0.03] text-slate-200 transition hover:border-violet-400/60 hover:bg-violet-500/15 hover:text-violet-100 disabled:opacity-35"
            >
              <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.7">
                <rect x="9" y="9" width="11" height="11" />
                <path d="M5 15H4V4h11v1" />
              </svg>
            </button>
            <div className="mx-1 h-5 w-px bg-white/10" />

            {/* Primary Purple Save & Save+Share */}
            <button
              onClick={() => run("Saving trimmed…", () => onSaveTrimmed(start, end))}
              disabled={busy || selectionSeconds < 0.2}
              title="Save trimmed copy"
              className="no-drag flex h-9 items-center gap-1.5 border border-violet-400/50 bg-violet-500/20 px-3 font-mono text-[10px] font-semibold tracking-[0.14em] text-violet-100 transition hover:border-violet-300 hover:bg-violet-500/30 disabled:opacity-35"
            >
              SAVE
            </button>
            <button
              onClick={() => {
                const inv =
                  (window as unknown as {
                    __TAURI__?: {
                      core?: { invoke?: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T> };
                    };
                    __TAURI_INTERNALS__?: {
                      invoke?: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
                    };
                  }).__TAURI__?.core?.invoke ??
                  (window as unknown as {
                    __TAURI_INTERNALS__?: {
                      invoke?: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
                    };
                  }).__TAURI_INTERNALS__?.invoke;
                if (!inv) {
                  setStatusTemp("Share requires desktop app");
                  return;
                }
                void (async () => {
                  setWorking(true);
                  try {
                    const isTrimmed = start > 0.05 || end < duration - 0.05;
                    let uploadPath = clip.path;
                    if (isTrimmed) {
                      setStatus("Trimming selection…");
                      const res = await inv<{ path: string }>("trim_clip", {
                        sourcePath: clip.path,
                        startTime: start,
                        endTime: end,
                        overwrite: false,
                      });
                      uploadPath = res.path;
                    }
                    setStatus("Uploading 24h link…");
                    const url = await inv<string>("upload_temp_link", {
                      path: uploadPath,
                      expiry: "24h",
                    });
                    setShareUrl(url);
                    await navigator.clipboard?.writeText(url).catch(() => undefined);
                    setStatusTemp("Link ready & copied!", 4500);
                  } catch (e) {
                    const msg = e instanceof Error ? e.message : String(e);
                    setStatusTemp(msg || "Upload failed", 6000);
                  } finally {
                    setWorking(false);
                  }
                })();
              }}
              disabled={isBusy || selectionSeconds < 0.2}
              title="Trim (if selected), upload 24h link (up to 1 GB) & copy URL"
              className="no-drag flex h-9 items-center gap-1.5 border border-violet-400/70 bg-violet-600/35 px-3 font-mono text-[10px] font-semibold tracking-[0.14em] text-white transition hover:border-violet-300 hover:bg-violet-500/45 disabled:opacity-35"
            >
              <svg viewBox="0 0 24 24" className="h-3.5 w-3.5" fill="none" stroke="currentColor" strokeWidth="1.9">
                <path d="M10 13a5 5 0 0 0 7.07 0l2.83-2.83a5 5 0 0 0-7.07-7.07L11.4 4.5" />
                <path d="M14 11a5 5 0 0 0-7.07 0l-2.83 2.83a5 5 0 1 0 7.07 7.07l1.4-1.4" />
              </svg>
              <span>SAVE & SHARE</span>
            </button>
          </div>
        </div>
        </div>
      </div>
    </div>
  );
}
