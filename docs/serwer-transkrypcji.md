# Serwer transkrypcji (opcjonalny)

*Wersja angielska: [transcription-server.md](transcription-server.md).*

Cut'n'Duck transkrybuje na każdym laptopie, ale na procesorze i3 trwa to długo (model *dokładny*: około 2 minut na minutę nagrania). Jeden komputer z kartą graficzną NVIDIA w sieci redakcji może robić to dla wszystkich, kilkanaście razy szybciej. Wszystko zostaje w sieci lokalnej – internet nie jest potrzebny.

Poniżej dwa warianty: [Windows](#windows) i [Ubuntu Server](#ubuntu-server-2404-lts). W obu programem jest **whisper-server** z projektu whisper.cpp, a Cut'n'Duck łączy się z nim tak samo.

## Windows

### Czego potrzeba

- Komputer z Windows 10/11 i kartą NVIDIA z co najmniej 4 GB pamięci (np. RTX 3050 6 GB, RTX 3060, RTX A2000), z aktualnym sterownikiem NVIDIA.
- Program **whisper-server** z projektu [whisper.cpp](https://github.com/ggml-org/whisper.cpp) (licencja MIT): na stronie *Releases* plik ZIP dla Windows z obsługą CUDA (w nazwie *cublas* albo *cuda*, *x64*).
- Dwa pliki modeli, te same co w programie:
  - `ggml-large-v3-turbo-q5_0.bin` (574 MB) z <https://huggingface.co/ggerganov/whisper.cpp>,
  - detektor mowy `ggml-silero-v6.2.0.bin` (1 MB) z <https://huggingface.co/ggml-org/whisper-vad>.

  Jeśli Cut'n'Duck już je pobrał, leżą w `%LOCALAPPDATA%\CutnDuck\models` – wystarczy je skopiować.

### Uruchomienie

1. Rozpakuj ZIP do folderu, np. `C:\whisper`, i skopiuj tam oba pliki modeli.
2. W tym folderze uruchom:

   ```
   whisper-server.exe -m ggml-large-v3-turbo-q5_0.bin -l pl --vad -vm ggml-silero-v6.2.0.bin --host 0.0.0.0 --port 8080
   ```

   `--vad -vm …` włącza detektor mowy: muzyka i cisza są pomijane, więc serwer nie zmyśla zdań („Napisy…”, „Dziękuję za uwagę”) tam, gdzie nikt nie mówi.

3. Zapora Windows zapyta o dostęp – zezwól w **sieci prywatnej** (nie publicznej).
4. Sprawdź adres IP komputera (`ipconfig`, np. `192.168.1.20`). Najlepiej, żeby się nie zmieniał (stały adres w routerze).
5. W Cut'n'Duck: **Ustawienia → Transkrypcja → serwer**: wpisz `192.168.1.20:8080` i kliknij **Sprawdź**.

Żeby serwer startował sam, można dodać to polecenie do Harmonogramu zadań Windows („przy logowaniu”).

## Ubuntu Server (24.04 LTS)

Najprościej przez Dockera: gotowy obraz `ghcr.io/ggml-org/whisper.cpp:main-cuda` ma już wszystko (CUDA, whisper-server), a na samym serwerze potrzebny jest tylko sterownik NVIDIA.

Karta: NVIDIA z co najmniej 4 GB pamięci, seria RTX 20 albo nowsza (także RTX A2000, RTX 2000 Ada). Obraz jest zbudowany z CUDA 13, więc **sterownik musi mieć wersję 580 lub nowszą**.

### 1. Sterownik NVIDIA

```bash
sudo ubuntu-drivers list --gpgpu
sudo ubuntu-drivers install --gpgpu nvidia:580-server
sudo apt install nvidia-utils-580-server
sudo reboot
```

Jeśli lista pokazuje nowszą gałąź niż 580 (z końcówką `-server`), można wybrać ją. Po restarcie:

```bash
nvidia-smi
```

powinien pokazać kartę, a w prawym górnym rogu **CUDA Version: 13.0** lub wyżej.

### 2. Docker z dostępem do karty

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

### 3. Modele

```bash
sudo mkdir -p /srv/whisper/models
cd /srv/whisper/models
sudo wget https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin
sudo wget https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin
sha256sum *.bin
```

Sumy kontrolne muszą się zgadzać z tymi, które sprawdza Cut'n'Duck:

```
394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2  ggml-large-v3-turbo-q5_0.bin
2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987  ggml-silero-v6.2.0.bin
```

### 4. Uruchomienie (startuje też samo po restarcie serwera)

Zamiast `192.168.1.20` wpisz adres serwera w sieci redakcji (`ip -4 addr`):

```bash
sudo docker run -d --name whisper --restart unless-stopped --gpus all \
  -p 192.168.1.20:8080:8080 -v /srv/whisper/models:/models:ro \
  ghcr.io/ggml-org/whisper.cpp:main-cuda \
  "whisper-server --host 0.0.0.0 --port 8080 -l pl \
   -m /models/ggml-large-v3-turbo-q5_0.bin --vad -vm /models/ggml-silero-v6.2.0.bin"
```

Sprawdzenie:

```bash
curl http://192.168.1.20:8080/health     # {"status":"ok"}, gdy model jest wczytany
sudo docker logs whisper | grep -i cuda  # karta wykryta
nvidia-smi                               # w procesach widać whisper-server
```

Potem w Cut'n'Duck: **Ustawienia → Transkrypcja → serwer** = `192.168.1.20:8080`, **Sprawdź**.

Aktualizacja do nowszej wersji:

```bash
sudo docker pull ghcr.io/ggml-org/whisper.cpp:main-cuda
sudo docker rm -f whisper
```

i ponownie polecenie `docker run` z punktu 4.

**Zapora:** Docker otwiera opublikowany port z pominięciem `ufw`, dlatego w poleceniu port jest przypięty do adresu w sieci redakcji (`-p 192.168.1.20:8080:8080`), a nie do wszystkich interfejsów. Jeśli serwer ma też adres publiczny, upewnij się, że port 8080 nie jest z niego osiągalny.

### Bez Dockera (zbudowanie z kodu)

Gdy Docker nie wchodzi w grę: sterownik jak w punkcie 1, potem CUDA z repozytorium NVIDIA i kompilacja.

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

(`cuda-toolkit` instaluje samo CUDA, bez sterownika – sterownik zostaje ten z Ubuntu.)

Usługa systemd, żeby serwer startował sam – plik `/etc/systemd/system/whisper.service`:

```ini
[Unit]
Description=whisper-server (transkrypcja dla Cut'n'Duck)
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
sudo ufw allow from 192.168.1.0/24 to any port 8080 proto tcp   # tylko sieć redakcji
```

## Dobrze wiedzieć

- Język mowy wybiera się w Cut'n'Duck (**Ustawienia → Transkrypcja → język mowy**) i program podaje go serwerowi przy każdym nagraniu; `-l pl` w poleceniach to tylko język domyślny serwera.
- Serwer zajmuje się jednym nagraniem naraz; kolejne czekają w kolejce.
- Gdy serwer nie odpowiada, Cut'n'Duck proponuje transkrypcję na laptopie.
- Laptop, który ma już pobrany detektor mowy, wysyła tylko fragmenty z mową (bez muzyki i ciszy); pozostałe wysyłają całe nagranie i wtedy pomija je detektor na serwerze.
- Serwer nie ma hasła: uruchamiaj go tylko w sieci redakcji, nie wystawiaj do internetu.
