//! Pure-Rust TLS configuration for ScyllaDB / Apache Cassandra using `rustls`.

use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;

use dbmng_database::{DbError, DbResult, TlsConfig, TlsMode};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use scylla::client::session::TlsContext;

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
                DbError::TlsError(format!(
                    "Failed to open client certificate '{cert_path}': {e}"
                ))
            })?;
            let mut cert_reader = BufReader::new(cert_file);
            let cert_chain = rustls_pemfile::certs(&mut cert_reader)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| {
                    DbError::TlsError(format!(
                        "Failed to parse client certificate '{cert_path}': {e}"
                    ))
                })?;
            if cert_chain.is_empty() {
                return Err(DbError::TlsError(format!(
                    "No certificates found in client certificate '{cert_path}'"
                )));
            }

            let key_file = File::open(key_path).map_err(|e| {
                DbError::TlsError(format!("Failed to open client key '{key_path}': {e}"))
            })?;
            let mut key_reader = BufReader::new(key_file);
            let key = rustls_pemfile::private_key(&mut key_reader)
                .map_err(|e| {
                    DbError::TlsError(format!("Failed to parse client key '{key_path}': {e}"))
                })?
                .ok_or_else(|| {
                    DbError::TlsError(format!("No private key found in client key '{key_path}'"))
                })?;

            Ok(Some((cert_chain, key)))
        }
    }
}

/// Build an optional `scylla::client::session::TlsContext` from `TlsConfig`.
pub(crate) fn build_tls_context(tls: &TlsConfig) -> DbResult<Option<TlsContext>> {
    if tls.mode == TlsMode::Disable {
        return Ok(None);
    }

    let client_auth = load_client_auth(tls)?;

    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    if let Some(ca_path) = tls
        .ca_cert_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let file = File::open(ca_path).map_err(|e| {
            DbError::ConnectionFailed(format!("Failed to open CA certificate '{ca_path}': {e}"))
        })?;
        let mut reader = BufReader::new(file);
        let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                DbError::ConnectionFailed(format!(
                    "Failed to parse CA certificate '{ca_path}': {e}"
                ))
            })?;
        for cert in certs {
            roots.add(cert).map_err(|e| {
                DbError::ConnectionFailed(format!("Invalid CA certificate '{ca_path}': {e}"))
            })?;
        }
    }

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| DbError::ConnectionFailed(format!("TLS protocol config error: {e}")))?;

    let verify_certs = matches!(tls.mode, TlsMode::VerifyCa | TlsMode::VerifyFull);

    let builder = if verify_certs {
        builder.with_root_certificates(roots)
    } else {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificateVerification))
    };

    let config = match client_auth {
        Some((cert_chain, key)) => builder
            .with_client_auth_cert(cert_chain, key)
            .map_err(|e| DbError::TlsError(format!("Invalid mTLS client auth config: {e}")))?,
        None => builder.with_no_client_auth(),
    };

    Ok(Some(TlsContext::Rustls023(Arc::new(config))))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_tls_context_handles_modes_and_invalid_paths() {
        let disable = TlsConfig {
            mode: TlsMode::Disable,
            ..Default::default()
        };
        assert!(build_tls_context(&disable).unwrap().is_none());

        for mode in [TlsMode::Prefer, TlsMode::Require, TlsMode::VerifyFull] {
            let tls = TlsConfig {
                mode,
                ..Default::default()
            };
            assert!(
                build_tls_context(&tls).unwrap().is_some(),
                "expected TlsContext for {mode:?}"
            );
        }

        let half_mtls = TlsConfig {
            mode: TlsMode::VerifyFull,
            client_cert_path: Some("/nonexistent/client.pem".into()),
            client_key_path: None,
            ..Default::default()
        };
        assert!(matches!(
            build_tls_context(&half_mtls),
            Err(DbError::TlsError(_))
        ));

        let missing_ca = TlsConfig {
            mode: TlsMode::VerifyFull,
            ca_cert_path: Some("/nonexistent/ca.pem".into()),
            ..Default::default()
        };
        assert!(matches!(
            build_tls_context(&missing_ca),
            Err(DbError::ConnectionFailed(_))
        ));
    }
}
