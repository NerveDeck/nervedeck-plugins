## 3.0.0

- Bring your own Google app: NerveDeck no longer ships a Google client ID or exchanges tokens through
  its website. Enter your own Google Cloud app's client ID and secret under Connection (steps in the
  readme); sign-in and token refresh go straight to Google. Existing sign-ins made with NerveDeck's app
  stop working: sign in again with your own.

## 1.3.1

- A proper app icon in the Plugins store and sidebar (`icons/app-icon.svg`).

## 1.3.0

- Channel Stats: subscribers, total views or videos for a channel by @handle, ID or URL (your own
  when empty), from `channels?part=statistics` with the existing read-only sign-in; refreshed every
  10 minutes, one quota unit per channel per refresh.
