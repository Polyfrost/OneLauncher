use std::io::{BufRead, IsTerminal, Write};
use std::process::{Command, Stdio};

use oneclient_cli::Reply;

pub fn print_reply(reply: Reply) {
    match reply {
        Reply::Out(text) => out(&for_stdout(&sanitize(&text))),
        Reply::Err(text) => eprintln!("{}", for_stderr(&sanitize(&text))),
        Reply::Page(text) => page(&sanitize(&text)),
        Reply::Exit(_) | Reply::Released => {}
    }
}

pub fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' if chars.next_if_eq(&'[').is_some() => {
                let mut params = String::new();
                while let Some(p) = chars.next_if(|p| ('\u{20}'..='\u{3f}').contains(p)) {
                    params.push(p);
                }
                let end = chars.next_if(|f| ('\u{40}'..='\u{7e}').contains(f));
                if end == Some('m') && params.chars().all(|p| p.is_ascii_digit() || p == ';') {
                    out.push_str(&format!("\u{1b}[{params}m"));
                }
            }
            '\u{1b}' if chars.next_if_eq(&']').is_some() => {
                while let Some(o) = chars.next() {
                    if o == '\u{7}' {
                        break;
                    }
                    if o == '\u{1b}' {
                        chars.next_if_eq(&'\\');
                        break;
                    }
                }
            }
            '\u{1b}' => {
                chars.next_if(|n| !n.is_control());
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn out(text: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{text}");
}

fn for_stdout(text: &str) -> String {
    if console::colors_enabled() {
        text.to_string()
    } else {
        console::strip_ansi_codes(text).into_owned()
    }
}

fn for_stderr(text: &str) -> String {
    if console::colors_enabled_stderr() {
        text.to_string()
    } else {
        console::strip_ansi_codes(text).into_owned()
    }
}

fn pager() -> Option<(String, Vec<String>)> {
    let pager = std::env::var("PAGER")
        .ok()
        .filter(|pager| !pager.trim().is_empty())
        .or_else(|| cfg!(not(windows)).then(|| "less".to_string()))?;
    let mut words = pager.split_whitespace().map(str::to_string);
    Some((words.next()?, words.collect()))
}

fn page(text: &str) {
    let text = for_stdout(text);
    let Some((program, args)) = std::io::stdout().is_terminal().then(pager).flatten() else {
        out(&text);
        return;
    };

    let mut command = Command::new(&program);
    command.args(&args).stdin(Stdio::piped());
    if std::env::var_os("LESS").is_none() {
        command.env("LESS", "FRX");
    }

    let Ok(mut child) = command.spawn() else {
        out(&text);
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
        let _ = stdin.write_all(b"\n");
    }
    let _ = child.wait();
}

pub fn confirm(question: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        eprintln!("{question} Pass --yes to confirm without a terminal");
        return false;
    }
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();

    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).is_ok()
        && matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_escapes_are_dropped_but_colors_stay() {
        let text = "hi \u{1b}]52;c;cGF5bG9hZA==\u{7} \u{1b}[2J \u{1b}[1;31mred\u{1b}[0m\u{7}\u{1b}c\n\tend";
        assert_eq!(sanitize(text), "hi   \u{1b}[1;31mred\u{1b}[0m\n\tend");
    }
}
