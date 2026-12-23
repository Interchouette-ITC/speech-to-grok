//! mDNS browse for native API devices.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::error::Error;

const SERVICE: &str = "_esphomelib._tcp.local.";

/// One resolved native API service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Full service instance name.
    pub fullname: String,
    /// Host name from the service record.
    pub hostname: String,
    /// Native API port.
    pub port: u16,
    /// Sorted numeric addresses.
    pub addresses: Vec<String>,
}

impl Found {
    fn from_info(info: &ServiceInfo) -> Self {
        let mut addresses: Vec<String> =
            info.get_addresses().iter().map(IpAddr::to_string).collect();
        addresses.sort();
        Self {
            fullname: info.get_fullname().to_owned(),
            hostname: info.get_hostname().to_owned(),
            port: info.get_port(),
            addresses,
        }
    }

    /// One tab-separated line.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}",
            self.fullname,
            self.hostname,
            self.port,
            self.addresses.join(",")
        )
    }
}

/// Browse `timeout` for `_esphomelib._tcp.local.` services.
///
/// # Errors
///
/// Returns [`Error::Discovery`] when the mDNS daemon cannot start or browse.
pub async fn browse(timeout: Duration) -> Result<Vec<Found>, Error> {
    tokio::task::spawn_blocking(move || collect(timeout))
        .await
        .map_err(|err| Error::Discovery(err.to_string()))?
}

fn collect(timeout: Duration) -> Result<Vec<Found>, Error> {
    let daemon = ServiceDaemon::new().map_err(|err| Error::Discovery(err.to_string()))?;
    let receiver = daemon
        .browse(SERVICE)
        .map_err(|err| Error::Discovery(err.to_string()))?;
    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match receiver.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => upsert(&mut found, &info),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    if let Ok(status) = daemon.shutdown() {
        let _ = status.recv_timeout(Duration::from_secs(1));
    }
    Ok(found)
}

fn upsert(found: &mut Vec<Found>, info: &ServiceInfo) {
    let item = Found::from_info(info);
    if let Some(slot) = found
        .iter_mut()
        .find(|existing| existing.fullname == item.fullname)
    {
        *slot = item;
    } else {
        found.push(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_a_resolved_service() {
        let found = Found {
            fullname: "voice._esphomelib._tcp.local.".to_owned(),
            hostname: "voice.local.".to_owned(),
            port: 6053,
            addresses: vec!["192.168.0.20".to_owned()],
        };
        assert_eq!(
            found.line(),
            "voice._esphomelib._tcp.local.\tvoice.local.\t6053\t192.168.0.20"
        );
    }
}
