//! ProxyCommand 参数切分与子进程流建立（不经 shell 解释，拒绝换行注入）。

pub fn split_proxy_command(command: &str) -> Result<Vec<String>, String> {
    if command.contains(['\n', '\r']) {
        return Err("ProxyCommand 含换行符，已拒绝".into());
    }
    #[derive(PartialEq)]
    enum Quote {
        None,
        Single,
        Double,
    }
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut token_started = false;
    let mut quote = Quote::None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                } else {
                    cur.push(c);
                }
            }
            Quote::Double => match c {
                '"' => quote = Quote::None,
                '\\' => {
                    let next = chars.next().ok_or("ProxyCommand 末尾存在未转义的反斜杠")?;
                    match next {
                        '"' | '\\' | '$' | '`' => cur.push(next),
                        other => {
                            cur.push('\\');
                            cur.push(other);
                        }
                    }
                }
                _ => cur.push(c),
            },
            Quote::None => {
                if c.is_whitespace() {
                    if token_started {
                        args.push(std::mem::take(&mut cur));
                        token_started = false;
                    }
                } else {
                    token_started = true;
                    match c {
                        '\'' => quote = Quote::Single,
                        '"' => quote = Quote::Double,
                        '\\' => {
                            let next = chars.next().ok_or("ProxyCommand 末尾存在未转义的反斜杠")?;
                            // 兼容 Windows 路径 C:\Program Files：仅转义空白、引号、反斜杠时消费自身
                            if !next.is_whitespace() && !matches!(next, '\'' | '"' | '\\') {
                                cur.push('\\');
                            }
                            cur.push(next);
                        }
                        _ => cur.push(c),
                    }
                }
            }
        }
    }
    if quote != Quote::None {
        return Err("ProxyCommand 引号未闭合".into());
    }
    if token_started {
        args.push(cur);
    }
    Ok(args)
}

pub async fn proxy_command_stream(
    command: &str,
    username: &str,
    host: &str,
    port: u16,
) -> Result<russh_config::Stream, String> {
    let expanded: Vec<String> = split_proxy_command(command)?
        .into_iter()
        .map(|arg| {
            arg.replace("%h", host)
                .replace("%p", &port.to_string())
                .replace("%u", username)
                .replace("%%", "%")
        })
        .collect();
    let first = expanded.first().map(String::as_str).unwrap_or("");
    let rest: Vec<&str> = expanded.iter().skip(1).map(String::as_str).collect();
    if first.is_empty() {
        return Err("ProxyCommand 为空".into());
    }
    russh_config::Stream::proxy_command(first, &rest)
        .await
        .map_err(|e| format!("启动 ProxyCommand 失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_command_handles_quoted_paths_and_escapes() {
        let args = split_proxy_command(
            "\"C:\\Program Files\\OpenSSH\\ssh.exe\" -W %h:%p -o ProxyCommand='nc -X 5 %h %p' user\\ name %%",
        )
        .unwrap();
        assert_eq!(
            args,
            vec![
                "C:\\Program Files\\OpenSSH\\ssh.exe",
                "-W",
                "%h:%p",
                "-o",
                "ProxyCommand=nc -X 5 %h %p",
                "user name",
                "%%",
            ]
        );
        let raw =
            split_proxy_command("C:\\Tools\\Proxy.exe C:\\Program\\ Files\\nc.exe %h").unwrap();
        assert_eq!(
            raw,
            vec!["C:\\Tools\\Proxy.exe", "C:\\Program Files\\nc.exe", "%h"]
        );
        assert!(split_proxy_command("nc %h %p\nrm -rf /").is_err());
        assert!(split_proxy_command("\"unclosed").is_err());
        assert_eq!(split_proxy_command("   ").unwrap(), Vec::<String>::new());
    }
}
