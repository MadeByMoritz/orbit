// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Asks a name server for its certificate and judges it.

use std::io;
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error, RootCertStore,
    SignatureScheme,
};

use crate::{Finding, Server};

/// The certificate authorities of the system, as Debian keeps them.
pub const AUTHORITIES: &str = "/etc/ssl/certs/ca-certificates.crt";

/// Reads the certificate authorities this system trusts.
pub fn authorities(file: &Path) -> io::Result<Arc<RootCertStore>> {
    let mut roots = RootCertStore::empty();
    let certificates = CertificateDer::pem_file_iter(file)
        .map_err(|e| io::Error::other(e.to_string()))?
        .filter_map(Result::ok);
    let (added, _) = roots.add_parsable_certificates(certificates);
    if added == 0 {
        return Err(io::Error::other("no certificate authority in the file"));
    }
    Ok(Arc::new(roots))
}

/// Checks a certificate like any client does. One that fails only because
/// the clock has not reached its beginning is checked again for that
/// beginning: if everything else about it holds there, the beginning is
/// noted and the handshake goes on, in which the server still has to prove
/// that the key is its own.
#[derive(Debug)]
struct Judge {
    usual: Arc<WebPkiServerVerifier>,
    found: Mutex<Option<Finding>>,
}

impl ServerCertVerifier for Judge {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let check = |at| {
            self.usual
                .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, at)
        };
        let (finding, verified) = match check(now) {
            Ok(verified) => (Finding::Valid, verified),
            Err(Error::InvalidCertificate(CertificateError::NotValidYetContext {
                not_before,
                ..
            })) => {
                let from = not_before.as_secs();
                let then = UnixTime::since_unix_epoch(Duration::from_secs(from.saturating_add(1)));
                (Finding::NotYet(from), check(then)?)
            }
            Err(e) => return Err(e),
        };
        *self.found.lock().unwrap_or_else(PoisonError::into_inner) = Some(finding);
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.usual.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.usual.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.usual.supported_verify_schemes()
    }
}

/// Connects to the server and says what its certificate tells about the
/// clock. An error when the server does not answer in time, when the
/// certificate is not genuine or not the one of this name, or when the
/// server cannot prove that it owns the key.
pub fn ask(
    server: &Server,
    authorities: &Arc<RootCertStore>,
    patience: Duration,
) -> Result<Finding, String> {
    // Nothing secret goes over this connection, only the certificate is
    // looked at: the larger library with post-quantum key exchange would
    // bring nothing here. The same one orbit-cast uses.
    #[allow(deprecated)]
    let provider: Arc<CryptoProvider> = Arc::new(rustls::crypto::ring::default_provider());
    let usual =
        WebPkiServerVerifier::builder_with_provider(Arc::clone(authorities), Arc::clone(&provider))
            .build()
            .map_err(|e| e.to_string())?;
    let judge = Arc::new(Judge {
        usual,
        found: Mutex::new(None),
    });
    let judging: Arc<dyn ServerCertVerifier> = judge.clone();
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(judging)
        .with_no_client_auth();
    let name = ServerName::try_from(server.name.clone()).map_err(|e| e.to_string())?;
    let mut tls = ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
    let mut socket =
        TcpStream::connect_timeout(&server.address, patience).map_err(|e| e.to_string())?;
    socket
        .set_read_timeout(Some(patience))
        .and_then(|()| socket.set_write_timeout(Some(patience)))
        .map_err(|e| e.to_string())?;
    while tls.is_handshaking() {
        tls.complete_io(&mut socket).map_err(|e| e.to_string())?;
    }
    // Nothing is asked over the connection.
    tls.send_close_notify();
    let _ = tls.complete_io(&mut socket);
    let found = judge
        .found
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    found.ok_or_else(|| "the handshake ended without a certificate".to_owned())
}
