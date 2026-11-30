//! The crate's error type and the tolerant parser for Roblox error bodies.

use serde_json::Value;

/// Result alias used throughout the crate.
pub type ApiResult<T> = Result<T, ApiError>;

/// Everything that can go wrong when talking to Roblox.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    /// No configured credential can perform the operation. `message` tells the user exactly
    /// what to add; `scopes` lists the API-key scopes to grant.
    #[error("{message}")]
    MissingAuth {
        /// Human name of the operation ("updating universe settings").
        operation: String,
        /// API-key scopes that would make the operation possible (the missing ones when the
        /// key was introspected, otherwise all the operation needs).
        scopes: Vec<String>,
        /// Whether a `.ROBLOSECURITY` cookie would also work.
        cookie_supported: bool,
        /// Full, user-facing explanation.
        message: String,
    },

    /// Roblox answered with a non-success status.
    #[error("{method} {url} failed with HTTP {status}: {message}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Request method.
        method: String,
        /// Request URL (never contains credentials).
        url: String,
        /// Message extracted from the error body.
        message: String,
        /// Error code extracted from the body, as text (`"INVALID_ARGUMENT"`, `"0"`,
        /// `"DuplicateProductName"`).
        code: Option<String>,
    },

    /// The cookie was rejected (redirect to the login page, or 401 on the identity endpoint).
    #[error(
        "the .ROBLOSECURITY cookie is invalid or expired; set a fresh value or log in to Roblox Studio again"
    )]
    InvalidCookie,

    /// A request or a long-running operation did not finish in time.
    #[error("{what} timed out after {seconds} s")]
    Timeout {
        /// What timed out (`"POST https://…"` or `"waiting for asset upload"`).
        what: String,
        /// The time limit that was exceeded.
        seconds: u64,
    },

    /// The request could not be sent or the response could not be read.
    #[error("{method} {url} could not be completed: {message}")]
    Transport {
        /// Request method.
        method: String,
        /// Request URL.
        url: String,
        /// Description of the failure.
        message: String,
    },

    /// A success response did not have the expected shape.
    #[error("unexpected response from {method} {url}: {message}")]
    Decode {
        /// Request method.
        method: String,
        /// Request URL.
        url: String,
        /// What was wrong.
        message: String,
    },

    /// A long-running operation finished with an error, or a batch call reported failures.
    #[error("{operation} failed: {message}")]
    OperationFailed {
        /// What was being done.
        operation: String,
        /// Message reported by Roblox.
        message: String,
        /// Error code reported by Roblox, if any.
        code: Option<String>,
    },

    /// The caller passed something that cannot be sent (unsupported file type, bad public key).
    #[error("{0}")]
    InvalidInput(String),

    /// A local file could not be read.
    #[error("could not read {path}: {message}")]
    File {
        /// The path that was read.
        path: String,
        /// The I/O error.
        message: String,
    },
}

impl ApiError {
    /// HTTP status of an [`ApiError::Http`], otherwise `None`.
    pub fn status(&self) -> Option<u16> {
        match self {
            ApiError::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Error code reported by Roblox, if the body carried one.
    pub fn code(&self) -> Option<&str> {
        match self {
            ApiError::Http { code, .. } | ApiError::OperationFailed { code, .. } => code.as_deref(),
            _ => None,
        }
    }

    /// HTTP 400.
    pub fn is_bad_request(&self) -> bool {
        self.status() == Some(400)
    }

    /// HTTP 401.
    pub fn is_unauthorized(&self) -> bool {
        self.status() == Some(401)
    }

    /// HTTP 403.
    pub fn is_forbidden(&self) -> bool {
        self.status() == Some(403)
    }

    /// HTTP 404, or an Open Cloud `NOT_FOUND` code.
    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404) || self.code() == Some("NOT_FOUND")
    }

    /// HTTP 409 (duplicate name, place open in Team Create, stale draft hash, …).
    pub fn is_conflict(&self) -> bool {
        self.status() == Some(409)
    }

    /// HTTP 429 that survived every retry.
    pub fn is_rate_limited(&self) -> bool {
        self.status() == Some(429)
    }

    /// True for errors caused by missing or rejected credentials.
    pub fn is_auth(&self) -> bool {
        matches!(self, ApiError::MissingAuth { .. } | ApiError::InvalidCookie)
            || self.is_credential_rejection()
    }

    /// True when Roblox said that the API key itself may not do this: 401, or 403 with
    /// `Scope not authorized` / `INSUFFICIENT_SCOPE`, or the Assets API's `PERMISSION_DENIED`
    /// with `User not authenticated`.
    ///
    /// This is the test for falling back to the cookie route when introspection verified that
    /// the key holds the operation's scopes (DESIGN §3.3). It deliberately leaves out 403s
    /// about the *resource* ("you do not have permission to spend this group's funds", "you
    /// are not authorized to configure this universe"): those are not fixed by another
    /// credential, and repeating the request as the cookie's user could act with somebody
    /// else's identity and funds.
    pub fn is_scope_rejection(&self) -> bool {
        let ApiError::Http {
            status,
            message,
            code,
            ..
        } = self
        else {
            return false;
        };
        match status {
            401 => true,
            403 => {
                let code = code.as_deref().unwrap_or("");
                let m = message.to_ascii_lowercase();
                code.eq_ignore_ascii_case("INSUFFICIENT_SCOPE")
                    || m.contains("insufficient_scope")
                    || m.contains("scope not authorized")
                    || (code.eq_ignore_ascii_case("PERMISSION_DENIED")
                        && m.contains("user not authenticated"))
            }
            _ => false,
        }
    }

    /// True when an API-key request was refused for a reason another credential might fix:
    /// 401, or 403 with an insufficient-scope / not-authorised style body. This is the broad
    /// test; it decides the fallback to the cookie route only while the key's scopes are
    /// unknown (introspection failed, DESIGN §3.2). With verified scopes the narrower
    /// [`ApiError::is_scope_rejection`] is used.
    pub fn is_credential_rejection(&self) -> bool {
        let ApiError::Http {
            status,
            message,
            code,
            ..
        } = self
        else {
            return false;
        };
        match status {
            401 => true,
            403 => {
                let code = code.as_deref().unwrap_or("");
                if matches!(
                    code,
                    "INSUFFICIENT_SCOPE" | "PERMISSION_DENIED" | "UNAUTHENTICATED"
                ) {
                    return true;
                }
                let m = message.to_ascii_lowercase();
                [
                    "scope",
                    "not authorized",
                    "not authorised",
                    "unauthorized",
                    "not authenticated",
                    "api key",
                    "apikey",
                    "permission",
                    "authorization has been denied",
                ]
                .iter()
                .any(|needle| m.contains(needle))
            }
            _ => false,
        }
    }
}

/// Message and code extracted from an error response body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedError {
    pub message: String,
    pub code: Option<String>,
}

fn scalar_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn field<'a>(obj: &'a serde_json::Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|n| obj.get(*n))
}

fn text_field(obj: &serde_json::Map<String, Value>, names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| obj.get(*n).and_then(scalar_to_string))
}

const MAX_RAW_MESSAGE: usize = 400;

fn truncate(s: &str) -> String {
    if s.chars().count() <= MAX_RAW_MESSAGE {
        s.to_owned()
    } else {
        let cut: String = s.chars().take(MAX_RAW_MESSAGE).collect();
        format!("{cut}…")
    }
}

fn html_title(body: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open_end = start + lower[start..].find('>')? + 1;
    let end = open_end + lower[open_end..].find("</title")?;
    let title = body.get(open_end..end)?.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

fn status_text(status: u16) -> String {
    let reason = match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "no error message in the response",
    };
    reason.to_owned()
}

/// Parses a Roblox error body, trying the documented shapes in the order of DESIGN §3.5:
/// `errors[]` → `errors{}` → `code`/`message` → `error`/`message` → nested `error{}` →
/// `errorCode`/`errorMessage` → `title`/`detail` → raw text.
pub(crate) fn parse_error_body(status: u16, body: &[u8]) -> ParsedError {
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    if text.is_empty() {
        return ParsedError {
            message: status_text(status),
            code: None,
        };
    }

    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) {
        if let Some(parsed) = parse_error_object(&obj) {
            return parsed;
        }
    }

    if text.starts_with('<') {
        let message = match html_title(text) {
            Some(title) => format!("{} ({title})", status_text(status)),
            None => status_text(status),
        };
        return ParsedError {
            message,
            code: None,
        };
    }

    ParsedError {
        message: truncate(text),
        code: None,
    }
}

fn parse_error_object(obj: &serde_json::Map<String, Value>) -> Option<ParsedError> {
    // 1. Gateway and legacy web APIs: {"errors":[{"code":0,"message":"..."}]}
    if let Some(Value::Array(items)) = obj.get("errors") {
        let mut messages = Vec::new();
        let mut code = None;
        for item in items {
            match item {
                Value::Object(e) => {
                    if code.is_none() {
                        code = text_field(e, &["code", "Code", "errorCode"]);
                    }
                    if let Some(m) = text_field(
                        e,
                        &["message", "Message", "userFacingMessage", "errorMessage"],
                    ) {
                        messages.push(m);
                    }
                }
                other => {
                    if let Some(m) = scalar_to_string(other) {
                        messages.push(m);
                    }
                }
            }
        }
        if !messages.is_empty() || code.is_some() {
            let message = if messages.is_empty() {
                format!("error code {}", code.as_deref().unwrap_or("?"))
            } else {
                messages.join("; ")
            };
            return Some(ParsedError { message, code });
        }
    }

    // 2. Validation errors: {"errors":{"assetId":["The value 'a' is not valid."]},"title":...}
    if let Some(Value::Object(fields)) = obj.get("errors") {
        let mut parts = Vec::new();
        for (name, problems) in fields {
            let joined = match problems {
                Value::Array(list) => list
                    .iter()
                    .filter_map(scalar_to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                other => scalar_to_string(other).unwrap_or_default(),
            };
            if joined.is_empty() {
                parts.push(name.clone());
            } else {
                parts.push(format!("{name}: {joined}"));
            }
        }
        if !parts.is_empty() {
            return Some(ParsedError {
                message: parts.join("; "),
                code: None,
            });
        }
    }

    // 3. Open Cloud v2, Assets API, v1 form 2: {"code":"INVALID_ARGUMENT","message":"..."}
    // 4. Open Cloud v1 form 1: {"error":"INVALID_ARGUMENT","message":"..."}
    if let Some(message) = text_field(obj, &["message", "Message"]) {
        let code = field(obj, &["code", "error", "Code"]).and_then(scalar_to_string);
        return Some(ParsedError { message, code });
    }

    // 4b. Nested (asset-permissions-api): {"error":{"code":"CannotManageAsset","message":"..."}}
    if let Some(Value::Object(inner)) = obj.get("error") {
        if let Some(parsed) = parse_error_object(inner) {
            return Some(parsed);
        }
    }

    // 5. Game passes / developer products: {"errorCode":"...","errorMessage":"...","field","hint"}
    if obj.contains_key("errorCode") || obj.contains_key("errorMessage") {
        let code = text_field(obj, &["errorCode"]);
        let mut message = text_field(obj, &["errorMessage"])
            .or_else(|| code.clone())
            .unwrap_or_else(|| "unknown error".to_owned());
        if let Some(f) = text_field(obj, &["field"]) {
            message.push_str(&format!(" (field: {f})"));
        }
        if let Some(h) = text_field(obj, &["hint"]) {
            message.push_str(&format!(" (hint: {h})"));
        }
        return Some(ParsedError { message, code });
    }

    // 6. RFC 7807 problem details: {"type","title","status","detail"}
    let title = text_field(obj, &["title", "Title"]);
    let detail = text_field(obj, &["detail", "Detail"]);
    match (title, detail) {
        (Some(t), Some(d)) => {
            return Some(ParsedError {
                message: format!("{t}: {d}"),
                code: None,
            })
        }
        (Some(m), None) | (None, Some(m)) => {
            return Some(ParsedError {
                message: m,
                code: None,
            })
        }
        (None, None) => {}
    }

    // A bare code with no message at all.
    field(obj, &["code", "error"])
        .and_then(scalar_to_string)
        .map(|code| ParsedError {
            message: format!("error code {code}"),
            code: Some(code),
        })
}

/// Message and code of an `Operation.error` / `Status` object.
pub(crate) fn parse_status_value(value: &Value) -> ParsedError {
    match value {
        Value::Object(obj) => parse_error_object(obj).unwrap_or_else(|| ParsedError {
            message: truncate(&value.to_string()),
            code: None,
        }),
        other => ParsedError {
            message: scalar_to_string(other).unwrap_or_else(|| "unknown error".to_owned()),
            code: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn parse(status: u16, body: &str) -> (String, Option<String>) {
        let p = parse_error_body(status, body.as_bytes());
        (p.message, p.code)
    }

    #[test]
    fn gateway_errors_array() {
        assert_eq!(
            parse(
                403,
                r#"{"errors":[{"code":0,"message":"Scope not authorized."}]}"#
            ),
            ("Scope not authorized.".to_owned(), Some("0".to_owned()))
        );
        assert_eq!(
            parse(
                400,
                r#"{"errors":[{"code":18,"message":"Cost mismatch"},{"code":3,"message":"Other"}]}"#
            ),
            ("Cost mismatch; Other".to_owned(), Some("18".to_owned()))
        );
        assert_eq!(
            parse(400, r#"{"errors":[{"code":7}]}"#),
            ("error code 7".to_owned(), Some("7".to_owned()))
        );
    }

    #[test]
    fn validation_errors_object() {
        assert_eq!(
            parse(
                400,
                r#"{"errors":{"assetId":["The value 'a' is not valid."]},"type":"x","title":"One or more validation errors occurred.","status":400}"#
            ),
            ("assetId: The value 'a' is not valid.".to_owned(), None)
        );
    }

    #[test]
    fn code_and_message() {
        assert_eq!(
            parse(
                403,
                r#"{"code":"PERMISSION_DENIED","message":"User not authenticated"}"#
            ),
            (
                "User not authenticated".to_owned(),
                Some("PERMISSION_DENIED".to_owned())
            )
        );
        assert_eq!(
            parse(400, r#"{"code":3,"message":"bad","details":[]}"#),
            ("bad".to_owned(), Some("3".to_owned()))
        );
    }

    #[test]
    fn error_and_message() {
        assert_eq!(
            parse(
                400,
                r#"{"error":"INVALID_ARGUMENT","message":"Invalid cursor.","errorDetails":[]}"#
            ),
            (
                "Invalid cursor.".to_owned(),
                Some("INVALID_ARGUMENT".to_owned())
            )
        );
    }

    #[test]
    fn nested_error_object() {
        assert_eq!(
            parse(
                403,
                r#"{"error":{"code":"CannotManageAsset","message":"The requester cannot manage the asset."}}"#
            ),
            (
                "The requester cannot manage the asset.".to_owned(),
                Some("CannotManageAsset".to_owned())
            )
        );
        // A nested code without a message still yields the code.
        assert_eq!(
            parse(400, r#"{"error":{"code":"InvalidRequest"}}"#),
            (
                "error code InvalidRequest".to_owned(),
                Some("InvalidRequest".to_owned())
            )
        );
        // An empty nested object falls through to the raw text.
        assert_eq!(
            parse(400, r#"{"error":{}}"#),
            (r#"{"error":{}}"#.to_owned(), None)
        );
        // The same shape inside an `Operation.error`.
        let status = parse_status_value(&serde_json::json!({
            "error": {"code": "CannotManageAsset", "message": "nope"}
        }));
        assert_eq!(status.message, "nope");
        assert_eq!(status.code.as_deref(), Some("CannotManageAsset"));
    }

    #[test]
    fn error_code_and_error_message() {
        assert_eq!(
            parse(
                409,
                r#"{"errorCode":"DuplicateProductName","errorMessage":"Name taken","field":"name","hint":null}"#
            ),
            (
                "Name taken (field: name)".to_owned(),
                Some("DuplicateProductName".to_owned())
            )
        );
        assert_eq!(
            parse(404, r#"{"errorCode":"PassNotFound"}"#),
            ("PassNotFound".to_owned(), Some("PassNotFound".to_owned()))
        );
    }

    #[test]
    fn problem_details() {
        assert_eq!(
            parse(
                400,
                r#"{"type":"about:blank","title":"Bad Request","status":400,"detail":"bleed off too long"}"#
            ),
            ("Bad Request: bleed off too long".to_owned(), None)
        );
        assert_eq!(
            parse(400, r#"{"title":"Only a title"}"#),
            ("Only a title".to_owned(), None)
        );
    }

    #[test]
    fn raw_text_html_and_empty() {
        assert_eq!(
            parse(500, "upstream exploded"),
            ("upstream exploded".to_owned(), None)
        );
        assert_eq!(
            parse(
                503,
                "<html><head><title>Roblox is down</title></head></html>"
            ),
            ("Service Unavailable (Roblox is down)".to_owned(), None)
        );
        assert_eq!(parse(404, ""), ("Not Found".to_owned(), None));
        assert_eq!(parse(404, "  \n"), ("Not Found".to_owned(), None));
        let long = "x".repeat(1000);
        assert_eq!(parse(500, &long).0.chars().count(), MAX_RAW_MESSAGE + 1);
        // JSON that is not an object is reported verbatim.
        assert_eq!(parse(400, "[1,2]"), ("[1,2]".to_owned(), None));
    }

    fn http(status: u16, message: &str, code: Option<&str>) -> ApiError {
        ApiError::Http {
            status,
            method: "GET".to_owned(),
            url: "http://x".to_owned(),
            message: message.to_owned(),
            code: code.map(str::to_owned),
        }
    }

    #[test]
    fn helpers() {
        assert!(http(404, "nope", None).is_not_found());
        assert!(http(400, "nope", Some("NOT_FOUND")).is_not_found());
        assert!(http(409, "dup", None).is_conflict());
        assert!(http(429, "slow", None).is_rate_limited());
        assert!(http(400, "bad", None).is_bad_request());
        assert_eq!(http(400, "bad", Some("X")).code(), Some("X"));
        assert_eq!(ApiError::InvalidCookie.status(), None);
        assert!(ApiError::InvalidCookie.is_auth());
    }

    #[test]
    fn credential_rejections() {
        assert!(http(401, "Invalid API Key", Some("0")).is_credential_rejection());
        assert!(http(403, "Scope not authorized.", Some("0")).is_credential_rejection());
        assert!(
            http(403, "User not authenticated", Some("PERMISSION_DENIED"))
                .is_credential_rejection()
        );
        assert!(http(403, "x", Some("INSUFFICIENT_SCOPE")).is_credential_rejection());
        assert!(http(
            403,
            "You are not authorized to configure this universe.",
            Some("2")
        )
        .is_credential_rejection());
        // Moderation, funds and the like are not credential problems.
        assert!(!http(403, "Text moderated", Some("6")).is_credential_rejection());
        assert!(!http(403, "Insufficient funds", Some("17")).is_credential_rejection());
        assert!(!http(403, "Token Validation Failed", Some("0")).is_credential_rejection());
        assert!(!http(404, "scope", None).is_credential_rejection());
    }

    #[test]
    fn scope_rejections_are_only_about_the_key() {
        assert!(http(401, "Invalid API Key", Some("0")).is_scope_rejection());
        assert!(http(403, "Scope not authorized.", Some("0")).is_scope_rejection());
        assert!(http(403, "SCOPE NOT AUTHORIZED", None).is_scope_rejection());
        assert!(http(403, "x", Some("INSUFFICIENT_SCOPE")).is_scope_rejection());
        assert!(http(403, "INSUFFICIENT_SCOPE", None).is_scope_rejection());
        assert!(
            http(403, "User not authenticated", Some("PERMISSION_DENIED")).is_scope_rejection()
        );
        // Resource permissions are not fixed by another credential.
        for (message, code) in [
            (
                "You do not have permission to spend this group's funds.",
                Some("28"),
            ),
            (
                "You are not authorized to configure this universe.",
                Some("2"),
            ),
            (
                "The caller does not have permission",
                Some("PERMISSION_DENIED"),
            ),
            (
                "The requester cannot manage the asset.",
                Some("CannotManageAsset"),
            ),
            ("Text moderated", Some("6")),
        ] {
            let error = http(403, message, code);
            assert!(!error.is_scope_rejection(), "{message}");
        }
        assert!(!http(404, "Scope not authorized", None).is_scope_rejection());
        assert!(!ApiError::InvalidCookie.is_scope_rejection());
    }
}
