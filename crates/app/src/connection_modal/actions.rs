use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, ProviderDescriptor, SshAuthMethod,
    SshTunnelConfig, TlsConfig, TlsMode,
};
use gpui_kit::*;

use super::{ConnectionModal, ConnectionModalEvent, FormTab, ProviderDraft};

pub(super) fn cycle_index(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, forward) {
        (None, true) => 0,
        (None, false) => len - 1,
        (Some(idx), true) => (idx + 1) % len,
        (Some(0), false) => len - 1,
        (Some(idx), false) => idx - 1,
    })
}

pub(super) fn provider_matches_query(prov: &ProviderDescriptor, query: &str) -> bool {
    query.is_empty()
        || prov.display_name.to_ascii_lowercase().contains(query)
        || prov.description.to_ascii_lowercase().contains(query)
        || prov.aliases.iter().any(|a| a.contains(query))
}

struct ConnectionFormValues {
    engine: DatabaseEngine,
    editing_id: Option<uuid::Uuid>,
    name: String,
    host: String,
    port: String,
    database: String,
    username: String,
    password: String,
    group: String,
    environment: Option<String>,
    read_only: bool,
    tls_mode: TlsMode,
    ca_cert: String,
    client_cert_path: Option<String>,
    client_key_path: Option<String>,
    ssh_enabled: bool,
    ssh_host: String,
    ssh_port: String,
    ssh_user: String,
    ssh_auth_method: SshAuthMethod,
    ssh_key_path: String,
    ssh_secret: String,
}

fn assemble_connection_config(
    v: ConnectionFormValues,
) -> (ConnectionConfig, ConnectionCredentials) {
    let port = v
        .port
        .parse::<u16>()
        .unwrap_or_else(|_| v.engine.default_port());
    let is_file = v.engine.is_file_based();
    let mut cfg = ConnectionConfig::new(
        if v.name.trim().is_empty() {
            if is_file {
                format!("Local {}", v.engine.display_name())
            } else {
                format!("{}@{}", v.engine.display_name(), v.host)
            }
        } else {
            v.name.trim().to_string()
        },
        v.engine,
        if is_file {
            String::new()
        } else if v.host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            v.host.trim().to_string()
        },
        if is_file { 0 } else { port },
        if is_file {
            String::new()
        } else {
            v.username.trim().to_string()
        },
        if v.database.trim().is_empty() {
            if is_file {
                Some(":memory:".to_string())
            } else {
                None
            }
        } else {
            Some(v.database.trim().to_string())
        },
    );
    if let Some(id) = v.editing_id {
        cfg.id = id;
    }
    let group_val = v.group.trim().to_string();
    cfg.group = (!group_val.is_empty()).then_some(group_val);
    cfg.environment = v.environment;
    cfg.read_only = v.read_only;
    cfg.tls = TlsConfig {
        mode: v.tls_mode,
        ca_cert_path: (!v.ca_cert.trim().is_empty()).then(|| v.ca_cert.trim().to_string()),
        client_cert_path: v.client_cert_path,
        client_key_path: v.client_key_path,
    };

    let ssh_host = v.ssh_host.trim().to_string();
    let ssh_port = v.ssh_port.parse::<u16>().unwrap_or(22);
    let ssh_user = v.ssh_user.trim().to_string();
    let ssh_key = v.ssh_key_path.trim().to_string();

    if !is_file && (v.ssh_enabled || !ssh_host.is_empty()) {
        cfg.ssh_tunnel = Some(SshTunnelConfig {
            enabled: v.ssh_enabled,
            host: ssh_host,
            port: ssh_port,
            username: ssh_user,
            auth_method: v.ssh_auth_method,
            key_path: (!ssh_key.is_empty()).then_some(ssh_key),
        });
    } else {
        cfg.ssh_tunnel = None;
    }

    let creds = ConnectionCredentials {
        password: (!v.password.is_empty()).then_some(v.password),
        ssh_secret: (!v.ssh_secret.is_empty()).then_some(v.ssh_secret),
    };
    (cfg, creds)
}

fn next_ssh_auth(current: SshAuthMethod) -> SshAuthMethod {
    match current {
        SshAuthMethod::Agent => SshAuthMethod::KeyFile,
        SshAuthMethod::KeyFile => SshAuthMethod::Password,
        SshAuthMethod::Password => SshAuthMethod::Agent,
    }
}

fn next_tls_mode(current: TlsMode) -> TlsMode {
    match current {
        TlsMode::Disable => TlsMode::Prefer,
        TlsMode::Prefer => TlsMode::Require,
        TlsMode::Require => TlsMode::VerifyCa,
        TlsMode::VerifyCa => TlsMode::VerifyFull,
        TlsMode::VerifyFull => TlsMode::Disable,
    }
}

fn auto_sqlite_name(current_name: &str, path: &std::path::Path) -> Option<String> {
    let trimmed = current_name.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("New SQLite")
        || trimmed.eq_ignore_ascii_case("SQLite")
    {
        return path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    None
}

impl ConnectionModal {
    pub(super) fn select_engine(
        &mut self,
        next: DatabaseEngine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.engine == next || self.testing {
            return;
        }
        // Save current non-secret draft for the previous provider
        let current_draft = ProviderDraft {
            name: self.name_input.read(cx).value().to_string(),
            host: self.host_input.read(cx).value().to_string(),
            port: self.port_input.read(cx).value().to_string(),
            database: self.database_input.read(cx).value().to_string(),
            username: self.username_input.read(cx).value().to_string(),
            tls_mode: self.tls_mode,
            read_only: self.read_only,
            ca_cert: self.ca_cert_input.read(cx).value().to_string(),
        };
        self.drafts.insert(self.engine, current_draft);

        self.engine = next;
        let desc = self.descriptor();
        let is_file = desc.as_ref().map(|d| d.is_file_based).unwrap_or(false);
        let next_draft = self
            .drafts
            .get(&next)
            .cloned()
            .unwrap_or_else(|| ProviderDraft {
                name: format!(
                    "Local {}",
                    desc.as_ref()
                        .map(|d| d.display_name)
                        .unwrap_or(next.display_name())
                ),
                host: if is_file {
                    String::new()
                } else {
                    "127.0.0.1".into()
                },
                port: desc
                    .as_ref()
                    .map(|d| d.default_port)
                    .unwrap_or_else(|| next.default_port())
                    .to_string(),
                database: if is_file {
                    ":memory:".into()
                } else {
                    String::new()
                },
                username: desc
                    .as_ref()
                    .map(|d| d.default_username)
                    .unwrap_or("")
                    .into(),
                tls_mode: if is_file {
                    TlsMode::Disable
                } else {
                    TlsMode::Prefer
                },
                read_only: false,
                ca_cert: String::new(),
            });

        if is_file {
            self.form_tab = FormTab::General;
        }

        self.name_input
            .update(cx, |s, cx| s.set_value(next_draft.name, window, cx));
        self.host_input
            .update(cx, |s, cx| s.set_value(next_draft.host, window, cx));
        self.port_input
            .update(cx, |s, cx| s.set_value(next_draft.port, window, cx));
        self.database_input
            .update(cx, |s, cx| s.set_value(next_draft.database, window, cx));
        self.username_input
            .update(cx, |s, cx| s.set_value(next_draft.username, window, cx));
        // Never copy passwords across providers (Graphite v0.2.0 security rule)
        self.password_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.ca_cert_input
            .update(cx, |s, cx| s.set_value(next_draft.ca_cert, window, cx));
        self.tls_mode = next_draft.tls_mode;
        self.read_only = next_draft.read_only;
        self.test_status = None;
        self.detected_databases.clear();
        cx.notify();
    }

    pub(super) fn build_config(&self, cx: &App) -> (ConnectionConfig, ConnectionCredentials) {
        assemble_connection_config(ConnectionFormValues {
            engine: self.engine,
            editing_id: self.editing_id,
            name: self.name_input.read(cx).value().to_string(),
            host: self.host_input.read(cx).value().to_string(),
            port: self.port_input.read(cx).value().to_string(),
            database: self.database_input.read(cx).value().to_string(),
            username: self.username_input.read(cx).value().to_string(),
            password: self.password_input.read(cx).value().to_string(),
            group: self.group_input.read(cx).value().to_string(),
            environment: self.environment.clone(),
            read_only: self.read_only,
            tls_mode: self.tls_mode,
            ca_cert: self.ca_cert_input.read(cx).value().to_string(),
            client_cert_path: self.client_cert_path.clone(),
            client_key_path: self.client_key_path.clone(),
            ssh_enabled: self.ssh_enabled,
            ssh_host: self.ssh_host_input.read(cx).value().to_string(),
            ssh_port: self.ssh_port_input.read(cx).value().to_string(),
            ssh_user: self.ssh_user_input.read(cx).value().to_string(),
            ssh_auth_method: self.ssh_auth_method,
            ssh_key_path: self.ssh_key_path_input.read(cx).value().to_string(),
            ssh_secret: self.ssh_secret_input.read(cx).value().to_string(),
        })
    }

    pub(super) fn cycle_ssh_auth(&mut self, cx: &mut Context<Self>) {
        self.ssh_auth_method = next_ssh_auth(self.ssh_auth_method);
        cx.notify();
    }

    pub(super) fn cycle_tls(&mut self, cx: &mut Context<Self>) {
        self.tls_mode = next_tls_mode(self.tls_mode);
        cx.notify();
    }

    pub(super) fn apply_sqlite_path(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path_str = path.to_string_lossy().into_owned();
        self.database_input
            .update(cx, |s, cx| s.set_value(path_str, window, cx));

        // Auto-fill the connection name from the file stem if still empty or default.
        let current_name = self.name_input.read(cx).value().to_string();
        if let Some(stem) = auto_sqlite_name(&current_name, &path) {
            self.name_input
                .update(cx, |s, cx| s.set_value(stem, window, cx));
        }
        self.test_status = None;
        cx.notify();
    }

    pub(super) fn browse_sqlite_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select SQLite Database".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |modal, window, cx| {
                modal.apply_sqlite_path(path, window, cx);
            });
        })
        .detach();
    }

    pub(super) fn create_sqlite_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.database_input.read(cx).value().trim().to_string();
        let initial_dir = std::path::Path::new(&current)
            .parent()
            .filter(|p| p.is_dir())
            .map(|p| p.to_path_buf())
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&initial_dir, Some("database.sqlite"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |modal, window, cx| {
                modal.apply_sqlite_path(path, window, cx);
            });
        })
        .detach();
    }

    pub(super) fn test_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (cfg, creds) = self.build_config(cx);
        self.testing = true;
        self.test_status = None;
        self.detected_databases.clear();
        cx.notify();

        let rx = self.runtime.spawn_test_connection(cfg, creds);
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |modal, window, cx| {
                modal.testing = false;
                match result {
                    Ok(Ok((version, databases))) => {
                        let current_db = modal.database_input.read(cx).value().trim().to_string();
                        if current_db.is_empty() && !databases.is_empty() {
                            // Prefer the first user database over maintenance/system databases.
                            let picked = databases
                                .iter()
                                .find(|d| {
                                    !matches!(
                                        d.as_str(),
                                        "postgres"
                                            | "template0"
                                            | "template1"
                                            | "information_schema"
                                            | "mysql"
                                            | "performance_schema"
                                            | "sys"
                                    )
                                })
                                .or_else(|| databases.first())
                                .cloned();
                            if let Some(db) = picked {
                                modal
                                    .database_input
                                    .update(cx, |s, cx| s.set_value(db, window, cx));
                            }
                        }
                        modal.detected_databases = databases;
                        modal.test_status = Some(Ok(format!("Connected: {version}")));
                    }
                    Ok(Err(e)) => {
                        modal.test_status = Some(Err(e.to_string()));
                    }
                    Err(_) => {
                        modal.test_status = Some(Err("Connection test task cancelled".into()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn visible_providers(&self) -> Vec<ProviderDescriptor> {
        let query = self.search_query.trim().to_ascii_lowercase();
        self.runtime
            .registry
            .descriptors()
            .into_iter()
            .filter(|prov| provider_matches_query(prov, &query))
            .collect()
    }

    pub(super) fn step_provider(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let providers = self.visible_providers();
        if providers.is_empty() {
            return;
        }
        let current = providers.iter().position(|p| p.engine == self.engine);
        if let Some(next_idx) = cycle_index(current, providers.len(), forward) {
            self.select_engine(providers[next_idx].engine, window, cx);
        }
    }

    pub(super) fn save(&mut self, connect_immediately: bool, cx: &mut Context<Self>) {
        if self.testing {
            return;
        }
        let (config, creds) = self.build_config(cx);
        cx.emit(ConnectionModalEvent::Saved {
            config,
            password: creds.password,
            ssh_secret: creds.ssh_secret,
            connect_immediately,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ConnectionFormValues, assemble_connection_config, auto_sqlite_name, cycle_index,
        next_ssh_auth, next_tls_mode, provider_matches_query,
    };
    use dbmng_database::{
        DatabaseCapabilities, DatabaseEngine, ProviderDescriptor, SshAuthMethod, TlsMode,
    };

    fn sample_descriptor(
        engine: DatabaseEngine,
        display_name: &'static str,
        description: &'static str,
        aliases: &'static [&'static str],
    ) -> ProviderDescriptor {
        ProviderDescriptor {
            engine,
            display_name,
            description,
            aliases,
            default_port: 5432,
            default_username: "user",
            is_file_based: false,
            icon_asset: "",
            brand_color_hex: 0,
            capabilities: DatabaseCapabilities::postgres(),
        }
    }

    #[test]
    fn cycle_index_handles_empty_and_single() {
        assert_eq!(cycle_index(None, 0, true), None);
        assert_eq!(cycle_index(Some(0), 0, false), None);
        assert_eq!(cycle_index(None, 1, true), Some(0));
        assert_eq!(cycle_index(None, 1, false), Some(0));
        assert_eq!(cycle_index(Some(0), 1, true), Some(0));
        assert_eq!(cycle_index(Some(0), 1, false), Some(0));
    }

    #[test]
    fn cycle_index_wraps_forward_and_backward() {
        assert_eq!(cycle_index(None, 3, true), Some(0));
        assert_eq!(cycle_index(None, 3, false), Some(2));
        assert_eq!(cycle_index(Some(0), 3, true), Some(1));
        assert_eq!(cycle_index(Some(2), 3, true), Some(0));
        assert_eq!(cycle_index(Some(0), 3, false), Some(2));
        assert_eq!(cycle_index(Some(2), 3, false), Some(1));
    }

    #[test]
    fn provider_matches_query_checks_name_description_and_aliases() {
        let desc = sample_descriptor(
            DatabaseEngine::Postgres,
            "PostgreSQL",
            "Relational database server",
            &["pg", "psql"],
        );
        assert!(provider_matches_query(&desc, ""));
        assert!(provider_matches_query(&desc, "postgres"));
        assert!(provider_matches_query(&desc, "relational"));
        assert!(provider_matches_query(&desc, "psql"));
        assert!(!provider_matches_query(&desc, "redis"));
    }

    #[test]
    fn assemble_connection_config_handles_sqlite_and_network_defaults() {
        let (sqlite_cfg, sqlite_creds) = assemble_connection_config(ConnectionFormValues {
            engine: DatabaseEngine::Sqlite,
            editing_id: None,
            name: "  ".into(),
            host: "ignored.local".into(),
            port: "9999".into(),
            database: "".into(),
            username: "ignored".into(),
            password: "".into(),
            group: " local ".into(),
            environment: Some("dev".into()),
            read_only: true,
            tls_mode: TlsMode::Disable,
            ca_cert: "".into(),
            client_cert_path: None,
            client_key_path: None,
            ssh_enabled: true,
            ssh_host: "bastion.example.com".into(),
            ssh_port: "2222".into(),
            ssh_user: "ops".into(),
            ssh_auth_method: SshAuthMethod::KeyFile,
            ssh_key_path: "/tmp/id_ed25519".into(),
            ssh_secret: "".into(),
        });
        assert_eq!(sqlite_cfg.name, "Local SQLite");
        assert_eq!(sqlite_cfg.host, "");
        assert_eq!(sqlite_cfg.port, 0);
        assert_eq!(sqlite_cfg.username, "");
        assert_eq!(sqlite_cfg.database.as_deref(), Some(":memory:"));
        assert_eq!(sqlite_cfg.group.as_deref(), Some("local"));
        assert!(sqlite_cfg.read_only);
        assert!(sqlite_cfg.ssh_tunnel.is_none());
        assert_eq!(sqlite_creds.password, None);
        assert_eq!(sqlite_creds.ssh_secret, None);

        let fixed_id = uuid::Uuid::new_v4();
        let (pg_cfg, pg_creds) = assemble_connection_config(ConnectionFormValues {
            engine: DatabaseEngine::Postgres,
            editing_id: Some(fixed_id),
            name: "Prod PG".into(),
            host: "  ".into(),
            port: "not-a-port".into(),
            database: "analytics".into(),
            username: " reader ".into(),
            password: "pw".into(),
            group: "  ".into(),
            environment: Some("prod".into()),
            read_only: false,
            tls_mode: TlsMode::VerifyFull,
            ca_cert: " /etc/ca.pem ".into(),
            client_cert_path: Some("/etc/client.pem".into()),
            client_key_path: Some("/etc/client.key".into()),
            ssh_enabled: false,
            ssh_host: "bastion.internal".into(),
            ssh_port: "bad".into(),
            ssh_user: " ops ".into(),
            ssh_auth_method: SshAuthMethod::Password,
            ssh_key_path: "".into(),
            ssh_secret: "ssh-pw".into(),
        });
        assert_eq!(pg_cfg.id, fixed_id);
        assert_eq!(pg_cfg.host, "127.0.0.1");
        assert_eq!(pg_cfg.port, DatabaseEngine::Postgres.default_port());
        assert_eq!(pg_cfg.username, "reader");
        assert_eq!(pg_cfg.database.as_deref(), Some("analytics"));
        assert_eq!(pg_cfg.group, None);
        assert_eq!(pg_cfg.tls.mode, TlsMode::VerifyFull);
        assert_eq!(pg_cfg.tls.ca_cert_path.as_deref(), Some("/etc/ca.pem"));
        let ssh = pg_cfg
            .ssh_tunnel
            .expect("ssh tunnel retained when host set");
        assert!(!ssh.enabled);
        assert_eq!(ssh.host, "bastion.internal");
        assert_eq!(ssh.port, 22);
        assert_eq!(ssh.username, "ops");
        assert_eq!(ssh.key_path, None);
        assert_eq!(pg_creds.password.as_deref(), Some("pw"));
        assert_eq!(pg_creds.ssh_secret.as_deref(), Some("ssh-pw"));
    }

    #[test]
    fn cycle_helpers_and_auto_sqlite_name() {
        let mut tls = TlsMode::Disable;
        let seen_tls = (0..5)
            .map(|_| {
                tls = next_tls_mode(tls);
                tls
            })
            .collect::<Vec<_>>();
        assert_eq!(
            seen_tls,
            vec![
                TlsMode::Prefer,
                TlsMode::Require,
                TlsMode::VerifyCa,
                TlsMode::VerifyFull,
                TlsMode::Disable,
            ]
        );

        let mut auth = SshAuthMethod::Agent;
        let seen_auth = (0..3)
            .map(|_| {
                auth = next_ssh_auth(auth);
                auth
            })
            .collect::<Vec<_>>();
        assert_eq!(
            seen_auth,
            vec![
                SshAuthMethod::KeyFile,
                SshAuthMethod::Password,
                SshAuthMethod::Agent,
            ]
        );

        let path = std::path::Path::new("/tmp/analytics_cache.sqlite");
        assert_eq!(
            auto_sqlite_name("", path).as_deref(),
            Some("analytics_cache")
        );
        assert_eq!(
            auto_sqlite_name("new sqlite", path).as_deref(),
            Some("analytics_cache")
        );
        assert_eq!(
            auto_sqlite_name("SQLite", path).as_deref(),
            Some("analytics_cache")
        );
        assert_eq!(auto_sqlite_name("My Custom Name", path), None);
    }
}
