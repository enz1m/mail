# Browser sign-in (OAuth 2.0)

Gmail, Outlook.com, Hotmail, Live, MSN and Microsoft 365 accounts can sign in
through the system browser instead of with a password. Mail uses the OAuth 2.0
authorization code flow for native apps (RFC 8252) with PKCE `S256`
(RFC 7636):

1. Mail binds a one-time listener on `127.0.0.1` and opens the provider's
   sign-in page through the desktop's OpenURI portal. The redirect URI is
   `http://127.0.0.1:<port>/oauth2/callback`. Google uses a port assigned by the
   kernel. Microsoft uses the registered port `49731`.
2. The listener accepts only a request to that path whose `state` matches.
   Other requests get `400` and the wait continues. The wait ends after five
   minutes, or when the person presses Cancel sign-in.
3. Mail exchanges the code and verifier for tokens. For Google it reads the
   ID token's `email` claim and refuses a sign-in to an account other than
   the address being added.
4. The refresh token, the client ID and the token endpoint are stored in the
   Secret Service, like a password. Access tokens are kept in memory only.
5. IMAP and SMTP authenticate with SASL `XOAUTH2` (libcurl's
   `CURLOPT_XOAUTH2_BEARER`). Mail refreshes the access token a minute before
   it expires. When a server refuses a token, Mail refreshes it and retries
   the IMAP login once. A revoked or expired refresh token (`invalid_grant`)
   reports that the account must sign in again. Edit Account then offers
   **Sign in again**.

| Provider | Authorization endpoint | Token endpoint | Scopes |
|---|---|---|---|
| Google | `https://accounts.google.com/o/oauth2/v2/auth` | `https://oauth2.googleapis.com/token` | `https://mail.google.com/ openid email`, with `access_type=offline` and `prompt=consent` |
| Microsoft | `https://login.microsoftonline.com/common/oauth2/v2.0/authorize` | `https://login.microsoftonline.com/common/oauth2/v2.0/token` | `https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access openid email` |

Microsoft accounts use `outlook.office365.com:993` (IMAP over TLS) and
`smtp.office365.com:587` (SMTP with STARTTLS). Mail treats an address as
Microsoft when its preset (outlook.com, hotmail.com, live.com, msn.com) or
server lookup names `outlook.office365.com`. This includes a Microsoft 365
domain whose MX record points to `*.protection.outlook.com`.

## Client IDs

The repository contains no provider credentials. Supply them when building,
or set them at run time to test a client. A run-time value overrides the
built-in one.

| Variable | Purpose |
|---|---|
| `ENZIM_MAIL_GOOGLE_CLIENT_ID` | Google OAuth client ID ("Desktop app") |
| `ENZIM_MAIL_GOOGLE_CLIENT_SECRET` | The secret Google issues with a Desktop client. Google does not treat it as confidential for installed apps. |
| `ENZIM_MAIL_MICROSOFT_CLIENT_ID` | Microsoft Entra application (client) ID. Public client, no secret. |

Cargo reads the build-time values with `option_env!`, so they must be in the
environment of the `cargo build` that compiles Mail.

### Release builds

The enzim Store builder passes the scalar `ENZIM_*` values in this
repository's `ENZIM_BUILD_CONFIG` Actions secret into the Flatpak build
environment. The builder masks the values in the log and leaves them out of the
exported manifest. Set the secret from a private file:

```sh
gh secret set ENZIM_BUILD_CONFIG --repo enz1m/mail < /private/mail-build-config.json
```

```json
{
  "ENZIM_MAIL_GOOGLE_CLIENT_ID": "….apps.googleusercontent.com",
  "ENZIM_MAIL_GOOGLE_CLIENT_SECRET": "…"
}
```

For a local `flatpak-builder` run, add the same names to the `mail` module's
`build-options.env` in a copy of the manifest outside the checkout. Never commit
them. Values compiled into the app can be extracted from it.

## Without a client, and the app-password fallback

Without a client ID, Mail offers no sign-in button for that provider:

- **Gmail** asks for an *app password*. It explains that the account needs
  2-Step Verification and links to <https://myaccount.google.com/apppasswords>.
- **Outlook.com, Hotmail and Microsoft 365** explain that Microsoft accepts
  only the browser sign-in, so the account cannot be added with this build.
  Continue stays disabled.

With a Google client, Gmail starts with **Sign in with Google**, and offers
**Use an app password** beside it until the sign-in succeeds. Use that when
Google refuses the sign-in, for example while the app is unverified and the
account is not a listed test user. The app-password screen then offers
**Sign in with Google instead**.

## Registering the clients

[Google desktop OAuth](https://developers.google.com/identity/protocols/oauth2/native-app) · [Microsoft OAuth for IMAP and SMTP](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth/)

### Google (Google Cloud console)

1. Create or choose a project. In **APIs & Services › Library**, enable
   the **Gmail API**. The scope is listed under it, although Mail itself
   uses only IMAP and SMTP.
2. **OAuth consent screen**:
   - User type **External**. Fill in the app name, support email,
     homepage, privacy policy, terms of service and authorized domain.
   - Scopes: `https://mail.google.com/` (restricted), `openid` and
     `.../auth/userinfo.email`.
   - While the app is in **Testing**, only listed test users (up to 100)
     can sign in, and their refresh tokens expire after 7 days.
3. **Credentials › Create credentials › OAuth client ID**, with type
   **Desktop app**. Desktop clients accept any loopback port and path, so
   no redirect URI is registered. Record the client ID and the client
   secret.
4. To publish to everyone, submit the app for **verification**.
   `https://mail.google.com/` is a *restricted* scope. Publishing requires
   Google's brand and scope review, plus an annual third-party security
   assessment (CASA) of how the app handles Gmail data. Allow weeks for this.
   Until it passes, unverified-app warnings and the 100-user cap apply.

### Microsoft (Microsoft Entra admin center › App registrations)

1. **New registration**:
   - Name: Mail.
   - **Supported account types**: *Accounts in any organizational directory
     (any Microsoft Entra ID tenant, multitenant) and personal Microsoft
     accounts*. This is the `/common` endpoint that Mail uses.
2. Register `http://127.0.0.1:49731/oauth2/callback` on the **Mobile and desktop
   applications** platform. In the Microsoft Graph app manifest, add that URI
   to `publicClient.redirectUris`, preserving any other entries. The redirect
   URI form can reject HTTP with an IP literal. Mail sends the registered URI
   verbatim. [Redirect URI restrictions](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url) · [Microsoft Graph manifest migration](https://learn.microsoft.com/en-us/entra/identity-platform/azure-active-directory-graph-app-manifest-deprecation)
3. **Authentication**: set **Allow public client flows** to *Yes*. Do not
   create a client secret.
4. **API permissions › Add a permission › APIs my organization uses ›
   Office 365 Exchange Online** (delegated): `IMAP.AccessAsUser.All` and
   `SMTP.Send`. Under **Microsoft Graph** (delegated), add
   `offline_access`, `openid` and `email`. None of these need admin
   consent, but a tenant may require it for third-party apps.
5. **Branding & properties**: set a publisher domain and, ideally,
   complete **publisher verification** through a Microsoft AI Cloud Partner
   Program account. Many tenants block consent to unverified multitenant
   apps.
6. Record the **Application (client) ID**.

Microsoft 365 tenants must also allow IMAP and authenticated SMTP for each
mailbox (`ImapEnabled`, and `SmtpClientAuthenticationDisabled` set to
`$false`). Some tenants turn these off.

## Testing without real accounts

The unit tests run the whole flow against a local token endpoint and local
IMAP and SMTP servers that accept only `XOAUTH2`:
`cargo test oauth`. To try the interface against fixtures, set a client ID at
run time and resolve the provider hosts to local fixture servers. One way is
a private network and mount namespace with its own `/etc/hosts` and a test CA.
