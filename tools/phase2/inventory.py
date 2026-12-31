"""Verify unchanged inventory files across Go edits in an all-family index."""
from pathlib import Path
import re

from languages import cases
from mixed import main


_SEM = Path(__file__).resolve().parents[2] / "internal/sem"
# Match the host's languageSpec entries. Classifications are checked against
# the CLI's actual file records, including content-based refinements.
_SPEC = re.compile(r'^\s*"([^"]+)":\s*\{language: "([^"]+)"', re.MULTILINE)


def filenames(capabilities):
    inventory = (_SEM / "inventory_languages.go").read_text(encoding="utf-8")
    extensions, exact = inventory.split("var inventoryLanguageFilenames =", 1)
    parser = (_SEM / "parser.go").read_text(encoding="utf-8")
    supported = set(capabilities["supported_file_extensions"])
    names = {language: name for name, language in _SPEC.findall(exact)}
    for suffix, language in _SPEC.findall(extensions + "\n" + parser):
        if suffix in supported:
            names.setdefault(language, "sample" + suffix)
    # These names are selected by special filename or content rules.
    names.update({"Genie": "main.gs", "Gosu": "Ledger.gs", "Go Module": "go.mod",
                  "Kustomize": "kustomization.yaml"})
    return names


# Inventory coverage exercises file identity and routing. Most formats need
# only a newline. Supply real markers for shared extensions and config readers.
_CONTENT = {
    "Babel Config": b'{}\n',
    "BitBake": b'SUMMARY = "Ledger"\n',
    "CSS": b'.entry { color: blue; }\n',
    "Dockerfile": b'FROM scratch\n',
    "Dotenv": b'PILOT_MODE=local\n',
    "Genie": b'[indent=4]\ninit\n    print "ledger"\n',
    "Go Module": b'module example.invalid/ledger\n\ngo 1.22\n',
    "Gosu": b'package pilot\nclass Ledger {}\n',
    "HTML": b'<p>Ledger</p>\n',
    "JSON": b'{"ledger": 1}\n',
    "JSON5": b'{ledger: 1}\n',
    "Kustomize": b'kind: Kustomization\nresources: []\n',
    "Make": b'all:\n\t@echo ledger\n',
    "Puppet": b'notify { "ledger": }\n',
    "Rake": b'task :ledger do\nend\n',
    "TOML": b'ledger = 1\n',
    "V": b'module main\nfn main() {}\n',
    "XML": b'<ledger />\n',
}


def inventory(capabilities):
    advertised = set(capabilities["inventory_only_languages"])
    names = filenames(capabilities)
    if unknown := advertised - names.keys():
        raise ValueError(f"missing inventory paths: {sorted(unknown)}")
    # The Rust path router always treats a Rakefile as Ruby. Keep the input
    # and check that classification without claiming coverage of the Rake label.
    # Credential-store filenames are excluded even for synthetic content.
    overrides = {"Rake": "Ruby", "Dotenv": None, "NPM Config": None}
    matrix = [next(case for case in cases() if case[1] == "Go")]
    for language in sorted(advertised):
        data = _CONTENT.get(language, b"\n")
        matrix.append(("inventory", overrides.get(language, language),
                       names[language], data, data, data))
    observed = {case[1] for case in matrix[1:]}
    return matrix, dict(inventory_advertised=len(advertised),
                        inventory_covered=len(advertised & observed),
                        reclassified={k: v for k, v in overrides.items() if k in advertised and v},
                        excluded={k: names[k] for k, v in overrides.items() if k in advertised and not v})


if __name__ == "__main__":
    raise SystemExit(main(inventory, __doc__))
