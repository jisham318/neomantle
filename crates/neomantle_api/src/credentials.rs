//! Credentials: the Open Cloud API key and the `.ROBLOSECURITY` cookie source.

use std::fmt;
use std::sync::Arc;

/// Where the `.ROBLOSECURITY` cookie comes from.
///
/// The cookie is only resolved when a cookie route is actually selected (DESIGN §1.2), and at
/// most once per client, so a `Lazy` source that reads the Roblox Studio login never runs for a
/// deploy that the API key can do alone.
#[derive(Clone, Default)]
pub enum CookieSource {
    /// No cookie; cookie routes are unavailable.
    #[default]
    None,
    /// A cookie value, with or without the `_|WARNING:-DO-NOT-SHARE-THIS…|_` prefix.
    Value(String),
    /// Resolved on first need. Typically `CookieSource::lazy(neomantle_api::studio_cookie)`.
    Lazy(Arc<dyn Fn() -> Option<String> + Send + Sync>),
}

impl CookieSource {
    /// Wraps a resolver closure.
    pub fn lazy(resolve: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        CookieSource::Lazy(Arc::new(resolve))
    }

    /// Tries an environment-provided value first and the Roblox Studio login second, the
    /// lookup order of DESIGN §3.1. The Studio lookup stays lazy.
    pub fn value_or_studio(value: Option<String>) -> Self {
        match value.as_deref().and_then(normalize_cookie) {
            Some(v) => CookieSource::Value(v),
            None => CookieSource::lazy(studio_cookie),
        }
    }

    pub(crate) fn resolve(&self) -> Option<String> {
        match self {
            CookieSource::None => None,
            CookieSource::Value(v) => normalize_cookie(v),
            CookieSource::Lazy(f) => f().as_deref().and_then(normalize_cookie),
        }
    }
}

impl fmt::Debug for CookieSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CookieSource::None => f.write_str("CookieSource::None"),
            CookieSource::Value(_) => f.write_str("CookieSource::Value(<redacted>)"),
            CookieSource::Lazy(_) => f.write_str("CookieSource::Lazy(<resolver>)"),
        }
    }
}

/// The credentials a [`crate::RobloxClient`] works with. Either may be absent.
#[derive(Clone, Default)]
pub struct Credentials {
    /// Open Cloud API key (`x-api-key`).
    pub api_key: Option<String>,
    /// `.ROBLOSECURITY` cookie source.
    pub cookie: CookieSource,
}

impl Credentials {
    /// API key only; cookie routes will be unavailable.
    pub fn api_key(key: impl Into<String>) -> Self {
        Credentials {
            api_key: Some(key.into()),
            cookie: CookieSource::None,
        }
    }

    /// Cookie only.
    pub fn cookie(value: impl Into<String>) -> Self {
        Credentials {
            api_key: None,
            cookie: CookieSource::Value(value.into()),
        }
    }

    /// Replaces the cookie source.
    pub fn with_cookie(mut self, cookie: CookieSource) -> Self {
        self.cookie = cookie;
        self
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("cookie", &self.cookie)
            .finish()
    }
}

/// Cleans up a cookie as users paste it: surrounding whitespace and quotes, a leading
/// `.ROBLOSECURITY=` and anything after a `;` are removed. The `_|WARNING:-DO-NOT-SHARE-THIS…|_`
/// prefix is part of the value Roblox issues; a value given with or without it is sent exactly
/// as given (the prefix is neither added nor stripped). Returns `None` for an empty value.
pub fn normalize_cookie(raw: &str) -> Option<String> {
    let mut v = raw.trim();
    v = v.trim_matches(|c| c == '"' || c == '\'').trim();
    if let Some(rest) = v.strip_prefix(".ROBLOSECURITY=") {
        v = rest;
    }
    if let Some((first, _)) = v.split_once(';') {
        v = first;
    }
    let v = v.trim();
    if v.is_empty() || v.chars().any(|c| c.is_control()) {
        None
    } else {
        Some(v.to_owned())
    }
}

/// Reads the `.ROBLOSECURITY` cookie of the local Roblox Studio login, as Mantle's `rbx_cookie`
/// does: Windows Credential Manager (then the legacy registry key) on Windows, the Studio
/// cookie storage (then the legacy plist) on macOS, nothing elsewhere.
///
/// The underlying `rbx_cookie` crate also consults the `ROBLOSECURITY` environment variable
/// before the Studio stores. The value is never logged.
pub fn studio_cookie() -> Option<String> {
    let value = rbx_cookie::get_value()?;
    let value = normalize_cookie(&value);
    match &value {
        Some(_) => log::debug!("found a Roblox Studio login"),
        None => log::debug!("the Roblox Studio login was empty"),
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    const WARNING: &str = "_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_";

    #[test]
    fn cookie_with_and_without_prefix() {
        assert_eq!(normalize_cookie("ABC123"), Some("ABC123".to_owned()));
        let with = format!("{WARNING}ABC123");
        assert_eq!(normalize_cookie(&with), Some(with.clone()));
        assert_eq!(
            normalize_cookie(&format!("  .ROBLOSECURITY={with}; Domain=.roblox.com \n")),
            Some(with)
        );
        assert_eq!(normalize_cookie("\"ABC\""), Some("ABC".to_owned()));
        assert_eq!(normalize_cookie("   "), None);
        assert_eq!(normalize_cookie(""), None);
        assert_eq!(normalize_cookie("a\nb"), None);
    }

    #[test]
    fn debug_never_prints_values() {
        let creds = Credentials {
            api_key: Some("SECRET-KEY".to_owned()),
            cookie: CookieSource::Value("SECRET-COOKIE".to_owned()),
        };
        let text = format!("{creds:?}");
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains("redacted"));
        let lazy = format!("{:?}", CookieSource::lazy(|| Some("SECRET".to_owned())));
        assert!(!lazy.contains("SECRET"));
    }

    #[test]
    fn sources_resolve() {
        assert_eq!(CookieSource::None.resolve(), None);
        assert_eq!(
            CookieSource::Value(" abc ".to_owned()).resolve(),
            Some("abc".to_owned())
        );
        assert_eq!(
            CookieSource::lazy(|| Some("xyz".to_owned())).resolve(),
            Some("xyz".to_owned())
        );
        assert_eq!(CookieSource::lazy(|| None).resolve(), None);
        assert!(matches!(
            CookieSource::value_or_studio(Some("abc".to_owned())),
            CookieSource::Value(_)
        ));
        assert!(matches!(
            CookieSource::value_or_studio(Some("  ".to_owned())),
            CookieSource::Lazy(_)
        ));
    }
}
