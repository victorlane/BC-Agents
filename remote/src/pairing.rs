use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn id(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}
/// Checks a relay address by its parsed parts: HTTPS, or plain HTTP to this machine only (127.0.0.1,
/// localhost, [::1]); nothing but scheme, host and port. A prefix check would let `http://localhost.example`
/// through as local.
pub fn relay_address(relay: &str) -> super::Result<()> {
    let invalid = || "Invalid relay address".to_string();
    if relay.contains(['@', '#', '?']) || relay.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return Err(invalid());
    }
    let uri: axum::http::Uri = relay.parse().map_err(|_| invalid())?;
    let local = matches!(uri.host(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if uri.scheme_str() != Some("https") && !(local && uri.scheme_str() == Some("http")) {
        return Err("A public relay must use HTTPS".into());
    }
    if uri.host().is_none_or(str::is_empty) || !matches!(uri.path(), "" | "/") {
        return Err(invalid());
    }
    Ok(())
}
pub fn key(value: &str) -> super::Result<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid device key".into());
    }
    let mut out = [0; 32];
    for (n, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&value[n * 2..n * 2 + 2], 16).map_err(|_| "Invalid device key")?;
    }
    Ok(out)
}
pub fn new_key() -> super::Result<String> {
    Ok(format!("{}{}", super::random_key()?, super::random_key()?))
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Network {
    pub relay: String,
    pub host: String,
    pub token: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Pair {
    pub id: String,
    pub key: String,
    pub expires: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub key: String,
    pub name: String,
    pub created: u64,
    pub revoked: bool,
    /// For a device that asked over the tailnet: where its own gateway answers, so this machine can pair back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Pending {
    pub id: String,
    /// The pairing code it came with, or [`TAILNET`] for a request made over the tailnet.
    pub pairing: String,
    pub device: Device,
    pub expires: u64,
    /// The Tailscale login that asked, for a tailnet request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
}

/// `Pending::pairing` of a request made over the tailnet (`server::fleet_join`).
pub const TAILNET: &str = "tailnet";
/// Tailnet requests waiting at once: more are refused until one is approved, denied or expires.
const TAILNET_PENDING: usize = 3;
/// How long a request waits for a person.
const REQUEST_LIFETIME: u64 = 600;

/// The code both screens show for a request: the asking device and the machine compute it from the machine's host
/// ID and the device's key, so a person can tell their own request from another one arriving at the same time.
pub fn request_code(host: &str, device_key: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("bca-join-v1/{host}/{device_key}").as_bytes());
    let n = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{:03}-{:03}", n / 1000, n % 1000)
}

/// Where a device's request to join stands, as the asking device polls it.
#[derive(Debug, PartialEq, Eq)]
pub enum JoinState {
    Pending,
    Approved,
    Denied,
    /// Expired, or never made.
    Unknown,
}

pub struct Store {
    pub path: PathBuf,
}
impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
    fn read<T: serde::de::DeserializeOwned>(&self, path: &str) -> super::Result<T> {
        serde_json::from_slice(&fs::read(self.path.join(path)).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    }
    fn write<T: Serialize>(&self, path: &str, value: &T) -> super::Result<()> {
        let dest = self.path.join(path);
        super::private_dir(dest.parent().unwrap())?;
        let tmp = dest.with_extension(format!("{}.tmp", super::random_key()?));
        super::private_write(&tmp, &serde_json::to_vec(value).map_err(|e| e.to_string())?)?;
        fs::rename(tmp, dest).map_err(|e| e.to_string())
    }
    pub fn network(&self) -> super::Result<Network> {
        self.read("network.json")
    }
    pub fn configure(&self, relay: &str, token: &str) -> super::Result<Network> {
        relay_address(relay)?;
        if token.len() < 32 || token.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err("Invalid relay address or access credential".into());
        }
        let cfg = Network {
            relay: relay.trim_end_matches('/').to_string(),
            host: self.host_id()?,
            token: token.to_string(),
        };
        self.write("network.json", &cfg)?;
        Ok(cfg)
    }
    /// This gateway's host ID, the same over the relay and the tailnet: the relay's when one was set up before
    /// the tailnet existed (so paired devices keep working), else one made once and kept in `host.json`.
    pub fn host_id(&self) -> super::Result<String> {
        if let Ok(id) = self.read::<String>("host.json") {
            return Ok(id);
        }
        let id = self.network().map(|n| n.host).or_else(|_| super::random_key())?;
        self.write("host.json", &id)?;
        Ok(id)
    }
    /// A one-time pairing address on the relay, or on the tailnet when no relay is set up.
    pub fn pair(&self) -> super::Result<(Pair, String)> {
        let base = match self.network() {
            Ok(cfg) => cfg.relay,
            Err(_) => super::tailnet::load(&self.path).url().ok_or("Set up a relay or turn on tailnet access before making a pairing code.")?,
        };
        let host = self.host_id()?;
        let pair = Pair {
            id: super::random_key()?,
            key: new_key()?,
            expires: now() + 600,
        };
        self.write("pairing.json", &pair)?;
        let fragment =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&pair).map_err(|e| e.to_string())?);
        Ok((
            pair,
            format!("{base}/h/{host}#pair={fragment}"),
        ))
    }
    pub fn credential(&self, credential: &str) -> super::Result<(String, bool)> {
        if !id(credential) {
            return Err("Invalid device ID".into());
        }
        if let Ok(device) = self.device(credential)
            && !device.revoked
        {
            return Ok((device.key, false));
        }
        let pair: Pair = self.read("pairing.json")?;
        if pair.id == credential
            && pair.expires > now()
            && !self.path.join(format!("used-{}", pair.id)).exists()
        {
            Ok((pair.key, true))
        } else {
            Err("The pairing code expired or was already used".into())
        }
    }
    pub fn device(&self, device: &str) -> super::Result<Device> {
        if !id(device) {
            return Err("Invalid device ID".into());
        }
        self.read(&format!("devices/{device}.json"))
    }
    pub fn request(&self, pairing: &str, device: Device) -> super::Result<Pending> {
        let (_, temporary) = self.credential(pairing)?;
        if !temporary
            || !id(&device.id)
            || device.name.is_empty()
            || device.name.chars().count() > 80
        {
            return Err("Invalid pairing request".into());
        }
        key(&device.key)?;
        if self.device(&device.id).is_ok() {
            return Err("This device ID already exists; make a new pairing request".into());
        }
        let pair: Pair = self.read("pairing.json")?;
        let request = Pending {
            id: super::random_key()?,
            pairing: pairing.into(),
            device: Device {
                created: now(),
                revoked: false,
                back: None,
                ..device
            },
            expires: pair.expires,
            login: None,
        };
        self.write(&format!("pending/{}.json", request.id), &request)?;
        Ok(request)
    }
    /// A device on the tailnet asks to control this machine. Nothing is granted: a person approves it on this machine
    /// or from a device already approved (`approve`), or it expires. `login` is the Tailscale login Serve vouched for.
    pub fn request_tailnet(&self, device: Device, login: &str) -> super::Result<Pending> {
        if !id(&device.id) || device.name.trim().is_empty() || device.name.chars().count() > 80 {
            return Err("Invalid pairing request".into());
        }
        key(&device.key)?;
        if device.back.as_deref().is_some_and(|b| relay_address(b).is_err()) {
            return Err("Invalid return address".into());
        }
        if self.device(&device.id).is_ok() {
            return Err("This device ID already exists; make a new pairing request".into());
        }
        let waiting = self.pending();
        if waiting.iter().any(|p| p.device.id == device.id) {
            return Err("This device already asked; approve or deny that request first".into());
        }
        if waiting.iter().filter(|p| p.pairing == TAILNET).count() >= TAILNET_PENDING {
            return Err("Too many requests are waiting; approve or deny them first".into());
        }
        let request = Pending {
            id: super::random_key()?,
            pairing: TAILNET.into(),
            device: Device { created: now(), revoked: false, ..device },
            expires: now() + REQUEST_LIFETIME,
            login: Some(login.to_string()),
        };
        self.write(&format!("pending/{}.json", request.id), &request)?;
        Ok(request)
    }
    /// Where the request of `device` stands.
    pub fn join_state(&self, device: &str) -> JoinState {
        if !id(device) {
            return JoinState::Unknown;
        }
        match self.device(device) {
            Ok(d) if !d.revoked => return JoinState::Approved,
            Ok(_) => return JoinState::Denied,
            Err(_) => {}
        }
        if self.path.join(format!("denied/{device}")).exists() {
            return JoinState::Denied;
        }
        if self.pending().iter().any(|p| p.device.id == device) { JoinState::Pending } else { JoinState::Unknown }
    }
    /// Turns a request down: it is gone, and the device that asked learns so.
    pub fn deny(&self, request: &str) -> super::Result<()> {
        if !id(request) {
            return Err("Invalid request ID".into());
        }
        let pending: Pending = self.read(&format!("pending/{request}.json"))?;
        super::private_dir(&self.path.join("denied"))?;
        super::private_write(&self.path.join(format!("denied/{}", pending.device.id)), b"")?;
        fs::remove_file(self.path.join(format!("pending/{request}.json"))).map_err(|e| e.to_string())
    }
    pub fn approve(&self, request: &str) -> super::Result<()> {
        if !id(request) {
            return Err("Invalid request ID".into());
        }
        let pending: Pending = self.read(&format!("pending/{request}.json"))?;
        if pending.pairing == TAILNET {
            if pending.expires <= now() {
                return Err("The request expired".into());
            }
            self.write(&format!("devices/{}.json", pending.device.id), &pending.device)?;
            return fs::remove_file(self.path.join(format!("pending/{request}.json"))).map_err(|e| e.to_string());
        }
        self.credential(&pending.pairing)?;
        if pending.expires <= now() {
            return Err("The request expired".into());
        }
        crate::private_options()
            .write(true)
            .create_new(true)
            .open(self.path.join(format!("used-{}", pending.pairing)))
            .map_err(|_| "The pairing code was already used")?;
        self.write(
            &format!("devices/{}.json", pending.device.id),
            &pending.device,
        )
    }
    pub fn revoke(&self, device: &str) -> super::Result<()> {
        let mut d = self.device(device)?;
        d.revoked = true;
        self.write(&format!("devices/{device}.json"), &d)
    }
    pub fn devices(&self) -> Vec<Device> {
        self.entries("devices")
    }
    pub fn pending(&self) -> Vec<Pending> {
        self.entries::<Pending>("pending")
            .into_iter()
            .filter(|p| p.expires > now() && (p.pairing == TAILNET || self.credential(&p.pairing).is_ok()))
            .collect()
    }
    fn entries<T: serde::de::DeserializeOwned>(&self, folder: &str) -> Vec<T> {
        fs::read_dir(self.path.join(folder))
            .into_iter()
            .flatten()
            .filter_map(|e| fs::read(e.ok()?.path()).ok())
            .filter_map(|b| serde_json::from_slice(&b).ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn relay_addresses_are_checked_by_host_not_by_prefix() {
        for good in ["https://relay.example", "https://relay.example/", "https://relay.example:8443", "http://127.0.0.1:3843", "http://localhost:3843", "http://[::1]:3843", "http://[::1]"] {
            assert_eq!(super::relay_address(good), Ok(()), "{good}");
        }
        for bad in ["http://localhost.attacker.example", "http://127.0.0.1.attacker.example", "http://localhost@attacker.example", "https://user:pw@relay.example",
            "https://relay.example/?x=1", "https://relay.example/#x", "https://relay.example/prefix", "http://relay.example", "ws://localhost", "https://", "relay.example", "https://relay.example /"] {
            assert!(super::relay_address(bad).is_err(), "{bad}");
        }
    }

    use super::*;
    #[test]
    fn device_is_inactive_until_approved_and_can_be_revoked() {
        let path = std::env::temp_dir().join(format!(
            "bca-pair-{}",
            super::super::random_key().unwrap()
        ));
        let store = Store::new(path.clone());
        store
            .configure("http://127.0.0.1:3843", &"a".repeat(64))
            .unwrap();
        let (pair, url) = store.pair().unwrap();
        assert!(url.contains("#pair="));
        assert!(!url.split('#').next().unwrap().contains(&pair.key));
        let d = Device {
            id: "b".repeat(32),
            key: "c".repeat(64),
            name: "test browser".into(),
            created: 0,
            revoked: false,
            back: None,
        };
        let pending = store.request(&pair.id, d.clone()).unwrap();
        assert!(store.device(&d.id).is_err());
        store.approve(&pending.id).unwrap();
        assert!(store.credential(&pair.id).is_err());
        assert!(store.credential(&d.id).is_ok());
        assert!(store.approve(&pending.id).is_err());
        store.revoke(&d.id).unwrap();
        assert!(store.credential(&d.id).is_err());
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn refuses_plaintext_public_relay() {
        let s = Store::new(std::path::Path::new("/unused").into());
        assert!(
            s.configure("http://public.example", &"x".repeat(64))
                .is_err()
        );
    }
    #[test]
    fn duplicate_device_id_does_not_replace_an_authorized_device() {
        let path = std::env::temp_dir().join(format!(
            "bca-pair-{}",
            super::super::random_key().unwrap()
        ));
        let s = Store::new(path.clone());
        s.configure("http://127.0.0.1:3843", &"a".repeat(64))
            .unwrap();
        let (p, _) = s.pair().unwrap();
        let d = Device {
            id: "b".repeat(32),
            key: "c".repeat(64),
            name: "original".into(),
            created: 0,
            revoked: false,
            back: None,
        };
        let r = s.request(&p.id, d.clone()).unwrap();
        s.approve(&r.id).unwrap();
        let (p, _) = s.pair().unwrap();
        let attempt = Device {
            key: "d".repeat(64),
            ..d.clone()
        };
        assert!(s.request(&p.id, attempt).is_err());
        assert_eq!(s.device(&d.id).unwrap().key, d.key);
        fs::remove_dir_all(path).unwrap();
    }
}

#[cfg(test)]
mod join_tests {
    use super::*;

    fn store(tag: &str) -> Store {
        let dir = std::env::temp_dir().join(format!("bca-join-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Store::new(dir)
    }

    fn device(id_char: char) -> Device {
        Device { id: id_char.to_string().repeat(32), key: "1".repeat(64), name: "Laptop".into(), created: 0, revoked: false, back: None }
    }

    #[test]
    fn the_code_is_the_same_on_both_sides_and_differs_per_device() {
        let code = request_code("h", "k1");
        assert_eq!(code, request_code("h", "k1"));
        assert_ne!(code, request_code("h", "k2"));
        assert!(code.len() == 7 && code.chars().filter(char::is_ascii_digit).count() == 6, "{code}");
    }

    #[test]
    fn a_request_grants_nothing_until_approved_and_at_most_three_wait() {
        let s = store("limits");
        let first = s.request_tailnet(device('a'), "me@example.com").unwrap();
        assert_eq!(s.join_state(&"a".repeat(32)), JoinState::Pending);
        assert!(s.credential(&"a".repeat(32)).is_err(), "no credential while it waits");
        s.request_tailnet(device('b'), "me@example.com").unwrap();
        s.request_tailnet(device('c'), "me@example.com").unwrap();
        assert!(s.request_tailnet(device('d'), "me@example.com").is_err(), "a fourth waits for the others");
        s.approve(&first.id).unwrap();
        assert_eq!(s.join_state(&"a".repeat(32)), JoinState::Approved);
        assert!(s.credential(&"a".repeat(32)).is_ok());
        s.request_tailnet(device('d'), "me@example.com").unwrap();
        assert_eq!(s.join_state(&"e".repeat(32)), JoinState::Unknown);
    }

    #[test]
    fn a_denied_or_expired_request_cannot_be_approved() {
        let s = store("deny");
        let asked = s.request_tailnet(device('a'), "me@example.com").unwrap();
        s.deny(&asked.id).unwrap();
        assert_eq!(s.join_state(&"a".repeat(32)), JoinState::Denied);
        assert!(s.approve(&asked.id).is_err());
        let late = s.request_tailnet(device('b'), "me@example.com").unwrap();
        let mut expired = late.clone();
        expired.expires = now() - 1;
        s.write(&format!("pending/{}.json", late.id), &expired).unwrap();
        assert!(s.approve(&late.id).is_err(), "an expired request stays out");
        assert_eq!(s.join_state(&"b".repeat(32)), JoinState::Unknown);
    }
}
