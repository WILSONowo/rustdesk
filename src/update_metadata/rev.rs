use super::{
    decode_signature, select_artifact, validate_artifact, verify_metadata_signature,
    ArtifactUrlPolicy, TrustedUpdateKey, UpdateArtifactQuery, UpdateMetadata,
    VerifiedUpdateArtifact, SIGNATURE_ALGORITHM,
};
use hbb_common::{
    anyhow::anyhow,
    bail,
    base64::{engine::general_purpose::STANDARD, Engine as _},
    tls::TlsType,
    ResultType,
};
use serde_derive::Deserialize;
use std::time::Duration;

pub(crate) const LATEST: &str = "https://remote.neko-arc.top/api/rev/version/latest";
const RELEASES: &str = "https://remote.neko-arc.top/api/rev/updates/";
const KEY_ID: &str = "rev-ed25519-1";
const MAX_BYTES: usize = 65536;

#[derive(Deserialize)]
struct Envelope {
    metadata: String,
    signature: String,
}

fn version(input: &str) -> ResultType<[u16; 3]> {
    let mut result = [0; 3];
    let mut parts = input.split('.');
    for item in &mut result {
        let part = parts
            .next()
            .ok_or_else(|| anyhow!("missing version component"))?;
        *item = part.parse()?;
        if *item > 999 || part != item.to_string() {
            bail!("invalid release version");
        }
    }
    if parts.next().is_some() {
        bail!("unexpected version suffix");
    }
    Ok(result)
}

fn verify(bytes: &[u8]) -> ResultType<UpdateMetadata> {
    if bytes.len() > MAX_BYTES {
        bail!("oversized release metadata");
    }
    let envelope: Envelope = serde_json::from_slice(bytes)?;
    let key = TrustedUpdateKey {
        key_id: KEY_ID,
        algorithm: SIGNATURE_ALGORITHM,
        public_key: STANDARD
            .decode(include_str!("rev.pub").trim())?
            .try_into()
            .map_err(|_| anyhow!("invalid release public key"))?,
    };
    verify_metadata_signature(
        envelope.metadata.as_bytes(),
        &decode_signature(&envelope.signature)?,
        &key,
    )?;
    let data: UpdateMetadata = serde_json::from_str(&envelope.metadata)?;
    if data.schema_version != 1
        || data.signature_key_id != key.key_id
        || data.app != "rustdeskrev"
        || data.package_id != "rustdeskrev"
        || data.release_id != data.version
        || data.artifacts.is_empty()
        || data.artifacts.len() > 7
    {
        bail!("unexpected Rev release");
    }
    version(&data.version)?;
    let prefix = format!("{RELEASES}{}/", data.version);
    for asset in &data.artifacts {
        validate_artifact(asset, ArtifactUrlPolicy::ExactPrefix(&prefix))?;
        if asset.size == 0 || asset.size > 1024 * 1024 * 1024 {
            bail!("invalid release artifact size");
        }
    }
    Ok(data)
}

fn find(
    data: &UpdateMetadata,
    query: &UpdateArtifactQuery<'_>,
) -> ResultType<VerifiedUpdateArtifact> {
    let file = select_artifact(data, query)?;
    let v = &data.version;
    let expected = match (query.platform, query.arch, query.format) {
        ("windows", "x86_64", "exe") => "RustDeskRev-Setup.exe".to_owned(),
        ("windows", "x86_64", "msi" | "zip") => format!("rustdeskrev-{v}-x86_64.{}", query.format),
        ("android", "aarch64", "apk") => format!("rustdeskrev-{v}-aarch64-signed.apk"),
        ("linux", "x86_64", "appimage") => format!("rustdeskrev-{v}-x86_64.AppImage"),
        _ => bail!("unsupported Rev update target"),
    };
    if file.file_name != expected {
        bail!("incorrect package for this installation");
    }
    Ok(VerifiedUpdateArtifact {
        version: v.clone(),
        url: file.url.clone(),
        #[cfg(target_os = "macos")]
        file_name: file.file_name.clone(),
        size: file.size,
        sha256: file.sha256.clone(),
    })
}

pub(crate) async fn check() -> ResultType<Option<String>> {
    use crate::hbbs_http::create_http_client_async;
    let client = create_http_client_async(TlsType::Rustls, false);
    let mut response = client
        .get(LATEST)
        .timeout(Duration::from_secs(15))
        .send()
        .await?;
    if response.url().as_str() != LATEST {
        bail!("unexpected update redirect");
    }
    match response.status().as_u16() {
        204 => return Ok(None),
        200 => (),
        status => bail!("Rev update service returned {status}"),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            bail!("oversized update response");
        }
        bytes.extend_from_slice(&chunk);
    }
    let data = verify(&bytes)?;
    if version(&data.version)? <= version(crate::PRODUCT_VERSION)? {
        return Ok(None);
    }
    #[cfg(windows)]
    let format = if !crate::platform::is_installed() {
        "zip"
    } else if crate::platform::is_msi_installed()? {
        "msi"
    } else {
        "exe"
    };
    #[cfg(not(windows))]
    let format = if cfg!(target_os = "android") {
        "apk"
    } else {
        "appimage"
    };
    find(
        &data,
        &UpdateArtifactQuery {
            platform: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            format,
        },
    )?;
    Ok(Some(format!("{RELEASES}{}", data.version)))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn for_install(
    page: &str,
    query: &UpdateArtifactQuery<'_>,
    bytes: &[u8],
) -> ResultType<VerifiedUpdateArtifact> {
    let data = verify(bytes)?;
    if page != format!("{RELEASES}{}", data.version)
        || version(&data.version)? <= version(crate::PRODUCT_VERSION)?
    {
        bail!("release changed or is not newer");
    }
    find(&data, query)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn download_path(url: &str) -> Option<std::path::PathBuf> {
    let (release, file) = url.strip_prefix(RELEASES)?.split_once('/')?;
    version(release).ok()?;
    if file == "RustDeskRev-Setup.exe" || file == format!("rustdeskrev-{release}-x86_64.msi") {
        return Some(std::env::temp_dir().join(format!("rev-{release}-{file}")));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_product_versions_only() {
        assert!(version("1.10.0").unwrap() > version("1.9.99").unwrap());
        for v in [
            "1.0",
            "1.1.1.0",
            "1.0.02",
            "+1.2.3",
            "1.0.0-beta",
            "1.2.3/../4",
        ] {
            assert!(version(v).is_err());
        }
    }

    #[test]
    #[ignore = "set REV_VERIFY_FEED to a locally signed latest.json"]
    fn verify_release_before_publishing() {
        let bytes = std::fs::read(std::env::var_os("REV_VERIFY_FEED").unwrap()).unwrap();
        let data = verify(&bytes).unwrap();
        for (platform, arch, format) in [
            ("windows", "x86_64", "exe"),
            ("windows", "x86_64", "msi"),
            ("windows", "x86_64", "zip"),
            ("android", "aarch64", "apk"),
            ("linux", "x86_64", "appimage"),
        ] {
            let query = UpdateArtifactQuery {
                platform,
                arch,
                format,
            };
            let asset = find(&data, &query).unwrap();
            assert_eq!(asset.version, data.version);
            #[cfg(windows)]
            if matches!(format, "exe" | "msi") {
                assert!(download_path(&asset.url).is_some());
                let page = format!("{RELEASES}{}", data.version);
                assert_eq!(
                    for_install(&page, &query, &bytes).is_ok(),
                    version(&data.version).unwrap() > version(crate::PRODUCT_VERSION).unwrap()
                );
            }
        }
    }

    #[test]
    fn rejects_unsigned_or_forged_feed() {
        let forged = serde_json::json!({"metadata":"{}", "signature": STANDARD.encode([0u8;64])});
        assert!(verify(forged.to_string().as_bytes()).is_err());
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn restrict_installer_paths() {
        let url = format!("{RELEASES}1.0.1/RustDeskRev-Setup.exe");
        assert!(download_path(&url).is_some());
        assert!(download_path(&format!("{url}?x")).is_none());
        assert!(download_path(&url.replace("Setup", "Migration")).is_none());
        assert!(download_path(&url.replace("1.0.1", "../1.0.1")).is_none());
    }
}
