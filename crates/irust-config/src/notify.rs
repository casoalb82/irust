use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
struct NotifyFile {
    #[serde(default)]
    networks: BTreeMap<String, Vec<String>>,
}

const NOTIFY_FILE: &str = "notify.toml";

/// Loads the persisted `/notify` watch list for one network (lowercased
/// nicks). A missing file or network just means nothing is watched yet.
pub fn load_notify(network: &str) -> Vec<String> {
    crate::storage::load_toml::<NotifyFile>(NOTIFY_FILE)
        .networks
        .get(&network.to_lowercase())
        .cloned()
        .unwrap_or_default()
}

/// Saves one network's watch list, leaving every other network's list
/// untouched. Best-effort: a save failure shouldn't crash the client.
pub fn save_notify(network: &str, nicks: &[String]) -> std::io::Result<()> {
    let mut file = crate::storage::load_toml::<NotifyFile>(NOTIFY_FILE);
    let key = network.to_lowercase();
    if nicks.is_empty() {
        file.networks.remove(&key);
    } else {
        file.networks.insert(key, nicks.to_vec());
    }
    crate::storage::save_toml(NOTIFY_FILE, &file, false)
}
