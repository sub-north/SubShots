//! Windows keeps part of the WebView2 runtime mapped after its controllers
//! close. Only the disposable Studio process loads it. Parent and child
//! communicate over the two anonymous pipes inherited at launch.
use parking_lot::Mutex;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::os::windows::{
    io::{AsHandle, AsRawHandle, OwnedHandle},
    process::CommandExt,
};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Listener, Manager};
use tokio::sync::oneshot;
use windows::Win32::Foundation::{HANDLE, HWND, RECT, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW};
use windows::Win32::System::IO::CancelSynchronousIo;
use windows::Win32::UI::WindowsAndMessaging::*;

const MAX_FRAME: usize = 32 * 1024 * 1024;
pub(crate) const HOST_ARG: &str = "--clipflow-studio-host";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Restore {
    draft: Value,
    placement: Option<Placement>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Placement {
    normal: [i32; 4],
    maximized: bool,
}

#[derive(Serialize, Deserialize)]
enum ToStudio {
    Startup {
        restore: Restore,
        pinned: bool,
    },
    Response {
        id: u64,
        result: Result<Value, String>,
    },
    Event {
        name: String,
        payload: Value,
    },
    Show(u64),
    Close,
    Exit,
}

#[derive(Serialize, Deserialize)]
enum ToRecorder {
    Ready {
        window: usize,
    },
    Request {
        id: u64,
        command: String,
        args: Value,
    },
    SystemClose,
    Closing,
    Shown(u64),
    Restore(Restore),
    Reopen,
}

fn write_frame<W: Write, T: Serialize>(mut writer: W, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Studio message exceeds size limit",
        ));
    }
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

fn read_frame<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let mut len = [0; 4];
    reader.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Studio message exceeds size limit",
        ));
    }
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

struct Peer {
    pid: u32,
    hwnd: usize,
    tx: Outbound,
    closing: bool,
    reopen: bool,
    requested_show: u64,
    acknowledged_show: u64,
}

#[derive(Clone)]
struct Outbound {
    queue: SyncSender<ToStudio>,
    stopped: Arc<AtomicBool>,
    writer: Arc<std::thread::JoinHandle<()>>,
    child: Arc<OwnedHandle>,
}

impl Outbound {
    // Never block the recorder's event loop behind a stalled Studio. Losing
    // a gauge tick is harmless. A full queue for a required message means
    // the connection can no longer deliver a consistent UI.
    fn send(&self, value: ToStudio) -> Result<(), ()> {
        match self.queue.try_send(value) {
            Ok(()) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(()),
            Err(TrySendError::Full(ToStudio::Event { name, .. }))
                if name == crate::commands::EVT_STATS =>
            {
                Ok(())
            }
            Err(TrySendError::Full(_)) => {
                if !self.stopped.swap(true, Ordering::AcqRel) {
                    log::warn!("Studio stopped reading its recorder connection");
                    let out = self.clone();
                    std::thread::spawn(move || unsafe {
                        // Only this dedicated thread writes to the pipe.
                        // Interrupt its synchronous write and let stdin EOF
                        // close Studio before considering a stuck-child exit.
                        for _ in 0..10 {
                            if out.writer.is_finished() {
                                break;
                            }
                            let _ = CancelSynchronousIo(HANDLE(out.writer.as_raw_handle()));
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        let handle = HANDLE(out.child.as_raw_handle());
                        if WaitForSingleObject(handle, 3000) == WAIT_TIMEOUT {
                            let _ = TerminateProcess(handle, 1);
                        }
                    });
                }
                Err(())
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Studio {
    opening: Mutex<()>,
    peer: Mutex<Option<Peer>>,
    restore: Mutex<Restore>,
    quitting: AtomicBool,
    pub opened: tokio::sync::Notify,
}

/// Installed in the child process only.
pub(crate) struct Client {
    initial: Restore,
    pinned: bool,
    closing: AtomicBool,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    previous_pin: Mutex<Option<oneshot::Receiver<()>>>,
    local_writes: Arc<tokio::sync::RwLock<()>>,
}

fn to_recorder(message: &ToRecorder) -> io::Result<()> {
    write_frame(io::stdout().lock(), message)
}

pub(crate) fn client_startup() -> io::Result<Client> {
    let pipe = |handle| unsafe { GetFileType(HANDLE(handle)) == FILE_TYPE_PIPE };
    if !pipe(io::stdin().as_raw_handle()) || !pipe(io::stdout().as_raw_handle()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Studio requires its recorder pipes",
        ));
    }
    let ToStudio::Startup { restore, pinned } = read_frame(&mut io::stdin().lock())? else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Missing Studio startup message",
        ));
    };
    Ok(Client {
        initial: restore,
        pinned,
        closing: Default::default(),
        next: AtomicU64::new(1),
        pending: Default::default(),
        previous_pin: Default::default(),
        local_writes: Default::default(),
    })
}

pub(crate) fn connect_client(app: &AppHandle) -> tauri::Result<()> {
    let window = app
        .get_webview_window("main")
        .expect("Studio requires its configured main window");
    let hwnd = HWND(window.hwnd()?.0.cast());
    let client = app.state::<Client>();
    if let Some(p) = &client.initial.placement {
        let [left, top, right, bottom] = p.normal;
        let placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: if p.maximized {
                SW_SHOWMAXIMIZED
            } else {
                SW_SHOWNORMAL
            }
            .0 as u32,
            rcNormalPosition: RECT {
                left,
                top,
                right,
                bottom,
            },
            ..Default::default()
        };
        unsafe {
            let _ = SetWindowPlacement(hwnd, &placement);
        }
    }
    window.set_always_on_top(client.pinned)?;
    window.show()?;
    let _ = window.set_focus();
    to_recorder(&ToRecorder::Ready {
        window: hwnd.0 as usize,
    })?;
    let handle = app.clone();
    std::thread::Builder::new()
        .name("studio-recorder".into())
        .spawn(move || {
            let mut reader = io::stdin().lock();
            while let Ok(message) = read_frame::<ToStudio>(&mut reader) {
                let client = handle.state::<Client>();
                match message {
                    ToStudio::Response { id, result } => {
                        if let Some(tx) = client.pending.lock().remove(&id) {
                            let _ = tx.send(result);
                        }
                    }
                    ToStudio::Event { name, payload } => {
                        let _ = handle.emit(&name, payload);
                    }
                    ToStudio::Show(sequence) => {
                        if client.closing.load(Ordering::Acquire) {
                            let _ = to_recorder(&ToRecorder::Reopen);
                        } else if let Some(w) = handle.get_webview_window("main") {
                            let _ = w.unminimize();
                            let _ = w.show();
                            let _ = w.set_focus();
                            let _ = to_recorder(&ToRecorder::Shown(sequence));
                        }
                    }
                    ToStudio::Close => {
                        let _ = close(&handle);
                    }
                    ToStudio::Exit | ToStudio::Startup { .. } => break,
                }
            }
            handle.state::<Client>().pending.lock().clear();
            handle.exit(0);
        })?;
    Ok(())
}

pub(crate) async fn request(app: &AppHandle, command: &str, args: Value) -> Result<Value, String> {
    let client = app.state::<Client>();
    let id = client.next.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    client.pending.lock().insert(id, tx);
    if let Err(e) = to_recorder(&ToRecorder::Request {
        id,
        command: command.into(),
        args,
    }) {
        client.pending.lock().remove(&id);
        return Err(e.to_string());
    }
    rx.await
        .map_err(|_| "Recorder connection closed".to_string())?
}

/// The PNG is already in Studio's memory. Let its atomic file write finish
/// before dropping the process; all long-running exports live in the recorder.
pub(crate) async fn local_write(
    app: &AppHandle,
) -> Result<Option<tokio::sync::OwnedRwLockReadGuard<()>>, String> {
    let Some(client) = app.try_state::<Client>() else {
        return Ok(None);
    };
    let guard = client.local_writes.clone().read_owned().await;
    if client.closing.load(Ordering::Acquire) {
        return Err("Studio is closing".into());
    }
    Ok(Some(guard))
}

pub(crate) fn forward(invoke: tauri::ipc::Invoke) -> bool {
    // Tauri's origin-aware ACL has already rejected nonlocal frames. Only
    // the configured Studio window can reach this additional allowlist.
    if invoke.message.webview_ref().label() != "main" {
        invoke.resolver.reject("Studio window required");
        return true;
    }
    let tauri::ipc::InvokeBody::Json(args) = invoke.message.payload() else {
        invoke.resolver.reject("Studio expects JSON arguments");
        return true;
    };
    let args = args.clone();
    let app = invoke.message.webview_ref().app_handle().clone();
    let command = invoke.message.command().to_owned();
    // App settings are authoritative in the recorder, but Tao owns the actual
    // window level in Studio. Preserve the order in which pin requests arrived
    // even if the async runtime starts their tasks in a different order.
    let pin = (command == "update_settings")
        .then(|| args.pointer("/patch/alwaysOnTop").and_then(Value::as_bool))
        .flatten();
    let pin_turn = pin.map(|pinned| {
        let (finished, rx) = oneshot::channel();
        let previous = app.state::<Client>().previous_pin.lock().replace(rx);
        (pinned, previous, finished)
    });
    tauri::async_runtime::spawn(async move {
        let result = if let Some((pinned, previous, _finished)) = pin_turn {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            match request(&app, &command, args).await {
                Ok(result) => apply_pin(&app, pinned).await.map(|()| result),
                Err(e) => Err(e),
            }
        } else {
            request(&app, &command, args).await
        };
        match result {
            Ok(result) => invoke.resolver.resolve(result),
            Err(error) => invoke.resolver.reject(error),
        }
    });
    true
}

pub(crate) fn listen(app: &AppHandle) {
    use crate::commands::{EVT_BUFFER_STATE, EVT_CLIP_SAVED, EVT_ERROR, EVT_HOTKEY, EVT_STATS};
    for name in [
        EVT_STATS,
        EVT_BUFFER_STATE,
        EVT_CLIP_SAVED,
        EVT_ERROR,
        EVT_HOTKEY,
        "clipflow://auto-profile",
        "clipflow://update-status",
        "clipflow://policy-change",
    ] {
        let handle = app.clone();
        app.listen(name, move |event| {
            let tx = handle
                .state::<Studio>()
                .peer
                .lock()
                .as_ref()
                .map(|p| p.tx.clone());
            if let (Some(tx), Ok(payload)) = (tx, serde_json::from_str(event.payload())) {
                let message = ToStudio::Event {
                    name: name.into(),
                    payload,
                };
                let _ = tx.send(message);
            }
        });
    }
}

pub(crate) fn request_show(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = show(&handle) {
            log::error!("Could not open Studio: {e}");
        }
    });
}

pub(crate) fn show(app: &AppHandle) -> tauri::Result<()> {
    if app.try_state::<Client>().is_some() {
        if let Some(w) = app.get_webview_window("main") {
            w.show()?;
            w.unminimize()?;
            w.set_focus()?;
        }
        return Ok(());
    }
    let pinned = app
        .state::<crate::commands::AppState>()
        .settings
        .read()
        .always_on_top;
    let studio = app.state::<Studio>();
    let _opening = studio.opening.lock();
    let mut slot = studio.peer.lock();
    if studio.quitting.load(Ordering::Acquire) {
        return Ok(());
    }
    if let Some(peer) = slot.as_mut() {
        if peer.closing {
            peer.reopen = true;
            return Ok(());
        }
        let pid = peer.pid;
        peer.requested_show = peer.requested_show.wrapping_add(1);
        let sequence = peer.requested_show;
        let tx = peer.tx.clone();
        drop(slot);
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
        }
        if tx.send(ToStudio::Show(sequence)).is_err() {
            if let Some(p) = studio.peer.lock().as_mut().filter(|p| p.pid == pid) {
                p.reopen = true;
            }
        }
        return Ok(());
    }
    drop(slot);
    let mut child = Command::new(std::env::current_exe()?)
        .arg(HOST_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()?;
    let pid = child.id();
    let mut input = child.stdin.take().expect("Child stdin configured");
    let output = child.stdout.take().expect("Child stdout configured");
    let child_handle = child.as_handle().try_clone_to_owned()?;
    let startup = ToStudio::Startup {
        restore: studio.restore.lock().clone(),
        pinned,
    };
    let (queue, rx) = sync_channel(64);
    let stopped = Arc::new(AtomicBool::new(false));
    let stop = stopped.clone();
    let writer = std::thread::spawn(move || {
        if let Err(e) = write_frame(&mut input, &startup) {
            log::error!("Could not start Studio connection: {e}");
            return;
        }
        for message in rx {
            if stop.load(Ordering::Acquire) {
                break;
            }
            match write_frame(&mut input, &message) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    if let ToStudio::Response { id, .. } = message {
                        if write_frame(
                            &mut input,
                            &ToStudio::Response {
                                id,
                                result: Err(e.to_string()),
                            },
                        )
                        .is_err()
                        {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });
    let tx = Outbound {
        queue,
        stopped,
        writer: Arc::new(writer),
        child: Arc::new(child_handle),
    };
    *studio.peer.lock() = Some(Peer {
        pid,
        hwnd: 0,
        tx: tx.clone(),
        closing: false,
        reopen: false,
        requested_show: 0,
        acknowledged_show: 0,
    });
    let handle = app.clone();
    std::thread::spawn(move || supervise(handle, child, BufReader::new(output), tx));
    log::info!("Studio process launched: PID {pid}");
    Ok(())
}

fn supervise(app: AppHandle, mut child: Child, mut reader: impl Read, tx: Outbound) {
    let pid = child.id();
    let studio = app.state::<Studio>();
    while let Ok(msg) = read_frame::<ToRecorder>(&mut reader) {
        match msg {
            ToRecorder::Request { id, command, args } => {
                let app = app.clone();
                let tx = tx.clone();
                tauri::async_runtime::spawn(async move {
                    let result = crate::studio_commands::dispatch(app, command, args).await;
                    let _ = tx.send(ToStudio::Response { id, result });
                });
            }
            ToRecorder::Ready { window } => {
                let mut owner = 0;
                unsafe {
                    GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut owner));
                }
                if owner == pid {
                    if let Some(peer) = studio.peer.lock().as_mut() {
                        peer.hwnd = window;
                    }
                    studio.opened.notify_one();
                }
            }
            ToRecorder::Shown(sequence) => {
                if let Some(peer) = studio.peer.lock().as_mut() {
                    peer.acknowledged_show = sequence;
                }
            }
            ToRecorder::SystemClose => {
                if app
                    .state::<crate::commands::AppState>()
                    .settings
                    .read()
                    .minimize_to_tray
                {
                    let _ = tx.send(ToStudio::Close);
                } else {
                    app.exit(0);
                }
            }
            ToRecorder::Closing => {
                if let Some(peer) = studio.peer.lock().as_mut() {
                    peer.closing = true;
                }
            }
            ToRecorder::Restore(restore) => {
                *studio.restore.lock() = restore;
            }
            ToRecorder::Reopen => {
                if let Some(peer) = studio.peer.lock().as_mut() {
                    peer.reopen = true;
                }
            }
        }
    }
    // Broken stdout can also mean the child failed during startup or
    // teardown. Give our own child a bounded opportunity to exit cleanly.
    let _ = tx.send(ToStudio::Exit);
    for _ in 0..60 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if matches!(child.try_wait(), Ok(None)) {
        let _ = child.kill();
    }
    let _ = child.wait();
    let reopen = studio
        .peer
        .lock()
        .take()
        .is_some_and(|p| p.reopen || p.acknowledged_show != p.requested_show);
    log::info!("Studio process exited: PID {pid}");
    if reopen {
        request_show(&app);
    }
}

fn window(app: &AppHandle) -> Option<HWND> {
    let state = app.state::<Studio>();
    let slot = state.peer.lock();
    let peer = slot.as_ref().filter(|p| p.hwnd != 0 && !p.closing)?;
    let hwnd = HWND(peer.hwnd as *mut _);
    let mut owner = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut owner));
    }
    (owner == peer.pid).then_some(hwnd)
}

pub(crate) fn is_open(app: &AppHandle) -> bool {
    window(app).is_some()
}
pub(crate) fn is_focused(app: &AppHandle) -> bool {
    window(app).is_some_and(|w| unsafe { GetForegroundWindow() == w })
}
pub(crate) fn bounds(app: &AppHandle) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT::default();
    unsafe {
        GetWindowRect(window(app)?, &mut r).ok()?;
    }
    Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}
async fn apply_pin(app: &AppHandle, pinned: bool) -> Result<(), String> {
    let w = app.get_webview_window("main").ok_or("Studio closed")?;
    let (tx, rx) = oneshot::channel();
    app.run_on_main_thread(move || {
        let result = w.set_always_on_top(pinned).map_err(|e| e.to_string());
        let _ = tx.send(result);
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "Studio closed")?
}

pub(crate) fn system_close() {
    let _ = to_recorder(&ToRecorder::SystemClose);
}

pub(crate) fn close(app: &AppHandle) -> tauri::Result<()> {
    let client = app.state::<Client>();
    if client.closing.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let Some(w) = app.get_webview_window("main") else {
        app.exit(0);
        return Ok(());
    };
    let _ = to_recorder(&ToRecorder::Closing);
    let placement = w.hwnd().ok().and_then(|w| unsafe {
        let mut p = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        GetWindowPlacement(HWND(w.0.cast()), &mut p).ok()?;
        let r = p.rcNormalPosition;
        Some(Placement {
            normal: [r.left, r.top, r.right, r.bottom],
            maximized: p.showCmd == SW_SHOWMAXIMIZED.0 as u32,
        })
    });
    let _ = w.hide();
    let (tx, rx) = oneshot::channel();
    let tx = Mutex::new(Some(tx));
    let _ = w.eval_with_callback("window.__clipflowSnapshot?.()", move |data| {
        if let Some(tx) = tx.lock().take() {
            let _ = tx.send(data);
        }
    });
    let handle = app.clone();
    let local_writes = client.local_writes.clone();
    tauri::async_runtime::spawn(async move {
        let draft = tokio::time::timeout(Duration::from_millis(750), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(|v| v.get("studio").is_some())
            .unwrap_or_else(|| handle.state::<Client>().initial.draft.clone());
        let _ = to_recorder(&ToRecorder::Restore(Restore { draft, placement }));
        let _drained = local_writes.write().await;
        handle.exit(0);
    });
    Ok(())
}

pub(crate) fn shutdown(app: &AppHandle) {
    let studio = app.state::<Studio>();
    studio.quitting.store(true, Ordering::Release);
    if let Some(peer) = studio.peer.lock().as_ref() {
        let _ = peer.tx.send(ToStudio::Exit);
    };
}

#[tauri::command]
pub(crate) fn get_studio_draft(client: tauri::State<'_, Client>) -> Value {
    client.initial.draft.clone()
}
