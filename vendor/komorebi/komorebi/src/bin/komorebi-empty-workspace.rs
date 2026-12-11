#![windows_subsystem = "windows"]

use komorebi::DATA_DIR;
use komorebi::core::SocketMessage;
use std::io::Write;
use std::time::Duration;
use uds_windows::UnixStream;

fn main() -> color_eyre::Result<()> {
    let message = match std::env::args().nth(1).as_deref() {
        Some("focus") => SocketMessage::FocusNearestEmptyWorkspace,
        Some("move") => SocketMessage::MoveToNearestEmptyWorkspace,
        _ => return Ok(()),
    };
    let mut socket = UnixStream::connect(DATA_DIR.join("komorebi.sock"))?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    socket.write_all(&message.as_bytes()?)?;
    Ok(())
}
