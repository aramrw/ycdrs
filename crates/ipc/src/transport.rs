use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::protocol::{IpcError, IpcResult};

/// Sends a single newline-delimited JSON request over loopback TCP and parses one response line.
pub(crate) fn send_ndjson_request<Req: Serialize, Resp: DeserializeOwned>(
    addr: &str,
    req: &Req,
    connect_timeout: Duration,
    io_timeout: Duration,
) -> IpcResult<Resp> {
    let socket_addr: SocketAddr = addr.parse().map_err(|source| IpcError::InvalidAddress {
        addr: addr.to_string(),
        source,
    })?;
    let mut stream = TcpStream::connect_timeout(&socket_addr, connect_timeout)?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(io_timeout))?;
    stream.set_write_timeout(Some(io_timeout))?;

    let line = serde_json::to_string(req)?;
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    let n = reader.read_line(&mut resp_line)?;
    if n == 0 {
        return Err(IpcError::ConnectionClosed);
    }
    let resp: Resp = serde_json::from_str(resp_line.trim())?;
    Ok(resp)
}

/// Shared loopback TCP newline-delimited JSON server powering [`crate::IpcServer`] and
/// [`crate::ExtensionActionServer`].
pub(crate) struct NdjsonServer {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl NdjsonServer {
    pub(crate) fn start<Req, Resp>(
        addr: &str,
        thread_name: &'static str,
        read_timeout: Duration,
        handler: Arc<dyn Fn(Req) -> Resp + Send + Sync>,
        invalid_json_resp: fn(serde_json::Error) -> Resp,
    ) -> IpcResult<Self>
    where
        Req: DeserializeOwned + Send + 'static,
        Resp: Serialize + Send + 'static,
    {
        let listener = TcpListener::bind(addr)?;
        let local_addr = listener.local_addr()?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = shutdown.clone();

        let accept_thread = thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || {
                while !shutdown_flag.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            if shutdown_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            let h = handler.clone();
                            thread::spawn(move || {
                                handle_ndjson_client(stream, read_timeout, h, invalid_json_resp);
                            });
                        }
                        Err(err) => {
                            if shutdown_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            tracing::warn!("{thread_name} accept error: {err}");
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })?;

        Ok(Self {
            local_addr,
            shutdown,
            accept_thread: Some(accept_thread),
        })
    }

    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
}

impl Drop for NdjsonServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(100));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

fn handle_ndjson_client<Req, Resp>(
    stream: TcpStream,
    read_timeout: Duration,
    handler: Arc<dyn Fn(Req) -> Resp + Send + Sync>,
    invalid_json_resp: fn(serde_json::Error) -> Resp,
) where
    Req: DeserializeOwned,
    Resp: Serialize,
{
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let resp = match serde_json::from_str::<Req>(trimmed) {
                    Ok(req) => handler(req),
                    Err(err) => invalid_json_resp(err),
                };
                if let Ok(encoded) = serde_json::to_string(&resp) {
                    if writer.write_all(encoded.as_bytes()).is_err()
                        || writer.write_all(b"\n").is_err()
                        || writer.flush().is_err()
                    {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
}
