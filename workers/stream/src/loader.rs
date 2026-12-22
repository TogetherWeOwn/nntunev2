use std::fmt::{Display, Formatter};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::pool::Lane;

pub const MAX_PROVIDER_REQUEST_BYTES: u64 = 8 * 1024;
pub const MAX_CAPABILITY_BYTES: u64 = 4 * 1024;
pub const MAX_PROOF_BYTES: u64 = 2 * 1024;
pub const MAX_NESTED_RESERVE_BYTES: u64 = 8 * 1024;
pub const MAX_SCOPE_ENVELOPE_BYTES: u64 = 256 * 1024;
pub const MAX_PLAN_BYTES: u64 = 768 * 1024;
pub const MAX_METADATA_BYTES: u64 = 896 * 1024;
pub const MAX_MANIFEST_RESPONSE_BYTES: u64 = 1024 * 1024;
pub const MAX_MANIFEST_CHECK_BYTES: u64 = 1024;
pub const MAX_ENCODED_ARTICLE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_DECODED_ARTICLE_BYTES: u64 = 1024 * 1024;
pub const MAX_BLOCK_BYTES: u64 = 64 * 1024;
pub const MAX_EXTRA_BUFFER_BYTES: u64 = 8 * 1024 * 1024;

pub const MAX_SCOPE_DEPTH: u32 = 8;
pub const MAX_SCOPE_TARGETS: u32 = 500;
pub const MAX_PLAN_ACTIONS: u32 = 2048;
pub const MIN_PLAN_ACTIONS: u32 = 1;

pub const MAX_EFFECTIVE_CONNECTIONS: i64 = 50;
pub const REFUSAL_USE_PERMILLE: u64 = 900;

pub const MAX_RETAINED_JTIS: u64 = 100_000;
pub const MAX_PROOF_NONCES: u64 = 500_000;
pub const MAX_AUDIT_OUTBOX: u64 = 100_000;
pub const MAX_GLOBAL_SCOPES: u64 = 100_000;
pub const MAX_ACTION_ROWS: u64 = 2_000_000;

pub const MAX_NONTERMINAL_JTIS_PER_OWNER: u32 = 8;
pub const MAX_OPEN_SCOPES_PER_OWNER: u32 = 64;
pub const MAX_ISSUE_ATTEMPTS_PER_OWNER_PER_MIN: u32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderDenial {
    AuthorizationDenied,
    ProviderNotConfigured,
    ProviderUnavailable,
    NotFound,
}

impl LoaderDenial {
    pub fn code(&self) -> &'static str {
        match self {
            LoaderDenial::AuthorizationDenied => "authorization_denied",
            LoaderDenial::ProviderNotConfigured => "provider_not_configured",
            LoaderDenial::ProviderUnavailable => "provider_unavailable",
            LoaderDenial::NotFound => "not_found",
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            LoaderDenial::AuthorizationDenied => 403,
            LoaderDenial::ProviderNotConfigured => 409,
            LoaderDenial::ProviderUnavailable => 503,
            LoaderDenial::NotFound => 404,
        }
    }
}

impl Display for LoaderDenial {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.code())
    }
}

const NNTP_PORTS: [u16; 2] = [119, 563];

pub struct VetDialPlanRequest<'a> {
    pub host: &'a str,
    pub port: u16,
    pub tls: bool,
    pub allow_insecure_plaintext: bool,
    pub candidates: &'a [&'a str],
}

pub struct DialPlan {
    peer: SocketAddr,
    server_name: String,
    tls: bool,
}

impl DialPlan {
    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    pub fn tls_server_name(&self) -> &str {
        &self.server_name
    }

    pub fn tls(&self) -> bool {
        self.tls
    }
}

fn host_shape_ok(host: &str) -> bool {
    let len = host.len();
    if len == 0 || len > 253 || !host.is_ascii() {
        return false;
    }
    if host
        .bytes()
        .any(|b| matches!(b, b':' | b'/' | b'?' | b'#' | b'@' | b' ') || b.is_ascii_control())
    {
        return false;
    }
    host.split('.').all(|label| !label.is_empty())
}

fn v4_forbidden(octets: &[u8; 4]) -> bool {
    let v4 = Ipv4Addr::from(*octets);
    v4.is_loopback()
        || v4.is_multicast()
        || v4.is_link_local()
        || v4.is_private()
        || v4.is_broadcast()
        || v4.is_documentation()
        || octets[0] == 0
        || (octets[0] == 100 && (octets[1] & 0xC0) == 64)
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        || octets[0] >= 240
}

fn ip_forbidden(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_forbidden(&v4.octets()),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xE000) != 0x2000
                || s[0] == 0x2002
                || (s[0] == 0x2001 && s[1] < 0x0200)
                || (s[0] == 0x2001 && s[1] == 0x0DB8)
                || (s[0] == 0x3FFF && (s[1] & 0xF000) == 0)
        }
    }
}

pub fn vet_dial_plan(req: &VetDialPlanRequest) -> Result<DialPlan, LoaderDenial> {
    if !NNTP_PORTS.contains(&req.port) {
        return Err(LoaderDenial::ProviderUnavailable);
    }
    if !host_shape_ok(req.host) {
        return Err(LoaderDenial::ProviderUnavailable);
    }
    if !req.tls && !req.allow_insecure_plaintext {
        return Err(LoaderDenial::ProviderUnavailable);
    }
    if req.candidates.is_empty() {
        return Err(LoaderDenial::ProviderUnavailable);
    }
    let literal = req.host.parse::<IpAddr>().ok();
    let mut vetted: Option<IpAddr> = None;
    for raw in req.candidates.iter() {
        let ip: IpAddr = match raw.parse() {
            Ok(ip) => ip,
            Err(_) => return Err(LoaderDenial::ProviderUnavailable),
        };
        if ip_forbidden(&ip) || literal.is_some_and(|host_ip| host_ip != ip) {
            return Err(LoaderDenial::ProviderUnavailable);
        }
        if vetted.is_none() {
            vetted = Some(ip);
        }
    }
    match vetted {
        Some(ip) => Ok(DialPlan {
            peer: SocketAddr::new(ip, req.port),
            server_name: req.host.to_owned(),
            tls: req.tls,
        }),
        None => Err(LoaderDenial::ProviderUnavailable),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DialStep {
    Connect,
    Checkout,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Unadmitted,
    Admitted,
    Completed,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DialWindow {
    pub connect: StepState,
    pub checkout: StepState,
}

pub fn admit_connection_step(
    window: &DialWindow,
    step: DialStep,
    warm: bool,
) -> Result<(), LoaderDenial> {
    use StepState::{Completed, Failed, Unadmitted};
    if window.connect == Failed || window.checkout == Failed {
        return Err(LoaderDenial::ProviderUnavailable);
    }
    let ok = match step {
        DialStep::Connect => window.connect == Unadmitted && window.checkout == Unadmitted,
        DialStep::Checkout => {
            (window.connect == Completed && window.checkout == Unadmitted)
                || (warm && window.connect == Unadmitted && window.checkout == Unadmitted)
        }
    };
    if ok {
        Ok(())
    } else {
        Err(LoaderDenial::ProviderUnavailable)
    }
}

pub struct CapacityRequest {
    pub object_bytes: u64,
    pub bound_bytes: u64,
    pub provider_cap: i64,
    pub plan_cap: i64,
    pub lane: Lane,
    pub in_flight: u32,
    pub quarantined: bool,
    pub global_used: u64,
    pub global_bound: u64,
    pub owner_used: u32,
    pub owner_bound: u32,
    pub resolve_used: u32,
}

pub struct CapacityGrant {
    effective_max_connections: i64,
    object_bytes: u64,
    admitted_slot: u32,
}

impl CapacityGrant {
    pub fn effective_max_connections(&self) -> i64 {
        self.effective_max_connections
    }

    pub fn object_bytes(&self) -> u64 {
        self.object_bytes
    }

    pub fn admitted_slot(&self) -> u32 {
        self.admitted_slot
    }
}

pub fn derive_capacity(req: &CapacityRequest) -> Result<CapacityGrant, LoaderDenial> {
    use LoaderDenial::{AuthorizationDenied, ProviderUnavailable};
    if req.plan_cap <= 0 {
        return Err(AuthorizationDenied);
    }
    if !(1..=MAX_EFFECTIVE_CONNECTIONS).contains(&req.provider_cap) {
        return Err(ProviderUnavailable);
    }
    if req.object_bytes > req.bound_bytes {
        return Err(ProviderUnavailable);
    }
    let over_refusal = u128::from(req.global_used) * 1000
        >= u128::from(req.global_bound) * u128::from(REFUSAL_USE_PERMILLE);
    if over_refusal {
        return Err(ProviderUnavailable);
    }
    if req.owner_used >= req.owner_bound {
        return Err(ProviderUnavailable);
    }
    if req.resolve_used != 0 {
        return Err(ProviderUnavailable);
    }
    if req.quarantined {
        return Err(ProviderUnavailable);
    }
    let effective = req
        .provider_cap
        .min(req.plan_cap)
        .min(MAX_EFFECTIVE_CONNECTIONS);
    let reserve = match req.lane {
        Lane::Playback => 0,
        Lane::Prefetch | Lane::Ingest => 1,
    };
    let headroom = (effective as u32).saturating_sub(reserve);
    if req.in_flight >= headroom {
        return Err(ProviderUnavailable);
    }
    Ok(CapacityGrant {
        effective_max_connections: effective,
        object_bytes: req.object_bytes,
        admitted_slot: req.in_flight.saturating_add(1),
    })
}

pub struct MappedLoaderError {
    status: u16,
    body: String,
}

impl MappedLoaderError {
    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn body(&self) -> &str {
        &self.body
    }
}

fn request_id_ok(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
        return false;
    }
    if bytes[14] != b'4' {
        return false;
    }
    if !matches!(bytes[19], b'8' | b'9' | b'a' | b'b') {
        return false;
    }
    bytes
        .iter()
        .enumerate()
        .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn map_loader_error(
    denial: LoaderDenial,
    request_id: &str,
    fresh_id: &str,
    authorized: bool,
) -> MappedLoaderError {
    let mapped = match (denial, authorized) {
        (LoaderDenial::NotFound, _) => LoaderDenial::NotFound,
        (LoaderDenial::AuthorizationDenied, _) => LoaderDenial::AuthorizationDenied,
        (LoaderDenial::ProviderNotConfigured, true) => LoaderDenial::ProviderNotConfigured,
        (LoaderDenial::ProviderUnavailable, true) => LoaderDenial::ProviderUnavailable,
        _ => LoaderDenial::AuthorizationDenied,
    };
    let id = if request_id_ok(request_id) {
        request_id
    } else {
        fresh_id
    };
    MappedLoaderError {
        status: mapped.status(),
        body: format!(
            "{{\"v\":3,\"request_id\":\"{id}\",\"error\":\"{}\"}}",
            mapped.code()
        ),
    }
}
