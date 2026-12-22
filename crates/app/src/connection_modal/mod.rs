mod actions;
mod form_fields;
mod render;

use std::collections::HashMap;
use std::sync::Arc;

use dbmng_database::{
    ConnectionConfig, DatabaseEngine, ProviderDescriptor, SshAuthMethod, TlsMode,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use uuid::Uuid;

use crate::runtime::AppRuntime;
use crate::theme::GraphitePalette;

/// Event emitted when the connection dialog saves or closes.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum ConnectionModalEvent {
    Saved {
        config: ConnectionConfig,
        password: Option<String>,
        ssh_secret: Option<String>,
        connect_immediately: bool,
    },
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FormTab {
    General,
    Tls,
    Ssh,
}

#[derive(Debug, Clone)]
pub(super) struct ProviderDraft {
    name: String,
    host: String,
    port: String,
    database: String,
    username: String,
    tls_mode: TlsMode,
    read_only: bool,
    ca_cert: String,
}

pub struct ConnectionModal {
    pub(super) editing_id: Option<Uuid>,
    pub(super) engine: DatabaseEngine,
    pub(super) form_tab: FormTab,
    pub(super) tls_mode: TlsMode,
    pub(super) client_cert_path: Option<String>,
    pub(super) client_key_path: Option<String>,
    pub(super) read_only: bool,
    pub(super) environment: Option<String>,
    pub(super) ssh_enabled: bool,
    pub(super) ssh_auth_method: SshAuthMethod,
    pub(super) palette: GraphitePalette,
    pub(super) drafts: HashMap<DatabaseEngine, ProviderDraft>,
    pub(super) focus_handle: FocusHandle,

    pub(super) search_input: Entity<InputState>,
    pub(super) search_query: String,
    pub(super) name_input: Entity<InputState>,
    pub(super) group_input: Entity<InputState>,
    pub(super) host_input: Entity<InputState>,
    pub(super) port_input: Entity<InputState>,
    pub(super) database_input: Entity<InputState>,
    pub(super) username_input: Entity<InputState>,
    pub(super) password_input: Entity<InputState>,
    pub(super) ca_cert_input: Entity<InputState>,
    pub(super) ssh_host_input: Entity<InputState>,
    pub(super) ssh_port_input: Entity<InputState>,
    pub(super) ssh_user_input: Entity<InputState>,
    pub(super) ssh_key_path_input: Entity<InputState>,
    pub(super) ssh_secret_input: Entity<InputState>,

    pub(super) test_status: Option<Result<String, String>>,
    pub(super) detected_databases: Vec<String>,
    pub(super) testing: bool,
    pub(super) runtime: Arc<AppRuntime>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ConnectionModalEvent> for ConnectionModal {}

impl Focusable for ConnectionModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ConnectionModal {
    pub fn new(
        existing: Option<(ConnectionConfig, Option<String>, Option<String>)>,
        palette: GraphitePalette,
        runtime: Arc<AppRuntime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let existing_ssh = existing
            .as_ref()
            .and_then(|(cfg, _, _)| cfg.ssh_tunnel.clone());
        let existing_ssh_secret = existing
            .as_ref()
            .and_then(|(_, _, s)| s.clone())
            .unwrap_or_default();

        let (
            editing_id,
            engine,
            tls_mode,
            client_cert_path,
            client_key_path,
            read_only,
            environment,
            group,
            name,
            host,
            port,
            database,
            user,
            pwd,
            ca,
        ) = if let Some((cfg, pwd, _)) = existing {
            (
                Some(cfg.id),
                cfg.engine,
                cfg.tls.mode,
                cfg.tls.client_cert_path,
                cfg.tls.client_key_path,
                cfg.read_only,
                cfg.environment,
                cfg.group.unwrap_or_default(),
                cfg.name,
                cfg.host,
                cfg.port.to_string(),
                cfg.database.unwrap_or_default(),
                cfg.username,
                pwd.unwrap_or_default(),
                cfg.tls.ca_cert_path.unwrap_or_default(),
            )
        } else if let Some(default_desc) = runtime.registry.descriptors().into_iter().next() {
            (
                None,
                default_desc.engine,
                TlsMode::Prefer,
                None,
                None,
                false,
                None,
                String::new(),
                format!("Local {}", default_desc.display_name),
                "127.0.0.1".to_string(),
                default_desc.default_port.to_string(),
                String::new(),
                default_desc.default_username.to_string(),
                String::new(),
                String::new(),
            )
        } else {
            (
                None,
                DatabaseEngine::Postgres,
                TlsMode::Prefer,
                None,
                None,
                false,
                None,
                String::new(),
                "Local PostgreSQL".to_string(),
                "127.0.0.1".to_string(),
                "5432".to_string(),
                String::new(),
                "postgres".to_string(),
                String::new(),
                String::new(),
            )
        };

        let make_input = |val: String,
                          placeholder: &'static str,
                          masked: bool,
                          window: &mut Window,
                          cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(val);
                if masked {
                    state = state.masked(true);
                }
                state
            })
        };

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search database engines..."));
        let sub_search = cx.subscribe(&search_input, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });

        let ssh_enabled = existing_ssh.as_ref().is_some_and(|s| s.enabled);
        let ssh_auth_method = existing_ssh
            .as_ref()
            .map(|s| s.auth_method)
            .unwrap_or(SshAuthMethod::Agent);
        let ssh_host = existing_ssh
            .as_ref()
            .map(|s| s.host.clone())
            .unwrap_or_default();
        let ssh_port = existing_ssh
            .as_ref()
            .map(|s| s.port.to_string())
            .unwrap_or_else(|| "22".to_string());
        let ssh_user = existing_ssh
            .as_ref()
            .map(|s| s.username.clone())
            .unwrap_or_default();
        let ssh_key_path = existing_ssh
            .as_ref()
            .and_then(|s| s.key_path.clone())
            .unwrap_or_default();

        Self {
            editing_id,
            engine,
            form_tab: FormTab::General,
            tls_mode,
            client_cert_path,
            client_key_path,
            read_only,
            environment,
            ssh_enabled,
            ssh_auth_method,
            palette,
            drafts: HashMap::new(),
            focus_handle: cx.focus_handle(),
            search_input,
            search_query: String::new(),
            name_input: make_input(name, "Connection name", false, window, cx),
            group_input: make_input(group, "Optional folder / group", false, window, cx),
            host_input: make_input(host, "127.0.0.1", false, window, cx),
            port_input: make_input(port, "5432", false, window, cx),
            database_input: make_input(database, "Optional", false, window, cx),
            username_input: make_input(user, "Username", false, window, cx),
            password_input: make_input(pwd, "Password", true, window, cx),
            ca_cert_input: make_input(ca, "Optional CA certificate PEM path", false, window, cx),
            ssh_host_input: make_input(ssh_host, "bastion.example.com", false, window, cx),
            ssh_port_input: make_input(ssh_port, "22", false, window, cx),
            ssh_user_input: make_input(ssh_user, "ubuntu", false, window, cx),
            ssh_key_path_input: make_input(
                ssh_key_path,
                "~/.ssh/id_ed25519",
                false,
                window,
                cx,
            ),
            ssh_secret_input: make_input(
                existing_ssh_secret,
                "Passphrase or SSH password",
                true,
                window,
                cx,
            ),
            test_status: None,
            detected_databases: Vec::new(),
            testing: false,
            runtime,
            _subscriptions: vec![sub_search],
        }
    }

    pub fn focus_initial(&self, window: &mut Window, cx: &mut App) {
        let target = if self.editing_id.is_none() {
            &self.search_input
        } else {
            &self.name_input
        };
        let fh = target.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }

    pub(super) fn descriptor(&self) -> Option<ProviderDescriptor> {
        self.runtime.registry.descriptor(self.engine)
    }

}
