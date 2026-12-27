use std::ffi::OsString;
use std::fmt;

use seton_core::CapturePrefill;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Main,
    Capture {
        toggle: bool,
        prefill: CapturePrefill,
    },
    CloseCapture,
    /// Spawned by browsers for the Seton extension, never by hand.
    NativeHost,
    Help,
    Version,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageError {
    pub message: String,
}

impl UsageError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub fn usage_text() -> &'static str {
    "Usage:
  seton
  seton capture [OPTIONS]
  seton --help | --version

Commands:
  (default)       Open or focus the main Seton window
  capture         Summon the floating quick-capture overlay bar

Capture options:
  --toggle        Toggle the overlay (close if focused, otherwise open) [default when no prefill]
  --open          Always open/focus the overlay without toggling it closed
  --close         Force-close the capture overlay (and terminate Seton if its UI is hung)
  --tag <TAG>     Pre-attach a text tag (repeatable)
  --url <URL>     Pre-attach a URL context (repeatable)
  --text <TEXT>   Pre-fill the note body
  --sticky        Enable sticky tags for this capture session
  --no-sticky     Disable sticky tags for this capture session
  -h, --help      Show this help message"
}

pub fn version_text() -> String {
    format!("seton {}", env!("CARGO_PKG_VERSION"))
}

/// Parses CLI arguments (including `argv[0]`).
pub fn parse_args<I>(args: I) -> Result<Command, UsageError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter();
    let _bin = iter.next();

    let Some(first) = iter.next() else {
        return Ok(Command::Main);
    };

    let first_str = first
        .to_str()
        .ok_or_else(|| UsageError::new("invalid UTF-8 in argument"))?;

    match first_str {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" => Ok(Command::Version),
        "capture" => parse_capture_args(iter),
        // Browsers append their own arguments (manifest path, extension origin).
        "native-host" => Ok(Command::NativeHost),
        other => Err(UsageError::new(format!(
            "unknown command or option: {other}"
        ))),
    }
}

fn parse_capture_args<I>(mut iter: I) -> Result<Command, UsageError>
where
    I: Iterator<Item = OsString>,
{
    let mut explicit_toggle: Option<bool> = None;
    let mut prefill = CapturePrefill::default();

    while let Some(arg) = iter.next() {
        let s = arg
            .to_str()
            .ok_or_else(|| UsageError::new("invalid UTF-8 in argument"))?;

        match s {
            "-h" | "--help" => return Ok(Command::Help),
            "--close" => return Ok(Command::CloseCapture),
            "--toggle" => explicit_toggle = Some(true),
            "--open" | "--no-toggle" => explicit_toggle = Some(false),
            "--sticky" => prefill.sticky = Some(true),
            "--no-sticky" => prefill.sticky = Some(false),
            "--tag" => {
                let value = next_value(&mut iter, "--tag")?;
                prefill.tags.push(value);
            }
            "--url" => {
                let value = next_value(&mut iter, "--url")?;
                prefill.urls.push(value);
            }
            "--text" => {
                let value = next_value(&mut iter, "--text")?;
                prefill.text = Some(value);
            }
            other if other.starts_with("--tag=") => {
                prefill.tags.push(other["--tag=".len()..].to_string());
            }
            other if other.starts_with("--url=") => {
                prefill.urls.push(other["--url=".len()..].to_string());
            }
            other if other.starts_with("--text=") => {
                prefill.text = Some(other["--text=".len()..].to_string());
            }
            other => {
                return Err(UsageError::new(format!(
                    "unknown option for `seton capture`: {other}"
                )));
            }
        }
    }

    let toggle = explicit_toggle.unwrap_or_else(|| prefill.is_empty());
    Ok(Command::Capture { toggle, prefill })
}

fn next_value<I>(iter: &mut I, flag: &str) -> Result<String, UsageError>
where
    I: Iterator<Item = OsString>,
{
    let raw = iter
        .next()
        .ok_or_else(|| UsageError::new(format!("missing value for {flag}")))?;
    raw.into_string()
        .map_err(|_| UsageError::new(format!("invalid UTF-8 value for {flag}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(slice: &[&str]) -> Result<Command, UsageError> {
        parse_args(slice.iter().map(OsString::from))
    }

    #[test]
    fn parses_main_help_and_version() {
        assert_eq!(parse(&["seton"]).unwrap(), Command::Main);
        assert_eq!(parse(&["seton", "--help"]).unwrap(), Command::Help);
        assert_eq!(parse(&["seton", "-h"]).unwrap(), Command::Help);
        assert_eq!(
            parse(&["seton", "capture", "--help"]).unwrap(),
            Command::Help
        );
        assert_eq!(parse(&["seton", "--version"]).unwrap(), Command::Version);
        assert_eq!(parse(&["seton", "-V"]).unwrap(), Command::Version);
        assert_eq!(
            parse(&["seton", "native-host", "/manifest.json", "seton@x"]).unwrap(),
            Command::NativeHost
        );
    }

    #[test]
    fn parses_capture_defaults_and_flags() {
        assert_eq!(
            parse(&["seton", "capture"]).unwrap(),
            Command::Capture {
                toggle: true,
                prefill: CapturePrefill::default(),
            }
        );

        assert_eq!(
            parse(&["seton", "capture", "--open"]).unwrap(),
            Command::Capture {
                toggle: false,
                prefill: CapturePrefill::default(),
            }
        );

        assert_eq!(
            parse(&["seton", "capture", "--close"]).unwrap(),
            Command::CloseCapture
        );

        assert_eq!(
            parse(&[
                "seton",
                "capture",
                "--tag",
                "reading",
                "--tag=rust",
                "--url",
                "https://example.com",
                "--text",
                "quick thought",
                "--sticky",
            ])
            .unwrap(),
            Command::Capture {
                toggle: false,
                prefill: CapturePrefill {
                    tags: vec!["reading".into(), "rust".into()],
                    urls: vec!["https://example.com".into()],
                    text: Some("quick thought".into()),
                    sticky: Some(true),
                    ..Default::default()
                },
            }
        );

        // Explicit --toggle wins even when prefill is provided.
        assert_eq!(
            parse(&["seton", "capture", "--toggle", "--tag", "work"]).unwrap(),
            Command::Capture {
                toggle: true,
                prefill: CapturePrefill {
                    tags: vec!["work".into()],
                    ..Default::default()
                },
            }
        );
    }

    #[test]
    fn rejects_unknown_flags_and_missing_values() {
        assert!(parse(&["seton", "--bogus"]).is_err());
        assert!(parse(&["seton", "capture", "--bogus"]).is_err());
        assert!(parse(&["seton", "capture", "--tag"]).is_err());
        assert!(parse(&["seton", "capture", "--url"]).is_err());
        assert!(parse(&["seton", "capture", "--text"]).is_err());
    }
}
