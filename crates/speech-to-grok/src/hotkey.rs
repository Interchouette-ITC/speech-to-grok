//! Locate the desktop window and send a key chord with `xdotool`.

use tokio::process::Command;

use crate::error::Error;

/// Properties read from the X server for one window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowProps {
    /// X11 window id.
    pub id: u64,
    /// `WM_NAME` from `xdotool getwindowname`.
    pub title: String,
    /// First `WM_CLASS` string (instance).
    pub instance: String,
    /// Second `WM_CLASS` string (class).
    pub class: String,
    /// `WM_WINDOW_ROLE`, when the window sets one.
    pub role: String,
    /// `_NET_WM_NAME`, when present.
    pub net_name: String,
}

/// Pick the desktop window that matches `title` and `class`.
///
/// A `browser-window` role wins when several windows share the title and class.
/// Helper windows whose title is only the class name do not match `title`.
#[must_use]
pub fn choose_window<'a>(
    windows: &'a [WindowProps],
    title: &str,
    class: &str,
) -> Option<&'a WindowProps> {
    let mut matched: Vec<&WindowProps> = windows
        .iter()
        .filter(|window| class_matches(window, class) && title_matches(window, title))
        .collect();
    matched.sort_by_key(|window| u8::from(window.role != "browser-window"));
    matched.into_iter().next()
}

fn class_matches(window: &WindowProps, class: &str) -> bool {
    window.instance.eq_ignore_ascii_case(class) || window.class.eq_ignore_ascii_case(class)
}

fn title_matches(window: &WindowProps, title: &str) -> bool {
    window.title == title || window.net_name == title
}

/// Parse `xprop` output for class, role, and `_NET_WM_NAME`.
#[must_use]
pub fn parse_xprop(id: u64, title: &str, text: &str) -> WindowProps {
    let mut instance = String::new();
    let mut class = String::new();
    let mut role = String::new();
    let mut net_name = String::new();
    for line in text.lines() {
        if let Some(rest) = line.split_once('=').map(|(_, value)| value.trim()) {
            let quoted = quoted_strings(rest);
            if line.starts_with("WM_CLASS") {
                instance = quoted.first().cloned().unwrap_or_default();
                class = quoted.get(1).cloned().unwrap_or_default();
            } else if line.starts_with("WM_WINDOW_ROLE") {
                role = quoted.first().cloned().unwrap_or_default();
            } else if line.starts_with("_NET_WM_NAME") {
                net_name = quoted.first().cloned().unwrap_or_default();
            }
        }
    }
    WindowProps {
        id,
        title: title.to_owned(),
        instance,
        class,
        role,
        net_name,
    }
}

fn quoted_strings(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut inside = false;
    let mut escape = false;
    for ch in value.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' if inside => escape = true,
            '"' => {
                if inside {
                    out.push(std::mem::take(&mut current));
                }
                inside = !inside;
            }
            _ if inside => current.push(ch),
            _ => {}
        }
    }
    out
}

/// Arguments for `xdotool windowactivate`.
#[must_use]
pub fn activate_args(window: u64) -> Vec<String> {
    vec![
        "windowactivate".to_owned(),
        "--sync".to_owned(),
        window.to_string(),
    ]
}

/// Arguments for `xdotool key`.
#[must_use]
pub fn key_args(window: u64, combo: &str) -> Vec<String> {
    vec![
        "key".to_owned(),
        "--window".to_owned(),
        window.to_string(),
        "--clearmodifiers".to_owned(),
        combo.to_owned(),
    ]
}

/// Arguments for `xdotool type`, which types text including Unicode.
#[must_use]
pub fn type_args(window: u64, text: &str) -> Vec<String> {
    vec![
        "type".to_owned(),
        "--window".to_owned(),
        window.to_string(),
        "--clearmodifiers".to_owned(),
        "--".to_owned(),
        text.to_owned(),
    ]
}

/// Arguments for `wpctl set-volume`.
#[must_use]
pub fn volume_args(step: &str) -> Vec<String> {
    vec![
        "set-volume".to_owned(),
        "@DEFAULT_AUDIO_SINK@".to_owned(),
        step.to_owned(),
    ]
}

/// Focus `title`/`class` and optionally send `combo`.
///
/// # Errors
///
/// Returns [`Error::WindowNotFound`] when no window matches, and [`Error::Io`]
/// when `xdotool` or `xprop` cannot be run.
pub async fn trigger(
    title: &str,
    class: &str,
    combo: &str,
    dry_run: bool,
) -> Result<String, Error> {
    let window = find_window(title, class).await?;
    let summary = format!(
        "window {} title \"{}\" class \"{}\" role \"{}\"",
        window.id, window.title, window.class, window.role
    );
    if dry_run {
        return Ok(format!("dry-run {summary} would send {combo}"));
    }
    run_program("xdotool", &activate_args(window.id)).await?;
    run_program("xdotool", &key_args(window.id, combo)).await?;
    Ok(format!("sent {combo} to {summary}"))
}

/// Focus `title`/`class` and type `text` into it.
///
/// # Errors
///
/// Returns [`Error::WindowNotFound`] when no window matches, and [`Error::Io`]
/// when `xdotool` or `xprop` cannot be run.
pub async fn type_text(
    title: &str,
    class: &str,
    text: &str,
    dry_run: bool,
) -> Result<String, Error> {
    let window = find_window(title, class).await?;
    let summary = format!(
        "window {} title \"{}\" class \"{}\" role \"{}\"",
        window.id, window.title, window.class, window.role
    );
    if dry_run {
        return Ok(format!("dry-run {summary} would type {text}"));
    }
    run_program("xdotool", &activate_args(window.id)).await?;
    run_program("xdotool", &type_args(window.id, text)).await?;
    Ok(format!("typed {text} into {summary}"))
}

/// Change the default sink volume unless `dry_run` is set.
///
/// # Errors
///
/// Returns [`Error::Io`] when `wpctl` exits with an error.
pub async fn change_volume(step: &str, dry_run: bool) -> Result<(), Error> {
    if dry_run {
        tracing::info!(step, "dry-run volume");
        return Ok(());
    }
    run_program("wpctl", &volume_args(step)).await
}

async fn find_window(title: &str, class: &str) -> Result<WindowProps, Error> {
    let pattern = format!("^{}$", escape_regex(class));
    let mut ids = search_ids(&["search", "--classname", &pattern]).await?;
    let class_ids = search_ids(&["search", "--class", &pattern]).await?;
    for id in class_ids {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut windows = Vec::new();
    for id in ids {
        let title_text = command_stdout("xdotool", &["getwindowname", &id.to_string()]).await?;
        let props = command_stdout(
            "xprop",
            &[
                "-id",
                &id.to_string(),
                "WM_CLASS",
                "WM_WINDOW_ROLE",
                "_NET_WM_NAME",
            ],
        )
        .await?;
        windows.push(parse_xprop(id, title_text.trim(), &props));
    }
    choose_window(&windows, title, class)
        .cloned()
        .ok_or(Error::WindowNotFound)
}

async fn search_ids(args: &[&str]) -> Result<Vec<u64>, Error> {
    let text = match command_stdout("xdotool", args).await {
        Ok(text) => text,
        Err(Error::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Io(err));
        }
        Err(_) => return Ok(Vec::new()),
    };
    let mut ids = Vec::new();
    for line in text.lines() {
        if let Ok(id) = line.trim().parse() {
            ids.push(id);
        }
    }
    Ok(ids)
}

async fn command_stdout(program: &str, args: &[&str]) -> Result<String, Error> {
    let output = Command::new(program).args(args).output().await?;
    if !output.status.success() {
        return Err(Error::Io(std::io::Error::other(format!(
            "{program} exited with {}",
            output.status
        ))));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn run_program(program: &str, args: &[String]) -> Result<(), Error> {
    let status = Command::new(program).args(args).status().await?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Io(std::io::Error::other(format!(
            "{program} exited with {status}"
        ))))
    }
}

fn escape_regex(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if matches!(
            ch,
            '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' | '\\'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, title: &str, instance: &str, class: &str, role: &str) -> WindowProps {
        WindowProps {
            id,
            title: title.to_owned(),
            instance: instance.to_owned(),
            class: class.to_owned(),
            role: role.to_owned(),
            net_name: title.to_owned(),
        }
    }

    #[test]
    fn prefers_the_browser_role_over_helper_windows() {
        let windows = vec![
            window(1, "grok-bot", "grok-bot", "Grok-bot", ""),
            window(2, "Grok Build", "code", "Code", ""),
            window(3, "Grok Bot", "grok-bot", "grok-bot", "browser-window"),
            window(4, "Grok Bot", "grok-bot", "grok-bot", ""),
        ];
        let chosen = choose_window(&windows, "Grok Bot", "grok-bot").expect("window");
        assert_eq!(chosen.id, 3);
    }

    #[test]
    fn parses_xprop_class_role_and_name() {
        let text = r#"
WM_CLASS(STRING) = "grok-bot", "grok-bot"
WM_WINDOW_ROLE(STRING) = "browser-window"
_NET_WM_NAME(UTF8_STRING) = "Grok Bot"
"#;
        let props = parse_xprop(42, "Grok Bot", text);
        assert_eq!(props.instance, "grok-bot");
        assert_eq!(props.class, "grok-bot");
        assert_eq!(props.role, "browser-window");
        assert_eq!(props.net_name, "Grok Bot");
    }

    #[test]
    fn key_command_targets_one_window() {
        assert_eq!(
            key_args(99, "ctrl+d"),
            vec!["key", "--window", "99", "--clearmodifiers", "ctrl+d"]
        );
        assert_eq!(activate_args(99), vec!["windowactivate", "--sync", "99"]);
        assert_eq!(
            type_args(99, "👍 ok"),
            vec!["type", "--window", "99", "--clearmodifiers", "--", "👍 ok"]
        );
        assert_eq!(
            volume_args("5%+"),
            vec!["set-volume", "@DEFAULT_AUDIO_SINK@", "5%+"]
        );
    }
}
