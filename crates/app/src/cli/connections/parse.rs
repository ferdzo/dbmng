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

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_query_bool(raw: &str) -> bool {
    matches!(raw.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes")
}

fn apply_query_params(cfg: &mut ConnectionConfig, query: &str) -> Result<(), String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_k).to_ascii_lowercase();
        let val = percent_decode(raw_v);
        match key.as_str() {
            "sslmode" | "tls" => {
                cfg.tls.mode = parse_tls_mode(&val)?;
            }
            "ssl" => {
                if parse_query_bool(&val) {
                    cfg.tls.mode = TlsMode::Require;
                } else if matches!(val.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no") {
                    cfg.tls.mode = TlsMode::Disable;
                }
            }
            "read_only" | "readonly" => {
                if parse_query_bool(&val) {
                    cfg.read_only = true;
                }
            }
            "mode" if cfg.engine == DatabaseEngine::Sqlite && val.eq_ignore_ascii_case("ro") => {
                cfg.read_only = true;
            }
            _ => {}
        }
    }
    Ok(())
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
        let (path_part, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut cfg = ConnectionConfig::new(
            "SQLite",
            engine,
            "",
            0,
            "",
            Some(percent_decode(path_part)),
        );
        apply_query_params(&mut cfg, query)?;
        return Ok(cfg);
    }

    let (authority_and_path, query) = rest.split_once('?').unwrap_or((rest, ""));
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
                username = percent_decode(u);
                if password_out.is_none() && !p.is_empty() {
                    *password_out = Some(percent_decode(p));
                }
            }
            None => username = percent_decode(ui),
        }
    }

    let (host, port) = if let Some(after_bracket) = hostport.strip_prefix('[') {
        let (ipv6, tail) = after_bracket
            .split_once(']')
            .ok_or_else(|| format!("unclosed IPv6 literal in URL '{raw}'"))?;
        if ipv6.is_empty() {
            return Err(format!("empty IPv6 host in URL '{raw}'"));
        }
        let port = if let Some(p) = tail.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| format!("invalid port '{p}' in URL"))?
        } else if tail.is_empty() {
            engine.default_port()
        } else {
            return Err(format!("invalid host/port '{hostport}' in URL"));
        };
        (ipv6.to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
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
        }
    };

    let database = (!path.is_empty()).then(|| percent_decode(path));
    let mut cfg = ConnectionConfig::new(
        format!("{} ({host})", engine.display_name()),
        engine,
        host,
        port,
        username,
        database,
    );
    if matches!(
        scheme.to_ascii_lowercase().as_str(),
        "rediss" | "valkeys" | "https" | "mongodb+srv"
    ) {
        cfg.tls.mode = TlsMode::Require;
    }
    apply_query_params(&mut cfg, query)?;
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

    #[test]
    fn parses_query_params_sslmode_and_read_only() {
        let mut pwd = None;
        let cfg = parse_connection_url(
            "postgres://alice:pw@db.local/app?sslmode=require&read_only=true",
            &mut pwd,
        )
        .unwrap();
        assert_eq!(cfg.tls.mode, TlsMode::Require);
        assert!(cfg.read_only);

        let mut pwd2 = None;
        let cfg2 =
            parse_connection_url("mysql://root:pw@db.local/app?ssl=true", &mut pwd2).unwrap();
        assert_eq!(cfg2.tls.mode, TlsMode::Require);

        let mut pwd3 = None;
        let cfg3 =
            parse_connection_url("postgres://alice:pw@db.local/app?tls=verify-ca", &mut pwd3)
                .unwrap();
        assert_eq!(cfg3.tls.mode, TlsMode::VerifyCa);

        let mut pwd4 = None;
        assert!(
            parse_connection_url("postgres://alice@db.local/app?sslmode=bogus", &mut pwd4).is_err()
        );
    }

    #[test]
    fn parses_ipv6_literals_with_and_without_port() {
        let mut pwd = None;
        let cfg = parse_connection_url("postgres://alice:pw@[::1]:5432/app", &mut pwd).unwrap();
        assert_eq!(cfg.host, "::1");
        assert_eq!(cfg.port, 5432);
        assert_eq!(cfg.database.as_deref(), Some("app"));

        let mut pwd2 = None;
        let cfg2 = parse_connection_url("postgres://alice@[::1]/app", &mut pwd2).unwrap();
        assert_eq!(cfg2.host, "::1");
        assert_eq!(cfg2.port, DatabaseEngine::Postgres.default_port());
    }

    #[test]
    fn percent_decodes_user_password_and_database() {
        let mut pwd = None;
        let cfg = parse_connection_url(
            "postgres://alice%40org:p%40ss%3Aword%2F1@db.local:5432/my%20db",
            &mut pwd,
        )
        .unwrap();
        assert_eq!(cfg.username, "alice@org");
        assert_eq!(pwd.as_deref(), Some("p@ss:word/1"));
        assert_eq!(cfg.database.as_deref(), Some("my db"));
    }

    #[test]
    fn enables_tls_for_mongodb_srv() {
        let mut pwd = None;
        let cfg = parse_connection_url("mongodb+srv://u:p@cluster.example.net/mydb", &mut pwd)
            .unwrap();
        assert_eq!(cfg.engine, DatabaseEngine::MongoDb);
        assert_eq!(cfg.tls.mode, TlsMode::Require);
        assert_eq!(cfg.database.as_deref(), Some("mydb"));

        // Explicit query parameter can override scheme default
        let mut pwd2 = None;
        let cfg2 = parse_connection_url(
            "mongodb+srv://u:p@cluster.example.net/mydb?tls=verify-full",
            &mut pwd2,
        )
        .unwrap();
        assert_eq!(cfg2.tls.mode, TlsMode::VerifyFull);
    }

    #[test]
    fn strips_sqlite_mode_ro_query_and_sets_read_only() {
        let mut pwd = None;
        let cfg = parse_connection_url("sqlite:///tmp/my%20data.db?mode=ro", &mut pwd).unwrap();
        assert_eq!(cfg.engine, DatabaseEngine::Sqlite);
        assert_eq!(cfg.database.as_deref(), Some("/tmp/my data.db"));
        assert!(cfg.read_only);

        let mut pwd2 = None;
        let cfg2 = parse_connection_url("sqlite:///tmp/rw.db?mode=rwc", &mut pwd2).unwrap();
        assert_eq!(cfg2.database.as_deref(), Some("/tmp/rw.db"));
        assert!(!cfg2.read_only);
    }
}
