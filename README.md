<div align="center">

<img src="docs/icon.png" alt="" width="96">

# HexCTRL

**Your own screens on the round display of the Cooler Master Atmos II cooler. Linux & Windows.**

[Getting started](#getting-started) · [Pages](#pages) · [Setup](#setup) · [Development](#development)

<img src="docs/screens.png" alt="The clock, music, PC and Claude pages" width="820">

</div>

A small app written in Rust that draws the display of the pump head (USB `2516:0222`).
It has a window with a live preview, lives in the tray and reconnects the display on its own.

## Pages

| Page | What it shows |
|---|---|
| **Clock** | five faces in any colour, 12 or 24 hours, date, optional temperature and humidity |
| **Music** | cover, track and progress from Spotify or Jellyfin, opens when music starts |
| **PC** | four styles: CPU and GPU load and temperature, RAM, internet speed |
| **Claude** | 5-hour and weekly limits of Claude Code, skipped while it is not running |
| **Media** | one picture or video stored in the display, which plays without the app too |

Switch pages with `Ctrl+Alt+←/→`. Each page can be turned off and reordered, and one of
them is the default. The display can be dimmed or switched off at night and while the
computer is locked, and temperatures shown in °F.

<div align="center">
<img src="docs/clocks.png" alt="Four of the clock faces" width="820">
<br><br>
<img src="docs/pc.png" alt="The four styles of the PC page" width="820">
</div>

<div align="center">
<img src="docs/window.png" alt="The settings window with a live preview of the display" width="820">
</div>

## Getting started

Download the AppImage (Linux) or `hexctrl.exe` (Windows) from
[Releases](../../releases), or build it yourself:

```bash
cargo run --release
```

On Linux, allow access to the USB device once:

```bash
sudo cp packaging/70-hexctrl.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Only one program can drive the display, so close MasterCTRL and similar tools first.

## Setup

- **Spotify:** create an app at [developer.spotify.com](https://developer.spotify.com/dashboard)
  with the redirect URI `http://127.0.0.1:8888/callback`. In the Music tab pick Spotify,
  paste the Client ID and sign in.
- **Jellyfin:** in the Music tab pick Jellyfin and enter the server address, username and
  password. Only the access token is stored.
- **Claude:** click *Link with Claude Code* in the Claude tab. Needs a Pro or Max plan.
- **Media:** videos need `ffmpeg`.
- **Weather:** type a city in the Clock tab.

On Wayland, bind your system shortcuts to `hexctrl next` and `hexctrl prev`.

Settings and tokens are kept in `~/.config/hexctrl` (Linux) or `%APPDATA%\hexctrl\config`
(Windows).

## What goes over the network

| Service | When | What is sent |
|---|---|---|
| Spotify or Jellyfin | when signed in | your requests for the current track |
| open-meteo.com | when a city is set | the city name |
| speedtest.net | with the PC page on, once a day by default | test traffic (hundreds of MB on a fast line) |

## Limits on Windows

CPU temperature cannot be read without a kernel driver, and GPU statistics work with
NVIDIA cards only.

## Development

```bash
cargo test
COVER=cover.jpg cargo test -- --ignored     # extra checks, needs the internet
cargo run -- preview cover.jpg screenshots    # draw the screens without a display
./packaging/appimage.sh                       # AppImage in dist/
```

Pushing a tag such as `v0.1.0` builds both systems and publishes a release.

## Credits

Released under the [MIT licence](LICENSE). Third-party licences are in
[`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES). The display protocol comes from
[KastanEr/atmos-lcd](https://github.com/KastanEr/atmos-lcd).

This is an unofficial project. It is not affiliated with or endorsed by Cooler Master,
Spotify, Jellyfin, Anthropic or Ookla.
