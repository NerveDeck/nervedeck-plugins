# Philips Hue

Control Philips Hue lights, rooms and zones from NerveDeck through your Hue Bridge. Works on
Windows, macOS and Linux. No Hue account is needed: everything stays on your network.

## What it does

- **Power**: turn a light, a room, a zone or all lights on and off. The key follows the lights,
  also when they are switched from the Hue app or a switch.
- **Brightness** and **Color Temperature** (2000–6500 K) dials, plus a **Set Brightness** key for
  a fixed value. Turning brightness to 0 switches the lights off.
- **Set Color**: set a color (`#RRGGBB`) on color lights.
- **Scene**: recall a scene.

## Setup

In any action's settings page press **Pair bridge**, then the round **link button** on top of the
Hue Bridge within 30 seconds. The bridge is found on your network automatically; type its address
only if it is not (Hue app ▸ Settings ▸ My Hue system ▸ Bridge).

If the bridge gets a new address from your router, the plugin finds it again by its bridge id.
If NerveDeck is removed from the bridge's list of apps, pair it again.

## How it works

The plugin uses the bridge's local REST API (`http://<bridge>/api/<username>/…`). The bridge is
found by mDNS (`_hue._tcp`), or by Signify's discovery service when mDNS finds nothing. Pairing
creates a bridge username for NerveDeck, stored only in this computer's credential store (macOS Keychain, Windows Credential Manager, Linux Secret Service). Keys refresh
every 3 seconds from one shared reply, well within the bridge's request limits.
