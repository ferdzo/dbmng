use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbmng_database::{DbError, SshAuthMethod, SshTunnelConfig};
use russh::client::{self, AuthResult, Config as SshConfig, Handle, Handler};
use russh::keys::key::PrivateKeyWithHashAlg;
use russh::keys::known_hosts::{check_known_hosts, check_known_hosts_path};
use russh::keys::{Error as KeyError, PublicKey, PublicKeyOrCertificate, load_secret_key};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::{CoreError, CoreResult};

const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(3);

struct TunnelClientHandler {
    host: String,
    port: u16,
    known_hosts_path: Option<PathBuf>,
    verify_error: Arc<Mutex<Option<String>>>,
}

fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn verify_server_key(
    host: &str,
    port: u16,
    key: &PublicKey,
    known_hosts_path: Option<&Path>,
) -> Result<(), String> {
    let lookup_host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let result = match known_hosts_path {
        Some(path) => check_known_hosts_path(lookup_host, port, key, path),
        None => check_known_hosts(lookup_host, port, key),
    };
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "SSH host key for '{lookup_host}:{port}' is not in ~/.ssh/known_hosts (add it with 'ssh-keyscan -p {port} {lookup_host} >> ~/.ssh/known_hosts')"
        )),
        Err(KeyError::KeyChanged { line }) => Err(format!(
            "SSH host key verification failed for '{lookup_host}:{port}': server key does not match ~/.ssh/known_hosts line {line}. Possible man-in-the-middle attack or host key rotation; remove the stale entry before reconnecting."
        )),
        Err(KeyError::IO(ref e)) if e.kind() == std::io::ErrorKind::NotFound => Err(format!(
            "SSH host key for '{lookup_host}:{port}' is not in ~/.ssh/known_hosts (add it with 'ssh-keyscan -p {port} {lookup_host} >> ~/.ssh/known_hosts')"
        )),
        Err(e) => Err(format!(
            "SSH host key verification failed for '{lookup_host}:{port}': {e}"
        )),
    }
}

impl Handler for TunnelClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(cert) => {
                PublicKey::new(cert.public_key().clone(), "")
            }
        };
        match verify_server_key(
            &self.host,
            self.port,
            &key,
            self.known_hosts_path.as_deref(),
        ) {
            Ok(()) => {
                if let Ok(mut guard) = self.verify_error.lock() {
                    *guard = None;
                }
                Ok(true)
            }
            Err(msg) => {
                if let Ok(mut guard) = self.verify_error.lock() {
                    *guard = Some(msg);
                }
                Ok(false)
            }
        }
    }
}

/// Active local TCP loopback forwarder backed by a `russh` SSH session.
pub struct ActiveSshTunnel {
    local_port: u16,
    shutdown_tx: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
    ssh_handle: Option<Arc<Handle<TunnelClientHandler>>>,
}

impl ActiveSshTunnel {
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub async fn close(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(ssh_handle) = self.ssh_handle.take() {
            let _ = tokio::time::timeout(
                TEARDOWN_TIMEOUT,
                ssh_handle.disconnect(russh::Disconnect::ByApplication, "", "en"),
            )
            .await;
        }
        if let Some(mut task) = self.task.take() {
            if !task.is_finished() {
                task.abort();
            }
            let _ = tokio::time::timeout(TEARDOWN_TIMEOUT, &mut task).await;
        }
    }
}

impl Drop for ActiveSshTunnel {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(ssh_handle) = self.ssh_handle.take()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(async move {
                let _ = tokio::time::timeout(
                    TEARDOWN_TIMEOUT,
                    ssh_handle.disconnect(russh::Disconnect::ByApplication, "", "en"),
                )
                .await;
            });
        }
    }
}

/// Open an SSH tunnel to `tunnel.host:tunnel.port` and forward `127.0.0.1:<ephemeral>`
/// to `target_host:target_port`.
pub async fn open_ssh_tunnel(
    tunnel: &SshTunnelConfig,
    ssh_secret: Option<&str>,
    target_host: &str,
    target_port: u16,
) -> CoreResult<ActiveSshTunnel> {
    let ssh_host = tunnel.host.trim();
    let ssh_user = tunnel.username.trim();
    if ssh_host.is_empty() || ssh_user.is_empty() {
        return Err(CoreError::InvalidInput(
            "SSH tunnel host and username are required".to_string(),
        ));
    }

    let ssh_cfg = Arc::new(SshConfig {
        inactivity_timeout: Some(Duration::from_secs(300)),
        keepalive_interval: Some(Duration::from_secs(30)),
        ..Default::default()
    });

    let ssh_port = if tunnel.port == 0 { 22 } else { tunnel.port };
    let addr = format_host_port(ssh_host, ssh_port);
    let verify_error = Arc::new(Mutex::new(None));
    let handler = TunnelClientHandler {
        host: ssh_host.to_string(),
        port: ssh_port,
        known_hosts_path: None,
        verify_error: Arc::clone(&verify_error),
    };
    let mut handle = client::connect(ssh_cfg, addr, handler).await.map_err(|e| {
        let detail = verify_error
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
            .unwrap_or_else(|| format!("SSH connect failed: {e}"));
        CoreError::from(DbError::ConnectionFailed(detail))
    })?;

    authenticate_ssh(&mut handle, tunnel, ssh_user, ssh_secret).await?;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let local_port = listener.local_addr()?.port();
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let ssh_handle = Arc::new(handle);
    let forward_ssh = Arc::clone(&ssh_handle);
    let remote_host = target_host.to_string();
    let remote_port = u32::from(target_port);

    let task = tokio::spawn(async move {
        let mut forward_tasks = JoinSet::new();
        loop {
            while forward_tasks.try_join_next().is_some() {}
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    let Ok((mut tcp_stream, peer_addr)) = accept_res else {
                        break;
                    };
                    let ssh = Arc::clone(&forward_ssh);
                    let rhost = remote_host.clone();
                    forward_tasks.spawn(async move {
                        let Ok(channel) = ssh
                            .channel_open_direct_tcpip(
                                rhost,
                                remote_port,
                                peer_addr.ip().to_string(),
                                u32::from(peer_addr.port()),
                            )
                            .await
                        else {
                            return;
                        };
                        let mut ssh_stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut tcp_stream, &mut ssh_stream).await;
                    });
                }
            }
        }
        forward_tasks.abort_all();
    });

    Ok(ActiveSshTunnel {
        local_port,
        shutdown_tx,
        task: Some(task),
        ssh_handle: Some(ssh_handle),
    })
}

async fn authenticate_ssh(
    handle: &mut Handle<TunnelClientHandler>,
    tunnel: &SshTunnelConfig,
    ssh_user: &str,
    ssh_secret: Option<&str>,
) -> CoreResult<()> {
    let auth_res = match tunnel.auth_method {
        SshAuthMethod::Password => {
            let pwd = ssh_secret.unwrap_or("");
            handle
                .authenticate_password(ssh_user, pwd)
                .await
                .map_err(|e| {
                    CoreError::from(DbError::AuthenticationFailed(format!(
                        "SSH password auth failed: {e}"
                    )))
                })?
        }
        SshAuthMethod::KeyFile => {
            let key_path = tunnel
                .key_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::InvalidInput("SSH key file path is required".to_string())
                })?
                .to_string();
            let passphrase = ssh_secret.filter(|s| !s.is_empty()).map(str::to_string);
            let key_path_for_task = key_path.clone();
            let key = tokio::task::spawn_blocking(move || {
                load_secret_key(&key_path_for_task, passphrase.as_deref())
            })
            .await
            .map_err(|e| {
                CoreError::from(DbError::AuthenticationFailed(format!(
                    "SSH private key loader task failed for '{key_path}': {e}"
                )))
            })?
            .map_err(|e| {
                CoreError::from(DbError::AuthenticationFailed(format!(
                    "Failed to load SSH private key '{key_path}': {e}"
                )))
            })?;
            let hash_alg = handle
                .best_supported_rsa_hash()
                .await
                .ok()
                .flatten()
                .flatten();
            handle
                .authenticate_publickey(
                    ssh_user,
                    PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                )
                .await
                .map_err(|e| {
                    CoreError::from(DbError::AuthenticationFailed(format!(
                        "SSH publickey auth failed: {e}"
                    )))
                })?
        }
        SshAuthMethod::Agent => {
            #[cfg(unix)]
            let mut agent = russh::keys::agent::client::AgentClient::connect_env()
                .await
                .map_err(|e| {
                    CoreError::from(DbError::AuthenticationFailed(format!(
                        "Failed to connect to SSH agent: {e}"
                    )))
                })?;
            #[cfg(windows)]
            let mut agent = russh::keys::agent::client::AgentClient::connect_pageant()
                .await
                .map_err(|e| {
                    CoreError::from(DbError::AuthenticationFailed(format!(
                        "Failed to connect to SSH agent (Pageant): {e}"
                    )))
                })?;

            let identities = agent.request_identities().await.map_err(|e| {
                CoreError::from(DbError::AuthenticationFailed(format!(
                    "Failed to list SSH agent identities: {e}"
                )))
            })?;
            let mut authed = AuthResult::Failure {
                remaining_methods: russh::MethodSet::empty(),
                partial_success: false,
            };
            let mut last_err = None;
            for identity in identities {
                match handle
                    .authenticate_publickey_with(
                        ssh_user,
                        identity.public_key().into_owned(),
                        None,
                        &mut agent,
                    )
                    .await
                {
                    Ok(res) if res.success() => {
                        authed = res;
                        last_err = None;
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        last_err = Some(e);
                    }
                }
            }
            if !authed.success()
                && let Some(e) = last_err
            {
                return Err(CoreError::from(DbError::AuthenticationFailed(format!(
                    "SSH agent auth failed: {e}"
                ))));
            }
            authed
        }
    };

    if !auth_res.success() {
        return Err(CoreError::from(DbError::AuthenticationFailed(format!(
            "SSH authentication rejected for user '{ssh_user}'"
        ))));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::parse_public_key_base64;
    use tokio::net::TcpStream;

    const KEY_1_B64: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const KEY_2_B64: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G2sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    struct TempKnownHosts(PathBuf);

    impl TempKnownHosts {
        fn new(contents: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "dbmng-known-hosts-test-{}.tmp",
                uuid::Uuid::new_v4()
            ));
            std::fs::write(&path, contents).expect("write temp known_hosts");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempKnownHosts {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn format_host_port_handles_ipv4_hostname_and_ipv6() {
        assert_eq!(format_host_port("127.0.0.1", 22), "127.0.0.1:22");
        assert_eq!(
            format_host_port("db.example.com", 2222),
            "db.example.com:2222"
        );
        assert_eq!(format_host_port("::1", 22), "[::1]:22");
        assert_eq!(format_host_port("[::1]", 22), "[::1]:22");
        assert_eq!(format_host_port("2001:db8::1", 2222), "[2001:db8::1]:2222");
    }

    #[test]
    fn verify_server_key_accepts_matching_known_host() {
        let key = parse_public_key_base64(KEY_1_B64).expect("parse key 1");
        let kh = TempKnownHosts::new(&format!("[bastion.example]:2222 ssh-ed25519 {KEY_1_B64}\n"));
        assert!(verify_server_key("bastion.example", 2222, &key, Some(kh.path())).is_ok());
    }

    #[test]
    fn verify_server_key_rejects_unknown_host_with_keyscan_hint() {
        let key = parse_public_key_base64(KEY_1_B64).expect("parse key 1");
        let kh = TempKnownHosts::new(&format!("other.example ssh-ed25519 {KEY_1_B64}\n"));
        let err = verify_server_key("unknown.example", 2222, &key, Some(kh.path()))
            .expect_err("unknown host should fail");
        assert!(
            err.contains("unknown.example:2222"),
            "unexpected error: {err}"
        );
        assert!(
            err.contains("ssh-keyscan -p 2222 unknown.example >> ~/.ssh/known_hosts"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn verify_server_key_rejects_changed_key_with_line_number() {
        let recorded_key = KEY_1_B64;
        let presented_key = parse_public_key_base64(KEY_2_B64).expect("parse key 2");
        let kh = TempKnownHosts::new(&format!(
            "other.example ssh-ed25519 {KEY_2_B64}\n\
             [bastion.example]:2222 ssh-ed25519 {recorded_key}\n"
        ));
        let err = verify_server_key("bastion.example", 2222, &presented_key, Some(kh.path()))
            .expect_err("changed key should fail");
        assert!(err.contains("line 2"), "unexpected error: {err}");
        assert!(
            err.contains("bastion.example:2222"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn active_ssh_tunnel_drop_shuts_down_listener() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let local_port = listener.local_addr().expect("local addr").port();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    res = listener.accept() => {
                        if res.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let tunnel = ActiveSshTunnel {
            local_port,
            shutdown_tx,
            task: Some(task),
            ssh_handle: None,
        };

        // Listener is live while tunnel is active.
        assert!(TcpStream::connect(("127.0.0.1", local_port)).await.is_ok());

        drop(tunnel);

        // Give the aborted task a moment to release the socket.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            TcpStream::connect(("127.0.0.1", local_port)).await.is_err(),
            "listener should be closed after ActiveSshTunnel is dropped"
        );
    }
}
