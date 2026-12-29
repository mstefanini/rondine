//! gRPC access to the NetBird daemon.
//!
//! tonic needs a tokio reactor while GPUI has its own executor, so every call is
//! spawned on a private tokio runtime and awaited from the UI as a plain future.

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use anyhow::{Context as _, Result};
use futures::{StreamExt, channel::mpsc};
use hyper_util::rt::TokioIo;
use tokio::{net::UnixStream, runtime::Runtime, task::JoinHandle};
use tonic::{
    Code, Request, Response, Status, Streaming,
    codegen::http::uri::PathAndQuery,
    transport::{Channel, Endpoint, Uri},
};
use tonic_prost::ProstCodec;
use tonic_types::StatusExt;

use crate::proto::{self, daemon_service_client::DaemonServiceClient};

pub const DEFAULT_ADDR: &str = "unix:///var/run/netbird.sock";
const ERROR_DOMAIN: &str = "daemon.netbird.io";

const MAX_MESSAGE: usize = 64 * 1024 * 1024;

pub type Client = DaemonServiceClient<Channel>;

pub fn client(channel: Channel) -> Client {
    DaemonServiceClient::new(channel).max_decoding_message_size(MAX_MESSAGE)
}

/// Pushed by the background subscriptions.
#[derive(Debug)]
pub enum Feed<S = proto::StatusResponse> {
    Status(Box<S>),
    Event(proto::SystemEvent),
    Unreachable,
    AccessDenied,
    /// The daemon answers but does not know the RPCs this client relies on.
    Outdated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    PrivilegeRequired,
    SessionHeld,
    NotProfileOwner,
    ProfileUnowned,
    Unreachable,
    AccessDenied,
    Other,
}

#[derive(Debug, Clone)]
pub struct DaemonError {
    pub reason: Reason,
    pub message: String,
    /// Shell command the daemon suggests to do the same thing by hand.
    pub command: Option<String>,
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DaemonError {}

impl DaemonError {
    fn other(message: impl Into<String>) -> Self {
        Self {
            reason: Reason::Other,
            message: message.into(),
            command: None,
        }
    }
}

/// Whether a failed call never reached the daemon because of the socket's permissions.
fn socket_access_denied(status: &Status) -> bool {
    let mut source = std::error::Error::source(status);
    while let Some(err) = source {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            return io.kind() == std::io::ErrorKind::PermissionDenied;
        }
        source = err.source();
    }
    false
}

impl From<Status> for DaemonError {
    fn from(status: Status) -> Self {
        if socket_access_denied(&status) {
            return Self {
                reason: Reason::AccessDenied,
                ..Self::other(status.message())
            };
        }
        if let Some(info) = status.get_details_error_info()
            && info.domain == ERROR_DOMAIN
        {
            let reason = match info.reason.as_str() {
                "PRIVILEGE_REQUIRED" => Reason::PrivilegeRequired,
                "SESSION_HELD" => Reason::SessionHeld,
                "NOT_PROFILE_OWNER" => Reason::NotProfileOwner,
                "PROFILE_UNOWNED" => Reason::ProfileUnowned,
                _ => Reason::Other,
            };
            let non_empty = |key: &str| info.metadata.get(key).filter(|v| !v.is_empty()).cloned();
            return Self {
                reason,
                message: non_empty("summary").unwrap_or_else(|| status.message().to_string()),
                command: non_empty("command"),
            };
        }
        let reason = if status.code() == Code::Unavailable {
            Reason::Unreachable
        } else {
            Reason::Other
        };
        Self {
            reason,
            ..Self::other(status.message())
        }
    }
}

/// An RPC in flight. Dropping it cancels the RPC.
pub struct Call<T>(JoinHandle<Result<T, Status>>);

impl<T> Future for Call<T> {
    type Output = Result<T, DaemonError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx).map(|joined| match joined {
            Ok(result) => result.map_err(DaemonError::from),
            Err(err) => Err(DaemonError::other(err.to_string())),
        })
    }
}

impl<T> Drop for Call<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
pub struct Daemon {
    runtime: Arc<Runtime>,
    channel: Channel,
}

impl Daemon {
    pub fn new(addr: &str) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("daemon-rpc")
            .enable_all()
            .build()
            .context("start tokio runtime")?;
        // The channel spawns its tasks on the current runtime.
        let guard = runtime.enter();
        let channel = channel(addr)?;
        drop(guard);
        Ok(Self {
            runtime: Arc::new(runtime),
            channel,
        })
    }

    pub fn call<T, F, Fut>(&self, f: F) -> Call<T>
    where
        T: Send + 'static,
        F: FnOnce(Client) -> Fut,
        Fut: Future<Output = Result<T, Status>> + Send + 'static,
    {
        Call(self.runtime.spawn(f(client(self.channel.clone()))))
    }

    /// Starts the status and event subscriptions; both reconnect for as long as
    /// the receiver is alive.
    pub fn subscribe(&self) -> mpsc::UnboundedReceiver<Feed> {
        let (tx, rx) = mpsc::unbounded();
        let channel = self.channel.clone();
        self.runtime.spawn(status_loop(channel.clone(), tx.clone()));
        self.runtime.spawn(event_loop(client(channel), tx));
        rx
    }
}

/// Connects on first use, and again after every disconnect.
pub fn channel(addr: &str) -> Result<Channel> {
    if let Some(path) = addr.strip_prefix("unix://") {
        let path: Arc<str> = path.into();
        return Ok(
            Endpoint::from_static("http://localhost").connect_with_connector_lazy(
                tower::service_fn(move |_: Uri| {
                    let path = path.clone();
                    async move { UnixStream::connect(&*path).await.map(TokioIo::new) }
                }),
            ),
        );
    }
    let host = addr.strip_prefix("tcp://").unwrap_or(addr);
    Ok(Endpoint::from_shared(format!("http://{host}"))
        .with_context(|| format!("invalid daemon address {addr:?}"))?
        .connect_lazy())
}

struct Backoff(Duration);

impl Backoff {
    const MIN: Duration = Duration::from_secs(1);
    const MAX: Duration = Duration::from_secs(10);

    fn new() -> Self {
        Self(Self::MIN)
    }

    fn reset(&mut self) {
        self.0 = Self::MIN;
    }

    async fn wait(&mut self) {
        tokio::time::sleep(self.0).await;
        self.0 = (self.0 * 2).min(Self::MAX);
    }
}

/// `SubscribeStatus`, decoding only the fields that `S` declares.
async fn subscribe_status<S>(channel: Channel) -> Result<Streaming<S>, Status>
where
    S: prost::Message + Default + Send + 'static,
{
    let request = proto::StatusRequest {
        get_full_peer_status: true,
        ..Default::default()
    };
    let mut grpc = tonic::client::Grpc::new(channel).max_decoding_message_size(MAX_MESSAGE);
    grpc.ready()
        .await
        .map_err(|err| Status::from_error(err.into()))?;
    grpc.server_streaming(
        Request::new(request),
        PathAndQuery::from_static("/daemon.DaemonService/SubscribeStatus"),
        ProstCodec::<proto::StatusRequest, S>::default(),
    )
    .await
    .map(Response::into_inner)
}

/// Reports every status until the receiver is gone.
pub async fn status_loop<S>(channel: Channel, tx: mpsc::UnboundedSender<Feed<S>>)
where
    S: prost::Message + Default + Send + 'static,
{
    let mut backoff = Backoff::new();
    while !tx.is_closed() {
        let error = match subscribe_status(channel.clone()).await {
            Ok(mut stream) => loop {
                match stream.next().await {
                    Some(Ok(status)) => {
                        backoff.reset();
                        if tx.unbounded_send(Feed::Status(Box::new(status))).is_err() {
                            return;
                        }
                    }
                    Some(Err(status)) => break status,
                    None => break Status::unavailable("status stream ended"),
                }
            },
            Err(status) => status,
        };
        log::debug!("status stream: {error}");
        let message = if socket_access_denied(&error) {
            Feed::AccessDenied
        } else if error.code() == Code::Unimplemented {
            Feed::Outdated
        } else {
            Feed::Unreachable
        };
        if tx.unbounded_send(message).is_err() {
            return;
        }
        backoff.wait().await;
    }
}

pub async fn event_loop<S>(mut client: Client, tx: mpsc::UnboundedSender<Feed<S>>) {
    let mut backoff = Backoff::new();
    while !tx.is_closed() {
        match client.subscribe_events(proto::SubscribeRequest {}).await {
            Ok(stream) => {
                backoff.reset();
                let mut stream = stream.into_inner();
                while let Some(Ok(event)) = stream.next().await {
                    if tx.unbounded_send(Feed::Event(event)).is_err() {
                        return;
                    }
                }
            }
            Err(status) => log::debug!("event stream: {status}"),
        }
        backoff.wait().await;
    }
}
