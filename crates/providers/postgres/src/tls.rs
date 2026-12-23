use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;

use dbmng_database::{DbError, DbResult, TlsConfig, TlsMode};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio_postgres_rustls::MakeRustlsConnect;

/// Certificate verifier used for `TlsMode::Require` / `TlsMode::Prefer` where TLS encryption
/// is enabled without verifying the server certificate chain (matches libpq `sslmode=require`).
#[derive(Debug)]
struct NoCertificateVerification;

impl ServerCertVerifier for NoCertificateVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

fn load_client_auth(
    tls: &TlsConfig,
) -> DbResult<
    Option<(
        Vec<CertificateDer<'static>>,
        rustls::pki_types::PrivateKeyDer<'static>,
    )>,
> {
    let cert_path = tls
        .client_cert_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let key_path = tls
        .client_key_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (cert_path, key_path) {
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => Err(DbError::TlsError(
            "Both client certificate and client key paths are required for mTLS".into(),
        )),
        (Some(cert_path), Some(key_path)) => {
            let cert_file = File::open(cert_path).map_err(|e| {
                DbError::TlsError(format!("Failed to open client cert {cert_path}: {e}"))
            })?;
            let mut cert_reader = BufReader::new(cert_file);
            let cert_chain = rustls_pemfile::certs(&mut cert_reader)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| DbError::TlsError(format!("Invalid client cert PEM: {e}")))?;
            if cert_chain.is_empty() {
                return Err(DbError::TlsError(format!(
                    "No certificates found in client cert PEM {cert_path}"
                )));
            }

            let key_file = File::open(key_path).map_err(|e| {
                DbError::TlsError(format!("Failed to open client key {key_path}: {e}"))
            })?;
            let mut key_reader = BufReader::new(key_file);
            let key = rustls_pemfile::private_key(&mut key_reader)
                .map_err(|e| DbError::TlsError(format!("Invalid client key PEM: {e}")))?
                .ok_or_else(|| {
                    DbError::TlsError(format!("No private key found in client key PEM {key_path}"))
                })?;

            Ok(Some((cert_chain, key)))
        }
    }
}

pub fn build_rustls_connector(tls: &TlsConfig) -> DbResult<MakeRustlsConnect> {
    // ring is pinned workspace-wide as the rustls crypto provider.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let client_auth = load_client_auth(tls)?;

    let builder = match tls.mode {
        TlsMode::Disable => {
            return Err(DbError::TlsError(
                "build_rustls_connector called with TlsMode::Disable".into(),
            ));
        }
        TlsMode::Prefer | TlsMode::Require => ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| DbError::TlsError(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificateVerification)),
        TlsMode::VerifyCa | TlsMode::VerifyFull => {
            let mut root_store = RootCertStore::empty();
            root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

            if let Some(ca_path) = &tls.ca_cert_path {
                let file = File::open(ca_path).map_err(|e| {
                    DbError::TlsError(format!("Failed to open CA cert {ca_path}: {e}"))
                })?;
                let mut reader = BufReader::new(file);
                let certs = rustls_pemfile::certs(&mut reader)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| DbError::TlsError(format!("Invalid CA cert PEM: {e}")))?;
                for cert in certs {
                    root_store
                        .add(cert)
                        .map_err(|e| DbError::TlsError(format!("Failed to add CA cert: {e}")))?;
                }
            }

            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| DbError::TlsError(e.to_string()))?
                .with_root_certificates(root_store)
        }
    };

    let client_config = match client_auth {
        Some((cert_chain, key)) => builder
            .with_client_auth_cert(cert_chain, key)
            .map_err(|e| DbError::TlsError(format!("Invalid mTLS client auth config: {e}")))?,
        None => builder.with_no_client_auth(),
    };

    Ok(MakeRustlsConnect::new(client_config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_rustls_connector_handles_modes_and_invalid_paths() {
        let disable = TlsConfig {
            mode: TlsMode::Disable,
            ..Default::default()
        };
        assert!(matches!(
            build_rustls_connector(&disable),
            Err(DbError::TlsError(_))
        ));

        for mode in [
            TlsMode::Prefer,
            TlsMode::Require,
            TlsMode::VerifyCa,
            TlsMode::VerifyFull,
        ] {
            let tls = TlsConfig {
                mode,
                ..Default::default()
            };
            assert!(
                build_rustls_connector(&tls).is_ok(),
                "expected connector for {mode:?}"
            );
        }

        let cert_only = TlsConfig {
            mode: TlsMode::VerifyFull,
            client_cert_path: Some("/nonexistent/client.pem".into()),
            client_key_path: None,
            ..Default::default()
        };
        assert!(matches!(
            build_rustls_connector(&cert_only),
            Err(DbError::TlsError(_))
        ));

        let key_only = TlsConfig {
            mode: TlsMode::VerifyFull,
            client_cert_path: None,
            client_key_path: Some("/nonexistent/client.key".into()),
            ..Default::default()
        };
        assert!(matches!(
            build_rustls_connector(&key_only),
            Err(DbError::TlsError(_))
        ));

        let missing_ca = TlsConfig {
            mode: TlsMode::VerifyFull,
            ca_cert_path: Some("/nonexistent/ca.pem".into()),
            ..Default::default()
        };
        assert!(matches!(
            build_rustls_connector(&missing_ca),
            Err(DbError::TlsError(_))
        ));

        let missing_client_cert = TlsConfig {
            mode: TlsMode::VerifyFull,
            client_cert_path: Some("/nonexistent/client.pem".into()),
            client_key_path: Some("/nonexistent/client.key".into()),
            ..Default::default()
        };
        assert!(matches!(
            build_rustls_connector(&missing_client_cert),
            Err(DbError::TlsError(_))
        ));
    }
}
