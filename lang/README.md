# How to translate Cut'n'Duck

Every text of the program is in this folder, one file for each language: `pl.json` (Polish, the original) and `en.json` (English). You do not need to be a programmer to correct a translation or to write a new one.

## Correcting a text

Find it in the file and change the part after the colon. Leave the key (the part before it) alone:

```json
"ed.trim": "Trim ends",
```

## Adding a language

1. Copy `en.json` to a file named after the two-letter code of your language, e.g. `de.json` for German ([list of codes](https://en.wikipedia.org/wiki/List_of_ISO_639_language_codes)).
2. Translate the texts. You don't have to do all of them: **delete the lines you have not translated**, and the program shows those in English.
3. Register the language in two places (or ask for help with this in your pull request):
   - `crates/app/src/lang.rs`: add it to the list `LANGS`, with its code, its own name (*Deutsch*, not *German*) and its locale (`de-DE`), and its Windows number to `windows_language`;
   - `crates/engine/tests/texts.rs`: add it to `PLURALS`, with the plural forms it uses (see below).

## Things to know

**Values in braces** are filled in by the program. Keep them exactly as they are; you may move them:

```json
"saved": "Saved {path} ({size} MB)",
```

**Texts with a count** have one line for each plural form of the language. English has two, Polish three:

```json
"fav.skipped_one": "Skipped {n} file that is not audio.",
"fav.skipped_other": "Skipped {n} files that are not audio.",
```

The endings are `_zero`, `_one`, `_two`, `_few`, `_many` and `_other`. Use the ones listed for your language as *cardinal* in the [Unicode table](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html).

**Tags** such as `<b>` and `<kbd>` make a word bold or show it as a key. Keep them around the same words. No other tags are allowed, and only in texts that have them already.

**Other signs:** `\n` is a new line, `&nbsp;` a space where a line must not break. Inside a text use the quotation marks of your language („…”, “…”, «…»); a plain `"` ends the text.

**The key says where a text is used:**

| Key | Where |
|---|---|
| `ed.` | the voice editor |
| `mix.`, `clip.` | the mix |
| `fav.` | favourites |
| `rec.` | the recording window |
| `tr.` | transcription |
| `set.` | the settings |
| `pj.` | projects |
| `recover.`, `crash.`, `report.` | unfinished work and error reports |
| `err.` | error messages: usually shown after “Error: ”, so they start with a small letter and have no full stop |
| … `.tip` | the note that appears when the mouse rests on a button; it may be longer |
| … `.note` | the grey explanation next to a setting |
| … `.busy` | shown while the program is working |
| … `.ask` | a question answered with OK or Cancel |

Buttons have little room: keep their texts about as long as the English ones.

## Checking

With [Rust](https://rustup.rs) installed, this finds unknown keys, missing values and plural forms, and lists what is not translated yet:

```bash
cargo test -p cutnduck-engine --test texts -- --nocapture
```

GitHub runs the same check on every change. To see the translation in the program, run `cargo run -p cutnduck` and choose the language in the settings.

## The installer

The Windows installer has texts of its own, which come with [Tauri](https://github.com/tauri-apps/tauri/tree/dev/crates/tauri-bundler/src/bundle/windows/nsis/languages). It follows the language of Windows. If yours is in that folder, add its name (as the file is called, e.g. `German`) to `languages` in `crates/app/tauri.conf.json`. English stays first: it is used when the installer does not speak the language of Windows.
