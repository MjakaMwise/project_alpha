// How often something may be tried within a quarter of an hour: signing in, looking up an order,
// opening accounts, placing orders. Counted in memory, so a restart begins at zero.
use crate::{ApiError, error};
use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{StatusCode, request::Parts},
};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(15 * 60);

/// What is counted, and how often it may happen.
pub type Rule = (String, u32);

#[derive(Default)]
pub struct Limits(Mutex<HashMap<String, (u32, Instant)>>);

impl Limits {
    fn counts(&self) -> MutexGuard<'_, HashMap<String, (u32, Instant)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts one try against every rule, or refuses it when one of them is used up. Counting comes
    /// before the check itself, so a hundred tries at the same moment do not all get through.
    pub fn attempt(&self, rules: &[Rule]) -> Result<(), ApiError> {
        let mut counts = self.counts();
        counts.retain(|_, (_, since)| since.elapsed() < WINDOW);
        if rules.iter().any(|(key, most)| counts.get(key).is_some_and(|(count, _)| count >= most)) {
            return Err(error(StatusCode::TOO_MANY_REQUESTS, "Too many attempts. Wait 15 minutes and try again."));
        }
        for (key, _) in rules {
            counts.entry(key.clone()).or_insert((0, Instant::now())).0 += 1;
        }
        Ok(())
    }

    /// Takes a try back that turned out to be right.
    pub fn give_back(&self, rules: &[Rule]) {
        let mut counts = self.counts();
        for (key, _) in rules {
            if let Some((count, _)) = counts.get_mut(key) {
                *count = count.saturating_sub(1);
            }
        }
    }

    /// Forgets the earlier tries under one key.
    pub fn forget(&self, key: &str) {
        self.counts().remove(key);
    }
}

/// The internet address a request comes from, when that can be told.
pub struct Origin(Option<String>);

impl Origin {
    /// A rule about this address, or none when the address is unknown.
    pub fn rule(&self, what: &str, most: u32) -> Option<Rule> {
        self.0.as_ref().map(|address| (format!("{what} from {address}"), most))
    }

    pub fn name(&self) -> &str {
        self.0.as_deref().unwrap_or("somewhere")
    }

    fn of(peer: Option<IpAddr>, forwarded: Option<&str>) -> Origin {
        let peer = peer.map(|ip| ip.to_canonical());
        let near = |ip: IpAddr| match ip {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        };
        let address = match peer {
            // Our own web server passes the request on and adds the visitor at the end of the list.
            // Anything before that was written by the visitor and proves nothing.
            // An address of the own network, like the one of a container, says nothing about them.
            Some(ip) if near(ip) => forwarded
                .and_then(|list| list.rsplit(',').next())
                .and_then(|last| last.trim().parse::<IpAddr>().ok())
                .map(|ip| ip.to_canonical())
                .filter(|ip| !near(*ip)),
            other => other,
        };
        Origin(address.map(|ip| match ip {
            IpAddr::V4(ip) => ip.to_string(),
            // One home or phone has a whole /64 of IPv6 addresses.
            IpAddr::V6(ip) => {
                let [a, b, c, d, ..] = ip.segments();
                format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
            }
        }))
    }
}

impl<S: Sync> FromRequestParts<S> for Origin {
    type Rejection = Infallible;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0.ip());
        let forwarded = parts.headers.get_all("x-forwarded-for").iter().next_back().and_then(|value| value.to_str().ok());
        Ok(Origin::of(peer, forwarded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_behind_a_web_server_is_the_last_one_in_the_list() {
        let origin = |peer: &str, forwarded: Option<&str>| Origin::of(peer.parse().ok(), forwarded).0;
        assert_eq!(origin("203.0.113.5", None).as_deref(), Some("203.0.113.5"));
        assert_eq!(origin("203.0.113.5", Some("198.51.100.1")).as_deref(), Some("203.0.113.5"), "a visitor cannot pick an address");
        assert_eq!(origin("127.0.0.1", Some("198.51.100.1, 203.0.113.9")).as_deref(), Some("203.0.113.9"));
        assert_eq!(origin("172.18.0.3", Some("203.0.113.9")).as_deref(), Some("203.0.113.9"));
        assert_eq!(origin("::ffff:172.18.0.3", Some("2001:db8:1:2:3:4:5:6")).as_deref(), Some("2001:db8:1:2::/64"));
        assert_eq!(origin("127.0.0.1", None), None);
        assert_eq!(origin("127.0.0.1", Some("not an address")), None);
        assert_eq!(origin("172.18.0.3", Some("172.18.0.1")), None, "the gateway in front of a container is not a visitor");
    }
}
