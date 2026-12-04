# YouTube

YouTube live streaming controls in NerveDeck, on Windows, macOS and Linux.

## What it does

- Viewers: concurrent viewers of your live stream (updated every minute), "Offline" otherwise.
- Live Dashboard: opens YouTube Studio's live streaming page.
- Channel Stats: subscribers, total views or video count of any channel (by @handle, channel ID or
  URL; empty for your own), refreshed every 10 minutes; press to open the channel.

The plugin signs in **read-only**: it can see your channel and live stream, never change them.
Start and stop streams with the OBS plugin.

## Setup

Under Connection in any key's settings, **Sign in** opens Google's sign-in page; choose the account that owns your channel and allow NerveDeck
to view your YouTube account.
If you use your own Google Cloud app (type Desktop, YouTube Data API enabled), enter its client ID
and secret there first. The secret and your sign-in are kept in this computer's credential store
(macOS Keychain, Windows Credential Manager, Linux Secret Service); the client ID stays in
NerveDeck's plugin data folder.

## How it works

The YouTube Data API with your Google sign-in. Every call counts against YouTube's daily API quota,
so the live keys refresh once a minute and Channel Stats every 10 minutes (one read per channel,
shared by its keys).

No client secret ships in the plugin. With NerveDeck's Google app, the code exchange and token
refresh go to the NerveDeck website (`NERVEDECK_GOOGLE_TOKEN_URL`, set at build time), which must:
accept the same form POST as `https://oauth2.googleapis.com/token` (`grant_type`, `code`,
`redirect_uri`, `code_verifier`, `client_id`, or `refresh_token`), add `client_secret`, forward it to
Google and return Google's JSON reply unchanged.
