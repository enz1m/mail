# Changelog

## 0.1.45

- Mail retries queued messages when your connection returns.

## 0.1.44

- Mail catches up after a long absence and follows changes to stars and read status on older messages.

## 0.1.43

- Paste pictures that a program offers only as JPEG.

## 0.1.42

- Paste pictures into an email. Pasted text lands where the caret is in a formatted reply. The Assistant shows which email it wants to change.

## 0.1.41

- Your reply stays open when you switch windows. Send and retry messages are shorter.

## 0.1.40

- The summary lines up with the message text. The first window uses your chosen light or dark colors immediately. The app also redraws more reliably with software rendering.

## 0.1.39

- Attachments from a server folder are complete, even when the file has just grown.

## 0.1.38

- The Assistant finds email by any word, including the names of attachments.

## 0.1.37

- Assistant can use the read_message tool to read a downloaded email without marking it as read.

## 0.1.36

- Cancel adding your first account to return to Welcome. Mail also skips a technical notice.

## 0.1.35 — 2026-12-28

- Save rule stays off until you enter a condition value and choose an action.

## 0.1.34 — 2026-12-28

- Mail explains how to correct an invalid email address during setup.

## 0.1.33 — 2026-12-26

- In full screen, the app reaches every edge of the screen.

## 0.1.32 — 2026-12-26

- Mail never sends a message twice: it asks before it resends one that was not confirmed, or an old one from the Outbox.
- Failed messages and changes are tried again when the server answers.
- A waiting message is sent before the window closes, and Mail asks in a normal dialog when it can't finish.
- All other accounts are still checked when one can't be reached.
- Drafts show edits that are not saved yet, and a draft you emptied is saved as empty.

## 0.1.31 — 2026-12-23

- Adding an account, editing it and mail rules open in their own windows.
- A message's sender, recipients, subject and preview line up.
- Recipient suggestions no longer cover the subject.
- Search on the desktop also finds your messages.
- Settings has a sidebar with its pages.
- Everything in the app grows with the text size you choose in Settings.
- Menus are calmer and wide enough for their text, and tooltips appear only where an icon needs explaining.
- The new texts are available in all supported languages.

## Unreleased

- The desktop’s Search shows your mail, also when Mail is closed and you choose to search inside it.
- Settings has its pages in a sidebar, and every setting is in a titled group.
- The sender and the recipients of a message start at the same edge, with the same labels.

## 0.1.30 — 2026-12-22

- The Back button is now inside the server setup form when you add an account.

## 0.1.29 — 2026-12-20

- Add Assistant tools to search, mark read, move, and delete emails.

## 0.1.28 — 2026-12-20

- Correct Japanese plural forms in Mail.

## 0.1.27 — 2026-12-20

- Let Assistant inspect mailboxes and prepare drafts with your permission.

## 0.1.26 — 2026-12-20

- Open About in Settings to see the app version, licence, website and source code.

## 0.1.25 — 2026-12-20

- This update includes enzUI support for clearing search fields and more even borders around full-width content.

## 0.1.24 — 2026-12-16

- Screen readers can now see and read the app.

## 0.1.23 — 2026-12-16

- The app command is now enzim-mail, and integration with the desktop uses the dev.enzim service names.

## 0.1.22 — 2026-12-15

- The app ID is now dev.enzim.Mail.

## 0.1.21 — 2026-12-13

- Drag attachments from sandboxed Mail into Files using read-only file transfer grants.

## 0.1.20 — 2026-12-12

- Print message prints the headers and visible text without loading remote content, and mail and sign-in connections follow the desktop proxy settings.

## 0.1.19 — 2026-12-12

- A notification about one new message offers Reply, and opening a message from a notification keeps the draft you were writing.

## 0.1.18 — 2026-12-12

- Subject search needs fewer server round trips, sync works in bounded steps and keeps only messages that match the mailbox, and long new messages download when opened. Scrolling long lists reuses the rows already on screen, software rendering skips hidden work, and keyboard focus stays visible on selected rows and highlighted cards.

## 0.1.17 — 2026-12-12

- Opens faster and uses less memory.

## 0.1.16 — 2026-12-10

- Interface and accessibility improvements.

## 0.1.15 — 2026-12-09

- Thread summaries use your language, desktop search results show local times, and Mail tells you when it blocks remote images. Press Ctrl+F to focus search.

## 0.1.14 — 2026-12-07

- Sent mail is dated, threads correctly, handles non-ASCII names and subjects, and is saved to your Sent folder. Inline images show, addresses with quoted names and commas work, and malformed addresses are refused.

## 0.1.13 — 2026-12-06

- Older messages you load stay loaded when you change your search, and messages deleted on the server are removed even when they are outside the sync window.

## 0.1.12 — 2026-12-03

- Save attachments to folders selected in the desktop file chooser.

## 0.1.10 — 2026-12-02

- Sent mailbox conversations load faster.

## 0.1.9 — 2026-12-02

- Messages started from other apps keep their cc and bcc recipients and attachments.

## 0.1.8 — 2026-12-01

- Preview local rewrites and proofreads in the composer and summarize the open thread.

## 0.1.7 — 2026-11-30

- Sign in to Gmail, Outlook.com, Hotmail and Microsoft 365 through the browser (OAuth 2.0 with PKCE) when the build has a registered client. See [docs/oauth.md](docs/oauth.md).
- Without a Google client, Gmail asks for an app password and links to the page that creates one. Without a Microsoft client, Outlook.com and Microsoft 365 addresses explain why they cannot be added.
- Refresh a refused access token once before failing, and sign an expired or revoked account in again from Edit Account.

## 0.1.5 — 2026-11-30

- Translate the app into the supported desktop languages.

## 0.1.1

- Mail is available on enzim Apps. Add an IMAP and SMTP account to read and send messages, find conversations, and organize incoming mail with rules.
- The mailbox sidebar opens and closes more smoothly.
