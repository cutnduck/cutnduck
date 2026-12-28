# Building the Windows installer on your own computer

The GitHub workflow (`.github/workflows/windows.yml`) builds the installer on a small 2-core
machine: about 45 minutes from scratch, about 9 with its cache. On a desktop computer the same
build takes a fraction of that, and the build folder stays between builds.

`tools/build-windows.ps1` builds it with the same settings as the workflow. Those settings
matter: speech recognition (whisper.cpp) must be built

- **for AVX2 only**, not for the processor of the computer that builds it: built on a processor
  with AVX-512 (e.g. a Ryzen 9000), a "native" build would crash on ordinary laptops;
- **with clang-cl**, Visual Studio's own clang: built with Microsoft's compiler, recognition ran
  12 times slower.

## One-time setup

Everything here is free. Run the `winget` lines in a terminal (PowerShell), one at a time.

1. **Visual Studio Build Tools** (the C++ compiler, the Windows SDK, CMake, Ninja and clang-cl).
   Download *Build Tools for Visual Studio* from
   <https://visualstudio.microsoft.com/downloads/> (under *Tools for Visual Studio*), run it and
   choose:
   - the workload **Desktop development with C++**;
   - under *Individual components*: **C++ Clang Compiler for Windows** and **MSBuild support for
     LLVM (clang-cl) toolset**.

   (A full Visual Studio with the same workload and components does as well.)

2. **Rust**:

   ```powershell
   winget install Rustlang.Rustup
   ```

   Then, in a new terminal: `rustup default stable-msvc`.

3. **LLVM** (whisper-rs reads whisper.cpp's headers with its libclang; the script falls back to
   the one in Visual Studio if this is missing):

   ```powershell
   winget install LLVM.LLVM
   ```

4. **Python** (to list the libraries' licences for the installer) and **Git**:

   ```powershell
   winget install Python.Python.3.13
   winget install Git.Git
   ```

5. **The Tauri command-line tool** (takes several minutes, once), in a new terminal:

   ```powershell
   cargo install tauri-cli --version "^2" --locked
   ```

6. **The code.** The repository is private: add an SSH key of this computer to your GitHub
   account (*Settings → SSH and GPG keys*), then:

   ```powershell
   git clone git@github.com:<owner>/cutnduck.git
   ```

   (The repository uses SHA-256 commit ids: Git for Windows from winget handles them.)

## Building

In the repository's folder:

```powershell
git pull
powershell -ExecutionPolicy Bypass -File tools\build-windows.ps1
```

The script finds Visual Studio and its clang-cl, sets the build settings, and prints where the
installer is: `target\release\bundle\nsis\CutnDuck_<version>_x64-setup.exe`. The first build
takes longest; later ones only rebuild what changed.

Options:

- `-Test`: run the engine's tests first, as the workflow does;
- `-Cli`: also build `target\release\cutnduck-cli.exe`, for timing transcription (below).

When the build settings change (the script or the workflow), the script rebuilds whisper.cpp
by itself: whisper-rs does not notice such changes on its own.

Listing the licences rewrites `ui/licenses.txt` (Windows uses a few more libraries than Linux);
that change can be left uncommitted, and does not mark the build as modified.

## Timing transcription

With `-Cli`, the command-line tool can time recognition without the app. It uses the models the
app downloaded (transcribe once in the app first):

```powershell
target\release\cutnduck-cli.exe transcribe recording.wav --model small -o out.txt
```

It ends with a line like `6:14 of speech in 160.0 s (25.7 s per minute, 4 threads)`. Add
`--threads N` to try another number of threads.

Each transcription in the app also writes its steps and speed to the log, so a problem report
(*Ustawienia → Raport o problemie…*) shows the same figures.
