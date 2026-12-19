import { useState } from "react";
import { useCaptureDraft, useRestoredDraft } from "../lib/studioDraft";
import type {
  AppSettings,
  CaptureProfile,
  ForegroundGame,
  ProfileMapEntry,
} from "../lib/types";
import { cn } from "../utils/cn";

interface Props {
  settings: AppSettings;
  foreground: ForegroundGame | null;
  activeProfileId: string | null;
  onChange: (patch: Partial<AppSettings>) => void;
  onApplyProfile: (profileId: string) => void;
  /** Resolves true when the profile was persisted successfully. */
  onSaveProfile: (profile: CaptureProfile) => Promise<boolean>;
  onDeleteProfile: (profileId: string) => void;
  onSetProfileMap: (map: ProfileMapEntry[]) => void;
  onRefreshForeground: () => void;
}

function slugify(s: string): string {
  return s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** One profile row: name, summary, APPLY / EDIT / DELETE. */
function ProfileCard({
  profile,
  active,
  canDelete,
  onApply,
  onEdit,
  onDelete,
}: {
  profile: CaptureProfile;
  active: boolean;
  canDelete: boolean;
  onApply: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  return (
    <div
      className={cn(
        "flex items-center justify-between gap-3 border px-3 py-2.5 transition",
        active
          ? "border-violet-400/50 bg-violet-500/12"
          : "border-white/[0.08] bg-black/20 hover:border-white/20",
      )}
    >
      <div className="min-w-0">
        <div className="flex items-center gap-2">
          <span className="truncate text-[13px] font-medium text-slate-100">
            {profile.name}
          </span>
          {active && (
            <span className="border border-violet-400/50 bg-violet-500/20 px-1.5 py-0.5 font-mono text-[9px] tracking-[0.14em] text-violet-200">
              ACTIVE
            </span>
          )}
          {profile.id === "default" && (
            <span className="border border-white/15 bg-white/5 px-1.5 py-0.5 font-mono text-[9px] tracking-[0.12em] text-slate-300">
              FALLBACK
            </span>
          )}
        </div>
        <div className="mt-0.5 truncate font-mono text-[10px] text-slate-500">
          {profile.bufferSeconds >= 60
            ? `${profile.bufferSeconds / 60}m`
            : `${profile.bufferSeconds}s`}{" "}
          buffer · {profile.targetFps} fps · {(profile.bitrateKbps / 1000).toFixed(0)} Mb/s ·{" "}
          {profile.codec.toUpperCase()}
        </div>
      </div>
      <div className="flex shrink-0 gap-1.5">
        <button
          onClick={onApply}
          className="border border-violet-400/40 bg-violet-500/15 px-2.5 py-1 font-mono text-[10px] tracking-[0.12em] text-violet-100 transition hover:bg-violet-500/25"
        >
          {active ? "RE-APPLY" : "APPLY"}
        </button>
        <button
          onClick={onEdit}
          title="Edit profile"
          className="rounded-md border border-white/10 px-2 py-1 font-mono text-[10px] text-slate-300 transition hover:border-white/30 hover:text-slate-100"
        >
          EDIT
        </button>
        <button
          onClick={onDelete}
          disabled={!canDelete}
          title="Delete profile"
          className="rounded-md border border-rose-500/30 px-2 py-1 font-mono text-[10px] text-rose-300/90 transition hover:border-rose-400/60 hover:bg-rose-500/10 disabled:opacity-30"
        >
          ✕
        </button>
      </div>
    </div>
  );
}

/** Create / edit form for one profile. */
function ProfileEditor({
  profile,
  onSave,
  onCancel,
}: {
  profile: CaptureProfile;
  onSave: (p: CaptureProfile) => void;
  onCancel: () => void;
}) {
  const key = `profile:${profile.id}`;
  const previous = useRestoredDraft<CaptureProfile>(key) ?? profile;
  const [name, setName] = useState(previous.name);
  const [bufferSeconds, setBufferSeconds] = useState(previous.bufferSeconds || 60);
  const [targetFps, setTargetFps] = useState(previous.targetFps || 60);
  const [bitrateKbps, setBitrateKbps] = useState(previous.bitrateKbps || 12_000);
  const [codec, setCodec] = useState<"h264" | "hevc" | "av1">(previous.codec || "hevc");
  useCaptureDraft(key, () => ({ id: profile.id, name, bufferSeconds, targetFps, bitrateKbps, codec }));

  const save = () => {
    const trimmed = name.trim();
    if (!trimmed) return;
    onSave({
      id: profile.id || slugify(trimmed) || `profile-${Date.now()}`,
      name: trimmed,
      bufferSeconds,
      targetFps,
      bitrateKbps,
      codec,
    });
  };

  const selectCls =
    "rounded-md border border-white/10 bg-black/50 px-2 py-1 font-mono text-[11px] text-slate-200 outline-none focus:border-violet-400/60";

  return (
    <div className="mt-2 border border-violet-400/30 bg-violet-500/8 p-3">
      <div className="flex items-center gap-2">
        <input
          name="profile-name"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="Profile name"
          className="flex-1 rounded-md border border-white/10 bg-black/50 px-2.5 py-1.5 font-mono text-[12px] text-slate-100 outline-none transition placeholder:text-slate-600 focus:border-violet-400/60"
        />
        {profile.id && (
          <span className="shrink-0 font-mono text-[9px] tracking-[0.12em] text-slate-600">
            {profile.id}
          </span>
        )}
      </div>

      <div className="mt-2.5 flex flex-wrap items-center gap-x-4 gap-y-2">
        <label className="flex items-center gap-1.5 font-mono text-[10px] tracking-[0.12em] text-slate-500">
          BUFFER
          <select
            name="profile-buffer"
            value={bufferSeconds}
            onChange={(e) => setBufferSeconds(Number(e.target.value))}
            className={selectCls}
          >
            {[15, 30, 60, 120, 180, 300].map((s) => (
              <option key={s} value={s} className="bg-[#17191F]">
                {s >= 60 ? `${s / 60}m` : `${s}s`}
              </option>
            ))}
          </select>
        </label>
        <label className="flex items-center gap-1.5 font-mono text-[10px] tracking-[0.12em] text-slate-500">
          FPS
          <select
            name="profile-fps"
            value={targetFps}
            onChange={(e) => setTargetFps(Number(e.target.value))}
            className={selectCls}
          >
            {[30, 60, 120, 144].map((f) => (
              <option key={f} value={f} className="bg-[#17191F]">
                {f}
              </option>
            ))}
          </select>
        </label>
        <label className="flex items-center gap-1.5 font-mono text-[10px] tracking-[0.12em] text-slate-500">
          CODEC
          <select
            name="profile-codec"
            value={codec}
            onChange={(e) => setCodec(e.target.value as "h264" | "hevc" | "av1")}
            className={selectCls}
          >
            <option value="h264" className="bg-[#17191F]">H.264</option>
            <option value="hevc" className="bg-[#17191F]">H.265 (HEVC)</option>
            <option value="av1" className="bg-[#17191F]">AV1 (HW)</option>
          </select>
        </label>
        <label className="flex items-center gap-2 font-mono text-[10px] tracking-[0.12em] text-slate-500">
          <span className="w-14">{(bitrateKbps / 1000).toFixed(0)} Mb/s</span>
          <input
            type="range"
            className="cf-range w-28"
            min={3000}
            max={60000}
            step={1000}
            value={bitrateKbps}
            onChange={(e) => setBitrateKbps(Number(e.target.value))}
          />
        </label>
      </div>

      <div className="mt-3 flex justify-end gap-2">
        <button
          onClick={onCancel}
          className="rounded-lg border border-white/10 px-3 py-1.5 font-mono text-[11px] tracking-[0.14em] text-slate-300 transition hover:border-white/30 hover:text-slate-100"
        >
          CANCEL
        </button>
        <button
          onClick={save}
          disabled={!name.trim()}
          className="rounded-lg border border-lime-300/50 bg-lime-400/15 px-3 py-1.5 font-mono text-[11px] font-semibold tracking-[0.14em] text-lime-100 transition hover:bg-lime-400/25 disabled:opacity-40"
        >
          SAVE PROFILE
        </button>
      </div>
    </div>
  );
}

export default function ProfilesPanel({
  settings,
  activeProfileId,
  onApplyProfile,
  onSaveProfile,
  onDeleteProfile,
}: Props) {
  const previous = useRestoredDraft<CaptureProfile | null>("editing");
  const [editing, setEditing] = useState<CaptureProfile | null>(previous ?? null);
  useCaptureDraft("editing", () => editing);

  return (
    <section className="space-y-3">
      <p className="text-[12px] leading-relaxed text-slate-400">
        Edit <span className="text-slate-100">Default</span> or create custom profiles, then switch them from the top bar. Everything persists in <span className="font-mono text-[11px] text-slate-300">%APPDATA%\SubShots\settings.json</span> across updates.
      </p>

      <div className="mt-3 space-y-2">
        {settings.profiles.map((p) => (
          <ProfileCard
            key={p.id}
            profile={p}
            active={activeProfileId === p.id}
            canDelete={settings.profiles.length > 1 && p.id !== "default"}
            onApply={() => onApplyProfile(p.id)}
            onEdit={() => setEditing({ ...p })}
            onDelete={() => onDeleteProfile(p.id)}
          />
        ))}
      </div>

      {editing && (
        <ProfileEditor
          key={editing.id}
          profile={editing}
          onSave={async (p) => {
            const ok = await onSaveProfile(p);
            if (ok) setEditing(null);
          }}
          onCancel={() => setEditing(null)}
        />
      )}

      <button
        onClick={() =>
          setEditing({
            id: "",
            name: "",
            bufferSeconds: 60,
            targetFps: 60,
            bitrateKbps: 12_000,
            codec: "hevc",
          })
        }
        className="mt-2 w-full border border-violet-400/40 bg-violet-500/12 px-3 py-2 font-mono text-[11px] tracking-[0.16em] text-violet-100 transition hover:border-violet-300/70 hover:bg-violet-500/20"
      >
        + NEW PROFILE
      </button>
    </section>
  );
}
