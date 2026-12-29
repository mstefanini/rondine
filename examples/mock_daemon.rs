//! An in-memory stand-in for the NetBird daemon, for developing and testing
//! the client without touching a real VPN.
//!
//!     cargo run --example mock_daemon -- /tmp/mock.sock [needs-login]
//!     make run ARGS="--daemon-addr unix:///tmp/mock.sock"
//!
//! Every request that changes something is printed. Lines on standard input send
//! events: `approval`, `session-warning`, or anything else to show as a message.

use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{Stream, StreamExt};
use rondine::proto::{
    daemon_service_server::{DaemonService, DaemonServiceServer},
    *,
};
use tokio::sync::{broadcast, watch};
use tokio_stream::wrappers::{BroadcastStream, UnixListenerStream, WatchStream};
use tonic::{Request, Response, Status};

type Reply<T> = Result<Response<T>, Status>;
type BoxStream<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

struct World {
    status: &'static str,
    revision: u64,
    networks: Vec<Network>,
    profiles: Vec<Profile>,
    config: GetConfigResponse,
}

#[derive(Clone)]
struct Mock {
    world: Arc<Mutex<World>>,
    changed: watch::Sender<()>,
    events: broadcast::Sender<SystemEvent>,
}

fn timestamp(offset: i64) -> Option<prost_types::Timestamp> {
    Some(prost_types::Timestamp {
        seconds: rondine::model::unix_now() + offset,
        nanos: 0,
    })
}

fn peers() -> Vec<PeerState> {
    let names = [
        "build-server",
        "database",
        "gateway-berlin",
        "gateway-tokyo",
        "laptop",
        "media",
        "nas",
        "office-router",
        "phone",
        "printer",
        "staging",
        "workstation",
    ];
    names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let connected = i % 3 != 2;
            PeerState {
                ip: format!("100.64.0.{}", i + 10),
                ipv6: format!("fd00:1234::{:x}", i + 10),
                pub_key: format!("mockkey{i}AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="),
                conn_status: match i % 3 {
                    2 if i % 2 == 0 => "Connecting",
                    2 => "Idle",
                    _ => "Connected",
                }
                .into(),
                conn_status_update: timestamp(-900 * (i as i64 + 1)),
                // Without a key an "Idle" peer is offline; with one it's asleep.
                ssh_host_key: if i == 11 { vec![] } else { b"mock".to_vec() },
                relayed: i % 4 == 1,
                relay_address: "rels://relay.example.com:443".into(),
                local_ice_candidate_type: "host".into(),
                local_ice_candidate_endpoint: "192.168.1.5:51820".into(),
                remote_ice_candidate_type: "srflx".into(),
                remote_ice_candidate_endpoint: format!("203.0.113.{i}:51820"),
                fqdn: format!("{name}.mock.example"),
                last_wireguard_handshake: connected.then(|| timestamp(-42)).flatten(),
                bytes_rx: if connected {
                    7_340_032 * (i as i64 + 1)
                } else {
                    0
                },
                bytes_tx: if connected {
                    91_000 * (i as i64 + 1)
                } else {
                    0
                },
                networks: if i == 2 {
                    vec!["10.20.0.0/16".into()]
                } else {
                    vec![]
                },
                latency: connected.then_some(prost_types::Duration {
                    seconds: 0,
                    nanos: 900_000 + 24_000_000 * i as i32,
                }),
                ..Default::default()
            }
        })
        .collect()
}

fn networks() -> Vec<Network> {
    let network = |id: &str, range: &str, domains: &[&str], selected| Network {
        id: id.into(),
        range: range.into(),
        selected,
        domains: domains.iter().map(|d| d.to_string()).collect(),
        ..Default::default()
    };
    vec![
        network("berlin-lan", "10.20.0.0/16", &[], true),
        network("tokyo-lan", "10.20.0.0/16", &[], false),
        network("office", "192.168.50.0/24", &[], true),
        network("wiki", "invalid Prefix", &["wiki.example.com"], false),
        network("exit-berlin", "0.0.0.0/0, ::/0", &[], false),
        network("exit-tokyo", "0.0.0.0/0", &[], false),
    ]
}

impl Mock {
    fn new(status: &'static str) -> Self {
        let profile = |id: &str, name: &str, is_active| Profile {
            id: id.into(),
            name: name.into(),
            is_active,
            ..Default::default()
        };
        Self {
            world: Arc::new(Mutex::new(World {
                status,
                revision: 1,
                networks: networks(),
                profiles: vec![
                    profile("default", "default", true),
                    profile("0123456789abcdef", "work", false),
                ],
                config: GetConfigResponse {
                    management_url: "https://api.netbird.io:443".into(),
                    interface_name: "wt0".into(),
                    wireguard_port: 51820,
                    mtu: 1280,
                    network_monitor: true,
                    pre_shared_key: "**********".into(),
                    ..Default::default()
                },
            })),
            changed: watch::channel(()).0,
            events: broadcast::channel(16).0,
        }
    }

    fn change<T>(&self, f: impl FnOnce(&mut World) -> T) -> T {
        let result = f(&mut self.world.lock().unwrap());
        self.changed.send_replace(());
        result
    }

    fn snapshot(&self) -> StatusResponse {
        let world = self.world.lock().unwrap();
        let connected = world.status == "Connected";
        let c = &world.config;
        StatusResponse {
            status: world.status.into(),
            daemon_version: "0.85.2-mock".into(),
            session_expires_at: connected.then(|| timestamp(5 * 3600 + 60)).flatten(),
            client_routes_disabled: Some(c.disable_client_routes),
            running_config: connected.then(|| RunningConfig {
                // The mock never picks up changes until reconnected.
                network_monitor: true,
                ..Default::default()
            }),
            full_status: Some(FullStatus {
                networks_revision: world.revision,
                peers: if connected { peers() } else { vec![] },
                local_peer_state: connected.then(|| LocalPeerState {
                    ip: "100.64.0.2/16".into(),
                    ipv6: "fd00:1234::2/64".into(),
                    fqdn: "this-machine.mock.example".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        }
    }

    fn connect_later(&self) {
        self.change(|w| w.status = "Connecting");
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            this.change(|w| {
                if w.status == "Connecting" {
                    w.status = "Connected";
                }
            });
        });
    }
}

macro_rules! unsupported {
    ($($name:ident($request:ty) -> $response:ty;)*) => {
        // Spelled out because `async_trait` does not look inside macros.
        $(fn $name<'s, 'f>(
            &'s self,
            _: Request<$request>,
        ) -> Pin<Box<dyn Future<Output = Reply<$response>> + Send + 'f>>
        where
            's: 'f,
            Self: 'f,
        {
            Box::pin(async { Err(Status::unimplemented(stringify!($name))) })
        })*
    };
}

#[tonic::async_trait]
impl DaemonService for Mock {
    type SubscribeStatusStream = BoxStream<StatusResponse>;
    type SubscribeEventsStream = BoxStream<SystemEvent>;
    type StartCaptureStream = BoxStream<CapturePacket>;
    type ExposeServiceStream = BoxStream<ExposeServiceEvent>;

    async fn status(&self, _: Request<StatusRequest>) -> Reply<StatusResponse> {
        Ok(Response::new(self.snapshot()))
    }

    async fn subscribe_status(
        &self,
        _: Request<StatusRequest>,
    ) -> Reply<Self::SubscribeStatusStream> {
        let this = self.clone();
        let stream = WatchStream::new(self.changed.subscribe()).map(move |()| Ok(this.snapshot()));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn subscribe_events(
        &self,
        _: Request<SubscribeRequest>,
    ) -> Reply<Self::SubscribeEventsStream> {
        let stream = BroadcastStream::new(self.events.subscribe())
            .filter_map(|event| async { event.ok().map(Ok) });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn up(&self, request: Request<UpRequest>) -> Reply<UpResponse> {
        println!("Up {:?}", request.into_inner());
        self.connect_later();
        Ok(Response::new(UpResponse::default()))
    }

    async fn down(&self, _: Request<DownRequest>) -> Reply<DownResponse> {
        println!("Down");
        tokio::time::sleep(Duration::from_millis(400)).await;
        self.change(|w| w.status = "Idle");
        Ok(Response::new(DownResponse::default()))
    }

    async fn login(&self, request: Request<LoginRequest>) -> Reply<LoginResponse> {
        println!("Login profile={:?}", request.into_inner().profile_name);
        let needed = self.world.lock().unwrap().status == "NeedsLogin";
        Ok(Response::new(LoginResponse {
            needs_sso_login: needed,
            user_code: "MOCK-CODE".into(),
            // Deliberately not a web address: the client must not open it.
            verification_uri: "mock:sign-in".into(),
            ..Default::default()
        }))
    }

    async fn wait_sso_login(
        &self,
        request: Request<WaitSsoLoginRequest>,
    ) -> Reply<WaitSsoLoginResponse> {
        println!("WaitSSOLogin {}", request.into_inner().user_code);
        tokio::time::sleep(Duration::from_secs(4)).await;
        Ok(Response::new(WaitSsoLoginResponse {
            email: "someone@example.com".into(),
        }))
    }

    async fn get_config(&self, _: Request<GetConfigRequest>) -> Reply<GetConfigResponse> {
        Ok(Response::new(self.world.lock().unwrap().config.clone()))
    }

    async fn set_config(&self, request: Request<SetConfigRequest>) -> Reply<SetConfigResponse> {
        let r = request.into_inner();
        println!("SetConfig {r:?}");
        self.change(|w| {
            let c = &mut w.config;
            macro_rules! copy {
                ($($field:ident),*) => { $(if let Some(v) = r.$field { c.$field = v; })* };
            }
            copy!(
                disable_auto_connect,
                disable_notifications,
                network_monitor,
                disable_dns,
                disable_client_routes,
                disable_server_routes,
                disable_ipv6,
                block_inbound,
                block_lan_access,
                pq_mlkem_enabled,
                pq_mlkem_strict,
                rosenpass_enabled,
                rosenpass_permissive,
                interface_name,
                wireguard_port,
                mtu
            );
            if !r.management_url.is_empty() {
                c.management_url = r.management_url;
            }
        });
        Ok(Response::new(SetConfigResponse::default()))
    }

    async fn list_networks(&self, _: Request<ListNetworksRequest>) -> Reply<ListNetworksResponse> {
        Ok(Response::new(ListNetworksResponse {
            routes: self.world.lock().unwrap().networks.clone(),
        }))
    }

    async fn select_networks(
        &self,
        request: Request<SelectNetworksRequest>,
    ) -> Reply<SelectNetworksResponse> {
        self.set_selected(request.into_inner(), true)
    }

    async fn deselect_networks(
        &self,
        request: Request<SelectNetworksRequest>,
    ) -> Reply<SelectNetworksResponse> {
        self.set_selected(request.into_inner(), false)
    }

    async fn list_profiles(&self, _: Request<ListProfilesRequest>) -> Reply<ListProfilesResponse> {
        Ok(Response::new(ListProfilesResponse {
            profiles: self.world.lock().unwrap().profiles.clone(),
        }))
    }

    async fn get_active_profile(
        &self,
        _: Request<GetActiveProfileRequest>,
    ) -> Reply<GetActiveProfileResponse> {
        let world = self.world.lock().unwrap();
        let active = world.profiles.iter().find(|p| p.is_active).cloned();
        let active = active.unwrap_or_default();
        Ok(Response::new(GetActiveProfileResponse {
            profile_name: active.name,
            id: active.id,
            ..Default::default()
        }))
    }

    async fn switch_profile(
        &self,
        request: Request<SwitchProfileRequest>,
    ) -> Reply<SwitchProfileResponse> {
        let id = request.into_inner().profile_name.unwrap_or_default();
        println!("SwitchProfile {id}");
        self.change(|w| w.profiles.iter_mut().for_each(|p| p.is_active = p.id == id));
        Ok(Response::new(SwitchProfileResponse { id }))
    }

    async fn add_profile(&self, request: Request<AddProfileRequest>) -> Reply<AddProfileResponse> {
        let name = request.into_inner().profile_name;
        println!("AddProfile {name}");
        let id = self.change(|w| {
            let id = format!("mock{:012}", w.profiles.len());
            w.profiles.push(Profile {
                id: id.clone(),
                name,
                ..Default::default()
            });
            id
        });
        Ok(Response::new(AddProfileResponse { id }))
    }

    async fn rename_profile(
        &self,
        request: Request<RenameProfileRequest>,
    ) -> Reply<RenameProfileResponse> {
        let r = request.into_inner();
        println!("RenameProfile {} {}", r.handle, r.new_profile_name);
        self.change(|w| {
            if let Some(p) = w.profiles.iter_mut().find(|p| p.id == r.handle) {
                p.name = r.new_profile_name;
            }
        });
        Ok(Response::new(RenameProfileResponse::default()))
    }

    async fn remove_profile(
        &self,
        request: Request<RemoveProfileRequest>,
    ) -> Reply<RemoveProfileResponse> {
        let id = request.into_inner().profile_name;
        println!("RemoveProfile {id}");
        self.change(|w| w.profiles.retain(|p| p.id != id));
        Ok(Response::new(RemoveProfileResponse::default()))
    }

    async fn logout(&self, request: Request<LogoutRequest>) -> Reply<LogoutResponse> {
        println!("Logout {:?}", request.into_inner().profile_name);
        self.change(|w| w.status = "NeedsLogin");
        Ok(Response::new(LogoutResponse::default()))
    }

    async fn get_features(&self, _: Request<GetFeaturesRequest>) -> Reply<GetFeaturesResponse> {
        Ok(Response::new(GetFeaturesResponse::default()))
    }

    async fn start_capture(
        &self,
        _: Request<StartCaptureRequest>,
    ) -> Reply<Self::StartCaptureStream> {
        Err(Status::unimplemented("start_capture"))
    }

    async fn expose_service(
        &self,
        _: Request<ExposeServiceRequest>,
    ) -> Reply<Self::ExposeServiceStream> {
        Err(Status::unimplemented("expose_service"))
    }

    unsupported! {
        get_log_level(GetLogLevelRequest) -> GetLogLevelResponse;
        set_log_level(SetLogLevelRequest) -> SetLogLevelResponse;
        debug_bundle(DebugBundleRequest) -> DebugBundleResponse;
        start_bundle_capture(StartBundleCaptureRequest) -> StartBundleCaptureResponse;
        stop_bundle_capture(StopBundleCaptureRequest) -> StopBundleCaptureResponse;
        forwarding_rules(EmptyRequest) -> ForwardingRulesResponse;
        list_states(ListStatesRequest) -> ListStatesResponse;
        clean_state(CleanStateRequest) -> CleanStateResponse;
        delete_state(DeleteStateRequest) -> DeleteStateResponse;
        set_sync_response_persistence(SetSyncResponsePersistenceRequest) -> SetSyncResponsePersistenceResponse;
        trace_packet(TracePacketRequest) -> TracePacketResponse;
        get_events(GetEventsRequest) -> GetEventsResponse;
        register_ui_log(RegisterUiLogRequest) -> RegisterUiLogResponse;
        claim_profile(ClaimProfileRequest) -> ClaimProfileResponse;
        trigger_update(TriggerUpdateRequest) -> TriggerUpdateResponse;
        get_peer_ssh_host_key(GetPeerSshHostKeyRequest) -> GetPeerSshHostKeyResponse;
        request_jwt_auth(RequestJwtAuthRequest) -> RequestJwtAuthResponse;
        wait_jwt_token(WaitJwtTokenRequest) -> WaitJwtTokenResponse;
        request_extend_auth_session(RequestExtendAuthSessionRequest) -> RequestExtendAuthSessionResponse;
        wait_extend_auth_session(WaitExtendAuthSessionRequest) -> WaitExtendAuthSessionResponse;
        dismiss_session_warning(DismissSessionWarningRequest) -> DismissSessionWarningResponse;
        start_cpu_profile(StartCpuProfileRequest) -> StartCpuProfileResponse;
        stop_cpu_profile(StopCpuProfileRequest) -> StopCpuProfileResponse;
        get_installer_result(InstallerResultRequest) -> InstallerResultResponse;
        wails_ui_ready(WailsUiReadyRequest) -> WailsUiReadyResponse;
    }

    async fn respond_approval(
        &self,
        request: Request<RespondApprovalRequest>,
    ) -> Reply<RespondApprovalResponse> {
        println!("RespondApproval {:?}", request.into_inner());
        Ok(Response::new(RespondApprovalResponse::default()))
    }
}

impl Mock {
    fn set_selected(
        &self,
        request: SelectNetworksRequest,
        selected: bool,
    ) -> Reply<SelectNetworksResponse> {
        println!(
            "{} {:?}",
            if selected { "Select" } else { "Deselect" },
            request.network_i_ds
        );
        self.change(|w| {
            for network in &mut w.networks {
                if request.all || request.network_i_ds.contains(&network.id) {
                    network.selected = selected;
                }
            }
            w.revision += 1;
        });
        Ok(Response::new(SelectNetworksResponse::default()))
    }
}

fn event(line: &str) -> SystemEvent {
    let metadata: &[(&str, &str)] = match line {
        "approval" => &[
            ("request_id", "1"),
            ("kind", "vnc"),
            ("peer_name", "laptop.mock.example"),
            ("source_ip", "100.64.0.14"),
        ],
        "session-warning" => &[("session_warning", "true")],
        _ => &[],
    };
    let category = match line {
        "approval" => system_event::Category::Approval,
        _ => system_event::Category::System,
    };
    SystemEvent {
        id: "mock".into(),
        category: category.into(),
        user_message: if metadata.is_empty() {
            line.into()
        } else {
            String::new()
        },
        metadata: metadata
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
        ..Default::default()
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: mock_daemon <socket> [needs-login]")?;
    let status = match args.next().as_deref() {
        Some("needs-login") => "NeedsLogin",
        Some("connected") => "Connected",
        _ => "Idle",
    };
    // Fails if the path exists: it could be a real daemon's socket.
    let listener = tokio::net::UnixListener::bind(&path)?;
    println!("listening on unix://{path}");
    let mock = Mock::new(status);
    let events = mock.events.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            // Nobody may be listening.
            let _ = events.send(event(line.trim()));
        }
    });
    tonic::transport::Server::builder()
        .add_service(DaemonServiceServer::new(mock))
        .serve_with_incoming(UnixListenerStream::new(listener))
        .await?;
    Ok(())
}
