# sd-devices

Use a Stream Deck with NerveDeck. No actions of its own: the plugin brings the hardware, NerveDeck's
profiles decide what it does.

| Layout | Devices | Keys | Also |
| --- | --- | --- | --- |
| `StreamDeckPlus` | Stream Deck + | 4 x 2 | 4 dials, touch strip |
| `StreamDeckPlusXL` | Stream Deck + XL | 9 x 4 | 6 dials, touch strip |
| `StreamDeckClassic` | Stream Deck 2019, MK.2, MK.2 Scissor, 15-key module | 5 x 3 | |
| `StreamDeckXL` | Stream Deck XL (both), 32-key module | 8 x 4 | |
| `StreamDeckNeo` | Stream Deck Neo | 4 x 2 | 2 touch sensors |
| `StreamDeckMini` | Mini, Mini 2022, Mini Discord, 6-key module | 3 x 2 | |

The first Stream Deck (USB id `0060`) and the models without a page in the HID documentation (Pedal,
Studio) are not supported. The Neo's small window is not drawn on, and its sensors take no picture.
Backgrounds behind the keys are drawn on the Stream Deck + only. A strip tap works; a long touch and a
flick do nothing.

## What it does

- **Keys** show what NerveDeck resolves for the tile: title, icon and state, as pictures the plugin draws.
- **Dials**: turn and press go to the dial slot (Single, Stack, Wheel or Trigger layout). Tapping a strip
  section is that dial's press.
- Switch the device on, give it profiles and a default in **Devices > Hardware**.

## Setup

- The device must be free: close any other program that uses it (the vendor's app, OpenDeck).
- **Linux**: the plugin opens the device through `hidraw`; the usual udev rule that gives your user access
  to the vendor's devices (USB id `0fd9`) is needed.

## Status

Written from the vendor's public HID documentation (docs.elgato.com/streamdeck/hid) and not run on real
hardware yet. Only the Stream Deck + has a virtual device (`nervedeck-dev-tools/sd-fake-usb`). The points
the documentation leaves open are listed at the top of `src/usb.rs`.
