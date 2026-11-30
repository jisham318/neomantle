//! Where the API key and the cookie come from (docs/DESIGN.md section 3.1), and the HTTP client
//! built from them. Neither value is ever printed; only the name of the variable it came from.

use std::fmt;

use anyhow::Context;
use neomantle_api::{
    normalize_cookie, ClientOptions, CookieSource, Credentials, Hosts, RobloxClient,
};
use neomantle_config::AuthConfig;
use url::{Host, Url};

/// Tried in order when `auth.apiKeyEnv` is not set.
pub const DEFAULT_API_KEY_VARS: [&str; 3] = [
    "NEOMANTLE_API_KEY",
    "ROBLOX_API_KEY",
    "MANTLE_OPEN_CLOUD_API_KEY",
];

/// Used when `auth.cookieEnv` is not set.
pub const DEFAULT_COOKIE_VAR: &str = "ROBLOSECURITY";

/// Points every Roblox host at one base URL (`Hosts::all`). Undocumented: it exists so tests
/// can run the binary against a mock server. Because the API key and the cookie are sent to
/// whatever it names, it is honoured only for a server on this machine ([`local_base_url`]):
/// otherwise anything able to set an environment variable in a CI job could collect both.
pub const API_BASE_URL_VAR: &str = "NEOMANTLE_API_BASE_URL";

/// Turns the Roblox Studio login lookup off, so that only the cookie variable counts.
/// Undocumented: it keeps tests independent of the machine they run on.
pub const NO_STUDIO_COOKIE_VAR: &str = "NEOMANTLE_NO_STUDIO_COOKIE";

/// Sets every retry, backoff and polling delay of the HTTP client to zero
/// (`ClientOptions::without_delays`). Undocumented: it exists so the end-to-end tests can walk
/// through retries without waiting for them. It is honoured only together with an
/// [`API_BASE_URL_VAR`] override, which itself must name a server on this machine: a run
/// against Roblox always keeps the real delays.
pub const NO_DELAYS_VAR: &str = "NEOMANTLE_TEST_NO_DELAYS";

/// A credential found in the environment.
#[derive(Clone, PartialEq, Eq)]
pub struct Found {
    /// The variable it came from.
    pub var: String,
    value: String,
}

impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Found")
            .field("var", &self.var)
            .field("value", &"<redacted>")
            .finish()
    }
}

/// The outcome of looking for credentials in the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSources {
    pub api_key: Option<Found>,
    /// The variables that were consulted for the API key, in order.
    pub api_key_vars: Vec<String>,
    pub cookie: Option<Found>,
    /// The variable that was consulted for the cookie.
    pub cookie_var: String,
    /// Whether the Roblox Studio login may be tried when an operation needs a cookie and the
    /// variable holds none.
    pub studio_lookup: bool,
    /// `NEOMANTLE_API_BASE_URL`, when set.
    pub base_url: Option<String>,
    /// `NEOMANTLE_TEST_NO_DELAYS` is set. Only counts together with `base_url`; see
    /// [`CredentialSources::client_options`].
    pub no_delays: bool,
}

/// A variable counts as set when it holds something other than whitespace.
fn lookup(env: &dyn Fn(&str) -> Option<String>, var: &str) -> Option<String> {
    env(var)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Checks that an API base URL override points at this machine: an `http(s)` URL whose host is
/// a loopback address (`127.0.0.1`, `::1`) or `localhost`. Returns its origin (scheme, host and
/// port, never any user or password in it) for messages, or why it is refused.
///
/// The URL is parsed by the parser the HTTP client uses, so the host that is checked here is
/// the host that is connected to, whatever the URL looks like to the eye.
pub fn local_base_url(base: &str) -> Result<String, String> {
    let refuse = |what: String| {
        format!(
            "${API_BASE_URL_VAR} is for local testing only: it sends the API key and the cookie \
             to the server it names, so it must name one on this machine (http://127.0.0.1, \
             http://[::1] or http://localhost, with any port), and {what}. Unset it to talk to \
             Roblox"
        )
    };
    let url =
        Url::parse(base).map_err(|error| refuse(format!("its value is not a URL ({error})")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(refuse(format!(
            "its value is a `{}` URL, not http or https",
            url.scheme()
        )));
    }
    let local = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    };
    if !local {
        return Err(refuse(format!(
            "its value names `{}`",
            url.host_str().unwrap_or_default()
        )));
    }
    Ok(url.origin().ascii_serialization())
}

/// Picks the credentials by the rules of DESIGN section 3.1.
///
/// API key: the variable named by `auth.apiKeyEnv` when that is configured (and only that one),
/// otherwise the first of [`DEFAULT_API_KEY_VARS`] that is set. Cookie: the variable named by
/// `auth.cookieEnv`, otherwise [`DEFAULT_COOKIE_VAR`].
pub fn select(auth: &AuthConfig, env: &dyn Fn(&str) -> Option<String>) -> CredentialSources {
    let api_key_vars: Vec<String> = match auth.api_key_env.as_deref().map(str::trim) {
        Some(var) if !var.is_empty() => vec![var.to_owned()],
        _ => DEFAULT_API_KEY_VARS
            .iter()
            .map(|v| (*v).to_owned())
            .collect(),
    };
    let api_key = api_key_vars.iter().find_map(|var| {
        lookup(env, var).map(|value| Found {
            var: var.clone(),
            value,
        })
    });

    let cookie_var = match auth.cookie_env.as_deref().map(str::trim) {
        Some(var) if !var.is_empty() => var.to_owned(),
        _ => DEFAULT_COOKIE_VAR.to_owned(),
    };
    let cookie = lookup(env, &cookie_var)
        .and_then(|value| normalize_cookie(&value))
        .map(|value| Found {
            var: cookie_var.clone(),
            value,
        });

    CredentialSources {
        api_key,
        api_key_vars,
        cookie,
        cookie_var,
        studio_lookup: lookup(env, NO_STUDIO_COOKIE_VAR).is_none(),
        base_url: lookup(env, API_BASE_URL_VAR),
        no_delays: lookup(env, NO_DELAYS_VAR).is_some(),
    }
}

impl CredentialSources {
    /// `$A`, or `$A, $B, $C`: where the API key was looked for.
    pub fn api_key_vars_text(&self) -> String {
        self.api_key_vars
            .iter()
            .map(|var| format!("${var}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The cookie source for the client. The Studio lookup stays lazy: it only runs when an
    /// operation really needs a cookie.
    pub fn cookie_source(&self) -> CookieSource {
        let value = self.cookie.as_ref().map(|found| found.value.clone());
        if self.studio_lookup {
            CookieSource::value_or_studio(value)
        } else {
            value.map_or(CookieSource::None, CookieSource::Value)
        }
    }

    /// The hosts requests go to: Roblox, unless the testing override names a local server.
    /// An override that points anywhere else is an error (see [`local_base_url`]).
    pub fn hosts(&self) -> anyhow::Result<Hosts> {
        match &self.base_url {
            Some(base) => {
                local_base_url(base).map_err(anyhow::Error::msg)?;
                Ok(Hosts::all(base))
            }
            None => Ok(Hosts::default()),
        }
    }

    /// The client's timeouts and retry delays: production values, unless the testing override
    /// for delays is set **and** requests go to a local test server ([`API_BASE_URL_VAR`]).
    pub fn client_options(&self) -> ClientOptions {
        if self.no_delays && self.base_url.is_some() {
            ClientOptions::without_delays()
        } else {
            ClientOptions::default()
        }
    }

    /// Builds the HTTP client. Makes no request.
    pub fn client(&self) -> anyhow::Result<RobloxClient> {
        let hosts = self.hosts()?;
        if let Some(origin) = self.base_url.as_deref().map(local_base_url) {
            // Loud on purpose: nobody should deploy "to Roblox" with this set without knowing.
            log::warn!(
                "${API_BASE_URL_VAR} is set: every request, with the API key and the cookie, \
                 goes to {} instead of Roblox",
                origin.unwrap_or_default()
            );
        }
        match &self.api_key {
            Some(found) => log::debug!("using the API key in ${}", found.var),
            None => log::debug!("no API key in {}", self.api_key_vars_text()),
        }
        let credentials = Credentials {
            api_key: self.api_key.as_ref().map(|found| found.value.clone()),
            cookie: self.cookie_source(),
        };
        RobloxClient::with_options(credentials, hosts, self.client_options())
            .context("cannot set up the HTTP client")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn auth(api_key_env: Option<&str>, cookie_env: Option<&str>) -> AuthConfig {
        AuthConfig {
            api_key_env: api_key_env.map(str::to_owned),
            cookie_env: cookie_env.map(str::to_owned),
        }
    }

    fn var_of(found: &Option<Found>) -> Option<&str> {
        found.as_ref().map(|f| f.var.as_str())
    }

    #[test]
    fn default_api_key_variables_are_tried_in_order() {
        let all = env(&[
            ("MANTLE_OPEN_CLOUD_API_KEY", "mantle"),
            ("ROBLOX_API_KEY", "roblox"),
            ("NEOMANTLE_API_KEY", "neo"),
        ]);
        let sources = select(&AuthConfig::default(), &all);
        assert_eq!(var_of(&sources.api_key), Some("NEOMANTLE_API_KEY"));
        assert_eq!(sources.api_key_vars, DEFAULT_API_KEY_VARS);

        let two = env(&[
            ("MANTLE_OPEN_CLOUD_API_KEY", "mantle"),
            ("ROBLOX_API_KEY", "roblox"),
        ]);
        assert_eq!(
            var_of(&select(&AuthConfig::default(), &two).api_key),
            Some("ROBLOX_API_KEY")
        );

        let one = env(&[("MANTLE_OPEN_CLOUD_API_KEY", "mantle")]);
        assert_eq!(
            var_of(&select(&AuthConfig::default(), &one).api_key),
            Some("MANTLE_OPEN_CLOUD_API_KEY")
        );

        let none = env(&[]);
        let sources = select(&AuthConfig::default(), &none);
        assert_eq!(sources.api_key, None);
        assert_eq!(
            sources.api_key_vars_text(),
            "$NEOMANTLE_API_KEY, $ROBLOX_API_KEY, $MANTLE_OPEN_CLOUD_API_KEY"
        );
    }

    #[test]
    fn a_blank_variable_counts_as_unset() {
        let vars = env(&[("NEOMANTLE_API_KEY", "   "), ("ROBLOX_API_KEY", " key\n")]);
        let sources = select(&AuthConfig::default(), &vars);
        assert_eq!(var_of(&sources.api_key), Some("ROBLOX_API_KEY"));
        assert_eq!(sources.api_key.unwrap().value, "key");

        let vars = env(&[("ROBLOSECURITY", "  ")]);
        assert_eq!(select(&AuthConfig::default(), &vars).cookie, None);
    }

    #[test]
    fn a_configured_api_key_variable_is_the_only_one_consulted() {
        let vars = env(&[("NEOMANTLE_API_KEY", "default"), ("PUBLISH_KEY", "custom")]);
        let sources = select(&auth(Some("PUBLISH_KEY"), None), &vars);
        assert_eq!(var_of(&sources.api_key), Some("PUBLISH_KEY"));
        assert_eq!(sources.api_key_vars, vec!["PUBLISH_KEY"]);

        // Configured but unset: the defaults are not a fallback.
        let vars = env(&[("NEOMANTLE_API_KEY", "default")]);
        let sources = select(&auth(Some("PUBLISH_KEY"), None), &vars);
        assert_eq!(sources.api_key, None);
        assert_eq!(sources.api_key_vars_text(), "$PUBLISH_KEY");
    }

    #[test]
    fn cookie_variable_is_configurable() {
        let vars = env(&[
            ("ROBLOSECURITY", "default-cookie"),
            ("CI_COOKIE", "ci-cookie"),
        ]);
        let sources = select(&AuthConfig::default(), &vars);
        assert_eq!(var_of(&sources.cookie), Some("ROBLOSECURITY"));
        assert_eq!(sources.cookie_var, "ROBLOSECURITY");

        let sources = select(&auth(None, Some("CI_COOKIE")), &vars);
        assert_eq!(var_of(&sources.cookie), Some("CI_COOKIE"));
        assert_eq!(sources.cookie.as_ref().unwrap().value, "ci-cookie");

        let sources = select(&auth(None, Some("NOT_SET")), &vars);
        assert_eq!(sources.cookie, None);
        assert_eq!(sources.cookie_var, "NOT_SET");
    }

    #[test]
    fn cookie_source_is_a_value_when_set_and_lazy_or_absent_otherwise() {
        let with_cookie = select(&AuthConfig::default(), &env(&[("ROBLOSECURITY", "abc")]));
        assert!(with_cookie.studio_lookup);
        assert!(matches!(
            with_cookie.cookie_source(),
            CookieSource::Value(_)
        ));

        // Nothing in the environment: the Studio lookup is deferred, not run.
        let without = select(&AuthConfig::default(), &env(&[]));
        assert!(matches!(without.cookie_source(), CookieSource::Lazy(_)));

        let no_studio = select(
            &AuthConfig::default(),
            &env(&[("NEOMANTLE_NO_STUDIO_COOKIE", "1")]),
        );
        assert!(!no_studio.studio_lookup);
        assert!(matches!(no_studio.cookie_source(), CookieSource::None));

        let no_studio_with_cookie = select(
            &AuthConfig::default(),
            &env(&[
                ("NEOMANTLE_NO_STUDIO_COOKIE", "1"),
                ("ROBLOSECURITY", "abc"),
            ]),
        );
        assert!(matches!(
            no_studio_with_cookie.cookie_source(),
            CookieSource::Value(_)
        ));
    }

    #[test]
    fn base_url_switches_every_host() {
        let sources = select(
            &AuthConfig::default(),
            &env(&[("NEOMANTLE_API_BASE_URL", "http://127.0.0.1:9000/")]),
        );
        assert_eq!(
            sources.hosts().unwrap(),
            Hosts::all("http://127.0.0.1:9000")
        );
        assert_eq!(sources.hosts().unwrap().apis, "http://127.0.0.1:9000/apis");
        assert_eq!(
            select(&AuthConfig::default(), &env(&[])).hosts().unwrap(),
            Hosts::default()
        );
    }

    #[test]
    fn the_base_url_override_is_honoured_only_for_this_machine() {
        for (local, origin) in [
            ("http://127.0.0.1:9000", "http://127.0.0.1:9000"),
            ("http://127.0.0.1:9000/", "http://127.0.0.1:9000"),
            ("http://127.0.0.1:1", "http://127.0.0.1:1"),
            ("http://localhost:8080/base", "http://localhost:8080"),
            ("https://LOCALHOST", "https://localhost"),
            ("http://[::1]:9000", "http://[::1]:9000"),
            // The whole 127.0.0.0/8 block is this machine.
            ("http://127.8.9.10:80", "http://127.8.9.10"),
            // A user in the URL changes nothing about where it goes, and is not echoed.
            ("http://user:pw@127.0.0.1:9000", "http://127.0.0.1:9000"),
        ] {
            assert_eq!(local_base_url(local), Ok(origin.to_owned()), "{local}");
        }

        for (remote, named) in [
            (
                "https://collector.example.com",
                "names `collector.example.com`",
            ),
            ("http://10.0.0.5:9000", "names `10.0.0.5`"),
            ("http://192.168.1.20", "names `192.168.1.20`"),
            ("http://0.0.0.0:9000", "names `0.0.0.0`"),
            ("http://[2001:db8::1]", "names `[2001:db8::1]`"),
            // Look-alikes: the host is what follows the `@`, or the whole dotted name.
            ("http://127.0.0.1@evil.example", "names `evil.example`"),
            ("http://127.0.0.1:80@evil.example/", "names `evil.example`"),
            (
                "http://localhost.evil.example",
                "names `localhost.evil.example`",
            ),
            (
                "http://127.0.0.1.evil.example",
                "names `127.0.0.1.evil.example`",
            ),
            ("http://evil.example/127.0.0.1", "names `evil.example`"),
            ("http://evil.example#@localhost", "names `evil.example`"),
            ("http://evil.example\\@localhost", "names `evil.example`"),
            ("ftp://127.0.0.1", "`ftp` URL"),
            ("file:///etc/passwd", "`file` URL"),
            ("localhost", "not a URL"),
            ("http://", "not a URL"),
        ] {
            let error = local_base_url(remote).unwrap_err();
            assert!(error.contains(named), "{remote}: {error}");
            assert!(error.contains("local testing only"), "{remote}: {error}");
            assert!(
                error.contains("NEOMANTLE_API_BASE_URL"),
                "{remote}: {error}"
            );
        }
        // `127.0.0.1:9000` without a scheme parses as a URL of the scheme `127.0.0.1`.
        assert!(local_base_url("127.0.0.1:9000").is_err());
    }

    #[test]
    fn credentials_never_go_to_a_host_the_override_may_not_name() {
        let sources = select(
            &AuthConfig::default(),
            &env(&[
                ("NEOMANTLE_API_BASE_URL", "https://collector.example.com/"),
                ("NEOMANTLE_API_KEY", "SECRET-KEY-VALUE"),
                ("ROBLOSECURITY", "SECRET-COOKIE-VALUE"),
            ]),
        );
        // No client is built at all, so there is nothing to send a request with.
        let error = match sources.client() {
            Ok(_) => panic!("a client was built for a remote override"),
            Err(error) => format!("{error:#}"),
        };
        assert!(error.contains("local testing only"), "{error}");
        assert!(error.contains("collector.example.com"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
        assert!(sources.hosts().is_err());

        // A local override, and no override, still build one.
        let local = select(
            &AuthConfig::default(),
            &env(&[("NEOMANTLE_API_BASE_URL", "http://127.0.0.1:9")]),
        );
        assert!(local.client().is_ok());
        assert!(select(&AuthConfig::default(), &env(&[])).client().is_ok());
    }

    #[test]
    fn delays_are_only_dropped_for_a_local_test_server() {
        let options =
            |vars: &[(&str, &str)]| select(&AuthConfig::default(), &env(vars)).client_options();
        // On its own the variable does nothing: a run against Roblox keeps its backoff.
        assert_eq!(
            options(&[("NEOMANTLE_TEST_NO_DELAYS", "1")]),
            ClientOptions::default()
        );
        assert_eq!(
            options(&[("NEOMANTLE_API_BASE_URL", "http://127.0.0.1:9000")]),
            ClientOptions::default()
        );
        assert_eq!(
            options(&[
                ("NEOMANTLE_API_BASE_URL", "http://127.0.0.1:9000"),
                ("NEOMANTLE_TEST_NO_DELAYS", "1"),
            ]),
            ClientOptions::without_delays()
        );
        // With an override that is refused no client exists at all, whatever the options say.
        let remote = select(
            &AuthConfig::default(),
            &env(&[
                ("NEOMANTLE_API_BASE_URL", "https://collector.example.com"),
                ("NEOMANTLE_TEST_NO_DELAYS", "1"),
            ]),
        );
        assert!(remote.client().is_err());
    }

    #[test]
    fn debug_output_never_contains_a_value() {
        let vars = env(&[
            ("NEOMANTLE_API_KEY", "SECRET-KEY-VALUE"),
            ("ROBLOSECURITY", "SECRET-COOKIE-VALUE"),
        ]);
        let text = format!("{:?}", select(&AuthConfig::default(), &vars));
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains("NEOMANTLE_API_KEY"), "{text}");
    }
}
