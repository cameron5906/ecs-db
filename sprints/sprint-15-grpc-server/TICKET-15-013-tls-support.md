# TICKET-15-013: TLS Support

## Metadata
- **Sprint:** 15
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-15-002, TICKET-15-010
- **Blocks:** TICKET-15-015

## Description
Implement TLS support for the gRPC server including certificate loading, optional mutual TLS (mTLS) for client authentication, and certificate reload without restart. Support both PEM and DER certificate formats.

## Acceptance Criteria
- [ ] TLS can be enabled/disabled via config
- [ ] Server certificate and key loading
- [ ] CA certificate loading for client verification
- [ ] Optional mTLS (client certificate required)
- [ ] PEM format support
- [ ] Certificate reload via signal (SIGHUP)
- [ ] Proper error messages for certificate issues
- [ ] TLS 1.2 and 1.3 support

## Technical Details

### Data Structures

```rust
// src/tls.rs
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio_rustls::rustls::{
    self,
    pki_types::{CertificateDer, PrivateKeyDer},
    server::WebPkiClientVerifier,
    RootCertStore, ServerConfig as RustlsServerConfig,
};
use tonic::transport::{Certificate, Identity, ServerTlsConfig};

use crate::config::TlsSettings;

pub struct TlsManager {
    settings: TlsSettings,
    config: RwLock<Option<Arc<RustlsServerConfig>>>,
}

impl TlsManager {
    pub fn new(settings: TlsSettings) -> Self {
        Self {
            settings,
            config: RwLock::new(None),
        }
    }

    pub async fn initialize(&self) -> Result<(), TlsError> {
        if !self.settings.enabled {
            return Ok(());
        }

        let config = self.load_config().await?;
        *self.config.write().await = Some(Arc::new(config));

        tracing::info!("TLS initialized successfully");
        Ok(())
    }

    pub async fn reload(&self) -> Result<(), TlsError> {
        if !self.settings.enabled {
            return Ok(());
        }

        let config = self.load_config().await?;
        *self.config.write().await = Some(Arc::new(config));

        tracing::info!("TLS certificates reloaded");
        Ok(())
    }

    async fn load_config(&self) -> Result<RustlsServerConfig, TlsError> {
        let cert_path = self.settings.cert_path.as_ref()
            .ok_or(TlsError::MissingCertificate)?;
        let key_path = self.settings.key_path.as_ref()
            .ok_or(TlsError::MissingKey)?;

        let certs = load_certificates(cert_path)?;
        let key = load_private_key(key_path)?;

        let mut config_builder = RustlsServerConfig::builder();

        if self.settings.client_auth_required {
            let ca_path = self.settings.ca_path.as_ref()
                .ok_or(TlsError::MissingCa)?;

            let root_store = load_root_store(ca_path)?;
            let client_verifier = WebPkiClientVerifier::builder(Arc::new(root_store))
                .build()
                .map_err(|e| TlsError::ConfigError(e.to_string()))?;

            config_builder = config_builder.with_client_cert_verifier(client_verifier);
        } else {
            config_builder = config_builder.with_no_client_auth();
        }

        let config = config_builder
            .with_single_cert(certs, key)
            .map_err(|e| TlsError::ConfigError(e.to_string()))?;

        Ok(config)
    }

    pub async fn get_tonic_config(&self) -> Result<Option<ServerTlsConfig>, TlsError> {
        if !self.settings.enabled {
            return Ok(None);
        }

        let cert_path = self.settings.cert_path.as_ref()
            .ok_or(TlsError::MissingCertificate)?;
        let key_path = self.settings.key_path.as_ref()
            .ok_or(TlsError::MissingKey)?;

        let cert_pem = std::fs::read_to_string(cert_path)
            .map_err(|e| TlsError::CertificateLoad(e.to_string()))?;
        let key_pem = std::fs::read_to_string(key_path)
            .map_err(|e| TlsError::KeyLoad(e.to_string()))?;

        let identity = Identity::from_pem(&cert_pem, &key_pem);
        let mut tls_config = ServerTlsConfig::new().identity(identity);

        if self.settings.client_auth_required {
            let ca_path = self.settings.ca_path.as_ref()
                .ok_or(TlsError::MissingCa)?;

            let ca_pem = std::fs::read_to_string(ca_path)
                .map_err(|e| TlsError::CaLoad(e.to_string()))?;

            let ca_cert = Certificate::from_pem(&ca_pem);
            tls_config = tls_config.client_ca_root(ca_cert);
        }

        Ok(Some(tls_config))
    }

    pub fn is_enabled(&self) -> bool {
        self.settings.enabled
    }

    pub fn is_mtls_enabled(&self) -> bool {
        self.settings.enabled && self.settings.client_auth_required
    }
}

fn load_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let file = File::open(path)
        .map_err(|e| TlsError::CertificateLoad(format!("{}: {}", path.display(), e)))?;
    let mut reader = BufReader::new(file);

    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| TlsError::CertificateLoad(e.to_string()))?;

    if certs.is_empty() {
        return Err(TlsError::CertificateLoad("No certificates found".to_string()));
    }

    Ok(certs)
}

fn load_private_key(path: &Path) -> Result<PrivateKeyDer<'static>, TlsError> {
    let file = File::open(path)
        .map_err(|e| TlsError::KeyLoad(format!("{}: {}", path.display(), e)))?;
    let mut reader = BufReader::new(file);

    loop {
        match rustls_pemfile::read_one(&mut reader)
            .map_err(|e| TlsError::KeyLoad(e.to_string()))?
        {
            Some(rustls_pemfile::Item::Pkcs1Key(key)) => {
                return Ok(PrivateKeyDer::Pkcs1(key));
            }
            Some(rustls_pemfile::Item::Pkcs8Key(key)) => {
                return Ok(PrivateKeyDer::Pkcs8(key));
            }
            Some(rustls_pemfile::Item::Sec1Key(key)) => {
                return Ok(PrivateKeyDer::Sec1(key));
            }
            None => break,
            _ => continue,
        }
    }

    Err(TlsError::KeyLoad("No private key found".to_string()))
}

fn load_root_store(path: &Path) -> Result<RootCertStore, TlsError> {
    let file = File::open(path)
        .map_err(|e| TlsError::CaLoad(format!("{}: {}", path.display(), e)))?;
    let mut reader = BufReader::new(file);

    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| TlsError::CaLoad(e.to_string()))?;

    let mut root_store = RootCertStore::empty();
    for cert in certs {
        root_store.add(cert)
            .map_err(|e| TlsError::CaLoad(e.to_string()))?;
    }

    if root_store.is_empty() {
        return Err(TlsError::CaLoad("No CA certificates found".to_string()));
    }

    Ok(root_store)
}

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("TLS certificate path not configured")]
    MissingCertificate,

    #[error("TLS key path not configured")]
    MissingKey,

    #[error("CA certificate path not configured for mTLS")]
    MissingCa,

    #[error("Failed to load certificate: {0}")]
    CertificateLoad(String),

    #[error("Failed to load private key: {0}")]
    KeyLoad(String),

    #[error("Failed to load CA certificate: {0}")]
    CaLoad(String),

    #[error("TLS configuration error: {0}")]
    ConfigError(String),
}

pub fn setup_certificate_reload(tls_manager: Arc<TlsManager>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        tokio::spawn(async move {
            let mut sighup = signal(SignalKind::hangup())
                .expect("Failed to register SIGHUP handler");

            loop {
                sighup.recv().await;
                tracing::info!("Received SIGHUP, reloading TLS certificates");

                if let Err(e) = tls_manager.reload().await {
                    tracing::error!("Failed to reload TLS certificates: {}", e);
                }
            }
        });
    }

    #[cfg(windows)]
    {
        tracing::info!("Certificate reload via signal not supported on Windows");
    }
}
```

### Certificate Generation (Development)

```bash
mkdir -p certs

openssl req -x509 -newkey rsa:4096 -keyout certs/ca.key -out certs/ca.crt \
    -days 365 -nodes -subj "/CN=ECSdb CA"

openssl req -newkey rsa:4096 -keyout certs/server.key -out certs/server.csr \
    -nodes -subj "/CN=localhost"

openssl x509 -req -in certs/server.csr -CA certs/ca.crt -CAkey certs/ca.key \
    -CAcreateserial -out certs/server.crt -days 365

openssl req -newkey rsa:4096 -keyout certs/client.key -out certs/client.csr \
    -nodes -subj "/CN=ecsdb-client"

openssl x509 -req -in certs/client.csr -CA certs/ca.crt -CAkey certs/ca.key \
    -CAcreateserial -out certs/client.crt -days 365
```

### Implementation Notes
- Uses `rustls` for TLS implementation (pure Rust, no OpenSSL dependency)
- Supports RSA and EC keys (PKCS#1, PKCS#8, SEC1 formats)
- Certificate reload via SIGHUP on Unix systems
- mTLS requires CA certificate for client verification
- TLS 1.3 preferred, TLS 1.2 supported for compatibility
- Tonic's `ServerTlsConfig` used for gRPC integration

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/tls.rs` | Create | TLS manager implementation |
| `ecsdb-server/src/lib.rs` | Modify | Export tls module |
| `ecsdb-server/Cargo.toml` | Modify | Add rustls dependencies |

## Testing Requirements
- [ ] Unit tests for certificate loading
- [ ] Unit tests for key loading
- [ ] Tests for PEM parsing
- [ ] Tests for missing certificate errors
- [ ] Integration tests with TLS enabled
- [ ] Tests for mTLS
- [ ] Tests for certificate reload

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] TLS works with gRPC clients
- [ ] mTLS client verification works
- [ ] Certificate reload works
- [ ] Documentation added
- [ ] Code reviewed
