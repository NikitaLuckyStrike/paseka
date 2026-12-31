//! The engine's side of ummanu, the pipeline whose product owner the assistant can be (ADR-0204),
//! an owner-designed addition, not a port: its settings and the check of its connection, which
//! `paseka-ummanu` runs. `paseka-engine` links none of it.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use paseka_stash::{Store, valid_name};
use serde_json::{Value, json};

use crate::config::{self, Config, Fault, Setting};
use crate::mcp::{Connection, Endpoint, Refusal};
use crate::owner_turn::stash_dir;
use crate::tools::redact::{mask_credentials, mask_values};
use crate::tools::{char_byte, py_strip, squeeze};

/// Longest a check takes from connecting to its last answer.
pub const CHECK_DEADLINE: Duration = Duration::from_secs(10);
/// The address ummanu's server has unless its owner chose another port.
const DEFAULT_URL: &str = "http://127.0.0.1:8078/mcp";
/// Most characters shown of a tool error's code, and of its message.
const MAX_SHOWN: usize = 300;

/// The settings of an integration that is on.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Where ummanu's server for product owners listens.
    pub endpoint: Endpoint,
    /// The name of the stash entry with the token.
    pub secret: String,
    /// The directory of the owner's stash, `None` when neither the config nor the environment
    /// gives one.
    pub stash: Option<PathBuf>,
}

impl Settings {
    /// The settings of `config`, `None` while `ummanu.url` is unset.
    ///
    /// # Errors
    /// [`config::Error`] of a setting, a URL that is not on a loopback host or a name no stash
    /// entry can have.
    pub fn read(
        config: &Config,
        env: &dyn Fn(&str) -> Option<OsString>,
    ) -> Result<Option<Self>, config::Error> {
        let Some(url) = config.text(config::UMMANU_URL, env)? else {
            return Ok(None);
        };
        let endpoint = Endpoint::parse(&url).map_err(|rule| invalid(config::UMMANU_URL, rule))?;
        let secret = config
            .text(config::UMMANU_SECRET, env)?
            .unwrap_or_else(|| config::DEFAULT_UMMANU_SECRET.to_owned());
        if !valid_name(&secret) {
            return Err(invalid(
                config::UMMANU_SECRET,
                "must be 1 to 64 letters, digits, _, . or -",
            ));
        }
        Ok(Some(Self {
            endpoint,
            secret,
            stash: stash_dir(config, env)?,
        }))
    }

    /// The token as the stash holds it now, without surrounding white space.
    fn token(&self) -> Result<String, String> {
        let secret = &self.secret;
        let dir = self.stash.as_ref().ok_or_else(|| {
            format!(
                "no stash to read {secret} from: set stash.dir in the config file, then send the \
                 bot /secret {secret} with the token"
            )
        })?;
        let held = Store::new(dir).get(secret).map_err(|e| {
            format!(
                "cannot read {secret} from the stash: {e}; repair the stash, or send the bot \
                 /secret {secret} with the token again"
            )
        })?;
        match held.as_deref().map(py_strip) {
            Some(token) if !token.is_empty() => Ok(token.to_owned()),
            _ => Err(format!(
                "the stash has no {secret}: send the bot /secret {secret} with the token that \
                 `ummanu po-client add` printed"
            )),
        }
    }

    /// The line that tells the owner why ummanu gave no answer and what to do about it.
    fn explain(&self, refusal: &Refusal, token: &str) -> String {
        let (url, secret) = (&self.endpoint.url, &self.secret);
        match refusal {
            Refusal::Unreachable => format!(
                "nothing answers at {url}: start ummanu-po-mcp.service on ummanu's host, and the \
                 SSH tunnel when that is another host"
            ),
            Refusal::TimedOut => format!(
                "no answer from {url} within {} s: look at ummanu-po-mcp.service on ummanu's host \
                 and at the SSH tunnel, then check again",
                CHECK_DEADLINE.as_secs()
            ),
            Refusal::Token => format!(
                "{secret} in the stash holds a line break, so it is no token: send the bot \
                 /secret {secret} with the token alone"
            ),
            Refusal::Unauthorized => format!(
                "{url} refused the token in {secret} (401): make a new one with `ummanu po-client \
                 add` on ummanu's host and send the bot /secret {secret} with it"
            ),
            Refusal::Protocol => format!(
                "what answers at {url} is not ummanu's server for product owners: set ummanu.url \
                 to its address, by default {DEFAULT_URL}"
            ),
            Refusal::Tool(error) => {
                let (Some(code), Some(message)) =
                    (error["code"].as_str(), error["message"].as_str())
                else {
                    return self.explain(&Refusal::Protocol, token);
                };
                format!(
                    "ummanu answered the error {}: {}; the log of ummanu-po-mcp.service on \
                     ummanu's host tells more",
                    shown(code, token),
                    shown(message, token)
                )
            }
        }
    }
}

/// Why there is nothing to check while the integration is off.
pub fn not_set_up() -> String {
    format!(
        "the ummanu integration is not set up: set url under [ummanu] in the config file, by \
         default {DEFAULT_URL}, and send the bot /secret {} with the token",
        config::DEFAULT_UMMANU_SECRET
    )
}

/// Reads the products and the open sprints with the token of the stash; the line that counts
/// them.
///
/// # Errors
/// The line that names the reason and what to do; it never holds the token.
pub fn check(settings: &Settings) -> Result<String, String> {
    let token = settings.token()?;
    let (products, sprints) =
        counts(&settings.endpoint, &token).map_err(|refusal| settings.explain(&refusal, &token))?;
    Ok(format!(
        "ummanu answers at {}: products {products}, open sprints {sprints}",
        settings.endpoint.url
    ))
}

/// How many products and open sprints the server at `endpoint` has.
fn counts(endpoint: &Endpoint, token: &str) -> Result<(u64, u64), Refusal> {
    let ummanu = Connection::open("ummanu", endpoint, token, CHECK_DEADLINE)?;
    let products = ummanu.call("list_products", &json!({"limit": 1}))?;
    let sprints = ummanu.call("list_sprints", &json!({"status": "open", "limit": 1}))?;
    let past_limit = sprints["left_out"].as_u64().ok_or(Refusal::Protocol)?;
    Ok((
        listed(&products, "products")?,
        listed(&sprints, "sprints")?.saturating_add(past_limit),
    ))
}

/// The number of items `answer` lists under `key`.
fn listed(answer: &Value, key: &str) -> Result<u64, Refusal> {
    let items = answer[key].as_array().ok_or(Refusal::Protocol)?;
    Ok(items.len() as u64)
}

/// `text` of the server on one line, cut to [`MAX_SHOWN`] characters, without `token` or
/// anything shaped as a credential.
fn shown(text: &str, token: &str) -> String {
    let masked = mask_values(text, &[token.to_owned()]).into_owned();
    let line = squeeze(&mask_credentials(&masked).replace(char::is_control, " "));
    line[..char_byte(&line, MAX_SHOWN)].to_owned()
}

/// The refusal of the value of `setting`, which breaks `rule`.
fn invalid(setting: Setting, rule: &'static str) -> config::Error {
    config::Error::Item {
        key: setting.key.to_owned(),
        env: setting.env.to_owned(),
        fault: Fault::Invalid(rule),
    }
}
