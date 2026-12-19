import { useEffect, useMemo, useRef } from "react";
import type { EngineStats } from "../lib/types";
import { VENDOR_ACCENT, VENDOR_LABEL } from "../lib/types";
import { formatBytes, formatDuration } from "../lib/format";
import { cn } from "../utils/cn";

interface Props {
  stats: EngineStats;
  hotkey: string;
  hotkey2?: string;
  onOpenHotkeys?: () => void;
  busy?: boolean;
  /** Adaptive capture (ECO) status, when active. */
  eco?: { active: boolean; reason: "battery" | "ram" | "off" } | null;
  gameOnly?: boolean;
  onToggleGameOnly?: () => void;
  micEnabled?: boolean;
  onToggleMic?: () => void;
  onToggle: () => void;
  onSave: () => void;
}

const STATE_META: Record<
  EngineStats["state"],
  { label: string; tone: string; dot: string }
> = {
  idle: { label: "BUFFER DISARMED", tone: "text-slate-400", dot: "bg-slate-500" },
  starting: { label: "SPINNING UP", tone: "text-cyan-300", dot: "bg-cyan-400" },
  buffering: { label: "RECORDING BUFFER", tone: "text-lime-300", dot: "bg-lime-400" },
  flushing: { label: "FLUSHING TO DISK", tone: "text-amber-300", dot: "bg-amber-400" },
  recovering: { label: "GPU DEVICE RESET", tone: "text-amber-300", dot: "bg-amber-400" },
  error: { label: "ENGINE FAULT", tone: "text-rose-300", dot: "bg-rose-500" },
};

/** Rolling sparkline of per-frame encode cost. */
function EncodeSparkline({ value, accent }: { value: number; accent: string }) {
  const ref = useRef<HTMLCanvasElement | null>(null);
  const history = useRef<number[]>([]);

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    history.current.push(value);
    if (history.current.length > 72) history.current.shift();

    const dpr = window.devicePixelRatio || 1;
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    canvas.width = w * dpr;
    canvas.height = h * dpr;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const data = history.current;
    const max = Math.max(2.5, ...data) * 1.15;
    ctx.beginPath();
    data.forEach((v, i) => {
      const x = (i / Math.max(data.length - 1, 1)) * w;
      const y = h - (v / max) * h;
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    });
    ctx.strokeStyle = accent;
    ctx.lineWidth = 1.5;
    ctx.shadowColor = accent;
    ctx.shadowBlur = 8;
    ctx.stroke();

    ctx.lineTo(w, h);
    ctx.lineTo(0, h);
    ctx.closePath();
    ctx.shadowBlur = 0;
    const grad = ctx.createLinearGradient(0, 0, 0, h);
    grad.addColorStop(0, `${accent}44`);
    grad.addColorStop(1, `${accent}00`);
    ctx.fillStyle = grad;
    ctx.fill();
  }, [value, accent]);

  return <canvas ref={ref} className="h-6 w-full" />;
}

function MiniMetric({
  label,
  value,
  sub,
  accent,
}: {
  label: string;
  value: string;
  sub?: string;
  accent?: string;
}) {
  return (
    <div className="border border-white/5 bg-black/25 px-2 py-1.5">
      <div className="font-mono text-[9px] uppercase tracking-[0.14em] text-slate-500">
        {label}
      </div>
      <div
        className="mt-0.5 font-mono text-[13px] leading-none font-semibold"
        style={{ color: accent ?? "#e6ecff" }}
      >
        {value}
      </div>
      {sub && <div className="mt-0.5 font-mono text-[9px] text-slate-500">{sub}</div>}
    </div>
  );
}

export default function BufferStatusCard({
  stats,
  hotkey,
  hotkey2 = "",
  onOpenHotkeys,
  busy,
  eco,
  gameOnly = false,
  onToggleGameOnly,
  micEnabled,
  onToggleMic,
  onToggle,
  onSave: _onSave,
}: Props) {
  const meta = STATE_META[stats.state];
  const accent = VENDOR_ACCENT[stats.encoder.vendor] ?? "#5eeaff";
  const armed = stats.state === "buffering" || stats.state === "flushing";

  const fill = useMemo(
    () => Math.min(1, stats.buffered_seconds / Math.max(stats.buffer_seconds, 1)),
    [stats.buffered_seconds, stats.buffer_seconds],
  );

  const radius = 26;
  const circumference = 2 * Math.PI * radius;

  return (
    <section className="relative flex h-full min-w-0 flex-col gap-2.5 overflow-hidden p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className={cn("h-2 w-2 shrink-0 rounded-full", meta.dot, armed && "animate-rec")} />
          <div className="min-w-0">
            <div className={cn("font-mono text-[12px] font-semibold tracking-[0.2em]", meta.tone)}>
              {meta.label}
            </div>
            {stats.privacy_active ? (
              <div className="font-mono text-[10px] text-amber-300/90">
                PRIVACY PAUSED — no game focused · buffer empty
              </div>
            ) : (
              <div className="font-mono text-[10px] text-slate-500">
                {stats.width || 0}×{stats.height || 0} · {stats.target_fps} fps target ·{" "}
                {stats.capture_fps.toFixed(0)} fps actual
              </div>
            )}
          </div>
        </div>
        <div className="flex items-center gap-1.5">
          {eco?.active && (
            <span
              title="Adaptive capture: the buffer is shrunk while the machine is under pressure"
              className="border border-lime-400/40 bg-lime-400/10 px-2 py-1 font-mono text-[9px] font-semibold tracking-[0.12em] text-lime-200"
            >
              ECO {eco.reason === "battery" ? "BATTERY" : "RAM"}
            </span>
          )}
          <button
            onClick={onToggle}
            disabled={busy}
            className={cn(
              "no-drag border px-3 py-1.5 font-mono text-[10px] font-semibold tracking-[0.14em] transition",
              armed
                ? "border-rose-400/40 bg-rose-500/10 text-rose-200 hover:bg-rose-500/20"
                : "border-lime-400/40 bg-lime-400/10 text-lime-200 hover:bg-lime-400/20",
              busy && "cursor-wait opacity-60",
            )}
          >
            {armed ? "DISARM" : "ARM BUFFER"}
          </button>
        </div>
      </div>

      <div className="grid min-w-0 gap-2.5 lg:grid-cols-[auto_minmax(0,1fr)]">
        {/* Compact rolling buffer dial */}
        <div className="flex flex-col items-center gap-1.5">
          <div className="relative grid h-[68px] w-[68px] shrink-0 place-items-center">
            <svg className="absolute inset-0 -rotate-90" viewBox="0 0 64 64">
              <circle cx="32" cy="32" r={radius} fill="none" stroke="rgba(255,255,255,0.1)" strokeWidth="6" />
              <circle
                cx="32"
                cy="32"
                r={radius}
                fill="none"
                stroke="url(#bufferGrad)"
                strokeWidth="6"
                strokeDasharray={circumference}
                strokeDashoffset={circumference * (1 - fill)}
                style={{ transition: "stroke-dashoffset 220ms linear" }}
              />
              <defs>
                <linearGradient id="bufferGrad" x1="0" y1="0" x2="1" y2="1">
                  <stop offset="0%" stopColor="#8b5cf6" />
                  <stop offset="60%" stopColor="#a78bfa" />
                  <stop offset="100%" stopColor="#c084fc" />
                </linearGradient>
              </defs>
            </svg>
            <div className="text-center">
              <div className="font-mono text-[15px] font-bold leading-none text-white">
                {formatDuration(stats.buffered_seconds)}
              </div>
              <div className="mt-0.5 font-mono text-[8px] tracking-[0.12em] text-slate-500">
                OF {stats.buffer_seconds}s
              </div>
            </div>
          </div>
          <div className="text-center font-mono text-[9px] leading-tight text-slate-500">
            <div className="text-[10px] text-slate-300">{formatBytes(stats.ring_bytes)}</div>
            <div>in RAM</div>
            <div className="mt-1 text-slate-600">RING {stats.ring_frames}</div>
          </div>
          {onToggleGameOnly && (
            <button
              onClick={onToggleGameOnly}
              title={
                gameOnly
                  ? "Game only — pauses when desktop/Sub Shots is focused (click to record desktop)"
                  : "Recording desktop + games (click to switch to Game Only)"
              }
              className="no-drag mt-0.5 flex items-center gap-1.5 border border-white/10 bg-black/30 px-2 py-0.5 font-mono text-[8px] tracking-[0.14em] transition hover:border-white/25"
            >
              <span
                className={cn(
                  "h-1.5 w-1.5 shrink-0 transition",
                  !armed
                    ? "bg-slate-600"
                    : gameOnly
                      ? stats.privacy_active
                        ? "bg-amber-400 shadow-[0_0_6px_rgba(251,191,36,0.9)]"
                        : "bg-violet-400 shadow-[0_0_6px_rgba(167,139,250,0.9)]"
                      : "bg-lime-400 shadow-[0_0_8px_rgba(163,230,53,0.95)]",
                )}
              />
              <span
                className={cn(
                  !armed
                    ? "text-slate-500"
                    : gameOnly
                      ? "text-violet-200"
                      : "text-slate-200",
                )}
              >
                {gameOnly ? "GAME" : "DESKTOP"}
              </span>
            </button>
          )}
        </div>

        {/* Encoder + telemetry */}
        <div className="min-w-0 space-y-2">
          <div className="border border-white/5 bg-black/25 px-2.5 py-1.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-1.5">
                <span
                  className="h-1.5 w-1.5 shrink-0"
                  style={{ background: accent, boxShadow: `0 0 10px ${accent}` }}
                />
                <span
                  className="font-mono text-[10px] font-semibold tracking-[0.12em]"
                  style={{ color: accent }}
                >
                  {VENDOR_LABEL[stats.encoder.vendor]}
                </span>
                <span className="border border-white/10 px-1 py-0.5 font-mono text-[8px] tracking-widest text-slate-400">
                  {stats.encoder.hardware ? "GPU" : "CPU"} · {stats.encoder.codec}
                </span>
                <span className="truncate font-mono text-[9px] text-slate-500">
                  {stats.encoder.friendly_name}
                </span>
              </div>
              <span className="shrink-0 font-mono text-[9px] text-slate-500">
                {stats.encoder.adapter_name}
              </span>
            </div>
            <EncodeSparkline value={stats.encode_ms_avg} accent={accent} />
            <div className="flex items-center justify-between font-mono text-[9px] text-slate-500">
              <span>encode cost / frame</span>
              <span style={{ color: accent }}>{stats.encode_ms_avg.toFixed(2)} ms</span>
            </div>
          </div>

          <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
            <MiniMetric
              label="RAM"
              value={formatBytes(stats.process_rss_bytes, 0)}
              sub={stats.state === "idle" ? "idle footprint" : "engine + ring"}
              accent="#76ff9c"
            />
            <MiniMetric
              label="GPU submit"
              value={`${stats.gpu_submit_ms_avg.toFixed(2)} ms`}
              sub="DXGI acquire→blt"
              accent="#5eeaff"
            />
            <MiniMetric
              label="Dropped"
              value={String(stats.dropped_frames)}
              sub={`${stats.device_resets} device reset${stats.device_resets === 1 ? "" : "s"}`}
              accent={stats.dropped_frames > 0 ? "#ffc94f" : "#e6ecff"}
            />
            <button
              type="button"
              onClick={onOpenHotkeys}
              title="Open hotkey settings (3 bindable slots)"
              className="no-drag h-full w-full border border-white/5 bg-black/25 px-2.5 py-2 text-left transition hover:border-violet-400/50 hover:bg-violet-500/10"
            >
              <div className="font-mono text-[9px] tracking-[0.14em] text-slate-500">
                HOTKEYS
              </div>
              <div className="mt-0.5 truncate font-mono text-[14px] font-semibold tracking-tight text-violet-300">
                {hotkey.toUpperCase()}
              </div>
              <div className="mt-0.5 truncate font-mono text-[9px] text-slate-500">
                {hotkey2 ? `+${hotkey2.toUpperCase()} · edit` : "click to configure"}
              </div>
            </button>
          </div>

          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[9px]">
            <span
              className={cn(
                "border px-1.5 py-0.5 tracking-[0.12em]",
                stats.audio_system
                  ? "border-lime-400/30 bg-lime-400/10 text-lime-200"
                  : "border-white/10 bg-white/5 text-slate-500",
              )}
            >
              WASAPI LOOPBACK {stats.audio_system ? "ON" : "OFF"}
            </span>
            {onToggleMic ? (
              <button
                type="button"
                onClick={onToggleMic}
                title="Toggle microphone capture"
                className={cn(
                  "no-drag cursor-pointer border px-1.5 py-0.5 tracking-[0.12em] transition",
                  (micEnabled ?? stats.audio_mic)
                    ? "border-violet-400/50 bg-violet-500/20 text-violet-100 hover:bg-violet-500/30"
                    : "border-white/10 bg-white/5 text-slate-400 hover:border-white/25 hover:text-slate-200",
                )}
              >
                MIC {(micEnabled ?? stats.audio_mic) ? "ON" : "OFF"}
              </button>
            ) : (
              <span
                className={cn(
                  "border px-1.5 py-0.5 tracking-[0.12em]",
                  stats.audio_mic
                    ? "border-fuchsia-400/30 bg-fuchsia-500/10 text-fuchsia-200"
                    : "border-white/10 bg-white/5 text-slate-500",
                )}
              >
                MIC {stats.audio_mic ? "ON" : "OFF"}
              </span>
            )}
            <span className="border border-white/10 bg-white/5 px-1.5 py-0.5 tracking-[0.12em] text-slate-400">
              A/V DRIFT {stats.audio_drift_ms.toFixed(2)} MS
            </span>
            <span className="border border-white/10 bg-white/5 px-1.5 py-0.5 tracking-[0.12em] text-slate-400">
              UPTIME {formatDuration(stats.uptime_seconds)}
            </span>
          </div>
        </div>
      </div>

      {stats.last_error && (
        <div className="border border-rose-500/30 bg-rose-500/10 px-2.5 py-1.5 font-mono text-[10px] text-rose-200">
          {stats.last_error}
        </div>
      )}
    </section>
  );
}
