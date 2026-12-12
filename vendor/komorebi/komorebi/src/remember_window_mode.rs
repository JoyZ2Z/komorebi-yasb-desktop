use crate::Window;
use std::collections::BTreeMap;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

const SAVE_DELAY: Duration = Duration::from_millis(400);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

type Decisions = BTreeMap<String, bool>;

enum Request {
    Save(PathBuf, String, bool),
    Flush(mpsc::Sender<bool>),
}

static QUEUE: OnceLock<mpsc::Sender<Request>> = OnceLock::new();

pub(crate) fn queue(config: &Path, window: Window, tiled: bool) {
    let Ok(mut exe) = window.exe() else {
        return;
    };
    if exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        if !window
            .title()
            .is_ok_and(|title| title.contains("Drawboard PDF"))
        {
            return;
        }
        exe = String::from("Db.App.exe");
    }
    if !exe.to_ascii_lowercase().ends_with(".exe") {
        return;
    }

    let worker = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || save_batches(rx));
        tx
    });
    if worker
        .send(Request::Save(config.to_owned(), exe, tiled))
        .is_err()
    {
        tracing::warn!("could not queue the window mode");
    }
}

pub fn flush() {
    if let Some(worker) = QUEUE.get() {
        let (done, ack) = mpsc::channel();
        if worker.send(Request::Flush(done)).is_err() {
            tracing::warn!("window-mode writer unavailable");
            return;
        }
        match ack.recv_timeout(Duration::from_secs(6)) {
            Ok(true) => {}
            Ok(false) => tracing::warn!("unsaved window modes at shutdown"),
            Err(error) => tracing::warn!("window-mode flush did not complete: {error}"),
        }
    }
}

fn save_batches(rx: mpsc::Receiver<Request>) {
    let mut pending = BTreeMap::<PathBuf, Decisions>::new();
    while let Ok(mut request) = rx.recv() {
        let flush = loop {
            match request {
                Request::Save(config, exe, tiled) => {
                    pending.entry(config).or_default().insert(exe, tiled);
                }
                Request::Flush(done) => break Some(done),
            }
            match rx.recv_timeout(SAVE_DELAY) {
                Ok(next) => request = next,
                Err(_) => break None,
            }
        };

        pending.retain(|config, decisions| match save(config, decisions) {
            Ok(()) => false,
            Err(error) => {
                tracing::warn!("could not save window modes: {error}");
                true
            }
        });
        if let Some(done) = flush {
            let _ = done.send(pending.is_empty());
        }
        // Failed writes stay queued for the next change or a graceful stop.
        // With no changes there is no timer and no PowerShell process.
    }
}

fn save(config: &Path, decisions: &Decisions) -> color_eyre::Result<()> {
    let program_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let pwsh = program_files.join(r"PowerShell\7\pwsh.exe");
    let script = config.with_file_name("save-komorebi-window-modes.ps1");
    if !script.is_file() {
        color_eyre::eyre::bail!("mode writer missing: {}", script.display());
    }
    let payload = serde_json::to_vec(decisions)?;
    let mut child = Command::new(pwsh)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
        .arg(script)
        .arg("-ConfigPath")
        .arg(config)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // The process handle signals once. No try_wait loop. Write in parallel so
    // a stalled child that never opens stdin cannot pin the whole queue.
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::WaitForSingleObject;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| color_eyre::eyre::eyre!("missing child stdin"))?;
    let writer = std::thread::spawn(move || input.write_all(&payload));
    // SAFETY: child owns the open process handle until after the wait.
    let ready = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 4500) };
    if ready != WAIT_OBJECT_0 {
        child.kill()?;
        let _ = child.wait();
        color_eyre::eyre::bail!("window-mode writer exceeded its deadline");
    }
    let status = child.wait()?;
    writer
        .join()
        .map_err(|_| color_eyre::eyre::eyre!("mode writer input failed"))??;
    if !status.success() {
        color_eyre::eyre::bail!("window-mode writer exited with {status}");
    }
    Ok(())
}
