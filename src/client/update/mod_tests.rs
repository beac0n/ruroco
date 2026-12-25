use crate::client::update::{GithubApiAsset, Updater, GH_RELEASES_URL};
use openssl::pkey::{PKey, Private};
use openssl::sign::Signer;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::{env, fs};

fn create_updater(dir: &Path) -> Updater {
    Updater::create(false, None, Some(dir.to_path_buf()), false).unwrap()
}

/// Builds an Updater that verifies against `public_key_pem` (so tests can sign payloads
/// with a matching private key) instead of the embedded release key.
fn updater_with_key(dir: &Path, public_key_pem: Vec<u8>) -> Updater {
    Updater {
        force: false,
        version: None,
        bin_path: dir.to_path_buf(),
        server: false,
        public_key_pem,
        releases_url: GH_RELEASES_URL.to_string(),
    }
}

/// Test-only composition of the two update steps `Updater::update` now runs separately (verify
/// every target, then swap every target), matching the pre-split `download_and_save_bin` shape
/// so the existing tests below don't need to be rewritten one by one.
fn download_and_save_bin(
    updater: &Updater,
    bin_url: String,
    sig_url: String,
    bin_name: &str,
    permissions_mode: u32,
    user_and_group: Option<&str>,
) -> anyhow::Result<()> {
    let bin_bytes = updater.download_and_verify_bin(bin_url, sig_url, bin_name)?;
    updater.save_bin(&bin_bytes, bin_name, permissions_mode, user_and_group)
}

fn test_keypair() -> (Vec<u8>, PKey<Private>) {
    let key = PKey::generate_ed25519().unwrap();
    (key.public_key_to_pem().unwrap(), key)
}

fn sign_bytes(key: &PKey<Private>, message: &[u8]) -> Vec<u8> {
    Signer::new_without_digest(key).unwrap().sign_oneshot_to_vec(message).unwrap()
}

fn create_readonly_dir(parent: &Path) -> PathBuf {
    let dir = parent.join("readonly");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o444)).unwrap();
    dir
}

fn serve_nothing() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(5));
    });
    port
}

#[test]
fn test_http_agent_gives_up_on_a_stalled_connection() {
    let port = serve_nothing();
    let agent = crate::client::update::build_http_agent(
        std::time::Duration::from_secs(10),
        std::time::Duration::from_millis(300),
    );

    let started = std::time::Instant::now();
    let result = agent.get(&format!("http://127.0.0.1:{port}/")).call();

    assert!(result.is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "took {:?}", started.elapsed());
}

/// Spawns a local HTTP server that serves `payload` once, returns (port, join handle).
fn serve_payload(payload: Vec<u8>) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        stream.write_all(resp.as_bytes()).unwrap();
        stream.write_all(&payload).unwrap();
    });
    (port, handle)
}

fn make_asset(name: &str, url: &str) -> GithubApiAsset {
    GithubApiAsset {
        name: name.to_string(),
        browser_download_url: url.to_string(),
    }
}

#[test]
fn test_create_with_nonexistent_bin_path() {
    let result =
        Updater::create(false, None, Some(PathBuf::from("/tmp/no_such_dir_ruroco")), false);
    assert!(result.unwrap_err().to_string().contains("does not exist or is not a directory"));
}

#[test]
fn test_create_with_file_as_bin_path() {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("not_a_dir");
    fs::write(&file_path, "test").unwrap();
    let result = Updater::create(false, None, Some(file_path), false);
    assert!(result.unwrap_err().to_string().contains("does not exist or is not a directory"));
}

#[test]
fn test_create_with_valid_bin_path() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Updater::create(false, None, Some(dir.path().to_path_buf()), false).is_ok());
}

#[test]
fn test_create_server_mode() {
    let dir = tempfile::tempdir().unwrap();
    let updater =
        Updater::create(true, Some("v1.0.0".to_string()), Some(dir.path().to_path_buf()), true)
            .unwrap();
    assert!(updater.server);
    assert!(updater.force);
}

#[test]
fn test_check_if_writable() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Updater::check_if_writable(dir.path()).unwrap());
}

#[test]
fn test_check_if_writable_readonly() {
    let dir = tempfile::tempdir().unwrap();
    let readonly_dir = create_readonly_dir(dir.path());
    assert!(!Updater::check_if_writable(&readonly_dir).unwrap());
    let _ = fs::set_permissions(&readonly_dir, fs::Permissions::from_mode(0o755));
}

#[test]
fn test_validate_dir_path_creates_dir() {
    let dir = tempfile::tempdir().unwrap();
    let new_dir = dir.path().join("new_sub_dir");
    assert!(!new_dir.exists());
    let result = Updater::validate_dir_path(new_dir.clone()).unwrap();
    assert!(new_dir.exists());
    assert_eq!(result, new_dir);
}

#[test]
fn test_validate_dir_path_existing_writable_dir() {
    let dir = tempfile::tempdir().unwrap();
    let result = Updater::validate_dir_path(dir.path().to_path_buf()).unwrap();
    assert_eq!(result, dir.path());
}

#[test]
fn test_validate_dir_path_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("a_file");
    fs::write(&file_path, "test").unwrap();
    assert!(Updater::validate_dir_path(file_path)
        .unwrap_err()
        .to_string()
        .contains("exists but is not a directory"));
}

#[test]
fn test_get_download_url_found() {
    let assets = vec![
        make_asset("client-v1.0.0-x86_64-linux", "https://example.com/client"),
        make_asset("server-v1.0.0-x86_64-linux", "https://example.com/server"),
    ];
    let result = Updater::get_download_url(&assets, "client-v1.0.0-x86_64-linux").unwrap();
    assert_eq!(result, "https://example.com/client");
}

#[test]
fn test_get_download_url_not_found() {
    let assets = vec![make_asset("other-binary", "https://example.com/other")];
    assert!(Updater::get_download_url(&assets, "nonexistent")
        .unwrap_err()
        .to_string()
        .contains("Could not find nonexistent"));
}

#[test_with::env(TEST_ONLINE)]
#[test]
fn test_update_already_current_version() {
    let dir = tempfile::tempdir().unwrap();
    let current_version = format!("v{}", env!("CARGO_PKG_VERSION"));
    let updater =
        Updater::create(false, Some(current_version), Some(dir.path().to_path_buf()), false)
            .unwrap();
    assert!(updater.update().is_ok());
}

#[test_with::env(TEST_ONLINE)]
#[test]
fn test_get_github_api_data_latest() {
    let data = Updater::get_github_api_data_from(GH_RELEASES_URL, None).unwrap();
    assert!(!data.tag_name.is_empty());
    assert!(!data.assets.is_empty());
}

#[test_with::env(TEST_ONLINE)]
#[test]
fn test_get_github_api_data_specific_version() {
    assert_eq!(
        Updater::get_github_api_data_from(GH_RELEASES_URL, Some(&"v0.10.0".to_string()))
            .unwrap()
            .tag_name,
        "v0.10.0"
    );
}

#[test_with::env(TEST_ONLINE)]
#[test]
fn test_get_github_api_data_nonexistent_version() {
    assert!(
        Updater::get_github_api_data_from(GH_RELEASES_URL, Some(&"v99.99.99".to_string())).is_err()
    );
}

#[test]
fn test_get_github_api_data_skips_prerelease_when_no_version_given() {
    let api_json = r#"[
        {"tag_name":"v2.0.0-rc1","assets":[],"prerelease":true},
        {"tag_name":"v1.0.0","assets":[],"prerelease":false}
    ]"#;
    let (port, _handle) = serve_payload(api_json.as_bytes().to_vec());
    let releases_url = format!("http://127.0.0.1:{port}");

    let data = Updater::get_github_api_data_from(&releases_url, None).unwrap();

    assert_eq!(data.tag_name, "v1.0.0");
}

#[test]
fn test_get_github_api_data_explicit_version_allows_prerelease() {
    let api_json = r#"[
        {"tag_name":"v2.0.0-rc1","assets":[],"prerelease":true},
        {"tag_name":"v1.0.0","assets":[],"prerelease":false}
    ]"#;
    let (port, _handle) = serve_payload(api_json.as_bytes().to_vec());
    let releases_url = format!("http://127.0.0.1:{port}");

    let data =
        Updater::get_github_api_data_from(&releases_url, Some(&"v2.0.0-rc1".to_string())).unwrap();

    assert_eq!(data.tag_name, "v2.0.0-rc1");
}

#[test]
fn test_create_with_readonly_bin_path() {
    let dir = tempfile::tempdir().unwrap();
    let readonly_dir = create_readonly_dir(dir.path());
    let result = Updater::create(false, None, Some(readonly_dir.clone()), false);
    assert!(result.unwrap_err().to_string().contains("can't write to"));
    let _ = fs::set_permissions(&readonly_dir, fs::Permissions::from_mode(0o755));
}

#[test]
fn test_validate_dir_path_readonly() {
    let dir = tempfile::tempdir().unwrap();
    let readonly_dir = create_readonly_dir(dir.path());
    let result = Updater::validate_dir_path(readonly_dir.clone());
    assert!(result.unwrap_err().to_string().contains("can't write to"));
    let _ = fs::set_permissions(&readonly_dir, fs::Permissions::from_mode(0o755));
}

#[test]
fn test_create_server_mode_auto_bin_path() {
    // server mode with no bin_path falls back to SERVER_BIN_DIR; whether /usr/local/bin is
    // writable decides ok vs err, so we only assert it doesn't panic.
    let _ = Updater::create(false, None, None, true);
}

#[test]
fn test_create_no_home_env_returns_error() {
    env::remove_var("RUROCO_CONF_DIR");
    env::remove_var("HOME");
    let result = Updater::create(false, None, None, false);
    assert!(result.unwrap_err().to_string().contains("Could not get home env"));
}

#[test]
fn test_download_and_save_bin_creates_file() {
    let (pub_pem, key) = test_keypair();
    let content = b"fake-binary-content".to_vec();
    let sig = sign_bytes(&key, &content);
    let (bin_port, bin_handle) = serve_payload(content.clone());
    let (sig_port, sig_handle) = serve_payload(sig);
    let dir = tempfile::tempdir().unwrap();
    let updater = updater_with_key(dir.path(), pub_pem);
    let result = download_and_save_bin(
        &updater,
        format!("http://127.0.0.1:{bin_port}/bin"),
        format!("http://127.0.0.1:{sig_port}/sig"),
        "tb",
        0o755,
        None,
    );
    bin_handle.join().unwrap();
    sig_handle.join().unwrap();
    assert!(result.is_ok(), "download_and_save_bin failed: {result:?}");

    let target = dir.path().join("tb");
    assert_eq!(fs::read(&target).unwrap(), content);
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
}

#[test]
fn test_download_and_save_bin_renames_existing_to_old() {
    let (pub_pem, key) = test_keypair();
    let content = b"new-binary".to_vec();
    let sig = sign_bytes(&key, &content);
    let (bin_port, bin_handle) = serve_payload(content.clone());
    let (sig_port, sig_handle) = serve_payload(sig);
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("tb"), b"old-binary").unwrap();

    let updater = updater_with_key(dir.path(), pub_pem);
    let result = download_and_save_bin(
        &updater,
        format!("http://127.0.0.1:{bin_port}/bin"),
        format!("http://127.0.0.1:{sig_port}/sig"),
        "tb",
        0o755,
        None,
    );
    bin_handle.join().unwrap();
    sig_handle.join().unwrap();
    assert!(result.is_ok(), "download_and_save_bin failed: {result:?}");

    assert_eq!(fs::read(dir.path().join("tb")).unwrap(), b"new-binary");
    assert_eq!(fs::read(dir.path().join("tb.old")).unwrap(), b"old-binary");
}

#[test]
fn test_download_and_save_bin_replaced_binary_is_executable() {
    let (pub_pem, key) = test_keypair();
    let content = b"new-executable".to_vec();
    let sig = sign_bytes(&key, &content);
    let (bin_port, bin_handle) = serve_payload(content.clone());
    let (sig_port, sig_handle) = serve_payload(sig);
    let dir = tempfile::tempdir().unwrap();
    // start with a non-executable existing binary so we know the mode was set on replace
    fs::write(dir.path().join("tb"), b"old-binary").unwrap();
    fs::set_permissions(dir.path().join("tb"), fs::Permissions::from_mode(0o600)).unwrap();

    let updater = updater_with_key(dir.path(), pub_pem);
    let result = download_and_save_bin(
        &updater,
        format!("http://127.0.0.1:{bin_port}/bin"),
        format!("http://127.0.0.1:{sig_port}/sig"),
        "tb",
        0o755,
        None,
    );
    bin_handle.join().unwrap();
    sig_handle.join().unwrap();
    assert!(result.is_ok(), "download_and_save_bin failed: {result:?}");

    let target = dir.path().join("tb");
    assert_eq!(fs::read(&target).unwrap(), content);
    let mode = fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    // owner execute bit must be set on the replaced binary
    assert_ne!(mode & 0o100, 0, "replaced binary is not executable");
}

#[test]
fn test_download_and_save_bin_target_never_missing_and_no_temp_leftover() {
    // The atomic temp-file + rename flow must never leave the target absent: after a
    // successful replace both the new target and its `.old` backup exist, and no partial
    // temp file survives. There is no code path that fs::write()s directly onto the target.
    let (pub_pem, key) = test_keypair();
    let content = b"brand-new-binary".to_vec();
    let sig = sign_bytes(&key, &content);
    let (bin_port, bin_handle) = serve_payload(content.clone());
    let (sig_port, sig_handle) = serve_payload(sig);
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("tb"), b"old-binary").unwrap();

    let updater = updater_with_key(dir.path(), pub_pem);
    let result = download_and_save_bin(
        &updater,
        format!("http://127.0.0.1:{bin_port}/bin"),
        format!("http://127.0.0.1:{sig_port}/sig"),
        "tb",
        0o755,
        None,
    );
    bin_handle.join().unwrap();
    sig_handle.join().unwrap();
    assert!(result.is_ok(), "download_and_save_bin failed: {result:?}");

    // target present with new contents, backup present with old contents
    assert_eq!(fs::read(dir.path().join("tb")).unwrap(), content);
    assert_eq!(fs::read(dir.path().join("tb.old")).unwrap(), b"old-binary");
    // no stray temp files from the atomic write remain in the directory
    let leftover: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftover.is_empty(), "temp files left behind: {leftover:?}");
}

#[test]
fn test_download_and_save_bin_download_failure() {
    let dir = tempfile::tempdir().unwrap();
    let result = download_and_save_bin(
        &create_updater(dir.path()),
        "http://127.0.0.1:1/nonexistent".to_string(),
        "http://127.0.0.1:1/nonexistent.sig".to_string(),
        "tb",
        0o755,
        None,
    );
    assert!(result.unwrap_err().to_string().contains("Could not get binary"));
}

#[test]
fn test_download_and_save_bin_invalid_signature_aborts() {
    let (pub_pem, key) = test_keypair();
    let content = b"genuine-binary".to_vec();
    // Sign different bytes so the signature does not match the served binary.
    let sig = sign_bytes(&key, b"some-other-bytes");
    let (bin_port, bin_handle) = serve_payload(content);
    let (sig_port, sig_handle) = serve_payload(sig);
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("tb"), b"old-binary").unwrap();

    let updater = updater_with_key(dir.path(), pub_pem);
    let result = download_and_save_bin(
        &updater,
        format!("http://127.0.0.1:{bin_port}/bin"),
        format!("http://127.0.0.1:{sig_port}/sig"),
        "tb",
        0o755,
        None,
    );
    bin_handle.join().unwrap();
    sig_handle.join().unwrap();

    assert!(result.unwrap_err().to_string().contains("Signature verification failed"));
    // The live binary must be untouched and no .old left behind.
    assert_eq!(fs::read(dir.path().join("tb")).unwrap(), b"old-binary");
    assert!(!dir.path().join("tb.old").exists());
}

#[test]
fn test_download_and_save_bin_with_empty_user_group() {
    let (pub_pem, key) = test_keypair();
    let content = b"binary-with-ownership".to_vec();
    let sig = sign_bytes(&key, &content);
    let (bin_port, bin_handle) = serve_payload(content.clone());
    let (sig_port, sig_handle) = serve_payload(sig);
    let dir = tempfile::tempdir().unwrap();
    let updater = updater_with_key(dir.path(), pub_pem);
    let result = download_and_save_bin(
        &updater,
        format!("http://127.0.0.1:{bin_port}/bin"),
        format!("http://127.0.0.1:{sig_port}/sig"),
        "tb",
        0o755,
        Some(""),
    );
    bin_handle.join().unwrap();
    sig_handle.join().unwrap();
    assert!(result.is_ok(), "download_and_save_bin with ownership failed: {result:?}");
    assert_eq!(fs::read(dir.path().join("tb")).unwrap(), content);
}

#[test]
fn test_swap_all_rolls_back_previously_applied_targets_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), b"old-a").unwrap();
    fs::write(dir.path().join("b"), b"old-b").unwrap();
    let updater = create_updater(dir.path());

    let result = updater.swap_all(vec![
        (b"new-a".to_vec(), "a", 0o755, None),
        (b"new-b".to_vec(), "b", 0o755, Some("ruroco-nonexistent-test-user")),
    ]);

    assert!(result.unwrap_err().to_string().contains("rolled back"));
    assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"old-a", "target a must be rolled back");
    assert_eq!(fs::read(dir.path().join("b")).unwrap(), b"old-b", "target b must be rolled back");
    assert!(!dir.path().join("a.old").exists());
    assert!(!dir.path().join("b.old").exists());
}

#[test]
fn test_swap_all_removes_fresh_targets_with_no_prior_binary_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let updater = create_updater(dir.path());

    let result = updater.swap_all(vec![
        (b"new-a".to_vec(), "a", 0o755, None),
        (b"new-b".to_vec(), "b", 0o755, Some("ruroco-nonexistent-test-user")),
    ]);

    assert!(result.is_err());
    assert!(!dir.path().join("a").exists(), "target a had no prior binary, so it's removed");
    assert!(!dir.path().join("b").exists(), "target b had no prior binary, so it's removed");
}

#[test]
fn test_swap_all_removes_backups_after_a_successful_update() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), b"old-a").unwrap();
    fs::write(dir.path().join("b"), b"old-b").unwrap();
    let updater = create_updater(dir.path());

    updater
        .swap_all(vec![
            (b"new-a".to_vec(), "a", 0o755, None),
            (b"new-b".to_vec(), "b", 0o755, None),
        ])
        .unwrap();

    assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"new-a");
    assert_eq!(fs::read(dir.path().join("b")).unwrap(), b"new-b");
    assert!(!dir.path().join("a.old").exists(), "backup must not survive a successful update");
    assert!(!dir.path().join("b.old").exists(), "backup must not survive a successful update");
}

#[test]
fn test_swap_all_does_not_restore_a_stale_backup_from_an_earlier_update() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), b"current-a").unwrap();
    let updater = create_updater(dir.path());

    // First update succeeds, so it must leave no `a.old` behind for the next one to resurrect.
    updater.swap_all(vec![(b"new-a".to_vec(), "a", 0o755, None)]).unwrap();
    // Second update fails on its only target, which had no backup of its own.
    let result =
        updater.swap_all(vec![(b"newer-a".to_vec(), "a", 0o755, Some("ruroco-nonexistent-user"))]);

    assert!(result.is_err());
    assert_eq!(
        fs::read(dir.path().join("a")).unwrap(),
        b"new-a",
        "rollback must restore this update's binary, not a stale one from the previous update"
    );
}

#[test]
fn test_rollback_bin_reapplies_ownership_to_the_restored_binary() {
    // fs::copy makes the backup owned by the copying process, not by the original owner, so a
    // rollback that just renames it back leaves ruroco-server root-owned and unexecutable by
    // User=ruroco. Non-root can't chown, so assert on the failure surfacing rather than the uid.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), b"old-a").unwrap();
    let updater = create_updater(dir.path());
    updater.save_bin(b"new-a", "a", 0o755, None).unwrap();

    let result = updater.rollback_bin("a", Some("ruroco-nonexistent-user"), true);

    assert!(result.is_err(), "an inapplicable ownership restore must not pass silently");
    assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"old-a", "content is restored first");
}

#[test]
fn test_failed_backup_leaves_the_existing_binary_alone() {
    if nix::unistd::Uid::effective().is_root() {
        return; // root ignores the permission bits that make the backup fail
    }
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a");
    fs::write(&target, b"good").unwrap();
    let updater = create_updater(dir.path());
    // Unreadable target: save_bin fails at the backup step, before touching anything.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();

    let result = updater.swap_all(vec![(b"new".to_vec(), "a", 0o755, None)]);

    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(result.is_err());
    assert!(target.exists(), "a binary the update never touched must not be deleted");
    assert_eq!(fs::read(&target).unwrap(), b"good");
}

#[test]
fn test_failed_backup_does_not_restore_a_backup_from_a_crashed_earlier_update() {
    if nix::unistd::Uid::effective().is_root() {
        return; // root ignores the permission bits that make the backup fail
    }
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a");
    fs::write(&target, b"current").unwrap();
    // A .old only survives a completed run if that run crashed partway.
    fs::write(dir.path().join("a.old"), b"ancient").unwrap();
    let updater = create_updater(dir.path());
    fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();

    let result = updater.swap_all(vec![(b"new".to_vec(), "a", 0o755, None)]);

    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(result.is_err());
    assert_eq!(fs::read(&target).unwrap(), b"current", "must not revive an older binary");
}

#[test]
fn test_rollback_bin_without_owner_restores_content() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), b"old-a").unwrap();
    let updater = create_updater(dir.path());
    updater.save_bin(b"new-a", "a", 0o755, None).unwrap();

    updater.rollback_bin("a", None, true).unwrap();

    assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"old-a");
    assert!(!dir.path().join("a.old").exists(), "the rename consumes the backup");
}

#[test]
fn test_create_no_bin_path_client() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join(".local").join("bin");
    env::set_var("HOME", dir.path());
    let updater = Updater::create(false, None, None, false).unwrap();
    assert_eq!(updater.bin_path, bin_dir);
    assert!(bin_dir.exists());
}

#[test]
fn test_update_no_force_version_matches_skips_network() {
    let dir = tempfile::tempdir().unwrap();
    let current_version = format!("v{}", env!("CARGO_PKG_VERSION"));
    let updater =
        Updater::create(false, Some(current_version), Some(dir.path().to_path_buf()), false)
            .unwrap();
    assert!(updater.update().is_ok());
}

type Files = Vec<(String, Vec<u8>)>;

/// Serves a fake GitHub releases API with a single release that contains `files`.
fn serve_release(tag: &str, files: Files) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let assets: Vec<GithubApiAsset> =
        files.iter().map(|(name, _)| make_asset(name, &format!("{base}/{name}"))).collect();
    let assets = to_json(&assets);
    let api = format!(r#"[{{"tag_name":"{tag}","assets":{assets}}}]"#).into_bytes();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buffer = [0u8; 1024];
            let count = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..count]).to_string();
            let path = request.split(' ').nth(1).unwrap().trim_start_matches('/');
            let body = files.iter().find(|(name, _)| name == path).map_or(&api, |(_, body)| body);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        }
    });
    format!("{base}/releases")
}

fn to_json(assets: &[GithubApiAsset]) -> String {
    let assets: Vec<String> = assets
        .iter()
        .map(|a| {
            format!(
                r#"{{"name":"{}","browser_download_url":"{}"}}"#,
                a.name, a.browser_download_url
            )
        })
        .collect();
    format!("[{}]", assets.join(","))
}

fn asset_name(prefix: &str, tag: &str) -> String {
    format!("{prefix}-{tag}-{}-{}", env::consts::ARCH, env::consts::OS)
}

/// The files the release workflow uploads: binaries, their signatures and signed checksums.
fn release_files(key: &PKey<Private>, tag: &str) -> Files {
    let binaries: Files = ["client", "client-ui"]
        .map(|prefix| (asset_name(prefix, tag), format!("{prefix} {tag}").into_bytes()))
        .to_vec();
    let checksums: String = binaries
        .iter()
        .map(|(name, body)| {
            let checksum: String =
                openssl::sha::sha256(body).iter().map(|b| format!("{b:02x}")).collect();
            format!("{checksum}  {name}\n")
        })
        .collect();
    let mut files = binaries;
    files.push(("SHA256SUMS".to_string(), checksums.into_bytes()));
    let signatures: Files =
        files.iter().map(|(name, body)| (format!("{name}.sig"), sign_bytes(key, body))).collect();
    files.extend(signatures);
    files
}

struct UpdateResult {
    result: anyhow::Result<()>,
    client: Vec<u8>,
    client_ui: Vec<u8>,
}

impl UpdateResult {
    fn assert_rejected(&self, expected: &str) {
        let error = format!("{:#}", self.result.as_ref().unwrap_err());
        assert!(error.contains(expected), "unexpected error: {error}");
        assert_eq!(self.client, b"old-client");
        assert_eq!(self.client_ui, b"old-client-ui");
    }
}

fn update_from(
    public_key_pem: Vec<u8>,
    tag: &str,
    files: Files,
    version: Option<&str>,
) -> UpdateResult {
    use crate::client::update::{CLIENT_BIN_NAME, CLIENT_UI_BIN_NAME};
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(CLIENT_BIN_NAME), b"old-client").unwrap();
    fs::write(dir.path().join(CLIENT_UI_BIN_NAME), b"old-client-ui").unwrap();
    let updater = Updater {
        force: true,
        version: version.map(str::to_string),
        bin_path: dir.path().to_path_buf(),
        server: false,
        public_key_pem,
        releases_url: serve_release(tag, files),
    };
    let result = updater.update();
    UpdateResult {
        result,
        client: fs::read(dir.path().join(CLIENT_BIN_NAME)).unwrap(),
        client_ui: fs::read(dir.path().join(CLIENT_UI_BIN_NAME)).unwrap(),
    }
}

#[test]
fn test_update_installs_a_signed_release() {
    let (pub_pem, key) = test_keypair();
    let update = update_from(pub_pem, "v9.9.9", release_files(&key, "v9.9.9"), None);
    update.result.unwrap();
    assert_eq!(update.client, b"client v9.9.9");
    assert_eq!(update.client_ui, b"client-ui v9.9.9");
}

#[test]
fn test_update_rejects_an_old_release_published_under_a_new_version() {
    let (pub_pem, key) = test_keypair();
    let files = release_files(&key, "v0.16.0")
        .into_iter()
        .map(|(name, body)| (name.replace("v0.16.0", "v99.0.0"), body))
        .collect();
    let update = update_from(pub_pem, "v99.0.0", files, None);
    update.assert_rejected("is not part of the signed release");
}

#[test]
fn test_update_rejects_a_release_without_checksums() {
    let (pub_pem, key) = test_keypair();
    let mut files = release_files(&key, "v99.0.0");
    files.retain(|(name, _)| !name.starts_with("SHA256SUMS"));
    let update = update_from(pub_pem.clone(), "v99.0.0", files.clone(), None);
    update.assert_rejected("Could not find SHA256SUMS");
    let update = update_from(pub_pem, "v99.0.0", files, Some("v99.0.0"));
    update.assert_rejected("Could not find SHA256SUMS");
}

#[test]
fn test_update_rejects_checksums_signed_with_another_key() {
    let (pub_pem, _key) = test_keypair();
    let (_, other_key) = test_keypair();
    let update = update_from(pub_pem, "v9.9.9", release_files(&other_key, "v9.9.9"), None);
    update.assert_rejected("Signature verification failed for SHA256SUMS");
}

#[test]
fn test_update_verifies_all_targets_before_swapping_any() {
    let (pub_pem, key) = test_keypair();
    let mut files = release_files(&key, "v9.9.9");
    let client = files[0].1.clone();
    files[1].1 = client;
    let update = update_from(pub_pem, "v9.9.9", files, None);
    update.assert_rejected("Checksum of client-ui-v9.9.9");
}

#[test]
fn test_update_refuses_implicit_downgrade_even_with_force() {
    let (pub_pem, key) = test_keypair();
    let update = update_from(pub_pem, "v0.0.1", release_files(&key, "v0.0.1"), None);
    update.assert_rejected("Refusing to downgrade");
}

#[test]
fn test_update_to_an_explicit_version_from_before_the_checksums() {
    let (pub_pem, key) = test_keypair();
    let mut files = release_files(&key, "v0.15.1");
    files.retain(|(name, _)| !name.starts_with("SHA256SUMS"));
    let update = update_from(pub_pem, "v0.15.1", files, Some("v0.15.1"));
    update.result.unwrap();
    assert_eq!(update.client, b"client v0.15.1");
}

#[test]
fn test_is_downgrade_older_target() {
    assert_eq!(Updater::is_downgrade("v1.2.3", "v1.2.2"), Some(true));
    assert_eq!(Updater::is_downgrade("v1.2.3", "v1.1.9"), Some(true));
    assert_eq!(Updater::is_downgrade("v1.2.3", "v0.9.9"), Some(true));
}

#[test]
fn test_is_downgrade_equal_or_newer_target() {
    assert_eq!(Updater::is_downgrade("v1.2.3", "v1.2.3"), Some(false));
    assert_eq!(Updater::is_downgrade("v1.2.3", "v1.2.4"), Some(false));
    assert_eq!(Updater::is_downgrade("v1.2.3", "v1.3.0"), Some(false));
    assert_eq!(Updater::is_downgrade("v1.2.3", "v2.0.0"), Some(false));
}

#[test]
fn test_is_downgrade_malformed_tag_returns_none() {
    assert_eq!(Updater::is_downgrade("v1.2.3", "not-a-version"), None);
    assert_eq!(Updater::is_downgrade("not-a-version", "v1.2.3"), None);
    assert_eq!(Updater::is_downgrade("v1.2", "v1.2.3"), None);
}

#[test]
fn test_binary_targets_client_mode() {
    let dir = tempfile::tempdir().unwrap();
    let updater = create_updater(dir.path());
    let targets = updater.binary_targets();
    assert_eq!(targets.len(), 2);
    assert!(targets.iter().any(|(prefix, _, _, _)| *prefix == "client"));
    assert!(targets.iter().any(|(prefix, _, _, _)| *prefix == "client-ui"));
}

#[test]
fn test_binary_targets_server_mode() {
    let dir = tempfile::tempdir().unwrap();
    let updater = Updater::create(false, None, Some(dir.path().to_path_buf()), true).unwrap();
    let targets = updater.binary_targets();
    assert_eq!(targets.len(), 2);
    assert!(targets.iter().any(|(prefix, _, _, owner)| *prefix == "commander" && owner.is_none()));
    assert!(targets
        .iter()
        .any(|(prefix, _, _, owner)| *prefix == "server" && *owner == Some("ruroco")));
}
