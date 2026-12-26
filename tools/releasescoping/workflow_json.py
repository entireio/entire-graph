"""Print a GitHub workflow file as JSON, parsed as YAML.

Usage: workflow_json.py <workflow.yml>

Needs PyYAML. YAML 1.1 reads the key `on` as true; it is written back as
"on", as the runner reads it.
"""
import json
import sys

try:
    import yaml
except ImportError:
    sys.exit("workflow_json.py needs PyYAML (set ENTIRE_GRAPH_RELEASE_SCOPING_PYTHON to an interpreter that has it)")

with open(sys.argv[1], encoding="utf-8") as source:
    document = yaml.safe_load(source)
if True in document:
    document["on"] = document.pop(True)
json.dump(document, sys.stdout)
