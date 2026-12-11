#![windows_subsystem = "windows"]

use komorebi::DATA_DIR;
use komorebi::core::SocketMessage;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::Duration;
use uds_windows::UnixStream;

fn main() -> color_eyre::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [action] = args.as_slice()
        && matches!(action.as_str(), "start" | "stop")
    {
        return control(action);
    }
    let message = match args.as_slice() {
        [action, hwnd, monitor, workspace] if action == "minimize-covered" => {
            SocketMessage::MinimizeCoveredFloats(
                hwnd.parse()?,
                monitor.parse()?,
                workspace.parse()?,
            )
        }
        [action, hwnd] if action == "recover-focus" => {
            SocketMessage::RecoverTiledFocus(hwnd.parse()?)
        }
        _ => return Ok(()),
    };
    let mut socket = UnixStream::connect(DATA_DIR.join("komorebi.sock"))?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    socket.write_all(&message.as_bytes()?)?;
    Ok(())
}

fn control(action: &str) -> color_eyre::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = if action == "start" {
        let mut cmd = Command::new(r"C:\Windows\System32\schtasks.exe");
        cmd.args(["/Run", "/TN", r"\Komorebi DWM"]);
        cmd
    } else {
        let executable = std::env::current_exe()?;
        let launcher = executable
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or_else(|| color_eyre::eyre::eyre!("missing Komorebi launcher directory"))?
            .join("WorkspacePanTrial.ps1");
        let mut cmd = Command::new(r"C:\Program Files\PowerShell\7\pwsh.exe");
        cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
            .arg(launcher)
            .args(["-Mode", "Stop"]);
        cmd
    };
    let result = cmd.creation_flags(CREATE_NO_WINDOW).output()?;
    color_eyre::eyre::ensure!(
        result.status.success(),
        "Komorebi {action} failed ({}): {}{}",
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
    Ok(())
}
