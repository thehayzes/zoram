use std::{collections::BTreeMap, net::IpAddr, time::Duration};

use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryKind {
    HomeAssistant,
    EspHome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalService {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub url: Option<String>,
}

struct Daemon(ServiceDaemon);

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Err(error) = self.0.shutdown() {
            tracing::warn!(%error, "could not stop local discovery");
        }
    }
}

fn usable_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => !ip.is_unspecified() && !ip.is_multicast() && !ip.is_loopback(),
        IpAddr::V6(ip) => !ip.is_unspecified() && !ip.is_multicast()
            && !ip.is_loopback() && !ip.is_unicast_link_local(),
    }
}

fn home_assistant_url(value: Option<&str>, host: IpAddr, port: u16) -> String {
    if let Some(url) = value.and_then(|value| reqwest::Url::parse(value).ok()) {
        if matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
            && url.username().is_empty() && url.password().is_none()
            && url.query().is_none() && url.fragment().is_none()
        {
            return url.to_string();
        }
    }
    match host {
        IpAddr::V4(ip) => format!("http://{ip}:{port}"),
        IpAddr::V6(ip) => format!("http://[{ip}]:{port}"),
    }
}

fn record(kind: DiscoveryKind, found: &mut BTreeMap<String, LocalService>, event: ServiceEvent) {
    match event {
        ServiceEvent::ServiceResolved(info) => {
            let name = mdns_sd::instance_name_unescaped(info.get_fullname());
            let mut addresses: Vec<_> = info.get_addresses().iter()
                .map(|address| address.to_ip_addr()).filter(|ip| usable_address(*ip)).collect();
            addresses.sort_by_key(|address| (address.is_ipv6(), *address));
            if let Some(host) = addresses.first().copied().filter(|_| info.port != 0 && !name.trim().is_empty()) {
                let service = LocalService {
                    name, host: host.to_string(), port: info.port,
                    url: (kind == DiscoveryKind::HomeAssistant)
                        .then(|| home_assistant_url(info.get_property_val_str("internal_url"), host, info.port)),
                };
                if found.len() < 64 || found.contains_key(info.get_fullname()) {
                    found.insert(info.get_fullname().to_owned(), service);
                }
            }
        }
        ServiceEvent::ServiceRemoved(_, fullname) => { found.remove(&fullname); }
        _ => {}
    }
}

/// Browse only when requested. Results are untrusted announcements and require
/// explicit user selection before they are used.
pub async fn discover(kind: DiscoveryKind) -> Result<Vec<LocalService>> {
    let daemon = Daemon(ServiceDaemon::new().context("start local discovery")?);
    let service_type = match kind {
        DiscoveryKind::HomeAssistant => "_home-assistant._tcp.local.",
        DiscoveryKind::EspHome => "_esphomelib._tcp.local.",
    };
    let receiver = daemon.0.browse(service_type).context("browse local services")?;
    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    let mut found = BTreeMap::new();
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            event = receiver.recv_async() => {
                record(kind, &mut found, event.context("local discovery stopped unexpectedly")?);
            }
        }
    }
    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_assistant_address_uses_only_safe_advertised_urls() {
        let host = "192.168.1.10".parse().unwrap();
        assert_eq!(home_assistant_url(Some("https://home.example/"), host, 8123), "https://home.example/");
        assert_eq!(home_assistant_url(Some("https://user:pass@example.com/"), host, 8123), "http://192.168.1.10:8123");
        assert_eq!(home_assistant_url(Some("javascript:alert(1)"), host, 8123), "http://192.168.1.10:8123");
        assert_eq!(home_assistant_url(None, "::1".parse().unwrap(), 8123), "http://[::1]:8123");
        assert!(!usable_address("fe80::1".parse().unwrap()));
    }

    #[test]
    fn resolves_and_removes_announced_services() {
        let service_type = "_zoram-test._tcp.local.";
        let info = mdns_sd::ServiceInfo::new(
            service_type, "Kitchen", "zoram-test.local.", "192.0.2.12", 6053, None,
        ).unwrap().as_resolved_service();
        let fullname = info.get_fullname().to_owned();
        let mut found = BTreeMap::new();
        record(DiscoveryKind::EspHome, &mut found, ServiceEvent::ServiceResolved(Box::new(info)));
        assert_eq!(found.len(), 1);
        assert_eq!(found[&fullname], LocalService {
            name: "Kitchen".into(), host: "192.0.2.12".into(), port: 6053, url: None,
        });
        record(DiscoveryKind::EspHome, &mut found, ServiceEvent::ServiceRemoved(service_type.into(), fullname));
        assert!(found.is_empty());
    }

    #[tokio::test]
    #[ignore = "requires multicast support on the loopback interface"]
    async fn receives_loopback_mdns_without_exposing_a_service_on_the_lan() {
        let service_type = "_zoram-test._tcp.local.";
        let responder = Daemon(ServiceDaemon::new().unwrap());
        responder.0.disable_interface(mdns_sd::IfKind::All).unwrap();
        responder.0.enable_interface(mdns_sd::IfKind::LoopbackV4).unwrap();
        let name = format!("Zoram-{}", uuid::Uuid::new_v4().simple());
        let info = mdns_sd::ServiceInfo::new(
            service_type, &name, "zoram-test.local.", "127.0.0.1", 6053, None,
        ).unwrap();
        responder.0.register(info).unwrap();
        let browser = Daemon(ServiceDaemon::new().unwrap());
        browser.0.disable_interface(mdns_sd::IfKind::All).unwrap();
        browser.0.enable_interface(mdns_sd::IfKind::LoopbackV4).unwrap();
        let receiver = browser.0.browse(service_type).unwrap();
        let resolved = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if let ServiceEvent::ServiceResolved(info) = receiver.recv_async().await.unwrap() {
                    if mdns_sd::instance_name_unescaped(info.get_fullname()) == name { break info; }
                }
            }
        }).await.expect("loopback mDNS service was not resolved");
        let mut found = BTreeMap::new();
        record(DiscoveryKind::EspHome, &mut found, ServiceEvent::ServiceResolved(resolved));
        assert!(found.is_empty(), "loopback services must not be presented as devices");
    }
}
