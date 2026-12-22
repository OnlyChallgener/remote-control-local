//! Persistent device key, saved computers, and claimed self-hosted relays on Android.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{ErrorKind, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}},
};

use anyhow::{Context, Result};
use iroh::{EndpointId, RelayUrl, SecretKey};
use serde::{Deserialize, Serialize};

pub use rc_viewer::audio::AudioPref;

fn default_true() -> bool {
    true
}
fn default_vdisp_w() -> u16 {
    1920
}
fn default_vdisp_h() -> u16 {
    1080
}
fn default_vdisp_hz() -> u16 {
    60
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VdisplayPref {
    #[serde(default)]
    pub last_display_id: String,
    #[serde(default)]
    pub has_auto: bool,
    #[serde(default = "default_true")]
    pub auto_mode: bool,
    #[serde(default = "default_vdisp_w")]
    pub custom_w: u16,
    #[serde(default = "default_vdisp_h")]
    pub custom_h: u16,
    #[serde(default = "default_vdisp_hz")]
    pub custom_hz: u16,
    #[serde(default)]
    pub auto_privacy: bool,
    #[serde(default = "default_true")]
    pub privacy_overlay: bool,
    #[serde(default)]
    pub lock_on_disconnect: bool,
    #[serde(default)]
    pub remember_monitor_dpi: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub monitor_dpi: BTreeMap<String, u16>,
}

impl Default for VdisplayPref {
    fn default() -> Self {
        Self {
            last_display_id: String::new(),
            has_auto: false,
            auto_mode: true,
            custom_w: 1920,
            custom_h: 1080,
            custom_hz: 60,
            auto_privacy: false,
            privacy_overlay: true,
            lock_on_disconnect: false,
            remember_monitor_dpi: false,
            monitor_dpi: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub addrs: Vec<String>,
    #[serde(default)]
    pub home_relays: Vec<String>,
    #[serde(default)]
    pub remembered: bool,
    #[serde(default)]
    pub tell_remember: bool,
    /// `rc_proto::proto::FORM_*` (0 = unknown, 1 = desktop, 2 = laptop, 3 = phone, 4 = tablet).
    #[serde(default)]
    pub form: u8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StoreData {
    #[serde(default)]
    pub devices: Vec<SavedDevice>,
    /// Each entry is one self-hosted relay (1..=4 URLs: IPv4 / IPv6 / domain).
    #[serde(default)]
    pub own_relays: Vec<Vec<String>>,
    /// The primary relay (its first URL, one of `own_relays`), or none: then
    /// every connection takes the best relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_relay: Option<String>,
    #[serde(default)]
    pub forgotten: Vec<String>,
    /// Local user-chosen display aliases keyed by peer `EndpointId` string.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aliases: BTreeMap<String, String>,
    #[serde(default)]
    pub vdisplay_prefs: BTreeMap<String, VdisplayPref>,
    #[serde(default)]
    pub audio_prefs: BTreeMap<String, AudioPref>,
}

pub struct Store {
    dir: PathBuf,
    pub data: StoreData,
    // Revisions are assigned under the engine's store lock. The disk lock also
    // fences synchronous trust changes against already dispatched snapshots.
    disk: Arc<StoreDisk>,
}

#[derive(Default)]
struct StoreDisk {
    latest: AtomicU64,
    writing: Mutex<()>,
}

// Callers serialize writes to a given name, including recovery of a stale temporary file.
fn write_file_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    let mut file = match File::create_new(&tmp) {
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            fs::remove_file(&tmp)?;
            File::create_new(&tmp)?
        }
        result => result?,
    };
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(err) = written.and_then(|_| fs::rename(&tmp, dir.join(name))) {
        fs::remove_file(&tmp)
            .with_context(|| format!("remove {} after write failure: {err}", tmp.display()))?;
        return Err(err.into());
    }
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

impl Store {
    #[cfg(test)]
    pub fn load(dir: &Path) -> Result<(SecretKey, Self)> {
        Self::load_with_notice(dir, |message| panic!("{message}"))
    }

    pub fn load_with_notice(dir: &Path, notice: impl FnOnce(&str)) -> Result<(SecretKey, Self)> {
        fs::create_dir_all(dir)
            .with_context(|| format!("create files dir {}", dir.display()))?;
        // Engine startup runs before the store mutex exists.
        static KEY_INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = KEY_INIT.lock().unwrap();
        let key_path = dir.join("device.key");
        let key = match std::fs::read(&key_path) {
            Ok(bytes) => {
                let arr: [u8; 32] = bytes
                    .as_slice()
                    .try_into()
                    .context("device.key must be 32 bytes")?;
                SecretKey::from_bytes(&arr)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let k = SecretKey::generate();
                write_file_atomic(dir, "device.key", &k.to_bytes())
                    .with_context(|| format!("write {}", key_path.display()))?;
                k
            }
            Err(err) => {
                return Err(err).with_context(|| format!("read {}", key_path.display()));
            }
        };
        drop(guard);

        let store_path = dir.join("store.json");
        let data = match fs::read(&store_path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(data) => data,
                Err(err) => {
                    let mut backup = dir.join("store.json.bad");
                    let mut suffix = 1;
                    while backup.try_exists()? {
                        backup = dir.join(format!("store.json.bad.{suffix}"));
                        suffix += 1;
                    }
                    fs::rename(&store_path, &backup)
                        .with_context(|| format!("preserve unreadable store as {}", backup.display()))?;
                    notice(&format!("Could not read saved devices and relays ({err}). The original file is at {}.", backup.display()));
                    StoreData::default()
                }
            },
            Err(err) if err.kind() == ErrorKind::NotFound => StoreData::default(),
            Err(err) => return Err(err).with_context(|| format!("read {}", store_path.display())),
        };

        Ok((
            key,
            Self {
                dir: dir.to_path_buf(),
                disk: Arc::default(),
                data,
            },
        ))
    }

    /// Written to a temporary file and renamed over `store.json`, so the app
    /// being killed mid-write never leaves an empty or cut-off store behind.
    pub fn save(&self) {
        if let Err(err) = self.write_atomic() {
            tracing::error!("Could not save {}: {err:#}", self.dir.join("store.json").display());
        }
    }

    fn write_atomic(&self) -> Result<()> {
        self.disk.latest.fetch_add(1, Ordering::Relaxed);
        let _guard = self.disk.writing.lock().unwrap();
        write_file_atomic(&self.dir, "store.json", &serde_json::to_vec_pretty(&self.data)?)
    }

    fn metadata_snapshot(&self) -> impl FnOnce() + Send + 'static {
        let revision = self.disk.latest.fetch_add(1, Ordering::Relaxed) + 1;
        let (data, dir, disk) = (self.data.clone(), self.dir.clone(), self.disk.clone());
        move || {
            let _guard = disk.writing.lock().unwrap();
            if disk.latest.load(Ordering::Relaxed) == revision {
                let result = serde_json::to_vec_pretty(&data).map_err(anyhow::Error::from)
                    .and_then(|bytes| write_file_atomic(&dir, "store.json", &bytes));
                if let Err(err) = result {
                    tracing::error!("Could not save {}: {err:#}", dir.join("store.json").display());
                }
            }
        }
    }

    pub fn own_relay_urls(&self) -> Vec<RelayUrl> {
        self.data
            .own_relays
            .iter()
            .flat_map(|g| g.iter())
            .filter_map(|s| s.parse::<RelayUrl>().ok())
            .collect()
    }

    /// One URL per self-hosted relay group, matching Windows `own_map`, so
    /// iroh never opens duplicate connections with the same device key to a
    /// multi-URL relay: the address `active` holds for it (see
    /// [`rc_node::peer_book::active_url`]), else its first URL.
    pub fn own_relay_map_urls(&self, active: &BTreeMap<String, RelayUrl>) -> Vec<RelayUrl> {
        self.own_relay_groups()
            .iter()
            .filter_map(|g| rc_node::peer_book::active_url(g, active))
            .collect()
    }

    pub fn own_relay_groups(&self) -> Vec<Vec<RelayUrl>> {
        self.data
            .own_relays
            .iter()
            .map(|g| {
                g.iter()
                    .filter_map(|s| s.parse::<RelayUrl>().ok())
                    .collect::<Vec<_>>()
            })
            .filter(|g| !g.is_empty())
            .collect()
    }

    fn group_matches(group: &[String], target: &str) -> bool {
        if group.iter().any(|s| s == target) {
            return true;
        }
        let Ok(t) = target.parse::<RelayUrl>() else {
            return false;
        };
        group.iter().any(|s| {
            s.parse::<RelayUrl>()
                .is_ok_and(|u| crate::net_util::same_relay(&u, &t))
        })
    }

    /// The primary relay's addresses, if one is set and still listed.
    pub fn primary_group(&self) -> Option<Vec<RelayUrl>> {
        let p = self.data.primary_relay.as_ref()?;
        let g = self
            .data
            .own_relays
            .iter()
            .find(|g| Self::group_matches(g, p))?;
        Some(g.iter().filter_map(|s| s.parse::<RelayUrl>().ok()).collect())
    }

    /// Whether `group` is the current primary relay.
    pub fn is_primary_group(&self, group: &[String]) -> bool {
        self.data
            .primary_relay
            .as_deref()
            .is_some_and(|p| Self::group_matches(group, p))
    }

    /// Sets the primary relay to the own relay `url` belongs to, or clears it.
    /// Returns whether the setting changed.
    pub fn set_primary(&mut self, url: Option<&str>) -> bool {
        let next = url.and_then(|u| {
            self.data
                .own_relays
                .iter()
                .find(|g| Self::group_matches(g, u))
                .and_then(|g| g.first().cloned())
        });
        if next == self.data.primary_relay {
            return false;
        }
        self.data.primary_relay = next;
        self.save();
        true
    }

    pub fn add_own_relay(&mut self, urls: &[RelayUrl]) {
        if urls.is_empty() {
            return;
        }
        let strings: Vec<String> = urls.iter().map(ToString::to_string).collect();
        let was_primary = self
            .data
            .own_relays
            .iter()
            .any(|g| self.is_primary_group(g) && strings.iter().any(|s| Self::group_matches(g, s)));
        self.data
            .own_relays
            .retain(|g| !strings.iter().any(|s| Self::group_matches(g, s)));
        if was_primary {
            self.data.primary_relay = strings.first().cloned();
        }
        self.data.own_relays.insert(0, strings);
        self.save();
    }

    /// Removes a self-hosted relay group by any of its URLs and clears its primary designation.
    pub fn remove_own_relay(&mut self, url: &str) -> bool {
        let before = self.data.own_relays.len();
        let removed_primary = self
            .data
            .own_relays
            .iter()
            .any(|g| Self::group_matches(g, url) && self.is_primary_group(g));
        self.data.own_relays.retain(|g| !Self::group_matches(g, url));
        if self.data.own_relays.len() == before {
            return false;
        }
        if removed_primary {
            self.data.primary_relay = None;
        }
        self.save();
        true
    }

    pub fn upsert_device(
        &mut self,
        id: &EndpointId,
        name: Option<&str>,
        direct: Option<SocketAddr>,
        home: &[RelayUrl],
        remembered: Option<bool>,
        form: u8,
    ) {
        self.update_device(id, name, direct, home, remembered, form, false);
    }

    pub(crate) fn refresh_metadata(&mut self, id: &EndpointId, name: Option<&str>, direct: Option<SocketAddr>, home: &[RelayUrl], form: u8) {
        self.update_device(id, name, direct, home, None, form, true);
    }

    fn update_device(&mut self, id: &EndpointId, name: Option<&str>, direct: Option<SocketAddr>, home: &[RelayUrl], remembered: Option<bool>, form: u8, metadata: bool) {
        let id_str = id.to_string();
        // A new entry counts as changed.
        let (entry, before) = match self.data.devices.iter_mut().find(|d| d.id == id_str) {
            Some(d) => {
                let before = Some(d.clone());
                (d, before)
            }
            None => {
                self.data.devices.push(SavedDevice {
                    id: id_str,
                    name: String::new(),
                    addrs: Vec::new(),
                    home_relays: Vec::new(),
                    remembered: false,
                    tell_remember: false,
                    form: 0,
                });
                (self.data.devices.last_mut().unwrap(), None)
            }
        };
        if let Some(n) = name
            && !n.is_empty()
        {
            entry.name = n.to_string();
        }
        if let Some(a) = direct.filter(|a| !a.ip().to_canonical().is_loopback()) {
            let mut parsed: Vec<SocketAddr> = entry.addrs.iter().filter_map(|s| s.parse().ok()).collect();
            if rc_net::net::remember_direct_addr(&mut parsed, a) {
                entry.addrs = parsed.into_iter().map(|x| x.to_string()).collect();
            }
        }
        if !home.is_empty() {
            entry.home_relays = home.iter().map(ToString::to_string).collect();
        }
        if let Some(r) = remembered {
            entry.remembered = r;
            if !r {
                entry.tell_remember = false;
            }
        }
        if form != 0 {
            entry.form = form;
        }
        let changed = before.as_ref() != Some(&*entry);
        let id_check = id.to_string();
        let forgotten_before = self.data.forgotten.len();
        self.data.forgotten.retain(|x| x != &id_check);
        // An online computer reports the same details again and again: only a real
        // change rewrites (and syncs) the file.
        let cleared_tombstone = self.data.forgotten.len() != forgotten_before;
        if changed && metadata && before.is_some() && !cleared_tombstone {
            tokio::task::spawn_blocking(self.metadata_snapshot());
        } else if changed || cleared_tombstone {
            self.save();
        }
    }

    /// Drops persisted direct addresses for `id` (e.g. after an active QUIC
    /// handshake abort from a stale IP hitting an unrelated QUIC service).
    pub fn clear_addrs(&mut self, id: &EndpointId) -> bool {
        let id_str = id.to_string();
        let Some(entry) = self.data.devices.iter_mut().find(|d| d.id == id_str) else {
            return false;
        };
        if entry.addrs.is_empty() {
            return false;
        }
        entry.addrs.clear();
        self.save();
        true
    }

    pub fn alias_for(&self, id: &str) -> Option<&str> {
        self.data
            .aliases
            .get(id)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Sets or clears a local display alias for peer `id`. Blank clears the alias
    /// so the peer's own reported hostname shows again. Returns whether anything changed.
    pub fn set_alias(&mut self, id: &str, alias: &str) -> bool {
        let cleaned: String = alias
            .chars()
            .map(|ch| if matches!(ch, '\t' | '\r' | '\n') { ' ' } else { ch })
            .collect();
        let trimmed: String = cleaned.trim().chars().take(64).collect();
        let changed = if trimmed.is_empty() {
            self.data.aliases.remove(id).is_some()
        } else if self.data.aliases.get(id).map(String::as_str) == Some(trimmed.as_str()) {
            false
        } else {
            self.data.aliases.insert(id.to_string(), trimmed);
            true
        };
        if changed {
            self.save();
        }
        changed
    }

    pub fn is_remembered(&self, id: &EndpointId) -> bool {
        let id_str = id.to_string();
        self.data
            .devices
            .iter()
            .any(|d| d.id == id_str && d.remembered)
    }

    pub fn set_tell_remember(&mut self, id: &EndpointId, tell: bool) {
        let id_str = id.to_string();
        if let Some(d) = self.data.devices.iter_mut().find(|d| d.id == id_str)
            && d.tell_remember != tell
        {
            d.tell_remember = tell;
            self.save();
        }
    }

    pub fn is_forgotten(&self, id: &EndpointId) -> bool {
        let id_str = id.to_string();
        self.data.forgotten.iter().any(|x| x == &id_str)
    }

    pub fn mark_forgotten(&mut self, id: &EndpointId) {
        let id_str = id.to_string();
        self.data.devices.retain(|d| d.id != id_str);
        self.data.aliases.remove(&id_str);
        if !self.data.forgotten.iter().any(|x| x == &id_str) {
            self.data.forgotten.push(id_str);
        }
        self.save();
    }

    pub fn clear_forgotten(&mut self, id: &EndpointId) {
        let id_str = id.to_string();
        let before = self.data.forgotten.len();
        self.data.forgotten.retain(|x| x != &id_str);
        if self.data.forgotten.len() != before {
            self.save();
        }
    }

    pub fn remove_device(&mut self, id: &EndpointId) {
        let id_str = id.to_string();
        self.data.devices.retain(|d| d.id != id_str);
        self.data.aliases.remove(&id_str);
        self.data.forgotten.retain(|x| x != &id_str);
        self.save();
    }

    pub fn vdisplay_pref(&self, device_id: &str) -> VdisplayPref {
        self.data
            .vdisplay_prefs
            .get(device_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn save_vdisplay_pref(
        &mut self,
        device_id: &str,
        f: impl FnOnce(&mut VdisplayPref),
    ) -> VdisplayPref {
        let mut p = self.vdisplay_pref(device_id);
        let before = p.clone();
        f(&mut p);
        if p != before {
            self.data.vdisplay_prefs.insert(device_id.to_string(), p.clone());
            self.save();
        }
        p
    }

    pub fn audio_pref(&self, id: &str) -> AudioPref {
        self.data
            .audio_prefs
            .get(id)
            .cloned()
            .unwrap_or_default()
            .normalized()
    }

    pub fn save_audio_pref(
        &mut self,
        id: &str,
        f: impl FnOnce(&mut AudioPref),
    ) -> AudioPref {
        let mut p = self.audio_pref(id);
        let before = p.clone();
        f(&mut p);
        p = p.normalized();
        if p != before {
            self.data.audio_prefs.insert(id.to_string(), p.clone());
            self.save();
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_url_honors_override_in_group_only() {
        let u_v6: RelayUrl = "https://[240e::1]:8443/".parse().unwrap();
        let u_v4: RelayUrl = "https://1.2.3.4:8443/".parse().unwrap();
        let u_stale: RelayUrl = "https://9.9.9.9:8443/".parse().unwrap();
        let g = vec![u_v6.clone(), u_v4.clone()];
        let mut active = BTreeMap::new();
        assert_eq!(rc_node::peer_book::active_url(&g, &active), Some(u_v6.clone()));
        active.insert(u_v6.to_string(), u_v4.clone());
        assert_eq!(rc_node::peer_book::active_url(&g, &active), Some(u_v4));
        active.insert(u_v6.to_string(), u_stale);
        assert_eq!(rc_node::peer_book::active_url(&g, &active), Some(u_v6));
    }

    #[test]
    fn delayed_metadata_never_restores_forgotten_trust() {
        let dir = std::env::temp_dir().join(format!("rc-store-order-{}", SecretKey::generate().public()));
        let (secret, mut store) = Store::load(&dir).unwrap();
        let id = secret.public();
        store.upsert_device(&id, None, None, &[], Some(true), 0);
        let old = store.metadata_snapshot();
        store.remove_device(&id);
        old();
        assert!(!Store::load(&dir).unwrap().1.is_remembered(&id));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_is_atomic_and_leaves_no_tmp_file() {
        let dir = std::env::temp_dir().join(format!("rc_android_atomic_store_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let (_, mut store) = Store::load(&dir).unwrap();
            let u: RelayUrl = "https://1.2.3.4:8443/".parse().unwrap();
            store.add_own_relay(&[u]);
            store.save();
            assert!(!dir.join("store.json.tmp").exists());
            assert!(dir.join("store.json").exists());
        }
        let (_, reloaded) = Store::load(&dir).unwrap();
        assert_eq!(reloaded.own_relay_urls().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_store_is_preserved_and_a_failed_save_leaves_the_last_good_file() {
        let dir = std::env::temp_dir().join(format!("rc-store-{}", SecretKey::generate().public()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("store.json");
        let tmp = dir.join("store.json.tmp");
        let bad = dir.join("store.json.bad");
        fs::write(&path, [0xff]).unwrap();
        let mut notice = String::new();
        let (_, mut store) = Store::load_with_notice(&dir, |msg| notice = msg.to_owned()).unwrap();
        assert!(notice.contains("store.json.bad"));
        assert_eq!(fs::read(&bad).unwrap(), [0xff]);
        assert!(!path.exists());
        fs::write(&tmp, b"interrupted write").unwrap();
        store.data.forgotten.push("one".into());
        store.write_atomic().unwrap();
        assert!(!tmp.exists());
        fs::create_dir(&tmp).unwrap();
        store.data.forgotten.push("two".into());
        assert!(store.write_atomic().is_err());
        let (_, saved) = Store::load(&dir).unwrap();
        assert_eq!(saved.data.forgotten, ["one"]);
        assert_eq!(fs::read(&bad).unwrap(), [0xff]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_own_relay_deletes_matching_group_and_clears_primary() {
        let dir = std::env::temp_dir().join(format!("rc-store-relay-{}", SecretKey::generate().public()));
        let (_, mut store) = Store::load(&dir).unwrap();
        let a: RelayUrl = "https://relay-a.example.com:7843/".parse().unwrap();
        let a_alt: RelayUrl = "https://198.51.100.10:7843/".parse().unwrap();
        let b: RelayUrl = "https://relay-b.example.com:7843/".parse().unwrap();
        store.add_own_relay(&[a.clone(), a_alt.clone()]);
        store.add_own_relay(std::slice::from_ref(&b));
        assert!(store.set_primary(Some(a.as_str())));
        assert!(!store.remove_own_relay("https://missing.example.com:7843/"));
        assert!(store.remove_own_relay(a_alt.as_str()));
        let (_, reloaded) = Store::load(&dir).unwrap();
        assert_eq!(reloaded.data.own_relays, [vec![b.to_string()]]);
        assert!(reloaded.primary_group().is_none());
        assert!(store.remove_own_relay(b.as_str()));
        assert!(store.data.own_relays.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn upsert_device_saves_only_changes() {
        let dir = std::env::temp_dir().join(format!("rc_android_upsert_store_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (_, mut store) = Store::load(&dir).unwrap();
        let id = SecretKey::generate().public();
        let a: SocketAddr = "192.168.1.5:7000".parse().unwrap();
        let file = dir.join("store.json");

        store.upsert_device(&id, Some("PC"), Some(a), &[], Some(true), rc_proto::proto::FORM_DESKTOP);
        assert!(file.exists(), "a new entry is saved");

        std::fs::remove_file(&file).unwrap();
        store.upsert_device(&id, Some("PC"), Some(a), &[], None, rc_proto::proto::FORM_DESKTOP);
        assert!(!file.exists(), "the same details again are not saved");

        store.upsert_device(&id, None, Some("192.168.1.6:7000".parse().unwrap()), &[], None, 0);
        assert!(file.exists(), "a new address is saved");
        assert_eq!(store.data.devices[0].form, rc_proto::proto::FORM_DESKTOP);

        std::fs::remove_file(&file).unwrap();
        store.mark_forgotten(&id);
        std::fs::remove_file(&file).unwrap();
        store.data.devices.push(SavedDevice { id: id.to_string(), ..Default::default() });
        store.upsert_device(&id, None, None, &[], None, 0);
        assert!(file.exists(), "leaving the forgotten list is saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn alias_and_form_round_trip() {
        let dir = std::env::temp_dir().join(format!("rc_android_alias_store_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = SecretKey::generate().public();
        let id_str = id.to_string();
        {
            let (_, mut store) = Store::load(&dir).unwrap();
            store.upsert_device(&id, Some("DESKTOP-1"), None, &[], Some(true), rc_proto::proto::FORM_LAPTOP);
            assert!(store.set_alias(&id_str, "  客厅笔记本\n "));
            assert!(!store.set_alias(&id_str, "客厅笔记本"));
            assert_eq!(store.alias_for(&id_str), Some("客厅笔记本"));
        }
        let (_, mut reloaded) = Store::load(&dir).unwrap();
        assert_eq!(reloaded.data.devices[0].form, rc_proto::proto::FORM_LAPTOP);
        assert_eq!(reloaded.alias_for(&id_str), Some("客厅笔记本"));
        assert!(reloaded.set_alias(&id_str, "   "));
        assert_eq!(reloaded.alias_for(&id_str), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loopback_forward_never_survives_a_store_reload() {
        let id = SecretKey::generate().public();
        let dir = std::env::temp_dir().join(format!("rc-room-store-{id}"));
        let (_, mut store) = Store::load(&dir).unwrap();
        let real = "192.168.1.55:4222";
        for addr in [real, "127.0.0.1:99", "[::1]:99", "[::ffff:127.0.0.1]:99"] {
            store.upsert_device(&id, Some("PC"), Some(addr.parse().unwrap()), &[], Some(true), 0);
        }
        let (_, restored) = Store::load(&dir).unwrap();
        assert_eq!(restored.data.devices[0].addrs, [real]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clear_addrs_and_bucket_replacement_work() {
        let dir = std::env::temp_dir().join(format!("rc_android_clear_addrs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = SecretKey::generate().public();
        {
            let (_, mut store) = Store::load(&dir).unwrap();
            store.upsert_device(&id, Some("PC"), Some("203.0.113.5:36968".parse().unwrap()), &[], Some(true), 0);
            store.upsert_device(&id, None, Some("203.0.113.5:52004".parse().unwrap()), &[], None, 0);
            store.upsert_device(&id, None, Some("[2001:db8::1]:63529".parse().unwrap()), &[], None, 0);
            assert_eq!(store.data.devices[0].addrs, vec!["[2001:db8::1]:63529", "203.0.113.5:52004"]);
            assert!(store.clear_addrs(&id));
            assert!(!store.clear_addrs(&id));
            assert!(store.data.devices[0].addrs.is_empty());
        }
        let (_, reloaded) = Store::load(&dir).unwrap();
        assert!(reloaded.data.devices[0].addrs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_key_is_staged_before_publication_and_reused() {
        let dir = std::env::temp_dir().join(format!("rc-key-{}", SecretKey::generate().public()));
        let key_path = dir.join("device.key");
        let tmp = dir.join("device.key.tmp");
        fs::create_dir_all(&tmp).unwrap();
        assert!(Store::load(&dir).is_err());
        assert!(!key_path.exists());

        fs::remove_dir(&tmp).unwrap();
        fs::write(&tmp, b"interrupted").unwrap();
        let (key, _) = Store::load(&dir).unwrap();
        assert!(!tmp.exists());
        assert_eq!(fs::read(&key_path).unwrap(), key.to_bytes());
        assert_eq!(Store::load(&dir).unwrap().0.public(), key.public());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_device_key_rename_cleans_up_tmp() {
        let dir = std::env::temp_dir().join(format!("rc-key-{}", SecretKey::generate().public()));
        fs::create_dir_all(dir.join("device.key")).unwrap();
        assert!(write_file_atomic(&dir, "device.key", &[0; 32]).is_err());
        assert!(!dir.join("device.key.tmp").exists());
        assert!(dir.join("device.key").is_dir());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unreadable_device_key_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("rc_android_key_io_err_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key_path = dir.join("device.key");
        std::fs::create_dir_all(&key_path).unwrap();
        let err = Store::load(&dir).err().expect("directory at device.key must fail load");
        assert!(err.to_string().contains("device.key"), "unexpected error: {err:#}");
        assert!(key_path.is_dir(), "existing path must not be overwritten");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
