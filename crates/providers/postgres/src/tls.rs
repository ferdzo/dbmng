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

pub fn build_rustls_connector(tls: &TlsConfig) -> DbResult<MakeRustlsConnect> {
    // ring is pinned workspace-wide as the rustls crypto provider.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let client_config = match tls.mode {
        TlsMode::Disable => {
            return Err(DbError::TlsError(
                "build_rustls_connector called with TlsMode::Disable".into(),
            ));
        }
        TlsMode::Prefer | TlsMode::Require => ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| DbError::TlsError(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificateVerification))
            .with_no_client_auth(),
        TlsMode::VerifyCa | TlsMode::VerifyFull => {
            let mut root_store = RootCertStore::empty();
            root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

            if let Some(ca_path) = &tls.ca_cert_path {
                let file = File::open(ca_path)
                    .map_err(|e| DbError::TlsError(format!("Failed to open CA cert {ca_path}: {e}")))?;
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
                .with_no_client_auth()
        }
    };

    Ok(MakeRustlsConnect::new(client_config))
}
