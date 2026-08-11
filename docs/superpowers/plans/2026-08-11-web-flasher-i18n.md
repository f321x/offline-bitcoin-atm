# Web Flasher Translations (i18n) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the web flasher landing page readable in German, Spanish, French and Italian, detected automatically from the browser with a visible override, without adding a dependency or a build step.

**Architecture:** English stays authored inline in `web-flasher/index.html`. Translatable elements gain a `data-i18n="key"` attribute; a JSON catalogue holding the four other languages is embedded in the same file as `<script type="application/json" id="i18n-catalog">`; a ~60-line inline script at the end of `<body>` resolves the visitor's language and swaps the tagged nodes before first paint. A stdlib-only Python script asserts key parity between the markup, the catalogue and the switcher, run as a new CI job.

**Tech Stack:** Plain HTML/CSS/vanilla ES5-compatible JS (single self-contained file, no bundler), Python 3 standard library (`json`, `html.parser`) for the CI check, GitHub Actions.

**Reference spec:** `docs/superpowers/specs/2026-08-11-web-flasher-i18n-design.md`

---

## Global Constraints

Every task's requirements implicitly include this section.

- **No new dependencies and no build step.** `web-flasher/index.html` must remain a single self-contained file. `.github/workflows/docs.yml` must not change — it copies exactly one file (`docs.yml:54`) and that must keep working.
- **The page must degrade to English, never to blank.** Every new code path is wrapped so that a failure leaves the already-rendered English page intact and the Install button working.
- **Catalogue values are author-written literals only.** They are assigned with `innerHTML` because they contain markup. Nothing dynamic may ever be interpolated into them; the `?lang` value is a lookup key and must never reach the DOM.
- **`data-i18n` sets `innerHTML`.** Never put it on an element whose translatable text lives in an attribute — it would destroy that element's children.
- **Languages:** `en`, `de`, `es`, `fr`, `it`. `en` is deliberately **not** in the catalogue (English is the markup), but *is* a valid value for `?lang=`, for `localStorage`, and in the switcher.
- **Keys (exactly 12):** `doc_title`, `tagline`, `step1`, `step2`, `step3`, `note_jc3248`, `btn_install`, `unsupported`, `flasher_unavailable`, `hint_wifi`, `hint_stuck`, `footer`. The `<h1>` product name "Offline Bitcoin ATM" is **not** translated.
- **`doc_title` is the one key that must contain no HTML entities.** It is applied through `document.title`, which takes plain text — an `&rsquo;` there renders as the literal six characters in the browser tab. Use real Unicode characters (`’`, `é`) in that key; the file is UTF-8. Every other key is assigned with `innerHTML`, where entities are correct.
- **Strings that must stay literally English inside every translation:** `Preparing installation` (quoted text from the untranslatable esp-web-tools dialog — the user has to match it against their screen), `BOOT`, `RST` (silkscreen labels on the board), `LightningATM` (the SSID), `atm-xxxxxxxx`, `atm.local`, `192.168.71.1`, `esptool`, `ModemManager`, `Web Serial`, `Chrome`, `Edge`, `Flatpak`, `Snap`, `GitHub`, `README`.
- **Typography:** keep `&#8209;` (non-breaking hyphen) on tokens like `USB&#8209;C` so they never wrap mid-token. English uses `&mdash;`; German, Spanish, French and Italian use `&ndash;` surrounded by spaces, which is the correct dash for those languages. Quotation marks: `&bdquo;…&ldquo;` for German, `&laquo;&nbsp;…&nbsp;&raquo;` for French, `&ldquo;…&rdquo;` for Spanish and Italian.
- **Register:** German uses informal *du* (hobbyist open-source project); French uses formal *vous*; Spanish uses informal *tú*; Italian uses informal *tu*. Be consistent within each language.
- **Commit trailer:** append to every commit message in this plan:
  `Co-Authored-By: Claude Opus 5 (1M context) <noreply@anthropic.com>`
- **Branch:** work on `feat/web-flasher-i18n`. (The design spec is already committed on `master` as `feaaadf`; that is fine and needs no cherry-pick.)

---

## File Structure

| File | Responsibility |
|---|---|
| `web-flasher/index.html` (modify) | The page. Gains `data-i18n` attributes, the switcher markup + CSS, the JSON catalogue, and the ~60-line apply script. Stays self-contained. |
| `web-flasher/check-i18n.py` (create) | Key-parity guard. Parses the page, compares the markup's key set against every language's key set and the switcher's language list against the catalogue's. Stdlib only. |
| `.github/workflows/ci.yml` (modify) | New `web-flasher-i18n` job running the guard on PRs and master pushes. |

---

## Task 1: The key-parity guard (written first, fails on today's page)

The check is this feature's test. Writing it first means the tool that catches a missing translation exists before any translation can go missing. It is committed on its own, **not** yet wired into CI — the page has no catalogue yet, so a CI job here would be red.

**Files:**
- Create: `web-flasher/check-i18n.py`

**Interfaces:**
- Consumes: nothing.
- Produces: `python3 web-flasher/check-i18n.py`, exit 0 when in sync, exit 1 with a per-language breakdown otherwise. Task 3 wires this exact command into CI. It expects `<script type="application/json" id="i18n-catalog">` and `<button data-lang="xx">` in the page — Task 2 must use those exact identifiers.

- [ ] **Step 1: Create the branch**

```bash
git checkout -b feat/web-flasher-i18n
```

- [ ] **Step 2: Write `web-flasher/check-i18n.py`**

```python
#!/usr/bin/env python3
"""Key-parity check for the web flasher's translation catalogue.

The flasher is one self-contained file: English lives in the markup, the other
languages live in an embedded JSON catalogue, and a small inline script swaps
the `data-i18n`-tagged nodes. Nothing in the file enforces that those three
stay in step, so this asserts it in CI.

Rules checked:
  * every language defines exactly the keys the markup asks for -- a missing
    key is an untranslated hole, an extra key is dead weight left behind by a
    deleted element;
  * the switcher offers English plus exactly the catalogue's languages;
  * 'en' is NOT in the catalogue, because English is the markup itself.

Standard library only, so CI needs nothing but the python3 that every runner
already ships.
"""

import json
import sys
from html.parser import HTMLParser
from pathlib import Path

PAGE = Path(__file__).resolve().parent / "index.html"
CATALOG_ID = "i18n-catalog"


class FlasherParser(HTMLParser):
    """Collects the three things that have to agree with each other."""

    def __init__(self):
        super().__init__()
        self.keys = []
        self.switcher_langs = []
        self.catalog_raw = None
        self._in_catalog = False

    def handle_starttag(self, tag, attrs):
        attributes = dict(attrs)
        if "data-i18n" in attributes:
            self.keys.append(attributes["data-i18n"])
        if tag == "button" and "data-lang" in attributes:
            self.switcher_langs.append(attributes["data-lang"])
        if tag == "script" and attributes.get("id") == CATALOG_ID:
            self._in_catalog = True
            self.catalog_raw = ""

    def handle_endtag(self, tag):
        if tag == "script":
            self._in_catalog = False

    def handle_data(self, data):
        # HTMLParser puts <script> into CDATA mode, so this is the raw JSON.
        if self._in_catalog:
            self.catalog_raw += data


def main():
    parser = FlasherParser()
    parser.feed(PAGE.read_text(encoding="utf-8"))

    if parser.catalog_raw is None:
        print('error: no <script id="%s"> block found in %s' % (CATALOG_ID, PAGE.name))
        return 1

    try:
        catalog = json.loads(parser.catalog_raw)
    except json.JSONDecodeError as exc:
        print("error: the catalogue in %s is not valid JSON: %s" % (PAGE.name, exc))
        return 1

    dom_keys = set(parser.keys)
    if not dom_keys:
        print("error: no data-i18n attributes found in %s" % PAGE.name)
        return 1

    problems = []

    if "en" in catalog:
        problems.append("'en' must not be in the catalogue -- English is the markup itself")

    for lang in sorted(catalog):
        if lang == "en":
            continue  # already reported above; listing all 12 keys again is noise
        lang_keys = set(catalog[lang])
        missing = sorted(dom_keys - lang_keys)
        extra = sorted(lang_keys - dom_keys)
        if missing:
            problems.append("[%s] missing translations for: %s" % (lang, ", ".join(missing)))
        if extra:
            problems.append("[%s] translates keys no element uses: %s" % (lang, ", ".join(extra)))

    switcher = set(parser.switcher_langs)
    if "en" not in switcher:
        problems.append("the language switcher does not offer 'en'")
    offered = switcher - {"en"}
    no_catalog = sorted(offered - set(catalog))
    unreachable = sorted(set(catalog) - offered - {"en"})
    if no_catalog:
        problems.append("switcher offers languages with no catalogue entry: %s" % ", ".join(no_catalog))
    if unreachable:
        problems.append("catalogue has languages the switcher never offers: %s" % ", ".join(unreachable))

    if problems:
        print("%s: translation catalogue is out of sync\n" % PAGE.name)
        for problem in problems:
            print("  - %s" % problem)
        return 1

    print(
        "%s: %d keys x %d translations, all in sync"
        % (PAGE.name, len(dom_keys), len(catalog))
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
```

- [ ] **Step 3: Run it against the untouched page to verify it fails**

```bash
python3 web-flasher/check-i18n.py; echo "exit=$?"
```

Expected: `error: no <script id="i18n-catalog"> block found in index.html` and `exit=1`.

- [ ] **Step 4: Commit**

```bash
git add web-flasher/check-i18n.py
git commit -m "test(web-flasher): add translation key-parity check

Fails today because the page has no catalogue yet; it is wired into CI in
a later commit, once the page passes."
```

---

## Task 2: Translate the page (German), with the switcher and apply script

Everything mechanical lands here: the `data-i18n` tagging, the switcher and its CSS, the catalogue block, and the apply script — with **German only** in the catalogue. A one-language catalogue exercises every code path (detection, switching, restoring English) and keeps this task reviewable; the other three languages are pure data added in Task 3, guarded by the check from Task 1.

**Files:**
- Modify: `web-flasher/index.html`

**Interfaces:**
- Consumes: `check-i18n.py` from Task 1 as the verification command.
- Produces: the `data-i18n` attribute convention, the `#i18n-catalog` JSON block, `<button data-lang="xx">` switcher entries, and the exact 12 keys listed in Global Constraints. Task 3 adds `es`/`fr`/`it` objects with those same keys and three more switcher buttons.

- [ ] **Step 1: Tag the `<title>`**

Replace `web-flasher/index.html:6`:

```html
<title>Flash Offline Bitcoin ATM</title>
```

with:

```html
<title data-i18n="doc_title">Flash Offline Bitcoin ATM</title>
```

- [ ] **Step 2: Add the switcher CSS**

Insert after the `.header p { … }` rule, immediately before `.card {`:

```css
.langbar {
    display: flex;
    justify-content: center;
    flex-wrap: wrap;
    gap: 2px;
    margin-top: 10px;
}

/* An author-sheet `display: flex` outranks the user agent's
   `[hidden] { display: none }`, so the switcher would stay visible while
   hidden without this. It starts hidden and is revealed by script, so a
   visitor with JS off never sees five dead buttons. */
.langbar[hidden] {
    display: none;
}

.langbar button {
    padding: 3px 7px;
    font: inherit;
    font-size: 12px;
    color: #777;
    background: none;
    border: none;
    border-radius: 4px;
    cursor: pointer;
}

.langbar button:hover {
    color: #c0c0c0;
}

.langbar button[aria-current="true"] {
    color: #f7931a;
    font-weight: 700;
}

.langbar button:focus-visible {
    outline: 2px solid #f7931a;
    outline-offset: 2px;
}
```

- [ ] **Step 3: Tag the header and add the switcher**

Replace the `.header` block:

```html
    <div class="header">
        <div class="logo">&#9889;</div>
        <h1>Offline Bitcoin ATM</h1>
        <p>Flash firmware directly from your browser</p>
    </div>
```

with:

```html
    <div class="header">
        <div class="logo">&#9889;</div>
        <h1>Offline Bitcoin ATM</h1>
        <p data-i18n="tagline">Flash firmware directly from your browser</p>
        <nav class="langbar" id="langbar" hidden>
            <button type="button" data-lang="en" lang="en">English</button>
            <button type="button" data-lang="de" lang="de">Deutsch</button>
        </nav>
    </div>
```

Each button carries its own `lang` attribute so a screen reader pronounces the label in the right voice. Language names, not flags — flags denote countries, not languages.

- [ ] **Step 4: Tag the three steps**

Replace the three `.steps` list items:

```html
            <li>Connect your ESP32 to this computer via USB</li>
            <li>Click the button below and select the serial port</li>
            <li>Wait for the firmware to be flashed</li>
```

with:

```html
            <li data-i18n="step1">Connect your ESP32 to this computer via USB</li>
            <li data-i18n="step2">Click the button below and select the serial port</li>
            <li data-i18n="step3">Wait for the firmware to be flashed</li>
```

- [ ] **Step 5: Tag the remaining five text blocks**

Add the attribute to each of these opening tags, leaving their contents untouched:

Line numbers are from the untouched file and shift as you edit — match on the tag text.

| Original line | Change |
|---|---|
| `222` | `<p class="note">` → `<p class="note" data-i18n="note_jc3248">` |
| `236` | `<button slot="activate">` → `<button slot="activate" data-i18n="btn_install">` |
| `237` | `<span slot="unsupported" class="unsupported">` → `<span slot="unsupported" class="unsupported" data-i18n="unsupported">` |
| `244` | `<p class="hint" id="flasher-unavailable" hidden>` → `<p class="hint" id="flasher-unavailable" hidden data-i18n="flasher_unavailable">` |
| `250` | the `<p class="hint">` whose next line starts `After flashing` → `<p class="hint" data-i18n="hint_wifi">` |
| `260` | the `<p class="hint">` whose next line starts `Stuck on` → `<p class="hint" data-i18n="hint_stuck">` |

`<p class="hint">` appears three times, so match it together with the following line — `#flasher-unavailable` is the third and is already disambiguated by its `id`.
| `272` | `<p class="footer">` → `<p class="footer" data-i18n="footer">` |

- [ ] **Step 6: Add the catalogue and the apply script**

Insert immediately before the closing `</body>` tag:

```html
<script type="application/json" id="i18n-catalog">
{
  "de": {
    "doc_title": "Offline Bitcoin ATM flashen",
    "tagline": "Firmware direkt aus dem Browser flashen",
    "step1": "Verbinde deinen ESP32 per USB mit diesem Computer",
    "step2": "Klicke auf die Schaltfläche unten und wähle den seriellen Port aus",
    "step3": "Warte, bis die Firmware fertig geflasht ist",
    "note_jc3248": "<strong>JC3248 Touchscreen (ESP32&#8209;S3):</strong> Dieses Board hat keinen USB&#8209;Seriell&#8209;Wandler &ndash; der USB&#8209;C&#8209;Anschluss führt direkt zum Chip, deshalb kann der Browser es nicht immer selbst in den Download&#8209;Modus versetzen. Wenn die Installation bei &bdquo;Preparing installation&ldquo; hängen bleibt, halte <strong>BOOT</strong> gedrückt (die innere der beiden kleinen Tasten an der Rückkante), tippe daneben kurz auf <strong>RST</strong> und halte BOOT weiter gedrückt, während du auf &bdquo;Firmware installieren&ldquo; klickst. Versorge das Board über einen USB&#8209;A&#8209;Port &ndash; sein USB&#8209;C&#8209;Anschluss hat keine CC&#8209;Pull&#8209;downs, ein C&#8209;auf&#8209;C&#8209;Kabel bringt VBUS daher unter Umständen nie zum Laufen.",
    "btn_install": "Firmware installieren",
    "unsupported": "Dein Browser unterstützt Web Serial nicht.<br>Bitte nutze Chrome oder Edge auf dem Desktop.",
    "flasher_unavailable": "Der Browser&#8209;Flasher konnte nicht geladen werden. Flashe stattdessen manuell mit <code>esptool</code> &ndash; siehe die <a href=\"docs/firmware/manual-build.html\">Anleitung zum manuellen Bauen und Flashen</a>.",
    "hint_wifi": "Nach dem Flashen startet der ATM einen WLAN&#8209;Access&#8209;Point zur Konfiguration. Verbinde dich mit dem Netzwerk <strong>LightningATM</strong> &ndash; es ist WPA2&#8209;geschützt und hat ein gerätespezifisches Passwort <strong>atm-xxxxxxxx</strong>, wobei <em>xxxxxxxx</em> die letzten vier Bytes der MAC&#8209;Adresse des Access&#8209;Points sind (steht beim Start auch im seriellen Log) &ndash; öffne danach <strong>192.168.71.1</strong> im Browser, oder <strong>atm.local</strong>, falls dein Gerät mDNS auflöst.",
    "hint_stuck": "Hängt die Installation bei &bdquo;Preparing installation&ldquo;, ohne je einen Fehler zu zeigen? Dann ist der Chip nie in den Download&#8209;Modus gewechselt &ndash; nutze die BOOT&#8209;Sequenz oben, oder flashe im Terminal mit <code>esptool</code>, wie in der <a href=\"docs/firmware/manual-build.html\">manuellen Anleitung</a> beschrieben. Unter Linux kann außerdem der <code>ModemManager</code> den seriellen Port belegen, und ein Flatpak- oder Snap-Browser verbirgt die USB&#8209;IDs, die der Flasher braucht, um die richtige Reset&#8209;Sequenz zu wählen &ndash; ein distributionseigenes Chrome oder Chromium vermeidet beides.",
    "footer": "<a href=\"https://github.com/f321x/offline-bitcoin-atm\">GitHub</a> &ndash; vollständige Aufbau- und Einrichtungsanleitung in der README"
  }
}
</script>
<script>
    // Translations. English is the markup above; the catalogue holds the other
    // languages, and this swaps the `data-i18n`-tagged nodes in place.
    //
    // Catalogue values are author-written literals from this same file and
    // contain markup (<strong>, <code>, <a>, non-breaking hyphens), so they are
    // assigned with innerHTML. That is safe ONLY because nothing dynamic is
    // ever interpolated into them: `?lang` is used as a lookup key and never
    // reaches the DOM. If a runtime value ever has to appear inside a
    // translated string, put it in a child node via textContent instead.
    //
    // `data-i18n` sets innerHTML, so it must never go on an element whose
    // translatable text lives in an attribute -- that would delete its children.
    //
    // This lives at the end of <body>, not in <head>: it runs synchronously
    // before first paint, so there is no flash of English, and the elements it
    // touches already exist.
    (function () {
        var STORE_KEY = "flasher-lang";
        var catalog;
        try {
            catalog = JSON.parse(document.getElementById("i18n-catalog").textContent);
        } catch (e) {
            return;  // Leave the page in English -- which is what is already rendered.
        }

        var bar = document.getElementById("langbar");
        var buttons = [].slice.call(bar.querySelectorAll("button[data-lang]"));
        var nodes = [].slice.call(document.querySelectorAll("[data-i18n]"));

        // Snapshot the original English before anything overwrites it, so that
        // switching de -> en restores it instead of compounding edits.
        var english = {};
        nodes.forEach(function (el) {
            english[el.getAttribute("data-i18n")] = el.innerHTML;
        });

        // hasOwnProperty, not `catalog[code]`: a bare lookup would accept
        // ?lang=constructor and other Object.prototype members as "known".
        function known(code) {
            if (!code) {
                return null;
            }
            var primary = String(code).toLowerCase().split("-")[0];
            if (primary === "en" || Object.prototype.hasOwnProperty.call(catalog, primary)) {
                return primary;
            }
            return null;
        }

        function apply(lang) {
            var dict = lang === "en" ? english : catalog[lang];
            if (!dict) {
                return;
            }
            document.documentElement.lang = lang;
            nodes.forEach(function (el) {
                var value = dict[el.getAttribute("data-i18n")];
                if (typeof value !== "string") {
                    return;
                }
                if (el.tagName === "TITLE") {
                    document.title = value;
                } else {
                    el.innerHTML = value;
                }
            });
            buttons.forEach(function (button) {
                if (button.getAttribute("data-lang") === lang) {
                    button.setAttribute("aria-current", "true");
                } else {
                    button.removeAttribute("aria-current");
                }
            });
        }

        // Precedence: ?lang -> stored choice -> browser preference -> English.
        function detect() {
            var match = /[?&]lang=([^&#]*)/.exec(window.location.search);
            var queried = match ? known(match[1]) : null;
            if (queried) {
                return queried;
            }
            try {
                var stored = known(localStorage.getItem(STORE_KEY));
                if (stored) {
                    return stored;
                }
            } catch (e) {
                // localStorage throws outright when cookies are blocked.
            }
            // navigator.languages is the full ordered preference list: a
            // visitor whose first choice we do not ship may still have one we do.
            var preferred = navigator.languages || [navigator.language];
            for (var i = 0; i < preferred.length; i++) {
                var hit = known(preferred[i]);
                if (hit) {
                    return hit;
                }
            }
            return "en";
        }

        buttons.forEach(function (button) {
            button.addEventListener("click", function () {
                var lang = button.getAttribute("data-lang");
                try {
                    localStorage.setItem(STORE_KEY, lang);
                } catch (e) {
                    // Session-only when storage is unavailable.
                }
                apply(lang);
            });
        });

        try {
            apply(detect());
            bar.hidden = false;
        } catch (e) {
            // Whatever rendered stays; English is the fallback.
        }
    })();
</script>
```

- [ ] **Step 7: Run the parity check — it must now pass**

```bash
python3 web-flasher/check-i18n.py; echo "exit=$?"
```

Expected: `index.html: 12 keys x 1 translations, all in sync` and `exit=0`.

- [ ] **Step 8: Prove the check actually catches a hole**

```bash
cp web-flasher/index.html /tmp/index.html.bak
python3 - <<'PY'
import pathlib
p = pathlib.Path("web-flasher/index.html")
p.write_text(p.read_text(encoding="utf-8").replace('"btn_install": "Firmware installieren",\n    ', ""), encoding="utf-8")
PY
python3 web-flasher/check-i18n.py; echo "exit=$?"
cp /tmp/index.html.bak web-flasher/index.html
python3 web-flasher/check-i18n.py; echo "exit=$?"
```

Expected: first run prints `[de] missing translations for: btn_install` with `exit=1`; after restoring, `exit=0`.

- [ ] **Step 9: Verify in a real browser**

```bash
cd web-flasher && python3 -m http.server 8000
```

Open each of these and confirm:

| URL / action | Expected |
|---|---|
| `http://localhost:8000/` | English, switcher visible under the tagline with **English** highlighted orange |
| `http://localhost:8000/?lang=de` | German, **Deutsch** highlighted, browser tab reads "Offline Bitcoin ATM flashen" |
| Click **Deutsch**, then reload plain `http://localhost:8000/` | Still German — the choice persisted |
| Click **English** | Back to the exact original English, no leftovers |
| `?lang=de` → click **English** → click **Deutsch** | Identical to the first German render (switching is idempotent) |
| `?lang=zz` | Falls back to English, no error in the console |
| `?lang=constructor` | Falls back to English, `<html lang>` stays `en` |
| Click **Deutsch**, then visit `?lang=en` | English — the query parameter outranks the stored choice |
| Chrome DevTools → Sensors → set locale to German, hard reload with storage cleared | German without touching the switcher |
| DevTools → Application → Storage → block cookies/site data, then reload `?lang=de` | Still German, no console error — the `localStorage` reads and writes are caught |
| Temporarily delete the whole `<script type="application/json" id="i18n-catalog">` block and reload | Full English page, switcher hidden, no console error, Install button still clickable. **Restore the block afterwards.** |

The Install button will fail here — `manifest.json` only exists on the deployed site. That is expected; this check is about text only.

Stop the server with Ctrl-C.

- [ ] **Step 10: Commit**

```bash
git add web-flasher/index.html
git commit -m "feat(web-flasher): translate the page, starting with German

data-i18n attributes plus a JSON catalogue embedded in the same file, with
browser detection, a ?lang override and a compact switcher. English stays
authored in the markup, so a parse failure or JS-off leaves the page exactly
as it is today."
```

---

## Task 3: Spanish, French and Italian, plus the CI job

Pure data plus the CI wiring. The check from Task 1 now guards the additions, and wiring CI here — rather than in Task 1 — is what keeps the branch green at every commit.

**Files:**
- Modify: `web-flasher/index.html`
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: the `#i18n-catalog` block, the 12 keys, and the `<button data-lang>` switcher from Task 2; `check-i18n.py` from Task 1.
- Produces: the final five-language page and a `web-flasher-i18n` CI job.

- [ ] **Step 1: Add the three switcher buttons**

Replace the `<nav class="langbar" …>` block from Task 2 with:

```html
        <nav class="langbar" id="langbar" hidden>
            <button type="button" data-lang="en" lang="en">English</button>
            <button type="button" data-lang="de" lang="de">Deutsch</button>
            <button type="button" data-lang="es" lang="es">Español</button>
            <button type="button" data-lang="fr" lang="fr">Français</button>
            <button type="button" data-lang="it" lang="it">Italiano</button>
        </nav>
```

- [ ] **Step 2: Run the check to verify it fails**

```bash
python3 web-flasher/check-i18n.py; echo "exit=$?"
```

Expected: `switcher offers languages with no catalogue entry: es, fr, it` and `exit=1`.

- [ ] **Step 3: Add the three catalogue entries**

Inside the `#i18n-catalog` JSON, paste these three objects directly after the closing `}` of the `"de"` object. They already carry their leading commas — do not add another.

```json
  ,"es": {
    "doc_title": "Flashear el Offline Bitcoin ATM",
    "tagline": "Instala el firmware directamente desde tu navegador",
    "step1": "Conecta tu ESP32 a este ordenador por USB",
    "step2": "Pulsa el botón de abajo y selecciona el puerto serie",
    "step3": "Espera a que termine la instalación del firmware",
    "note_jc3248": "<strong>Pantalla táctil JC3248 (ESP32&#8209;S3):</strong> esta placa no tiene puente USB&#8209;serie &ndash; el puerto USB&#8209;C está conectado directamente al chip, así que el navegador no siempre puede ponerla en modo descarga por sí solo. Si la instalación se queda en &ldquo;Preparing installation&rdquo;, mantén pulsado <strong>BOOT</strong> (el interior de los dos botones pequeños del borde trasero), pulsa brevemente <strong>RST</strong>, que está al lado, y sigue manteniendo BOOT pulsado mientras haces clic en &ldquo;Instalar firmware&rdquo;. Alimenta la placa desde un puerto USB&#8209;A &ndash; su conector USB&#8209;C no lleva resistencias CC de pull&#8209;down, por lo que un cable de C&#8209;a&#8209;C puede no llegar a activar nunca VBUS.",
    "btn_install": "Instalar firmware",
    "unsupported": "Tu navegador no admite Web Serial.<br>Usa Chrome o Edge en un ordenador de escritorio.",
    "flasher_unavailable": "No se ha podido cargar el instalador del navegador. Flashea manualmente con <code>esptool</code> &ndash; consulta las <a href=\"docs/firmware/manual-build.html\">instrucciones de compilación e instalación manual</a>.",
    "hint_wifi": "Tras la instalación, el cajero arranca un punto de acceso WiFi para la configuración. Conéctate a la red <strong>LightningATM</strong> &ndash; está protegida con WPA2 y tiene una contraseña propia de cada dispositivo, <strong>atm-xxxxxxxx</strong>, donde <em>xxxxxxxx</em> son los últimos cuatro bytes de la dirección MAC del punto de acceso (también aparece en el registro serie al arrancar) &ndash; y después abre <strong>192.168.71.1</strong> en el navegador, o <strong>atm.local</strong> si tu dispositivo resuelve mDNS.",
    "hint_stuck": "¿Se queda en &ldquo;Preparing installation&rdquo; sin llegar a mostrar ningún error? El chip no ha entrado en modo descarga &ndash; usa la secuencia BOOT de arriba, o flashea desde un terminal con <code>esptool</code>, como se describe en las <a href=\"docs/firmware/manual-build.html\">instrucciones manuales</a>. En Linux, <code>ModemManager</code> también puede ocupar el puerto serie, y un navegador instalado como Flatpak o Snap oculta los identificadores USB que el instalador necesita para elegir la secuencia de reinicio correcta &ndash; un Chrome o Chromium empaquetado por tu distribución evita ambos problemas.",
    "footer": "<a href=\"https://github.com/f321x/offline-bitcoin-atm\">GitHub</a> &ndash; consulta el README para las instrucciones completas de montaje y configuración"
  }
  ,"fr": {
    "doc_title": "Flasher l’Offline Bitcoin ATM",
    "tagline": "Flashez le firmware directement depuis votre navigateur",
    "step1": "Connectez votre ESP32 à cet ordinateur en USB",
    "step2": "Cliquez sur le bouton ci&#8209;dessous et sélectionnez le port série",
    "step3": "Attendez la fin du flashage du firmware",
    "note_jc3248": "<strong>Écran tactile JC3248 (ESP32&#8209;S3)&nbsp;:</strong> cette carte n&rsquo;a pas de pont USB&#8209;série &ndash; le port USB&#8209;C est relié directement à la puce, le navigateur ne peut donc pas toujours la basculer seul en mode téléchargement. Si l&rsquo;installation bloque sur &laquo;&nbsp;Preparing installation&nbsp;&raquo;, maintenez <strong>BOOT</strong> enfoncé (celui des deux petits boutons situé vers l&rsquo;intérieur, sur le bord arrière), appuyez brièvement sur <strong>RST</strong> juste à côté, puis gardez BOOT enfoncé pendant que vous cliquez sur &laquo;&nbsp;Installer le firmware&nbsp;&raquo;. Alimentez la carte depuis un port USB&#8209;A &ndash; son connecteur USB&#8209;C n&rsquo;a pas de résistances de tirage CC, si bien qu&rsquo;un câble C&#8209;vers&#8209;C peut ne jamais établir le VBUS.",
    "btn_install": "Installer le firmware",
    "unsupported": "Votre navigateur ne prend pas en charge Web Serial.<br>Utilisez Chrome ou Edge sur ordinateur.",
    "flasher_unavailable": "Le flasheur du navigateur n&rsquo;a pas pu être chargé. Flashez manuellement avec <code>esptool</code> &ndash; voir les <a href=\"docs/firmware/manual-build.html\">instructions de compilation et de flashage manuel</a>.",
    "hint_wifi": "Après le flashage, l&rsquo;ATM démarre un point d&rsquo;accès WiFi pour la configuration. Connectez&#8209;vous au réseau <strong>LightningATM</strong> &ndash; il est protégé en WPA2 par un mot de passe propre à chaque appareil, <strong>atm-xxxxxxxx</strong>, où <em>xxxxxxxx</em> correspond aux quatre derniers octets de l&rsquo;adresse MAC du point d&rsquo;accès (également affichée dans le journal série au démarrage) &ndash; puis ouvrez <strong>192.168.71.1</strong> dans votre navigateur, ou <strong>atm.local</strong> si votre appareil résout le mDNS.",
    "hint_stuck": "Bloqué sur &laquo;&nbsp;Preparing installation&nbsp;&raquo; sans jamais voir d&rsquo;erreur&nbsp;? La puce n&rsquo;est pas passée en mode téléchargement &ndash; utilisez la séquence BOOT ci&#8209;dessus, ou flashez depuis un terminal avec <code>esptool</code>, comme décrit dans les <a href=\"docs/firmware/manual-build.html\">instructions manuelles</a>. Sous Linux, <code>ModemManager</code> peut aussi accaparer le port série, et un navigateur installé via Flatpak ou Snap masque les identifiants USB dont le flasheur a besoin pour choisir la bonne séquence de réinitialisation &ndash; un Chrome ou Chromium fourni par votre distribution évite ces deux écueils.",
    "footer": "<a href=\"https://github.com/f321x/offline-bitcoin-atm\">GitHub</a> &ndash; voir le README pour les instructions complètes de montage et de configuration"
  }
  ,"it": {
    "doc_title": "Flashare l’Offline Bitcoin ATM",
    "tagline": "Installa il firmware direttamente dal browser",
    "step1": "Collega il tuo ESP32 a questo computer via USB",
    "step2": "Fai clic sul pulsante qui sotto e seleziona la porta seriale",
    "step3": "Attendi il completamento del flash del firmware",
    "note_jc3248": "<strong>Touchscreen JC3248 (ESP32&#8209;S3):</strong> questa scheda non ha un convertitore USB&#8209;seriale &ndash; la porta USB&#8209;C è collegata direttamente al chip, quindi il browser non sempre riesce a metterla in modalità download da solo. Se l&rsquo;installazione si blocca su &ldquo;Preparing installation&rdquo;, tieni premuto <strong>BOOT</strong> (il più interno dei due piccoli pulsanti sul bordo posteriore), premi brevemente <strong>RST</strong> qui accanto, poi continua a tenere premuto BOOT mentre fai clic su &ldquo;Installa firmware&rdquo;. Alimenta la scheda da una porta USB&#8209;A &ndash; il suo connettore USB&#8209;C non ha resistenze di pull&#8209;down CC, quindi un cavo da C a C potrebbe non attivare mai VBUS.",
    "btn_install": "Installa firmware",
    "unsupported": "Il tuo browser non supporta Web Serial.<br>Usa Chrome o Edge su desktop.",
    "flasher_unavailable": "Non è stato possibile caricare il flasher del browser. Esegui il flash manualmente con <code>esptool</code> &ndash; vedi le <a href=\"docs/firmware/manual-build.html\">istruzioni per la compilazione e il flash manuale</a>.",
    "hint_wifi": "Dopo il flash, l&rsquo;ATM avvia un access point WiFi per la configurazione. Collegati alla rete <strong>LightningATM</strong> &ndash; è protetta con WPA2 da una password specifica per ogni dispositivo, <strong>atm-xxxxxxxx</strong>, dove <em>xxxxxxxx</em> sono gli ultimi quattro byte dell&rsquo;indirizzo MAC dell&rsquo;access point (stampato anche nel log seriale all&rsquo;avvio) &ndash; poi apri <strong>192.168.71.1</strong> nel browser, oppure <strong>atm.local</strong> se il tuo dispositivo risolve il mDNS.",
    "hint_stuck": "Bloccato su &ldquo;Preparing installation&rdquo; senza che compaia mai un errore? Il chip non è entrato in modalità download &ndash; usa la sequenza BOOT qui sopra, oppure esegui il flash da terminale con <code>esptool</code>, come descritto nelle <a href=\"docs/firmware/manual-build.html\">istruzioni manuali</a>. Su Linux anche <code>ModemManager</code> può occupare la porta seriale, e un browser installato come Flatpak o Snap nasconde gli ID USB di cui il flasher ha bisogno per scegliere la sequenza di reset corretta &ndash; un Chrome o Chromium pacchettizzato dalla distribuzione evita entrambi i problemi.",
    "footer": "<a href=\"https://github.com/f321x/offline-bitcoin-atm\">GitHub</a> &ndash; consulta il README per le istruzioni complete di assemblaggio e configurazione"
  }
```

- [ ] **Step 4: Run the check to verify it passes**

```bash
python3 web-flasher/check-i18n.py; echo "exit=$?"
```

Expected: `index.html: 12 keys x 4 translations, all in sync` and `exit=0`.

- [ ] **Step 5: Spot-check the three new languages in a browser**

```bash
cd web-flasher && python3 -m http.server 8000
```

Visit `?lang=es`, `?lang=fr` and `?lang=it`. For each confirm: no raw entity text (`&ndash;` etc.) is visible as literal characters, both `manual-build.html` links still work, the `<strong>`/`<code>` formatting survived, and the switcher highlights the right button. Confirm the layout does not overflow at 320px width (DevTools device toolbar) — French is the longest text. Stop the server with Ctrl-C.

- [ ] **Step 6: Add the CI job**

Append to `.github/workflows/ci.yml`, after the `docs-build` job:

```yaml

  web-flasher-i18n:
    name: Web Flasher i18n
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      # Stdlib only, and ubuntu-latest already ships a python3, so this needs
      # no setup-python step and no dependency install.
      - name: Check translation catalogue
        run: python3 web-flasher/check-i18n.py
```

- [ ] **Step 7: Verify the workflow file is still valid YAML**

```bash
python3 - <<'PY'
import re, pathlib
text = pathlib.Path(".github/workflows/ci.yml").read_text()
jobs = re.findall(r"^  ([a-z0-9-]+):$", text, re.M)
print("jobs:", jobs)
assert "web-flasher-i18n" in jobs, "job not registered"
PY
```

Expected: the printed list ends with `web-flasher-i18n`.

(`yamllint` is not a repo dependency; this regex check confirms the job is at the right indentation level, which is the only realistic mistake here. GitHub validates the rest on push.)

- [ ] **Step 8: Commit**

```bash
git add web-flasher/index.html .github/workflows/ci.yml
git commit -m "feat(web-flasher): add Spanish, French and Italian; gate in CI

Completes the five-language switcher and wires check-i18n.py into CI, so a
string added to the markup without its four translations fails the build."
```

- [ ] **Step 9: Push and open a PR**

```bash
git push -u origin feat/web-flasher-i18n
gh pr create --title "Translate the web flasher (de, es, fr, it)" --body "$(cat <<'EOF'
Makes the web flasher landing page readable in German, Spanish, French and
Italian, detected from the browser with a visible switcher and a `?lang`
override. English stays authored in the markup, so a parse failure or JS-off
leaves the page exactly as it is today.

Design: `docs/superpowers/specs/2026-08-11-web-flasher-i18n-design.md`

**Not covered, deliberately:** the esp-web-tools install dialog stays English.
Version 10.4.0 exposes exactly one override hook (`checkSameFirmware`) and
hardcodes every dialog string in the published bundle, so localising it would
mean vendoring `dist/web`.

**Review request:** the Spanish, French and Italian strings were written by an
LLM and want a native-speaker pass, especially `note_jc3248` and `hint_stuck` —
"hold BOOT, tap RST, keep BOOT held while you click Install" has to be
unambiguous to someone following it with a stalled flash.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
EOF
)"
```

---

## Post-merge note

`docs.yml` redeploys GitHub Pages on any push to `master` touching `web-flasher/**`, so the translated page goes live with the merge — no release tag needed.

## Follow-up worth tracking (out of scope here)

The ESP32's own WiFi config portal (`src/wifi.rs`, `include_str!`'d HTML) is the *next* screen a user sees after flashing, and it is English-only. This change does not carry a non-English user all the way through setup.
