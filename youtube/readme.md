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

NerveDeck has no Google app of its own, so the plugin uses yours. Create it once (free):

1. In the [Google Cloud console](https://console.cloud.google.com/), create a project.
2. **APIs & Services → Library:** enable the **YouTube Data API v3**.
3. **APIs & Services → OAuth consent screen:** choose **External**, fill in the app name and your
   email, and add yourself as a test user.
4. **APIs & Services → Credentials → Create credentials → OAuth client ID**, type **Desktop app**.
5. Copy the client ID and client secret into **Connection** in any YouTube key's settings, then press
   **Sign in** and allow read-only access to your channel.

The secret and your sign-in are kept in this computer's credential store (macOS Keychain, Windows
Credential Manager, Linux Secret Service); the client ID stays in NerveDeck's plugin data folder.

An app left in **Testing** on the consent screen gets refresh tokens that Google expires after 7 days,
so you would sign in again every week. Setting the app to **In production** (Publishing status on the
consent screen) avoids that; Google may show an "unverified app" warning on your own sign-in, which you
can accept for an app you made yourself.

On Windows and macOS you can instead install Elgato's YouTube plugin for Stream Deck from a file;
NerveDeck runs Stream Deck plugins.

## How it works

The YouTube Data API with your Google sign-in. Every call counts against your Google app's daily API
quota, so the live keys refresh once a minute and Channel Stats every 10 minutes (one read per channel,
shared by its keys). Sign-in uses PKCE on a loopback port (`127.0.0.1:47812`); code exchange and token
refresh go straight to `https://oauth2.googleapis.com/token`.
