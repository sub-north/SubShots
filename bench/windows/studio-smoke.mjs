// Exercise the real child WebView IPC on a disposable benchmark profile.
import assert from "node:assert/strict";
import fs from "node:fs/promises";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [trial, phase, count] = process.argv.slice(2);
const expected = path.resolve(trial, "clipflow");
const target = path.resolve(trial, "probe-assets", "sample.mp4");
async function portFile(dir) {
  for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
    const p = path.join(dir, entry.name);
    if (entry.name === "DevToolsActivePort") return p;
    if (entry.isDirectory()) {
      const child = await portFile(p).catch(() => null);
      if (child) return child;
    }
  }
}
let page;
for (let attempt = 0; attempt < 50 && !page; attempt++) {
  try {
    const file = await portFile(path.join(trial, "webview"));
    const port = Number((await fs.readFile(file, "utf8")).split(/\r?\n/)[0]);
    const tabs = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    page = tabs.find(t => t.type === "page" && /^https?:\/\/tauri\.localhost(?:\/|$)/.test(t.url));
  } catch { /* The new environment may still be starting. */ }
  if (!page) await delay(200);
}
assert.ok(page, "Missing local Tauri Studio in this trial's WebView2 profile");
const socket = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve, { once: true });
  socket.addEventListener("error", reject, { once: true });
});
async function exercise({ expected, target, phase, count, checkSharing }) {
  const { core, event, window: windows } = window.__TAURI__;
  const settings = await core.invoke("get_settings");
  if (checkSharing) {
    const sharing = await core.invoke("share_action", {request:{action:"status"}});
    if (typeof sharing.linked !== "boolean") throw Error("Sharing status IPC failed");
  }
  if (settings.outputDir.replaceAll("/", "\\").toLowerCase() !== expected.toLowerCase())
    throw Error("Test profile mismatch");
  const stats = await core.invoke("get_engine_stats");
  if (stats.target_fps !== 60 || !stats.width || !stats.height) throw Error("No live recorder stats");
  const heartbeat = await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(Error("No recorder heartbeat in Studio")), 6000);
    event.listen("clipflow://stats", e => { clearTimeout(timeout); resolve(e.payload.state); }).catch(reject);
  });
  await core.invoke("update_settings", { patch: { alwaysOnTop: true } });
  let pinned = false;
  for (let attempt = 0; attempt < 20 && !pinned; attempt++) {
    pinned = await windows.getCurrentWindow().isAlwaysOnTop();
    if (!pinned) await new Promise(r => setTimeout(r, 50));
  }
  if (!pinned) throw Error("Pin did not reach the actual Studio window");
  const { saves, bytes, flushHistory } = await core.invoke("get_save_session");
  if (saves !== count || flushHistory.length !== count) throw Error("Session counters were lost");
  const clips = await core.invoke("get_recorded_clips", { withThumbnails: false });
  if (clips.length !== count) throw Error("Gallery count differs from hotkey saves");
  let trim, preview;
  if (phase === "reopened") {
    const clip = clips[0];
    const image = await core.invoke("get_clip_thumbnail", { path: clip.path, atSeconds: 1 });
    if (!image?.length) throw Error("Empty thumbnail");
    const media = await core.invoke("read_clip_as_data_url", { path: clip.path, maxBytes: 64 * 1024 * 1024 });
    if (!media.startsWith("data:video/mp4;base64,")) throw Error("Data URL read failed");
    await core.invoke("authorize_clip_preview", { path: clip.path });
    const url = core.convertFileSrc(clip.path);
    const player = document.createElement("video");
    player.muted = true;
    try {
      await new Promise((resolve, reject) => {
        const timeout = setTimeout(() => reject(Error("Preview frame timed out")), 7000);
        player.onloadeddata = () => { clearTimeout(timeout); resolve(); };
        player.onerror = () => { clearTimeout(timeout); reject(Error(player.error?.message ?? "Video load failed")); };
        player.preload = "auto";
        player.src = url;
        player.load();
      });
      if (!(player.videoWidth && player.videoHeight && player.duration > 0)) throw Error("No decoded video frame");
      preview = { url, width: player.videoWidth, height: player.videoHeight, duration: player.duration };
    } finally {
      player.removeAttribute("src");
      player.load();
    }
    const result = await core.invoke("trim_clip", { sourcePath: target, startTime: 1, endTime: 4, overwrite: false });
    if (!result.path || result.path === target) throw Error("Missing trim export");
    trim = result.path;
  }
  return { heartbeat, pinned, saves, bytes, clipCount: clips.length, trim, preview };
}
try {
  const ranges = new Map();
  await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(Error("Network instrumentation timed out")), 5000);
    socket.addEventListener("message", e => {
      const message = JSON.parse(e.data);
      if (message.id === 2) {
        clearTimeout(timeout);
        if (message.error) reject(Error(message.error.message)); else resolve();
      }
      if (message.method !== "Network.responseReceived") return;
      const response = message.params.response;
      if (response.status !== 206) return;
      const range = Object.entries(response.headers).find(([k]) => k.toLowerCase() === "content-range")?.[1];
      if (/^bytes \d+-\d+\/\d+$/i.test(range ?? "")) ranges.set(response.url, range);
    });
    socket.send(JSON.stringify({ id: 2, method: "Network.enable" }));
  });
  const result = await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(Error("Studio IPC check timed out")), 35000);
    socket.addEventListener("message", e => {
      const response = JSON.parse(e.data);
      if (response.id !== 1) return;
      clearTimeout(timeout);
      const detail = response.result?.exceptionDetails;
      if (response.error || detail) reject(Error(detail?.exception?.description ?? JSON.stringify(response.error ?? detail)));
      else resolve(response.result.result.value);
    });
    const args = { expected, target, phase, count: Number(count), checkSharing: process.env.SUBCLIPS_TEST_SHARING_STATUS === "1" };
    socket.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: {
      expression: `(${exercise.toString()})(${JSON.stringify(args)})`, awaitPromise: true, returnByValue: true
    }}));
  });
  if (phase === "reopened") {
    const url = result.preview.url;
    const range = ranges.get(url) ?? [...ranges].find(([u]) => decodeURI(u) === decodeURI(url))?.[1];
    assert.ok(range, "No HTTP 206 video byte range for the custom-folder preview after reopen");
    result.preview.contentRange = range;
  }
  await fs.writeFile(path.join(trial, `studio-${phase}.json`), JSON.stringify(result, null, 2));
} finally { socket.close(); }
