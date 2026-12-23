import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import BufferStatusCard from "./components/BufferStatusCard";
import ClipTrimmerModal from "./components/ClipTrimmerModal";
import GalleryGrid from "./components/GalleryGrid";
import MiniView from "./components/MiniView";
import ProfilesPanel from "./components/ProfilesPanel";
import SettingsModal, { type BackdropMode, type SettingsCategoryId } from "./components/SettingsModal";
import StatsPanel from "./components/StatsPanel";
import TitleBar from "./components/TitleBar";
import brandStamp from "./assets/subbrand.png";
import { open } from "@tauri-apps/plugin-dialog";
import { check } from "@tauri-apps/plugin-updater";
import { DEFAULT_SETTINGS, clipflow } from "./lib/bridge";
import { formatBytes, formatDuration } from "./lib/format";
import { loadGalleryState, saveGalleryState, type SortKey } from "./lib/galleryState";
import { PrivacyGateHysteresis, shouldGateForForeground } from "./lib/privacyGate";
import { decideEco, EcoHysteresis } from "./lib/powerPolicy";
import { EMPTY_SELECTION, selectionCount, selectionReducer } from "./lib/selection";
import { playSaveSound } from "./lib/sound";
import { useCaptureDraft, useRestoredDraft } from "./lib/studioDraft";
import type {
  AppSettings,
  CaptureProfile,
  ClipMetadata,
  ClipSavedPayload,
  EngineStats,
  ForegroundGame,
  MonitorInfo,
  PowerState,
  ProfileMapEntry,
  SaveSession,
  ShareUploadJob,
  UpdateProgress,
  UpdateStatus,
} from "./lib/types";
import { cn } from "./utils/cn";

const APP_VERSION = "1.4.2";

/**
 * How long the privacy-gate state must stay put before it actually flips the
 * engine. A quick alt-tab (or a one-off foreground-detection blip) never wipes
 * the ring buffer, re-forces an encoder key frame or spams toasts; the ring
 * clear on gate-on still drops any stray desktop frames, so the guarantee
 * holds.
 */
const PRIVACY_HYSTERESIS_MS = 5000;

/**
 * How long the ECO state must hold before the buffer actually shrinks/restores.
 * A momentary free-RAM blip must never churn the rolling window or spam toasts.
 */
const ECO_HYSTERESIS_MS = 6000;

/** Gallery pagination: how many clips each LOAD MORE page reveals. The grid is
 * virtualised on top of this, so even the full library stays DOM-light; the
 * page size just bounds the initial render and scroll extent for thousands of
 * clips. */
const GALLERY_PAGE_SIZE = 60;

const IDLE_STATS: EngineStats = {
  state: "idle",
  encoder: {
    vendor: "unavailable",
    friendly_name: "Not initialised",
    codec: "H.264",
    hardware: false,
    adapter_name: "—",
    dedicated_vram_mb: 0,
  },
  width: 0,
  height: 0,
  target_fps: 60,
  bitrate_kbps: 0,
  capture_fps: 0,
  buffer_seconds: 60,
  buffered_seconds: 0,
  ring_bytes: 0,
  ring_frames: 0,
  process_rss_bytes: 17 * 1024 * 1024,
  encode_ms_avg: 0,
  gpu_submit_ms_avg: 0,
  dropped_frames: 0,
  device_resets: 0,
  audio_system: true,
  audio_mic: false,
  audio_drift_ms: 0,
  audio_error: null,
  privacy_active: false,
  uptime_seconds: 0,
  last_error: null,
};

type ToastTone = "ok" | "warn" | "err" | "info";
interface Toast {
  id: number;
  tone: ToastTone;
  title: string;
  body?: string;
}

interface StudioDraft {
  tab: "pipeline" | "profiles" | "stats";
  activeClip: ClipMetadata | null;
  activeFlushMs?: number;
  selection: typeof EMPTY_SELECTION;
  selectMode: boolean;
  tagAction: "add" | "remove" | null;
  tagInput: string;
  visibleCount: number;
  scrollTop: number;
}

const REPLAY_STOPS = [15, 30, 60, 120, 180, 360, 480, 600] as const;
type ReplayStop = (typeof REPLAY_STOPS)[number];
const formatStop = (s: number) => (s >= 60 ? `${s / 60}m` : `${s}s`);

const TONE_STYLES: Record<ToastTone, string> = {
  ok: "border-lime-400/40 bg-lime-400/10 text-lime-100",
  warn: "border-amber-400/40 bg-amber-400/10 text-amber-100",
  err: "border-rose-500/40 bg-rose-500/10 text-rose-100",
  info: "border-cyan-300/40 bg-cyan-400/10 text-cyan-100",
};

export default function App() {
  const previous = useRestoredDraft<StudioDraft>("studio");
  const [stats, setStats] = useState<EngineStats>(IDLE_STATS);
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [monitors, setMonitors] = useState<MonitorInfo[]>([]);
  const [clips, setClips] = useState<ClipMetadata[]>([]);
  const [loadingClips, setLoadingClips] = useState(true);
  const [busy, setBusy] = useState(false);
  const [tab] = useState<StudioDraft["tab"]>(() =>
    previous?.tab && ["pipeline", "profiles", "stats"].includes(previous.tab)
      ? previous.tab
      : "pipeline",
  );
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [replaySlice, setReplaySlice] = useState<ReplayStop>(() => {
    try {
      const saved = Number(localStorage.getItem("subshots.replaySlice"));
      if ((REPLAY_STOPS as readonly number[]).includes(saved)) return saved as ReplayStop;
    } catch {
      /* ignore */
    }
    return 30;
  });
  const selectReplaySlice = useCallback((s: ReplayStop) => {
    setReplaySlice(s);
    try {
      localStorage.setItem("subshots.replaySlice", String(s));
    } catch {
      /* ignore */
    }
  }, []);
  const [settingsCategory, setSettingsCategory] = useState<SettingsCategoryId>("capture");
  const openSettingsTo = useCallback((cat: SettingsCategoryId) => {
    setSettingsCategory(cat);
    setSettingsOpen(true);
  }, []);
  const [activeClip, setActiveClip] = useState<ClipMetadata | null>(previous?.activeClip ?? null);
  const [activeFlushMs, setActiveFlushMs] = useState<number | undefined>(previous?.activeFlushMs);
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [shareJobs, setShareJobs] = useState<ShareUploadJob[]>([]);
  const shareNotified = useRef(new Set<string>());
  const [{ saves: sessionSaves, bytes: sessionBytes, flushHistory }, setSaveSession] =
    useState<SaveSession>({ saves: 0, bytes: 0, flushHistory: [] });
  // Restore the last gallery view (filter / sort / compact) from localStorage.
  const [initialGallery] = useState(loadGalleryState);
  const [query, setQuery] = useState(initialGallery.query);
  const [gameFilter, setGameFilter] = useState<string>(initialGallery.gameFilter);
  const [sortKey, setSortKey] = useState<SortKey>(initialGallery.sortKey);
  const [audioOnly, setAudioOnly] = useState(initialGallery.audioOnly);
  const [favOnly, setFavOnly] = useState(initialGallery.favOnly);
  const [tagFilter, setTagFilter] = useState<string | null>(initialGallery.tagFilter);
  const [compact, setCompact] = useState(initialGallery.compact);
  // LOAD MORE pagination: only the first N filtered clips render; the button
  // reveals more. Resets to the first page whenever the filter set changes.
  const [visibleCount, setVisibleCount] = useState(previous?.visibleCount ?? GALLERY_PAGE_SIZE);
  // Multi-select (batch management): pure reducer, paths keyed by clip path.
  const [selection, dispatchSelection] = useReducer(selectionReducer, previous?.selection ?? EMPTY_SELECTION);
  const [selectMode, setSelectMode] = useState(previous?.selectMode ?? false);
  const [confirmDeleteSelection, setConfirmDeleteSelection] = useState(false);
  const [tagAction, setTagAction] = useState<StudioDraft["tagAction"]>(previous?.tagAction ?? null);
  const [tagInput, setTagInput] = useState(previous?.tagInput ?? "");
  const [confirmClear, setConfirmClear] = useState(false);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgress | null>(null);
  const [foreground, setForeground] = useState<ForegroundGame | null>(null);
  const [activeProfileId, setActiveProfileId] = useState<string | null>(null);
  const [ecoState, setEcoState] = useState<{
    active: boolean;
    reason: "battery" | "ram" | "off";
  } | null>(null);
  // Live battery/RAM snapshot for the Settings telemetry row — polled even
  // when ECO is off so the panel always shows what the machine is doing.
  const [powerNow, setPowerNow] = useState<PowerState | null>(null);
  const [onboarding, setOnboarding] = useState<boolean>(() => {
    try {
      return localStorage.getItem("subshots.onboarding.v2") !== "1";
    } catch {
      return false;
    }
  });

  const native = clipflow.isTauri();
  const [miniMode, setMiniMode] = useState<boolean>(() => {
    try {
      return localStorage.getItem("subshots.miniMode") === "1";
    } catch {
      return false;
    }
  });
  const toggleMiniMode = useCallback(
    (next?: boolean) => {
      setMiniMode((prev) => {
        const target = typeof next === "boolean" ? next : !prev;
        try {
          localStorage.setItem("subshots.miniMode", target ? "1" : "0");
        } catch {
          /* ignore */
        }
        if (native) {
          void clipflow.setMiniMode(target);
        }
        return target;
      });
    },
    [native],
  );
  useEffect(() => {
    if (native && miniMode) {
      void clipflow.setMiniMode(true);
    }
    // Only apply saved mode once on mount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const [backdropMode, setBackdropMode] = useState<BackdropMode>(() => {
    try {
      const saved = localStorage.getItem("subshots.backdrop");
      if (saved === "micaDark" || saved === "tabbedDark" || saved === "none") return saved;
    } catch {
      /* ignore */
    }
    return "micaDark";
  });
  const applyBackdrop = useCallback(
    async (mode: BackdropMode) => {
      setBackdropMode(mode);
      try {
        localStorage.setItem("subshots.backdrop", mode);
      } catch {
        /* ignore */
      }
      if (native) {
        const invoke = (window as unknown as {
          __TAURI_INTERNALS__?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
        }).__TAURI_INTERNALS__?.invoke;
        try {
          await invoke?.("set_window_backdrop", { mode });
        } catch {
          /* ignore */
        }
      }
    },
    [native],
  );
  useEffect(() => {
    if (!native) return;
    void applyBackdrop(backdropMode);
    // Apply saved backdrop once on mount
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [native]);
  const toastId = useRef(0);
  const mainRef = useRef<HTMLElement | null>(null);
  const restoreScroll = useRef(previous?.scrollTop);
  useCaptureDraft("studio", (): StudioDraft => ({
    tab, activeClip: activeClip && { ...activeClip, thumbnail: null }, activeFlushMs,
    selection, selectMode, tagAction, tagInput, visibleCount, scrollTop: mainRef.current?.scrollTop ?? 0,
  }));
  useEffect(() => {
    if (!loadingClips && mainRef.current && restoreScroll.current !== undefined) {
      mainRef.current.scrollTop = restoreScroll.current;
      restoreScroll.current = undefined;
    }
  }, [loadingClips]);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  // Privacy-gate hysteresis lives in a pure, unit-tested state machine
  // (src/lib/privacyGate.ts): the desired gate flips instantly, but the engine
  // only learns about it after PRIVACY_HYSTERESIS_MS of stability.
  const privacyHysteresis = useRef<PrivacyGateHysteresis | null>(null);
  if (privacyHysteresis.current === null) {
    privacyHysteresis.current = new PrivacyGateHysteresis(PRIVACY_HYSTERESIS_MS);
  }
  const activeProfileIdRef = useRef(activeProfileId);
  activeProfileIdRef.current = activeProfileId;

  // Gallery scroll restore: capture where the user was when the trimmer opens
  // and put it back exactly when it closes — even after a trim/split refreshed
  // the list. Main is scroll-locked while the modal is up (inline style on
  // <main>, so React removes it automatically on unmount) and the gallery
  // can't drift behind the overlay and make the restore fight the user.
  const galleryScroll = useRef<number | null>(null);
  const trimmerWasOpen = useRef(false);
  useEffect(() => {
    if (activeClip && !trimmerWasOpen.current) {
      trimmerWasOpen.current = true;
      galleryScroll.current = mainRef.current?.scrollTop ?? null;
    } else if (!activeClip && trimmerWasOpen.current) {
      trimmerWasOpen.current = false;
      const top = galleryScroll.current;
      galleryScroll.current = null;
      if (top != null) {
        // Restore on the next frame so the modal unmount commits first.
        requestAnimationFrame(() => {
          if (mainRef.current) mainRef.current.scrollTop = top;
        });
      }
    }
  }, [activeClip]);

  const pushToast = useCallback((tone: ToastTone, title: string, body?: string) => {
    const id = ++toastId.current;
    setToasts((t) => [...t, { id, tone, title, body }].slice(-4));
    window.setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), 4200);
  }, []);

  const restoredClipPath = useRef(previous?.activeClip?.path);
  const refreshClips = useCallback(async () => {
    try {
      // Metadata only: the native probe cache makes this O(files) of stats;
      // thumbnails are decoded lazily per visible card (see GalleryGrid).
      const list = await clipflow.getClips(false);
      setClips(list);
      return list;
      // A file operation can finish after the previous window disappeared.
      // Reconcile the restored editor with the first successful library scan.
      const path = restoredClipPath.current;
      if (path) {
        restoredClipPath.current = undefined;
        const current = list.find((clip) => clip.path === path) ?? null;
        setActiveClip((opened) => opened?.path === path ? current : opened);
      }
    } catch (e) {
      pushToast("err", "Could not read clips folder", String(e));
      return [];
    } finally {
      setLoadingClips(false);
    }
  }, [pushToast]);

  // ------------------------------------------------------------- bootstrap
  useEffect(() => {
    let cancelled = false;
    (async () => {
      // Read the freshly loaded settings for the cleanup check below — the
      // `settingsRef` still points at the render-time defaults here because
      // React has not re-rendered yet.
      let loaded: AppSettings | null = null;
      try {
        const [s, st, mons, profileId] = await Promise.all([
          clipflow.getSettings(),
          clipflow.getStats(),
          clipflow.getMonitors(),
          clipflow.activeProfileId(),
        ]);
        if (cancelled) return;
        loaded = s;
        setSettings(s);
        setActiveProfileId(profileId);
        setStats(st);
        setMonitors(mons);
      } catch {
        /* keep defaults */
      }

      // These launch tasks run once per process, even if Studio is recreated.
      if (cancelled) return;
      const firstStudio = await clipflow.claimStudioStartup();
      // Auto-cleanup: delete clips older than the configured age (0 = off).
      try {
        const days = loaded?.autoCleanupDays ?? 0;
        if (firstStudio && days > 0) {
          const deleted = await clipflow.cleanupOldClips(days);
          if (deleted > 0) {
            pushToast(
              "warn",
              `Auto-cleanup removed ${deleted} clip${deleted === 1 ? "" : "s"}`,
              `Older than ${days} days — folder is tidy.`,
            );
          }
        }
      } catch {
        /* cleanup is best-effort */
      }
      await refreshClips();

      // Silent auto-update probe (native only): no toast unless a newer
      // GitHub release actually exists. Never blocks startup.
      if (firstStudio && clipflow.isTauri()) {
        try {
          const update = await check();
          if (update && !cancelled) {
            pushToast(
              "info",
              `Update v${update.version} available`,
              "Open Settings → About & Updates → CHECK FOR UPDATES to install.",
            );
          }
        } catch {
          /* updater unreachable — ignore */
        }
      }

      // In the browser the Rust autostart does not exist — arm the simulated
      // engine so the deck is alive immediately.
      if (!clipflow.isTauri()) {
        try {
          const st = await clipflow.startBuffer(
            DEFAULT_SETTINGS.bufferSeconds,
            DEFAULT_SETTINGS.targetFps,
          );
          if (!cancelled) setStats(st);
        } catch {
          /* ignore */
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [refreshClips]);

  // -------------------------------------------------------------- events
  useEffect(() => {
    const offs: Array<() => void> = [];
    let disposed = false;
    const attach = (p: Promise<() => void>) => {
      void p.then((off) => {
        if (disposed) off();
        else offs.push(off);
      });
    };

    attach(clipflow.onAutoProfile(([id, next]) => {
      setSettings(next);
      setActiveProfileId(id);
      pushToast("info", `${next.profiles.find((p) => p.id === id)?.name ?? id} profile active`);
    }));
    attach(Promise.resolve(clipflow.onStats((s) => setStats(s))));
    attach(Promise.resolve(clipflow.onBufferState((s) => setStats(s))));
    if (clipflow.isTauri()) {
      let revision = -1;
      const applyUpdate = (status: UpdateStatus, announce: boolean) => {
        if (disposed || status.revision <= revision) return;
        revision = status.revision;
        setUpdateProgress(status.progress);
        if (announce && status.message) {
          pushToast(status.failed ? "err" : "ok", status.failed ? "Update check failed" : "Up to date", status.message);
        }
      };
      const subscribed = clipflow.onUpdateStatus((status) => applyUpdate(status, true));
      attach(subscribed);
      void subscribed.then(() => clipflow.updateStatus()).then((status) => applyUpdate(status, false));
    }
    const mergeSession = (snapshot: SaveSession) => {
      setSaveSession((current) => snapshot.saves > current.saves ? snapshot : current);
    };
    const clipSaved = (payload: ClipSavedPayload) => {
      setClips((prev) => [payload.clip, ...prev.filter((c) => c.path !== payload.clip.path)]);
      if (payload.session) {
        mergeSession(payload.session);
      } else {
        setSaveSession((s) => ({
          saves: s.saves + 1, bytes: s.bytes + payload.clip.size_bytes,
          flushHistory: [...s.flushHistory.slice(-19), payload.flushMs],
        }));
      }
      if (payload.playSaveSound ?? settingsRef.current.playSaveSound) playSaveSound();
      pushToast(
        "ok",
        `Clip saved in ${payload.flushMs.toFixed(1)} ms`,
        `${payload.clip.file_name} · ${formatDuration(payload.clip.duration_seconds)} · ${formatBytes(
          payload.clip.size_bytes,
        )}`,
      );
      if (payload.openTrimmer ?? settingsRef.current.openTrimmerAfterSave) {
        setActiveClip(payload.clip);
        setActiveFlushMs(payload.flushMs);
      }
    };
    // A hotkey can create this window. Listen before draining the native
    // handoff, so the same clip is delivered once across either startup order.
    const drainTrimmer = async () => {
      if (disposed) return;
      const pending = await clipflow.takePendingHotkeyTrimmer();
      if (pending && !disposed) clipSaved(pending);
    };
    const clipListener = clipflow.onClipSaved((payload) => {
      if (payload.triggeredBy === "hotkey" && payload.openTrimmer && clipflow.isTauri()) {
        void drainTrimmer();
      } else {
        clipSaved(payload);
      }
    });
    attach(clipListener);
    void clipListener.then(async () => {
      if (disposed) return;
      const [session] = await Promise.all([clipflow.getSaveSession(), drainTrimmer()]);
      if (session && !disposed) mergeSession(session);
    });
    attach(
      Promise.resolve(clipflow.onError((msg) => pushToast("err", "Engine error", String(msg)))),
    );
    attach(
      Promise.resolve(
        clipflow.onHotkey((accel) => pushToast("info", `${accel} triggered`)),
      ),
    );
    attach(
      Promise.resolve(
        clipflow.onShareUpload((job) => {
          setShareJobs((prev) =>
            [job, ...prev.filter((j) => j.jobId !== job.jobId)].slice(0, 3),
          );
          if (job.clipsChanged) void refreshClips();
          const key = `${job.jobId}:${job.stage}`;
          if (job.stage === "done" && job.url && !shareNotified.current.has(key)) {
            shareNotified.current.add(key);
            const url = job.url;
            void Promise.resolve(navigator.clipboard?.writeText(url))
              .then(() => pushToast("ok", "Link ready & copied", url))
              .catch(() => pushToast("ok", "Link ready — click COPY", url));
          } else if (job.stage === "error" && !shareNotified.current.has(key)) {
            shareNotified.current.add(key);
            pushToast("err", "Share upload failed", job.error ?? job.fileName);
          }
        }),
      ),
    );

    return () => {
      disposed = true;
      offs.forEach((off) => off());
    };
  }, [pushToast, refreshClips]);

  // ------------------------------------------------------------- actions
  const handleSave = useCallback(
    async (maxSeconds?: number) => {
      setBusy(true);
      try {
        const clip = await clipflow.saveInstantReplay(maxSeconds, "ui");
        if (!native) return; // the sim already emitted clip-saved
        setClips((prev) => [clip, ...prev.filter((c) => c.path !== clip.path)]);
        if (settingsRef.current.openTrimmerAfterSave) setActiveClip(clip);
      } catch (e) {
        pushToast("err", "Save failed", String(e));
      } finally {
        setBusy(false);
      }
    },
    [native, pushToast],
  );

  const handleToggle = useCallback(async () => {
    setBusy(true);
    try {
      const armed = stats.state === "buffering" || stats.state === "flushing";
      const next = armed
        ? await clipflow.stopBuffer()
        : await clipflow.startBuffer(settings.bufferSeconds, settings.targetFps);
      setStats(next);
      pushToast(armed ? "warn" : "ok", armed ? "Buffer disarmed" : "Buffer armed", 
        armed ? "Rolling history released from RAM." : `${settings.bufferSeconds}s rolling window is live.`);
    } catch (e) {
      pushToast("err", "Engine failed to start", String(e));
    } finally {
      setBusy(false);
    }
  }, [stats.state, settings.bufferSeconds, settings.targetFps, pushToast]);

  // Browser shim for the global hotkey (Tauri registers the real one in Rust).
  useEffect(() => {
    if (clipflow.isTauri()) return;
    const save = settings.hotkeySave.split("+").map((s) => s.trim().toLowerCase());
    const toggle = settings.hotkeyToggle.split("+").map((s) => s.trim().toLowerCase());
    const onKey = (e: KeyboardEvent) => {
      if (clipflow.isTauri()) return;
      const pressed = (k: string[]) =>
        k.length >= 2 &&
        k.includes("alt") === e.altKey &&
        k.includes("ctrl") === e.ctrlKey &&
        k.includes("shift") === e.shiftKey &&
        k.includes("win") === e.metaKey &&
        k.some((t) => e.key.toLowerCase() === t || e.code.toLowerCase() === t);
      if (pressed(save)) {
        e.preventDefault();
        clipflow.emitLocalHotkey(settings.hotkeySave);
        void handleSave();
      } else if (pressed(toggle)) {
        e.preventDefault();
        clipflow.emitLocalHotkey(settings.hotkeyToggle);
        void handleToggle();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [handleSave, handleToggle, settings.hotkeySave, settings.hotkeyToggle]);

  const patchSettings = useCallback(
    async (patch: Partial<AppSettings>) => {
      try {
        const next = await clipflow.updateSettings(patch);
        setSettings(next);
        if (patch.bufferSeconds) await clipflow.setBufferSeconds(patch.bufferSeconds);
        // A manual capture tweak means the deck is no longer driven by a
        // profile — drop the active-profile badge until the next apply.
        if (patch.bufferSeconds || patch.targetFps || patch.bitrateKbps || patch.codec) {
          setActiveProfileId(null);
        }
      } catch (e) {
        pushToast("err", "Could not persist settings", String(e));
      }
    },
    [pushToast],
  );

  // ------------------------------------------------- capture profiles
  const applyProfile = useCallback(
    async (
      profileId: string,
      source: "manual" | "auto" = "manual",
      gameExe?: string | null,
    ) => {
      if (busy) return;
      try {
        const prev = settingsRef.current;
        const next = await clipflow.applyProfile(profileId);
        setSettings(next);
        setActiveProfileId(profileId);
        const profile = next.profiles.find((p) => p.id === profileId);
        const needsRestart =
          !!profile &&
          (profile.codec !== prev.codec ||
            profile.bitrateKbps !== prev.bitrateKbps ||
            profile.targetFps !== prev.targetFps);
        pushToast(
          "ok",
          profile ? `${profile.name} profile active` : "Profile applied",
          needsRestart
            ? `Buffer ${next.bufferSeconds}s live — restart the engine for bitrate/codec/fps changes.`
            : `Buffer ${next.bufferSeconds}s · ${next.targetFps} fps · ${(
                next.bitrateKbps / 1000
              ).toFixed(0)} Mb/s · live now`,
        );
        // Native toast only for auto-switches (manual applies already toast in
        // the deck and are usually deliberate, not background activity).
        const exe = gameExe ?? foreground?.exe;
        if (source === "auto" && profile && exe) {
          void clipflow.notify(
            `${profile.name} profile active`,
            `${exe} — buffer ${next.bufferSeconds}s`,
          );
        }
      } catch (e) {
        pushToast("err", "Could not apply profile", String(e));
      }
    },
    [busy, foreground, pushToast],
  );

  const saveProfile = useCallback(
    async (profile: CaptureProfile): Promise<boolean> => {
      try {
        const next = await clipflow.saveProfile(profile);
        setSettings(next);
        pushToast("ok", "Profile saved", `${profile.name || profile.id} · ${profile.bufferSeconds}s buffer`);
        return true;
      } catch (e) {
        pushToast("err", "Could not save profile", String(e));
        return false;
      }
    },
    [pushToast],
  );

  const deleteProfile = useCallback(
    async (profileId: string) => {
      try {
        const next = await clipflow.deleteProfile(profileId);
        setSettings(next);
        setActiveProfileId((cur) => (cur === profileId ? null : cur));
        pushToast("warn", "Profile deleted", profileId);
      } catch (e) {
        pushToast("err", "Could not delete profile", String(e));
      }
    },
    [pushToast],
  );

  const setProfileMap = useCallback(
    async (map: ProfileMapEntry[]) => {
      try {
        const next = await clipflow.setProfileMap(map);
        setSettings(next);
      } catch (e) {
        pushToast("err", "Could not save game mapping", String(e));
      }
    },
    [pushToast],
  );

  const refreshForeground = useCallback(async () => {
    try {
      const game = await clipflow.getForegroundGame();
      setForeground(game);
    } catch {
      /* ignore */
    }
  }, []);

  // Foreground poll (2 s) + profile auto-switch. Runs in the browser too, so
  // the whole flow is demoable without the native focus API.
  const applyProfileRef = useRef(applyProfile);
  applyProfileRef.current = applyProfile;
  useEffect(() => {
    let cancelled = false;
    let lastFocusedExe: string | null = null;
    let focusedSince = Date.now();
    let lastSwitchExe: string | null = null;
    let lastApplyAt = 0;
    let lastAutosaveAt = 0;

    const tick = async () => {
      if (cancelled) return;
      let game: ForegroundGame | null = null;
      try {
        game = await clipflow.getForegroundGame();
      } catch {
        return;
      }
      if (cancelled) return;
      // Keep the previous reference when the focus is unchanged so the 2 s
      // poll never forces a deck re-render.
      setForeground((prev) => {
        if (!game && !prev) return prev;
        if (game && prev && game.exe === prev.exe && game.title === prev.title) return prev;
        return game;
      });
      if (clipflow.isTauri()) return; // Native policy runs even after the studio closes.
      const exe = game?.exe ?? "";

      // Auto-save when the focused app leaves (game exit). Independent of
      // profile auto-switching. Needs 10 s of focus (no desktop flicks) and a
      // 60 s cooldown (no clip spam). The clip is tagged with the game that
      // just left, which is why the flush carries `lastFocusedExe`.
      if (
        lastFocusedExe &&
        exe !== lastFocusedExe &&
        settingsRef.current.autosaveOnGameExit
      ) {
        const now = Date.now();
        if (now - focusedSince > 10_000 && now - lastAutosaveAt > 60_000) {
          lastAutosaveAt = now;
          try {
            await clipflow.saveInstantReplay(30, "autosave", lastFocusedExe);
            pushToast(
              "ok",
              "Auto-saved on game exit",
              `${lastFocusedExe} — last 30 s saved`,
            );
          } catch {
            /* buffer not armed — nothing to auto-save */
          }
        }
      }
      if (lastFocusedExe !== exe) {
        lastFocusedExe = exe;
        focusedSince = Date.now();
      }

      // Privacy mode: gate the engine only when the foreground is *positively*
      // our own deck or the desktop, so the ring is cleared and capture pauses
      // — clips can never contain desktop content. If the foreground query
      // fails (elevated/anti-cheat games deny the query from a non-admin
      // ClipFlow), we keep recording: breaking Alt+C mid-match is worse than
      // an ambiguous frame. Mirrors privacy_should_gate() on the Rust side.
      // Runs AFTER the auto-save check so the last 30 s of a closed game are
      // still flushed before the gate drops the history.
      if (settingsRef.current.privacyPauseWhenUnfocused) {
        // The desired state flips instantly, but the engine only sees it after
        // PRIVACY_HYSTERESIS_MS of stability — a quick alt-tab or a transient
        // detection blip never wipes the ring or spams toasts.
        const desired = shouldGateForForeground(exe);
        const gate = privacyHysteresis.current!.tick(true, desired);
        if (gate !== null) {
          try {
            await clipflow.setPrivacyGate(gate);
            privacyHysteresis.current!.commit(gate);
            pushToast(
              "info",
              gate ? "Privacy mode paused" : "Privacy mode active",
              gate
                ? "No game is focused — nothing is being recorded right now."
                : "Gameplay capture resumed.",
            );
          } catch {
            // Invoke failed — keep the previous gate; the next tick retries.
          }
        }
      } else {
        // Privacy off: un-gate immediately (the machine returns `false` once
        // if a gate was ever armed, then settles to `null`).
        const gate = privacyHysteresis.current!.tick(false, false);
        if (gate !== null) {
          await clipflow.setPrivacyGate(false);
        }
      }

      if (!settingsRef.current.autoSwitchProfiles || !exe) return;
      if (exe === lastSwitchExe) return; // focus unchanged since last poll
      lastSwitchExe = exe;
      const now = Date.now();
      if (now - lastApplyAt < 4000) return; // anti-flap cooldown
      const { profiles, profileMap } = settingsRef.current;
      const entry = profileMap.find((m) => m.exeName.toLowerCase() === exe);
      const target = entry ? profiles.find((p) => p.id === entry.profileId) : null;
      if (target) {
        if (target.id === activeProfileIdRef.current) return;
        lastApplyAt = now;
        await applyProfileRef.current(target.id, "auto", exe);
      } else if (activeProfileIdRef.current && activeProfileIdRef.current !== "default") {
        // Unmapped game / desktop → back to the Default profile.
        const def = profiles.find((p) => p.id === "default");
        if (def) {
          lastApplyAt = now;
          await applyProfileRef.current(def.id, "auto", exe);
        }
      }
    };
    void tick();
    const iv = window.setInterval(tick, 2000);
    return () => {
      cancelled = true;
      window.clearInterval(iv);
    };
  }, [pushToast]);

  // Adaptive capture (ECO): polls the battery/RAM snapshot every 5 s — always,
  // so the Settings telemetry row stays live even while ECO is off. Once the
  // ECO state has been stable for a few seconds, the rolling buffer shrinks to
  // 30 s on the LIVE engine (never touching the persisted setting) and restores
  // itself when conditions clear.
  const ecoHysteresis = useRef<EcoHysteresis | null>(null);
  if (ecoHysteresis.current === null) {
    ecoHysteresis.current = new EcoHysteresis(ECO_HYSTERESIS_MS);
  }
  const ecoAppliedBuffer = useRef<number | null>(null);
  useEffect(() => {
    let cancelled = false;
    const tick = async () => {
      if (cancelled) return;
      let power: PowerState;
      try {
        power = await clipflow.getPowerState();
      } catch {
        return; // telemetry unavailable — try again next poll
      }
      if (cancelled) return;
      // Live telemetry for the Settings row (object identity preserved when the
      // snapshot is unchanged so the panel skips re-renders on every poll).
      setPowerNow((prev) =>
        prev &&
        prev.onBattery === power.onBattery &&
        prev.batteryPercent === power.batteryPercent &&
        prev.availableRamBytes === power.availableRamBytes &&
        prev.totalRamBytes === power.totalRamBytes
          ? prev
          : power,
      );
      if (!settingsRef.current.adaptiveEco) {
        // ECO off: restore any shrunk buffer right away, then idle.
        if (ecoAppliedBuffer.current !== null) {
          ecoAppliedBuffer.current = null;
          void clipflow.setBufferSeconds(settingsRef.current.bufferSeconds);
        }
        setEcoState(null);
        return;
      }
      const s = settingsRef.current;
      const decision = decideEco(power, s);
      // Keep the object identity when nothing changed so the deck skips re-renders.
      setEcoState((prev) =>
        prev && prev.active === decision.active && prev.reason === decision.reason
          ? prev
          : { active: decision.active, reason: decision.reason },
      );
      const flip = ecoHysteresis.current!.tick(decision.active);
      if (clipflow.isTauri()) return; // The native worker owns the live buffer.
      const target = decision.active ? decision.ecoBufferSeconds : s.bufferSeconds;
      if (ecoAppliedBuffer.current === target) {
        if (flip !== null) ecoHysteresis.current!.commit(flip);
        return;
      }
      // Either the state just flipped, or the live buffer drifted from the ECO
      // target (e.g. the user changed it in Settings while ECO was active) —
      // re-assert so the chip never lies about what the engine is doing.
      try {
        await clipflow.setBufferSeconds(target);
        ecoAppliedBuffer.current = target;
        if (flip !== null) ecoHysteresis.current!.commit(flip);
        pushToast(
          "info",
          decision.active ? "ECO mode active" : "ECO mode off",
          decision.active
            ? `${decision.reason === "battery" ? "Battery low" : "Low RAM"} — buffer ${decision.ecoBufferSeconds}s, fps cap ${decision.ecoFps}.`
            : `Full ${s.bufferSeconds}s buffer restored.`,
        );
      } catch {
        // invoke failed — the next poll retries
      }
    };
    void tick();
    const iv = window.setInterval(tick, 5000);
    return () => {
      cancelled = true;
      window.clearInterval(iv);
    };
  }, [pushToast]);

  const checkForUpdates = useCallback(async () => {
    if (!native) {
      // Browser preview has no updater — fall back to the Releases page.
      await clipflow.openReleasesPage();
      return;
    }
    try {
      await clipflow.installLatestUpdate();
    } catch (e) {
      pushToast("err", "Update check failed", String(e));
    }
  }, [native, pushToast]);

  const chooseOutputFolder = useCallback(async () => {
    if (!native) {
      pushToast("info", "Browser preview", "Use the native app to change the output folder.");
      return;
    }
    try {
      const dir = await open({ directory: true, multiple: false, title: "Choose Sub Shots output folder" });
      if (typeof dir === "string" && dir.length > 0) {
        await patchSettings({ outputDir: dir });
        pushToast("ok", "Output folder changed", dir);
      }
    } catch (e) {
      pushToast("err", "Could not change folder", String(e));
    }
  }, [native, patchSettings, pushToast]);

  const restartEngine = useCallback(async () => {
    setBusy(true);
    try {
      await clipflow.stopBuffer();
      const next = await clipflow.startBuffer(settings.bufferSeconds, settings.targetFps);
      setStats(next);
      pushToast("ok", "Engine restarted", `${next.encoder.friendly_name}`);
    } catch (e) {
      pushToast("err", "Restart failed", String(e));
    } finally {
      setBusy(false);
    }
  }, [settings.bufferSeconds, settings.targetFps, pushToast]);

  const openClip = useCallback((clip: ClipMetadata) => {
    setActiveClip(clip);
    setActiveFlushMs(undefined);
    // Opening a clip ends any in-flight batch selection.
    dispatchSelection({ type: "clear" });
    setConfirmDeleteSelection(false);
    setTagAction(null);
  }, []);

  const copyClip = useCallback(
    async (clip: ClipMetadata) => {
      try {
        await clipflow.copyClip(clip.path);
        pushToast(
          "ok",
          native ? "Video copied to clipboard" : "Path copied",
          native ? "Paste it straight into Discord or Explorer." : clip.path,
        );
      } catch (e) {
        pushToast("err", "Clipboard failed", String(e));
      }
    },
    [native, pushToast],
  );

  const revealClip = useCallback(
    async (clip: ClipMetadata) => {
      try {
        await clipflow.revealClip(clip.path);
        if (!native) pushToast("info", "Path copied", clip.path);
      } catch (e) {
        pushToast("err", "Could not open Explorer", String(e));
      }
    },
    [native, pushToast],
  );

  // Read through a ref so `deleteClip` stays referentially stable (the gallery
  // is memoised) — the closure only needs the *current* activeClip at call time.
  const activeClipRef = useRef(activeClip);
  activeClipRef.current = activeClip;
  const deleteClip = useCallback(
    async (clip: ClipMetadata) => {
      try {
        await clipflow.deleteClip(clip.path);
        setClips((prev) => prev.filter((c) => c.path !== clip.path));
        if (activeClipRef.current?.path === clip.path) setActiveClip(null);
        pushToast("warn", "Clip deleted", clip.file_name);
      } catch (e) {
        pushToast("err", "Delete failed", String(e));
      }
    },
    [pushToast],
  );

  const toggleFavorite = useCallback(
    async (clip: ClipMetadata) => {
      const next = !clip.favorite;
      // Optimistic update: the gallery feels instant, the sidecar persists.
      setClips((prev) =>
        prev.map((c) => (c.path === clip.path ? { ...c, favorite: next } : c)),
      );
      setActiveClip((c) => (c && c.path === clip.path ? { ...c, favorite: next } : c));
      try {
        await clipflow.setClipFavorite(clip.path, next);
        pushToast(
          "ok",
          next ? "Added to favourites" : "Removed from favourites",
          clip.title,
        );
      } catch (e) {
        pushToast("err", "Could not update favourite", String(e));
      }
    },
    [pushToast],
  );

  const updateTags = useCallback(
    async (clip: ClipMetadata, tags: string[]) => {
      setClips((prev) =>
        prev.map((c) => (c.path === clip.path ? { ...c, tags } : c)),
      );
      setActiveClip((c) => (c && c.path === clip.path ? { ...c, tags } : c));
      try {
        await clipflow.setClipTags(clip.path, tags);
      } catch (e) {
        pushToast("err", "Could not save tags", String(e));
      }
    },
    [pushToast],
  );

  const saveTrimmed = useCallback(
    async (start: number, end: number) => {
      if (!activeClip) return;
      setBusy(true);
      try {
        const result = await clipflow.trimClip(activeClip.path, start, end, false);
        const list = await refreshClips();
        const saved = list.find((c) => c.path === result.path);
        setActiveClip(saved ?? null);
        setActiveFlushMs(undefined);
        pushToast(
          "ok",
          "Trimmed copy saved & opened",
          `${result.file_name} · ${formatDuration(result.duration_seconds)} · ${result.elapsed_ms.toFixed(0)} ms`,
        );
      } catch (e) {
        pushToast("err", "Trim failed", String(e));
      } finally {
        setBusy(false);
      }
    },
    [activeClip, pushToast, refreshClips],
  );

  const saveAndShare = useCallback(
    (startTime?: number, endTime?: number) => {
      if (!activeClip) return;
      const source = activeClip;
      void clipflow
        .startShareUpload(source.path, startTime, endTime)
        .then(() => {
          setActiveClip(null);
          pushToast(
            "info",
            "Sharing in background",
            startTime !== undefined ? "Trimming then uploading — you can keep clipping." : "Uploading — you can keep clipping.",
          );
        })
        .catch((e) => pushToast("err", "Could not start share", String(e)));
    },
    [activeClip, pushToast],
  );

  const renameClip = useCallback(
    async (clip: ClipMetadata, newName: string) => {
      if (!newName.trim() || newName.trim() === clip.file_name) return;
      try {
        const path = await clipflow.renameClip(clip.path, newName.trim());
        const file_name = path.split(/[\\/]/).pop() ?? newName.trim();
        setActiveClip((c) =>
          c?.path === clip.path
            ? {
                ...c,
                path,
                file_name,
                title: file_name.replace(/\.mp4$/i, "").replace(/_/g, " "),
              }
            : c,
        );
        await refreshClips();
        pushToast("ok", "Clip renamed", file_name);
      } catch (e) {
        pushToast("err", "Rename failed", String(e));
      }
    },
    [pushToast, refreshClips],
  );

  const openExternalClip = useCallback(
    async (clip: ClipMetadata) => {
      try {
        await clipflow.openClip(clip.path);
        if (!native) pushToast("info", "No external player in browser preview", clip.path);
      } catch (e) {
        pushToast("err", "Could not open clip", String(e));
      }
    },
    [native, pushToast],
  );

  const splitClip = useCallback(
    async (splitSeconds: number) => {
      if (!activeClip) return;
      setBusy(true);
      try {
        const r = await clipflow.splitClip(activeClip.path, splitSeconds);
        pushToast(
          "ok",
          "Clip split into 2",
          `${r.partA.file_name} · ${r.partB.file_name}`,
        );
        setActiveClip(null);
        await refreshClips();
      } catch (e) {
        pushToast("err", "Split failed", String(e));
      } finally {
        setBusy(false);
      }
    },
    [activeClip, pushToast, refreshClips],
  );

  const exportGif = useCallback(
    async (start: number, end: number, width: number, fps: number) => {
      if (!activeClip) return;
      setBusy(true);
      try {
        const r = await clipflow.exportGif(activeClip.path, start, end, width, fps);
        pushToast(
          "ok",
          "GIF exported",
          `${r.file_name} · ${r.width}×${r.height} @ ${r.fps.toFixed(1)} fps · ${formatDuration(
            r.duration_seconds,
          )} · ${r.frame_count} frames · ${formatBytes(r.size_bytes)}`,
        );
      } catch (e) {
        pushToast("err", "GIF export failed", String(e));
      } finally {
        setBusy(false);
      }
    },
    [activeClip, pushToast],
  );

  const snapshotClip = useCallback(
    async (clip: ClipMetadata, pngBase64: string) => {
      try {
        const base = clip.file_name.replace(/\.mp4$/i, "").replace(/_/g, " ");
        const path = await clipflow.snapshotToOutput(pngBase64, base);
        pushToast(
          "ok",
          "Frame saved as PNG",
          native ? path : "Snapshot downloaded",
        );
      } catch (e) {
        pushToast("err", "Snapshot failed", String(e));
      }
    },
    [native, pushToast],
  );

  const clearLibrary = useCallback(async () => {
    setConfirmClear(false);
    setBusy(true);
    try {
      const deleted = await clipflow.deleteAllClips();
      await refreshClips();
      if (activeClip) setActiveClip(null);
      pushToast(
        "warn",
        deleted > 0 ? `Deleted ${deleted} clip${deleted === 1 ? "" : "s"}` : "Library is already empty",
      );
    } catch (e) {
      pushToast("err", "Could not clear library", String(e));
    } finally {
      setBusy(false);
    }
  }, [activeClip, pushToast, refreshClips]);

  // ---------------------------------------------------------------- derived
  const armed = stats.state === "buffering" || stats.state === "flushing";
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    // A persisted game/tag filter may point at a game or tag that no longer
    // exists (renamed exe, clips deleted) — fall back so the library never
    // looks mysteriously empty after a restart.
    const activeGameFilter =
      gameFilter === "all" || clips.some((c) => c.game === gameFilter) ? gameFilter : "all";
    const activeTagFilter =
      tagFilter && clips.some((c) => c.tags.includes(tagFilter)) ? tagFilter : null;
    const list = clips.filter((c) => {
      const matchesQuery =
        !q || c.title.toLowerCase().includes(q) || c.file_name.toLowerCase().includes(q);
      const matchesAudio = !audioOnly || c.has_audio;
      const matchesGame = activeGameFilter === "all" || c.game === activeGameFilter;
      const matchesFav = !favOnly || c.favorite;
      const matchesTag = !activeTagFilter || c.tags.includes(activeTagFilter);
      return matchesQuery && matchesAudio && matchesGame && matchesFav && matchesTag;
    });
    const sorted = [...list];
    switch (sortKey) {
      case "oldest":
        sorted.sort((a, b) => a.created_unix_ms - b.created_unix_ms);
        break;
      case "largest":
        sorted.sort((a, b) => b.size_bytes - a.size_bytes);
        break;
      case "smallest":
        sorted.sort((a, b) => a.size_bytes - b.size_bytes);
        break;
      case "longest":
        sorted.sort((a, b) => b.duration_seconds - a.duration_seconds);
        break;
      case "shortest":
        sorted.sort((a, b) => a.duration_seconds - b.duration_seconds);
        break;
      default:
        sorted.sort((a, b) => b.created_unix_ms - a.created_unix_ms);
    }
    return sorted;
  }, [clips, query, audioOnly, gameFilter, favOnly, tagFilter, sortKey]);

  // Paginated view handed to the grid: filters produce the full sorted list,
  // but only the first `visibleCount` entries render (LOAD MORE reveals the
  // rest). Batch selection still operates on the FULL filtered list, so a
  // shift-click range can span pages without loading them first.
  const visibleClips = useMemo(
    () => (visibleCount >= filtered.length ? filtered : filtered.slice(0, visibleCount)),
    [filtered, visibleCount],
  );

  // The visible order for shift-click ranges. Kept in a ref so the selection
  // click handler stays referentially stable (the gallery is memoised) while
  // still reading the freshest filter/sort at click time.
  const filteredPathsRef = useRef<string[]>([]);
  filteredPathsRef.current = filtered.map((c) => c.path);

  // ------------------------------------------------------ batch selection
  // Set form for O(1) membership tests in the virtualised grid.
  const selectedSet = useMemo(() => new Set(selection.selected), [selection.selected]);

  const handleCardSelect = useCallback(
    (clip: ClipMetadata, mods: { ctrl: boolean; shift: boolean }) => {
      dispatchSelection({
        type: "click",
        path: clip.path,
        order: filteredPathsRef.current,
        ctrl: mods.ctrl,
        shift: mods.shift,
      });
    },
    [],
  );

  const selectAllVisible = useCallback(() => {
    dispatchSelection({ type: "select-all", order: filteredPathsRef.current });
  }, []);

  const clearSelection = useCallback(() => {
    dispatchSelection({ type: "clear" });
    setConfirmDeleteSelection(false);
    setTagAction(null);
  }, []);

  const deleteSelected = useCallback(async () => {
    const paths = [...selection.selected];
    setConfirmDeleteSelection(false);
    if (paths.length === 0) return;
    setBusy(true);
    try {
      const n = await clipflow.deleteClips(paths);
      const gone = new Set(paths);
      setClips((prev) => prev.filter((c) => !gone.has(c.path)));
      if (activeClipRef.current && gone.has(activeClipRef.current.path)) {
        setActiveClip(null);
      }
      dispatchSelection({ type: "clear" });
      pushToast(
        "warn",
        `Deleted ${n} clip${n === 1 ? "" : "s"}`,
        n === paths.length ? undefined : `Requested ${paths.length}, removed ${n}.`,
      );
    } catch (e) {
      pushToast("err", "Delete failed", String(e));
    } finally {
      setBusy(false);
    }
  }, [selection.selected, pushToast]);

  const setSelectedFavorite = useCallback(
    async (favorite: boolean) => {
      const paths = [...selection.selected];
      if (paths.length === 0) return;
      // Optimistic: the gallery updates instantly, the sidecar persists.
      setClips((prev) =>
        prev.map((c) => (paths.includes(c.path) ? { ...c, favorite } : c)),
      );
      setActiveClip((c) => (c && paths.includes(c.path) ? { ...c, favorite } : c));
      try {
        const n = await clipflow.setClipsFavorite(paths, favorite);
        pushToast(
          "ok",
          favorite ? `Added ${n} to favourites` : `Removed ${n} from favourites`,
        );
      } catch (e) {
        pushToast("err", "Could not update favourites", String(e));
      }
    },
    [selection.selected, pushToast],
  );

  const applyTagToSelection = useCallback(
    async (tag: string, add: boolean) => {
      const clean = tag.trim().slice(0, 24);
      setTagAction(null);
      setTagInput("");
      if (!clean) return;
      const paths = [...selection.selected];
      if (paths.length === 0) return;
      if (add) {
        setClips((prev) =>
          prev.map((c) =>
            paths.includes(c.path) && !c.tags.includes(clean)
              ? { ...c, tags: [...c.tags, clean].slice(0, 12) } // backend caps at MAX_TAGS
              : c,
          ),
        );
      } else {
        setClips((prev) =>
          prev.map((c) =>
            paths.includes(c.path) ? { ...c, tags: c.tags.filter((t) => t !== clean) } : c,
          ),
        );
      }
      try {
        const n = add
          ? await clipflow.addClipsTag(paths, clean)
          : await clipflow.removeClipsTag(paths, clean);
        pushToast(
          "ok",
          add ? `Tagged ${n} clip${n === 1 ? "" : "s"}` : `Removed #${clean} from ${n} clips`,
        );
      } catch (e) {
        pushToast("err", "Could not update tags", String(e));
      }
    },
    [selection.selected, pushToast],
  );

  const copySelectedPaths = useCallback(async () => {
    const paths = [...selection.selected];
    if (paths.length === 0) return;
    try {
      await clipflow.copyClips(paths);
      pushToast(
        "ok",
        native ? "Clips copied to clipboard" : "Paths copied",
        native
          ? "Paste them straight into Discord or Explorer."
          : paths.join("\n"),
      );
    } catch (e) {
      pushToast("err", "Clipboard failed", String(e));
    }
  }, [selection.selected, native, pushToast]);

  // ESC clears the selection / exits select mode, file-manager style.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (selectionCount(selection) > 0) dispatchSelection({ type: "clear" });
      setSelectMode(false);
      setConfirmDeleteSelection(false);
      setTagAction(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selection]);

  const totalBytes = useMemo(
    () => clips.reduce((acc, c) => acc + c.size_bytes, 0),
    [clips],
  );

  const games = useMemo(
    () => [...new Set(clips.map((c) => c.game).filter((g): g is string => !!g))].sort(),
    [clips],
  );

  const allTags = useMemo(
    () => [...new Set(clips.flatMap((c) => c.tags))].sort(),
    [clips],
  );

  // Surface audio capture failures (device busy / exclusive mode) the moment
  // they happen — the old behaviour hid them behind a stderr log line.
  const lastAudioError = useRef<string | null>(null);
  useEffect(() => {
    const cur = stats.audio_error ?? null;
    if (cur === lastAudioError.current) return;
    lastAudioError.current = cur;
    if (cur) {
      pushToast(
        "warn",
        "Audio capture unavailable",
        `${cur} — retrying automatically. Clips save with video only until it recovers.`,
      );
    } else if (settings.captureSystemAudio || settings.captureMicrophone) {
      pushToast("ok", "Audio capture recovered", "System audio is being recorded again.");
    }
  }, [stats.audio_error, settings.captureSystemAudio, settings.captureMicrophone, pushToast]);

  const flushStats = useMemo(() => {
    const h = flushHistory;
    if (h.length === 0) return null;
    const avg = h.reduce((a, b) => a + b, 0) / h.length;
    return {
      last: h[h.length - 1],
      avg,
      best: Math.min(...h),
    };
  }, [flushHistory]);

  // Persist the gallery view whenever any filter / sort / compact option
  // changes, so reopening the app lands exactly where the user left it.
  useEffect(() => {
    saveGalleryState({ query, gameFilter, sortKey, audioOnly, favOnly, tagFilter, compact });
  }, [query, gameFilter, sortKey, audioOnly, favOnly, tagFilter, compact]);

  // A different filter/sort produces a different result set — jump back to the
  // first page so the new list is explored from the top.
  const pageFilters = JSON.stringify([query, gameFilter, sortKey, audioOnly, favOnly, tagFilter]);
  const lastPageFilters = useRef(pageFilters);
  useEffect(() => {
    if (lastPageFilters.current !== pageFilters) setVisibleCount(GALLERY_PAGE_SIZE);
    lastPageFilters.current = pageFilters;
  }, [pageFilters]);

  // Infinite scroll: a sentinel below the grid auto-loads the next page as it
  // nears the viewport bottom (480 px pre-load keeps scrolling smooth). The
  // observer is recreated whenever the filtered total changes so it always
  // compares against the current count; once everything is loaded the sentinel
  // unmounts and the observer disconnects. The LOAD MORE button below stays as
  // the explicit fallback, and the virtualised grid keeps revealed pages
  // DOM-light either way.
  const sentinelRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const el = sentinelRef.current;
    if (!el) return;
    const io = new IntersectionObserver(
      (entries) => {
        if (!entries.some((e) => e.isIntersecting)) return;
        setVisibleCount((c) => (c >= filtered.length ? c : c + GALLERY_PAGE_SIZE));
      },
      { rootMargin: "0px 0px 480px 0px" },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [filtered.length]);

  return (
    <div
      className={cn(
        "relative flex h-screen w-screen flex-col overflow-hidden transition-colors duration-200",
        backdropMode === "none" ? "bg-[#181A1D]" : "bg-[#181A1D]/55",
      )}
    >

      <div
        className={cn(
          "relative z-20 shrink-0",
          !miniMode && "border-b border-white/[0.08]",
          backdropMode === "none" ? "bg-[#17191F]" : "bg-[#17191F]/80",
        )}
      >
        {/* Mica already provides native GPU blur; avoid CSS backdrop-blur over it. */}
        <TitleBar
          armed={armed}
          native={native}
          version={APP_VERSION}
          miniMode={miniMode}
          onToggleMini={() => toggleMiniMode()}
          profiles={settings.profiles}
          activeProfileId={activeProfileId}
          busy={busy}
          onSelectProfile={(id) => void applyProfile(id)}
          onManageProfiles={() => {
            if (miniMode) toggleMiniMode(false);
            openSettingsTo("profiles");
          }}
          onOpenSettings={() => {
            if (miniMode) toggleMiniMode(false);
            openSettingsTo("capture");
          }}
        />
        {!miniMode && (
        <div className="grid gap-0 md:grid-cols-[minmax(0,1fr)_360px]">
            <BufferStatusCard
              stats={stats}
              hotkey={settings.hotkeySave}
              hotkey2={settings.hotkeySave2 ?? ""}
              onOpenHotkeys={() => openSettingsTo("workflow")}
              busy={busy}
              eco={ecoState}
              gameOnly={settings.privacyPauseWhenUnfocused}
              onToggleGameOnly={() =>
                void patchSettings({ privacyPauseWhenUnfocused: !settings.privacyPauseWhenUnfocused })
              }
              micEnabled={settings.captureMicrophone}
              onToggleMic={() =>
                void patchSettings({ captureMicrophone: !settings.captureMicrophone })
              }
              onToggle={handleToggle}
              onSave={() => void handleSave()}
            />
            <section className="relative h-full overflow-hidden p-3">
              <div className="flex items-center justify-between">
                <h3 className="font-mono text-[11px] tracking-[0.24em] text-cyan-300">
                  INSTANT REPLAY
                </h3>
                <div className="flex items-center gap-1.5 font-mono text-[9px] tracking-[0.1em]">
                  {flushStats ? (
                    <>
                      <span className="rounded border border-lime-400/30 bg-lime-400/10 px-1.5 py-0.5 text-lime-200">
                        LAST {flushStats.last.toFixed(1)} MS
                      </span>
                      <span className="rounded border border-white/10 bg-white/5 px-1.5 py-0.5 text-slate-400">
                        AVG {flushStats.avg.toFixed(1)} MS
                      </span>
                      <span className="rounded border border-fuchsia-400/30 bg-fuchsia-500/10 px-1.5 py-0.5 text-fuchsia-200">
                        BEST {flushStats.best.toFixed(1)} MS
                      </span>
                    </>
                  ) : (
                    <span className="text-slate-600">NO FLUSHES THIS SESSION</span>
                  )}
                </div>
              </div>

              <button
                onClick={() => void handleSave(replaySlice)}
                disabled={!armed || busy}
                className={cn(
                  "group mt-2 w-full border border-violet-400/50 bg-violet-500/20 px-3 py-2.5 text-left transition",
                  armed && !busy
                    ? "hover:border-violet-300/80 hover:bg-violet-500/30"
                    : "cursor-not-allowed opacity-45",
                )}
              >
                <div className="flex items-center justify-between">
                  <span className="flex items-center gap-2 font-mono text-[13px] font-semibold tracking-[0.16em] text-white">
                    <span
                      className={cn(
                        "h-2 w-2 rounded-full",
                        armed
                          ? "animate-pulse-rec bg-violet-400 shadow-[0_0_8px_#a78bfa]"
                          : "bg-slate-600",
                      )}
                    />
                    SAVE LAST {formatStop(replaySlice).toUpperCase()}
                  </span>
                  <kbd className="rounded border border-white/20 bg-black/50 px-2 py-0.5 font-mono text-[10px] tracking-[0.14em] text-slate-200">
                    {settings.hotkeySave}
                  </kbd>
                </div>
              </button>

              {/* Magnetic snap slider: 15s -> 10m */}
              <div className="mt-2.5 border border-white/[0.08] bg-black/25 px-3 py-2">
                <div className="relative flex items-center">
                  <div className="pointer-events-none absolute inset-x-0 h-[2px] bg-white/10" />
                  <div
                    className="pointer-events-none absolute left-0 h-[2px] bg-gradient-to-r from-violet-500 to-fuchsia-400 transition-[width] duration-150 ease-out"
                    style={{
                      width: `${(REPLAY_STOPS.indexOf(replaySlice) / (REPLAY_STOPS.length - 1)) * 100}%`,
                    }}
                  />
                  <div className="pointer-events-none absolute inset-x-0 flex justify-between">
                    {REPLAY_STOPS.map((s) => (
                      <span
                        key={s}
                        className={cn(
                          "h-2 w-2 border transition",
                          replaySlice === s
                            ? "border-violet-200 bg-violet-400 shadow-[0_0_8px_rgba(167,139,250,0.9)]"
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
                    value={REPLAY_STOPS.indexOf(replaySlice)}
                    onChange={(e) => {
                      selectReplaySlice(REPLAY_STOPS[Number(e.target.value)] ?? 30);
                    }}
                    aria-label="Replay duration"
                    className="no-drag relative z-10 h-5 w-full cursor-pointer opacity-0"
                  />
                </div>
                <div className="mt-1 flex justify-between font-mono text-[8px] tracking-[0.06em]">
                  {REPLAY_STOPS.map((s) => (
                    <button
                      key={s}
                      type="button"
                      onClick={() => selectReplaySlice(s)}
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
                {replaySlice > settings.bufferSeconds && (
                  <div className="mt-1.5 font-mono text-[9px] text-amber-300/80">
                    Buffer cap is {formatStop(settings.bufferSeconds)} — raise it in Settings → Capture for full {formatStop(replaySlice)}.
                  </div>
                )}
              </div>

              {sessionSaves > 0 && (
                <div className="mt-1.5 flex items-center justify-between border border-white/5 bg-black/25 px-2 py-1.5 font-mono text-[10px] tracking-[0.12em] text-slate-500">
                  <span className="text-slate-400">THIS SESSION</span>
                  <span className="text-lime-300">
                    {sessionSaves} CLIP{sessionSaves === 1 ? "" : "S"} · {formatBytes(sessionBytes)}
                  </span>
                </div>
              )}

            </section>
        </div>
        )}
      </div>

      {miniMode ? (
        <MiniView
          stats={stats}
          settings={settings}
          clips={clips}
          replaySlice={replaySlice}
          busy={busy}
          onReplaySlice={selectReplaySlice}
          onSave={(sec) => void handleSave(sec)}
          onToggleArm={handleToggle}
          onToggleMic={() =>
            void patchSettings({ captureMicrophone: !settings.captureMicrophone })
          }
          onOpenFolder={() => void clipflow.openOutputFolder()}
          onSelectClip={(clip) => {
            toggleMiniMode(false);
            setActiveClip(clip);
          }}
          onExpand={() => toggleMiniMode(false)}
          onOpenHotkeys={() => {
            toggleMiniMode(false);
            openSettingsTo("workflow");
          }}
        />
      ) : (
      <main
        ref={mainRef}
        className="relative z-10 flex-1 overflow-y-auto"
        style={activeClip || settingsOpen || confirmClear || onboarding ? { overflowY: "hidden" } : undefined}
      >
        <div className="mx-auto max-w-[1500px] space-y-3 p-3">
            <section className="panel space-y-2.5 p-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-3">
                  <h2 className="font-mono text-[12px] tracking-[0.28em] text-slate-300">
                    CLIP LIBRARY
                  </h2>
                  <span className="rounded-full border border-white/10 bg-white/5 px-2 py-0.5 font-mono text-[10px] text-slate-500">
                    {clips.length} clips · {formatBytes(totalBytes)}
                  </span>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <input
                    name="clip-filter"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="Filter clips…"
                    className="w-40 rounded-lg border border-white/10 bg-black/40 px-3 py-1.5 font-mono text-[11px] text-slate-200 outline-none transition placeholder:text-slate-600 focus:border-cyan-300/50"
                  />
                  <select
                    value={gameFilter}
                    onChange={(e) => setGameFilter(e.target.value)}
                    title="Filter by game"
                    className="rounded-lg border border-white/10 bg-black/40 px-2.5 py-1.5 font-mono text-[11px] text-slate-300 outline-none transition hover:border-white/25 focus:border-cyan-300/50"
                  >
                    <option value="all" className="bg-[#0a0d1a]">ALL GAMES</option>
                    {games.map((g) => (
                      <option key={g} value={g} className="bg-[#0a0d1a]">
                        {g.toUpperCase()}
                      </option>
                    ))}
                  </select>
                  <select
                    value={sortKey}
                    onChange={(e) => setSortKey(e.target.value as SortKey)}
                    title="Sort clips"
                    className="rounded-lg border border-white/10 bg-black/40 px-2.5 py-1.5 font-mono text-[11px] text-slate-300 outline-none transition hover:border-white/25 focus:border-cyan-300/50"
                  >
                    <option value="newest" className="bg-[#0a0d1a]">NEWEST</option>
                    <option value="oldest" className="bg-[#0a0d1a]">OLDEST</option>
                    <option value="largest" className="bg-[#0a0d1a]">LARGEST</option>
                    <option value="smallest" className="bg-[#0a0d1a]">SMALLEST</option>
                    <option value="longest" className="bg-[#0a0d1a]">LONGEST</option>
                    <option value="shortest" className="bg-[#0a0d1a]">SHORTEST</option>
                  </select>
                  <button
                    onClick={() => setAudioOnly((v) => !v)}
                    title="Only clips with audio"
                    className={cn(
                      "rounded-lg border px-2.5 py-1.5 font-mono text-[11px] tracking-[0.12em] transition",
                      audioOnly
                        ? "border-lime-300/60 bg-lime-400/15 text-lime-100"
                        : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                    )}
                  >
                    ♪ AUDIO
                  </button>
                  <button
                    onClick={() => setFavOnly((v) => !v)}
                    title="Only your favourite clips"
                    className={cn(
                      "rounded-lg border px-2.5 py-1.5 font-mono text-[11px] tracking-[0.12em] transition",
                      favOnly
                        ? "border-amber-300/60 bg-amber-400/15 text-amber-100"
                        : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                    )}
                  >
                    ★ FAVS
                  </button>
                  <button
                    onClick={() => {
                      setSelectMode((v) => !v);
                      setTagAction(null);
                    }}
                    title="Multi-select mode: click cards to select, Ctrl/Shift for ranges"
                    className={cn(
                      "rounded-lg border px-2.5 py-1.5 font-mono text-[11px] tracking-[0.12em] transition",
                      selectMode || selectionCount(selection) > 0
                        ? "border-cyan-300/60 bg-cyan-400/15 text-cyan-100"
                        : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                    )}
                  >
                    ☑ SELECT
                  </button>
                  <button
                    onClick={() => setCompact((v) => !v)}
                    title="Compact grid"
                    className={cn(
                      "rounded-lg border px-2.5 py-1.5 font-mono text-[11px] tracking-[0.12em] transition",
                      compact
                        ? "border-cyan-300/60 bg-cyan-400/15 text-cyan-100"
                        : "border-white/10 text-slate-400 hover:border-white/25 hover:text-slate-200",
                    )}
                  >
                    ▦ COMPACT
                  </button>
                  <button
                    onClick={() => setConfirmClear(true)}
                    disabled={clips.length === 0}
                    title="Delete every clip"
                    className="rounded-lg border border-rose-500/30 px-2.5 py-1.5 font-mono text-[11px] tracking-[0.12em] text-rose-300/90 transition hover:border-rose-400/60 hover:bg-rose-500/10 disabled:opacity-35"
                  >
                    ✕ CLEAR
                  </button>
                  <button
                    onClick={() => void refreshClips()}
                    className="rounded-lg border border-white/10 px-3 py-1.5 font-mono text-[11px] tracking-[0.14em] text-slate-300 transition hover:border-cyan-300/40 hover:text-cyan-200"
                  >
                    RESCAN
                  </button>
                  <button
                    onClick={() => void clipflow.openOutputFolder()}
                    className="rounded-lg border border-white/10 px-3 py-1.5 font-mono text-[11px] tracking-[0.14em] text-slate-300 transition hover:border-cyan-300/40 hover:text-cyan-200"
                  >
                    FOLDER
                  </button>
                </div>
              </div>

              {(selectMode || selectionCount(selection) > 0) && (
                <div className="flex flex-wrap items-center gap-2 rounded-xl border border-cyan-300/25 bg-cyan-400/[0.06] px-3 py-2">
                  <span className="font-mono text-[10px] font-semibold tracking-[0.18em] text-cyan-200">
                    {selectionCount(selection)} SELECTED
                  </span>
                  <div className="h-4 w-px bg-white/10" />
                  <button
                    onClick={() => void setSelectedFavorite(true)}
                    title="Star all selected"
                    className="rounded-lg border border-white/10 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-slate-300 transition hover:border-amber-300/60 hover:text-amber-200"
                  >
                    ★ FAV
                  </button>
                  <button
                    onClick={() => void setSelectedFavorite(false)}
                    title="Unstar all selected"
                    className="rounded-lg border border-white/10 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-slate-300 transition hover:border-white/30 hover:text-slate-100"
                  >
                    ☆ UNFAV
                  </button>
                  <button
                    onClick={() => setTagAction(tagAction === "add" ? null : "add")}
                    title="Add a tag to every selected clip"
                    className={cn(
                      "rounded-lg border px-2 py-1 font-mono text-[10px] tracking-[0.1em] transition",
                      tagAction === "add"
                        ? "border-fuchsia-300/60 bg-fuchsia-500/15 text-fuchsia-100"
                        : "border-white/10 text-slate-300 hover:border-fuchsia-300/50 hover:text-fuchsia-200",
                    )}
                  >
                    # +TAG
                  </button>
                  <button
                    onClick={() => setTagAction(tagAction === "remove" ? null : "remove")}
                    title="Remove a tag from every selected clip"
                    className={cn(
                      "rounded-lg border px-2 py-1 font-mono text-[10px] tracking-[0.1em] transition",
                      tagAction === "remove"
                        ? "border-fuchsia-300/60 bg-fuchsia-500/15 text-fuchsia-100"
                        : "border-white/10 text-slate-300 hover:border-fuchsia-300/50 hover:text-fuchsia-200",
                    )}
                  >
                    # −TAG
                  </button>
                  <button
                    onClick={() => void copySelectedPaths()}
                    title="Copy every selected path as a file drop"
                    className="rounded-lg border border-white/10 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-slate-300 transition hover:border-cyan-300/50 hover:text-cyan-200"
                  >
                    ⧉ PATHS
                  </button>
                  <button
                    onClick={selectAllVisible}
                    disabled={selectionCount(selection) >= filtered.length}
                    title="Select every visible clip"
                    className="rounded-lg border border-white/10 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-slate-300 transition hover:border-white/30 hover:text-slate-100 disabled:opacity-35"
                  >
                    ALL
                  </button>
                  {confirmDeleteSelection ? (
                    <span className="flex items-center gap-1.5">
                      <span className="font-mono text-[10px] tracking-[0.1em] text-rose-200">
                        DELETE {selectionCount(selection)} CLIP
                        {selectionCount(selection) === 1 ? "" : "S"}?
                      </span>
                      <button
                        onClick={() => void deleteSelected()}
                        className="rounded-lg border border-rose-400/70 bg-rose-500/20 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-rose-100 transition hover:bg-rose-500/30"
                      >
                        CONFIRM
                      </button>
                      <button
                        onClick={() => setConfirmDeleteSelection(false)}
                        className="rounded-lg border border-white/10 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-slate-400 transition hover:text-slate-200"
                      >
                        CANCEL
                      </button>
                    </span>
                  ) : (
                    <button
                      onClick={() => setConfirmDeleteSelection(true)}
                      title="Delete every selected clip"
                      className="rounded-lg border border-rose-500/30 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-rose-300 transition hover:border-rose-400/60 hover:bg-rose-500/10"
                    >
                      ✕ DELETE
                    </button>
                  )}
                  <div className="flex-1" />
                  {tagAction && (
                    <form
                      className="flex items-center gap-1"
                      onSubmit={(e) => {
                        e.preventDefault();
                        void applyTagToSelection(tagInput, tagAction === "add");
                      }}
                    >
                      <input
                        autoFocus
                        value={tagInput}
                        onChange={(e) => setTagInput(e.target.value)}
                        placeholder={tagAction === "add" ? "tag to add…" : "tag to remove…"}
                        className="w-36 rounded-lg border border-white/15 bg-black/60 px-2 py-1 font-mono text-[11px] text-slate-200 outline-none transition placeholder:text-slate-600 focus:border-cyan-300/50"
                      />
                      <button
                        type="submit"
                        className="rounded-lg border border-fuchsia-300/40 bg-fuchsia-500/10 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-fuchsia-200 transition hover:bg-fuchsia-500/20"
                      >
                        OK
                      </button>
                    </form>
                  )}
                  <button
                    onClick={clearSelection}
                    title="Clear selection (Esc)"
                    className="rounded-lg border border-white/10 px-2 py-1 font-mono text-[10px] tracking-[0.1em] text-slate-400 transition hover:border-white/30 hover:text-slate-100"
                  >
                    ✕
                  </button>
                </div>
              )}

              {allTags.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="font-mono text-[9px] tracking-[0.18em] text-slate-600">TAGS</span>
                  {allTags.map((t) => (
                    <button
                      key={t}
                      onClick={() => setTagFilter((cur) => (cur === t ? null : t))}
                      className={cn(
                        "rounded-full border px-2.5 py-0.5 font-mono text-[10px] tracking-[0.1em] transition",
                        tagFilter === t
                          ? "border-fuchsia-300/70 bg-fuchsia-500/20 text-fuchsia-100"
                          : "border-white/10 text-slate-400 hover:border-fuchsia-300/40 hover:text-fuchsia-200",
                      )}
                    >
                      #{t}
                    </button>
                  ))}
                  {tagFilter && (
                    <button
                      onClick={() => setTagFilter(null)}
                      className="rounded-full border border-white/10 px-2 py-0.5 font-mono text-[9px] text-slate-500 transition hover:text-slate-200"
                    >
                      CLEAR
                    </button>
                  )}
                </div>
              )}

              {/* Stable references so the memoised ClipCard/GalleryGrid can
                  skip re-rendering when unrelated state changes (stats poll,
                  toasts…). All of these are useCallback-wrapped above. */}
              <GalleryGrid
                clips={visibleClips}
                loading={loadingClips}
                compact={compact}
                selectedPaths={selectedSet}
                selectMode={selectMode}
                onOpen={openClip}
                onSelect={handleCardSelect}
                onCopy={copyClip}
                onReveal={revealClip}
                onOpenExternal={openExternalClip}
                onDelete={deleteClip}
                onToggleFavorite={toggleFavorite}
              />

              {visibleClips.length < filtered.length && (
                <>
                  {/* Infinite-scroll sentinel: auto-loads the next page as it
                      nears the bottom of the viewport (the LOAD MORE button
                      below stays as the explicit fallback). */}
                  <div ref={sentinelRef} className="h-px" aria-hidden />
                  <div className="mt-5 flex flex-col items-center gap-2">
                  <div className="flex items-center gap-2">
                    <button
                      onClick={() => setVisibleCount((c) => c + GALLERY_PAGE_SIZE)}
                      className="rounded-xl border border-cyan-300/40 bg-cyan-400/10 px-5 py-2.5 font-mono text-[11px] font-semibold tracking-[0.2em] text-cyan-100 transition hover:border-cyan-300/70 hover:bg-cyan-400/20 active:scale-[0.98]"
                    >
                      LOAD MORE · +
                      {Math.min(GALLERY_PAGE_SIZE, filtered.length - visibleClips.length)}
                    </button>
                    <button
                      onClick={() => setVisibleCount(filtered.length)}
                      className="rounded-xl border border-white/10 px-4 py-2.5 font-mono text-[11px] tracking-[0.2em] text-slate-400 transition hover:border-white/25 hover:text-slate-200"
                    >
                      LOAD ALL ({filtered.length})
                    </button>
                  </div>
                  <span className="font-mono text-[10px] tracking-[0.16em] text-slate-500">
                    SHOWING {visibleClips.length} OF {filtered.length} FILTERED CLIPS
                  </span>
                  </div>
                </>
              )}
            </section>

        </div>
      </main>
      )}

      {/* Redesigned Settings modal */}
      <SettingsModal
        open={settingsOpen}
        initialCategory={settingsCategory}
        onClose={() => setSettingsOpen(false)}
        onRerunOnboarding={() => {
          setSettingsOpen(false);
          setOnboarding(true);
        }}
        settings={settings}
        stats={stats}
        monitors={monitors}
        version={APP_VERSION}
        native={native}
        power={powerNow}
        backdropMode={backdropMode}
        onBackdropChange={(m) => void applyBackdrop(m)}
        onChange={(p) => void patchSettings(p)}
        onRestartEngine={() => void restartEngine()}
        onOpenFolder={() => void clipflow.openOutputFolder()}
        onChooseFolder={() => void chooseOutputFolder()}
        updateProgress={updateProgress}
        onCheckForUpdates={() => void checkForUpdates()}
        onSimulateDeviceLoss={() => {
          clipflow.simulateDeviceLoss();
          pushToast("warn", "Simulating DXGI_ERROR_ACCESS_LOST", "Rebuilding D3D11 device + duplication…");
        }}
        profilesSlot={
          <ProfilesPanel
            settings={settings}
            foreground={foreground}
            activeProfileId={activeProfileId}
            onChange={(p) => void patchSettings(p)}
            onApplyProfile={(id) => void applyProfile(id)}
            onSaveProfile={saveProfile}
            onDeleteProfile={(id) => void deleteProfile(id)}
            onSetProfileMap={(map) => void setProfileMap(map)}
            onRefreshForeground={() => void refreshForeground()}
          />
        }
        pipelineSlot={<PipelinePanel stats={stats} />}
        statsSlot={<StatsPanel clips={clips} />}
      />

      {/* Background share jobs + Toasts */}
      <div className="pointer-events-none fixed bottom-4 right-4 z-[60] flex w-80 flex-col gap-2">
        {shareJobs.map((job) => {
          const terminal = job.stage === "done" || job.stage === "error";
          return (
            <div
              key={job.jobId}
              className="pointer-events-auto border border-violet-400/35 bg-[#14161f]/95 p-3 font-mono text-[10px] text-slate-200 shadow-xl"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="truncate font-semibold text-violet-200">{job.fileName}</span>
                {terminal && (
                  <button
                    type="button"
                    onClick={() => setShareJobs((prev) => prev.filter((j) => j.jobId !== job.jobId))}
                    className="shrink-0 px-1 text-slate-400 hover:text-white"
                    aria-label="Dismiss upload"
                  >
                    ✕
                  </button>
                )}
              </div>
              {job.stage === "trimming" && <div className="mt-1 text-violet-300">Trimming in background…</div>}
              {job.stage === "uploading" && (
                <>
                  <div className="mt-1 flex justify-between text-violet-300">
                    <span>Uploading in background</span>
                    <span>{job.percent}%</span>
                  </div>
                  <div className="mt-1.5 h-1 w-full bg-white/10">
                    <div className="h-full bg-violet-400" style={{ width: `${Math.max(2, job.percent)}%` }} />
                  </div>
                </>
              )}
              {job.stage === "done" && job.url && (
                <div className="mt-2 flex gap-1.5">
                  <input
                    readOnly
                    value={job.url}
                    onFocus={(e) => e.currentTarget.select()}
                    className="min-w-0 flex-1 border border-white/10 bg-black/40 px-2 py-1 text-slate-100 outline-none"
                  />
                  <button
                    type="button"
                    onClick={() => void navigator.clipboard?.writeText(job.url!)}
                    className="shrink-0 border border-violet-400/50 bg-violet-500/25 px-2 py-1 text-violet-100 hover:bg-violet-500/35"
                  >
                    COPY
                  </button>
                </div>
              )}
              {job.stage === "error" && (
                <div className="mt-1 break-words text-rose-300">{job.error ?? "Upload failed"}</div>
              )}
            </div>
          );
        })}
        {toasts.map((t) => (
          <div
            key={t.id}
            className={cn(
              "animate-toast pointer-events-auto rounded-xl border px-3.5 py-2.5 backdrop-blur-lg",
              TONE_STYLES[t.tone],
            )}
          >
            <div className="font-mono text-[11px] font-semibold tracking-[0.12em]">
              {t.title}
            </div>
            {t.body && (
              <div className="mt-1 break-words font-mono text-[10px] opacity-70">{t.body}</div>
            )}
          </div>
        ))}
      </div>

      {activeClip && (
        <ClipTrimmerModal
          key={activeClip.path}
          clip={activeClip}
          flushMs={activeFlushMs}
          busy={busy}
          onClose={() => setActiveClip(null)}
          onCopy={() => copyClip(activeClip)}
          onReveal={() => revealClip(activeClip)}
          onOpenExternal={() => void openExternalClip(activeClip)}
          onRename={(name) => void renameClip(activeClip, name)}
          onSnapshot={(png) => void snapshotClip(activeClip, png)}
          onSplit={(t) => void splitClip(t)}
          onExportGif={(start, end, width, fps) => void exportGif(start, end, width, fps)}
          onDiscard={async () => {
            await deleteClip(activeClip);
            setActiveClip(null);
          }}
          onSaveTrimmed={saveTrimmed}
          onSaveAndShare={saveAndShare}
          onToggleFavorite={() => toggleFavorite(activeClip)}
          onUpdateTags={(tags) => updateTags(activeClip, tags)}
        />
      )}

      {/* Clear-library confirm */}
      {confirmClear && (
        <div className="fixed inset-0 z-[55] flex items-center justify-center p-4">
          <div
            className="animate-fade absolute inset-0 bg-[#04050c]/80 backdrop-blur-sm"
            onClick={() => setConfirmClear(false)}
          />
          <div className="animate-pop panel relative z-10 w-full max-w-sm rounded-2xl p-5">
            <div className="font-mono text-[12px] font-semibold tracking-[0.2em] text-rose-300">
              DELETE EVERYTHING?
            </div>
            <p className="mt-2 text-[12px] leading-relaxed text-slate-400">
              This permanently removes all {clips.length} clip
              {clips.length === 1 ? "" : "s"} from the Sub Shots folder. This cannot
              be undone.
            </p>
            <div className="mt-4 flex justify-end gap-2">
              <button
                onClick={() => setConfirmClear(false)}
                className="rounded-lg border border-white/10 px-3 py-1.5 font-mono text-[11px] tracking-[0.14em] text-slate-300 transition hover:border-white/30 hover:text-slate-100"
              >
                CANCEL
              </button>
              <button
                onClick={() => void clearLibrary()}
                disabled={busy}
                className="rounded-lg border border-rose-500/50 bg-rose-500/15 px-3 py-1.5 font-mono text-[11px] font-semibold tracking-[0.14em] text-rose-100 transition hover:bg-rose-500/25 disabled:opacity-50"
              >
                DELETE ALL
              </button>
            </div>
          </div>
        </div>
      )}

      {/* First-run onboarding: quick setup */}
      {onboarding && (
        <OnboardingOverlay
          settings={settings}
          onChange={(p) => void patchSettings(p)}
          onChooseFolder={() => void chooseOutputFolder()}
          onDone={() => {
            setOnboarding(false);
            try {
              localStorage.setItem("subshots.onboarding.v2", "1");
            } catch {
              /* ignore */
            }
          }}
        />
      )}
    </div>
  );
}

/** Live view of the capture -> encode -> buffer -> mux pipeline (compact). */
function PipelinePanel({ stats }: { stats: EngineStats }) {
  const armed = stats.state === "buffering" || stats.state === "flushing";
  const stages = [
    {
      name: "DXGI Desktop Duplication",
      detail: `${stats.width || "—"}×${stats.height || "—"} BGRA · ${stats.gpu_submit_ms_avg.toFixed(2)} ms acquire`,
      ok: armed,
    },
    {
      name: "D3D11 Video Processor",
      detail: "BGRA → NV12 · GPU colour convert, zero copy",
      ok: armed,
    },
    {
      name: `${stats.encoder.codec} hardware MFT`,
      detail: `${stats.encoder.friendly_name} · ${stats.encode_ms_avg.toFixed(2)} ms/frame`,
      ok: armed,
    },
    {
      name: "Rolling ring buffer",
      detail: `${formatDuration(stats.buffered_seconds)} · ${formatBytes(stats.ring_bytes)} · GOP-aligned eviction`,
      ok: stats.ring_bytes > 0,
    },
    {
      name: "WASAPI loopback + AAC",
      detail: stats.audio_error
        ? stats.audio_error
        : stats.audio_system
          ? `48 kHz stereo · drift ${stats.audio_drift_ms.toFixed(2)} ms`
          : "disabled",
      ok: stats.audio_system && armed && !stats.audio_error,
    },
    {
      name: "MP4 sink writer",
      detail: "Pass-through mux on hotkey · < 50 ms target",
      ok: armed,
    },
  ];

  return (
    <section className="p-1">
      <h3 className="font-mono text-[10px] tracking-[0.24em] text-lime-300">
        LIVE PIPELINE
      </h3>
      <div className="mt-2 grid gap-x-5 gap-y-1 sm:grid-cols-2 xl:grid-cols-3">
        {stages.map((s) => (
          <div key={s.name} className="flex items-start gap-2">
            <span
              className={cn(
                "mt-1 h-1.5 w-1.5 shrink-0",
                s.ok ? "bg-lime-400 shadow-[0_0_8px_#76ff9c]" : "bg-slate-700",
              )}
            />
            <div className="min-w-0 flex-1 leading-tight">
              <div className="text-[10px] font-medium text-slate-200">{s.name}</div>
              <div className="truncate font-mono text-[9px] text-slate-500">{s.detail}</div>
            </div>
          </div>
        ))}
      </div>

      <div className="mt-2 grid grid-cols-2 gap-1.5 font-mono text-[9px] sm:max-w-xs">
        <div className="border border-white/5 bg-black/25 px-2 py-1.5">
          <div className="tracking-[0.14em] text-slate-600">RING FRAMES</div>
          <div className="mt-0.5 text-slate-200">{stats.ring_frames}</div>
        </div>
        <div className="border border-white/5 bg-black/25 px-2 py-1.5">
          <div className="tracking-[0.14em] text-slate-600">DEVICE RESETS</div>
          <div className="mt-0.5 text-slate-200">{stats.device_resets}</div>
        </div>
      </div>
    </section>
  );
}

/** First-run screen: 2-step setup matching Browser Charcoal + violet theme. */
function OnboardingOverlay({
  settings,
  onChange,
  onChooseFolder,
  onDone,
}: {
  settings: AppSettings;
  onChange: (patch: Partial<AppSettings>) => void;
  onChooseFolder: () => void;
  onDone: () => void;
}) {
  return (
    <div className="no-drag fixed inset-0 z-[80] overflow-y-auto p-4">
      <div className="animate-fade fixed inset-0 bg-black/60 backdrop-blur-md" />
      <div className="relative flex min-h-full items-center justify-center">
      <div className="animate-pop relative z-10 w-full max-w-xl border border-white/12 bg-[#17191F]/95 p-6 shadow-[0_32px_90px_-20px_rgba(0,0,0,0.9)] backdrop-blur-xl">
        {/* Header */}
        <div className="flex items-center justify-between gap-4 border-b border-white/[0.08] pb-4">
          <div className="flex items-center gap-3.5">
            <img
              src={brandStamp}
              alt="Sub Shots"
              className="h-12 w-12 shrink-0 object-contain drop-shadow-[0_0_20px_rgba(139,92,246,0.65)]"
            />
            <div>
              <div className="font-mono text-lg font-bold tracking-[0.24em] text-white">
                SUB SHOTS
              </div>
              <div className="mt-0.5 font-mono text-[9px] tracking-[0.18em] text-slate-500">
                QUICK SETUP
              </div>
            </div>
          </div>
        </div>

        <p className="mt-4 text-[12px] leading-relaxed text-slate-400">
          GPU ring buffer to MP4 in one hotkey. Clips stay local on this PC — use <span className="text-slate-200">Save &amp; Share</span> inside Quick Trim whenever you want a 24h link (no account needed).
        </p>

        <div className="mt-4 space-y-2.5">
          <div className="flex items-center justify-between gap-3 border border-white/[0.08] bg-black/20 px-3.5 py-2.5">
            <div className="min-w-0">
              <div className="font-mono text-[10px] tracking-[0.14em] text-slate-400">
                OUTPUT FOLDER
              </div>
              <div className="mt-0.5 truncate font-mono text-[11px] text-slate-200">
                {settings.outputDir}
              </div>
            </div>
            <button
              type="button"
              onClick={onChooseFolder}
              className="shrink-0 border border-white/15 bg-white/5 px-3 py-1.5 font-mono text-[10px] tracking-[0.14em] text-slate-200 transition hover:border-violet-400/50 hover:text-white"
            >
              CHANGE
            </button>
          </div>

          <div className="flex items-center justify-between gap-3 border border-white/[0.08] bg-black/20 px-3.5 py-2.5">
            <div>
              <div className="font-mono text-[10px] tracking-[0.14em] text-slate-400">
                VIDEO CODEC
              </div>
              <div className="mt-0.5 text-[11px] text-slate-500">
                H.265 (HEVC) saves ~35% space at the same quality.
              </div>
            </div>
            <div className="flex gap-1">
              {(["hevc", "h264"] as const).map((c) => (
                <button
                  key={c}
                  type="button"
                  onClick={() => onChange({ codec: c })}
                  className={cn(
                    "border px-2.5 py-1 font-mono text-[10px] tracking-[0.1em] transition",
                    settings.codec === c
                      ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                      : "border-white/10 text-slate-400 hover:text-slate-200",
                  )}
                >
                  {c === "hevc" ? "H.265" : "H.264"}
                </button>
              ))}
            </div>
          </div>

          <div className="flex items-center justify-between gap-3 border border-white/[0.08] bg-black/20 px-3.5 py-2.5">
            <div>
              <div className="font-mono text-[10px] tracking-[0.14em] text-slate-400">
                MICROPHONE
              </div>
              <div className="mt-0.5 text-[11px] text-slate-500">
                Toggle anytime from the main page too.
              </div>
            </div>
            <button
              type="button"
              onClick={() => onChange({ captureMicrophone: !settings.captureMicrophone })}
              className={cn(
                "border px-3 py-1 font-mono text-[10px] tracking-[0.14em] transition",
                settings.captureMicrophone
                  ? "border-violet-400/60 bg-violet-500/20 text-violet-100"
                  : "border-white/10 text-slate-400 hover:text-slate-200",
              )}
            >
              {settings.captureMicrophone ? "ON" : "OFF"}
            </button>
          </div>
        </div>

        <div className="mt-5 flex items-center justify-end gap-3 border-t border-white/[0.08] pt-4">
          <button
            type="button"
            onClick={onDone}
            className="border border-violet-400/60 bg-violet-500/25 px-5 py-2 font-mono text-[11px] font-semibold tracking-[0.16em] text-white transition hover:bg-violet-500/35"
          >
            START SUB SHOTS
          </button>
        </div>

        <div className="mt-4 font-mono text-[9px] tracking-[0.12em] text-slate-600">
          SUB SHOTS · SAVE HOTKEY: {settings.hotkeySave.toUpperCase()}
        </div>
      </div>
      </div>
    </div>
  );
}
