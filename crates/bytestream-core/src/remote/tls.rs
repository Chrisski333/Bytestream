//! TLS configuration for FTPS with support for user approved certificates.

use std::sync::{Arc, Mutex};

use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};

use crate::{
    Error, ErrorCode, Result,
    trust::{TrustKind, TrustPrompt},
};

/// Slot through which the verifier hands a rejected certificate to the caller.
///
/// The TLS library only returns an error text, but the user needs to see the
/// certificate itself in order to decide.
pub type RejectedCertificate = Arc<Mutex<Option<TrustPrompt>>>;

/// Accepts certificates that are valid according to the operating system or
/// whose exact fingerprint has been approved by the user.
#[derive(Debug)]
struct ApprovingVerifier {
    /// The verifier of the operating system. Missing if no certificate store
    /// could be found; then every certificate needs approval.
    platform: Option<rustls_platform_verifier::Verifier>,
    provider: Arc<CryptoProvider>,
    endpoint: String,
    approved: Option<String>,
    rejected: RejectedCertificate,
}

impl ServerCertVerifier for ApprovingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let result = match &self.platform {
            Some(platform) => platform.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            ),
            None => Err(CertificateError::UnknownIssuer.into()),
        };
        let Err(error) = result else { return result };

        let fingerprint = fingerprint(end_entity);
        if self.approved.as_ref() == Some(&fingerprint) {
            return Ok(ServerCertVerified::assertion());
        }
        *self.rejected.lock().unwrap() = Some(describe(
            end_entity,
            fingerprint,
            self.endpoint.clone(),
            self.approved.clone(),
            error.to_string(),
        ));
        Err(error)
    }

    // The signatures below prove that the server owns the private key. They are
    // always checked, even for approved certificates: otherwise anybody could
    // replay a copy of the public certificate.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Creates the TLS settings for one FTP connection.
///
/// Control and data connections share the configuration and therefore its
/// session cache. Many servers insist that data connections resume the TLS
/// session of the control connection.
pub fn client_config(
    endpoint: String,
    approved: Option<String>,
) -> Result<(Arc<ClientConfig>, RejectedCertificate)> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let rejected = RejectedCertificate::default();
    let platform = rustls_platform_verifier::Verifier::new(provider.clone())
        .inspect_err(|error| log::warn!("no system certificate store: {error}"))
        .ok();
    let verifier = ApprovingVerifier {
        platform,
        provider: provider.clone(),
        endpoint,
        approved,
        rejected: rejected.clone(),
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::new(ErrorCode::Tls, e))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok((Arc::new(config), rejected))
}

/// SHA-256 fingerprint in the usual notation `AB:CD:…`.
fn fingerprint(certificate: &[u8]) -> String {
    let digest = Sha256::digest(certificate);
    digest.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(":")
}

/// Extracts the human readable parts of a certificate.
fn describe(
    certificate: &[u8],
    fingerprint: String,
    endpoint: String,
    previous: Option<String>,
    reason: String,
) -> TrustPrompt {
    let mut prompt = TrustPrompt {
        kind: TrustKind::Certificate,
        endpoint,
        fingerprint,
        previous,
        subject: String::new(),
        issuer: String::new(),
        valid_from: None,
        valid_until: None,
        reason,
    };
    if let Ok((_, parsed)) = x509_parser::parse_x509_certificate(certificate) {
        prompt.subject = parsed.subject().to_string();
        prompt.issuer = parsed.issuer().to_string();
        prompt.valid_from = Some(parsed.validity().not_before.timestamp());
        prompt.valid_until = Some(parsed.validity().not_after.timestamp());
    }
    prompt
}
