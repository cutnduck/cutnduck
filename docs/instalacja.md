# Cut'n'Duck – instalacja

*Wersja angielska: [README](../README.md#installing).*

Najnowsza wersja jest na stronie [Releases](https://github.com/cutnduck/cutnduck/releases/latest), w części **Assets**. Program jest bezpłatny, nie wymaga konta i działa po polsku i po angielsku.

## Windows 11

1. Na stronie [Releases](https://github.com/cutnduck/cutnduck/releases/latest) pobierz plik, którego nazwa kończy się na `_x64-setup.exe`.
2. **Edge** może wstrzymać pobieranie i napisać, że ten plik nie jest często pobierany. Na liście pobranych plików wskaż plik, otwórz menu **…** i wybierz **Zachowaj**, a potem **Zachowaj mimo to**. Nie trzeba zgłaszać pliku jako bezpiecznego ani wysyłać niczego do Microsoftu.
3. Uruchom pobrany plik. **Windows** może ostrzec przed nieznanym wydawcą: wybierz **Więcej informacji**, a potem **Uruchom mimo to**.
4. Przejdź przez kolejne okna instalatora. Uprawnienia administratora nie są potrzebne.

**Skąd te ostrzeżenia?** Instalator nie jest podpisany cyfrowo, a plik jest nowy i mało znany. Ostrzeżenia mówią właśnie o tym, a nie o tym, że znaleziono w nim coś szkodliwego. Omijaj je tylko wtedy, gdy plik pochodzi ze strony Releases tego projektu. Jeśli ostrzeżenie mówi, że plik jest szkodliwy albo zawiera wirusa, nie uruchamiaj go i daj nam znać: [cutnduck@interia.eu](mailto:cutnduck@interia.eu).

## Linux (wersja eksperymentalna)

Pakiet `.deb` jest dla systemów Ubuntu 22.04, Debian 12 i nowszych oraz opartych na nich, na komputerach z 64-bitowym procesorem Intel lub AMD. Pobierz plik, którego nazwa kończy się na `_amd64.deb`, i w folderze, do którego trafił, wpisz w terminalu:

```bash
sudo apt install ./cutnduck_*_amd64.deb
```

Jeśli programu nie widać na liście aplikacji, wyloguj się i zaloguj ponownie.

## Nowsza wersja

Zamknij program i zainstaluj nową wersję tak samo, na starą. Projekty i ustawienia zostają. Program może sam sprawdzać, czy jest nowsza wersja – pyta o to przy pierwszym uruchomieniu, a zmienić to można w zakładce **3 · Ustawienia**.

## Co jest potrzebne

- Internet tylko do pobrania programu oraz, jeśli chcesz korzystać z transkrypcji, jednorazowo do pobrania modelu rozpoznawania mowy.
- Transkrypcja na samym komputerze wymaga procesora z AVX2 (ma go większość wyprodukowanych od około 2015 roku). Reszta programu działa i bez niego.

Co dalej? [Krótki poradnik](poradnik.md) pokazuje, jak używać programu.
