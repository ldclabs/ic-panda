//! Group the routes returned by DNS-SD into ephemeral receiver sessions.

use super::hosted::DiscoveredPeer;
use std::collections::BTreeMap;

/// One receiver row. Each route retains its original DNS-SD name and dial address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredReceiver {
    /// Session instance name, without a legacy Bonjour conflict suffix.
    pub advert: String,
    /// Advertised ephemeral key hint shared by these routes.
    pub pk_hint: String,
    /// Display alias for the preferred route.
    pub alias: String,
    /// Dialable routes in preference order, with their actual service names.
    pub routes: Vec<DiscoveredPeer>,
}

// Older macOS receivers registered both a LAN and a peer-to-peer listener.
// Bonjour suffixes the second name, but both advertise the same key hint.
fn session_advert(advert: &str, hint: &str) -> String {
    let name = advert
        .strip_suffix(')')
        .and_then(|name| name.rsplit_once(" ("))
        .filter(|(_, suffix)| suffix.parse::<u32>().is_ok_and(|n| n >= 2))
        .map_or(advert, |(name, _)| name);
    if name.len() == 16
        && name.bytes().all(|b| b.is_ascii_hexdigit())
        && hint.len() == 6
        && crate::codec::unb64(hint).is_ok_and(|bytes| bytes.len() == 4)
    {
        name.to_ascii_lowercase()
    } else {
        advert.to_owned()
    }
}

/// Group only matching session names and key hints. The handshake authenticates the connection.
pub fn group_discovered_peers(peers: Vec<DiscoveredPeer>) -> Vec<DiscoveredReceiver> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for peer in peers {
        let key = (
            session_advert(&peer.advert, &peer.pk_hint),
            peer.pk_hint.clone(),
        );
        groups.entry(key).or_default().push(peer);
    }
    let mut receivers = Vec::with_capacity(groups.len());
    for ((advert, pk_hint), mut routes) in groups {
        // Prefer a direct LAN address, then the original service name if still present.
        routes.sort_by_cached_key(|p| {
            (
                p.transport != "lan",
                !p.advert.eq_ignore_ascii_case(&advert),
                p.advert.clone(),
                p.host.clone(),
                p.port,
                p.transport.clone(),
                p.alias.clone(),
            )
        });
        routes.dedup_by(|a, b| {
            a.advert == b.advert
                && a.host == b.host
                && a.port == b.port
                && a.transport == b.transport
        });
        receivers.push(DiscoveredReceiver {
            alias: routes[0].alias.clone(),
            advert,
            pk_hint,
            routes,
        });
    }
    receivers.sort_by_cached_key(|r| r.alias.to_lowercase());
    receivers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_legacy_names_and_interfaces_without_merging_distinct_receivers() {
        let route = |name: &str, hint: &str, host: &str, port| DiscoveredPeer {
            advert: name.into(),
            alias: "dMsg Desktop".into(),
            pk_hint: hint.into(),
            host: host.into(),
            port,
            transport: if host.is_empty() { "awdl" } else { "lan" }.into(),
            supports_pq: false,
        };
        let name = "0123456789abcdef";
        let hint = "cfZ4aw";
        let renamed = "0123456789abcdef (2)";
        let lan = route(name, hint, "192.168.1.2", 43101);
        let old = route(renamed, hint, "192.168.1.2", 43102);
        let awdl = route(renamed, hint, "", 0);
        let second_interface = route(name, hint, "fd00::1", 43101);
        let input = vec![
            old.clone(),
            lan.clone(),
            awdl.clone(),
            second_interface.clone(),
            lan.clone(),
            route("1123456789abcdef", hint, "", 0),
            route(renamed, "AAAAAA", "", 0),
            route(name, "", "", 0),
            route(renamed, "", "", 0),
            route("printer (2)", hint, "", 0),
        ];
        let receivers = group_discovered_peers(input.clone());
        assert_eq!(receivers.len(), 6);
        assert_eq!(
            group_discovered_peers(input.into_iter().rev().collect()),
            receivers
        );
        let receiver = receivers
            .iter()
            .find(|r| r.advert == name && r.pk_hint == hint)
            .unwrap();
        assert_eq!(receiver.routes, [lan, second_interface, old, awdl.clone()]);
        let remaining = group_discovered_peers(vec![awdl.clone()]);
        assert_eq!(remaining[0].advert, name);
        assert_eq!(remaining[0].routes, [awdl]);
    }
}
