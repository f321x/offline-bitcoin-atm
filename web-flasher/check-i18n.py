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
  * 'en' is NOT in the catalogue, because English is the markup itself;
  * every translated value links to the same set of hrefs as the English
    markup for that key -- a typo'd href ships a 404 to exactly the visitor
    who most needs the link, and no one proofreading four languages of dense
    prose is going to click every link to check;
  * no HTML entities in any language's doc_title -- it is applied via
    document.title, which takes plain text, so an entity there renders as
    literal characters in the browser tab;
  * no data-i18n key is used on more than one element -- the inline script
    keys its English snapshot by attribute value, so a duplicate would make
    the second element's content silently win, and switching back to English
    would clobber the first element with the second's text;
  * no translated value is empty or whitespace-only -- an empty string still
    passes the inline script's `typeof value === "string"` check, so it would
    ship as a blank label or paragraph.

Standard library only, so CI needs nothing but the python3 that every runner
already ships.
"""

import json
import re
import sys
from collections import Counter
from html.parser import HTMLParser
from pathlib import Path

PAGE = Path(__file__).resolve().parent / "index.html"
CATALOG_ID = "i18n-catalog"

# Elements with no end tag. A depth counter that increments on every
# handle_starttag and decrements on every handle_endtag would never return to
# zero if a tracked element contains one of these written the HTML way (e.g.
# the `unsupported` value's `<br>`), since handle_endtag is never called for
# it.
VOID_ELEMENTS = {
    "area", "base", "br", "col", "embed", "hr", "img", "input",
    "link", "meta", "param", "source", "track", "wbr",
}

HREF_RE = re.compile(r'href="([^"]*)"')
ENTITY_RE = re.compile(r"&#?[A-Za-z0-9]+;")


class FlasherParser(HTMLParser):
    """Collects the three things that have to agree with each other."""

    def __init__(self):
        super().__init__()
        self.keys = []
        self.switcher_langs = []
        self.catalog_raw = None
        self._in_catalog = False
        # hrefs seen so far while inside the currently-tracked data-i18n
        # element, keyed by that element's data-i18n value.
        self.hrefs_by_key = {}
        self._i18n_key = None
        self._i18n_depth = 0

    def handle_starttag(self, tag, attrs):
        attributes = dict(attrs)
        if "data-i18n" in attributes:
            self.keys.append(attributes["data-i18n"])
            if self._i18n_key is None:
                self._i18n_key = attributes["data-i18n"]
                self._i18n_depth = 0
                self.hrefs_by_key.setdefault(self._i18n_key, [])
        if tag == "button" and "data-lang" in attributes:
            self.switcher_langs.append(attributes["data-lang"])
        if tag == "script" and attributes.get("id") == CATALOG_ID:
            self._in_catalog = True
            self.catalog_raw = ""

        if self._i18n_key is not None:
            if tag == "a" and "href" in attributes:
                self.hrefs_by_key[self._i18n_key].append(attributes["href"])
            if tag not in VOID_ELEMENTS:
                self._i18n_depth += 1
            elif self._i18n_depth == 0:
                # The tracked element is itself void (no children, no end
                # tag possible) -- nothing to wait for, so stop tracking now.
                self._i18n_key = None

    def handle_endtag(self, tag):
        if tag == "script":
            self._in_catalog = False
        if self._i18n_key is not None and tag not in VOID_ELEMENTS:
            self._i18n_depth -= 1
            if self._i18n_depth <= 0:
                self._i18n_key = None
                self._i18n_depth = 0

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

    duplicate_keys = sorted(
        key for key, count in Counter(parser.keys).items() if count > 1
    )
    if duplicate_keys:
        problems.append(
            "data-i18n key(s) used on more than one element (the second "
            "element's English text silently wins, and switching back to "
            "English will clobber the first): %s" % ", ".join(duplicate_keys)
        )

    # English hrefs per key, gathered straight from the markup by the parser.
    # Keys with no hrefs are kept (as empty sets) so that a translation which
    # *adds* a link where English has none is still caught below.
    dom_hrefs = {key: set(hrefs) for key, hrefs in parser.hrefs_by_key.items()}

    for lang in sorted(catalog):
        if lang == "en":
            continue  # already reported above; listing all 12 keys again is noise
        lang_dict = catalog[lang]
        if not isinstance(lang_dict, dict):
            problems.append(
                "[%s] catalogue entry must be an object, got %s"
                % (lang, type(lang_dict).__name__)
            )
            continue
        lang_keys = set(lang_dict)
        missing = sorted(dom_keys - lang_keys)
        extra = sorted(lang_keys - dom_keys)
        if missing:
            problems.append("[%s] missing translations for: %s" % (lang, ", ".join(missing)))
        if extra:
            problems.append("[%s] translates keys no element uses: %s" % (lang, ", ".join(extra)))

        for key, value in sorted(lang_dict.items()):
            if not isinstance(value, str):
                continue  # not a translated string; nothing further to check

            if not value.strip():
                problems.append("[%s] '%s' is empty or whitespace-only" % (lang, key))

            if key in dom_hrefs:
                actual_hrefs = set(HREF_RE.findall(value))
                if actual_hrefs != dom_hrefs[key]:
                    problems.append(
                        "[%s] '%s' links to %s, but the English markup links to %s"
                        % (lang, key, sorted(actual_hrefs), sorted(dom_hrefs[key]))
                    )

            if key == "doc_title" and ENTITY_RE.search(value):
                problems.append(
                    "[%s] doc_title contains an HTML entity, which document.title "
                    "renders as literal characters instead of decoding: %r"
                    % (lang, value)
                )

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
