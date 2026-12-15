use std::sync::Arc;
use std::time::Duration;

use dbmng_database::{DbError, SshAuthMethod, SshTunnelConfig};
use russh::client::{self, AuthResult, Config as SshConfig, Handle, Handler};
use russh::keys::{load_secret_key, PublicKeyOrCertificate};
use russh::keys::key::PrivateKeyWithHashAlg;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{CoreError, CoreResult};

struct TunnelClientHandler;

impl Handler for TunnelClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// Active local TCP loopback forwarder backed by a `russh` SSH session.
pub struct ActiveSshTunnel {
    local_port: u16,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
    ssh_handle: Arc<Handle<TunnelClientHandler>>,
}

impl ActiveSshTunnel {
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub async fn close(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self
            .ssh_handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        self.task.abort();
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

    let addr = format!("{ssh_host}:{}", if tunnel.port == 0 { 22 } else { tunnel.port });
    let mut handle = client::connect(ssh_cfg, addr, TunnelClientHandler)
        .await
        .map_err(|e| {
            CoreError::from(DbError::ConnectionFailed(format!(
                "SSH connect failed: {e}"
            )))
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
        loop {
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
                    tokio::spawn(async move {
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
    });

    Ok(ActiveSshTunnel {
        local_port,
        shutdown_tx,
        task,
        ssh_handle,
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
                })?;
            let passphrase = ssh_secret.filter(|s| !s.is_empty());
            let key = load_secret_key(key_path, passphrase).map_err(|e| {
                CoreError::from(DbError::AuthenticationFailed(format!(
                    "Failed to load SSH private key '{key_path}': {e}"
                )))
            })?;
            let hash_alg = handle.best_supported_rsa_hash().await.ok().flatten().flatten();
            handle
                .authenticate_publickey(ssh_user, PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg))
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
            for identity in identities {
                let res = handle
                    .authenticate_publickey_with(
                        ssh_user,
                        identity.public_key().into_owned(),
                        None,
                        &mut agent,
                    )
                    .await
                    .map_err(|e| {
                        CoreError::from(DbError::AuthenticationFailed(format!(
                            "SSH agent auth failed: {e}"
                        )))
                    })?;
                if res.success() {
                    authed = res;
                    break;
                }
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
