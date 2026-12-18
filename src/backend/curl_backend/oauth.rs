//! Browser OAuth uses RFC 8252 and Secret Service refresh grants.
//! Access tokens and rotated refresh tokens remain process-local.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use curl::easy::{Easy, List};
use enzui_services::credential_store::Secret;
use enzui_services::oauth::loopback::{LoopbackCancel, LoopbackError, LoopbackRedirect};
use enzui_services::oauth::{
    CallbackError, ClientConfig, MAX_TOKEN_RESPONSE_BYTES, PendingAuthorization, SecretText,
    TokenError, TokenRequest, TokenResponse,
};

use super::types::{MailFailure, MailFailureKind, MailResult};
use super::{AccountConfig, CONNECT_TIMEOUT, TOTAL_TIMEOUT};

// The first line of an encoded grant.
const GRANT_HEADER: &str = "enzui-mail-oauth/1";

pub(crate) const SIGN_IN_WAIT: Duration = Duration::from_secs(300);

const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
const MICROSOFT_CALLBACK_PORT: u16 = 49_731;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum OAuthProvider {
    Google,
    Microsoft,
}

impl OAuthProvider {
    pub(crate) fn for_server(host: &str) -> Option<Self> {
        match host.trim().to_ascii_lowercase().as_str() {
            "imap.gmail.com" | "smtp.gmail.com" => Some(Self::Google),
            "outlook.office365.com" | "smtp.office365.com" | "smtp-mail.outlook.com" => {
                Some(Self::Microsoft)
            }
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Microsoft => "Microsoft",
        }
    }

    fn token(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Microsoft => "microsoft",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        match token {
            "google" => Some(Self::Google),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }

    fn authorization_endpoint(self) -> &'static str {
        match self {
            Self::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        }
    }

    fn token_endpoint(self) -> &'static str {
        match self {
            Self::Google => "https://oauth2.googleapis.com/token",
            Self::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/token",
        }
    }

    // `openid email` returns an ID token naming the account that signed in.
    fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::Google => &["https://mail.google.com/", "openid", "email"],
            Self::Microsoft => &[
                "https://outlook.office.com/IMAP.AccessAsUser.All",
                "https://outlook.office.com/SMTP.Send",
                "offline_access",
                "openid",
                "email",
            ],
        }
    }

    // Microsoft's v2.0 token endpoint expects the resource scopes again on a
    // refresh; Google reuses the original grant's.
    fn refresh_scopes(self) -> &'static [&'static str] {
        match self {
            Self::Google => &[],
            Self::Microsoft => &[
                "https://outlook.office.com/IMAP.AccessAsUser.All",
                "https://outlook.office.com/SMTP.Send",
                "offline_access",
            ],
        }
    }

    fn extra(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Google => &[("access_type", "offline"), ("prompt", "consent")],
            Self::Microsoft => &[],
        }
    }

    fn configured_client(self) -> (Option<String>, Option<String>) {
        // Release builds pass `ENZIM_*` values from the build configuration.
        let (build_id, build_secret) = match self {
            Self::Google => (
                option_env!("ENZIM_MAIL_GOOGLE_CLIENT_ID"),
                option_env!("ENZIM_MAIL_GOOGLE_CLIENT_SECRET"),
            ),
            Self::Microsoft => (option_env!("ENZIM_MAIL_MICROSOFT_CLIENT_ID"), None),
        };
        let (id_var, secret_var) = self.client_vars();
        (
            client_value(std::env::var(id_var).ok(), build_id),
            client_value(std::env::var(secret_var).ok(), build_secret),
        )
    }

    fn client_vars(self) -> (&'static str, &'static str) {
        match self {
            Self::Google => (
                "ENZIM_MAIL_GOOGLE_CLIENT_ID",
                "ENZIM_MAIL_GOOGLE_CLIENT_SECRET",
            ),
            Self::Microsoft => (
                "ENZIM_MAIL_MICROSOFT_CLIENT_ID",
                "ENZIM_MAIL_MICROSOFT_CLIENT_SECRET",
            ),
        }
    }

    // Whether this build can offer the browser sign-in at all. Without a
    // registered client the provider's button would only fail.
    pub(crate) fn has_client(self) -> bool {
        #[cfg(test)]
        {
            TEST_CLIENT.with(|slot| slot.borrow().is_some())
        }
        #[cfg(not(test))]
        {
            self.configured_client().0.is_some()
        }
    }
}

// A run-time value overrides the built-in one, so a client can be tried
// without rebuilding. Blank values count as unset.
pub(crate) fn client_value(run_time: Option<String>, built_in: Option<&str>) -> Option<String> {
    let usable = |value: &str| {
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_owned())
    };
    run_time
        .as_deref()
        .and_then(usable)
        .or_else(|| built_in.and_then(usable))
}

#[derive(Clone, Debug)]
pub(crate) struct OAuthClient {
    provider: OAuthProvider,
    config: ClientConfig,
    token_endpoint: String,
    client_id: String,
    client_secret: Option<SecretText>,
}

impl OAuthClient {
    pub(crate) fn configured(provider: OAuthProvider) -> Result<Self, String> {
        #[cfg(test)]
        if let Some(client) = TEST_CLIENT.with(|slot| slot.borrow().clone()) {
            return Ok(client);
        }
        let (id, secret) = provider.configured_client();
        let Some(id) = id else {
            let var = provider.client_vars().0;
            return Err(format!(
                "This build has no {} client ID, so it cannot sign in with {}. Set {var}, or use an app password.",
                provider.label(),
                provider.label()
            ));
        };
        Self::with_endpoints(
            provider,
            provider.authorization_endpoint(),
            provider.token_endpoint(),
            &id,
            secret.map(SecretText::new),
        )
        .map_err(|error| format!("The {} client is misconfigured: {error}", provider.label()))
    }

    pub(crate) fn with_endpoints(
        provider: OAuthProvider,
        authorization_endpoint: &str,
        token_endpoint: &str,
        client_id: &str,
        client_secret: Option<SecretText>,
    ) -> Result<Self, String> {
        let mut config = ClientConfig::new(authorization_endpoint, token_endpoint, client_id)
            .map_err(|e| e.to_string())?
            .with_scopes(provider.scopes().iter().copied())
            .map_err(|e| e.to_string())?;
        if let Some(secret) = &client_secret {
            config = config.with_client_secret(secret.clone());
        }
        Ok(Self {
            provider,
            config,
            token_endpoint: token_endpoint.to_owned(),
            client_id: client_id.to_owned(),
            client_secret,
        })
    }
}

struct Grant {
    provider: OAuthProvider,
    client_id: String,
    client_secret: Option<SecretText>,
    token_endpoint: String,
    refresh_token: SecretText,
}

impl Grant {
    fn encode(&self) -> Secret {
        let mut text = format!(
            "{GRANT_HEADER}\nprovider={}\nclient_id={}\ntoken_endpoint={}\n",
            self.provider.token(),
            self.client_id,
            self.token_endpoint
        );
        if let Some(secret) = &self.client_secret {
            text.push_str("client_secret=");
            text.push_str(secret.expose_secret());
            text.push('\n');
        }
        text.push_str("refresh_token=");
        text.push_str(self.refresh_token.expose_secret());
        text.push('\n');
        Secret::new(text.into_bytes())
    }

    fn decode(secret: &Secret) -> MailResult<Self> {
        let invalid = || {
            MailFailure::new(
                MailFailureKind::SignInExpired,
                "the stored OAuth grant is unreadable; sign in again",
            )
        };
        let text = std::str::from_utf8(secret.expose_secret()).map_err(|_| invalid())?;
        let mut lines = text.lines();
        if lines.next() != Some(GRANT_HEADER) {
            return Err(invalid());
        }
        let (mut provider, mut client_id, mut client_secret, mut endpoint, mut refresh) =
            (None, None, None, None, None);
        for line in lines {
            let (name, value) = line.split_once('=').ok_or_else(invalid)?;
            let slot = match name {
                "provider" => &mut provider,
                "client_id" => &mut client_id,
                "client_secret" => &mut client_secret,
                "token_endpoint" => &mut endpoint,
                "refresh_token" => &mut refresh,
                _ => return Err(invalid()),
            };
            if slot.replace(value.to_owned()).is_some() {
                return Err(invalid());
            }
        }
        let refresh = refresh
            .filter(|token| !token.is_empty())
            .ok_or_else(invalid)?;
        let provider = provider
            .as_deref()
            .and_then(OAuthProvider::from_token)
            .ok_or_else(invalid)?;
        let token_endpoint = endpoint.ok_or_else(invalid)?;
        if token_endpoint != provider.token_endpoint()
            && !(cfg!(test) && token_endpoint.starts_with("http://127.0.0.1:"))
        {
            return Err(invalid());
        }
        Ok(Self {
            provider,
            client_id: client_id.filter(|id| !id.is_empty()).ok_or_else(invalid)?,
            client_secret: client_secret.map(SecretText::new),
            token_endpoint,
            refresh_token: SecretText::new(refresh),
        })
    }

    fn client(&self) -> MailResult<ClientConfig> {
        // The authorization endpoint is not used to refresh; the token
        // endpoint stands in so the framework's endpoint check still runs.
        let mut config =
            ClientConfig::new(&self.token_endpoint, &self.token_endpoint, &self.client_id)
                .map_err(|error| {
                    MailFailure::new(MailFailureKind::Configuration, error.to_string())
                })?;
        if let Some(secret) = &self.client_secret {
            config = config.with_client_secret(secret.clone());
        }
        Ok(config)
    }
}

pub(crate) fn is_grant(secret: &Secret) -> bool {
    secret
        .expose_secret()
        .starts_with(format!("{GRANT_HEADER}\n").as_bytes())
}

pub(crate) struct OAuthSignIn {
    redirect: LoopbackRedirect,
    pending: PendingAuthorization,
    client: OAuthClient,
    // The address the account is being added for.
    address: String,
}

impl std::fmt::Debug for OAuthSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthSignIn")
            .field("provider", &self.client.provider)
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

pub(crate) struct OAuthSignInStart {
    pub(crate) sign_in: OAuthSignIn,
    pub(crate) authorization_url: String,
    pub(crate) cancel: LoopbackCancel,
}

pub(crate) fn begin_sign_in(
    client: OAuthClient,
    login_hint: &str,
) -> Result<OAuthSignInStart, String> {
    let port = match client.provider {
        OAuthProvider::Google => 0,
        OAuthProvider::Microsoft => MICROSOFT_CALLBACK_PORT,
    };
    let redirect = LoopbackRedirect::bind_port("/oauth2/callback", port)
        .map_err(|error| format!("Could not start the sign-in listener: {error}"))?
        .with_page(SIGNED_IN_PAGE);
    let mut extra: Vec<(&str, &str)> = client.provider.extra().to_vec();
    if !login_hint.is_empty() {
        extra.push(("login_hint", login_hint));
    }
    let pending = client
        .config
        .begin(redirect.redirect_uri(), &extra)
        .map_err(|error| format!("Could not start the sign-in: {error}"))?;
    Ok(OAuthSignInStart {
        authorization_url: pending.authorization_url().to_owned(),
        cancel: redirect.canceller(),
        sign_in: OAuthSignIn {
            redirect,
            pending,
            client,
            address: login_hint.trim().to_owned(),
        },
    })
}

const SIGNED_IN_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\">\
<title>Signed in to Mail</title></head><body style=\"font-family:sans-serif;margin:3em\">\
<p>You are signed in. Close this tab and return to Mail.</p></body></html>";

// Why a sign-in did not produce a grant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SignInError {
    // The person cancelled, or the dialog closed.
    Cancelled,
    // The browser never came back.
    TimedOut,
    // The person signed in to another account than the one being added.
    WrongAccount { signed_in: String, expected: String },
    Failed(String),
}

impl SignInError {
    pub(crate) fn user_message(&self) -> String {
        match self {
            Self::Cancelled => "Sign-in was cancelled.".into(),
            Self::TimedOut => "The browser did not return from the sign-in in time.".into(),
            Self::WrongAccount {
                signed_in,
                expected,
            } => crate::l10n::message(
                "mail-oauth-wrong-account",
                &[
                    ("signed_in", signed_in.clone()),
                    ("expected", expected.clone()),
                ],
            ),
            Self::Failed(message) => message.clone(),
        }
    }
}

// The `email` claim of an ID token from the token endpoint. The reply came
// straight from the provider over TLS, so the claim is read without checking
// the token's signature (OpenID Connect Core §3.1.3.7).
fn id_token_email(id_token: &SecretText) -> Option<String> {
    let payload = id_token.expose_secret().split('.').nth(1)?;
    let json = base64url_decode(payload)?;
    let claims: serde_json::Value = serde_json::from_slice(&json).ok()?;
    claims
        .get("email")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    };
    let digits = text
        .trim_end_matches('=')
        .bytes()
        .map(value)
        .collect::<Option<Vec<u8>>>()?;
    if digits.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    for chunk in digits.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &v)| n | (u32::from(v) << (18 - 6 * i)));
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

impl OAuthSignIn {
    // Waits for the browser, checks the callback and trades the code for
    // tokens. Blocks: run it off the UI thread. Returns the grant to store.
    pub(crate) fn finish(self, wait: Duration) -> Result<Secret, SignInError> {
        // Only this sign-in's callback ends the wait: a forged or stale one
        // is refused and the listener keeps the port.
        let pending = &self.pending;
        let callback = self
            .redirect
            .wait_for(Instant::now() + wait, |callback| {
                pending.is_callback(callback)
            })
            .map_err(|error| match error {
                LoopbackError::Cancelled => SignInError::Cancelled,
                LoopbackError::TimedOut => SignInError::TimedOut,
                LoopbackError::Io(error) => {
                    SignInError::Failed(format!("The sign-in listener failed: {error}"))
                }
                other => SignInError::Failed(other.to_string()),
            })?;
        let code = self
            .pending
            .complete(&callback)
            .map_err(|error| match error {
                CallbackError::Provider(provider) if provider.error == "access_denied" => {
                    SignInError::Failed(format!(
                        "{} sign-in was declined.",
                        self.client.provider.label()
                    ))
                }
                other => SignInError::Failed(format!("The sign-in response was refused: {other}")),
            })?;
        let tokens = post_token_request(&self.pending.token_request(&code)).map_err(|failure| {
            SignInError::Failed(format!(
                "The token exchange failed: {}",
                failure.diagnostic()
            ))
        })?;
        // Gmail accepts XOAUTH2 only for the address that signed in. Microsoft
        // accounts can sign in with an alias, so their address is not compared.
        if self.client.provider == OAuthProvider::Google
            && !self.address.is_empty()
            && let Some(signed_in) = tokens.id_token.as_ref().and_then(id_token_email)
            && !signed_in.eq_ignore_ascii_case(&self.address)
        {
            return Err(SignInError::WrongAccount {
                signed_in,
                expected: self.address.clone(),
            });
        }
        let refresh_token = tokens.refresh_token.clone().ok_or_else(|| {
            SignInError::Failed(format!(
                "{} issued no refresh token, so Mail could not stay signed in.",
                self.client.provider.label()
            ))
        })?;
        let grant = Grant {
            provider: self.client.provider,
            client_id: self.client.client_id.clone(),
            client_secret: self.client.client_secret.clone(),
            token_endpoint: self.client.token_endpoint.clone(),
            refresh_token,
        };
        if [&grant.client_id, &grant.token_endpoint]
            .iter()
            .any(|value| value.contains(['\n', '\r']))
            || grant.refresh_token.expose_secret().contains(['\n', '\r'])
            || grant
                .client_secret
                .as_ref()
                .is_some_and(|secret| secret.expose_secret().contains(['\n', '\r']))
        {
            return Err(SignInError::Failed(
                "the provider returned an unusable token".into(),
            ));
        }
        cache_token(&grant.refresh_token, &tokens, None);
        Ok(grant.encode())
    }
}

struct CachedToken {
    access: SecretText,
    expires: Instant,
    refresh: Option<SecretText>,
}

// Access tokens by the stored refresh token they came from. A handful of
// accounts at most, so a list; the key stays a `SecretText`.
fn tokens() -> &'static Mutex<Vec<(SecretText, CachedToken)>> {
    static TOKENS: std::sync::OnceLock<Mutex<Vec<(SecretText, CachedToken)>>> =
        std::sync::OnceLock::new();
    TOKENS.get_or_init(|| Mutex::new(Vec::new()))
}

// How long an access token is used before it is refreshed: its stated
// lifetime less a margin for clock skew and slow connections, or an hour
// when the provider did not say.
fn usable_lifetime(reply: &TokenResponse) -> Duration {
    Duration::from_secs(reply.expires_in.unwrap_or(3600)).saturating_sub(EXPIRY_MARGIN)
}

fn cache_token(stored_refresh: &SecretText, reply: &TokenResponse, rotated: Option<SecretText>) {
    let entry = CachedToken {
        access: reply.access_token.clone(),
        expires: Instant::now() + usable_lifetime(reply),
        refresh: rotated,
    };
    if let Ok(mut list) = tokens().lock() {
        list.retain(|(key, _)| key != stored_refresh);
        list.push((stored_refresh.clone(), entry));
    }
}

// The access token for an OAuth account, refreshed when it is near expiry.
// Blocks on the token endpoint when a refresh is due.
pub(crate) fn access_token(config: &AccountConfig, secret: &Secret) -> MailResult<SecretText> {
    use crate::backend::Encryption;

    let grant = Grant::decode(secret)?;
    let protected = [
        (&config.incoming.server, config.incoming.encryption),
        (&config.smtp.server, config.smtp.encryption),
    ]
    .into_iter()
    .all(|(host, mode)| {
        (mode != Encryption::None && OAuthProvider::for_server(host) == Some(grant.provider))
            || (cfg!(test) && host == "127.0.0.1")
    });
    if !protected {
        return Err(MailFailure::new(
            MailFailureKind::Configuration,
            "OAuth requires encrypted incoming and outgoing servers from the signed-in provider",
        ));
    }
    let refresh = {
        let list = tokens()
            .lock()
            .map_err(|_| MailFailure::new(MailFailureKind::Worker, "OAuth token cache poisoned"))?;
        match list
            .iter()
            .find(|(key, _)| *key == grant.refresh_token)
            .map(|(_, cached)| cached)
        {
            Some(cached) if Instant::now() < cached.expires => return Ok(cached.access.clone()),
            Some(cached) => cached
                .refresh
                .clone()
                .unwrap_or_else(|| grant.refresh_token.clone()),
            None => grant.refresh_token.clone(),
        }
    };
    let request = grant
        .client()?
        .refresh_request(&refresh, grant.provider.refresh_scopes());
    let reply = post_token_request(&request)?;
    let rotated = reply
        .refresh_token
        .clone()
        .or(Some(refresh))
        .filter(|token| *token != grant.refresh_token);
    cache_token(&grant.refresh_token, &reply, rotated);
    Ok(reply.access_token)
}

// Drops the cached access token for a grant, so the next connection
// refreshes it. Used after a server refuses a token that looked current.
pub(crate) fn expire_access_token(secret: &Secret) {
    let Ok(grant) = Grant::decode(secret) else {
        return;
    };
    if let Ok(mut list) = tokens().lock()
        && let Some((_, cached)) = list.iter_mut().find(|(key, _)| *key == grant.refresh_token)
    {
        cached.expires = Instant::now();
    }
}

pub(crate) fn forget_tokens() {
    if let Ok(mut list) = tokens().lock() {
        list.clear();
    }
}

fn post_token_request(request: &TokenRequest) -> MailResult<TokenResponse> {
    let mut easy = Easy::new();
    let curl = |error: curl::Error| super::transport::curl_failure(error);
    easy.url(request.endpoint()).map_err(curl)?;
    super::proxy::configure(&mut easy, request.endpoint())?;
    easy.post(true).map_err(curl)?;
    easy.post_fields_copy(request.body().expose_secret().as_bytes())
        .map_err(curl)?;
    let mut headers = List::new();
    headers
        .append(&format!("Content-Type: {}", TokenRequest::CONTENT_TYPE))
        .map_err(curl)?;
    headers.append("Accept: application/json").map_err(curl)?;
    easy.http_headers(headers).map_err(curl)?;
    easy.connect_timeout(CONNECT_TIMEOUT).map_err(curl)?;
    easy.timeout(TOTAL_TIMEOUT).map_err(curl)?;
    easy.ssl_verify_host(true).map_err(curl)?;
    easy.ssl_verify_peer(true).map_err(curl)?;
    easy.follow_location(false).map_err(curl)?;
    easy.verbose(false).map_err(curl)?;
    let mut body = Vec::new();
    let mut too_large = false;
    let performed = {
        let mut transfer = easy.transfer();
        transfer
            .write_function(|data| {
                if body.len() + data.len() > MAX_TOKEN_RESPONSE_BYTES {
                    too_large = true;
                    return Ok(0);
                }
                body.extend_from_slice(data);
                Ok(data.len())
            })
            .map_err(curl)?;
        transfer.perform()
    };
    if too_large {
        return Err(MailFailure::new(
            MailFailureKind::ResponseTooLarge,
            "the token reply exceeded its limit",
        ));
    }
    performed.map_err(curl)?;
    let text = String::from_utf8(body)
        .map_err(|_| MailFailure::new(MailFailureKind::Protocol, "the token reply is not UTF-8"))?;
    TokenResponse::parse(&text).map_err(|error| match error {
        // A revoked or expired refresh token: the account must sign in again.
        TokenError::Provider(provider) if provider.error == "invalid_grant" => MailFailure::new(
            MailFailureKind::SignInExpired,
            "the provider revoked the sign-in; sign in again",
        ),
        other => MailFailure::new(
            MailFailureKind::Protocol,
            format!("token endpoint: {other}"),
        ),
    })
}

#[cfg(test)]
#[path = "oauth_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "oauth_test_support.rs"]
pub(crate) mod test_support;

#[cfg(test)]
std::thread_local! {
    // A client for the reducer tests, which cannot set the environment.
    pub(crate) static TEST_CLIENT: std::cell::RefCell<Option<OAuthClient>> =
        const { std::cell::RefCell::new(None) };
}
