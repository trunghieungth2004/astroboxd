use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            id,
            result: None,
            error: Some(RpcError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}

pub fn default_socket_path() -> Result<PathBuf> {
    if let Some(value) = std::env::var_os("ASTROBOX_SOCKET") {
        return Ok(PathBuf::from(value));
    }
    if let Some(value) = std::env::var_os("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(value).join("astroboxd.sock"));
    }
    Ok(PathBuf::from(format!(
        "/run/user/{}/astroboxd.sock",
        unsafe { libc::geteuid() }
    )))
}

fn check_peer(stream: &UnixStream) -> Result<()> {
    let cred = stream
        .peer_cred()
        .context("failed to read peer credentials")?;
    let uid = unsafe { libc::geteuid() };
    if cred.uid() != uid {
        anyhow::bail!("peer uid {} is not {}", cred.uid(), uid);
    }
    Ok(())
}

pub struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    next_id: u64,
}

impl Client {
    pub async fn connect(path: &Path) -> Result<Self> {
        let stream = UnixStream::connect(path)
            .await
            .with_context(|| format!("cannot connect to {}", path.display()))?;
        check_peer(&stream)?;
        let (reader, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
        })
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let request = Request {
            id,
            method: method.to_string(),
            params,
        };
        let mut body = serde_json::to_vec(&request)?;
        body.push(b'\n');
        self.writer.write_all(&body).await?;
        self.writer.flush().await?;

        loop {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line).await?;
            if read == 0 {
                anyhow::bail!("astroboxd closed the connection");
            }
            let response: Response = serde_json::from_str(line.trim())
                .with_context(|| format!("invalid response from astroboxd: {}", line.trim()))?;
            if response.id != id {
                continue;
            }
            if let Some(error) = response.error {
                anyhow::bail!("{}: {}", error.code, error.message);
            }
            return Ok(response.result.unwrap_or(Value::Null));
        }
    }
}

pub async fn serve_connection(
    stream: UnixStream,
    handler: impl Fn(Request) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>
    + Send
    + Sync
    + 'static,
) -> Result<()> {
    check_peer(&stream)?;
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        let request: Request = match serde_json::from_str(line.trim()) {
            Ok(value) => value,
            Err(err) => {
                let response = Response::err(0, "invalid_request", err.to_string());
                let mut body = serde_json::to_vec(&response)?;
                body.push(b'\n');
                writer.write_all(&body).await?;
                writer.flush().await?;
                continue;
            }
        };
        let response = handler(request).await;
        let mut body = serde_json::to_vec(&response)?;
        body.push(b'\n');
        writer.write_all(&body).await?;
        writer.flush().await?;
    }
    Ok(())
}
