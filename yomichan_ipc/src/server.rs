use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::protocol::{IpcRequest, IpcResponse, IpcResult};
use crate::transport::NdjsonServer;

pub type RequestHandler = Arc<dyn Fn(IpcRequest) -> IpcResponse + Send + Sync>;

/// Loopback TCP NDJSON server owned by `yomichan-app`.
pub struct IpcServer {
    inner: NdjsonServer,
}

impl IpcServer {
    /// Binds to `addr` (e.g. `"127.0.0.1:19633"` or `"127.0.0.1:0"`) and starts accepting
    /// NDJSON requests on a background thread.
    pub fn start(addr: &str, handler: RequestHandler) -> IpcResult<Self> {
        let inner = NdjsonServer::start(
            addr,
            "yomichan-ipc-server",
            Duration::from_secs(30),
            handler,
            |err| IpcResponse::Error {
                message: format!("invalid IPC JSON: {err}"),
            },
        )?;
        Ok(Self { inner })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.inner.local_addr()
    }
}
