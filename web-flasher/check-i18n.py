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
