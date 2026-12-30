# Cut'n'Duck

*Po polsku: [instalacja](docs/instalacja.md) · [poradnik](docs/poradnik.md)*

A voice editor and mixer for radio. Record or open a voice, clean it up, cut it and even out its loudness, then mix it with music that turns itself down (*ducks*) while someone speaks.

It is made for people who want a finished piece, not an audio workstation, and runs on ordinary office laptops.

- **Voice editor:** cutting, shortening pauses, noise reduction, normalization to a peak or to a loudness (EBU R128), compressor, recording with pauses and retakes.
- **Mix:** up to 10 tracks, automatic ducking, split and looped clips, favourites for jingles and music beds.
- **Transcription:** the speech in a recording as text, in Polish, English and 27 other languages.
- **Offline:** your recordings stay on your computer, unless you set up a transcription server on your own network. The internet is needed once, to download the speech recognition model, if you use transcription. If you agree, the program also asks GitHub once a day whether there is a newer version.
- **Safe:** original files are never changed, and unfinished work comes back after a crash.
- **In English and Polish**, chosen in the settings.

It is used on Windows 11 and developed on Linux.

**Do you use Cut'n'Duck?** The program reports nothing back, so we only know if you tell us: [open an issue](../../issues/new) or write to [cutnduck@interia.eu](mailto:cutnduck@interia.eu), and say what you use it for and what is missing. Problems and ideas are welcome too, in English or Polish. Issues are public, so send anything private, such as a problem report or a recording, by email.

## Background

Cut'n'Duck began at a local radio station. The people there are not sound engineers: they record a voice, cut out the mistakes, put music under it and need the result on air soon. Big audio programs can do all that, but they take time to learn, and the same few steps have to be repeated by hand every day. The aim was a program as simple as a toaster: it does this one job, on the laptops already there, without an account or the internet.

### Written by prompting

All of the code, the texts and these guides were written by an AI model (Claude, in Claude Code) from a person's instructions. The person decided what the program should do and how it should behave, and tried it on real recordings and computers; the AI wrote the code and its automated tests. We say so openly, so that you can judge for yourself how far to trust it. Bug reports and corrections are welcome, whoever or whatever writes them.

## Installing

*Po polsku: [instalacja.md](docs/instalacja.md).*

Download the newest version from [Releases](../../releases). What changed in each is in [CHANGELOG.md](CHANGELOG.md). From 0.3.0 on, the program can tell you when there is a newer one; you install it the same way, over the old one.

- **Windows 11:** download the installer and run it. It is not signed, so there may be two warnings. They say that the file is new or little known, not that something harmful was found in it:
  - **Edge** may say that the file isn't commonly downloaded, and hold it back. In the list of downloads, point at the file, open the **…** menu and choose *Keep*, then *Show more* and *Keep anyway* (in Polish: *Zachowaj*, then *Zachowaj mimo to*). You do not have to report the file as safe or send anything to Microsoft.
  - **Windows** may warn about an unknown publisher when you start the installer: choose *More info*, then *Run anyway*.

  Do this only for a file from the Releases page here. If a warning says that the file is harmful or contains a virus, do not run it, and let us know.
- **Linux (experimental):** a `.deb` package for Ubuntu 22.04, Debian 12 and newer, and systems based on them, on 64-bit Intel and AMD computers. Install it with

  ```bash
  sudo apt install ./cutnduck_*_amd64.deb
  ```

Transcription on the computer itself needs a processor with AVX2 (most made since about 2015); the rest works without it.

## Guides

| | English | Polish |
|---|---|---|
| Installing | [above](#installing) | [instalacja.md](docs/instalacja.md) |
| Using the program | [user-guide.md](docs/user-guide.md) | [poradnik.md](docs/poradnik.md) |
| A transcription server for the local network (optional) | [transcription-server.md](docs/transcription-server.md) | [serwer-transkrypcji.md](docs/serwer-transkrypcji.md) |
| Building the Windows installer | [building-windows.md](docs/building-windows.md) | – |

## Translating

Every text of the program is in one file for each language, and most of the work needs no programming: [how to translate](lang/README.md).

## Code

| Folder | What is in it |
|---|---|
| `crates/engine` | the audio engine (Rust): storage, editing, effects, mixing, playback, recording, export |
| `crates/app` | the desktop app (Rust, [Tauri 2](https://tauri.app)) |
| `ui` | the interface: one HTML page, without a build step |
| `lang` | the texts, one file for each language |

To run it from the source you need Rust, CMake, clang and [what Tauri needs on your system](https://tauri.app/start/prerequisites/):

```bash
cargo run -p cutnduck
```

The tests of the engine and of the texts:

```bash
cargo test -p cutnduck-engine
```

## Licence

Copyright © 2026 Cut'n'Duck authors

Cut'n'Duck is free software: you can use it, share it and change it under the terms of the GNU Lesser General Public License, version 3 or (at your option) any later version. It comes without any warranty. The full text is in [COPYING.LESSER](COPYING.LESSER), which adds permissions to the GNU General Public License in [COPYING](COPYING).

The libraries it uses have their own licences, listed in [ui/licenses.txt](ui/licenses.txt) and in the program under **Settings → Library licences…**. The speech recognition models are not part of the program; it downloads them when you ask for transcription.
