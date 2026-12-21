use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, SshAuthMethod, SshTunnelConfig,
    TlsConfig, TlsMode,
};
use gpui_kit::*;

use super::{ConnectionModal, ConnectionModalEvent, FormTab, ProviderDraft};

impl ConnectionModal {
    pub(super) fn select_engine(&mut self, next: DatabaseEngine, window: &mut Window, cx: &mut Context<Self>) {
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
        let name = self.name_input.read(cx).value().to_string();
        let host = self.host_input.read(cx).value().to_string();
        let port = self
            .port_input
            .read(cx)
            .value()
            .parse::<u16>()
            .unwrap_or_else(|_| self.engine.default_port());
        let db = self.database_input.read(cx).value().to_string();
        let username = self.username_input.read(cx).value().to_string();
        let password = self.password_input.read(cx).value().to_string();
        let ca_cert = self.ca_cert_input.read(cx).value().to_string();

        let is_file = self.engine.is_file_based();
        let mut cfg = ConnectionConfig::new(
            if name.trim().is_empty() {
                if is_file {
                    format!("Local {}", self.engine.display_name())
                } else {
                    format!("{}@{host}", self.engine.display_name())
                }
            } else {
                name.trim().to_string()
            },
            self.engine,
            if is_file {
                String::new()
            } else if host.trim().is_empty() {
                "127.0.0.1".to_string()
            } else {
                host.trim().to_string()
            },
            if is_file { 0 } else { port },
            if is_file {
                String::new()
            } else {
                username.trim().to_string()
            },
            if db.trim().is_empty() {
                if is_file {
                    Some(":memory:".to_string())
                } else {
                    None
                }
            } else {
                Some(db.trim().to_string())
            },
        );
        if let Some(id) = self.editing_id {
            cfg.id = id;
        }
        let group_val = self.group_input.read(cx).value().trim().to_string();
        cfg.group = (!group_val.is_empty()).then_some(group_val);
        cfg.environment = self.environment.clone();
        cfg.read_only = self.read_only;
        cfg.tls = TlsConfig {
            mode: self.tls_mode,
            ca_cert_path: if ca_cert.trim().is_empty() {
                None
            } else {
                Some(ca_cert.trim().to_string())
            },
            client_cert_path: self.client_cert_path.clone(),
            client_key_path: self.client_key_path.clone(),
        };

        let ssh_host = self.ssh_host_input.read(cx).value().trim().to_string();
        let ssh_port = self
            .ssh_port_input
            .read(cx)
            .value()
            .parse::<u16>()
            .unwrap_or(22);
        let ssh_user = self.ssh_user_input.read(cx).value().trim().to_string();
        let ssh_key = self.ssh_key_path_input.read(cx).value().trim().to_string();
        let ssh_secret = self.ssh_secret_input.read(cx).value().to_string();

        if !is_file && (self.ssh_enabled || !ssh_host.is_empty()) {
            cfg.ssh_tunnel = Some(SshTunnelConfig {
                enabled: self.ssh_enabled,
                host: ssh_host,
                port: ssh_port,
                username: ssh_user,
                auth_method: self.ssh_auth_method,
                key_path: (!ssh_key.is_empty()).then_some(ssh_key),
            });
        } else {
            cfg.ssh_tunnel = None;
        }

        let creds = ConnectionCredentials {
            password: if password.is_empty() {
                None
            } else {
                Some(password)
            },
            ssh_secret: if ssh_secret.is_empty() {
                None
            } else {
                Some(ssh_secret)
            },
        };
        (cfg, creds)
    }

    pub(super) fn cycle_ssh_auth(&mut self, cx: &mut Context<Self>) {
        self.ssh_auth_method = match self.ssh_auth_method {
            SshAuthMethod::Agent => SshAuthMethod::KeyFile,
            SshAuthMethod::KeyFile => SshAuthMethod::Password,
            SshAuthMethod::Password => SshAuthMethod::Agent,
        };
        cx.notify();
    }

    pub(super) fn cycle_tls(&mut self, cx: &mut Context<Self>) {
        self.tls_mode = match self.tls_mode {
            TlsMode::Disable => TlsMode::Prefer,
            TlsMode::Prefer => TlsMode::Require,
            TlsMode::Require => TlsMode::VerifyCa,
            TlsMode::VerifyCa => TlsMode::VerifyFull,
            TlsMode::VerifyFull => TlsMode::Disable,
        };
        cx.notify();
    }

    pub(super) fn apply_sqlite_path(&mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path_str = path.to_string_lossy().into_owned();
        self.database_input
            .update(cx, |s, cx| s.set_value(path_str, window, cx));

        // Auto-fill the connection name from the file stem if still empty or default.
        let current_name = self.name_input.read(cx).value().trim().to_string();
        if (current_name.is_empty()
            || current_name.eq_ignore_ascii_case("New SQLite")
            || current_name.eq_ignore_ascii_case("SQLite"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && !stem.is_empty()
            {
                self.name_input
                    .update(cx, |s, cx| s.set_value(stem.to_string(), window, cx));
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

