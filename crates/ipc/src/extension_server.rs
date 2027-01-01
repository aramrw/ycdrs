use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::protocol::{ExtensionActionRequest, ExtensionActionResponse, IpcResult};
use crate::transport::{NdjsonServer, send_ndjson_request};

pub type ExtensionActionHandler =
    Arc<dyn Fn(ExtensionActionRequest) -> ExtensionActionResponse + Send + Sync>;

/// Loopback TCP NDJSON server owned by an extension to receive UI action invocations and host
/// lifecycle events (`HidePopup`, `ProfileChanged`, `Shutdown`).
pub struct ExtensionActionServer {
    inner: NdjsonServer,
}

impl ExtensionActionServer {
    pub fn start(addr: &str, handler: ExtensionActionHandler) -> IpcResult<Self> {
        let inner = NdjsonServer::start(
            addr,
            "yomichan-ext-action-server",
            Duration::from_secs(10),
            handler,
            |err| ExtensionActionResponse::Error {
                message: format!("invalid extension action JSON: {err}"),
            },
        )?;
        Ok(Self { inner })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.inner.local_addr()
    }
}

/// Sends a single [`ExtensionActionRequest`] to an extension's [`ExtensionActionServer`].
pub fn send_extension_action(
    endpoint: &str,
    req: &ExtensionActionRequest,
) -> IpcResult<ExtensionActionResponse> {
    send_ndjson_request(
        endpoint,
        req,
        Duration::from_millis(250),
        Duration::from_secs(3),
    )
}
