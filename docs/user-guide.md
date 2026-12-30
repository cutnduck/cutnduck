# Cut'n'Duck – a short guide

Cut'n'Duck prepares a voice (cleans it up, evens out its loudness) and mixes it with music that turns itself down while someone speaks. It works offline.

*Polish version: [poradnik.md](poradnik.md). The program speaks both languages: choose one in **3 · Settings**, under **Program**.*

The program has three tabs: **1 · Voice editor**, **2 · Mix with music** and **3 · Settings**.

## 1. Voice editor

1. **Open…** and choose a recording (WAV, MP3, OGG, FLAC, M4A), or make a new one (**● Record**, described below). The original file is never changed.
2. **Select** a part by dragging the mouse across the waveform. A click sets the cursor, Shift+click extends the selection.
3. **Remove what you don't need:**
   - **Del** – deletes the selected part at once,
   - **M** – marks a part for removal (in red), **U** – removes the mark,
   - **Shift+Del** – deletes all the marked parts together.

   A convenient way to work: listen to the whole recording and only mark (M), then delete everything with one Shift+Del.
   - **Shorten to** (in the *Pauses* box) – shortens every pause longer than the time next to it (e.g. 0.5 s) to that length, in the selection or in the whole recording. The program finds the silence by itself, in noisy recordings too; the ends of words and the breath before the next sentence stay.
   - **Trim ends** – removes the silence before the first and after the last word (keeps 0.1 s before and 0.25 s after).
4. **Clean up the recording** (best done before evening out the loudness):
   - **Low-cut** – removes rumble, wind, microphone bumps and hum below the frequency you set. It does not change the voice; usually 80 Hz, for higher voices 100–120 Hz is fine. It helps with almost every recording made in the street or over the phone.
   - **Reduce noise** – removes steady background noise: street, air conditioning, buzzing, phone line hiss. 100% removes the most; less (e.g. 80%) keeps some of the original, so the voice sounds more natural. Always listen to the result – with very loud noise the voice may sound as if it were under water; then use less. It cannot remove noise that is louder than the voice itself.
5. **Even out the loudness:**
   - **To loudness** (LUFS) or **To peak** (dBFS) – normalization to the level next to the button. **Measure** shows the loudness of the selection or of the whole recording.
   - **Compressor** – evens out the difference between quiet and loud words; **Apply** in its box runs it. The default settings are usually enough.

   If nothing is selected, the change applies to the whole recording.
6. **Length:** in the **Target** field enter how long the piece should be (e.g. *40* or *1:30*). Next to the length you can see how much is too long or how much is missing – already without the marked parts, so just keep marking until it says *on target*.
7. **When the recording is ready:** **Export** saves a file (choose the format next to it), and **Send to mix →** puts it on the voice track of the mix.

**Red tips on the waveform** (in the editor and in the mix) are places louder than 0 dB: they would be distorted in an exported file. Inside the program the sound is still whole – just turn it down, e.g. with **To peak** set to −1 dBFS.

Every change can be undone: **Ctrl+Z** (undo), **Ctrl+Y** (redo). **Help for the voice editor** (the button at the bottom) lists all the keys.

### Copying, pasting and inserting

- **Copy** (**Ctrl+C**) remembers the selected part, **Ctrl+X** copies and deletes it.
- **Paste** (**Ctrl+V**) puts it at the cursor or in place of the selection. The copied part stays available after you open another recording – this is how you take a quote from an interview into your own piece.
- **Insert file…** puts in a whole file (e.g. a quote trimmed earlier) at the cursor or in place of the selection.

The inserted part is selected in blue, so you can listen to it at once, and **Ctrl+Z** takes it out. The joins get very short fades so they don't click.

### Recording

1. **● Record** (or the **R** key) opens the recording window.
2. Choose the **Input** (the audio interface or mixer) and the **Channel** the microphone is connected to – usually *1 (mono)* or *2 (mono)*. The program remembers the choice.
3. Say a few sentences and set the gain on the interface or mixer so that the loudest words reach about −6 dB. If **CLIP** lights up, lower the gain.
4. **● Record** (or **Space**) starts, **■ Stop** (or **Space**) ends. The recording opens in the editor as “Recording day.month time”.

**Pause** (or the **P** key) pauses the recording, e.g. to cough or to look for your notes; **● Go on recording** (or **P**) continues the same recording. What is said during a pause is not recorded.

**Going on with a stopped recording:** press **● Record** again. The **Recording** field shows where the next part will go, and you can change it:

- *add at the end* – suggested when the cursor is at the end (as it is right after recording),
- *insert at the cursor* – suggested when the cursor is somewhere else in the recording; the rest moves further on,
- *replace the selection* – suggested when something is selected,
- *open as a new recording* – starts afresh.

The added part is selected in blue, and **Ctrl+Z** takes it out. The next recording goes right after it. Remove a part that went wrong in the editor later.

**Starting afresh:** **New** removes the recording from the editor. If it has not been exported or sent to the mix, the program asks first, because this cannot be undone.

**Recording a sentence again:** select the sentence in the editor and press **● Record**. The **Recording** field will say *replace the selection* – the new recording goes exactly there and the rest is not touched. Ctrl+Z undoes it.

Listen to yourself on headphones connected to the interface or mixer – the program does not play the microphone back, because you would hear it with a delay. The recording is written to the disk as you speak: if the program or the computer freezes, what was recorded comes back in the **Unfinished work** window.

If the meter shows nothing: check the channel and whether the microphone is on, and in Windows also **Settings → Privacy & security → Microphone** (access for desktop apps must be on).

### Transcription (speech to text)

**Transcribe…** saves what is said in the recording open in the editor (with your changes) as a *.txt* text file. Just choose where to save it. A window shows the progress, and **Cancel** stops the work (it may take a few seconds to stop). Music and silence are skipped; after a longer break in the speech the text starts a new paragraph.

- Choose the **speech language** in **Settings** (the *Transcription* section). It has to match the language spoken in the recording – otherwise the text may have more mistakes or even come out in another language. It does not depend on the language of the program. One recording means one language; parts in another may come out wrong.
- **It works offline.** Only the first time, the program downloads a speech recognition model (*accurate*, 574 MB, or *fast*, 190 MB) and keeps it on this computer. It asks before downloading.
- Choose the **model** in **Settings** (the *Transcription* section): *accurate* makes fewer mistakes and is better with names, but on a laptop with an i3 processor it needs about 2 minutes for every minute of the recording; *fast* takes about half a minute per minute but makes more mistakes.
- **Transcription server (optional):** if there is a computer on your network with an NVIDIA graphics card running *whisper-server* (from the whisper.cpp project), enter its address in **Settings** (e.g. `192.168.1.20:8080`) and click **Check** (how to set one up: [transcription-server.md](transcription-server.md)). The recording then goes to that computer on the local network – usually over ten times faster, and still without the internet. When the server does not answer, the program offers to transcribe on the laptop. The server works on one recording at a time; others wait. **Cancel** stops waiting at once, but the server finishes the recording it has started.
- The text is a draft: **always read it through**. The most common mistakes are in surnames, street names and numbers.

## 2. Mix with music

- **Tracks:** **+ voice** adds a voice track, **+ music** a music track (at most 10). Voice tracks turn down music tracks; the orange line shows the level of the music.
- **Adding files:** the **+ clip** button on a track (on an empty one also **+ Add a clip from a file…**), or drag a file onto a track from the file manager or from the **★ Favourites** panel.
- **Clips:**
  - drag left/right to move a clip, up/down to move it to another track (Alt turns snapping off),
  - **drag the edge** of a clip (the pointer turns into ↔) to shorten it. The hidden audio stays in the clip, also in a saved project, so you can pull the edge out again,
  - **repeat music:** pull the right edge of a music clip past the end of its audio and it plays again from the beginning. Dashed lines show where it starts again, and **↻ 2.5×** how many times it plays. With the beginning of the clip hidden, only the part after it repeats,
  - edges snap to the end of the clip's own audio and of each repeat, to other clips and to the cursor (Alt turns snapping off),
  - **←/→** moves the selected clip by 10 ms (100 ms with Shift), **Del** deletes it,
  - **Split** (the **S** key) splits the clip at the cursor into two parts that can be moved and deleted separately; click on the time ruler to set the cursor. On a track with **loop** on, only the second part then repeats,
  - a double click opens the clip in the editor (only the part that is heard) – after your corrections, **Send to mix →** replaces it in the same place.
- **Track buttons:** **M** mutes the track, **S** plays only this track (Ctrl+click adds more), **loop** repeats the last music clip until the end of the mix (off by default – turn it on when the song is shorter than the mix), the **⠿** handle changes the order.
- **Help for the mix** (the button at the bottom) lists everything you can do with the mouse and the keys.
- **Export mix** saves the finished file. The format and normalization are in the **Settings** tab.

After every export (of the voice or the mix) the program can copy the file to folders you have set up, e.g. on a network drive – add them in **⇪ Copy destinations**.

## 3. Settings

Here are the times (music intro, gaps, how long the music plays after the voice, fades), the ducking of the music (by how many dB, how fast), and the normalization and export format of the mix. The **Transcription** section has the speech recognition model and, optionally, the address of a transcription server; these do not go into the sound settings file. Changes work at once and the program remembers them. **Restore default settings** goes back to the original ones. The **Program** section has the language of the program.

**New versions.** At the first start the program asks whether it should look for new versions by itself. If you agree, it checks once a day when it starts, and shows a strip at the top of the window when there is one: **What's new and download** opens its page in the browser, **Skip this version** stops the reminders until the next one. You can change this in the **Program** section, where **Check now** looks at once. The program only asks GitHub which version is the newest; it sends nothing about you or your recordings (GitHub sees the address of your internet connection, like any website). It never installs anything by itself.

**Settings that work well can be passed on to others.** **Export settings…** saves all the sound settings to a file: those of the voice editor (loudness, true peak limit, compressor, low-cut, noise reduction strength, longest pause, export format) and of the mix (times, ducking, normalization, export format). **Import settings…** loads such a file and first shows what will change (*Now* → *From the file*); nothing changes until you click **Apply**. **Ctrl+Z** in the mix undoes a change of the mix settings. Favourites, copy destinations and the chosen recording input are not in the file – everyone has their own.

## Projects

A project is a `.cutnduck` folder with the mix and its recordings – save it and come back to the work later, on another computer too.

- **New**, **Open…**, **Save** (**Ctrl+S**), **Save as…**. Projects normally go to the *Documents\CutnDuck* folder.
- A project that is open on another computer is read-only. If that computer has frozen, use **Take over**.

## Favourites

The **★ Favourites** panel keeps files you often use (jingles, music beds) in groups. **+ group** makes a group, **+ files** and **+ folder** add files to it (a folder always shows what is in it now). ▶ plays a file; dragging it onto a track or double-clicking it adds it to the mix.

## When something goes wrong

- **The program closed unexpectedly:** the next time it starts, the **Unfinished work** window appears. **Restore** goes back to the work, **Later** leaves it for the next time, **Discard** deletes it for good.
- **Error report:** after such a closure the program also offers **Save report…** – it saves a single *.zip* file (the version of the program and the system, the event log, the description of the error; no recordings or texts). Send it to the person who looks after the program, preferably with a few words on what was happening. Nothing is sent by itself. When the program works badly but does not close, **Settings → Problem report…** saves the same report. The files are in `%LOCALAPPDATA%\CutnDuck\logs` and `crashes`.
- **Closing with unsaved changes:** the program asks whether to close, **discard the changes** or cancel.
- **No sound:** check that the sound device is connected and press play again.
- **The CLIP sign:** the signal reached 0 dBFS – turn the sound down or use normalization. A click clears the sign.

## The most useful keys

| Key | What it does |
|---|---|
| Space | play / stop (in the editor it plays the selection, if there is one) |
| R | record (in the recording window Space starts and ends, P pauses and continues) |
| Del | delete the selected part / clip |
| S | in the mix: split the clip at the cursor |
| M / U | mark for removal / remove the mark |
| Ctrl+C / Ctrl+X / Ctrl+V | copy / cut / paste |
| Ctrl+A | in the editor: select the whole recording |
| Shift+Del | delete all marked parts |
| Ctrl+Z / Ctrl+Y | undo / redo |
| Ctrl+S | save the project |
| Esc | clear the selection |
| Home / End | cursor to the start / end |
| mouse wheel | zoom (Shift+wheel scrolls) |
