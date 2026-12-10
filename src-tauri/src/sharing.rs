use serde_json::Value;
use tauri::AppHandle;

#[tauri::command]
pub async fn share_action(app: AppHandle, mut request: Value) -> Result<Value, String> {
    #[cfg(not(windows))]
    {
        let _ = (app, request);
        Err("Cloud sharing currently requires Windows".into())
    }
    #[cfg(windows)]
    {
        use std::{
            io::Write,
            os::windows::process::CommandExt,
            path::Path,
            process::{Command, Stdio},
        };
        if request["action"] == "upload" {
            let root =
                crate::studio::request(&app, "get_output_dir", serde_json::json!({})).await?;
            let path = crate::commands::library_preview_file(
                Path::new(root.as_str().ok_or("Missing clip library")?),
                Path::new(request["path"].as_str().ok_or("Select a clip")?),
            )?;
            if !path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("mp4"))
            {
                return Err("Select an MP4 recording".into());
            }
            let canonical = path.to_str().ok_or("Invalid clip path")?;
            let shell_path = match canonical.strip_prefix(r"\\?\UNC\") {
                Some(network_path) => format!(r"\\{network_path}"),
                None => canonical.trim_start_matches(r"\\?\").to_owned(),
            };
            request["path"] = serde_json::json!(shell_path);
        }
        tauri::async_runtime::spawn_blocking(move || {
            static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _lock = LOCK.try_lock().map_err(|_| "Another sharing operation is in progress")?;
            // Only embedded, build-time sources are executed. Renderer data travels as JSON on stdin.
            let script = concat!(include_str!("sharing.ps1"), "\n", include_str!("onboarding.ps1"));
            let entry = "try { . ([scriptblock]::Create($env:SUBCLIPS_NATIVE_SCRIPT)); $q=[Console]::In.ReadToEnd() | ConvertFrom-Json; $result=Execute $q; ConvertTo-Json -InputObject $result -Depth 6 -Compress } catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }";
            let exe = std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing Windows directory")?)
                .join("System32/WindowsPowerShell/v1.0/powershell.exe");
            let mut child = Command::new(exe).args(["-NoProfile","-NonInteractive","-Command",entry])
                .env("SUBCLIPS_NATIVE_SCRIPT", script)
                .env("SUBCLIPS_PLAYER_MODULE", include_str!("../../share/player.mjs"))
                .env("SUBCLIPS_OAUTH_CLIENT_ID", option_env!("SUBCLIPS_OAUTH_CLIENT_ID").unwrap_or(""))
                .env("SUBCLIPS_OAUTH_CALLBACK", option_env!("SUBCLIPS_OAUTH_CALLBACK").unwrap_or(""))
                .env("SUBCLIPS_OAUTH_SCOPES", option_env!("SUBCLIPS_OAUTH_SCOPES").unwrap_or(""))
                .creation_flags(0x08000000).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
                .spawn().map_err(|e| e.to_string())?;
            child.stdin.take().ok_or("Missing input pipe")?.write_all(request.to_string().as_bytes()).map_err(|e| e.to_string())?;
            let output = child.wait_with_output().map_err(|e| e.to_string())?;
            if !output.status.success() {
                let msg=String::from_utf8_lossy(&output.stderr);
                return Err(msg.lines().next().unwrap_or("Sharing request failed").chars().take(300).collect::<String>());
            }
            serde_json::from_slice(&output.stdout).map_err(|_| "Unreadable sharing response".into())
        }).await.map_err(|e| e.to_string())?
    }
}
