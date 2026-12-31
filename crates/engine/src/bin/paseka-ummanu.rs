//! `paseka-ummanu`: the connection to ummanu, whose product owner the assistant can be (ADR-0204).
//! `check` asks ummanu's server for the products and the open sprints and prints one line: their
//! numbers on stdout, or on stderr the reason it could not and what to do. `run` has the engine
//! work on the questions that wait for the assistant and prints one line, also when ummanu or the
//! engine is away; `--version` prints the build identity.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::disallowed_methods))]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use paseka_engine::config::{self, Config};
use paseka_engine::ummanu::{self, Settings};
use paseka_engine::ummanu_run;

const USAGE: &str = "usage: paseka-ummanu --version | paseka-ummanu check [--config PATH] | \
paseka-ummanu run [--config PATH]\n";
const EXIT_FAILURE: u8 = 1;
/// A usage error or a refused config.
const EXIT_USAGE: u8 = 2;

/// What a command that reads the config does: the line it prints, or the exit status and the reason
/// of its failure.
type Action = fn(&Config) -> Result<String, (u8, String)>;

/// What the command line asks for.
enum Command {
    Version,
    /// The verb, its action and the path of `--config`.
    Configured(&'static str, Action, Option<PathBuf>),
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some(command) = parse(&args) else {
        let _ = std::io::stderr().write_all(USAGE.as_bytes());
        return ExitCode::from(EXIT_USAGE);
    };
    let (verb, outcome) = match command {
        Command::Version => (
            "--version",
            Ok(format!("paseka-ummanu {}", paseka_contracts::BUILD_VERSION)),
        ),
        Command::Configured(verb, action, path) => (
            verb,
            Config::read(path.as_deref(), &env)
                .map_err(|e| refused(&e))
                .and_then(|config| action(&config)),
        ),
    };
    match outcome {
        Ok(line) => {
            let written = writeln!(std::io::stdout(), "{line}");
            ExitCode::from(if written.is_ok() { 0 } else { EXIT_FAILURE })
        }
        Err((code, reason)) => {
            let _ = writeln!(std::io::stderr(), "paseka-ummanu {verb}: {reason}");
            ExitCode::from(code)
        }
    }
}

/// The command of `args`; none for a usage error.
fn parse(args: &[OsString]) -> Option<Command> {
    let (verb, rest) = args.split_first()?;
    let path = match rest {
        [] => None,
        [flag, path] if flag == "--config" => Some(PathBuf::from(path)),
        _ => return None,
    };
    match verb.to_str()? {
        "--version" if rest.is_empty() => Some(Command::Version),
        "check" => Some(Command::Configured("check", check, path)),
        "run" => Some(Command::Configured("run", run, path)),
        _ => None,
    }
}

/// The variable `name` of the environment.
fn env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// The exit status and the reason of a refused config.
fn refused(error: &config::Error) -> (u8, String) {
    (EXIT_USAGE, error.to_string())
}

fn check(config: &Config) -> Result<String, (u8, String)> {
    let settings = Settings::read(config, &env)
        .map_err(|e| refused(&e))?
        .ok_or_else(|| (EXIT_FAILURE, ummanu::not_set_up()))?;
    ummanu::check(&settings).map_err(|reason| (EXIT_FAILURE, reason))
}

fn run(config: &Config) -> Result<String, (u8, String)> {
    let Some(settings) = ummanu_run::Settings::read(config, &env).map_err(|e| refused(&e))? else {
        return Ok("the ummanu integration is off: ummanu.url is unset".to_owned());
    };
    ummanu_run::run(&settings).map_err(|reason| (EXIT_FAILURE, reason))
}
