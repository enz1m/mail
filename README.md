# Mail

Read and organize IMAP mail in a native desktop interface. Built with [enzUI](https://github.com/enz1m/enzui).

[Mail on enzim.dev](https://enzim.dev/apps/mail)

<table>
  <tr>
    <td align="center"><a href="docs/screenshots/window-light.png"><img src="docs/screenshots/window-light.png" width="390" alt="Mail showing the inbox and a conversation, light"></a><br><sub>Light</sub></td>
    <td align="center"><a href="docs/screenshots/window-dark.png"><img src="docs/screenshots/window-dark.png" width="390" alt="Mail showing the inbox and a conversation, dark"></a><br><sub>Dark</sub></td>
  </tr>
  <tr>
    <td align="center"><a href="docs/screenshots/desktop-lavender.webp"><img src="docs/screenshots/desktop-lavender.webp" width="390" alt="Mail and Reader, lavender colours"></a><br><sub>Mail and Reader, lavender colours</sub></td>
    <td align="center"><a href="docs/screenshots/desktop-moss.webp"><img src="docs/screenshots/desktop-moss.webp" width="390" alt="Mail and Reader, moss colours"></a><br><sub>Mail and Reader, moss colours</sub></td>
  </tr>
</table>

Click a screenshot to enlarge. The screenshots show example data.

## Features

- Multiple IMAP accounts, folders, search and message threads.
- Rich message viewing, attachments and composition.
- Scheduled sends, undoable moves and desktop notifications.

## Install with Flatpak

Run these commands on an x86-64 Linux desktop with Flatpak.

```sh
flatpak remote-add --user --if-not-exists enzim https://flatpak.enzim.dev/enzim.flatpakrepo
flatpak install --user enzim dev.enzim.Mail
```

If the launcher opens an older build, see [Flatpak troubleshooting](https://enzim.dev/docs/apps#install-with-flatpak).

## Build and run

Use Rust **1.99.1** (minimum **1.95**), a C/C++ toolchain, and pkg-config.
On Linux, install the Wayland/XKB, GLib/GIO, fontconfig, and libcurl/OpenSSL
development packages, plus a compatible Vulkan or EGL driver.

```sh
git clone https://github.com/enz1m/mail.git
cd mail
cargo fetch --locked
cargo build --locked
cargo run --locked
```

The lockfile pins public revisions of [enzUI](https://github.com/enz1m/enzui)
and the [WebKit Rust adapter](https://github.com/enz1m/enzim-webkit-rs).
The adapter supplies the message-view widget. Blitz renders HTML mail. The native WPE engine is
disabled, so building and running Mail requires no separate WebKit runtime.
Wayland is enabled by default. Add `--features x11` for X11 support.

To try Mail with a fictional inbox and in-memory settings, run
`MAIL_APP_DEMO=html cargo run --locked`. An ordinary launch opens the account
setup on an empty profile.

## Files and desktop integration

The [desktop entry](assets/dev.enzim.Mail.desktop) advertises
`mailto:` support. Install the entry and SVG icon to make Mail available to
the desktop. Select attachment files with the file picker or drop them into a draft.

## Requirements and limits

Read receipts are not implemented. HTML/CSS support is bounded by the pinned
Blitz renderer, and page-link accessibility activation remains incomplete.
Accounts need compatible IMAP and SMTP servers. Browser sign-in for Gmail and
Microsoft needs a registered provider client; see [docs/oauth.md](docs/oauth.md). Mail blocks remote images by default and asks before opening
external links.

Shared enzUI theme settings apply live. Translations are under `assets/locales`;
locale coverage varies.

## Development

```sh
cargo fmt --all -- --check
ICED_TEST_BACKEND=software cargo test --locked --all-targets -- --test-threads=1
cargo clippy --locked --all-targets --all-features -- -D warnings
```

Keep tests for durable workflows, data integrity, resource ownership and security
boundaries. See [contributing](CONTRIBUTING.md).

Mail is licensed under [MIT](LICENSE). Dependencies carry their upstream
licenses and notices.

## Community

Questions, ideas or something to show? Join the [enzimOS forum](https://forum.enzim.dev).
