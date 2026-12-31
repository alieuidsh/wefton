//! pi's configuration for one turn, in a private folder of the turn. The turn
//! talks to the relay on the host with a token for this turn only; the person's
//! key never comes here.

use std::path::Path;

/// The provider name wefton uses in pi's configuration.
const PROVIDER: &str = "wefton";

/// pi's own name for the request form it speaks to the relay, which translates
/// for a provider that speaks another one.
const API: &str = "openai-completions";

/// What the gateway side hands to a launch.
pub(crate) struct GatewayGrant {
    pub(crate) base_url: String,
    /// For this turn, this agent, this route and its models.
    pub(crate) token: String,
    pub(crate) model: String,
}

impl std::fmt::Debug for GatewayGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayGrant")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .field("model", &self.model)
            .finish()
    }
}

/// Writes pi's configuration into the turn's private folder. The token is in this file only:
/// not on the command line and not in the environment.
pub(crate) fn write_config(
    _consent: crate::app_entry::paid_models::PaidConsent,
    dir: &Path,
    grant: &GatewayGrant,
) -> std::io::Result<()> {
    use std::io::Write as _;
    let text = serde_json::json!({
        "providers": {
            PROVIDER: {
                "baseUrl": grant.base_url,
                "api": API,
                // Letters, digits, `-` and `_` only: pi reads a leading `$`
                // or `!` as a variable or a command.
                "apiKey": grant.token,
                // A provider behind the relay (Gemini) refuses the `store` field pi sends.
                "compat": {"supportsStore": false},
                "models": [{"id": grant.model}],
            }
        }
    })
    .to_string();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(dir.join("models.json"))?
        .write_all(text.as_bytes())
}

#[cfg(all(test, unix))]
#[path = "pi_launch_tests.rs"]
mod tests;
