//! Which server may receive the token. The profile pins the server's key by its fingerprint; without one,
//! the certificate must be issued by a public authority. The token is sent only after this check.

use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};

use crate::Failure;

#[derive(Debug)]
struct Verifier {
    fingerprint: Option<String>,
    public: Arc<WebPkiServerVerifier>,
    provider: Arc<CryptoProvider>,
}

pub fn config(fingerprint: Option<String>) -> Result<ClientConfig, Failure> {
    let internal = |e: &dyn std::fmt::Display| Failure::error(format!("cannot set up TLS: {e}"));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let public = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|e| internal(&e))?;
    let verifier = Verifier { fingerprint, public, provider: provider.clone() };
    Ok(ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| internal(&e))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let key = webpki::EndEntityCert::try_from(leaf)
            .map_err(|_| Error::General("the station sent an invalid certificate".into()))?
            .subject_public_key_info();
        let actual = verso_api::fingerprint(&key);
        match &self.fingerprint {
            // The key itself is the identity: the name and dates in the certificate do not matter.
            Some(expected) if *expected == actual => Ok(ServerCertVerified::assertion()),
            Some(expected) => Err(Error::General(format!(
                "the station has a different key, the token was not sent\n  expected {expected}\n  received {actual}\n\
                 If the station was reinstalled, compare the new fingerprint with the one it prints and add the profile again"
            ))),
            None => self.public.verify_server_cert(leaf, chain, name, ocsp, now).map_err(|e| {
                Error::General(format!(
                    "the station's certificate is not trusted ({e}), the token was not sent\n  key fingerprint {actual}\n\
                     Compare it with the one the station prints at startup, then add the profile with --fingerprint"
                ))
            }),
        }
    }

    // The server proves here that it holds the key, so the pinned certificate cannot simply be copied.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, signed, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, signed, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The verifier's message, if it refused the server.
pub fn refusal(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    if let Some(Error::General(text)) = error.downcast_ref() {
        return Some(text.clone());
    }
    // `source` of an `io::Error` skips the error it wraps.
    let wrapped = error.downcast_ref::<std::io::Error>().and_then(|e| e.get_ref());
    match wrapped {
        Some(inner) => refusal(inner),
        None => refusal(error.source()?),
    }
}

pub fn parse_fingerprint(text: &str) -> Result<String, String> {
    let text = text.trim().to_ascii_lowercase();
    match text.strip_prefix("sha256:") {
        Some(hex) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(text),
        _ => Err("expected sha256: and 64 hexadecimal digits".into()),
    }
}
