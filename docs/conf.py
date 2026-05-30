# Configuration file for the Sphinx documentation builder.
# https://www.sphinx-doc.org/en/master/usage/configuration.html

# -- Project information -----------------------------------------------------

project = "Offline Bitcoin ATM"
author = "f321x"
copyright = "2023, Felix"

# -- General configuration ---------------------------------------------------

# No extra extensions: the docs use only built-in Sphinx/docutils directives
# (toctree, note/tip admonitions, figure, code-block, list-table). This keeps
# `requirements.txt` to a single dependency (sphinx) with no theme or plugin
# packages to install.
extensions = []

templates_path = ["_templates"]
exclude_patterns = ["_build", "Thumbs.db", ".DS_Store"]

# -- Options for HTML output -------------------------------------------------

# Alabaster ships with Sphinx, so it adds no dependency.
html_theme = "alabaster"
html_title = "Offline Bitcoin ATM"
html_static_path = ["_static"]

# The site is published under the /docs/ subpath of the GitHub Pages project
# site (the web flasher stays at the root). Used for canonical URLs.
html_baseurl = "https://f321x.github.io/offline-bitcoin-atm/docs/"

# Alabaster's built-in sidebar options (no extra dependency).
html_theme_options = {
    "description": "An offline Bitcoin Lightning ATM running on an ESP32.",
    "github_user": "f321x",
    "github_repo": "offline-bitcoin-atm",
    "github_button": True,
    "github_type": "star",
    "fixed_sidebar": True,
}
