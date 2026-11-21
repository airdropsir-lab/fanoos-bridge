//! Paired phones, persisted as JSON. Only a hash of each device secret is stored.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::BridgeError;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub secret_hash: String,
    pub paired_at: i64,
}

pub struct DeviceStore {
    path: PathBuf,
    devices: Vec<PairedDevice>,
}

pub fn hash_secret(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

impl DeviceStore {
    pub fn load(path: PathBuf) -> Self {
        let devices = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        DeviceStore { path, devices }
    }

    fn save(&self) -> Result<(), BridgeError> {
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&self.devices)?)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn list(&self) -> Vec<PairedDevice> {
        self.devices.clone()
    }

    pub fn upsert(&mut self, d: PairedDevice) -> Result<(), BridgeError> {
        self.devices.retain(|x| x.id != d.id);
        self.devices.push(d);
        self.save()
    }

    pub fn remove(&mut self, id: &str) -> Result<bool, BridgeError> {
        let before = self.devices.len();
        self.devices.retain(|x| x.id != id);
        let removed = self.devices.len() != before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// Constant-time-ish check of a presented secret.
    pub fn verify(&self, id: &str, secret: &str) -> Option<PairedDevice> {
        let h = hash_secret(secret);
        self.devices
            .iter()
            .find(|d| d.id == id && constant_eq(d.secret_hash.as_bytes(), h.as_bytes()))
            .cloned()
    }
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
