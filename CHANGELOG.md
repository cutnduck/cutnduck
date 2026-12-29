# Changes

## 0.3.0

- **Trim clips in the mix** by dragging their edges. The hidden audio stays in the clip and can be pulled out again, also after a split.
- **Repeat music** by pulling the right edge of a clip past the end of its audio. Dashed lines show where it starts again, also on tracks with *loop* on.
- **New versions:** the program can look for them once a day and says so when there is one. It asks first; the switch and a **Check now** button are in the settings.
- Projects with trimmed or repeated clips need this version. Others still open in 0.2.0.

**Downloads**

- **Windows 11:** `CutnDuck_0.3.0_x64-setup.exe`. The installer is not signed, so Windows may warn about an unknown publisher: choose *More info*, then *Run anyway*.
- **Linux (experimental):** `cutnduck_0.3.0_amd64.deb`, for Ubuntu 22.04, Debian 12 and newer. Install it with `sudo apt install ./cutnduck_0.3.0_amd64.deb`.

Install it over the old version; projects and settings stay.

## 0.2.0

The first public version.

**What it does**

- **Voice editor:** cut, mark and remove, copy and paste, shorten pauses, trim the ends, low-cut, noise reduction, normalization to a peak or to a loudness (EBU R128) and a compressor. Every change can be undone.
- **Recording** from a microphone or audio interface, with pauses; add to a recording or say a sentence again.
- **Mix:** up to 10 voice and music tracks; the music turns itself down while someone speaks. Projects can be saved and opened on another computer.
- **Transcription:** speech to text in 29 languages, on the computer itself or on a server in the local network.
- **Export** to MP3 and WAV, with a copy to chosen folders.
- **Unfinished work** is offered again after a crash.
- In **English and Polish**.

**Downloads**

- **Windows 11:** `CutnDuck_0.2.0_x64-setup.exe`. The installer is not signed, so Windows may warn about an unknown publisher: choose *More info*, then *Run anyway*.
- **Linux (experimental):** `cutnduck_0.2.0_amd64.deb`, for Ubuntu 22.04, Debian 12 and newer. Install it with `sudo apt install ./cutnduck_0.2.0_amd64.deb`.

**Good to know**

- The first transcription downloads a speech recognition model (190 or 574 MB). After that it works offline.
- On a laptop without a fast processor, transcription with the accurate model can take longer than the recording itself. The fast model is several times quicker.
- Transcription on the computer needs a processor with AVX2. Everything else works without it.
- **If you tried an earlier test version:** export unfinished work or save it as a project before updating. This version cannot restore it. Saved projects and settings are not affected.
