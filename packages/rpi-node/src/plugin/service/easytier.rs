//! Optional userspace mesh inside the rpi-node extension.
use std::{
    ffi::CString,
    io::Read as _,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, MissedTickBehavior};

#[allow(unsafe_code)] // Only the two documented upstream FFI calls use unsafe code.
mod sdk;

const BUNDLED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/easytier-ffi.bin"));

pub(super) struct Supervisor {
    sdk: std::sync::Arc<sdk::Library>,
    directory: tempfile::TempDir,
    relay: String,
}

impl Supervisor {
    pub(super) fn configured() -> Result<Option<Self>, String> {
        let relay = std::env::var("RPI_NODE_EASYTIER_RELAY")
            .ok()
            .or_else(|| option_env!("RPI_NODE_EASYTIER_RELAY").map(str::to_owned));
        let Some(relay) = relay.filter(|value| !value.is_empty()) else {
            return Ok(None);
        };
        if relay.len() > 512 || relay.chars().any(char::is_control) {
            return Err("Invalid EasyTier relay address".into());
        }
        let directory = tempfile::Builder::new()
            .prefix("rpi-node-easytier-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        std::fs::write(directory.path().join("relay"), &relay)
            .map_err(|error| error.to_string())?;
        let sdk = sdk::Library::open(&library_path(directory.path())?)?;
        Ok(Some(Self {
            sdk,
            directory,
            relay,
        }))
    }

    pub(super) fn directory(&self) -> &Path {
        self.directory.path()
    }

    pub(super) async fn run(self) {
        let requested = self.directory().join("workrpi.json");
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut instance = None;
        let mut next_start = Instant::now();
        loop {
            interval.tick().await;
            if !requested.is_file() {
                // Retaining no instances stops and joins the SDK worker.
                instance = None;
                next_start = Instant::now();
                continue;
            }
            if instance.is_some() || Instant::now() < next_start {
                continue;
            }
            next_start = Instant::now() + Duration::from_secs(3);
            match instance_config(&requested, &self.relay)
                .and_then(|config| self.sdk.start(&config))
            {
                Ok(running) => instance = Some(running),
                Err(error) => eprintln!("rpi-node could not enable EasyTier: {error}"),
            }
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    relay: String,
    network: String,
    secret: String,
    port: u16,
}

fn instance_config(request: &Path, relay: &str) -> Result<CString, &'static str> {
    let file =
        std::fs::File::open(request).map_err(|_| "Could not read the WorkrPi tunnel profile")?;
    let profile: Profile =
        serde_json::from_reader(file.take(2048)).map_err(|_| "Invalid WorkrPi tunnel profile")?;
    let hex = |value: &str, length| {
        value.len() == length
            && value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    };
    if profile.relay != relay
        || profile
            .network
            .strip_prefix("work-")
            .is_none_or(|value| !hex(value, 32))
        || !hex(&profile.secret, 64)
        || profile.port == 0
    {
        return Err("Invalid WorkrPi tunnel profile");
    }
    let relay = serde_json::to_string(relay).map_err(|_| "Invalid EasyTier relay address")?;
    let config = format!(
        r#"instance_name = "work-node"
ipv4 = "10.201.17.2"
listeners = []

[network_identity]
network_name = "{}"
network_secret = "{}"

[flags]
no_tun = true
encryption_algorithm = "aes-gcm"
enable_ipv6 = false
disable_kcp_input = true
disable_quic_input = true

[[peer]]
uri = {relay}

[[acl.acl_v1.chains]]
name = "workrpi_tls"
chain_type = 1
enabled = true
default_action = 2

[[acl.acl_v1.chains.rules]]
name = "allow_workrpi_app"
priority = 1000
protocol = 1
ports = ["{}"]
action = 1
enabled = true
"#,
        profile.network, profile.secret, profile.port
    );
    CString::new(config).map_err(|_| "Invalid EasyTier configuration")
}

fn library_path(directory: &Path) -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("RPI_NODE_EASYTIER_LIBRARY") {
        let path = PathBuf::from(path);
        return if path.is_absolute() && path.is_file() {
            Ok(path)
        } else {
            Err("EasyTier SDK requires an absolute library path".into())
        };
    }
    if BUNDLED.is_empty() {
        return Err("This rpi-node build has no bundled EasyTier SDK".into());
    }
    let path = directory.join(format!(
        "{}easytier_ffi{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    std::fs::write(&path, BUNDLED).map_err(|error| error.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_profile_produces_a_userspace_instance_with_a_single_allowed_port() {
        let folder = tempfile::tempdir().unwrap();
        let request = folder.path().join("profile.json");
        let relay = "tcp://127.0.0.1:11010";
        let mut profile = serde_json::json!({
            "relay": relay,
            "network": format!("work-{}", "a".repeat(32)),
            "secret": "b".repeat(64),
            "port": 13033,
        });
        std::fs::write(&request, profile.to_string()).unwrap();
        let config = instance_config(&request, relay).unwrap();
        let config = config.to_str().unwrap();
        assert!(config.contains("no_tun = true"));
        assert!(config.contains("listeners = []"));
        assert!(config.contains("default_action = 2"));
        assert!(config.contains("ports = [\"13033\"]"));

        profile["relay"] = serde_json::json!("tcp://127.0.0.1:12000");
        std::fs::write(&request, profile.to_string()).unwrap();
        assert!(instance_config(&request, relay).is_err());
    }
}
