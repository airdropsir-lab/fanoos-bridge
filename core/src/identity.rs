//! The PC's long-lived identity: a self-signed TLS certificate and a random PC id.

use std::fs;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};

use crate::BridgeError;

pub struct Identity {
    pub pc_id: String,
    pub fingerprint: String,
    pub tls: Arc<rustls::ServerConfig>,
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> Result<Self, BridgeError> {
        fs::create_dir_all(dir)?;
        let cert_path = dir.join("cert.pem");
        let key_path = dir.join("key.pem");
        let id_path = dir.join("pc_id");

        if !cert_path.exists() || !key_path.exists() {
            let ck = rcgen::generate_simple_self_signed(vec!["fanoos-bridge.local".to_string()])
                .map_err(|e| BridgeError::Tls(e.to_string()))?;
            fs::write(&cert_path, ck.cert.pem())?;
            fs::write(&key_path, ck.key_pair.serialize_pem())?;
        }
        let pc_id = match fs::read_to_string(&id_path) {
            Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => {
                let id = uuid::Uuid::new_v4().to_string();
                fs::write(&id_path, &id)?;
                id
            }
        };

        let certs: Vec<CertificateDer<'static>> =
            rustls_pemfile::certs(&mut BufReader::new(fs::File::open(&cert_path)?))
                .collect::<Result<_, _>>()?;
        let key: PrivateKeyDer<'static> =
            rustls_pemfile::private_key(&mut BufReader::new(fs::File::open(&key_path)?))?
                .ok_or_else(|| BridgeError::Tls("no private key in key.pem".into()))?;
        let leaf = certs
            .first()
            .ok_or_else(|| BridgeError::Tls("no certificate in cert.pem".into()))?;
        let fingerprint = hex::encode(Sha256::digest(leaf.as_ref()));

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| BridgeError::Tls(e.to_string()))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| BridgeError::Tls(e.to_string()))?;

        Ok(Identity { pc_id, fingerprint, tls: Arc::new(tls) })
    }
}
