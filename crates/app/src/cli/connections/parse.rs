use std::io::{self, Read};

use dbmng_database::{ConnectionConfig, DatabaseEngine, TlsMode};

pub(super) fn read_password_stdin() -> io::Result<String> {
    let mut buf = String::new();
    io::stdin().read_to_string(&mut buf)?;
    Ok(buf.trim_end_matches(['\r', '\n']).to_string())
}

pub(crate) fn parse_engine(raw: &str) -> Result<DatabaseEngine, String> {
    DatabaseEngine::from_alias(raw).ok_or_else(|| format!("unsupported engine '{}'", raw.trim()))
}

pub(crate) fn parse_tls_mode(raw: &str) -> Result<TlsMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "disable" | "none" | "off" => Ok(TlsMode::Disable),
        "prefer" => Ok(TlsMode::Prefer),
        "require" => Ok(TlsMode::Require),
        "verify-ca" | "verify_ca" => Ok(TlsMode::VerifyCa),
        "verify-full" | "verify_full" => Ok(TlsMode::VerifyFull),
        other => Err(format!("unsupported TLS mode '{other}'")),
    }
}

pub(crate) fn parse_connection_url(
    raw: &str,
    password_out: &mut Option<String>,
) -> Result<ConnectionConfig, String> {
    let (scheme, rest) = raw
        .trim()
        .split_once("://")
        .ok_or_else(|| format!("invalid connection URL '{raw}' (expected scheme://...)"))?;

    let engine = DatabaseEngine::from_url_scheme(scheme)
        .ok_or_else(|| format!("unsupported URL scheme '{scheme}'"))?;

    if engine == DatabaseEngine::Sqlite {
        return Ok(ConnectionConfig::new(
            "SQLite",
            engine,
            "",
            0,
            "",
            Some(rest.to_string()),
        ));
    }

    let (authority_and_path, _query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, path) = authority_and_path
        .split_once('/')
        .unwrap_or((authority_and_path, ""));

    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, hp)) => (Some(u), hp),
        None => (None, authority),
    };

    let mut username = String::new();
    if let Some(ui) = userinfo {
        match ui.split_once(':') {
            Some((u, p)) => {
                username = u.to_string();
                if password_out.is_none() && !p.is_empty() {
                    *password_out = Some(p.to_string());
                }
            }
            None => username = ui.to_string(),
        }
    }

    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => (
            h.to_string(),
            p.parse::<u16>()
                .map_err(|_| format!("invalid port '{p}' in URL"))?,
        ),
        _ => (
            if hostport.is_empty() {
                "127.0.0.1".to_string()
            } else {
                hostport.to_string()
            },
            engine.default_port(),
        ),
    };

    let database = (!path.is_empty()).then(|| path.to_string());
    let mut cfg = ConnectionConfig::new(
        format!("{} ({host})", engine.display_name()),
        engine,
        host,
        port,
        username,
        database,
    );
    if matches!(scheme.to_ascii_lowercase().as_str(), "rediss" | "valkeys" | "https") {
        cfg.tls.mode = TlsMode::Require;
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_engines_tls_and_connection_urls() {
        assert_eq!(parse_engine("pg").unwrap(), DatabaseEngine::Postgres);
        assert_eq!(parse_engine("mongo").unwrap(), DatabaseEngine::MongoDb);
        assert_eq!(parse_tls_mode("verify-full").unwrap(), TlsMode::VerifyFull);

        let mut pwd = None;
        let cfg = parse_connection_url("postgres://alice:secret@db.local:5433/app", &mut pwd)
            .unwrap();
        assert_eq!(cfg.engine, DatabaseEngine::Postgres);
        assert_eq!(cfg.host, "db.local");
        assert_eq!(cfg.port, 5433);
        assert_eq!(cfg.username, "alice");
        assert_eq!(cfg.database.as_deref(), Some("app"));
        assert_eq!(pwd.as_deref(), Some("secret"));
    }
}
