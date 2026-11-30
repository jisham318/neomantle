//! Base URLs of every Roblox host the client talks to.

/// Base URLs (scheme + host, optional path prefix, no trailing slash) for each Roblox host.
///
/// [`Hosts::default`] is production. Tests use [`Hosts::all`] to point every host at one
/// `wiremock` server; each host then gets its own path prefix so mocks can tell them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts {
    /// `https://apis.roblox.com` — Open Cloud, `legacy-*` proxies, and a few cookie-only APIs.
    pub apis: String,
    /// `https://develop.roblox.com` — legacy universe / place configuration.
    pub develop: String,
    /// `https://badges.roblox.com` — badge reads (public) and cookie-route badge writes.
    pub badges: String,
    /// `https://publish.roblox.com` — cookie-route icon, thumbnail and badge-icon uploads.
    pub publish: String,
    /// `https://games.roblox.com` — public experience media list.
    pub games: String,
    /// `https://users.roblox.com` — cookie identity.
    pub users: String,
    /// `https://www.roblox.com` — legacy icon removal.
    pub www: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Hosts {
            apis: "https://apis.roblox.com".to_owned(),
            develop: "https://develop.roblox.com".to_owned(),
            badges: "https://badges.roblox.com".to_owned(),
            publish: "https://publish.roblox.com".to_owned(),
            games: "https://games.roblox.com".to_owned(),
            users: "https://users.roblox.com".to_owned(),
            www: "https://www.roblox.com".to_owned(),
        }
    }
}

impl Hosts {
    /// Points every host at `base`, each under its own path prefix:
    /// `{base}/apis`, `{base}/develop`, `{base}/badges`, `{base}/publish`, `{base}/games`,
    /// `{base}/users`, `{base}/www`.
    ///
    /// ```
    /// let hosts = neomantle_api::Hosts::all("http://127.0.0.1:9000/");
    /// assert_eq!(hosts.apis, "http://127.0.0.1:9000/apis");
    /// assert_eq!(hosts.develop, "http://127.0.0.1:9000/develop");
    /// ```
    pub fn all(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        let at = |prefix: &str| format!("{base}/{prefix}");
        Hosts {
            apis: at("apis"),
            develop: at("develop"),
            badges: at("badges"),
            publish: at("publish"),
            games: at("games"),
            users: at("users"),
            www: at("www"),
        }
    }

    /// Removes trailing slashes so URL building can always write `{host}/path`.
    pub(crate) fn normalized(mut self) -> Self {
        for host in [
            &mut self.apis,
            &mut self.develop,
            &mut self.badges,
            &mut self.publish,
            &mut self.games,
            &mut self.users,
            &mut self.www,
        ] {
            while host.ends_with('/') {
                host.pop();
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_production() {
        let h = Hosts::default();
        assert_eq!(h.apis, "https://apis.roblox.com");
        assert_eq!(h.www, "https://www.roblox.com");
    }

    #[test]
    fn all_prefixes_every_host() {
        let h = Hosts::all("http://localhost:1234");
        assert_eq!(h.badges, "http://localhost:1234/badges");
        assert_eq!(h.publish, "http://localhost:1234/publish");
        assert_eq!(h.games, "http://localhost:1234/games");
        assert_eq!(h.users, "http://localhost:1234/users");
        assert_eq!(h.www, "http://localhost:1234/www");
    }

    #[test]
    fn normalized_strips_slashes() {
        let h = Hosts {
            apis: "http://a//".to_owned(),
            ..Hosts::default()
        }
        .normalized();
        assert_eq!(h.apis, "http://a");
    }
}
