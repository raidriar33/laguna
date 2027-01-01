<p align="center"><img src="media/logo.svg" alt="" width="96"></p>

<h1 align="center">Laguna</h1>

<p align="center"><b>English</b> · <a href="README.uk.md">Українська</a> · <a href="README.ru.md">Русский</a></p>

<p align="center"><img src="media/home.png" alt="Laguna: home page with glass panels, library, queue and player" width="860"></p>

<p align="center"><strong>A liquid-glass music player for Spotify, written in Rust.</strong><br>
Real GPU refraction, no browser engine. For Windows 11.</p>

<p align="center">
  <a href="https://github.com/raidriar33/laguna/releases"><strong>Download</strong></a> ·
  <a href="#getting-started">Getting started</a>
</p>

> **Early version (0.2.2).** The interface, the sign-in screen and the unit tests have been checked. Playing music with a real account works on one PC; others have not been tried yet. Please [open an issue](https://github.com/raidriar33/laguna/issues) if something breaks.

> Laguna is an unofficial, independent project. It is not affiliated with or endorsed by Spotify. Spotify is a trademark of Spotify AB.

## What it looks like

| Playlist | Light theme |
|---|---|
| ![A playlist page in Laguna](media/playlist.png) | ![Laguna's light theme](media/light.png) |

The screenshots show demo data.

<p align="center"><img src="media/classic.png" alt="The Classic look: flat dark panels and blue controls" width="860"></p>

The Classic look.

## Features

- **Liquid glass.** Panels blur what is under them, bend it at the edges and catch the light. It is a custom OpenGL shader.
- **Four looks.** Liquid glass, Matte, a flat Classic with blue controls, or Black. Settings → Appearance → Interface style.
- **Colour from the cover.** The backdrop follows the playing song and fades softly to the next one.
- **Your music.** Playlists, liked songs, albums, artists, podcasts, search, queue and lyrics.
- **Full controls.** Play, pause, seek, skip, volume, shuffle, repeat, media keys and Spotify Connect devices.
- **Quiet when idle.** Laguna paints only when something changes.
- **Updates itself.** Laguna checks this page once a day, downloads a signed new version and installs it at the next start. You can turn it off in Settings.
- **Languages.** English, Ukrainian, Russian and more; Laguna follows Windows, or choose in Settings.
- **Command line.** `Laguna.exe play-pause`, `next`, `volume 30`, `now-playing` and more; see `Laguna.exe --help`.

Laguna does not block ads, bypass Premium or download songs.

### Measured

One laptop (Ryzen 7 7735HS, Windows 11), the release build on the sign-in screen:

| | |
|---|---|
| Launch to first frame | 0.76–0.95 s |
| Memory in Task Manager, 24 s after the start | about 5 MB (93 MB while it starts) |
| Processor at rest | 0% over 20 s |

With the demo library open, 0.2.2 rests at about 15 MB and scrolls at about 22 MB. Most of what starting up takes belongs to the graphics driver; Laguna hands it back to Windows after 12 seconds. The reserved (committed) memory stays at 130–150 MB, and your own library may need more.

## Requirements

- Windows 11, 64-bit. Windows 10 may work but is untested.
- **Spotify Premium.** Spotify requires it to register an app and to play music.
- A free Client ID of your own; the steps are below.

## Getting started

**1. Download.** Get the zip from [Releases](https://github.com/raidriar33/laguna/releases), unpack it and run `Laguna.exe`. The program is not code-signed, so Windows SmartScreen may warn you. You can compare the SHA-256 in the release notes, or build it yourself.

**2. Get a Client ID** (once, about two minutes).

1. Open the [Spotify developer dashboard](https://developer.spotify.com/dashboard) and sign in. Verify your email if it asks.
2. Choose **Create app**. Any name and description will do; leave the website empty.
3. Under **Redirect URIs** add exactly `http://127.0.0.1:8989/login`.
4. Tick **Web API** if it is offered, read and accept the terms, and save.
5. Copy the **Client ID**. You do not need the client secret; never share it.

**3. Sign in.** Paste the Client ID into Laguna and choose **Sign in with Spotify**. You approve access in your browser, and Laguna never sees your password.

**4. Set up sound.** Laguna offers two players:

- **Spotify Soloist** (recommended) is Spotify's own player. Get your key from the [Soloist page](https://developer.spotify.com/dashboard/soloist), paste it into Laguna, then choose "Laguna Soloist" once in the device list of the regular Spotify app.
- **The built-in player** uses [librespot](https://github.com/librespot-org/librespot). It is unofficial, and Spotify sometimes refuses to play a song through it.

### Problems

| Problem | Try |
|---|---|
| Error about the redirect URI | It must match `http://127.0.0.1:8989/login` character for character |
| **Create app** is greyed out | Verify your email, then reload the page |
| Soloist is not in the device list | Play a song in the regular Spotify app, then open the list again |
| No sound | Open the device menu in Laguna's player bar and choose this computer |

## Build from source

You need [Rust](https://rustup.rs) 1.98 and the Visual Studio 2022 C++ build tools.

```powershell
git clone https://github.com/raidriar33/laguna
cd laguna
cargo build --release
```

The program is `target\release\laguna.exe`. To see the interface without an account:

```powershell
cargo run --release --features demo -- --demo
```

The glass is in [`src/glass.rs`](src/glass.rs).

## Credits

Laguna is based on **[Spotifast](https://github.com/crmne/spotifast)** by Carmine Paolino. The Spotify connection, the library and most of the app are that project's work. If you want a mature player for Windows, macOS and Linux, use Spotifast. Laguna adds the glass renderer, the new look and its own name and icon. Please report Laguna's problems here, not to Spotifast.

Also used: [librespot](https://github.com/librespot-org/librespot), [egui](https://www.egui.rs), [fastframe](https://fastframe.dev), [Inter](https://rsms.me/inter/), [Noto Emoji](https://github.com/googlefonts/noto-emoji) and [Lucide](https://lucide.dev) icons.

Laguna was made with AI help: the code with Claude, the logo and the glass optics and colours with ChatGPT.

## Licence

[MIT](LICENSE). Spotifast is © 2026 Carmine Paolino.
