// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `--help` and `--version`, the same for every program and service.
//!
//! Both go to standard output and end with status 0. They answer before
//! anything else happens: no bus, no display, no rights are needed. Wrong
//! arguments stay the business of the program (standard error, status 2).

use std::ffi::OsStr;
use std::io::{self, Write};

/// Print a line to standard output. When the reader has gone away
/// (`orbitctl subscribe | head -1`) the program ends quietly, as the tools
/// of the system do; `println!` would panic.
pub fn say(text: impl std::fmt::Display) {
    let mut out = io::stdout().lock();
    if let Err(e) = writeln!(out, "{text}").and_then(|()| out.flush()) {
        if e.kind() == io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
    }
}

/// `println!` by way of [`say`].
#[macro_export]
macro_rules! sayln {
    ($($arg:tt)*) => {
        $crate::say(format_args!($($arg)*))
    };
}

/// What the first argument asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    Help,
    Version,
}

fn question(first: Option<&OsStr>) -> Option<Question> {
    match first?.to_str()? {
        "-h" | "--help" => Some(Question::Help),
        "-V" | "--version" => Some(Question::Version),
        _ => None,
    }
}

/// The word in front of a synopsis. The locale alone decides, as for every
/// program on the command line: services have no settings to ask.
fn usage_word(env: impl Fn(&str) -> Option<String>) -> &'static str {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(env)
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    if locale.starts_with("de") {
        "Aufruf"
    } else {
        "Usage"
    }
}

/// The help text: one line per synopsis, each without the program's name.
pub fn usage(name: &str, synopses: &[&str]) -> String {
    let word = usage_word(|v| std::env::var(v).ok());
    let mut out = String::new();
    for s in synopses.iter().copied().chain(["--help | --version"]) {
        let lead = if out.is_empty() {
            format!("{word}: ")
        } else {
            format!("\n{:1$}", "", word.len() + 2)
        };
        out.push_str(&lead);
        out.push_str(format!("{name} {s}").trim_end());
    }
    out
}

/// The command line like `std::env::args`, the name of the program first.
/// That one ends the program with a panic when an argument is not UTF-8;
/// here such an argument arrives in a readable form, no option matches it
/// and the program answers as to any other unknown argument.
pub fn args() -> impl Iterator<Item = String> {
    readable(std::env::args_os())
}

fn readable(args: impl Iterator<Item = std::ffi::OsString>) -> impl Iterator<Item = String> {
    args.map(|argument| argument.to_string_lossy().into_owned())
}

/// Answer `--version`, and `--help` if `synopses` are given, and end the
/// program; return if the first argument is neither. Use the macros.
pub fn answer(name: &str, version: &str, synopses: Option<&[&str]>) {
    match (question(std::env::args_os().nth(1).as_deref()), synopses) {
        (Some(Question::Version), _) => say(format_args!("{name} {version}")),
        (Some(Question::Help), Some(s)) => say(usage(name, s)),
        _ => return,
    }
    std::process::exit(0);
}

/// Answer `--help` and `--version` as the first thing in `main`. Takes the
/// synopses without the name of the program; none for a program without
/// arguments.
#[macro_export]
macro_rules! standard {
    () => {
        $crate::standard!("")
    };
    ($($synopsis:expr),+ $(,)?) => {
        $crate::answer(
            env!("CARGO_BIN_NAME"),
            env!("CARGO_PKG_VERSION"),
            Some(&[$($synopsis),+]),
        )
    };
}

/// Answer `--version` only, for programs with a help text of their own.
#[macro_export]
macro_rules! version {
    () => {
        $crate::answer(env!("CARGO_BIN_NAME"), env!("CARGO_PKG_VERSION"), None)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_utf8_stays_one_argument() {
        use std::os::unix::ffi::OsStringExt;
        let given = [
            std::ffi::OsString::from("orbitctl"),
            std::ffi::OsString::from_vec(vec![0xff, 0xfe]),
            std::ffi::OsString::from("state"),
        ];
        let args: Vec<String> = readable(given.into_iter()).collect();
        assert_eq!(args.len(), 3);
        assert_eq!((args[0].as_str(), args[2].as_str()), ("orbitctl", "state"));
        assert!(!args[1].is_empty());
    }

    #[test]
    fn only_the_first_argument_asks() {
        let q = |s: &str| question(Some(OsStr::new(s)));
        assert_eq!(q("--help"), Some(Question::Help));
        assert_eq!(q("-h"), Some(Question::Help));
        assert_eq!(q("--version"), Some(Question::Version));
        assert_eq!(q("-V"), Some(Question::Version));
        assert_eq!(q("version"), None);
        assert_eq!(question(None), None);
    }

    #[test]
    fn the_locale_decides_the_word() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(usage_word(env(&[("LANG", "de_DE.UTF-8")])), "Aufruf");
        assert_eq!(
            usage_word(env(&[("LC_ALL", "C.UTF-8"), ("LANG", "de_DE.UTF-8")])),
            "Usage"
        );
        assert_eq!(usage_word(env(&[])), "Usage");
    }

    #[test]
    fn synopses_stand_below_each_other() {
        let text = usage("orbit-x", &["", "--socket PATH"]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].ends_with(": orbit-x"), "{text}");
        let column = lines[0].find("orbit-x");
        assert!(lines.iter().all(|l| l.find("orbit-x") == column), "{text}");
        assert!(lines[2].ends_with("orbit-x --help | --version"), "{text}");
    }
}
