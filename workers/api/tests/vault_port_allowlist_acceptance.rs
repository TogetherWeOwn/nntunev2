//! Vault NNTP port-allowlist pins (`workers/api/src/vault.rs:55,59`).
//!
//! Contract under test:
//!
//! - [`ALLOWED_NNTP_PORTS`] is exactly `[119, 563]` (threat-model §3:
//!   "119/563 plus documented alternates only").
//! - [`nntp_port_allowed`] accepts 119/563 and rejects 80, 8080, 0 and
//!   65535.
//! - Off-list rejection is enforced where it matters: [`ProviderConfig`]
//!   save-time validation and [`authorize_pool_dial`] both map an off-list
//!   port to [`VaultError::Invalid`] without touching the network.
//!
//! Boundary vs siblings: dial-time SSRF guard behavior (host shape,
//! resolve-ALL, non-public rejection) is covered by the sibling dial-guard
//! suite; dial ceilings
//! (`MAX_DIAL_ADDRESSES`, `MAX_CONNECTIONS_CEILING`) are pinned in
//! `vault_dial_ceiling.rs`. This file pins only the allowlist literal, the
//! predicate, and the off-list rejection wiring. Tests only; no production
//! code is touched; in-test fake [`DnsResolver`], no network.
//!
//! Sensitivity (mutants this file catches): appending an alternate (e.g.
//! 443) breaks the literal pin; widening the predicate to accept 80/8080
//! breaks the rejection pins; dropping the `validate` / `authorize_pool_dial`
//! allowlist gate lets port 80 validate/dial and breaks the wiring pins.
//!
//! Run only this file:
//!
//! ```sh
//! cargo test -p nntune-api --test vault_port_allowlist_acceptance
//! ```

use nntune_api::vault::{
    authorize_pool_dial, nntp_port_allowed, DnsResolver, ProviderConfig, VaultError,
    ALLOWED_NNTP_PORTS,
};
use std::net::IpAddr;

struct PublicDns;

impl DnsResolver for PublicDns {
    fn resolve(&self, _host: &str) -> Vec<IpAddr> {
        vec!["93.184.216.34".parse().unwrap()]
    }
}

#[test]
fn allowlist_is_exactly_119_and_563() {
    assert_eq!(
        ALLOWED_NNTP_PORTS,
        &[119, 563],
        "NNTP allowlist must stay exactly [119, 563]; \
         a documented alternate needs a threat-model update plus this pin"
    );
}
