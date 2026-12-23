import { useEffect, useRef, useState, type ReactNode } from "react";
import { clipflow } from "../lib/bridge";
import { formatBytes } from "../lib/format";
import type {
  AppSettings,
  EngineStats,
  MonitorInfo,
  PowerState,
  UpdateProgress,
} from "../lib/types";
import { cn } from "../utils/cn";
import { Row, Toggle } from "./ui";

export type BackdropMode = "micaDark" | "tabbedDark" | "none";

export type SettingsCategoryId =
  | "capture"
  | "audio"
  | "profiles"
  | "appearance"
  | "workflow"
  | "storage"
  | "performance"
  | "pipeline"
  | "stats"
  | "system";

interface CategoryDef {
  id: SettingsCategoryId;
  label: string;
  desc: string;
  icon: ReactNode;
}

const CATEGORIES: CategoryDef[] = [
  {
    id: "capture",
    label: "Capture",
    desc: "Rolling buffer, frame rate, codec, bitrate & display source.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <rect x="3" y="5" width="14" height="14" />
        <path d="M17 10l4-2.5v9L17 14" />
      </svg>
    ),
  },
  {
    id: "audio",
    label: "Audio",
    desc: "System loopback, microphone capture & live mix volume sliders.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <path d="M4 9v6h4l5 4V5L8 9H4z" />
        <path d="M16.5 8.5a5 5 0 010 7M19 6a8.5 8.5 0 010 12" />
      </svg>
    ),
  },
  {
    id: "profiles",
    label: "Profiles",
    desc: "Save capture presets, edit them & map profiles to games automatically.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <path d="M4 6h7v6H4zM13 6h7v4h-7zM13 12h7v6h-7zM4 14h7v4H4z" />
      </svg>
    ),
  },
  {
    id: "appearance",
    label: "Appearance",
    desc: "Window material, transparency backdrop & visual style.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <rect x="3" y="4" width="18" height="16" />
        <path d="M3 9h18M9 9v11" />
      </svg>
    ),
  },
  {
    id: "workflow",
    label: "Hotkeys & Flow",
    desc: "Global shortcuts, privacy gating, HUD & launch behavior.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <path d="M4 6h16M4 12h10M4 18h16" />
        <circle cx="17" cy="12" r="2" />
      </svg>
    ),
  },
  {
    id: "storage",
    label: "Storage",
    desc: "Clip output directory & automatic retention cleanup.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <path d="M3 6h7l2 2h9v10H3V6z" />
      </svg>
    ),
  },
  {
    id: "performance",
    label: "Performance",
    desc: "Adaptive ECO throttling on battery or low free memory.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <path d="M13 2L4 14h7l-1 8 9-12h-7l1-8z" />
      </svg>
    ),
  },
  {
    id: "pipeline",
    label: "Pipeline",
    desc: "Live DXGI capture, video processor, hardware encoder & ring buffer.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <path d="M4 12h4l3-7 4 14 3-7h2" />
      </svg>
    ),
  },
  {
    id: "stats",
    label: "Stats",
    desc: "Clip library totals, storage breakdown & per-game stats.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <path d="M5 20V10M12 20V4M19 20v-7" />
      </svg>
    ),
  },
  {
    id: "system",
    label: "System & About",
    desc: "Version, signed updates, diagnostics & footprint.",
    icon: (
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.6">
        <circle cx="12" cy="12" r="9" />
        <path d="M12 8h.01M12 11v5" />
      </svg>
    ),
  },
];

const BUFFER_PRESETS = [15, 30, 60, 120, 180, 360, 480, 600];
const FPS_PRESETS = [30, 60, 120, 144];
const CLEANUP_PRESETS = [
  { days: 0, label: "OFF" },
  { days: 7, label: "7 D" },
  { days: 14, label: "14 D" },
  { days: 30, label: "30 D" },
  { days: 60, label: "60 D" },
];

function acceleratorFromEvent(e: KeyboardEvent): string | null {
  if (e.key === "Escape") return "__cancel__";
  const mods: string[] = [];
  if (e.ctrlKey) mods.push("Ctrl");
  if (e.altKey) mods.push("Alt");
  if (e.shiftKey) mods.push("Shift");
  if (e.metaKey) mods.push("Win");

  const key = e.key;
  if (["Control", "Alt", "Shift", "Meta", "CapsLock", "Tab"].includes(key)) return null;

  let token: string | null = null;
  if (/^Digit([0-9])$/.test(e.code)) token = e.code.slice(5);
  else if (/^Numpad([0-9])$/.test(e.code)) token = e.code.slice(6);
  else if (/^Key([A-Z])$/.test(e.code)) token = e.code.slice(3);
  else if (/^F([1-9]|1[0-9]|2[0-4])$/i.test(e.code)) token = e.code.toUpperCase();
  else if (/^[a-z0-9]$/i.test(key)) token = key.toUpperCase();
  else if (/^F([1-9]|1[0-9]|2[0-4])$/i.test(key)) token = key.toUpperCase();
  else if (key === " " || e.code === "Space") token = "Space";
  else return null;

  if (mods.length === 0) return null;
  return [...mods, token].join("+");
}

function HotkeyRecorder({
  value,
  recording,
  onStart,
}: {
  value: string;
  recording: boolean;
  onStart: () => void;
}) {
  const ref = useRef<HTMLButtonElement | null>(null);
  useEffect(() => {
    if (!recording) return;
    ref.current?.focus();
  }, [recording]);
  return (
    <button
      ref={ref}
      onClick={onStart}
      disabled={recording}
      title="Click, then press the new key combination"
      className={cn(
        "relative border px-3 py-1.5 font-mono text-[12px] tracking-[0.14em] transition",
        recording
          ? "animate-pulse border-lime-300/70 bg-lime-400/15 text-lime-100"
          : value === "UNBOUND"
            ? "border-white/10 bg-white/[0.03] text-slate-400 hover:border-violet-400/50 hover:text-slate-200"
            : "border-violet-400/40 bg-violet-500/15 text-violet-100 hover:border-violet-300/80 hover:bg-violet-500/25",
      )}
    >
      {recording ? (
        <>
          <span className="mr-1.5 inline-block h-1.5 w-1.5 animate-rec bg-lime-300 align-middle" />
          PRESS KEYS…
        </>
      ) : (
        <>{value.toUpperCase()}</>
      )}
    </button>
  );
}

interface Props {
  open: boolean;
  initialCategory?: SettingsCategoryId;
  onClose: () => void;
  onRerunOnboarding?: () => void;
  settings: AppSettings;
  stats: EngineStats;
  monitors: MonitorInfo[];
  version: string;
  power?: PowerState | null;
  backdropMode: BackdropMode;
  onBackdropChange: (mode: BackdropMode) => void;
  onChange: (patch: Partial<AppSettings>) => void;
  onRestartEngine: () => void;
  onOpenFolder: () => void;
  onChooseFolder: () => void;
  updateProgress?: UpdateProgress | null;
  onCheckForUpdates: () => void;
  onSimulateDeviceLoss: () => void;
  native: boolean;
  profilesSlot?: ReactNode;
  pipelineSlot?: ReactNode;
  statsSlot?: ReactNode;
}

export default function SettingsModal({
  open,
  initialCategory,
  onClose,
  onRerunOnboarding,
  settings,
  stats,
  monitors,
  version,
  power,
  backdropMode,
  onBackdropChange,
  onChange,
  onRestartEngine,
  onOpenFolder,
  onChooseFolder,
  updateProgress,
  onCheckForUpdates,
  onSimulateDeviceLoss,
  native,
  profilesSlot,
  pipelineSlot,
  statsSlot,
}: Props) {
  const [category, setCategory] = useState<SettingsCategoryId>(initialCategory ?? "capture");
  const [bitrate, setBitrate] = useState(settings.bitrateKbps);
  const [recording, setRecording] = useState<"save" | "save2" | "toggle" | null>(null);

  useEffect(() => {
    if (open && initialCategory) setCategory(initialCategory);
    if (!open) setRecording(null);
  }, [open, initialCategory]);

  useEffect(() => setBitrate(settings.bitrateKbps), [settings.bitrateKbps]);

  useEffect(() => {
    if (!open || recording) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, recording, onClose]);

  useEffect(() => {
    if (!recording) return;
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      const accel = acceleratorFromEvent(e);
      if (accel === "__cancel__") {
        setRecording(null);
        return;
      }
      if (!accel) return;
      const patch =
        recording === "save"
          ? { hotkeySave: accel }
          : recording === "save2"
            ? { hotkeySave2: accel }
            : { hotkeyToggle: accel };
      onChange(patch);
      setRecording(null);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [recording, onChange]);

  if (!open) return null;

  const activeCat = CATEGORIES.find((c) => c.id === category) ?? CATEGORIES[0];
  const projectedRam = ((settings.bufferSeconds * settings.bitrateKbps * 1000) / 8) * 1.6;

  return (
    <div
      className="no-drag fixed inset-0 z-[75] grid place-items-center bg-black/55 p-4 backdrop-blur-md"
      onPointerDown={(e) => {
        if (e.target === e.currentTarget && !recording) onClose();
      }}
      role="dialog"
      aria-modal="true"
      aria-label="Settings"
    >
      <div className="flex h-[min(700px,88vh)] w-[min(860px,94vw)] flex-col overflow-hidden border border-white/12 bg-[#17191F]/95 shadow-[0_32px_90px_-20px_rgba(0,0,0,0.9)] backdrop-blur-xl">
        {/* Top bar */}
        <div className="flex h-12 shrink-0 items-center justify-between border-b border-white/[0.08] bg-[#14161B] px-5">
          <div className="flex items-center gap-3">
            <span className="font-mono text-[12px] font-semibold tracking-[0.24em] text-slate-100">
              SETTINGS
            </span>
            <span className="font-mono text-[10px] tracking-[0.14em] text-slate-500">
              v{version}
            </span>
          </div>
          <button
            onClick={onClose}
            aria-label="Close settings"
            className="grid h-7 w-7 place-items-center border border-white/10 font-mono text-[12px] text-slate-400 transition hover:border-white/25 hover:bg-white/5 hover:text-white"
          >
            ✕
          </button>
        </div>

        {/* Body: sidebar + content */}
        <div className="flex min-h-0 flex-1">
          {/* Categories sidebar */}
          <aside className="flex w-52 shrink-0 flex-col border-r border-white/[0.08] bg-[#14161B]/80 p-2.5">
            <div className="space-y-0.5">
              {CATEGORIES.map((c) => {
                const active = c.id === category;
                return (
                  <button
                    key={c.id}
                    onClick={() => setCategory(c.id)}
                    className={cn(
                      "flex w-full items-center gap-2.5 border px-3 py-2 text-left font-mono text-[11px] tracking-[0.12em] transition",
                      active
                        ? "border-violet-400/40 bg-violet-500/15 text-violet-100"
                        : "border-transparent text-slate-400 hover:bg-white/[0.04] hover:text-slate-100",
                    )}
                  >
                    <span className={cn("shrink-0", active ? "text-violet-300" : "text-slate-500")}>
                      {c.icon}
                    </span>
                    <span className="truncate">{c.label.toUpperCase()}</span>
                  </button>
                );
              })}
            </div>
            <div className="mt-auto border-t border-white/[0.06] pt-2.5 px-2 font-mono text-[9px] leading-relaxed tracking-[0.1em] text-slate-600">
              ESC TO CLOSE
            </div>
          </aside>

          {/* Active category panel */}
          <div className="min-w-0 flex-1 overflow-y-auto p-6">
            <div className="mb-5 border-b border-white/[0.08] pb-3">
              <h2 className="font-mono text-[13px] font-semibold tracking-[0.2em] text-white">
                {activeCat.label.toUpperCase()}
              </h2>
              <p className="mt-1 text-[12px] text-slate-400">{activeCat.desc}</p>
            </div>

            {category === "capture" && (
              <div className="space-y-1">
                <Row label="Rolling buffer" hint="How much history lives in RAM at all times.">
                  <div className="flex gap-1.5">
                    {BUFFER_PRESETS.map((s) => (
                      <button
                        key={s}
                        onClick={() => onChange({ bufferSeconds: s })}
                        className={cn(
                          "border px-2.5 py-1 font-mono text-[11px] transition",
                          settings.bufferSeconds === s
                            ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                            : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                        )}
                      >
                        {s >= 60 ? `${s / 60}m` : `${s}s`}
                      </button>
                    ))}
                  </div>
                </Row>

                <Row label="Target frame rate" hint="Capture is frame-paced with sub-millisecond jitter.">
                  <div className="flex gap-1.5">
                    {FPS_PRESETS.map((f) => (
                      <button
                        key={f}
                        onClick={() => onChange({ targetFps: f })}
                        className={cn(
                          "border px-2.5 py-1 font-mono text-[11px] transition",
                          settings.targetFps === f
                            ? "border-lime-300/60 bg-lime-400/20 text-lime-100"
                            : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                        )}
                      >
                        {f}
                      </button>
                    ))}
                  </div>
                </Row>

                <Row
                  label="Video codec"
                  hint="H.265 saves ~35% space vs H.264. AV1 (RTX 40+ / RX 7000+ / Arc) is fastest & sharpest. Applies after restarting the engine."
                >
                  <div className="flex gap-1.5">
                    {(["h264", "hevc", "av1"] as const).map((c) => (
                      <button
                        key={c}
                        onClick={() => onChange({ codec: c })}
                        className={cn(
                          "border px-2.5 py-1 font-mono text-[11px] transition",
                          settings.codec === c
                            ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                            : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                        )}
                      >
                        {c === "h264" ? "H.264" : c === "hevc" ? "H.265 (HEVC)" : "AV1"}
                      </button>
                    ))}
                  </div>
                </Row>

                <Row
                  label={`Bitrate — ${(bitrate / 1000).toFixed(0)} Mb/s`}
                  hint={`Projected buffer ceiling ≈ ${formatBytes(projectedRam)} of RAM.`}
                >
                  <input
                    type="range"
                    className="cf-range w-48"
                    min={3000}
                    max={60000}
                    step={1000}
                    value={bitrate}
                    onChange={(e) => setBitrate(Number(e.target.value))}
                    onPointerUp={() => onChange({ bitrateKbps: bitrate })}
                    onKeyUp={() => onChange({ bitrateKbps: bitrate })}
                  />
                </Row>

                <Row label="Source display" hint="DXGI Desktop Duplication output.">
                  <select
                    value={settings.monitorIndex}
                    onChange={(e) => onChange({ monitorIndex: Number(e.target.value) })}
                    className="border border-white/10 bg-[#0F1116] px-2.5 py-1.5 font-mono text-[11px] text-slate-200 outline-none focus:border-violet-400/50"
                  >
                    {monitors.map((m) => (
                      <option key={m.index} value={m.index} className="bg-[#17191F]">
                        {m.name} · {m.width}×{m.height}
                        {m.primary ? " (primary)" : ""}
                      </option>
                    ))}
                  </select>
                </Row>

                <div className="pt-4">
                  <button
                    onClick={onRestartEngine}
                    className="border border-cyan-300/40 bg-cyan-400/10 px-4 py-2 font-mono text-[11px] font-semibold tracking-[0.16em] text-cyan-100 transition hover:bg-cyan-400/20"
                  >
                    APPLY & RESTART ENGINE
                  </button>
                </div>
              </div>
            )}

            {category === "audio" && (
              <div className="space-y-1">
                <Row
                  label="System audio (WASAPI loopback)"
                  hint="Captured on the same QPC clock as video."
                >
                  <Toggle
                    on={settings.captureSystemAudio}
                    onClick={() => onChange({ captureSystemAudio: !settings.captureSystemAudio })}
                  />
                </Row>

                <Row
                  label={`Game audio — ${settings.gameVolume}%`}
                  hint="System/loopback volume in the mix. Applies live, no restart."
                >
                  <div className="flex items-center gap-3">
                    <input
                      type="range"
                      className="cf-range w-48"
                      min={0}
                      max={100}
                      step={1}
                      value={settings.gameVolume}
                      onChange={(e) => onChange({ gameVolume: Number(e.target.value) })}
                    />
                    <span className="w-10 text-right font-mono text-[11px] text-slate-300">
                      {settings.gameVolume}%
                    </span>
                  </div>
                </Row>

                <div className="my-3 border-t border-white/[0.06]" />

                <Row label="Microphone" hint="Adds your voice to the mix.">
                  <Toggle
                    on={settings.captureMicrophone}
                    onClick={() => onChange({ captureMicrophone: !settings.captureMicrophone })}
                  />
                </Row>

                <Row
                  label={`Microphone — ${settings.micVolume}%`}
                  hint="Your voice volume in the mix. Applies live, no restart."
                >
                  <div className="flex items-center gap-3">
                    <input
                      type="range"
                      className="cf-range w-48"
                      min={0}
                      max={100}
                      step={1}
                      value={settings.micVolume}
                      onChange={(e) => onChange({ micVolume: Number(e.target.value) })}
                    />
                    <span className="w-10 text-right font-mono text-[11px] text-slate-300">
                      {settings.micVolume}%
                    </span>
                  </div>
                </Row>

                <div className="my-3 border-t border-white/[0.06]" />

                <Row
                  label="Play sound on save"
                  hint="A short shutter blip confirms Alt+C — generated locally."
                >
                  <Toggle
                    on={settings.playSaveSound}
                    onClick={() => onChange({ playSaveSound: !settings.playSaveSound })}
                  />
                </Row>
              </div>
            )}

            {category === "appearance" && (
              <div className="space-y-4">
                <div>
                  <div className="mb-2 font-mono text-[11px] tracking-[0.16em] text-slate-300">
                    WINDOW BACKDROP
                  </div>
                  <p className="mb-3 text-[12px] text-slate-500">
                    Native Windows 11 material applied live to the window frame. Saved automatically.
                  </p>
                  <div className="grid gap-2.5 sm:grid-cols-3">
                    {(
                      [
                        {
                          id: "micaDark" as const,
                          name: "MICA DARK",
                          desc: "Smooth native Windows 11 dark backdrop tinted by desktop wallpaper.",
                        },
                        {
                          id: "tabbedDark" as const,
                          name: "MICA ALT",
                          desc: "Stronger ambient pull matching tabbed apps and browsers.",
                        },
                        {
                          id: "none" as const,
                          name: "OPAQUE",
                          desc: "Solid deep charcoal (#181A1D) with zero transparency.",
                        },
                      ]
                    ).map((opt) => {
                      const active = backdropMode === opt.id;
                      return (
                        <button
                          key={opt.id}
                          onClick={() => onBackdropChange(opt.id)}
                          className={cn(
                            "border p-3.5 text-left transition",
                            active
                              ? "border-violet-400/60 bg-violet-500/15"
                              : "border-white/10 bg-black/20 hover:border-white/25",
                          )}
                        >
                          <div
                            className={cn(
                              "font-mono text-[11px] font-semibold tracking-[0.16em]",
                              active ? "text-violet-100" : "text-slate-200",
                            )}
                          >
                            {opt.name}
                          </div>
                          <p className="mt-1.5 text-[11px] leading-relaxed text-slate-400">
                            {opt.desc}
                          </p>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="space-y-1 border-t border-white/[0.06] pt-4">
                  <Row
                    label="Recording square"
                    hint="Tiny pulsing click-through square in the corner while recording (hidden from clips)."
                  >
                    <Toggle
                      on={settings.recDotEnabled}
                      onClick={() => onChange({ recDotEnabled: !settings.recDotEnabled })}
                    />
                  </Row>

                  {settings.recDotEnabled && (
                    <>
                      <Row
                        label="Square corner"
                        hint="Which corner of the primary display shows the square."
                      >
                        <div className="flex gap-1.5">
                          {(
                            [
                              { id: "top-left", label: "TL" },
                              { id: "top-right", label: "TR" },
                              { id: "bottom-left", label: "BL" },
                              { id: "bottom-right", label: "BR" },
                            ] as const
                          ).map((c) => (
                            <button
                              key={c.id}
                              type="button"
                              onClick={() => onChange({ recDotCorner: c.id })}
                              className={cn(
                                "border px-2.5 py-1 font-mono text-[10px] tracking-[0.12em] transition",
                                settings.recDotCorner === c.id
                                  ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                                  : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                              )}
                            >
                              {c.label}
                            </button>
                          ))}
                        </div>
                      </Row>

                      <Row
                        label="Square color"
                        hint="Pick a preset or choose any custom color."
                      >
                        <div className="flex items-center gap-1.5">
                          {["#a78bfa", "#e879f9", "#a3e635", "#ff3b4e", "#22d3ee", "#ffffff"].map((hex) => {
                            const active = (settings.recDotColor || "#a78bfa").toLowerCase() === hex;
                            return (
                              <button
                                key={hex}
                                type="button"
                                title={hex}
                                onClick={() => onChange({ recDotColor: hex })}
                                style={{ backgroundColor: hex }}
                                className={cn(
                                  "h-5 w-5 border transition",
                                  active
                                    ? "scale-110 border-white shadow-[0_0_8px_rgba(255,255,255,0.45)]"
                                    : "border-white/20 opacity-80 hover:opacity-100",
                                )}
                              />
                            );
                          })}
                          <input
                            type="color"
                            value={settings.recDotColor || "#a78bfa"}
                            onChange={(e) => onChange({ recDotColor: e.target.value })}
                            title="Custom color"
                            className="h-5 w-7 cursor-pointer border border-white/20 bg-transparent p-0"
                          />
                        </div>
                      </Row>
                    </>
                  )}
                </div>
              </div>
            )}

            {category === "workflow" && (
              <div className="space-y-1">
                <Row
                  label="Save hotkey"
                  hint="Click the badge and press the new combo. Must include a modifier."
                >
                  <HotkeyRecorder
                    value={settings.hotkeySave}
                    recording={recording === "save"}
                    onStart={() => setRecording("save")}
                  />
                </Row>

                <Row
                  label="Save alt hotkey"
                  hint="Optional second key combo that also saves the rolling buffer."
                >
                  <div className="flex items-center gap-1.5">
                    <HotkeyRecorder
                      value={settings.hotkeySave2 || "UNBOUND"}
                      recording={recording === "save2"}
                      onStart={() => setRecording("save2")}
                    />
                    {settings.hotkeySave2 && (
                      <button
                        onClick={() => onChange({ hotkeySave2: "" })}
                        title="Clear alternate save hotkey"
                        className="border border-white/10 px-2 py-1.5 font-mono text-[10px] text-slate-400 hover:border-rose-400/50 hover:text-rose-200"
                      >
                        ✕
                      </button>
                    )}
                  </div>
                </Row>

                <Row label="Arm buffer at launch">
                  <Toggle
                    on={settings.autostartBuffer}
                    onClick={() => onChange({ autostartBuffer: !settings.autostartBuffer })}
                  />
                </Row>

                <Row
                  label="Auto-save when a game closes"
                  hint="Saves the last 30 s automatically when a focused game exits."
                >
                  <Toggle
                    on={settings.autosaveOnGameExit}
                    onClick={() => onChange({ autosaveOnGameExit: !settings.autosaveOnGameExit })}
                  />
                </Row>

                <Row
                  label="Privacy mode"
                  hint="Pauses capture whenever the desktop or Sub Shots is focused."
                >
                  <Toggle
                    on={settings.privacyPauseWhenUnfocused}
                    onClick={() =>
                      onChange({ privacyPauseWhenUnfocused: !settings.privacyPauseWhenUnfocused })
                    }
                  />
                </Row>

              </div>
            )}

            {category === "storage" && (
              <div className="space-y-1">
                <Row label="Output folder" hint={settings.outputDir}>
                  <div className="flex gap-1.5">
                    <button
                      onClick={onOpenFolder}
                      className="border border-white/10 px-3 py-1.5 font-mono text-[11px] tracking-[0.14em] text-slate-300 transition hover:border-cyan-300/40 hover:text-cyan-200"
                    >
                      OPEN
                    </button>
                    <button
                      onClick={onChooseFolder}
                      className="border border-violet-400/40 bg-violet-500/15 px-3 py-1.5 font-mono text-[11px] tracking-[0.14em] text-violet-100 transition hover:bg-violet-500/25"
                    >
                      CHANGE
                    </button>
                  </div>
                </Row>

                <Row
                  label="Organize clips by game"
                  hint="Saves clips into <game>/ subfolders and tags them automatically."
                >
                  <Toggle
                    on={settings.organizeByGame}
                    onClick={() => onChange({ organizeByGame: !settings.organizeByGame })}
                  />
                </Row>

                <Row
                  label="Auto cleanup"
                  hint="Deletes clips older than the chosen age at every launch."
                >
                  <div className="flex gap-1.5">
                    {CLEANUP_PRESETS.map((p) => (
                      <button
                        key={p.days}
                        onClick={() => onChange({ autoCleanupDays: p.days })}
                        className={cn(
                          "border px-2.5 py-1 font-mono text-[11px] transition",
                          settings.autoCleanupDays === p.days
                            ? "border-lime-300/60 bg-lime-400/20 text-lime-100"
                            : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                        )}
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>
                </Row>

                <Row
                  label="Share link expiry"
                  hint="How long uploaded SAVE & SHARE links stay live on Litterbox."
                >
                  <div className="flex gap-1.5">
                    {["1h", "12h", "24h", "72h"].map((exp) => (
                      <button
                        key={exp}
                        onClick={() => onChange({ shareExpiry: exp })}
                        className={cn(
                          "border px-2.5 py-1 font-mono text-[11px] transition",
                          settings.shareExpiry === exp
                            ? "border-violet-300/60 bg-violet-500/25 text-violet-100"
                            : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                        )}
                      >
                        {exp}
                      </button>
                    ))}
                  </div>
                </Row>

                <Row
                  label={`Upload timeout — ${settings.shareUploadTimeoutSecs}s`}
                  hint="Maximum time a background upload runs before aborting."
                >
                  <input
                    type="range"
                    min={60}
                    max={1800}
                    step={30}
                    value={settings.shareUploadTimeoutSecs}
                    onChange={(e) => onChange({ shareUploadTimeoutSecs: Number(e.target.value) })}
                    className="w-36 accent-violet-400"
                  />
                </Row>
              </div>
            )}

            {category === "performance" && (
              <div className="space-y-2">
                <Row
                  label="ECO mode"
                  hint="On battery or low RAM, shrinks the rolling buffer to 30 s automatically."
                >
                  <Toggle
                    on={settings.adaptiveEco}
                    onClick={() => onChange({ adaptiveEco: !settings.adaptiveEco })}
                  />
                </Row>

                {settings.adaptiveEco && (
                  <>
                    <Row
                      label={`Battery trigger — ≤ ${settings.ecoBatteryThresholdPct}%`}
                      hint="Activates ECO while on battery when charge drops below this."
                    >
                      <input
                        type="range"
                        className="cf-range w-48"
                        min={5}
                        max={100}
                        step={5}
                        value={settings.ecoBatteryThresholdPct}
                        onChange={(e) =>
                          onChange({ ecoBatteryThresholdPct: Number(e.target.value) })
                        }
                      />
                    </Row>
                    <Row
                      label={`RAM trigger — < ${settings.ecoRamFreeGbs} GiB free`}
                      hint="Activates ECO when free physical memory drops below this."
                    >
                      <input
                        type="range"
                        className="cf-range w-48"
                        min={1}
                        max={16}
                        step={1}
                        value={settings.ecoRamFreeGbs}
                        onChange={(e) => onChange({ ecoRamFreeGbs: Number(e.target.value) })}
                      />
                    </Row>

                    <div className="mt-3 border border-white/[0.08] bg-black/25 px-3.5 py-3">
                      <div className="flex items-center justify-between font-mono text-[10px] tracking-[0.14em]">
                        <span className="text-slate-500">LIVE TELEMETRY</span>
                        {power ? (
                          <span
                            className={cn(
                              "font-semibold",
                              power.onBattery ? "text-amber-300" : "text-lime-300",
                            )}
                          >
                            {power.onBattery
                              ? `BATTERY ${power.batteryPercent}%`
                              : "AC POWER"}
                          </span>
                        ) : (
                          <span className="animate-pulse text-slate-600">READING…</span>
                        )}
                      </div>
                      <div className="mt-1.5 font-mono text-[11px] text-slate-300">
                        {power
                          ? `${formatBytes(power.availableRamBytes)} free of ${formatBytes(power.totalRamBytes)}`
                          : "—"}
                      </div>
                    </div>
                  </>
                )}
              </div>
            )}

            {category === "profiles" && <div className="space-y-4">{profilesSlot}</div>}

            {category === "pipeline" && <div className="space-y-4">{pipelineSlot}</div>}

            {category === "stats" && <div className="space-y-4">{statsSlot}</div>}

            {category === "system" && (
              <div className="space-y-4">
                <div className="space-y-1">
                  <Row
                    label="Launch at startup"
                    hint="Starts Sub Shots hidden to tray when you sign in to Windows."
                  >
                    <Toggle
                      on={settings.launchAtStartup}
                      onClick={() => onChange({ launchAtStartup: !settings.launchAtStartup })}
                    />
                  </Row>

                  {settings.launchAtStartup && (
                    <Row
                      label="Startup delay"
                      hint="Wait after PC sign-in before arming the buffer (manual launches start instantly)."
                    >
                      <div className="flex gap-1.5">
                        {(
                          [
                            { secs: 0, label: "INSTANT" },
                            { secs: 30, label: "30s" },
                            { secs: 60, label: "1m" },
                            { secs: 180, label: "3m" },
                            { secs: 300, label: "5m" },
                          ] as const
                        ).map((opt) => (
                          <button
                            key={opt.secs}
                            onClick={() => onChange({ startupDelaySeconds: opt.secs })}
                            className={cn(
                              "border px-2.5 py-1 font-mono text-[10px] tracking-[0.1em] transition",
                              (settings.startupDelaySeconds ?? 0) === opt.secs
                                ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                                : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                            )}
                          >
                            {opt.label}
                          </button>
                        ))}
                      </div>
                    </Row>
                  )}

                  <Row label="Version" hint="Built on Rust + Tauri v2 — single portable binary.">
                    <span className="border border-white/10 bg-white/5 px-3 py-1 font-mono text-[12px] tracking-[0.14em] text-slate-300">
                      v{version}
                    </span>
                  </Row>

                  <Row
                    label="Check for updates"
                    hint="Fetches signed GitHub releases — no background updater service."
                  >
                    <button
                      onClick={onCheckForUpdates}
                      disabled={!!updateProgress}
                      className="border border-cyan-300/40 bg-cyan-400/10 px-3 py-1.5 font-mono text-[11px] tracking-[0.14em] text-cyan-100 transition hover:bg-cyan-400/20 disabled:opacity-50"
                    >
                      CHECK UPDATE
                    </button>
                  </Row>

                  {updateProgress && (
                    <div className="mt-2 space-y-1.5 border border-cyan-300/20 bg-cyan-400/5 px-3 py-2">
                      <div className="flex items-center justify-between font-mono text-[10px] tracking-[0.14em] text-cyan-200">
                        <span>
                          {updateProgress.phase === "DOWNLOADING"
                            ? "DOWNLOADING UPDATE"
                            : updateProgress.phase}
                        </span>
                        {updateProgress.total > 0 && (
                          <span>
                            {formatBytes(updateProgress.downloaded)} /{" "}
                            {formatBytes(updateProgress.total)}
                          </span>
                        )}
                      </div>
                      {updateProgress.total > 0 && (
                        <div className="h-1 overflow-hidden bg-black/40">
                          <div
                            className="h-full bg-gradient-to-r from-cyan-400 to-violet-500 transition-all duration-200"
                            style={{
                              width: `${Math.min(100, (updateProgress.downloaded / updateProgress.total) * 100)}%`,
                            }}
                          />
                        </div>
                      )}
                    </div>
                  )}
                </div>

                <div className="grid grid-cols-2 gap-2 font-mono text-[10px]">
                  <div className="border border-white/[0.06] bg-black/25 px-3 py-2.5">
                    <div className="tracking-[0.16em] text-slate-500">RUNTIME</div>
                    <div className="mt-1 text-slate-200">
                      {native ? "Tauri v2 · Rust · WebView2" : "Browser preview"}
                    </div>
                  </div>
                  <div className="border border-white/[0.06] bg-black/25 px-3 py-2.5">
                    <div className="tracking-[0.16em] text-slate-500">PROCESS RSS</div>
                    <div className="mt-1 text-slate-200">
                      {formatBytes(stats.process_rss_bytes)}
                    </div>
                  </div>
                </div>

                <div className="border border-white/[0.06] bg-black/20 p-3.5">
                  <div className="font-mono text-[10px] tracking-[0.18em] text-lime-300">
                    PRIVACY & FOOTPRINT
                  </div>
                  <ul className="mt-2.5 space-y-1.5 text-[12px] text-slate-400">
                    <li className="flex gap-2">
                      <span className="text-lime-400">✓</span> Local-only by default — no account required.
                    </li>
                    <li className="flex gap-2">
                      <span className="text-lime-400">✓</span> Zero telemetry or outbound tracking.
                    </li>
                    <li className="flex gap-2">
                      <span className="text-lime-400">✓</span> No background updater service or scheduled task.
                    </li>
                    <li className="flex gap-2">
                      <span className="text-lime-400">✓</span> Single portable executable; settings live in one JSON file.
                    </li>
                  </ul>
                </div>

                <div className="flex flex-wrap items-center justify-between gap-2 border-t border-white/[0.06] pt-4">
                  <div className="flex flex-wrap items-center gap-2">
                    <button
                      onClick={onSimulateDeviceLoss}
                      className="border border-amber-400/35 bg-amber-400/10 px-3 py-1.5 font-mono text-[10px] tracking-[0.14em] text-amber-100 transition hover:bg-amber-400/20"
                    >
                      TEST DEVICE-LOSS RECOVERY
                    </button>
                    {onRerunOnboarding && (
                      <button
                        onClick={onRerunOnboarding}
                        className="border border-white/10 bg-white/[0.04] px-3 py-1.5 font-mono text-[10px] tracking-[0.14em] text-slate-300 transition hover:border-violet-400/50 hover:text-violet-100"
                      >
                        RE-RUN ONBOARDING
                      </button>
                    )}
                  </div>
                  <button
                    onClick={() => void clipflow.quit()}
                    className="border border-rose-500/40 bg-rose-500/10 px-3 py-1.5 font-mono text-[10px] tracking-[0.14em] text-rose-200 transition hover:bg-rose-500/25"
                  >
                    QUIT SUB SHOTS
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
