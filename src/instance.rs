use anyhow::{Context, Result};
use std::env;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Command exchanged over the single-instance Unix control socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcCommand {
    Toggle,
    QuitDaemon,
    Ping,
}

impl IpcCommand {
    fn as_wire_bytes(self) -> &'static [u8] {
        match self {
            Self::Toggle => b"toggle\n",
            Self::QuitDaemon => b"quit-daemon\n",
            Self::Ping => b"ping\n",
        }
    }

    fn from_wire(raw: &str) -> Self {
        match raw.trim() {
            "quit-daemon" => Self::QuitDaemon,
            "ping" => Self::Ping,
            _ => Self::Toggle,
        }
    }
}

/// Outcome of attempting to acquire the single-instance control socket.
#[derive(Debug)]
pub enum AcquireResult {
    /// This process is now the primary running instance.
    Primary(SingleInstance),
    /// An existing instance was already running and received the control command.
    SignaledExisting,
}

/// Unix domain socket guard ensuring only one goomer instance runs at a time.
#[derive(Debug)]
pub struct SingleInstance {
    listener: UnixListener,
    path: PathBuf,
}

impl SingleInstance {
    /// Returns the default per-user control socket path (`$XDG_RUNTIME_DIR/goomer.sock`).
    pub fn socket_path() -> PathBuf {
        if let Some(dir) = env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("goomer.sock");
        }
        env::temp_dir().join("goomer.sock")
    }

    /// Acquires the default single-instance socket or sends `Toggle` to the active instance.
    pub fn acquire() -> Result<AcquireResult> {
        Self::acquire_with_command(IpcCommand::Toggle)
    }

    /// Acquires the default single-instance socket or sends `cmd_if_existing` to the active instance.
    pub fn acquire_with_command(cmd_if_existing: IpcCommand) -> Result<AcquireResult> {
        Self::acquire_at_with_command(Self::socket_path(), cmd_if_existing)
    }

    /// Acquires the single-instance socket at `path` or sends `Toggle` to the active instance.
    #[cfg(test)]
    pub fn acquire_at(path: PathBuf) -> Result<AcquireResult> {
        Self::acquire_at_with_command(path, IpcCommand::Toggle)
    }

    /// Acquires the single-instance socket at `path` or sends `cmd_if_existing` to the active instance.
    pub fn acquire_at_with_command(
        path: PathBuf,
        cmd_if_existing: IpcCommand,
    ) -> Result<AcquireResult> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }

        match UnixListener::bind(&path) {
            Ok(listener) => Self::finish_bind(listener, path),
            Err(err) if err.kind() == ErrorKind::AddrInUse => {
                if try_send_command(&path, cmd_if_existing) {
                    return Ok(AcquireResult::SignaledExisting);
                }
                // Stale socket left behind by an unclean exit; remove and rebind.
                let _ = fs::remove_file(&path);
                let listener = UnixListener::bind(&path).with_context(|| {
                    format!("failed to bind single-instance socket `{}`", path.display())
                })?;
                Self::finish_bind(listener, path)
            }
            Err(err) => Err(err).with_context(|| {
                format!("failed to bind single-instance socket `{}`", path.display())
            }),
        }
    }

    /// Sends a control command to an existing instance without binding a socket.
    pub fn send_only(cmd: IpcCommand) -> bool {
        Self::send_only_at(&Self::socket_path(), cmd)
    }

    /// Sends a control command to an existing instance at `path` without binding a socket.
    pub fn send_only_at(path: &Path, cmd: IpcCommand) -> bool {
        try_send_command(path, cmd)
    }

    fn finish_bind(listener: UnixListener, path: PathBuf) -> Result<AcquireResult> {
        listener
            .set_nonblocking(true)
            .context("failed to set single-instance socket non-blocking")?;
        Ok(AcquireResult::Primary(Self { listener, path }))
    }

    /// Exposes the underlying listener file descriptor for `poll()`.
    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.listener.as_fd()
    }

    /// Drains all pending IPC commands from the control socket.
    pub fn poll_commands(&self) -> Vec<IpcCommand> {
        let mut cmds = Vec::new();
        loop {
            match self.listener.accept() {
                Ok((mut stream, _addr)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                    let mut buf = [0u8; 64];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]);
                    cmds.push(IpcCommand::from_wire(&text));
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        cmds
    }

    /// Returns true if another instance connected to request toggle-quit.
    pub fn poll_quit_requested(&self) -> bool {
        self.poll_commands()
            .into_iter()
            .any(|cmd| matches!(cmd, IpcCommand::Toggle | IpcCommand::QuitDaemon))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn try_send_command(path: &Path, cmd: IpcCommand) -> bool {
    match UnixStream::connect(path) {
        Ok(mut stream) => {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
            let _ = stream.write_all(cmd.as_wire_bytes());
            let _ = stream.flush();
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn second_acquire_signals_primary_and_drop_cleans_socket() {
        let dir = TempDir::new().unwrap();
        let sock = dir.path().join("goomer.sock");

        let primary = match SingleInstance::acquire_at(sock.clone()).unwrap() {
            AcquireResult::Primary(inst) => inst,
            AcquireResult::SignaledExisting => panic!("first acquire should be primary"),
        };
        assert!(!primary.poll_quit_requested());

        match SingleInstance::acquire_at(sock.clone()).unwrap() {
            AcquireResult::SignaledExisting => {}
            AcquireResult::Primary(_) => panic!("second acquire should signal existing"),
        }
        assert!(primary.poll_quit_requested());
        assert!(!primary.poll_quit_requested());

        drop(primary);
        assert!(!sock.exists());

        match SingleInstance::acquire_at(sock).unwrap() {
            AcquireResult::Primary(_) => {}
            AcquireResult::SignaledExisting => panic!("acquire after drop should be primary"),
        }
    }

    #[test]
    fn stale_socket_file_is_recovered() {
        let dir = TempDir::new().unwrap();
        let sock = dir.path().join("stale.sock");
        {
            let _temp_listener = UnixListener::bind(&sock).unwrap();
        }
        assert!(sock.exists());

        match SingleInstance::acquire_at(sock).unwrap() {
            AcquireResult::Primary(_) => {}
            AcquireResult::SignaledExisting => panic!("stale socket should be replaced"),
        }
    }

    #[test]
    fn daemon_commands_round_trip() {
        let dir = TempDir::new().unwrap();
        let sock = dir.path().join("daemon.sock");

        let daemon = match SingleInstance::acquire_at_with_command(sock.clone(), IpcCommand::Ping)
            .unwrap()
        {
            AcquireResult::Primary(inst) => inst,
            AcquireResult::SignaledExisting => panic!("first bind should succeed"),
        };

        assert!(matches!(
            SingleInstance::acquire_at_with_command(sock.clone(), IpcCommand::Ping).unwrap(),
            AcquireResult::SignaledExisting
        ));
        assert!(SingleInstance::send_only_at(&sock, IpcCommand::Toggle));
        assert!(SingleInstance::send_only_at(&sock, IpcCommand::QuitDaemon));

        assert_eq!(
            daemon.poll_commands(),
            vec![IpcCommand::Ping, IpcCommand::Toggle, IpcCommand::QuitDaemon]
        );
        assert!(daemon.poll_commands().is_empty());
        assert!(!SingleInstance::send_only_at(
            &dir.path().join("missing.sock"),
            IpcCommand::QuitDaemon
        ));
    }
}
