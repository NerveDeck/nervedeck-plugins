# Radial Menu

A ring of eight at your mouse pointer. Press your shortcut, move towards what you want and click: it runs in the
app you are in, which keeps the keyboard all along. The menu has no actions of its own: what is on the ring is a
NerveDeck profile of the type Radial.

## Using it

- **Open** with the shortcut in **Devices > Radial Menu** (Ctrl + Alt + Space at first).
  It opens the profile whose rule fits the app you are in, else the default one.
- **Choose** by moving in a direction and clicking. The distance does not matter much. Or press **1** to **8**: the
  top is 1, the others follow clockwise.
- **Hold** mode (set with the shortcut): keep it down, move, let go. In the middle, letting go closes the menu.
- **Folders** open in the same place, **Back** is at the top, and Backspace or a click in the middle goes back too.
- **Dials**: point at one and turn the mouse wheel; the middle button presses it.
- **Close** with Esc, the shortcut, the right button, or a click in the middle.

## What it needs

- **Windows**: WebView2, which Windows 11 has and Windows 10 gets with its updates.
- **Linux**: WebKitGTK 4.1 (`libwebkit2gtk-4.1-0` on Debian and Ubuntu, `webkit2gtk-4.1` on Arch and Fedora), and X11
  or XWayland. On Hyprland it uses `gtk-layer-shell`: the system's, else the copy in the package. On KDE Plasma, GNOME with NerveDeck's extension, and Hyprland it opens at the pointer; elsewhere on
  Wayland it may open in the middle of the screen.
- **macOS** 13 or later.
