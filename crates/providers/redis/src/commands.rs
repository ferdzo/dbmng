/// Parse a Redis/Valkey CLI command line into tokens, respecting single/double quotes
/// and backslash escapes (e.g. `SET "user:1" "{\"ok\":true}" EX 60`).
pub fn parse_command_args(input: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == '\\' && q == '"' {
                    match chars.next() {
                        Some('n') => current.push('\n'),
                        Some('r') => current.push('\r'),
                        Some('t') => current.push('\t'),
                        Some(other) => current.push(other),
                        None => return Err("Unterminated escape sequence".to_string()),
                    }
                } else if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    in_token = true;
                } else if ch == '\\' {
                    in_token = true;
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else {
                    in_token = true;
                    current.push(ch);
                }
            }
        }
    }

    if quote.is_some() {
        return Err("Unterminated quote in command".to_string());
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}

/// Build a `redis::Cmd` from parsed command tokens.
pub fn build_cmd(args: &[String]) -> Option<redis::Cmd> {
    let (head, rest) = args.split_first()?;
    let mut cmd = redis::cmd(head);
    for arg in rest {
        cmd.arg(arg);
    }
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_and_escaped_redis_commands() {
        let args = parse_command_args(r#"SET "user:1" "{\"name\":\"ada\"}" EX 60"#).unwrap();
        assert_eq!(args, vec!["SET", "user:1", r#"{"name":"ada"}"#, "EX", "60"]);

        let args2 = parse_command_args("HGETALL 'my key'").unwrap();
        assert_eq!(args2, vec!["HGETALL", "my key"]);

        assert!(parse_command_args("GET \"unclosed").is_err());
    }
}
