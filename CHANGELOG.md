# Changes

## 0.4.0

- **Fixed: a clip could be lost from a saved project.** After opening a project again, *Send to mix* could put the new recording in the place of another clip, and saving then deleted that clip's audio. Projects saved with older versions are safe with this one too.
- **A clearer voice editor screen:** the tools are in four boxes in the order of work (clean-up, pauses, compressor, loudness), and a button is named after what it does, with its number next to it. Playing, cutting and zooming are right above the waveform, which grows with the window; results show below it.
- **A tidier mix screen:** the project, the tracks and the export share one line, the selected clip has its own, and playing, undo and zoom are right above the timeline.
- **Adding a clip is easier to find:** a track without clips has a button for it in the timeline, and the one in the track's header stands out and is called *+ clip*.
- The descriptions below the editor and the mix are now lists that open with a **Help** button at the bottom.
- A clip with trimmed edges keeps them when its edited version is sent to the mix again, and the speech stays in its place.
- Opening a clip in the editor no longer clears *redo* in the mix, and undoing a trim no longer makes *Send to mix* add a second copy.
- No click where repeated music is split close to the place where it starts again.
- Keys pressed while a clip is dragged with the mouse do nothing (*S* could double the music).
- No more notices about new versions for those who answered *No* and then used **Check now**.
- The README explains the warning with which Edge may hold the installer back, and there is an [installation guide in Polish](https://github.com/cutnduck/cutnduck/blob/main/docs/instalacja.md).

**Downloads**

- **Windows 11:** `CutnDuck_0.4.0_x64-setup.exe`. The installer is not signed: Edge may hold it back (choose *Keep*, then *Keep anyway*), and Windows may warn about an unknown publisher (choose *More info*, then *Run anyway*).
- **Linux (experimental):** `cutnduck_0.4.0_amd64.deb`, for Ubuntu 22.04, Debian 12 and newer. Install it with `sudo apt install ./cutnduck_0.4.0_amd64.deb`.

Install it over the old version; projects and settings stay.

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
