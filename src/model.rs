//! Presentation-independent logic over the daemon's messages.

use std::{collections::HashSet, time::SystemTime};

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::{
    i18n::{SharedString, t, tf},
    prefs,
    proto::{
        self, GetConfigResponse, GetFeaturesResponse, Network, PeerState, RunningConfig,
        SetConfigRequest,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Nothing heard from the daemon yet.
    Unknown,
    Connected,
    Connecting,
    Idle,
    NeedsLogin,
    LoginFailed,
    SessionExpired,
    Unavailable,
    AccessDenied,
    Outdated,
}

impl Status {
    pub fn parse(status: &str) -> Self {
        match status {
            "Connected" => Self::Connected,
            "Connecting" => Self::Connecting,
            "NeedsLogin" => Self::NeedsLogin,
            "LoginFailed" => Self::LoginFailed,
            "SessionExpired" => Self::SessionExpired,
            _ => Self::Idle,
        }
    }

    pub fn needs_login(self) -> bool {
        matches!(
            self,
            Self::NeedsLogin | Self::LoginFailed | Self::SessionExpired
        )
    }

    /// The daemon cannot be used at all.
    pub fn offline(self) -> bool {
        matches!(
            self,
            Self::Unavailable | Self::AccessDenied | Self::Outdated
        )
    }
}

// ---- Operations -----------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    None,
    Connecting,
    LoggingIn,
    Disconnecting,
    /// Changing profile; the flag tells whether it connects afterwards.
    Switching {
        connect: bool,
    },
}

/// What the connection switch shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toggle {
    pub on: bool,
    pub busy: bool,
    pub enabled: bool,
    pub label: &'static str,
}

impl Toggle {
    /// `cancellable` tells whether a transition can be abandoned already.
    pub fn new(status: Status, action: Action, cancellable: bool) -> Self {
        let state = |on, busy, enabled, label| Self {
            on,
            busy,
            enabled,
            label,
        };
        if status.offline() {
            return state(false, false, false, "connect.status.daemonUnavailable");
        }
        match action {
            Action::Disconnecting | Action::Switching { connect: false } => {
                return state(false, true, cancellable, "connect.status.disconnecting");
            }
            Action::Connecting | Action::LoggingIn | Action::Switching { connect: true } => {
                return state(true, true, cancellable, "connect.status.connecting");
            }
            Action::None => {}
        }
        match status {
            Status::Connected => state(true, false, true, "connect.status.connected"),
            Status::Connecting => state(true, true, true, "connect.status.connecting"),
            Status::Unknown => state(false, false, false, "connect.status.disconnected"),
            status if status.needs_login() => {
                state(false, false, true, "connect.status.loginRequired")
            }
            _ => state(false, false, true, "connect.status.disconnected"),
        }
    }
}

// ---- Profiles -------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    /// Display name, made unique among the user's profiles.
    pub name: String,
    /// The name as the user entered it; what renaming starts from.
    pub raw_name: String,
    pub email: Option<String>,
}

impl Profile {
    pub fn is_default(&self) -> bool {
        self.id == "default"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveProfile {
    Unknown,
    Own(Profile),
    /// The daemon runs a profile owned by a different user.
    Foreign,
}

impl ActiveProfile {
    pub fn find(profiles: &[Profile], id: &str) -> Self {
        profiles
            .iter()
            .find(|profile| profile.id == id)
            .map_or(Self::Foreign, |profile| Self::Own(profile.clone()))
    }

    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Own(profile) => Some(&profile.id),
            _ => None,
        }
    }
}

/// Attaches emails and tells apart profiles that share a name.
pub fn unique_profiles(profiles: &[proto::Profile]) -> Vec<Profile> {
    let mut unique: Vec<Profile> = profiles
        .iter()
        .map(|profile| {
            let duplicate = profiles.iter().filter(|p| p.name == profile.name).count() > 1;
            let short_id: String = profile.id.chars().take(8).collect();
            Profile {
                id: profile.id.clone(),
                name: if duplicate {
                    format!("{} ({short_id})", profile.name)
                } else {
                    profile.name.clone()
                },
                raw_name: profile.name.clone(),
                email: prefs::profile_email(&profile.id),
            }
        })
        .collect();
    unique.sort_by_cached_key(|p| (!p.is_default(), p.name.to_lowercase()));
    unique
}

pub fn username() -> String {
    nix::unistd::User::from_uid(nix::unistd::getuid())
        .ok()
        .flatten()
        .map(|user| user.name)
        .unwrap_or_default()
}

// ---- Networks -------------------------------------------------------------

pub fn is_exit_node(network: &Network) -> bool {
    network
        .range
        .split(',')
        .any(|range| matches!(range.trim(), "0.0.0.0/0" | "::/0"))
}

/// Routes to a domain; the daemon reports no usable range for them.
fn is_domain_route(network: &Network) -> bool {
    !network.domains.is_empty() && matches!(network.range.as_str(), "" | "invalid Prefix")
}

pub fn network_target(network: &Network) -> String {
    if is_domain_route(network) {
        network.domains.join(", ")
    } else {
        network.range.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkFilter {
    All,
    Active,
    Overlapping,
}

/// Ranges advertised by more than one network.
fn overlapping_ranges(networks: &[Network]) -> HashSet<&str> {
    let mut seen = HashSet::new();
    networks
        .iter()
        .filter(|n| !is_exit_node(n) && !is_domain_route(n))
        .map(|n| n.range.as_str())
        .filter(|range| !seen.insert(*range))
        .collect()
}

pub fn filter_networks(networks: &[Network], filter: NetworkFilter, query: &str) -> Vec<Network> {
    let query = query.trim().to_lowercase();
    let overlapping = overlapping_ranges(networks);
    let mut matching: Vec<Network> = networks
        .iter()
        .filter(|n| !is_exit_node(n))
        .filter(|n| match filter {
            NetworkFilter::All => true,
            NetworkFilter::Active => n.selected,
            NetworkFilter::Overlapping => {
                !is_domain_route(n) && overlapping.contains(n.range.as_str())
            }
        })
        .filter(|n| {
            query.is_empty()
                || n.id.to_lowercase().contains(&query)
                || network_target(n).to_lowercase().contains(&query)
        })
        .cloned()
        .collect();
    matching.sort_by_cached_key(|n| {
        let group = match filter {
            NetworkFilter::Overlapping => n.range.clone(),
            _ => String::new(),
        };
        (group, n.id.to_lowercase())
    });
    matching
}

// ---- Peers ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PeerStatus {
    Connected,
    Connecting,
    /// Online, but without a tunnel until there is traffic (lazy connections).
    Idle,
    /// The management server reports the peer as offline.
    Offline,
}

/// The daemon reports both sleeping and offline peers as "Idle". Offline ones
/// are placeholders: stamped with the time of the last network map and without
/// the SSH host key, which peers that are online have even while asleep.
/// Peers that were never connected to have no timestamp.
pub fn peer_status(peer: &PeerState) -> PeerStatus {
    match peer.conn_status.as_str() {
        "Connected" => PeerStatus::Connected,
        "Connecting" => PeerStatus::Connecting,
        _ if !peer.ssh_host_key.is_empty() => PeerStatus::Idle,
        _ if peer.conn_status_update.is_none_or(|at| at.seconds <= 0) => PeerStatus::Idle,
        _ => PeerStatus::Offline,
    }
}

pub fn peer_name(peer: &PeerState) -> String {
    if peer.fqdn.is_empty() {
        peer.ip.clone()
    } else {
        short_name(&peer.fqdn).to_string()
    }
}

/// The host part of a FQDN.
pub fn short_name(fqdn: &str) -> &str {
    fqdn.split('.').next().unwrap_or(fqdn)
}

/// An address without its prefix length.
pub fn bare_ip(ip: &str) -> &str {
    ip.split('/').next().unwrap_or(ip)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerFilter {
    All,
    Online,
    Offline,
}

pub fn filter_peers(peers: &[PeerState], filter: PeerFilter, query: &str) -> Vec<PeerState> {
    let query = query.trim().to_lowercase();
    let mut matching: Vec<PeerState> = peers
        .iter()
        .filter(|p| match filter {
            PeerFilter::All => true,
            PeerFilter::Online => peer_status(p) != PeerStatus::Offline,
            PeerFilter::Offline => peer_status(p) == PeerStatus::Offline,
        })
        .filter(|p| {
            query.is_empty()
                || p.fqdn.to_lowercase().contains(&query)
                || p.ip.contains(&query)
                || p.ipv6.to_lowercase().contains(&query)
        })
        .cloned()
        .collect();
    matching.sort_by_cached_key(|p| (peer_status(p), peer_name(p).to_lowercase()));
    matching
}

pub fn latency_ms(peer: &PeerState) -> Option<f64> {
    let latency = peer.latency.as_ref()?;
    let ms = latency.seconds as f64 * 1e3 + f64::from(latency.nanos) / 1e6;
    (ms > 0.).then_some(ms)
}

pub fn format_latency(ms: f64) -> String {
    if ms < 1. {
        "<1 ms".to_string()
    } else {
        format!("{ms:.0} ms")
    }
}

pub fn format_bytes(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

// ---- Time -----------------------------------------------------------------

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// How long ago a timestamp was. Go's zero time counts as never.
pub fn time_ago(timestamp: Option<&prost_types::Timestamp>, now: i64) -> SharedString {
    let Some(at) = timestamp.map(|t| t.seconds).filter(|s| *s > 0) else {
        return t("peers.details.never");
    };
    let elapsed = (now - at).max(0);
    if elapsed < 5 {
        return t("peers.details.justNow");
    }
    let (value, unit) = match elapsed {
        ..60 => (elapsed, "s"),
        60..3600 => (elapsed / 60, "min"),
        3600..86400 => (elapsed / 3600, "h"),
        _ => (elapsed / 86400, "d"),
    };
    format!("−{value} {unit}").into()
}

pub fn remaining_label(seconds: i64) -> SharedString {
    let unit = |count: i64, one: &str, many: &str| {
        if count == 1 {
            t(one)
        } else {
            tf(many, &[("count", &count.to_string())])
        }
    };
    match seconds {
        ..60 => t("tray.session.unit.lessThanMinute"),
        60..3600 => unit(
            seconds / 60,
            "tray.session.unit.minute",
            "tray.session.unit.minutes",
        ),
        3600..86400 => unit(
            seconds / 3600,
            "tray.session.unit.hour",
            "tray.session.unit.hours",
        ),
        _ => unit(
            seconds / 86400,
            "tray.session.unit.day",
            "tray.session.unit.days",
        ),
    }
}

// ---- Management URL -------------------------------------------------------

pub const CLOUD_MANAGEMENT_URL: &str = "https://api.netbird.io:443";

pub fn is_cloud_url(url: &str) -> bool {
    matches!(
        url.trim(),
        "" | CLOUD_MANAGEMENT_URL | "https://api.wiretrustee.com:443"
    )
}

/// Adds the default scheme; `None` if `input` cannot be a server address.
pub fn normalize_management_url(input: &str) -> Option<String> {
    let input = input.trim();
    let url = if input.contains("://") {
        input.to_string()
    } else {
        format!("https://{input}")
    };
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if port.is_some_and(|p| !matches!(p.parse::<u16>(), Ok(1..))) {
        return None;
    }
    let label_ok = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let host_ok = host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::Ipv4Addr>().is_ok()
        || (host.contains('.')
            && host.split('.').all(label_ok)
            && host
                .rsplit('.')
                .next()
                .is_some_and(|tld| tld.len() > 1 && tld.chars().all(|c| c.is_ascii_alphabetic())));
    let clean = !url.chars().any(|c| c.is_whitespace() || c.is_control());
    (host_ok && clean).then_some(url)
}

pub fn valid_interface_name(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// First 16 hex digits in groups of four, as the daemon prints them elsewhere.
pub fn short_fingerprint(key: &str) -> Option<String> {
    let digits: Vec<char> = key.chars().take(16).collect();
    (digits.len() >= 8).then(|| {
        digits
            .chunks(4)
            .map(|group| group.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("-")
    })
}

// ---- Restrictions ---------------------------------------------------------

bitflags! {
    /// What an administrator turned off.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Features: u8 {
        const NO_PROFILES = 1;
        const NO_SETTINGS = 1 << 1;
        const NO_NETWORKS = 1 << 2;
        const NO_ADVANCED_VIEW = 1 << 3;
    }
}

impl From<&GetFeaturesResponse> for Features {
    fn from(features: &GetFeaturesResponse) -> Self {
        let mut set = Self::empty();
        set.set(Self::NO_PROFILES, features.disable_profiles);
        set.set(Self::NO_SETTINGS, features.disable_update_settings);
        set.set(Self::NO_NETWORKS, features.disable_networks);
        set.set(
            Self::NO_ADVANCED_VIEW,
            features.disable_advanced_view.unwrap_or(false),
        );
        set
    }
}

// ---- Settings -------------------------------------------------------------

macro_rules! settings {
    (
        flags { $($name:ident: $field:ident, $mdm:literal $(, $running:ident)?;)* }
        others { $($other:ident: $other_mdm:literal;)* }
    ) => {
        /// A boolean in the daemon's configuration.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Flag { $($name),* }

        /// The position of each setting in [`Settings`].
        #[allow(clippy::enum_variant_names)]
        enum Bit { $($name,)* $($other),* }

        bitflags! {
            /// A set of the daemon's settings, one bit each.
            #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
            pub struct Settings: u32 {
                $(#[allow(non_upper_case_globals)] const $name = 1 << Bit::$name as u32;)*
                $(#[allow(non_upper_case_globals)] const $other = 1 << Bit::$other as u32;)*
            }
        }

        impl Settings {
            /// The booleans for which the daemon reports what the connection runs with.
            const REPORTED: Self = Self::empty()
                $($(.union({ stringify!($running); Self::$name }))?)*;

            /// The booleans that are on.
            pub fn on(config: &GetConfigResponse) -> Self {
                let mut set = Self::empty();
                $(set.set(Self::$name, config.$field);)*
                set
            }

            /// The booleans that are on in the current connection.
            fn running(config: &RunningConfig) -> Self {
                let mut set = Self::empty();
                $($(set.set(Self::$name, config.$running);)?)*
                set
            }

            /// The settings an administrator's policy refers to by these names.
            pub fn named(names: &[String]) -> Self {
                names
                    .iter()
                    .map(|name| match name.as_str() {
                        $($mdm => Self::$name,)*
                        $($other_mdm => Self::$other,)*
                        _ => Self::empty(),
                    })
                    .collect()
            }

            /// Records new values for these booleans, both locally and in the
            /// request to send.
            pub fn write(self, value: bool, config: &mut GetConfigResponse, request: &mut SetConfigRequest) {
                $(if self.contains(Self::$name) {
                    config.$field = value;
                    request.$field = Some(value);
                })*
            }
        }

        impl From<Flag> for Settings {
            fn from(flag: Flag) -> Self {
                match flag { $(Flag::$name => Self::$name),* }
            }
        }
    };
}

settings! {
    flags {
        DisableAutoConnect: disable_auto_connect, "disableAutoConnect";
        DisableNotifications: disable_notifications, "disableNotifications";
        NetworkMonitor: network_monitor, "networkMonitor", network_monitor;
        DisableDns: disable_dns, "disableDNS", disable_dns;
        DisableClientRoutes: disable_client_routes, "disableClientRoutes", disable_client_routes;
        DisableServerRoutes: disable_server_routes, "disableServerRoutes", disable_server_routes;
        DisableIpv6: disable_ipv6, "disableIPv6", disable_ipv6;
        BlockInbound: block_inbound, "blockInbound", block_inbound;
        BlockLan: block_lan_access, "blockLANAccess", block_lan_access;
        MlKem: pq_mlkem_enabled, "mlkemEnabled";
        MlKemStrict: pq_mlkem_strict, "mlkemStrict";
        Rosenpass: rosenpass_enabled, "rosenpassEnabled", rosenpass_enabled;
        RosenpassPermissive: rosenpass_permissive, "rosenpassPermissive", rosenpass_permissive;
    }
    others {
        ManagementUrl: "managementURL";
        InterfaceName: "interfaceName";
        WireguardPort: "wireguardPort";
        Mtu: "mtu";
        PreSharedKey: "preSharedKey";
    }
}

impl Settings {
    /// Those whose configured value differs from the one the connection runs with.
    pub fn awaiting_reconnect(config: &GetConfigResponse, running: &RunningConfig) -> Self {
        (Self::on(config) ^ Self::running(running)) & Self::REPORTED
    }

    /// What has to be turned off when `flag` becomes `value`.
    pub fn excluded_by(flag: Flag, value: bool) -> Self {
        match (flag, value) {
            // The two key exchanges exclude each other.
            (Flag::MlKem, true) => Self::Rosenpass | Self::RosenpassPermissive,
            (Flag::Rosenpass, true) => Self::MlKem | Self::MlKemStrict,
            (Flag::MlKem, false) => Self::MlKemStrict,
            (Flag::Rosenpass, false) => Self::RosenpassPermissive,
            _ => Self::empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(id: &str, range: &str, domains: &[&str], selected: bool) -> Network {
        Network {
            id: id.into(),
            range: range.into(),
            selected,
            domains: domains.iter().map(|d| d.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn classifies_and_filters_networks() {
        let all = [
            network("b", "10.0.0.0/8", &[], false),
            network("A", "10.0.0.0/8", &[], true),
            network("dns", "invalid Prefix", &["x.example"], false),
            network("dns2", "invalid Prefix", &["y.example"], false),
            network("exit", "0.0.0.0/0, ::/0", &[], false),
        ];
        assert!(is_exit_node(&all[4]) && !is_exit_node(&all[0]));
        let ids = |filter, query: &str| {
            filter_networks(&all, filter, query)
                .into_iter()
                .map(|n| n.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(NetworkFilter::All, ""), ["A", "b", "dns", "dns2"]);
        assert_eq!(ids(NetworkFilter::Active, ""), ["A"]);
        assert_eq!(ids(NetworkFilter::Overlapping, ""), ["A", "b"]);
        assert_eq!(ids(NetworkFilter::All, " Y.EX"), ["dns2"]);
    }

    #[test]
    fn sorts_connected_peers_first() {
        let peer = |fqdn: &str, status: &str| PeerState {
            fqdn: fqdn.into(),
            conn_status: status.into(),
            ..Default::default()
        };
        let peers = [
            peer("a.nb", "Idle"),
            peer("c.nb", "Connected"),
            peer("B.nb", "Connected"),
        ];
        let names: Vec<_> = filter_peers(&peers, PeerFilter::All, "")
            .iter()
            .map(peer_name)
            .collect();
        assert_eq!(names, ["B", "c", "a"]);
    }

    #[test]
    fn tells_sleeping_peers_from_offline_ones() {
        let peer = |status: &str, seconds: i64, key: &[u8]| PeerState {
            conn_status: status.into(),
            conn_status_update: Some(prost_types::Timestamp { seconds, nanos: 0 }),
            ssh_host_key: key.to_vec(),
            ..Default::default()
        };
        // Go's zero time, as sent for peers that were never connected to.
        const NEVER: i64 = -62_135_596_800;
        let peers = [
            peer("Idle", NEVER, b""),
            peer("Idle", 1_700_000_000, b"key"),
            peer("Connecting", 1_700_000_000, b""),
            peer("Idle", 1_700_000_000, b""),
        ];
        assert_eq!(
            peers.each_ref().map(peer_status),
            [
                PeerStatus::Idle,
                PeerStatus::Idle,
                PeerStatus::Connecting,
                PeerStatus::Offline
            ]
        );
        assert_eq!(filter_peers(&peers, PeerFilter::Online, "").len(), 3);
        assert_eq!(filter_peers(&peers, PeerFilter::Offline, "").len(), 1);
    }

    #[test]
    fn management_urls() {
        for (input, expected) in [
            ("nb.example.com", Some("https://nb.example.com")),
            (
                " http://nb.example.com:33073/x ",
                Some("http://nb.example.com:33073/x"),
            ),
            ("localhost:80", Some("https://localhost:80")),
            ("10.0.0.1", Some("https://10.0.0.1")),
            ("999.0.0.1", None),
            ("nb.example.com:99999", None),
            ("ftp://nb.example.com", None),
            ("foo", None),
            ("-a.example.com", None),
            ("a b.example.com", None),
            ("", None),
        ] {
            assert_eq!(
                normalize_management_url(input).as_deref(),
                expected,
                "{input:?}"
            );
        }
    }

    #[test]
    fn formats() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_latency(0.4), "<1 ms");
        assert_eq!(&*remaining_label(3600), "1 hour");
        assert_eq!(&*remaining_label(3 * 86400), "3 days");
        assert_eq!(&*remaining_label(-5), "less than a minute");
        assert_eq!(
            short_fingerprint("0123456789abcdef99").as_deref(),
            Some("0123-4567-89ab-cdef")
        );
        assert_eq!(short_fingerprint("0123"), None);
        assert!(valid_interface_name("wt0") && !valid_interface_name("a/b"));
        assert!(!valid_interface_name("abcdefghijklmnop"));
    }

    #[test]
    fn compares_settings_with_the_connection() {
        let config = GetConfigResponse {
            disable_dns: true,
            block_inbound: true,
            pq_mlkem_enabled: true,
            ..Default::default()
        };
        let running = RunningConfig {
            block_inbound: true,
            network_monitor: true,
            ..Default::default()
        };
        // ML-KEM differs too, but the daemon does not report it.
        assert_eq!(
            Settings::awaiting_reconnect(&config, &running),
            Settings::DisableDns | Settings::NetworkMonitor
        );
    }

    #[test]
    fn writes_settings() {
        let mut config = GetConfigResponse {
            rosenpass_enabled: true,
            disable_dns: true,
            ..Default::default()
        };
        let mut request = SetConfigRequest::default();
        let excluded = Settings::excluded_by(Flag::MlKem, true) & Settings::on(&config);
        assert_eq!(excluded, Settings::Rosenpass);
        excluded.write(false, &mut config, &mut request);
        Settings::from(Flag::MlKem).write(true, &mut config, &mut request);
        assert_eq!(
            Settings::on(&config),
            Settings::MlKem | Settings::DisableDns
        );
        assert_eq!(request.rosenpass_enabled, Some(false));
        assert_eq!(request.pq_mlkem_enabled, Some(true));
        assert_eq!(
            (request.disable_dns, request.rosenpass_permissive),
            (None, None)
        );
    }

    #[test]
    fn names_managed_settings() {
        let names = ["mtu", "disableDNS", "somethingNew"].map(String::from);
        assert_eq!(
            Settings::named(&names),
            Settings::Mtu | Settings::DisableDns
        );
    }

    #[test]
    fn tells_duplicate_profiles_apart() {
        let profile = |id: &str, name: &str| proto::Profile {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let profiles = unique_profiles(&[
            profile("0123456789ab", "work"),
            profile("ba9876543210", "work"),
            profile("default", "default"),
        ]);
        let names: Vec<_> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["default", "work (01234567)", "work (ba987654)"]);
        let raw: Vec<_> = profiles.iter().map(|p| p.raw_name.as_str()).collect();
        assert_eq!(raw, ["default", "work", "work"]);
    }

    #[test]
    fn go_zero_time_is_never() {
        let zero = prost_types::Timestamp {
            seconds: -62135596800,
            nanos: 0,
        };
        assert_eq!(&*time_ago(Some(&zero), 0), "Never");
        assert_eq!(&*time_ago(None, 0), "Never");
        let at = prost_types::Timestamp {
            seconds: 100,
            nanos: 0,
        };
        assert_eq!(&*time_ago(Some(&at), 100), "Just now");
        assert_eq!(&*time_ago(Some(&at), 220), "−2 min");
    }
}
