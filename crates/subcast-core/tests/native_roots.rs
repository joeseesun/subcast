//! TLS clients must trust the platform store, not only the Mozilla roots compiled into the binary: a proxy that
//! intercepts TLS with a CA the system trusts (Surge, Clash in MITM mode) signs the certificates SubCast sees.
//! `SSL_CERT_FILE` replaces the store with one test CA, so this runs offline on any platform.
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const CA: &str = include_str!("data/test-ca.pem");
const OTHER_CA: &str = include_str!("data/other-ca.pem");
const SERVER_CERT: &str = include_str!("data/localhost-cert.pem");
const SERVER_KEY: &str = include_str!("data/localhost-key.pem");

fn server_config() -> Arc<rustls::ServerConfig> {
    let certs = CertificateDer::pem_slice_iter(SERVER_CERT.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .expect("test server certificate");
    let key = PrivateKeyDer::from_pem_slice(SERVER_KEY.as_bytes()).expect("test server key");
    Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap(),
    )
}

/// Answers any request with 200 and closes, on 127.0.0.1 (the certificate carries that IP as a SAN).
async fn start_server() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(server_config());
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                let mut head = [0u8; 1024];
                let _ = tls.read(&mut head).await;
                let _ = tls
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                    .await;
                let _ = tls.shutdown().await;
            });
        }
    });
    port
}

async fn edge_tts_get(port: u16) -> Result<String, String> {
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| e.to_string())?;
    let server = ServerName::try_from("127.0.0.1").map_err(|e| e.to_string())?;
    let mut tls = TlsConnector::from(Arc::new(subcast_core::tls::client_config()))
        .connect(server, tcp)
        .await
        .map_err(|e| e.to_string())?;
    tls.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .map_err(|e| e.to_string())?;
    let mut reply = String::new();
    tls.read_to_string(&mut reply).await.map_err(|e| e.to_string())?;
    Ok(reply)
}

fn set_platform_store(path: &std::path::Path) {
    // SAFETY: this test binary has one test and no TLS client is built around the change; no other thread reads
    // the environment variable while it changes.
    unsafe {
        std::env::remove_var("SSL_CERT_DIR");
        std::env::set_var("SSL_CERT_FILE", path);
    }
}

#[tokio::test]
async fn both_http_clients_trust_a_ca_installed_in_the_platform_store() {
    let port = start_server().await;
    let dir = std::env::temp_dir().join(format!("subcast-native-roots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ca = dir.join("ca.pem");
    let other = dir.join("other-ca.pem");
    std::fs::write(&ca, CA).unwrap();
    std::fs::write(&other, OTHER_CA).unwrap();

    // A CA that is not installed must still be rejected, so this is not "trust everything".
    set_platform_store(&other);
    let unrelated = reqwest::Client::builder().no_proxy().build().unwrap();
    assert!(
        unrelated.get(format!("https://127.0.0.1:{port}/")).send().await.is_err(),
        "reqwest trusted a CA that is not in the platform store"
    );
    assert!(edge_tts_get(port).await.is_err(), "the Edge TTS TLS config trusted a CA that is not in the platform store");

    // With the test CA installed, both clients accept the certificate it signed.
    set_platform_store(&ca);
    let res = subcast_core::net::direct()
        .get(format!("https://127.0.0.1:{port}/"))
        .send()
        .await
        .expect("reqwest (net::direct) should trust a CA from the platform store");
    assert_eq!(res.status().as_u16(), 200);
    let reply = edge_tts_get(port)
        .await
        .expect("the Edge TTS TLS config should trust a CA from the platform store");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
}
