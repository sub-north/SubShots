import { useEffect, useState } from "react";
import { clipflow } from "../lib/bridge";
import type { ClipMetadata } from "../lib/types";
import { cn } from "../utils/cn";

type Inventory = { bucket: string; player: string; limitMiB: number; items: { id: string; bytes: number }[] };
type Setup = { linked: boolean; publisherReady?: boolean; stage?: "select" | "billing" | "approve" | "setup" | "ready"; accounts?: { id: string; name: string }[]; account?: string };

async function action<T>(action: string, fields: Record<string, unknown> = {}): Promise<T> {
  const invoke = window.__TAURI__?.core?.invoke;
  if (!invoke) throw new Error("Sharing requires the Sub Shots desktop app");
  return invoke<T>("share_action", { request: { ...fields, action } });
}

const btn =
  "border border-white/15 bg-white/5 px-2.5 py-1 font-mono text-[10px] tracking-[0.1em] text-slate-200 transition hover:border-cyan-300/50 hover:bg-cyan-400/10 hover:text-cyan-100 disabled:cursor-not-allowed disabled:opacity-40";
const btnPrimary =
  "border border-violet-400/50 bg-violet-500/20 px-2.5 py-1 font-mono text-[10px] tracking-[0.1em] text-violet-100 transition hover:border-violet-300/70 hover:bg-violet-500/30 disabled:cursor-not-allowed disabled:opacity-40";
const input = "border border-white/10 bg-black/40 px-2 py-1 font-mono text-[10px] text-slate-200 outline-none focus:border-cyan-300/50";
const label = "flex items-center gap-1.5 font-mono text-[9px] uppercase tracking-[0.1em] text-slate-500";

interface Props {
  clips: ClipMetadata[];
  mode: string;
  onMode: (mode: string) => void;
  open: boolean;
  onOpen: (open: boolean) => void;
}

export default function Sharing({ clips, mode, onMode, open, onOpen }: Props) {
  const [busy, working] = useState(false);
  const [message, notify] = useState("");
  const [inv, inventory] = useState<Inventory>();
  const [linked, link] = useState(false);
  const [account, A] = useState("");
  const [bucket, B] = useState("");
  const [player, P] = useState("");
  const [client, C] = useState("");
  const [token, T] = useState("");
  const [advanced, F] = useState(false);
  const [path, S] = useState("");
  const [days, D] = useState(7);
  const [limit, L] = useState(1024);
  const [trim, M] = useState(false);
  const [start, X] = useState(0);
  const [end, Y] = useState(0);
  const [url, U] = useState("");
  const [confirmDelete, confirm] = useState("");
  const [setup, setSetup] = useState<Setup>({ linked: false });
  const [signedUp, setSignedUp] = useState(false);

  const run = async (fn: () => Promise<void>) => {
    working(true);
    notify("");
    try {
      await fn();
    } catch (e) {
      notify(String(e));
    } finally {
      working(false);
    }
  };
  const choose = (value: string) => {
    localStorage.setItem("subclips-sharing-mode", value);
    onMode(value);
  };
  const update = (data: Inventory) => {
    inventory(data);
    L(data.limitMiB);
    link(true);
  };
  const sync = async (s: Setup) => {
    setSetup(s);
    link(s.linked);
    if (s.linked) update(await action("list"));
  };
  const advance = (name: string, fields: Record<string, unknown> = {}) => void run(async () => sync(await action<Setup>(name, fields)));
  const openSharing = () =>
    void run(async () => {
      choose("share");
      onOpen(true);
      await sync(await action<Setup>("status"));
    });

  useEffect(() => {
    if (!open || !window.__TAURI__?.core?.invoke) return;
    let active = true;
    void (async () => {
      try {
        const s = await action<Setup>("status");
        if (active) await sync(s);
      } catch (e) {
        if (active) notify(String(e));
      }
    })();
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const stateLabel = busy ? "WORKING…" : linked ? "LINKED" : mode === "share" ? "NOT LINKED" : "LOCAL ONLY";

  return (
    <section className="panel p-3" aria-label="Sharing">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <h3 className="font-mono text-[11px] tracking-[0.24em] text-violet-300">SHARING · PRIVATE 1-TO-1 LINKS</h3>
          <span
            className={cn(
              "border px-1.5 py-0.5 font-mono text-[9px] tracking-[0.12em]",
              linked
                ? "border-lime-400/40 bg-lime-400/10 text-lime-200"
                : "border-white/10 bg-white/5 text-slate-500",
            )}
          >
            {stateLabel}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {!linked && mode !== "share" && (
            <button className={btn} disabled={busy} onClick={() => choose("local")}>
              LOCAL ONLY
            </button>
          )}
          <button className={open ? btn : btnPrimary} disabled={busy} onClick={() => (open ? onOpen(false) : openSharing())}>
            {open ? "CLOSE SHARING" : linked ? "MANAGE SHARING" : "CONNECT / CREATE CLOUDFLARE"}
          </button>
        </div>
      </div>
      {!open && (
        <p className="mt-1.5 font-mono text-[10px] leading-relaxed text-slate-500">
          Optional. Local recording works with no account. Connect your own Cloudflare account to send private expiring watch links to one person at a time.
        </p>
      )}

      {open && (
        <fieldset disabled={busy} className="mt-3 space-y-2">
          {!linked && (
            <>
              {!setup.stage && (
                <div className="space-y-2 border border-white/5 bg-black/25 p-2.5">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      className={btnPrimary}
                      onClick={() =>
                        void run(async () => {
                          await action("signup");
                          setSignedUp(true);
                        })
                      }
                    >
                      CREATE CLOUDFLARE ACCOUNT ↗
                    </button>
                    <button className={btnPrimary} disabled={setup.publisherReady === false} onClick={() => advance("connect")}>
                      {signedUp ? "CONTINUE AFTER SIGNUP" : "LINK EXISTING ACCOUNT"}
                    </button>
                    <a
                      className={btn}
                      href="https://dash.cloudflare.com/sign-up"
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      CLOUDFLARE SIGN-UP ↗
                    </a>
                    <a
                      className={btn}
                      href="https://dash.cloudflare.com/login"
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      CLOUDFLARE LOGIN ↗
                    </a>
                  </div>
                  {setup.publisherReady === false && (
                    <p className="font-mono text-[10px] text-amber-300/90">
                      Public linking is awaiting Sub Shots publisher registration. The advanced path below still works.
                    </p>
                  )}
                  {signedUp && (
                    <p className="font-mono text-[10px] text-cyan-200">
                      Verify your email in the browser, then return here and choose Continue after signup.
                    </p>
                  )}
                  <details className="border-t border-white/5 pt-2">
                    <summary className="cursor-pointer font-mono text-[10px] tracking-[0.12em] text-slate-400">
                      ADVANCED SETTINGS
                    </summary>
                    <div className="mt-2 flex flex-wrap gap-2">
                      {([
                        ["Account ID", account, A],
                        ["Bucket", bucket, B],
                        ["Player HTTPS origin", player, P],
                      ] as const).map(([name, value, set]) => (
                        <label key={name} className={label}>
                          {name}
                          <input className={input} value={value} onChange={(e) => set(e.target.value.trim())} />
                        </label>
                      ))}
                      <label className={cn(label, "w-full")}>
                        <input type="checkbox" checked={advanced} onChange={(e) => F(e.target.checked)} /> Advanced bucket token
                      </label>
                      {advanced ? (
                        <label className={label}>
                          Bucket-scoped API token
                          <input className={input} type="password" value={token} onChange={(e) => T(e.target.value)} />
                        </label>
                      ) : (
                        <label className={label}>
                          Public client ID
                          <input className={input} value={client} onChange={(e) => C(e.target.value.trim())} />
                        </label>
                      )}
                      <button
                        className={btn}
                        onClick={() =>
                          void run(async () => {
                            try {
                              update(await action(advanced ? "fallback" : "oauth", { account, bucket, player, client, token: advanced ? token : "" }));
                            } finally {
                              T("");
                            }
                          })
                        }
                      >
                        LINK CLOUDFLARE
                      </button>
                    </div>
                  </details>
                </div>
              )}
              {setup.stage === "select" && (
                <div className="flex flex-wrap items-center gap-1.5 border border-white/5 bg-black/25 p-2.5">
                  <span className="font-mono text-[10px] tracking-[0.1em] text-slate-400">CHOOSE YOUR CLOUDFLARE ACCOUNT</span>
                  {setup.accounts?.map((a) => (
                    <button key={a.id} className={btn} onClick={() => advance("select", { account: a.id })}>
                      {a.name}
                    </button>
                  ))}
                </div>
              )}
              {setup.stage === "billing" && (
                <div className="space-y-2 border border-white/5 bg-black/25 p-2.5">
                  <p className="font-mono text-[10px] leading-relaxed text-slate-400">
                    Cloudflare requires an R2 subscription. Review the terms and approve activation in your browser. Usage above the included allowance can incur charges.
                  </p>
                  <div className="flex flex-wrap gap-1.5">
                    <button className={btnPrimary} onClick={() => advance("billing")}>
                      REVIEW BILLING IN CLOUDFLARE ↗
                    </button>
                    <button className={btn} onClick={() => advance("recheck")}>
                      CHECK ACTIVATION
                    </button>
                  </div>
                </div>
              )}
              {(setup.stage === "approve" || setup.stage === "setup") && (
                <div className="space-y-2 border border-white/5 bg-black/25 p-2.5">
                  <p className="font-mono text-[10px] leading-relaxed text-slate-400">
                    Set up a private clip bucket, web player and hourly expiry cleanup in {setup.accounts?.find((a) => a.id === setup.account)?.name || "your account"}. Sub Shots will register a workers.dev address if needed. Storage, requests and scheduled runs may incur charges.
                  </p>
                  <button className={btnPrimary} onClick={() => advance("provision", { approved: true })}>
                    {setup.stage === "setup" ? "RESUME SHARING SETUP" : "APPROVE SHARING SETUP"}
                  </button>
                </div>
              )}
              {setup.stage && (
                <button className={btn} onClick={() => advance("unlink")}>
                  DISCONNECT ON THIS PC
                </button>
              )}
            </>
          )}

          {linked && (
            <div className="space-y-2 border border-white/5 bg-black/25 p-2.5">
              <div className="flex flex-wrap items-center gap-2">
                <button className={btn} onClick={() => run(async () => update(await action("list")))}>
                  REFRESH STORAGE
                </button>
                {inv && (
                  <span className="font-mono text-[10px] text-slate-400">
                    {inv.bucket} · {(inv.items.reduce((n, i) => n + i.bytes, 0) / 1048576).toFixed(1)} MiB used
                  </span>
                )}
                {inv && (
                  <label className={label}>
                    LIMIT (MIB)
                    <input type="number" className={input} value={limit} onChange={(e) => L(Number(e.target.value))} />
                    <button className={btn} onClick={() => run(async () => update(await action("limit", { limitMiB: limit })))}>
                      SAVE LIMIT
                    </button>
                  </label>
                )}
              </div>
              {inv && (
                <>
                  <div className="flex flex-wrap items-end gap-2">
                    <label className={label}>
                      CLIP
                      <select
                        className={input}
                        value={path}
                        onChange={(e) => {
                          S(e.target.value);
                          X(0);
                          Y(clips.find((c) => c.path === e.target.value)?.duration_seconds || 0);
                          U("");
                        }}
                      >
                        <option value="">Select recording</option>
                        {clips
                          .filter((c) => c.path.toLowerCase().endsWith(".mp4"))
                          .map((c) => (
                            <option key={c.path} value={c.path}>
                              {c.file_name}
                            </option>
                          ))}
                      </select>
                    </label>
                    <label className={cn(label, "pb-1")}>
                      <input type="checkbox" checked={trim} onChange={(e) => M(e.target.checked)} /> Trim a copy
                    </label>
                    {trim && (
                      <>
                        <label className={label}>
                          START (S)
                          <input className={input} type="number" value={start} onChange={(e) => X(+e.target.value)} />
                        </label>
                        <label className={label}>
                          END (S)
                          <input className={input} type="number" value={end} onChange={(e) => Y(+e.target.value)} />
                        </label>
                      </>
                    )}
                    <label className={label}>
                      LINK EXPIRES IN
                      <input className={input} type="number" min="1" max="30" value={days} onChange={(e) => D(+e.target.value)} />
                      DAYS
                    </label>
                    <button
                      className={btnPrimary}
                      disabled={!path}
                      onClick={() =>
                        run(async () => {
                          if (!Number.isInteger(days) || days < 1 || days > 30) throw Error("Choose 1–30 days.");
                          if (trim && !(start >= 0 && end > start && end <= (clips.find((c) => c.path === path)?.duration_seconds || 0))) throw Error("Check the trim range.");
                          const upload = trim ? (await clipflow.trimClip(path, start, end, false)).path : path;
                          const result = await action<{ url: string }>("upload", { path: upload, days });
                          U(result.url);
                          update(await action("list"));
                        })
                      }
                    >
                      UPLOAD SELECTED CLIP
                    </button>
                    {url && (
                      <button
                        className={btn}
                        onClick={() =>
                          run(async () => {
                            await navigator.clipboard.writeText(url);
                            notify("Link copied.");
                          })
                        }
                      >
                        COPY WATCH LINK
                      </button>
                    )}
                  </div>
                  <ul className="divide-y divide-white/5 border border-white/5">
                    {inv.items.map((i) => (
                      <li key={i.id} className="flex flex-wrap items-center gap-2 px-2 py-1 font-mono text-[10px] text-slate-400">
                        <span>
                          Expires {new Date(+i.id.slice(0, 10) * 1000).toLocaleString()} · {(i.bytes / 1048576).toFixed(1)} MiB
                        </span>
                        <button
                          className={btn}
                          onClick={() =>
                            run(async () => {
                              await navigator.clipboard.writeText(inv.player + "/watch/" + i.id);
                              notify("Link copied.");
                            })
                          }
                        >
                          COPY LINK
                        </button>
                        <button
                          className={btn}
                          onClick={() =>
                            run(async () => {
                              if (confirmDelete !== i.id) {
                                confirm(i.id);
                                return;
                              }
                              confirm("");
                              update(await action("delete", { id: i.id }));
                              U("");
                            })
                          }
                        >
                          {confirmDelete === i.id ? "CONFIRM DELETION" : "DELETE CLOUD COPY"}
                        </button>
                      </li>
                    ))}
                  </ul>
                </>
              )}
              <button
                className={btn}
                onClick={() =>
                  run(async () => {
                    await action("unlink");
                    link(false);
                    inventory(undefined);
                    U("");
                    choose("local");
                    onOpen(false);
                  })
                }
              >
                UNLINK ON THIS PC
              </button>
            </div>
          )}
          {!linked && (
            <button
              className={btn}
              onClick={() => {
                choose("local");
                onOpen(false);
                T("");
              }}
            >
              USE LOCAL ONLY
            </button>
          )}
          {message && (
            <p role="status" className="border border-amber-400/30 bg-amber-400/10 px-2 py-1 font-mono text-[10px] text-amber-200">
              {message}
            </p>
          )}
        </fieldset>
      )}
    </section>
  );
}
