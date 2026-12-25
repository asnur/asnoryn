//! Values every request carries in a fixed set of headers, like
//! `archetypeMandatory` in Go services.
//!
//! `ContextLayer` (asnoryn-http) reads them from each incoming request into the
//! request context, and `HttpClient` sends them on every call to another service,
//! so the whole chain of services sees the same values.

use crate::context;

/// Read anywhere in the request with [`Mandatory::current`], without passing it down.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mandatory {
    /// `x-request-id`; the id `RequestIdLayer` generated when the client sent none.
    pub request_id: Option<String>,
    /// `accept-language`, e.g. `id` or `en-US`.
    pub accept_language: Option<String>,
    /// `x-user-id`, set by the gateway after authentication.
    pub user_id: Option<String>,
    /// `x-platform`, e.g. `android`, `ios` or `web`.
    pub platform: Option<String>,
    /// `x-app-version`, e.g. `1.4.2`.
    pub app_version: Option<String>,
}

impl Mandatory {
    pub const REQUEST_ID: &'static str = "x-request-id";
    pub const ACCEPT_LANGUAGE: &'static str = "accept-language";
    pub const USER_ID: &'static str = "x-user-id";
    pub const PLATFORM: &'static str = "x-platform";
    pub const APP_VERSION: &'static str = "x-app-version";

    /// Every mandatory header, lowercase. The list is fixed: these are read from each
    /// request and forwarded on each call, and no other header is.
    pub const HEADERS: [&'static str; 5] = [
        Self::REQUEST_ID,
        Self::ACCEPT_LANGUAGE,
        Self::USER_ID,
        Self::PLATFORM,
        Self::APP_VERSION,
    ];

    /// The values of the request being handled; `None` outside a request, inside
    /// `tokio::spawn` without `in_current_context()`, or without `ContextLayer`.
    pub fn current() -> Option<Self> {
        context::get()
    }

    /// Builds it from a header lookup by name; empty values count as missing.
    ///
    /// ```
    /// use asnoryn_core::mandatory::Mandatory;
    ///
    /// let mandatory = Mandatory::from_lookup(|name| match name {
    ///     "accept-language" => Some("id".to_string()),
    ///     _ => None,
    /// });
    /// assert_eq!(mandatory.accept_language.as_deref(), Some("id"));
    /// ```
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let get = |name| get(name).filter(|value| !value.is_empty());

        Self {
            request_id: get(Self::REQUEST_ID),
            accept_language: get(Self::ACCEPT_LANGUAGE),
            user_id: get(Self::USER_ID),
            platform: get(Self::PLATFORM),
            app_version: get(Self::APP_VERSION),
        }
    }

    /// `(header, value)` of every value present, to send on to another service.
    pub fn headers(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            (Self::REQUEST_ID, &self.request_id),
            (Self::ACCEPT_LANGUAGE, &self.accept_language),
            (Self::USER_ID, &self.user_id),
            (Self::PLATFORM, &self.platform),
            (Self::APP_VERSION, &self.app_version),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.as_deref()?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn reads_only_the_mandatory_headers() {
        let mandatory = Mandatory::from_lookup(lookup(&[
            ("x-request-id", "abc-123"),
            ("accept-language", "id"),
            ("x-user-id", "42"),
            ("x-platform", "android"),
            ("x-app-version", "1.4.2"),
            ("authorization", "Bearer secret"),
        ]));

        assert_eq!(
            mandatory,
            Mandatory {
                request_id: Some("abc-123".into()),
                accept_language: Some("id".into()),
                user_id: Some("42".into()),
                platform: Some("android".into()),
                app_version: Some("1.4.2".into()),
            }
        );
        assert_eq!(mandatory.headers().count(), Mandatory::HEADERS.len());
        assert!(mandatory.headers().all(|(name, _)| name != "authorization"));
    }

    #[test]
    fn empty_values_are_missing_and_not_forwarded() {
        let mandatory = Mandatory::from_lookup(lookup(&[("x-user-id", ""), ("x-platform", "web")]));

        assert_eq!(mandatory.user_id, None);
        assert_eq!(
            mandatory.headers().collect::<Vec<_>>(),
            vec![("x-platform", "web")]
        );
    }

    #[test]
    fn current_reads_the_request_context() {
        assert_eq!(Mandatory::current(), None, "outside a request");

        let context = Context::new();
        context.insert(Mandatory {
            user_id: Some("42".into()),
            ..Default::default()
        });
        let user_id = context.enter(|| Mandatory::current().and_then(|m| m.user_id));

        assert_eq!(user_id.as_deref(), Some("42"));
    }
}
