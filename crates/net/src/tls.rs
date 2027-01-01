use std::{fs, path::PathBuf, sync::Arc};

use rustls::{
    ClientConfig, RootCertStore,
    crypto::ring,
    pki_types::{CertificateDer, pem::PemObject},
};

use crate::NetError;

/// 同时信任系统证书和内置根证书：旧电视的系统证书可能缺少新的根。
pub(crate) fn client_config(system_root_dirs: &[PathBuf]) -> Result<ClientConfig, NetError> {
    let mut roots = RootCertStore::empty();
    for file in system_root_dirs.iter().filter_map(|dir| fs::read_dir(dir).ok()).flatten().flatten() {
        let Ok(content) = fs::read(file.path()) else { continue };
        for certificate in CertificateDer::pem_slice_iter(&content).flatten() {
            // 系统里个别证书格式过旧，跳过即可
            let _ = roots.add(certificate);
        }
    }
    log::info!("读取到 {} 个系统根证书", roots.len());
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    #[expect(deprecated, reason = "被弃用只因缺少后量子算法；推荐的 aws-lc-rs 让 arm64 安装包大 1.4 MB")]
    let provider = ring::default_provider();
    let mut config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| NetError::Setup)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}
