use crate::client::update::{GithubApiAsset, Updater};
use crate::common::crypto::verify_ed25519;
use anyhow::{anyhow, bail, Context};
use openssl::sha::sha256;

pub(super) const CHECKSUMS_NAME: &str = "SHA256SUMS";

/// A verified `SHA256SUMS`. The asset names in it contain the version.
pub(super) struct Checksums(String);

impl Checksums {
    pub(super) fn verify(&self, name: &str, data: &[u8]) -> anyhow::Result<()> {
        let expected = self
            .0
            .lines()
            .filter_map(|line| line.split_once("  "))
            .find_map(|(checksum, file)| (file == name).then_some(checksum))
            .ok_or_else(|| anyhow!("{name} is not part of the signed release"))?;
        let actual: String = sha256(data).iter().map(|byte| format!("{byte:02x}")).collect();
        if !expected.eq_ignore_ascii_case(&actual) {
            bail!("Checksum of {name} is {actual}, but the signed release contains {expected}");
        }
        Ok(())
    }
}

impl Updater {
    pub(super) fn download_checksums(
        &self,
        assets: &[GithubApiAsset],
    ) -> anyhow::Result<Checksums> {
        let checksums = Self::download_bytes(&Self::get_download_url(assets, CHECKSUMS_NAME)?)?;
        let signature_name = format!("{CHECKSUMS_NAME}.sig");
        let signature = Self::download_bytes(&Self::get_download_url(assets, &signature_name)?)?;
        verify_ed25519(&self.public_key_pem, &checksums, &signature)
            .with_context(|| format!("Signature verification failed for {CHECKSUMS_NAME}"))?;
        String::from_utf8(checksums)
            .map(Checksums)
            .with_context(|| format!("{CHECKSUMS_NAME} is not valid UTF-8"))
    }
}
