# Transcription server (optional)

*Polish version: [serwer-transkrypcji.md](serwer-transkrypcji.md).*

Cut'n'Duck transcribes on any laptop, but on an i3 processor it takes long (the *accurate* model: about 2 minutes for every minute of the recording). One computer with an NVIDIA graphics card on the office network can do it for everyone, over ten times faster. Everything stays on the local network – no internet needed.

There are two ways below: [Windows](#windows) and [Ubuntu Server](#ubuntu-server-2404-lts). Both use **whisper-server** from the whisper.cpp project, and Cut'n'Duck connects to it in the same way.

## Windows

### What you need

- A computer with Windows 10/11 and an NVIDIA card with at least 4 GB of memory (e.g. RTX 3050 6 GB, RTX 3060, RTX A2000), with an up-to-date NVIDIA driver.
- **whisper-server** from the [whisper.cpp](https://github.com/ggml-org/whisper.cpp) project (MIT licence): on its *Releases* page, the ZIP file for Windows with CUDA support (with *cublas* or *cuda*, and *x64*, in its name).
- Two model files, the same ones the program uses:
  - `ggml-large-v3-turbo-q5_0.bin` (574 MB) from <https://huggingface.co/ggerganov/whisper.cpp>,
  - the speech detector `ggml-silero-v6.2.0.bin` (1 MB) from <https://huggingface.co/ggml-org/whisper-vad>.

  If Cut'n'Duck has already downloaded them, they are in `%LOCALAPPDATA%\CutnDuck\models` – just copy them.

### Starting it

1. Unpack the ZIP to a folder, e.g. `C:\whisper`, and copy both model files there.
2. In that folder run:

   ```
   whisper-server.exe -m ggml-large-v3-turbo-q5_0.bin -l pl --vad -vm ggml-silero-v6.2.0.bin --host 0.0.0.0 --port 8080
   ```

   `--vad -vm …` turns on the speech detector: music and silence are skipped, so the server does not make up sentences (“Subtitles by…”, “Thank you for watching”) where nobody speaks.

3. The Windows firewall will ask about access – allow it on **private networks** (not public ones).
4. Find the computer's IP address (`ipconfig`, e.g. `192.168.1.20`). It is best if it never changes (a fixed address set in the router).
5. In Cut'n'Duck: **Settings → Transcription → server**: enter `192.168.1.20:8080` and click **Check**.

To have the server start by itself, you can add this command to the Windows Task Scheduler (“At log on”).

## Ubuntu Server (24.04 LTS)

Docker is the simplest way: the ready-made image `ghcr.io/ggml-org/whisper.cpp:main-cuda` has everything in it (CUDA, whisper-server), and the server itself needs only the NVIDIA driver.

The card: NVIDIA with at least 4 GB of memory, RTX 20 series or newer (RTX A2000 and RTX 2000 Ada too). The image is built with CUDA 13, so **the driver must be version 580 or newer**.

### 1. The NVIDIA driver

```bash
sudo ubuntu-drivers list --gpgpu
sudo ubuntu-drivers install --gpgpu nvidia:580-server
sudo apt install nvidia-utils-580-server
sudo reboot
```

If the list shows a branch newer than 580 (ending in `-server`), you can choose that one. After the restart:

```bash
nvidia-smi
```

should show the card and, in the top right corner, **CUDA Version: 13.0** or higher.

### 2. Docker with access to the card

```bash
sudo apt install docker.io
curl -fsSL https://nvidia.github.io/libnvidia-container/gpgkey \
  | sudo gpg --dearmor -o /usr/share/keyrings/nvidia-container-toolkit-keyring.gpg
curl -fsSL https://nvidia.github.io/libnvidia-container/stable/deb/nvidia-container-toolkit.list \
  | sed 's#deb https://#deb [signed-by=/usr/share/keyrings/nvidia-container-toolkit-keyring.gpg] https://#g' \
  | sudo tee /etc/apt/sources.list.d/nvidia-container-toolkit.list
sudo apt update
sudo apt install nvidia-container-toolkit
sudo nvidia-ctk runtime configure --runtime=docker
sudo systemctl restart docker
```

### 3. The models

```bash
sudo mkdir -p /srv/whisper/models
cd /srv/whisper/models
sudo wget https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin
sudo wget https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin
sha256sum *.bin
```

The checksums must match the ones Cut'n'Duck checks:

```
394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2  ggml-large-v3-turbo-q5_0.bin
2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987  ggml-silero-v6.2.0.bin
```

### 4. Starting it (it also starts by itself after a restart)

Instead of `192.168.1.20` enter the server's address on the office network (`ip -4 addr`):

```bash
sudo docker run -d --name whisper --restart unless-stopped --gpus all \
  -p 192.168.1.20:8080:8080 -v /srv/whisper/models:/models:ro \
  ghcr.io/ggml-org/whisper.cpp:main-cuda \
  "whisper-server --host 0.0.0.0 --port 8080 -l pl \
   -m /models/ggml-large-v3-turbo-q5_0.bin --vad -vm /models/ggml-silero-v6.2.0.bin"
```

To check it:

```bash
curl http://192.168.1.20:8080/health     # {"status":"ok"}, once the model is loaded
sudo docker logs whisper | grep -i cuda  # the card was found
nvidia-smi                               # whisper-server is among the processes
```

Then in Cut'n'Duck: **Settings → Transcription → server** = `192.168.1.20:8080`, **Check**.

Updating to a newer version:

```bash
sudo docker pull ghcr.io/ggml-org/whisper.cpp:main-cuda
sudo docker rm -f whisper
```

and then the `docker run` command from step 4 again.

**Firewall:** Docker opens a published port past `ufw`, so the command ties the port to the address on the office network (`-p 192.168.1.20:8080:8080`) and not to every interface. If the server also has a public address, make sure port 8080 cannot be reached from it.

### Without Docker (building from source)

If Docker is not an option: the driver as in step 1, then CUDA from NVIDIA's repository and a build.

```bash
wget https://developer.download.nvidia.com/compute/cuda/repos/ubuntu2404/x86_64/cuda-keyring_1.1-1_all.deb
sudo dpkg -i cuda-keyring_1.1-1_all.deb
sudo apt update
sudo apt install cuda-toolkit build-essential cmake git
git clone --depth 1 https://github.com/ggml-org/whisper.cpp /opt/whisper.cpp
cd /opt/whisper.cpp
cmake -B build -DGGML_CUDA=1 -DCMAKE_CUDA_COMPILER=/usr/local/cuda/bin/nvcc -DCMAKE_BUILD_TYPE=Release
cmake --build build -j --target whisper-server
```

(`cuda-toolkit` installs only CUDA, without a driver – the one from Ubuntu stays.)

A systemd service, so that the server starts by itself – the file `/etc/systemd/system/whisper.service`:

```ini
[Unit]
Description=whisper-server (transcription for Cut'n'Duck)
After=network-online.target
Wants=network-online.target

[Service]
DynamicUser=yes
ExecStart=/opt/whisper.cpp/build/bin/whisper-server --host 0.0.0.0 --port 8080 -l pl -m /srv/whisper/models/ggml-large-v3-turbo-q5_0.bin --vad -vm /srv/whisper/models/ggml-silero-v6.2.0.bin
SupplementaryGroups=video render
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now whisper
sudo ufw allow from 192.168.1.0/24 to any port 8080 proto tcp   # only the office network
```

## Good to know

- The language of the speech is chosen in Cut'n'Duck (**Settings → Transcription → speech language**), and the program tells it to the server with every recording; `-l pl` (Polish) in the commands is only the server's default, and you can put your own language there.
- The server works on one recording at a time; others wait in a queue.
- When the server does not answer, Cut'n'Duck offers to transcribe on the laptop.
- A laptop that already has the speech detector sends only the parts with speech (no music or silence); others send the whole recording, and the detector on the server skips them.
- The server has no password: run it only on the office network and do not open it to the internet.
