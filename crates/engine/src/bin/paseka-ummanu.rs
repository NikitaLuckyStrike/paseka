//! `paseka-ummanu`: the connection to ummanu, whose product owner the assistant can be (ADR-0204).
//! `check` asks ummanu's server for the products and the open sprints and prints one line: their
//! numbers on stdout, or on stderr the reason it could not and what to do; `--version` prints the
//! build identity.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::disallowed_methods))]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use paseka_engine::config::{self, Config};
use paseka_engine::ummanu::{self, Settings};

const USAGE: &str = "usage: paseka-ummanu --version | paseka-ummanu check [--config PATH]\n";
const EXIT_FAILURE: u8 = 1;
/// A usage error or a refused config.
const EXIT_USAGE: u8 = 2;

/// What the command line asks for.
enum Command {
    Version,
    Check(Option<PathBuf>),
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some(command) = parse(&args) else {
        let _ = std::io::stderr().write_all(USAGE.as_bytes());
        return ExitCode::from(EXIT_USAGE);
    };
    let outcome = match command {
        Command::Version => Ok(format!("paseka-ummanu {}", paseka_contracts::BUILD_VERSION)),
        Command::Check(config) => check(config.as_deref()),
    };
    match outcome {
        Ok(line) => {
            let written = writeln!(std::io::stdout(), "{line}");
            ExitCode::from(if written.is_ok() { 0 } else { EXIT_FAILURE })
        }
        Err((code, reason)) => {
            let _ = writeln!(std::io::stderr(), "paseka-ummanu check: {reason}");
            ExitCode::from(code)
        }
    }
}

/// The command of `args`; none for a usage error.
fn parse(args: &[OsString]) -> Option<Command> {
    match args {
        [flag] if flag == "--version" => Some(Command::Version),
        [verb] if verb == "check" => Some(Command::Check(None)),
        [verb, flag, path] if verb == "check" && flag == "--config" => {
            Some(Command::Check(Some(PathBuf::from(path))))
        }
        _ => None,
    }
}

/// The settings of the config at `path`, else of the one the environment names.
fn settings(path: Option<&Path>) -> Result<Option<Settings>, config::Error> {
    let env = |name: &str| std::env::var_os(name);
    Settings::read(&Config::read(path, &env)?, &env)
}

/// The line of a passed check, or the exit status and the reason of a failed one.
fn check(path: Option<&Path>) -> Result<String, (u8, String)> {
    let settings = settings(path)
        .map_err(|e| (EXIT_USAGE, e.to_string()))?
        .ok_or_else(|| (EXIT_FAILURE, ummanu::not_set_up()))?;
    ummanu::check(&settings).map_err(|reason| (EXIT_FAILURE, reason))
}
