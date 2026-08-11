# Design: web flasher translations (i18n)

**Date:** 2026-08-11
**Status:** Approved design — pending implementation plan
**Author:** brainstormed with Claude

## 1. Goal

A visitor from a non-English-speaking country lands on the web flasher
(`web-flasher/index.html`, served as the GitHub Pages site root) and can read the
page in their own language without doing anything.

Ship English plus **German, Spanish, French and Italian** — the four largest
euro-zone languages, which matches the market for a euro-coin ATM.

### Decisions locked during brainstorming

| Decision | Choice |
|---|---|
| Scope | **The flasher page only.** Sphinx docs and the ESP32 config portal are out of scope |
| Languages | `en`, `de`, `es`, `fr`, `it` |
| Mechanism | `data-i18n` attributes + a JSON catalogue embedded in the same file |
| Detection | Auto-detect from the browser, with a visible switcher that overrides it |
| Switcher labels | Language names in their own language — **not flags** |
| URL override | `?lang=xx` supported, and takes precedence over everything |
| Installer warning | **No** on-page notice that the install dialog stays English — screen real estate is too costly |
| Validation | A stdlib-only Python key-parity check, wired into `ci.yml` |

## 2. Constraints that shaped the design

- **GitHub Pages is static.** `.github/workflows/docs.yml:54` copies
  `web-flasher/index.html` to `_site/index.html`. There is no server, so
  `Accept-Language` content negotiation is impossible; detection must happen in
  the browser.
- **The install dialog is not ours and cannot be translated.**
  `esp-web-tools@10.4.0` exposes exactly one override hook, `checkSameFirmware`
  (verified by reading the published bundle). Every dialog string —
  `"Confirm Installation"`, `"Connecting..."`, `"Erasing device..."`, all error
  text — is hardcoded English inside `install-dialog-*.js`. Localising it would
  mean vendoring and patching the whole `dist/web` tree, re-patched on every
  upgrade. Out of scope. (That same vendoring is independently noted at
  `index.html:178` as the only real fix for the unpkg supply-chain exposure; if
  it is ever done for that reason, translation comes along for free.)
- **The page must degrade to English, never to blank.** It already carries two
  defensive mechanisms — the exact-version CDN pin and the 8-second
  `customElements.whenDefined` timeout — because its users are, by definition,
  people whose setup is not working. i18n must not add a new way for the page to
  fail.
- **No new dependencies, no build step.** Consistent with the rest of the repo
  (`docs/conf.py` runs zero Sphinx extensions to keep `requirements.txt` at one
  line).

## 3. Approach

English stays authored inline in the HTML exactly as it is today. Translatable
elements gain a `data-i18n="key"` attribute. A JSON catalogue holding the four
non-English languages is embedded in the same file, and a small inline script
resolves the visitor's language and swaps the tagged nodes.

Two alternatives were considered and rejected:

- **Five fully-translated HTML files.** Each language reads perfectly with no JS,
  but every copy or style edit lands five times and `docs.yml` copies exactly one
  file. The JC3248 note has already been revised twice; the duplication would rot.
- **External JSON catalogues fetched at runtime.** Keeps `index.html` small, but
  adds a network round-trip and a flash-of-English to a page whose entire purpose
  is working when the user's setup does not. Not worth it for ~75 short strings.

## 4. Design

### 4.1 Language resolution

First match wins:

1. `?lang=xx`, if `xx` is a known language
2. `localStorage["flasher-lang"]`, if present and known

A **known language** is `en` plus the catalogue's keys. `en` is deliberately
*not* in the catalogue — English lives in the HTML itself — but it is a valid
choice everywhere a language can be named, so `?lang=en` and a stored `en` both
work and mean "restore the original English".
3. each entry of `navigator.languages` in order, reduced to its primary subtag
   and lowercased (`de-AT` → `de`)
4. `en`

`navigator.languages` is preferred over `navigator.language` because it carries
the user's full ordered preference list; a visitor whose first choice is an
unsupported language may still have `de` second. Fall back to
`[navigator.language]` if the plural form is absent.

The result is written to `document.documentElement.lang`, and when it is not
`en` the catalogue is applied.

**`localStorage` access must be wrapped in `try`/`catch` — both reads and
writes.** It throws outright, not returns null, when cookies are blocked or in
some private-browsing modes. An uncaught throw here would abort the script and
strand the visitor. On throw, fall through to browser detection and treat the
switcher as session-only.

### 4.2 Markup and the catalogue

Translatable elements carry `data-i18n="key"`. Keys:

| Key | Element |
|---|---|
| `doc_title` | `<title>` (applied via `document.title`, not a DOM node) |
| `tagline` | header `<p>` |
| `step1`, `step2`, `step3` | the three `.steps` list items |
| `note_jc3248` | the `.note` paragraph |
| `btn_install` | the `slot="activate"` button |
| `unsupported` | the `slot="unsupported"` span |
| `flasher_unavailable` | `#flasher-unavailable` |
| `hint_wifi` | the AP / password hint |
| `hint_stuck` | the "Preparing installation" hint |
| `footer` | the footer line |

The `<h1>` product name ("Offline Bitcoin ATM") is not translated.

Both `esp-web-tools` slots are light-DOM children of the custom element, so
translating them in place works — the component projects whatever is there.

Several strings contain inline markup: `<strong>`, `<code>`, the two `<a href>`
links, and the `&#8209;` non-breaking hyphens that stop "USB‑C" and
"USB‑serial" from wrapping mid-token. The catalogue stores that markup and the
script assigns `innerHTML`.

> **Rule — load-bearing, do not violate silently.** Catalogue values are
> author-written literals living in the same file as the code that renders them,
> and **nothing dynamic is ever interpolated into them**. That is the condition
> that makes `innerHTML` acceptable here. In particular the `?lang` value never
> reaches the DOM: it is used only as a lookup key, checked against the known
> language list, and discarded if it does not match. If a future change needs a
> runtime value inside a translated string, it must go through `textContent` on a
> child node instead — not string concatenation into the catalogue.

The `<a href>` targets live in the catalogue markup alongside the link text. The
key-parity check (§4.5) does not validate them, so a typo'd href in a translation
would ship silently; keeping the two links identical across languages is a review
item, not an automated one.

### 4.3 Script placement

The catalogue (`<script type="application/json" id="i18n-catalog">`) and the
inline script that consumes it both sit at the **end of `<body>`**, after the
content they operate on. A synchronous script there runs before first paint, so
there is no flash of English. `<head>` would be wrong — the elements would not
exist yet, forcing a `DOMContentLoaded` handler and a visible re-render.

JSON rather than a JS object literal is a deliberate choice: the browser reads it
with `JSON.parse(el.textContent)`, and the CI check reads the identical bytes
with Python's `json.load`. One source of truth, no JS parsing from Python. The
cost is quoted keys and no comments inside the catalogue.

### 4.4 The switcher

A row of `<button>` elements below the tagline:
English · Deutsch · Español · Français · Italiano.

- Each button carries its own `lang` attribute (`lang="de"` etc.) so screen
  readers pronounce the label in the right voice.
- The active button gets `aria-current="true"` and the orange accent.
- Clicking re-applies the catalogue in place and writes `localStorage`. No reload.
- Focus styling reuses the existing `:focus-visible` orange outline rule.
- Language names, not flags: flags denote countries, not languages, and an
  Austrian or Swiss visitor shown a German flag is a small avoidable papercut.

Re-applying must be idempotent — switching `de → fr → de` has to produce the
original German, not compounding edits. This falls out of always assigning from
the catalogue rather than mutating current content, with `en` restored from a
snapshot of the original English taken once before the first swap.

### 4.5 Validation

`web-flasher/check-i18n.py`, standard library only:

1. Extract the `id="i18n-catalog"` block from `index.html` and `json.load` it.
2. Collect every `data-i18n` attribute value in the markup.
3. Assert the DOM key set equals each language's key set **exactly** — a missing
   key is an untranslated hole, an extra key is dead weight from a deleted
   element.
4. Assert the switcher's language list, minus `en`, equals the catalogue's key
   set — and that the switcher does offer `en`. (`en` is intentionally absent
   from the catalogue, so it must be excluded from this comparison rather than
   reported as missing.)
5. Exit non-zero printing the offending keys per language.

Wired as a new job in `.github/workflows/ci.yml`, which runs on pull requests and
master pushes with no path filter. It needs only `python3` and finishes in
seconds. `docs.yml` does not need it: it deploys from master, which `ci.yml` has
already gated.

The realistic regression this catches is editing an English string and forgetting
the four translations — the check will not catch *that* (the key still exists),
but it does catch adding or removing a string, which is when the sets diverge.
Stale-but-present translations remain a human review concern.

### 4.6 Failure modes

| Failure | Result |
|---|---|
| Catalogue malformed / script throws | Page stays fully English and fully functional — English is what is already in the served HTML. The parse and the apply loop are wrapped in `try`/`catch`. |
| `localStorage` throws | Caught; detection falls through to `navigator.languages`, switcher works for the session only. |
| Unknown `?lang=zz` | Ignored, falls through to the next precedence level. |
| CDN blocked (existing behaviour) | Unchanged. The 8-second timeout handler only toggles `hidden` on `#flasher-unavailable` and the install button — both already translated by then. i18n and that guard do not interact. |
| JS disabled entirely | Page renders in English, install button non-functional — which is already true today, since the flasher itself is JS. |

## 5. Translation quality

All four translations will be drafted as part of the implementation. **Spanish,
French and Italian should get a native-speaker pass before merge**, particularly
`note_jc3248` and `hint_stuck`: "hold BOOT, tap RST, keep BOOT held while you
click Install" has to be unambiguous to someone following it under stress with a
stalled flash. This is called out so it is a conscious decision rather than an
unnoticed gap.

## 6. Out of scope

- **The Sphinx documentation** (`docs/`), including the `manual-build.html` page
  the flasher links to. Link *text* is translated; the target stays English.
  Translating it would mean the `sphinx-intl` gettext pipeline, `.po` catalogues
  and per-language builds in `docs.yml`.
- **The `esp-web-tools` install dialog** — see §2.
- **The ESP32's own WiFi config portal** (`src/wifi.rs`, `include_str!`'d HTML).
  Worth naming because it is the *next* screen a user sees after flashing and it
  is also English-only, so this change does not carry a non-English user all the
  way through setup. Different codebase, different mechanism, natural follow-up.

## 7. Acceptance criteria

- Visiting with a `de-DE` browser locale renders the page in German, no
  interaction required. Same for `es`, `fr`, `it`.
- `?lang=fr` renders French regardless of browser locale and of stored choice.
- The switcher changes language in place, and the choice survives a reload.
- Deleting the catalogue block leaves an English page whose install button still
  works.
- `python3 web-flasher/check-i18n.py` exits 0 on the committed file, and non-zero
  when a key is removed from one language.
- The page remains a single self-contained file with no new dependency and no
  change to `docs.yml`.
