            or binary_size <= 0
        ):
            raise ValueError(f"{path}: invalid binarySizeBytes")
        target_environment = {
            "GOOS": value.get("goos"),
            "GOARCH": value.get("goarch"),
            "CGO_ENABLED": value.get("cgoEnabled"),
        }
        if target_environment != target.environment:
            raise ValueError(
                f"{path}: compiled inventory target is {target_environment!r}, want {target.environment!r}"
            )
        listing_contract = value.get("listingContract")
        if listing_contract != {
            "arguments": ["-test.paniconexit0", "-test.list=."],
            "paniconexit0": True,
            "pwdMatchesPackageDirectory": True,
            "goToolDirectoryPrependedToPath": True,
        }:
            raise ValueError(f"{path}: direct binary listing contract is missing or unexpected")
        relative = _safe_relative_directory(
            value.get("packageDirectoryRelative"), f"{path}: packageDirectoryRelative"
        )
        if not isinstance(roots, list) or not roots:
            raise ValueError(f"{path}: roots must be a non-empty list")
        names: set[str] = set()
        normalized_roots: list[dict[str, str]] = []
        for position, root in enumerate(roots):
            if not isinstance(root, dict):
                raise ValueError(f"{path}: roots[{position}] is not an object")
            name, kind = root.get("name"), root.get("kind")
            if (
                not isinstance(name, str)
                or not name
                or any(character.isspace() for character in name)
                or "/" in name
                or kind not in ROOT_KINDS
                or _root_kind(name) != kind
                or name in names
            ):
                raise ValueError(f"{path}: malformed or duplicate runnable root at index {position}")
            names.add(name)
            normalized_roots.append({"name": name, "kind": kind})
        benchmarks = value.get("excludedBenchmarks")
        if (
            not isinstance(benchmarks, list)
            or any(not isinstance(name, str) or not name.startswith("Benchmark") for name in benchmarks)
            or len(benchmarks) != len(set(benchmarks))
        ):
            raise ValueError(f"{path}: excludedBenchmarks must contain unique Benchmark names")
        test_main_declarations = value.get("testMainDeclarations")
        if not isinstance(test_main_declarations, list):
            raise ValueError(f"{path}: testMainDeclarations must be a list")
        normalized_test_mains: list[dict[str, str]] = []
        seen_test_main_files: set[str] = set()
        for position, declaration in enumerate(test_main_declarations):
            if not isinstance(declaration, dict):
                raise ValueError(f"{path}: testMainDeclarations[{position}] is not an object")
            file_name = declaration.get("file")
            source_hash = declaration.get("normalizedSourceSha256")
            if (
                not isinstance(file_name, str)
                or not file_name
                or Path(file_name).name != file_name
                or "/" in file_name
                or "\\" in file_name
                or file_name in seen_test_main_files
            ):
                raise ValueError(f"{path}: invalid or duplicate TestMain file {file_name!r}")
            if not isinstance(source_hash, str) or not _SHA256.fullmatch(source_hash):
                raise ValueError(f"{path}: invalid TestMain normalized source hash for {file_name!r}")
            seen_test_main_files.add(file_name)
            normalized_test_mains.append(
                {"file": file_name, "normalizedSourceSha256": source_hash}
            )
        seen_packages.add(package)
        result.append(
            {
                "importPath": package,
                "packageArgument": value.get("packageArgument"),
                "packageDirectoryRelative": relative,
                "binaryName": binary,
                "binarySha256": value["binarySha256"],
                "binarySizeBytes": value["binarySizeBytes"],
                "repositorySha": value["repositorySha"],
                "goVersion": value["goVersion"],
                "targetEnvironment": {
                    key: target.environment[key] for key in ("GOOS", "GOARCH", "CGO_ENABLED")
                },
                "listingContract": dict(listing_contract),
                "roots": sorted(normalized_roots, key=lambda item: item["name"]),
                "excludedBenchmarks": sorted(benchmarks),
                "testMainDeclarations": sorted(
                    normalized_test_mains, key=lambda declaration: declaration["file"]
                ),
            }
        )
    return sorted(result, key=lambda item: item["importPath"])


class _Trie:
    __slots__ = ("children", "terminal")

    def __init__(self) -> None:
        self.children: dict[str, _Trie] = {}
        self.terminal = False


def _render_trie(node: _Trie) -> str:
    alternatives = [
        re.escape(character) + _render_trie(child)
        for character, child in sorted(node.children.items())
    ]
    if not alternatives:
        return ""
    body = alternatives[0] if len(alternatives) == 1 else "(" + "|".join(alternatives) + ")"
    return "(" + body + ")?" if node.terminal else body


def run_regex_selects(expression: str, name: str) -> bool:
    """Whether `-test.run=expression` selects the top-level root `name`.

    Go splits the expression on `/` into one pattern per subtest level and
    SEARCHES each level's name for its pattern; nothing anchors it unless the
    expression does. A plan expression has a single level, so a `/` in it is
    refused rather than interpreted.
    """
    if "/" in expression:
        raise ValueError(f"run expression addresses subtests: {expression!r}")
    return re.search(expression, name) is not None


def compressed_run_regex(names: Iterable[str]) -> str:
    ordered = sorted(set(names))
    if not ordered:
        raise ValueError("cannot create a run regex for no roots")
    if any("/" in name for name in ordered):
        raise ValueError("a root name contains '/', which -test.run reads as a subtest separator")
    root = _Trie()
    for name in ordered:
        node = root
        for character in name:
            node = node.children.setdefault(character, _Trie())
        node.terminal = True
    return "^" + _render_trie(root) + "$"


def _inventory_digest(inventories: list[dict[str, Any]]) -> str:
    encoded = json.dumps(
        inventories, sort_keys=True, ensure_ascii=False, separators=(",", ":")
    ).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def create_plan(
    inventories: list[dict[str, Any]],
    settings: dict[str, Any],
    weights: dict[tuple[str, str], float],
    weight_metadata: dict[str, Any],
) -> dict[str, Any]:
    if not inventories:
        raise ValueError("at least one compiled inventory is required")
    target = settings_target(settings)
    if any(item.get("targetEnvironment") != target.environment for item in inventories):
        raise ValueError(f"compiled inventories are not all {target.description}")
    expected_config = {
        (item["importPath"], item["binaryName"])
        for item in settings["heavyPackages"]
    }
    actual_config = {(item["importPath"], item["binaryName"]) for item in inventories}
    if actual_config != expected_config:
        raise ValueError("compiled inventories do not exactly match configured heavy packages")
    expected_test_mains = {
        item["importPath"]: item["expectedTestMainDeclarations"]
        for item in settings["heavyPackages"]
    }
    for inventory in inventories:
        if inventory["testMainDeclarations"] != expected_test_mains[inventory["importPath"]]:
            raise ValueError(
                f"compiled TestMain declarations drifted for {inventory['importPath']}"
            )
    repository_shas = {item["repositorySha"] for item in inventories}
    go_versions = {item["goVersion"] for item in inventories}
    if len(repository_shas) != 1 or len(go_versions) != 1:
        raise ValueError("compiled inventories disagree on repository or Go version")

    parallel_roots = getattr(weights, "parallel", frozenset())
    parallelism = float(getattr(weights, "parallelism", 1.0))
    work: list[dict[str, Any]] = []
    used_weight_keys: set[tuple[str, str]] = set()
    for inventory in inventories:
        for root in inventory["roots"]:
