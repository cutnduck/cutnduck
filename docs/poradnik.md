# Cut'n'Duck – krótki poradnik

Cut'n'Duck służy do przygotowania głosu (wyczyszczenie, wyrównanie głośności) i zmiksowania go z muzyką, która sama się przycisza, gdy słychać głos. Działa bez internetu.

*Jak zainstalować program: [instalacja.md](instalacja.md). Wersja angielska poradnika: [user-guide.md](user-guide.md).*

Program ma trzy zakładki: **1 · Edycja głosu**, **2 · Miks z muzyką** i **3 · Ustawienia**.

## 1. Edycja głosu

1. **Otwórz…** i wybierz nagranie (WAV, MP3, OGG, FLAC, M4A) albo nagraj nowe (**● Nagraj**, opis niżej). Oryginalny plik nigdy nie jest zmieniany.
2. **Zaznacz** fragment, przeciągając myszą po przebiegu. Kliknięcie ustawia kursor, Shift+klik rozszerza zaznaczenie.
3. **Usuń niepotrzebne części:**
   - **Del** – od razu usuwa zaznaczony fragment,
   - **M** – oznacza fragment do usunięcia (na czerwono), **U** – zdejmuje oznaczenie,
   - **Shift+Del** – usuwa wszystkie oznaczone fragmenty naraz.
   Wygodnie jest najpierw przesłuchać całość i tylko oznaczać (M), a na koniec usunąć wszystko jednym Shift+Del.
   - **Skróć do** (w ramce *Pauzy*) – każdą pauzę dłuższą niż podana obok (np. 0,5 s) skraca do tej długości, w zaznaczeniu albo w całym nagraniu. Program sam rozpoznaje ciszę także w nagraniach z szumem; końcówki słów i oddech przed kolejnym zdaniem zostają.
   - **Przytnij końce** – usuwa ciszę przed pierwszym i po ostatnim słowie (zostawia 0,1 s przed i 0,25 s po).
4. **Wyczyść nagranie** (najlepiej przed wyrównaniem głośności):
   - **Low-cut** – wycina dudnienie, wiatr, stuki w mikrofon i przydźwięk poniżej podanej częstotliwości. Głosu nie zmienia; zwykle 80 Hz, dla głosu kobiecego można 100–120 Hz. Przydaje się prawie zawsze przy nagraniach z ulicy i z telefonu.
   - **Odszum** – usuwa stały szum tła: ulicę, klimatyzację, buczenie, szum linii telefonicznej. Przy 100% usuwa najwięcej; mniej (np. 80%) zostawia trochę oryginału, przez co głos brzmi naturalniej. Zawsze odsłuchaj wynik – przy bardzo głośnym szumie głos może zabrzmieć „jak spod wody”; wtedy zmniejsz siłę. Szumu głośniejszego niż sam głos odszumianie nie usunie.
5. **Wyrównaj głośność:**
   - **Do głośności** (LUFS) albo **Do szczytu** (dBFS) – normalizacja do poziomu podanego obok przycisku. **Zmierz** pokazuje głośność zaznaczenia albo całości.
   - **Kompresor** – wyrównuje różnice między cichymi i głośnymi słowami; włącza go **Zastosuj** w jego ramce. Ustawienia domyślne zwykle wystarczą.
   Jeśli nic nie jest zaznaczone, zmiana dotyczy całego nagrania.
6. **Długość:** w polu **Cel** wpisz, ile ma trwać materiał (np. *40* albo *1:30*). Obok długości widać, ile jest za dużo albo ile brakuje – licząc już bez oznaczonych fragmentów, więc wystarczy oznaczać, aż pojawi się *w punkt*.
7. **Gotowe nagranie:** **Eksportuj** zapisuje plik (format do wyboru obok), a **Wyślij do miksu →** przenosi je na ścieżkę głosu w miksie.

**Czerwone końcówki fali** (w edytorze i w miksie) to miejsca głośniejsze niż 0 dB: w wyeksportowanym pliku byłyby zniekształcone. W programie dźwięk jest jeszcze cały – wystarczy go ściszyć, np. przyciskiem **Do szczytu** z wartością −1 dBFS.

Każdą zmianę można cofnąć: **Ctrl+Z** (cofnij), **Ctrl+Y** (ponów). Listę wszystkich klawiszy pokazuje **Pomoc do edycji głosu** (przycisk na dole).

### Kopiowanie, wklejanie i wstawianie

- **Kopiuj** (**Ctrl+C**) zapamiętuje zaznaczony fragment, **Ctrl+X** kopiuje go i usuwa.
- **Wklej** (**Ctrl+V**) wstawia go w miejscu kursora albo zamiast zaznaczenia. Skopiowany fragment zostaje także po otwarciu innego nagrania – tak przenosi się wypowiedź z wywiadu do własnego materiału.
- **Wstaw plik…** wstawia cały plik (np. przyciętą wcześniej setkę) w miejscu kursora albo zamiast zaznaczenia.

Wstawiony fragment jest zaznaczony na niebiesko, więc od razu można go odsłuchać, a **Ctrl+Z** cofa wstawienie. Złączenia dostają krótkie wyciszenia, żeby nie trzaskały.

### Nagrywanie

1. **● Nagraj** (albo klawisz **R**) otwiera okno nagrywania.
2. Wybierz **Wejście** (interfejs audio lub mikser) i **Kanał**, do którego podłączony jest mikrofon – zwykle *1 (mono)* albo *2 (mono)*. Program zapamięta ten wybór.
3. Powiedz kilka zdań i ustaw wzmocnienie (gain) na interfejsie lub mikserze tak, aby najgłośniejsze słowa sięgały około −6 dB. Jeśli zapali się **PRZESTER**, zmniejsz wzmocnienie.
4. **● Nagrywaj** (albo **Spacja**) zaczyna, **■ Zatrzymaj** (albo **Spacja**) kończy. Nagranie otworzy się w edytorze jako „Nagranie dzień.miesiąc godzina”.

**Pauza** (albo klawisz **P**) wstrzymuje nagrywanie, np. na kaszel albo szukanie notatek; **● Nagrywaj dalej** (albo **P**) wznawia je w tym samym nagraniu. To, co słychać podczas pauzy, nie trafia do nagrania.

**Przerwane nagranie:** zatrzymaj, a żeby mówić dalej, naciśnij **● Nagraj** jeszcze raz. Pole **Nagranie** pokazuje, gdzie trafi dalszy ciąg, i można to zmienić:

- *dopisz na końcu* – wybrane, gdy kursor stoi na końcu (tak jest zaraz po nagraniu),
- *wstaw w miejscu kursora* – wybrane, gdy kursor stoi w innym miejscu nagrania; reszta przesuwa się dalej,
- *zastąp zaznaczenie* – wybrane, gdy coś jest zaznaczone,
- *otwórz jako nowe nagranie* – zaczyna od nowa.

Dodana część jest zaznaczona na niebiesko, a **Ctrl+Z** ją cofa. Kolejne nagranie trafi zaraz za nią. Nieudany fragment usuniesz potem w edytorze.

**Zacząć od nowa:** **Nowe** usuwa nagranie z edytora. Jeśli nie zostało wyeksportowane ani wysłane do miksu, program najpierw zapyta, bo tego nie można cofnąć.

**Ponowne nagranie zdania:** zaznacz w edytorze zdanie, które trzeba powtórzyć, i naciśnij **● Nagraj**. W polu **Nagranie** będzie wybrane *zastąp zaznaczenie* – nowe nagranie trafi dokładnie w to miejsce, a reszta zostanie nietknięta. Ctrl+Z cofa.

Siebie słuchaj w słuchawkach podłączonych do interfejsu lub miksera – program nie odtwarza mikrofonu, bo słychać by go było z opóźnieniem. Nagranie trafia na dysk na bieżąco: jeśli program albo komputer się zawiesi, nagrany fragment wróci w oknie **Niedokończona praca**.

Jeśli wskaźnik nic nie pokazuje: sprawdź kanał i czy mikrofon jest włączony, a w Windows także **Ustawienia → Prywatność i zabezpieczenia → Mikrofon** (dostęp dla aplikacji klasycznych musi być włączony).

### Transkrypcja (mowa na tekst)

**Transkrybuj…** zapisuje to, co mówi się w nagraniu otwartym w edytorze (razem z wprowadzonymi zmianami), jako plik tekstowy *.txt*. Wystarczy wybrać, gdzie zapisać plik. Okno pokazuje postęp, a **Anuluj** przerywa pracę (zatrzymanie może potrwać kilka sekund). Muzyka i cisza są pomijane; po dłuższej przerwie w mówieniu tekst zaczyna się od nowego akapitu.

- **Język mowy** wybiera się w **Ustawieniach** (sekcja *Transkrypcja*). Musi się zgadzać z tym, w jakim języku mówi się w nagraniu – inaczej w tekście może być więcej błędów, a nawet może wyjść w innym języku. Nie zależy od języka programu. Jedno nagranie to jeden język; fragmenty w innym języku mogą wyjść źle.
- **Działa bez internetu.** Tylko za pierwszym razem program pobiera model rozpoznawania mowy (*dokładny* 574 MB albo *szybki* 190 MB) i zapamiętuje go na tym komputerze. Program zapyta o to przed pobraniem.
- **Model** wybiera się w **Ustawieniach** (sekcja *Transkrypcja*): *dokładny* robi mniej błędów i lepiej zapisuje nazwy, ale na laptopie z procesorem i3 potrzebuje mniej więcej 2 minut na każdą minutę nagrania; *szybki* zajmuje około pół minuty na minutę, ale myli się częściej.
- **Serwer transkrypcji (opcjonalnie):** jeśli w redakcji działa komputer z kartą graficzną NVIDIA i programem *whisper-server* (z projektu whisper.cpp), wpisz jego adres w **Ustawieniach** (np. `192.168.1.20:8080`) i kliknij **Sprawdź** (jak uruchomić serwer: `docs/serwer-transkrypcji.md`). Wtedy nagranie trafia na ten komputer w sieci lokalnej – zwykle kilkanaście razy szybciej, nadal bez internetu. Gdy serwer nie odpowiada, program zaproponuje transkrypcję na laptopie. Serwer zajmuje się jednym nagraniem naraz; kolejne czekają. **Anuluj** przestaje czekać od razu, ale serwer dokończy rozpoczęte nagranie.
- Tekst to szkic: **zawsze go przeczytaj**. Najczęściej mylą się nazwiska, nazwy ulic i liczby.

## 2. Miks z muzyką

- **Ścieżki:** **+ głos** dodaje ścieżkę głosu, **+ muzyka** ścieżkę muzyki (najwyżej 10). Ścieżki głosu przyciszają ścieżki muzyki; pomarańczowa linia pokazuje poziom muzyki.
- **Dodawanie plików:** przycisk **+ klip** na ścieżce (na pustej także **+ Dodaj klip z pliku…**), przeciągnięcie pliku z Eksploratora na ścieżkę albo z panelu **★ Ulubione**.
- **Klipy:**
  - przeciągnij w lewo/prawo, aby przesunąć, w górę/dół, aby przenieść na inną ścieżkę (Alt wyłącza przyciąganie),
  - **przeciągnij brzeg** klipu (wskaźnik zmienia się w ↔), aby go skrócić. Ukryty dźwięk zostaje w klipie, także w zapisanym projekcie, więc brzeg można z powrotem wysunąć,
  - **powtarzanie muzyki:** wysuń prawy brzeg klipu muzyki poza koniec dźwięku, a zagra on od początku. Przerywane linie pokazują, gdzie zaczyna się od nowa, a **↻ 2,5×** – ile razy zagra. Gdy początek klipu jest ukryty, powtarza się tylko część po nim,
  - brzegi przyciągają się do końca dźwięku klipu i każdego powtórzenia, do innych klipów i do kursora (Alt wyłącza przyciąganie),
  - **←/→** przesuwa wybrany klip o 10 ms (z Shift o 100 ms), **Del** usuwa klip,
  - **Podziel** (klawisz **S**) dzieli klip w miejscu kursora na dwie części, które można potem przesuwać i usuwać osobno; kliknij na osi czasu, żeby ustawić kursor. Gdy ścieżka ma włączoną **pętlę**, powtarza się wtedy tylko druga część,
  - dwuklik otwiera klip w edytorze (tylko tę część, którą słychać) – po poprawkach **Wyślij do miksu →** podmienia go w tym samym miejscu.
- **Przyciski ścieżki:** **M** wycisza ścieżkę, **S** odsłuchuje tylko ją (Ctrl+klik dodaje kolejne), **pętla** powtarza ostatni klip muzyki do końca miksu (domyślnie wyłączona – włącz ją, gdy utwór jest krótszy niż miks), uchwyt **⠿** zmienia kolejność.
- **Pomoc do miksu** (przycisk na dole) pokazuje listę wszystkiego, co można zrobić myszą i klawiszami.
- **Eksportuj miks** zapisuje gotowy plik. Format i normalizację ustawia się w zakładce **Ustawienia**.

Po każdym eksporcie (głosu albo miksu) program może skopiować plik do ustalonych folderów, np. na dysk sieciowy – foldery dodaje się w **⇪ Miejsca kopiowania**.

## 3. Ustawienia

Tu są czasy (wstęp muzyczny, odstępy, jak długo gra muzyka po głosie, narastanie i wyciszenie), przyciszanie muzyki (o ile dB, jak szybko) oraz normalizacja i format eksportu miksu. W sekcji **Transkrypcja** wybiera się model rozpoznawania mowy i (opcjonalnie) adres serwera transkrypcji; te ustawienia nie trafiają do pliku ustawień dźwięku. Zmiany działają od razu i program je zapamiętuje. **Przywróć ustawienia domyślne** wraca do ustawień fabrycznych. W sekcji **Program** wybiera się język programu (polski albo angielski).

**Nowe wersje.** Przy pierwszym uruchomieniu program pyta, czy ma sam szukać nowych wersji. Jeśli się zgodzisz, sprawdza to raz dziennie przy uruchomieniu, a gdy jest nowa, pokazuje pasek u góry okna: **Co nowego i pobieranie** otwiera jej stronę w przeglądarce, a **Pomiń tę wersję** wyłącza przypomnienia aż do następnej. Można to zmienić w sekcji **Program**, a **Sprawdź teraz** sprawdza od razu. Program pyta tylko w serwisie GitHub, która wersja jest najnowsza; nie wysyła niczego o Tobie ani o Twoich nagraniach (GitHub widzi adres Twojego łącza, jak każda strona internetowa). Niczego nie instaluje sam.

**Sprawdzone ustawienia można przekazać innym.** **Eksportuj ustawienia…** zapisuje do pliku wszystkie ustawienia dźwięku: z edycji głosu (głośność, limit true peak, kompresor, low-cut, siła odszumiania, najdłuższa pauza, format eksportu) i z miksu (czasy, przyciszanie, normalizacja, format eksportu). **Importuj ustawienia…** wczytuje taki plik i najpierw pokazuje, co się zmieni (*Teraz* → *Z pliku*); nic się nie zmienia, dopóki nie klikniesz **Zastosuj**. Zmianę ustawień miksu cofa **Ctrl+Z** w miksie. Ulubione, miejsca kopiowania i wybrane wejście do nagrywania nie trafiają do pliku – każdy ma swoje.

## Projekty

Projekt to folder `.cutnduck` z miksem i jego nagraniami – można go zapisać i wrócić do pracy później, także na innym komputerze.

- **Nowy**, **Otwórz…**, **Zapisz** (**Ctrl+S**), **Zapisz jako…**. Domyślnie projekty trafiają do folderu *Dokumenty\CutnDuck*.
- Projekt otwarty na innym komputerze jest tylko do odczytu. Jeśli tamten komputer się zawiesił, użyj **Przejmij**.

## Ulubione

Panel **★ Ulubione** trzyma często używane pliki (dżingle, podkłady) w grupach. **+ grupa** tworzy grupę, **+ pliki** i **+ folder** dodają do niej pliki (folder pokazuje zawsze swoją aktualną zawartość). ▶ odsłuchuje plik, przeciągnięcie na ścieżkę lub dwuklik dodaje go do miksu.

## Gdy coś pójdzie nie tak

- **Program zamknął się nieoczekiwanie:** przy następnym uruchomieniu pojawi się okno **Niedokończona praca**. **Przywróć** wraca do pracy, **Później** zostawia ją na następny raz, **Odrzuć** usuwa ją bezpowrotnie.
- **Raport o błędzie:** po takim zamknięciu program zaproponuje też **Zapisz raport…** – zapisuje jeden plik *.zip* (wersja programu i systemu, dziennik zdarzeń, opis błędu; bez nagrań i tekstów). Wyślij go osobie, która opiekuje się programem, najlepiej z krótkim opisem, co się działo. Nic nie jest wysyłane samo. Gdy program działa źle, ale się nie zamyka, taki sam raport zapisuje **Ustawienia → Raport o problemie…**. Pliki leżą w `%LOCALAPPDATA%\CutnDuck\logs` i `crashes`.
- **Zamykanie z niezapisanymi zmianami:** program zapyta, czy zamknąć, **porzucić zmiany**, czy anulować.
- **Brak dźwięku:** sprawdź, czy urządzenie dźwiękowe jest podłączone, i naciśnij odtwarzanie jeszcze raz.
- **Napis PRZESTER:** sygnał osiągnął 0 dBFS – zmniejsz głośność albo użyj normalizacji. Kliknięcie gasi napis.

## Najważniejsze skróty

| Klawisz | Działanie |
|---|---|
| Spacja | odtwórz / zatrzymaj (w edytorze odtwarza zaznaczenie, jeśli jest) |
| R | nagrywanie (w oknie nagrywania Spacja zaczyna i kończy, P wstrzymuje i wznawia) |
| Del | usuń zaznaczony fragment / wybrany klip |
| S | w miksie: podziel klip w miejscu kursora |
| M / U | oznacz do usunięcia / zdejmij oznaczenie |
| Ctrl+C / Ctrl+X / Ctrl+V | kopiuj / wytnij / wklej |
| Ctrl+A | w edytorze: zaznacz całe nagranie |
| Shift+Del | usuń wszystkie oznaczone fragmenty |
| Ctrl+Z / Ctrl+Y | cofnij / ponów |
| Ctrl+S | zapisz projekt |
| Esc | zdejmij zaznaczenie |
| Home / End | kursor na początek / koniec |
| kółko myszy | powiększenie (Shift+kółko przewija) |
