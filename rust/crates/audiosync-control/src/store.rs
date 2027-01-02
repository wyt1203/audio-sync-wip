use crate::approval::ConnectionFeatures;
use crate::error::ControlError;
use crate::identity::{is_valid_device_id, validate_device_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedDevice {
    pub device_id: String,
    pub name: String,
    pub features: ConnectionFeatures,
    pub approved_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct StoreDocument {
    version: u32,
    #[serde(default)]
    devices: Vec<TrustedDevice>,
}

/// JSON-backed trusted-device store: atomic writes, corrupt-file quarantine, no session secrets.
#[derive(Debug)]
pub struct TrustedDeviceStore {
    file_path: PathBuf,
    devices: BTreeMap<String, TrustedDevice>,
    last_load_error: Option<String>,
    last_quarantined_file: Option<PathBuf>,
}

impl TrustedDeviceStore {
    pub fn new(file_path: impl Into<PathBuf>) -> Result<Self, ControlError> {
        let path = file_path.into();
        if path.as_os_str().is_empty() {
            return Err(ControlError::InvalidInput(
                "trusted device store path is required".to_string(),
            ));
        }
        let mut store = Self {
            file_path: path,
            devices: BTreeMap::new(),
            last_load_error: None,
            last_quarantined_file: None,
        };
        store.load();
        Ok(store)
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn last_load_error(&self) -> Option<&str> {
        self.last_load_error.as_deref()
    }

    pub fn last_quarantined_file(&self) -> Option<&Path> {
        self.last_quarantined_file.as_deref()
    }

    pub fn list(&self) -> Vec<TrustedDevice> {
        let mut list: Vec<TrustedDevice> = self.devices.values().cloned().collect();
        list.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        list
    }

    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    pub fn find(&self, device_id: &str) -> Option<TrustedDevice> {
        if !is_valid_device_id(device_id) {
            return None;
        }
        self.devices.get(&device_id.to_ascii_lowercase()).cloned()
    }

    pub fn is_approved(&self, device_id: &str) -> bool {
        self.find(device_id).is_some()
    }

    /// Adds or replaces a trusted device (upsert), mirroring the .NET Add behavior.
    pub fn add(
        &mut self,
        device_id: &str,
        name: &str,
        features: ConnectionFeatures,
        approved_at: i64,
    ) -> Result<TrustedDevice, ControlError> {
        let device_id = validate_device_id(device_id)?;
        let name = validate_name(name)?;
        validate_features(features)?;
        let device = TrustedDevice {
            device_id: device_id.clone(),
            name,
            features,
            approved_at,
            last_seen: None,
        };
        self.devices.insert(device_id, device.clone());
        self.save()?;
        Ok(device)
    }

    pub fn update(
        &mut self,
        device_id: &str,
        name: Option<&str>,
        features: Option<ConnectionFeatures>,
        last_seen: Option<i64>,
    ) -> Result<TrustedDevice, ControlError> {
        let device_id = validate_device_id(device_id)?;
        let clean_name = match name {
            Some(value) => Some(validate_name(value)?),
            None => None,
        };
        if let Some(value) = features {
            validate_features(value)?;
        }
        let existing = self
            .devices
            .get(&device_id)
            .cloned()
            .ok_or(ControlError::NotFound)?;
        let updated = TrustedDevice {
            name: clean_name.unwrap_or(existing.name),
            features: features.unwrap_or(existing.features),
            last_seen: last_seen.or(existing.last_seen),
            ..existing
        };
        self.devices.insert(device_id, updated.clone());
        self.save()?;
        Ok(updated)
    }

    pub fn revoke(&mut self, device_id: &str) -> Result<bool, ControlError> {
        if !is_valid_device_id(device_id) {
            return Ok(false);
        }
        let removed = self
            .devices
            .remove(&device_id.to_ascii_lowercase())
            .is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    fn load(&mut self) {
        self.last_load_error = None;
        self.last_quarantined_file = None;
        if !self.file_path.exists() {
            return;
        }
        let result = (|| -> Result<Vec<TrustedDevice>, String> {
            let data = fs::read(&self.file_path).map_err(|err| err.to_string())?;
            if data.is_empty() {
                return Ok(Vec::new());
            }
            let document: StoreDocument =
                serde_json::from_slice(&data).map_err(|err| err.to_string())?;
            if document.version != 1 {
                return Err(format!(
                    "unsupported trusted-store version {}",
                    document.version
                ));
            }
            Ok(document.devices)
        })();
        match result {
            Ok(devices) => {
                for raw in devices {
                    if !is_valid_device_id(&raw.device_id) {
                        continue;
                    }
                    if validate_name(&raw.name).is_err() || validate_features(raw.features).is_err()
                    {
                        continue;
                    }
                    let device = TrustedDevice {
                        device_id: raw.device_id.to_ascii_lowercase(),
                        ..raw
                    };
                    self.devices.insert(device.device_id.clone(), device);
                }
            }
            Err(error) => {
                self.last_load_error = Some(error);
                self.devices.clear();
                self.quarantine_corrupt_file();
            }
        }
    }

    fn quarantine_corrupt_file(&mut self) {
        if !self.file_path.exists() {
            return;
        }
        let millis = unix_millis();
        let mut quarantine =
            PathBuf::from(format!("{}.corrupt-{}", self.file_path.display(), millis));
        let mut suffix = 0u32;
        while quarantine.exists() {
            suffix += 1;
            quarantine = PathBuf::from(format!(
                "{}.corrupt-{}-{}",
                self.file_path.display(),
                millis,
                suffix
            ));
        }
        if fs::rename(&self.file_path, &quarantine).is_ok() {
            self.last_quarantined_file = Some(quarantine);
        }
    }

    fn save(&self) -> Result<(), ControlError> {
        if let Some(parent) = self.file_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let document = StoreDocument {
            version: 1,
            devices: self.devices.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&document)?;
        let mut temp_os = self.file_path.as_os_str().to_os_string();
        temp_os.push(format!(".tmp-{}-{}", std::process::id(), unix_millis()));
        let temp = PathBuf::from(temp_os);
        let write_result = (|| -> Result<(), ControlError> {
            let mut file = fs::File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &self.file_path)?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        write_result
    }
}

fn validate_name(name: &str) -> Result<String, ControlError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 || trimmed.chars().any(char::is_control)
    {
        return Err(ControlError::InvalidInput(
            "device name must be 1..=128 chars without control characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_features(features: ConnectionFeatures) -> Result<(), ControlError> {
    if !features.is_valid() {
        return Err(ControlError::InvalidInput(
            "features contain unknown bits".to_string(),
        ));
    }
    Ok(())
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}
