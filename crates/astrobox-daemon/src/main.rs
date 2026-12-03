use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use astrobox_daemon::Daemon;
use astrobox_ipc::{default_socket_path, serve_connection};
use astrobox_store::Store;
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};

fn socket_from_args() -> Result<PathBuf> {
    let mut args = std::env::args().skip(1);
    let mut socket = None;
    while let Some(arg) = args.next() {
        if arg == "--socket" {
            socket = args.next().map(PathBuf::from);
        }
    }
    match socket {
        Some(value) => Ok(value),
        None => default_socket_path(),
    }
}

async fn listener_for(path: &PathBuf) -> Result<(UnixListener, bool)> {
    let mut listenfd = listenfd::ListenFd::from_env();
    if let Some(std_listener) = listenfd.take_unix_listener(0)? {
        std_listener.set_nonblocking(true)?;
        return Ok((UnixListener::from_std(std_listener)?, false));
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            anyhow::bail!("another astroboxd is listening on {}", path.display());
        }
        fs::remove_file(path)?;
    }
    let listener =
        UnixListener::bind(path).with_context(|| format!("failed to bind {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, true))
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let socket = socket_from_args()?;
    let store = Store::from_env()?;
    let daemon = Arc::new(Daemon::new(store, socket.clone())?);
    let (listener, owned_socket) = listener_for(&socket).await?;
    log::info!("astroboxd listening on {}", socket.display());
    let auto = Arc::clone(&daemon);
    tokio::spawn(async move {
        auto.auto_connect().await;
    });

    let mut terminate = signal(SignalKind::terminate())?;
    loop {
        tokio::select! {
            _ = terminate.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let daemon = Arc::clone(&daemon);
                tokio::spawn(async move {
                    let result = serve_connection(stream, move |request| {
                        let daemon = Arc::clone(&daemon);
                        Box::pin(async move { daemon.handle(request).await })
                    }).await;
                    if let Err(error) = result {
                        log::warn!("ipc client failed: {error:#}");
                    }
                });
            }
        }
    }

    if owned_socket {
        let _ = fs::remove_file(&socket);
    }
    Ok(())
}
