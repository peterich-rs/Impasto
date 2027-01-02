#!/usr/bin/env python3
"""Check that host contracts, runtime boundaries, lint policies, and repo hygiene hold."""

import json
import os
import re
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
UI_CRATES = {
    "engine",
    "raster",
    "embedder",
    "impasto-engine",
    "impasto-embedder",
    "impasto_engine",
    "impasto_embedder",
}
RASTER_PREFIXES = ("skia",)
UI_IMPORT = re.compile(
    r"\b(?:(?:crate|super|impasto)::(?:ui|js|session|host|raster|app)|(?:impasto_)?embedder_\w+|"
    + "|".join(sorted(UI_CRATES))
    + r")::"
)

# Surface configuration is one diagnostics group with separate inputs.
RASTER_SWITCHES = {
    "IMPASTO_PREWARM",
    "IMPASTO_LATE_ACQUIRE",
    "IMPASTO_PARALLEL_PREPARE",
    "IMPASTO_SURFACE_COLOR",
    "IMPASTO_SURFACE_LATENCY",
    "IMPASTO_PRESENT_MODE",
    "IMPASTO_GPU_VALIDATE",
}
RASTER_ENV = re.compile(r"""["'](IMPASTO_[A-Z0-9_]+)["']""")
DISTANCE_FIELD_CRATES = {"fdsm", "msdfgen", "msdfgen-sys", "msdfgen-rs"}
STATIC_TOPOLOGY = re.compile(
    r"\b(?:ThreadTopology|IMPASTO_THREAD_TOPOLOGY|impastoThreadTopology)\b|app\.thread_topology"
)
NETWORKING_CRATES = {
    "reqwest",
    "hyper",
    "ureq",
    "tungstenite",
    "tokio-tungstenite",
    "h2",
    "rustls",
    "openwire",
}
RASTER_FORBIDDEN_PATH = re.compile(
    r"\b(?:RenderBundle|create_render_bundle_encoder|execute_bundles|DUAL_SOURCE_BLENDING)\b"
    r"|BlendFactor::(?:OneMinus)?Src1(?:Alpha)?\b"
)
DENY_WARNINGS = re.compile(r"#!\[deny\(warnings\)\]")
ABS_PATH_DEP = re.compile(r'path\s*=\s*"(?:/|[A-Za-z]:[/\\])')
ENGINE_CONTRACT_MODULES = ("scene", "motion", "text", "session", "input", "semantics")
ENGINE_INTERNAL_TREE_REF = re.compile(r"\b(?:crate|super)::tree\b")
EXTERNAL_ENGINE_TREE_REF = re.compile(r"\b(?:impasto_)?engine::tree\b")
NO_ENV_LIBRARY_ROOTS = (
    "crates/engine/src",
    "crates/javascript/src",
    "crates/impasto/src",
    "crates/embedder/src",
)
EMBEDDER_PLATFORM_ENTRY_DIRS = {"macos", "ios", "android", "ohos"}
ENV_VAR_READ = re.compile(r"\b(?:std::)?env::var(?:_os)?\s*\(")
CFG_ATTR = re.compile(r"#\s*\[\s*cfg\s*\(")
IMPL_TREE_BLOCK = re.compile(r"\bimpl(?:\s*<[^>]*>)?\s+Tree\s*\{")
FORBIDDEN_IMAGES_USE = re.compile(
    r"^(?:crate::host|super)::(?:multi_window|runtime|shell|plugins|watchdog|surface)(?:::|$)"
)
FORBIDDEN_IMAGES_REF = re.compile(
    r"\b(?:crate::host|super)::(?:multi_window|runtime|shell|plugins|watchdog|surface)(?:::|\b)"
)
USE_STMT = re.compile(r"\buse\s+")
MONOLITH_BASELINE_ALLOWLIST: dict[str, int] = {
    "crates/javascript/src/bundler/jsx.rs": 1653,
}
_CFG_FALSE_ONLY = 0
_CFG_TRUE_ONLY = 1
_CFG_EITHER = 2
FENCED_CODE = re.compile(r"```.*?```|~~~.*?~~~", re.S)
INLINE_CODE = re.compile(r"`[^`\n]+`")
MD_LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")


def check_javascript_no_networking(runtime_deps: set[str]) -> None:
    """Ensure crates/javascript runtime stays free of networking and TLS implementations."""
    if forbidden := NETWORKING_CRATES & runtime_deps:
        raise SystemExit(
            f"javascript runtime pulls networking/TLS crates (move capability to packages/*): {sorted(forbidden)}"
        )


def check_raster_single_path(root: Path) -> None:
    """Enforce one primary raster path (no RenderBundle caches or dual-source LCD blending)."""
    raster_src = root / "crates/engine/src/raster"
    if not raster_src.exists():
        return
    for path in sorted(raster_src.rglob("*.rs")):
        if path.name == "tests.rs" or "tests" in path.parts:
            continue
        if match := RASTER_FORBIDDEN_PATH.search(path.read_text()):
            raise SystemExit(
                f"{path.relative_to(root)} introduces competing raster path '{match[0]}'; "
                "use the single Skia playback pipeline"
            )


def _is_ident_continue(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def _scan_raw_string_end(text: str, start: int) -> int | None:
    """If `text[start:]` begins a raw string literal (`r#*"..."#*`), return its end index."""
    n = len(text)
    if start > 0 and _is_ident_continue(text[start - 1]):
        return None
    if text[start] == "r":
        idx = start + 1
    elif text[start] in ("b", "c") and start + 1 < n and text[start + 1] == "r":
        idx = start + 2
    else:
        return None
    hashes = 0
    while idx < n and text[idx] == "#":
        hashes += 1
        idx += 1
    if idx >= n or text[idx] != '"':
        return None
    idx += 1
    closing = '"' + "#" * hashes
    end = text.find(closing, idx)
    return n if end == -1 else end + len(closing)


def _scan_quoted_end(text: str, start: int, quote: str, stop_at_newline: bool) -> int:
    """Scan a normal or escaped quoted literal starting at `start` (the opening quote)."""
    n = len(text)
    idx = start + 1
    while idx < n:
        ch = text[idx]
        if ch == "\\":
            idx += 2
            continue
        if ch == quote:
            return idx + 1
        if stop_at_newline and ch == "\n":
            return idx
        idx += 1
    return n


def _scan_rust_segments(text: str) -> list[tuple[bool, int, int]]:
    """Single-pass Rust lexer returning contiguous `(is_code, start, end)` segments."""
    segments: list[tuple[bool, int, int]] = []
    n = len(text)
    idx = 0
    code_start = 0

    def emit_non_code(start: int, end: int) -> None:
        nonlocal code_start
        if start > code_start:
            segments.append((True, code_start, start))
        if end > start:
            segments.append((False, start, end))
        code_start = end

    while idx < n:
        ch = text[idx]
        if ch == "/" and idx + 1 < n and text[idx + 1] == "/":
            nl = text.find("\n", idx + 2)
            end = n if nl == -1 else nl
            emit_non_code(idx, end)
            idx = end
            continue
        if ch == "/" and idx + 1 < n and text[idx + 1] == "*":
            depth = 1
            j = idx + 2
            while j < n and depth > 0:
                if j + 1 < n and text[j] == "/" and text[j + 1] == "*":
                    depth += 1
                    j += 2
                elif j + 1 < n and text[j] == "*" and text[j + 1] == "/":
                    depth -= 1
                    j += 2
                else:
                    j += 1
            emit_non_code(idx, j)
            idx = j
            continue
        if ch in ("r", "b", "c"):
            raw_end = _scan_raw_string_end(text, idx)
            if raw_end is not None:
                emit_non_code(idx, raw_end)
                idx = raw_end
                continue
            prev_is_ident = idx > 0 and _is_ident_continue(text[idx - 1])
            if not prev_is_ident and ch in ("b", "c") and idx + 1 < n and text[idx + 1] == '"':
                end = _scan_quoted_end(text, idx + 1, '"', stop_at_newline=False)
                emit_non_code(idx, end)
                idx = end
                continue
            if not prev_is_ident and ch == "b" and idx + 1 < n and text[idx + 1] == "'":
                end = _scan_quoted_end(text, idx + 1, "'", stop_at_newline=True)
                emit_non_code(idx, end)
                idx = end
                continue
        if ch == '"':
            end = _scan_quoted_end(text, idx, '"', stop_at_newline=False)
            emit_non_code(idx, end)
            idx = end
            continue
        if ch == "'":
            if idx + 1 < n and text[idx + 1] == "\\":
                end = _scan_quoted_end(text, idx, "'", stop_at_newline=True)
                emit_non_code(idx, end)
                idx = end
                continue
            if idx + 2 < n and text[idx + 2] == "'" and text[idx + 1] != "\n":
                emit_non_code(idx, idx + 3)
                idx += 3
                continue
        idx += 1

    if n > code_start:
        segments.append((True, code_start, n))
    return segments


def _mask_non_code(text: str) -> str:
    """Replace non-code Rust segments (comments, strings, chars) with spaces, preserving newlines."""
    parts: list[str] = []
    for is_code, start, end in _scan_rust_segments(text):
        chunk = text[start:end]
        if is_code:
            parts.append(chunk)
        else:
            parts.append("\n".join(" " * len(line) for line in chunk.split("\n")))
    return "".join(parts)


class _CfgParser:
    """Recursive-descent parser evaluating Rust `#[cfg(...)]` in 3-valued logic."""

    def __init__(self, text: str):
        self.text = text
        self.n = len(text)
        self.pos = 0

    def _skip_ws(self) -> None:
        while self.pos < self.n and self.text[self.pos].isspace():
            self.pos += 1

    def _read_ident(self) -> str | None:
        self._skip_ws()
        start = self.pos
        if start < self.n and (self.text[start].isalpha() or self.text[start] == "_"):
            self.pos += 1
            while self.pos < self.n and _is_ident_continue(self.text[self.pos]):
                self.pos += 1
            return self.text[start : self.pos]
        return None

    def _skip_value(self) -> bool:
        self._skip_ws()
        if self.pos >= self.n:
            return False
        ch = self.text[self.pos]
        if ch == '"':
            self.pos = _scan_quoted_end(self.text, self.pos, '"', stop_at_newline=False)
            return True
        if ch in ("r", "b", "c"):
            raw_end = _scan_raw_string_end(self.text, self.pos)
            if raw_end is not None:
                self.pos = raw_end
                return True
        return self._read_ident() is not None

    def _parse_list(self) -> list[int] | None:
        items: list[int] = []
        while True:
            self._skip_ws()
            if self.pos >= self.n:
                return None
            if self.text[self.pos] == ")":
                self.pos += 1
                return items
            val = self._parse_expr()
            if val is None:
                return None
            items.append(val)
            self._skip_ws()
            if self.pos < self.n and self.text[self.pos] == ",":
                self.pos += 1
                continue
            if self.pos < self.n and self.text[self.pos] == ")":
                self.pos += 1
                return items
            return None

    def _parse_expr(self) -> int | None:
        ident = self._read_ident()
        if ident is None:
            return None
        self._skip_ws()
        if self.pos < self.n and self.text[self.pos] == "(":
            self.pos += 1
            args = self._parse_list()
            if args is None:
                return None
            if ident == "not":
                if len(args) != 1:
                    return _CFG_EITHER
                arg = args[0]
                if arg == _CFG_FALSE_ONLY:
                    return _CFG_TRUE_ONLY
                if arg == _CFG_TRUE_ONLY:
                    return _CFG_FALSE_ONLY
                return _CFG_EITHER
            if ident == "all":
                if any(a == _CFG_FALSE_ONLY for a in args):
                    return _CFG_FALSE_ONLY
                if all(a == _CFG_TRUE_ONLY for a in args):
                    return _CFG_TRUE_ONLY
                return _CFG_EITHER
            if ident == "any":
                if any(a == _CFG_TRUE_ONLY for a in args):
                    return _CFG_TRUE_ONLY
                if all(a == _CFG_FALSE_ONLY for a in args):
                    return _CFG_FALSE_ONLY
                return _CFG_EITHER
            return _CFG_EITHER
        if self.pos < self.n and self.text[self.pos] == "=":
            self.pos += 1
            if not self._skip_value():
                return None
            return _CFG_EITHER
        return _CFG_FALSE_ONLY if ident == "test" else _CFG_EITHER

    def parse(self) -> int:
        val = self._parse_expr()
        if val is None:
            return _CFG_EITHER
        self._skip_ws()
        return val if self.pos == self.n else _CFG_EITHER


def _is_test_only_cfg(expr: str) -> bool:
    """Return True only when `cfg(expr)` is provably false under non-test compilation."""
    return _CfgParser(expr).parse() == _CFG_FALSE_ONLY


def _find_matching(text: str, open_idx: int, open_ch: str, close_ch: str) -> int:
    """Return index of matching `close_ch` for `open_ch` at `open_idx`, or `-1`."""
    depth = 0
    for idx in range(open_idx, len(text)):
        ch = text[idx]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return idx
    return -1


def _strip_cfg_test_blocks(text: str) -> str:
    """Remove provably test-only `#[cfg(...)]` items using a masked Rust code stream."""
    masked = _mask_non_code(text)
    out: list[str] = []
    pos = 0
    n = len(masked)
    for match in CFG_ATTR.finditer(masked):
        if match.start() < pos:
            continue
        open_paren = match.end() - 1
        close_paren = _find_matching(masked, open_paren, "(", ")")
        if close_paren == -1:
            continue
        expr = text[match.end() : close_paren]
        if not _is_test_only_cfg(expr):
            continue
        open_bracket = masked.find("[", match.start())
        close_bracket = _find_matching(masked, open_bracket, "[", "]")
        if close_bracket == -1:
            continue
        out.append(text[pos : match.start()])
        idx = close_bracket + 1
        # Skip whitespace (including masked comments) and chained outer attributes.
        while idx < n:
            if masked[idx].isspace():
                idx += 1
            elif masked[idx] == "#":
                attr_open = masked.find("[", idx)
                if attr_open == -1:
                    idx = n
                    break
                attr_close = _find_matching(masked, attr_open, "[", "]")
                if attr_close == -1:
                    idx = n
                    break
                idx = attr_close + 1
            else:
                break
        # Consume the attached item body on the masked stream (`;` or matching `{ ... }`).
        depth = 0
        seen_brace = False
        while idx < n:
            ch = masked[idx]
            if ch == ";" and depth == 0:
                idx += 1
                break
            if ch == "{":
                depth += 1
                seen_brace = True
            elif ch == "}" and seen_brace:
                depth -= 1
                if depth == 0:
                    idx += 1
                    break
            idx += 1
        pos = idx
    out.append(text[pos:])
    return "".join(out)


def _join_use_path(prefix: str, suffix: str) -> str:
    parts = [p for p in prefix.split("::") if p] if prefix else []
    suffix_parts = [p for p in suffix.split("::") if p] if suffix else []
    if suffix_parts and suffix_parts[-1] == "self" and (parts or len(suffix_parts) > 1):
        suffix_parts.pop()
    return "::".join([*parts, *suffix_parts])


def _split_top_level_commas(text: str) -> list[str]:
    items: list[str] = []
    depth = 0
    start = 0
    for idx, ch in enumerate(text):
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
        elif ch == "," and depth == 0:
            items.append(text[start:idx])
            start = idx + 1
    items.append(text[start:])
    return items


def _expand_use_tree(prefix: str, tree: str) -> list[str]:
    tree = tree.strip()
    if not tree:
        return []
    brace_open = tree.find("{")
    if brace_open != -1:
        brace_close = _find_matching(tree, brace_open, "{", "}")
        if brace_close == -1:
            return []
        head = tree[:brace_open].strip().rstrip(":").strip()
        next_prefix = _join_use_path(prefix, head) if head else prefix
        paths: list[str] = []
        for item in _split_top_level_commas(tree[brace_open + 1 : brace_close]):
            paths.extend(_expand_use_tree(next_prefix, item))
        return paths
    leaf = re.split(r"\bas\b", tree, maxsplit=1)[0].strip()
    if not leaf:
        return []
    full = _join_use_path(prefix, leaf)
    return [full] if full else []


def _expand_use_paths(masked_code: str) -> list[str]:
    """Flatten grouped Rust `use` declarations in masked code into full import paths."""
    paths: list[str] = []
    n = len(masked_code)
    for match in USE_STMT.finditer(masked_code):
        idx = match.end()
        depth = 0
        end = -1
        while idx < n:
            ch = masked_code[idx]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth < 0:
                    break
            elif ch == ";" and depth == 0:
                end = idx
                break
            idx += 1
        if end != -1:
            paths.extend(_expand_use_tree("", masked_code[match.end() : end]))
    return paths


def _is_test_rs(path: Path) -> bool:
    return (
        path.name == "tests.rs"
        or path.name.endswith("_test.rs")
        or "tests" in path.parts
        or "benches" in path.parts
        or any(part.endswith("_test") for part in path.parts)
    )


def check_impl_tree_budget(root: Path, max_blocks: int = 12) -> int:
    """Enforce at most 1 inherent `impl Tree` block per file and `max_blocks` across engine."""
    engine_src = root / "crates/engine/src"
    if not engine_src.exists():
        return 0
    total = 0
    for path in sorted(engine_src.rglob("*.rs")):
        if _is_test_rs(path):
            continue
        masked = _mask_non_code(_strip_cfg_test_blocks(path.read_text()))
        count = len(IMPL_TREE_BLOCK.findall(masked))
        if count > 1:
            raise SystemExit(
                f"{path.relative_to(root)} has {count} inherent `impl Tree` blocks (max 1 per file)"
            )
        total += count
    if total > max_blocks:
        raise SystemExit(
            f"crates/engine/src has {total} inherent `impl Tree` blocks (budget max {max_blocks})"
        )
    return total


def check_embedder_images_boundary(root: Path) -> None:
    """Keep `engine/src/host/images` decoupled from multi_window/watchdog/surface (and legacy host modules)."""
    images_src = root / "crates/engine/src/host/images"
    if not images_src.exists():
        return
    for path in sorted(images_src.rglob("*.rs")):
        if _is_test_rs(path):
            continue
        masked = _mask_non_code(_strip_cfg_test_blocks(path.read_text()))
        for use_path in _expand_use_paths(masked):
            if FORBIDDEN_IMAGES_USE.match(use_path):
                raise SystemExit(
                    f"{path.relative_to(root)} imports forbidden embedder path `{use_path}`; "
                    "keep `images/` decoupled via `ImageSink`"
                )
        if match := FORBIDDEN_IMAGES_REF.search(masked):
            raise SystemExit(
                f"{path.relative_to(root)} references forbidden embedder path `{match[0]}`; "
                "keep `images/` decoupled via `ImageSink`"
            )


def check_non_test_file_line_budget(
    root: Path,
    working_files: list[str],
    ceiling: int = 1500,
    baseline: dict[str, int] | None = None,
) -> list[tuple[int, str]]:
    """Enforce non-test `.rs` line ceiling with a strict, non-stale ratchet allowlist."""
    allowlist = MONOLITH_BASELINE_ALLOWLIST if baseline is None else baseline
    working_set = set(working_files)

    for rel, limit in sorted(allowlist.items()):
        file_path = root / rel
        if rel not in working_set or not file_path.is_file():
            raise SystemExit(
                f"stale MONOLITH_BASELINE_ALLOWLIST entry `{rel}` (file missing); remove it"
            )
        lines = len(_strip_cfg_test_blocks(file_path.read_text()).splitlines())
        if lines <= ceiling:
            raise SystemExit(
                f"stale MONOLITH_BASELINE_ALLOWLIST entry `{rel}` ({lines} <= {ceiling} lines); "
                "remove it"
            )

    sizes: list[tuple[int, str]] = []
    for rel in sorted(working_files):
        if not rel.endswith(".rs") or not rel.startswith(("crates/", "packages/")):
            continue
        rel_path = Path(rel)
        if _is_test_rs(rel_path):
            continue
        file_path = root / rel_path
        if not file_path.is_file():
            continue
        lines = len(_strip_cfg_test_blocks(file_path.read_text()).splitlines())
        sizes.append((lines, rel))
        if rel in allowlist:
            if lines > allowlist[rel]:
                raise SystemExit(
                    f"{rel} grew to {lines} non-test lines (allowlist baseline {allowlist[rel]})"
                )
        elif lines > ceiling:
            raise SystemExit(
                f"{rel} has {lines} non-test lines (exceeds ceiling {ceiling}; split module instead)"
            )
    sizes.sort(reverse=True)
    return sizes[:5]


def check_no_library_env_reads(root: Path) -> None:
    """Forbid `std::env::var`/`var_os` in non-test source of core library crates."""
    for rel_root in NO_ENV_LIBRARY_ROOTS:
        src_root = root / rel_root
        if not src_root.exists():
            continue
        for path in sorted(src_root.rglob("*.rs")):
            if path.name == "tests.rs" or path.name.endswith("_test.rs") or "tests" in path.parts:
                continue
            if rel_root == "crates/embedder/src":
                rel_parts = path.relative_to(src_root).parts
                if rel_parts and rel_parts[0] in EMBEDDER_PLATFORM_ENTRY_DIRS:
                    continue
            prod_source = _strip_cfg_test_blocks(path.read_text())
            code_only = "\n".join(line.split("//", 1)[0] for line in prod_source.splitlines())
            if match := ENV_VAR_READ.search(code_only):
                raise SystemExit(
                    f"{path.relative_to(root)} reads process environment via `{match[0].strip()}`; "
                    "inject explicit configuration from the host boundary instead"
                )


def check_engine_tree_boundaries(root: Path) -> None:
    """Keep engine contract/IR modules and raster/embedder hosts free of engine::tree coupling."""
    engine_src = root / "crates/engine/src"
    for module in (*ENGINE_CONTRACT_MODULES, "raster", "host"):
        mod_dir = engine_src / module
        if not mod_dir.exists():
            continue
        for path in sorted(mod_dir.rglob("*.rs")):
            if path.name == "tests.rs" or "tests" in path.parts:
                continue
            prod_source = _mask_non_code(_strip_cfg_test_blocks(path.read_text()))
            if match := ENGINE_INTERNAL_TREE_REF.search(prod_source):
                raise SystemExit(
                    f"{path.relative_to(root)} references `{match[0]}`; "
                    "keep engine contract/IR, raster, and host modules independent of `tree`"
                )

    embedder_src = root / "crates/embedder/src"
    if embedder_src.exists():
        for path in sorted(embedder_src.rglob("*.rs")):
            if path.name == "tests.rs" or "tests" in path.parts:
                continue
            prod_source = _mask_non_code(_strip_cfg_test_blocks(path.read_text()))
            if match := EXTERNAL_ENGINE_TREE_REF.search(prod_source):
                raise SystemExit(
                    f"{path.relative_to(root)} references `{match[0]}`; "
                    "keep impasto-embedder independent of engine::tree"
                )


def check_raster_architecture(raster_deps: set[str], root: Path = ROOT) -> None:
    """Check raster dependency, env-switch, single-path, and dynamic-threading invariants."""
    if forbidden := DISTANCE_FIELD_CRATES & raster_deps:
        raise SystemExit(f"raster reaches runtime distance-field generation: {sorted(forbidden)}")

    raster_src = root / "crates/engine/src/raster"
    if raster_src.exists():
        for path in sorted(raster_src.rglob("*.rs")):
            if path.name == "tests.rs" or "tests" in path.parts:
                continue
            if forbidden := set(RASTER_ENV.findall(path.read_text())) - RASTER_SWITCHES:
                raise SystemExit(
                    f"{path.relative_to(root)} adds raster environment switches: {sorted(forbidden)}"
                )

    check_raster_single_path(root)

    android_projects = (root / "examples").glob("*/android/app/build.gradle.kts")
    for path in [
        *(root / "crates/embedder").rglob("*.rs"),
        *(root / "crates/engine/src/host").rglob("*.rs"),
        *(root / "crates/embedder").rglob("*.gradle.kts"),
        *android_projects,
    ]:
        if match := STATIC_TOPOLOGY.search(path.read_text()):
            raise SystemExit(f"{path.relative_to(root)} reintroduces static thread placement: {match[0]}")


def check_workspace_lints_and_no_deny_warnings(
    root: Path,
    manifest_paths: list[Path],
    rs_files: list[Path],
) -> None:
    """Require workspace lint inheritance on manifests and ban #![deny(warnings)] in source."""
    for manifest_path in manifest_paths:
        data = tomllib.loads(manifest_path.read_text())
        lints = data.get("lints")
        if not isinstance(lints, dict) or lints.get("workspace") is not True:
            rel = manifest_path.relative_to(root) if manifest_path.is_relative_to(root) else manifest_path
            raise SystemExit(f"{rel} must inherit workspace lints via `[lints] workspace = true`")

    for rs_path in rs_files:
        if DENY_WARNINGS.search(rs_path.read_text()):
            rel = rs_path.relative_to(root) if rs_path.is_relative_to(root) else rs_path
            raise SystemExit(
                f"{rel} contains #![deny(warnings)]; enforce warnings in CI with `-D warnings` instead"
            )


def _iter_dep_tables(manifest_data: dict):
    for key in ("dependencies", "dev-dependencies", "build-dependencies"):
        if isinstance(manifest_data.get(key), dict):
            yield manifest_data[key]
    targets = manifest_data.get("target")
    if isinstance(targets, dict):
        for target_cfg in targets.values():
            if isinstance(target_cfg, dict):
                for key in ("dependencies", "dev-dependencies", "build-dependencies"):
                    if isinstance(target_cfg.get(key), dict):
                        yield target_cfg[key]


def discover_plugin_rust_projects(root: Path) -> list[tuple[Path, Path]]:
    """Return `(plugin_dir, entry_manifest)` for native Rust plugins."""
    packages_dir = root / "packages"
    if not packages_dir.is_dir():
        return []
    projects: list[tuple[Path, Path]] = []
    for plugin_dir in sorted(p for p in packages_dir.iterdir() if p.is_dir()):
        plugin_toml = plugin_dir / "plugin.toml"
        rust_rel = Path("rust")
        if plugin_toml.is_file():
            plugin_cfg = tomllib.loads(plugin_toml.read_text())
            rust_cfg = plugin_cfg.get("rust")
            if not isinstance(rust_cfg, dict):
                continue
            rust_rel = Path(rust_cfg.get("path", "rust"))
        entry_manifest = plugin_dir / rust_rel / "Cargo.toml"
        if entry_manifest.is_file():
            projects.append((plugin_dir, entry_manifest))
    return projects


def check_plugin_conventions(
    root: Path,
    workspace_crates: dict[Path, str],
) -> None:
    """Enforce impasto-<name> crate naming and registry = 'impasto' for cross-plugin deps."""
    resolved_crates = {path.resolve(): name for path, name in workspace_crates.items()}

    for plugin_dir, manifest in discover_plugin_rust_projects(root):
        resolved_manifest = manifest.resolve()
        if resolved_manifest not in resolved_crates:
            raise SystemExit(f"{manifest.relative_to(root)} is missing from the workspace")
        plugin_name = plugin_dir.name
        expected_name = f"impasto-{plugin_name}"
        data = tomllib.loads(manifest.read_text())
        actual_name = data.get("package", {}).get("name")
        if actual_name != expected_name:
            raise SystemExit(
                f"{manifest.relative_to(root)} crate name '{actual_name}' must be '{expected_name}'"
            )

        # The entry crate plus any sibling crates under the plugin's `rust/` root
        # (for example a vendored C/C++ `-sys` crate) share the registry convention.
        rust_root = manifest.parent.parent
        manifests_to_check = [manifest]
        for candidate in sorted(rust_root.glob("*/Cargo.toml")):
            if candidate.resolve() in resolved_crates and candidate.resolve() != resolved_manifest:
                manifests_to_check.append(candidate)

        for checked_manifest in manifests_to_check:
            member_data = tomllib.loads(checked_manifest.read_text())
            for table in _iter_dep_tables(member_data):
                for dep_name, dep_spec in table.items():
                    if not dep_name.startswith("impasto-"):
                        continue
                    uses_registry = isinstance(dep_spec, dict) and dep_spec.get("registry") == "impasto"
                    uses_workspace = isinstance(dep_spec, dict) and dep_spec.get("workspace") is True
                    if not (uses_registry or uses_workspace):
                        raise SystemExit(
                            f"{checked_manifest.relative_to(root)} dependency '{dep_name}' must use "
                            '`workspace = true` or `registry = "impasto"`'
                        )


def check_bundled_plugins_complete(root: Path) -> None:
    """Ensure every first-party plugin that registers a JS module is wired into impasto-dev-host."""
    bundled_manifest = root / "crates/dev-host/Cargo.toml"
    bundled_lib = root / "crates/dev-host/src/lib.rs"
    if not bundled_manifest.is_file() or not bundled_lib.is_file():
        return

    bundled_deps = set(tomllib.loads(bundled_manifest.read_text()).get("dependencies", {}).keys())
    bundled_src = bundled_lib.read_text()

    expected: set[str] = set()
    for plugin_dir, manifest in discover_plugin_rust_projects(root):
        src_dir = manifest.parent / "src"
        if not src_dir.is_dir():
            continue
        registers_module = any(
            "registrar.add" in rs.read_text() or "impl ImpastoPlugin" in rs.read_text()
            for rs in src_dir.rglob("*.rs")
        )
        if not registers_module:
            continue
        crate_name = tomllib.loads(manifest.read_text()).get("package", {}).get("name")
        if crate_name:
            expected.add(crate_name)

    missing_deps = sorted(expected - bundled_deps)
    if missing_deps:
        raise SystemExit(
            "crates/dev-host/Cargo.toml is missing first-party plugins: "
            f"{missing_deps}"
        )

    missing_registrations = sorted(
        name for name in expected if f"{name.replace('-', '_')}::register(registrar)" not in bundled_src
    )
    if missing_registrations:
        raise SystemExit(
            "crates/dev-host/src/lib.rs is missing `::register(registrar)` calls for: "
            f"{missing_registrations}"
        )


def check_repo_hygiene(root: Path, tracked_files: list[str]) -> None:
    """Reject tracked third_party/, generated .impasto/ artifacts, and absolute path deps."""
    for rel_str in tracked_files:
        parts = Path(rel_str).parts
        if parts and parts[0] == "third_party":
            raise SystemExit(f"third_party/ must remain untracked: {rel_str}")
        if ".impasto" in parts:
            raise SystemExit(f"generated .impasto/ output must remain untracked: {rel_str}")
        if Path(rel_str).name == "Cargo.toml":
            cargo_path = root / rel_str
            if not cargo_path.is_file():
                continue
            for lineno, line in enumerate(cargo_path.read_text().splitlines(), 1):
                code = line.split("#", 1)[0]
                if ABS_PATH_DEP.search(code):
                    raise SystemExit(
                        f"{rel_str}:{lineno} contains an absolute local path dependency; use relative or registry paths"
                    )


SHELL_PARENTS = ("packages", "examples")


def check_no_directory_shells(root: Path, working_files: list[str]) -> None:
    """Reject package or example directories containing only ignored artifacts."""
    source_dirs = {Path(f).parts[:2] for f in working_files}
    for parent in SHELL_PARENTS:
        parent_dir = root / parent
        if not parent_dir.is_dir():
            continue
        for child in sorted(p for p in parent_dir.iterdir() if p.is_dir() and not p.name.startswith(".")):
            if (parent, child.name) not in source_dirs:
                raise SystemExit(
                    f"{parent}/{child.name} has no source files; remove the leftover directory"
                )


def check_generated_paths_exist(root: Path) -> None:
    """Find stale package aliases in ignored configs produced by impasto sync."""
    packages = (root / "packages").resolve()
    configs = sorted(
        {
            *root.glob("examples/*/.impasto/tsconfig.generated.json"),
            *root.glob("examples/*/.impasto/types/*/tsconfig.target.json"),
        }
    )
    for config in configs:
        paths = json.loads(config.read_text()).get("compilerOptions", {}).get("paths", {})
        for targets in paths.values():
            for target in targets:
                path = (config.parent / target).resolve()
                if path.is_relative_to(packages):
                    name = path.relative_to(packages).parts
                    if name and not (packages / name[0]).is_dir():
                        raise SystemExit(
                            f"{config.relative_to(root)} references missing packages/{name[0]}; "
                            "rerun `impasto sync`"
                        )


MANIFEST_SCAN_ROOTS = ("packages", "examples", "crates/cli/templates")
JS_SOURCE_SUFFIXES = {".ts", ".tsx", ".js", ".jsx", ".mts", ".cts", ".mjs", ".cjs"}
JS_SKIP_PARTS = {".impasto", "dist", "node_modules", "target", "build"}
JS_COMMENT_OR_STRING = re.compile(
    r"//[^\n]*|/\*[\s\S]*?\*/|\"(?:\\.|[^\"\\])*\"|'(?:\\.|[^'\\])*'"
)
ROOT_IMPASTO_NAMED_IMPORT = re.compile(
    r"\bimport\s+(?!type\s)\{([^}]*)\}\s*from\s*[\"']impasto[\"']"
)
SPLIT_IMPASTO_EXPORTS: dict[str, str] = {
    "animate": "impasto/motion",
    "motionValue": "impasto/motion",
    "add": "impasto/motion",
    "sub": "impasto/motion",
    "mul": "impasto/motion",
    "div": "impasto/motion",
    "mod": "impasto/motion",
    "interpolate": "impasto/motion",
    "diffClamp": "impasto/motion",
    "bindMotion": "impasto/motion",
    "bindScroll": "impasto/motion",
    "timing": "impasto/motion",
    "spring": "impasto/motion",
    "decay": "impasto/motion",
    "keyframes": "impasto/motion",
    "delay": "impasto/motion",
    "sequence": "impasto/motion",
    "parallel": "impasto/motion",
    "stagger": "impasto/motion",
    "loop": "impasto/motion",
    "play": "impasto/motion",
    "createMotion": "impasto/motion",
    "subtract": "impasto/motion (renamed to sub)",
    "multiply": "impasto/motion (renamed to mul)",
    "divide": "impasto/motion (renamed to div)",
    "modulo": "impasto/motion (renamed to mod)",
    "stopAnimation": "impasto/motion (use animate(...).stop())",
    "Path2D": "impasto/canvas",
    "createOffscreenCanvas": "impasto/canvas",
    "invalidateCanvas": "impasto/canvas",
    "registerShaderProgram": "impasto/canvas",
    "debug": "impasto/debug",
}


def _strip_js_comments(text: str) -> str:
    def replace(match: re.Match[str]) -> str:
        token = match.group(0)
        if token.startswith(("//", "/*")):
            return "\n" * token.count("\n")
        return token

    return JS_COMMENT_OR_STRING.sub(replace, text)


def check_no_builtin_plugin_deps(root: Path, working_files: list[str]) -> None:
    """Reject removed `"builtin"` plugin dependencies in app/plugin manifests."""
    violations: list[str] = []
    for rel in sorted(working_files):
        path = Path(rel)
        if path.name not in {"app.toml", "plugin.toml"}:
            continue
        if not rel.startswith(tuple(f"{p}/" for p in MANIFEST_SCAN_ROOTS)):
            continue
        if ".impasto" in path.parts:
            continue
        manifest = root / path
        if not manifest.is_file():
            continue
        data = tomllib.loads(manifest.read_text())
        deps = data.get("dependencies")
        if not isinstance(deps, dict):
            continue
        for dep_name, spec in sorted(deps.items()):
            if spec == "builtin":
                violations.append(
                    f'{rel}: dependency `{dep_name} = "builtin"` is removed; '
                    'use `{ path = "..." }` or `{ git = "...", tag = "..." }`'
                )
    if violations:
        raise SystemExit(
            'Removed `"builtin"` plugin dependency detected:\n'
            + "\n".join(f"  - {item}" for item in violations)
        )


def check_no_legacy_root_impasto_imports(root: Path, working_files: list[str]) -> None:
    """Reject value imports of split motion/canvas/debug exports from root `"impasto"`."""
    violations: list[str] = []
    for rel in sorted(working_files):
        path = Path(rel)
        if path.suffix not in JS_SOURCE_SUFFIXES:
            continue
        if not rel.startswith(tuple(f"{p}/" for p in MANIFEST_SCAN_ROOTS)):
            continue
        if JS_SKIP_PARTS & set(path.parts):
            continue
        source = root / path
        if not source.is_file():
            continue
        stripped = _strip_js_comments(source.read_text(errors="ignore"))
        for match in ROOT_IMPASTO_NAMED_IMPORT.finditer(stripped):
            line = stripped.count("\n", 0, match.start()) + 1
            for raw_spec in match.group(1).split(","):
                spec = raw_spec.strip()
                if not spec or spec.startswith("type "):
                    continue
                ident = spec.split()[0]
                if target := SPLIT_IMPASTO_EXPORTS.get(ident):
                    violations.append(
                        f'{rel}:{line}: `{ident}` must be imported from `{target}`, not `"impasto"`'
                    )
    if violations:
        raise SystemExit(
            'Legacy root `"impasto"` import detected:\n'
            + "\n".join(f"  - {item}" for item in violations)
        )


def check_vsync_token_api(root: Path) -> None:
    """Ensure trait Vsync exposes only token-validated cancellation (no untokened fn cancel)."""
    lib_rs = root / "crates/embedder/src/vsync.rs"
    text = lib_rs.read_text()
    marker = "pub trait Vsync"
    start = text.find(marker)
    if start == -1:
        raise SystemExit("crates/embedder/src/vsync.rs missing `pub trait Vsync`")
    brace_start = text.find("{", start)
    depth = 0
    end = brace_start
    for idx in range(brace_start, len(text)):
        ch = text[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                end = idx + 1
                break
    trait_block = text[start:end]
    for match in re.finditer(r"fn\s+(cancel\w*)\s*\(([^)]*)\)", trait_block):
        fn_name, params = match.group(1), match.group(2)
        if fn_name == "cancel" or "FrameToken" not in params:
            raise SystemExit(
                f"trait Vsync in crates/embedder/src/vsync.rs adds untokened `{fn_name}`; "
                "require `FrameToken` (e.g. `cancel_if_token(token: FrameToken)`)"
            )


def _should_check_markdown(rel_path: str) -> bool:
    if not rel_path.endswith(".md"):
        return False
    if not rel_path.startswith(".agents/"):
        return True
    return rel_path.startswith(".agents/skills/verify-")


def check_markdown_links(root: Path, tracked_files: list[str]) -> None:
    """Verify relative markdown links resolve to existing files in repo docs and kept skills."""
    for rel_str in tracked_files:
        if not _should_check_markdown(rel_str):
            continue
        md_path = root / rel_str
        text = FENCED_CODE.sub("", md_path.read_text(errors="ignore"))
        text = INLINE_CODE.sub("", text)
        for match in MD_LINK.finditer(text):
            raw = match.group(1).strip()
            if raw.startswith("<") and ">" in raw:
                raw = raw[1 : raw.index(">")].strip()
            else:
                raw = raw.split()[0]
            if raw.startswith(("http://", "https://", "mailto:", "#")) or not raw:
                continue
            target_part = raw.split("#", 1)[0]
            if not target_part:
                continue
            resolved = (md_path.parent / target_part).resolve()
            if not resolved.exists():
                raise SystemExit(f"{rel_str} has broken relative markdown link: {raw}")


TLA_CFG_SECTIONS = {
    "SPECIFICATION",
    "INIT",
    "NEXT",
    "CONSTANT",
    "CONSTANTS",
    "INVARIANT",
    "INVARIANTS",
    "PROPERTY",
    "PROPERTIES",
    "SYMMETRY",
    "CONSTRAINT",
    "CONSTRAINTS",
    "ACTION_CONSTRAINT",
    "ACTION_CONSTRAINTS",
    "VIEW",
    "ALIAS",
    "CHECK_DEADLOCK",
}


def check_vsync_tla_spec_integrity(root: Path) -> None:
    """Verify TLA+ config invariants match VsyncOwnership.tla definitions and skill code paths."""
    spec_dir = root / "tools/vsync-ownership"
    tla_path = spec_dir / "VsyncOwnership.tla"
    cfg_path = spec_dir / "VsyncOwnership.cfg"
    check_sh = spec_dir / "check.sh"
    for req in (tla_path, cfg_path, check_sh):
        if not req.exists():
            raise SystemExit(f"missing vsync TLA+ verification artifact: {req.relative_to(root)}")
    if not os.access(check_sh, os.X_OK):
        raise SystemExit(f"{check_sh.relative_to(root)} must be executable")

    tla_text = tla_path.read_text()
    for required_var in ("schedArmed", "schedPending"):
        if not re.search(rf"\b{required_var}\b", tla_text):
            raise SystemExit(
                f"{tla_path.relative_to(root)} missing required scheduler variable `{required_var}`"
            )

    declared_checks: list[str] = []
    mode: str | None = None
    for raw_line in cfg_path.read_text().splitlines():
        line = raw_line.split(r"\*", 1)[0].strip()
        if not line or line.startswith("(*"):
            continue
        tokens = line.split()
        head = tokens[0]
        if head in TLA_CFG_SECTIONS:
            if head in ("INVARIANT", "INVARIANTS", "PROPERTY", "PROPERTIES"):
                mode = "checks"
                declared_checks.extend(tokens[1:])
            else:
                mode = None
            continue
        if mode == "checks":
            declared_checks.extend(tokens)

    if not declared_checks:
        raise SystemExit(f"{cfg_path.relative_to(root)} declares no INVARIANT or PROPERTY entries")

    for name in declared_checks:
        if not re.search(rf"^{re.escape(name)}\s*(?:\([^)]*\))?\s*==", tla_text, re.M):
            raise SystemExit(
                f"{cfg_path.relative_to(root)} declares `{name}` which is not defined in {tla_path.relative_to(root)}"
            )

    skill_path = root / ".agents/skills/verify-vsync-ownership/SKILL.md"
    if skill_path.exists():
        for match in re.finditer(r"`(crates/[^`\s]+\.rs)`", skill_path.read_text()):
            code_rel = match.group(1)
            if not (root / code_rel).exists():
                raise SystemExit(
                    f"{skill_path.relative_to(root)} cites missing covered file: {code_rel}"
                )


TEST_FILE_LINE_RATCHET: dict[str, int] = {
    "crates/javascript/src/reactive/tests.rs": 5527,
    "crates/engine/src/style/tailwind/tests.rs": 2708,
    "crates/javascript/tests/reactive_gc.rs": 2554,
    "crates/engine/src/raster/tests/phase2_partial.rs": 2195,
}

THREAD_LOCAL_BASELINE_ALLOWLIST: dict[str, int] = {
    "crates/cli/src/project/toolchain.rs": 1,
    "crates/engine/src/host/diagnostics/system_trace.rs": 1,
    "crates/engine/src/host/diagnostics/timeline.rs": 1,
    "crates/embedder/src/task_runner.rs": 1,
    "crates/embedder/src/macos/app/power.rs": 1,
    "crates/embedder/src/macos/vsync.rs": 1,
    "crates/javascript/src/runtime/quickjs/ffi_counters.rs": 1,
    "crates/javascript/src/runtime/quickjs/opaque.rs": 1,
    "crates/cli/src/testing/mod.rs": 1,
}

RUST_FN_HEADER = re.compile(
    r"(?:^|\n)[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?(?:default[ \t]+)?(?:const[ \t]+)?(?:async[ \t]+)?(?:unsafe[ \t]+)?(?:extern[ \t]+(?:\"[^\"]*\"[ \t]+)?)?fn[ \t]+([A-Za-z_][A-Za-z0-9_]*)\b"
)
THREAD_LOCAL_MACRO = re.compile(r"\bthread_local!")
RUST_CODE_TOKEN = re.compile(
    r"r#[A-Za-z_][A-Za-z0-9_]*|'(?:r#)?[A-Za-z_][A-Za-z0-9_]*|[0-9][A-Za-z0-9_.]*|[A-Za-z_][A-Za-z0-9_]*|::|->|=>|[:;=<>()\[\]{},&*+?!.|]|\S"
)
_OPEN_TO_CLOSE = {"(": ")", "[": "]", "{": "}", "<": ">"}
_CLOSE_DELIMS = set(_OPEN_TO_CLOSE.values())
_PATH_MAP_NAMES = {"HashMap", "BTreeMap", "FxHashMap", "IndexMap"}
_MAX_TYPE_ALIAS_DEPTH = 64
_MAX_TYPE_ALIAS_STEPS = 4096


def _is_test_rs_file(rel: str) -> bool:
    parts = Path(rel).parts
    return (
        "tests" in parts
        or rel.endswith("_test.rs")
        or rel.endswith("/tests.rs")
        or rel.endswith("\\tests.rs")
    )


def _scan_fn_line_counts(text: str) -> list[tuple[int, str, int]]:
    """Return `(body_lines, fn_name, start_line)` for each `fn` body in `text`."""
    masked = _mask_non_code(text)
    results: list[tuple[int, str, int]] = []
    n = len(masked)
    for match in RUST_FN_HEADER.finditer(masked):
        fn_name = match.group(1)
        idx = match.end()
        paren_depth = 0
        angle_depth = 0
        body_open = -1
        while idx < n:
            ch = masked[idx]
            if ch == "(":
                paren_depth += 1
            elif ch == ")" and paren_depth > 0:
                paren_depth -= 1
            elif ch == "<" and paren_depth == 0:
                angle_depth += 1
            elif ch == ">" and paren_depth == 0 and angle_depth > 0:
                angle_depth -= 1
            elif ch == ";" and paren_depth == 0 and angle_depth == 0:
                break
            elif ch == "{" and paren_depth == 0 and angle_depth == 0:
                body_open = idx
                break
            idx += 1
        if body_open == -1:
            continue
        body_close = _find_matching(masked, body_open, "{", "}")
        if body_close == -1:
            continue
        start_line = text.count("\n", 0, match.start(1)) + 1
        end_line = text.count("\n", 0, body_close) + 1
        line_count = end_line - start_line + 1
        results.append((line_count, fn_name, start_line))
    return results


def check_function_line_budgets(
    root: Path,
    working_files: list[str],
    prod_fn_warn_ceiling: int = 150,
    test_file_ceiling: int = 2000,
    test_file_ratchet: dict[str, int] | None = None,
) -> list[tuple[int, str, str, int]]:
    """Warn on production functions over `prod_fn_warn_ceiling` and enforce test file line ceilings."""
    ratchet = TEST_FILE_LINE_RATCHET if test_file_ratchet is None else test_file_ratchet
    warnings: list[tuple[int, str, str, int]] = []
    test_violations: list[str] = []
    seen_ratchet: set[str] = set()

    for rel in sorted(working_files):
        if not rel.endswith(".rs") or not rel.startswith(("crates/", "packages/")):
            continue
        path = root / rel
        if not path.is_file():
            continue
        text = path.read_text(errors="ignore")
        if _is_test_rs_file(rel):
            line_count = len(text.splitlines())
            if rel in ratchet:
                seen_ratchet.add(rel)
                allowed = ratchet[rel]
                if line_count > allowed:
                    test_violations.append(
                        f"{rel}: {line_count} lines exceeds frozen test ratchet ceiling {allowed}"
                    )
            elif line_count > test_file_ceiling:
                test_violations.append(
                    f"{rel}: {line_count} lines exceeds test file ceiling {test_file_ceiling}"
                )
        else:
            stripped = _strip_cfg_test_blocks(text)
            for fn_lines, fn_name, start_line in _scan_fn_line_counts(stripped):
                if fn_lines > prod_fn_warn_ceiling:
                    warnings.append((fn_lines, rel, fn_name, start_line))

    for stale in sorted(set(ratchet) - seen_ratchet):
        test_violations.append(
            f"stale TEST_FILE_LINE_RATCHET entry (file missing or moved): {stale}"
        )

    if test_violations:
        raise SystemExit(
            "Test file line budget violated:\n"
            + "\n".join(f"  - {item}" for item in test_violations)
        )

    warnings.sort(reverse=True)
    return warnings


def check_no_new_thread_locals(
    root: Path,
    working_files: list[str],
    allowlist: dict[str, int] | None = None,
) -> None:
    """Enforce exact ratchet counts for production `thread_local!` declarations."""
    expected = THREAD_LOCAL_BASELINE_ALLOWLIST if allowlist is None else allowlist
    observed: dict[str, int] = {}

    for rel in sorted(working_files):
        if not rel.endswith(".rs") or not rel.startswith(("crates/", "packages/")):
            continue
        if _is_test_rs_file(rel):
            continue
        path = root / rel
        if not path.is_file():
            continue
        stripped = _strip_cfg_test_blocks(path.read_text(errors="ignore"))
        masked = _mask_non_code(stripped)
        count = len(THREAD_LOCAL_MACRO.findall(masked))
        if count > 0:
            observed[rel] = count

    violations: list[str] = []
    for rel, count in sorted(observed.items()):
        allowed = expected.get(rel, 0)
        if count > allowed:
            violations.append(
                f"{rel}: found {count} production `thread_local!` declaration(s), allowed {allowed}"
            )
    for rel, allowed in sorted(expected.items()):
        actual = observed.get(rel, 0)
        if actual < allowed:
            violations.append(
                f"stale THREAD_LOCAL_BASELINE_ALLOWLIST entry for {rel}: allowed {allowed}, found {actual} (tighten allowlist)"
            )

    if violations:
        raise SystemExit(
            "Production thread_local! ratchet violated:\n"
            + "\n".join(f"  - {item}" for item in violations)
        )


_RustToken = tuple[str, str, int]


def _tokenize_rust_code(masked: str) -> list[_RustToken]:
    """Tokenize masked Rust source (comments and literals already spaced out)."""
    tokens: list[_RustToken] = []
    for match in RUST_CODE_TOKEN.finditer(masked):
        text = match.group(0)
        start = match.start()
        if text.startswith("'") and len(text) > 1:
            kind = "LIFETIME"
        elif text.startswith("r#") or text[0].isalpha() or text[0] == "_":
            kind = "IDENT"
        elif text[0].isdigit():
            kind = "NUMBER"
        elif text in ("::", "->", "=>") or (len(text) == 1 and text in ":;=<>()[]{},&*+?!.|"):
            kind = "PUNCT"
        else:
            kind = "OTHER"
        tokens.append((kind, text, start))
    return tokens


def _parse_balanced_type(
    tokens: list[_RustToken],
    start: int,
    terminators: set[str],
) -> tuple[list[_RustToken], int] | None:
    """Slice a balanced type expression ending at a top-level token in `terminators`."""
    stack: list[str] = []
    n = len(tokens)
    idx = start
    while idx < n:
        kind, val, _ = tokens[idx]
        if kind == "PUNCT":
            if val in terminators and not stack:
                return (tokens[start:idx], idx) if idx > start else None
            if val == ";" and all(ch == "<" for ch in stack):
                # Semicolon before closing `<` means an unclosed generic; let rustc diagnose it.
                return None
            if val in _OPEN_TO_CLOSE:
                stack.append(val)
            elif val in _CLOSE_DELIMS:
                if not stack or _OPEN_TO_CLOSE[stack[-1]] != val:
                    return None
                stack.pop()
        idx += 1
    return None


def _normalize_ident(name: str) -> str:
    """Strip Rust's raw-identifier prefix (`r#`) for path and alias comparisons."""
    return name[2:] if name.startswith("r#") else name


def _parse_generic_params(
    tokens: list[_RustToken],
    idx: int,
) -> tuple[list[str], int] | None:
    """Parse `<A, B, ...>` parameter names starting at `<`, returning `(names, next_idx)`."""
    if idx >= len(tokens) or tokens[idx][1] != "<":
        return None
    inner = _find_matching_token(tokens, idx, "<", ">")
    if inner == -1:
        return None
    params: list[str] = []
    for part in _split_token_args(tokens[idx + 1 : inner]):
        if not part:
            continue
        if part[0][0] == "IDENT":
            params.append(_normalize_ident(part[0][1]))
    return params, inner + 1


def _find_matching_token(tokens: list[_RustToken], open_idx: int, open_tok: str, close_tok: str) -> int:
    depth = 0
    for idx in range(open_idx, len(tokens)):
        val = tokens[idx][1]
        if val == open_tok:
            depth += 1
        elif val == close_tok:
            depth -= 1
            if depth == 0:
                return idx
    return -1


def _split_token_args(tokens: list[_RustToken]) -> list[list[_RustToken]]:
    args: list[list[_RustToken]] = []
    stack: list[str] = []
    start = 0
    for idx, (kind, val, _) in enumerate(tokens):
        if kind == "PUNCT":
            if val in _OPEN_TO_CLOSE:
                stack.append(val)
            elif val in _CLOSE_DELIMS and stack and _OPEN_TO_CLOSE[stack[-1]] == val:
                stack.pop()
            elif val == "," and not stack:
                args.append(tokens[start:idx])
                start = idx + 1
    if start < len(tokens) or args:
        args.append(tokens[start:])
    return args


def _read_token_path(tokens: list[_RustToken], start: int) -> tuple[list[str], int] | None:
    """Read an optional leading `::` followed by `IDENT (:: IDENT)*` (normalized)."""
    idx = start
    n = len(tokens)
    if idx < n and tokens[idx][0] == "PUNCT" and tokens[idx][1] == "::":
        idx += 1
    if idx >= n or tokens[idx][0] != "IDENT":
        return None
    segments = [_normalize_ident(tokens[idx][1])]
    idx += 1
    while (
        idx + 1 < n
        and tokens[idx][0] == "PUNCT"
        and tokens[idx][1] == "::"
        and tokens[idx + 1][0] == "IDENT"
    ):
        segments.append(_normalize_ident(tokens[idx + 1][1]))
        idx += 2
    return segments, idx


class _ScopeTables:
    def __init__(
        self,
        aliases_by_scope: dict[int, dict[str, tuple[list[str], list[_RustToken]]]],
        use_aliases_by_scope: dict[int, dict[str, list[str]]],
        parents: dict[int, int | None],
        scope_is_module: dict[int, bool],
        child_modules: dict[tuple[int, str], int],
    ):
        self.aliases_by_scope = aliases_by_scope
        self.use_aliases_by_scope = use_aliases_by_scope
        self.parents = parents
        self.scope_is_module = scope_is_module
        self.child_modules = child_modules


def _current_module_scope(scope_id: int, tables: _ScopeTables) -> int:
    cur: int | None = scope_id
    while cur is not None:
        if tables.scope_is_module.get(cur, False):
            return cur
        cur = tables.parents.get(cur)
    return 0


class _AliasExpansionLimitExceeded(Exception):
    def __init__(self, reason: str, type_name: str):
        super().__init__(reason)
        self.reason = reason
        self.type_name = type_name


class _AliasExpansionBudget:
    def __init__(
        self,
        max_depth: int = _MAX_TYPE_ALIAS_DEPTH,
        max_steps: int = _MAX_TYPE_ALIAS_STEPS,
    ):
        self.max_depth = max_depth
        self.max_steps = max_steps
        self.steps = 0

    def enter(self, depth: int, type_name: str) -> None:
        self.steps += 1
        if depth > self.max_depth:
            raise _AliasExpansionLimitExceeded(
                f"exceeded type/alias expansion depth limit ({self.max_depth})",
                type_name,
            )
        if self.steps > self.max_steps:
            raise _AliasExpansionLimitExceeded(
                f"exceeded type/alias expansion step limit ({self.max_steps})",
                type_name,
            )


def _parse_use_tree(
    tokens: list[_RustToken],
    prefix: list[str],
    out: dict[str, list[str]],
    depth: int = 0,
) -> None:
    if depth > _MAX_TYPE_ALIAS_DEPTH:
        name = prefix[-1] if prefix else "use"
        raise _AliasExpansionLimitExceeded(
            f"exceeded use-tree nesting depth limit ({_MAX_TYPE_ALIAS_DEPTH})",
            name,
        )
    if not tokens:
        return
    idx = 0
    n = len(tokens)
    if not prefix and tokens[0][0] == "PUNCT" and tokens[0][1] == "::":
        idx += 1
    if idx < n and tokens[idx][0] == "PUNCT" and tokens[idx][1] == "{":
        close = _find_matching_token(tokens, idx, "{", "}")
        if close != -1:
            for item in _split_token_args(tokens[idx + 1 : close]):
                _parse_use_tree(item, prefix, out, depth + 1)
        return
    if idx >= n or tokens[idx][0] != "IDENT":
        return
    segments = [_normalize_ident(tokens[idx][1])]
    idx += 1
    while idx + 1 < n and tokens[idx][0] == "PUNCT" and tokens[idx][1] == "::":
        nxt_kind, nxt_val, _ = tokens[idx + 1]
        if nxt_kind == "PUNCT" and nxt_val == "{":
            close = _find_matching_token(tokens, idx + 1, "{", "}")
            if close != -1:
                next_prefix = prefix + segments
                for item in _split_token_args(tokens[idx + 2 : close]):
                    _parse_use_tree(item, next_prefix, out, depth + 1)
            return
        if nxt_kind == "PUNCT" and nxt_val == "*":
            return
        if nxt_kind == "IDENT":
            segments.append(_normalize_ident(nxt_val))
            idx += 2
            continue
        break
    if (
        idx + 1 < n
        and tokens[idx][0] == "IDENT"
        and tokens[idx][1] == "as"
        and tokens[idx + 1][0] == "IDENT"
    ):
        alias = _normalize_ident(tokens[idx + 1][1])
        if alias != "_":
            target = prefix if (segments == ["self"] and prefix) else prefix + segments
            if target and not (len(target) == 1 and target[0] == alias):
                out[alias] = target


def _lookup_nearest_name(
    name: str,
    scope_id: int,
    tables: _ScopeTables,
) -> tuple[str, int, object] | None:
    cur: int | None = scope_id
    while cur is not None:
        type_entry = tables.aliases_by_scope.get(cur, {}).get(name)
        if type_entry is not None:
            return "type", cur, type_entry
        use_entry = tables.use_aliases_by_scope.get(cur, {}).get(name)
        if use_entry is not None:
            return "use", cur, use_entry
        cur = tables.parents.get(cur)
    return None


def _lookup_self_target(
    segments: list[str],
    scope_id: int,
    tables: _ScopeTables,
    budget: _AliasExpansionBudget,
    depth: int,
) -> tuple[str, int, object, str] | None:
    """Resolve a `self::...` path strictly inside the current module scope."""
    if len(segments) < 2 or segments[0] != "self":
        return None
    cur_mod = _current_module_scope(scope_id, tables)
    idx = 1
    while idx < len(segments) - 1:
        seg = segments[idx]
        child = tables.child_modules.get((cur_mod, seg))
        if child is not None:
            budget.enter(depth + 1, seg)
            cur_mod = child
            idx += 1
            continue
        use_entry = tables.use_aliases_by_scope.get(cur_mod, {}).get(seg)
        if use_entry is not None:
            return "use", cur_mod, use_entry + segments[idx + 1 :], seg
        return None
    leaf = segments[-1]
    type_entry = tables.aliases_by_scope.get(cur_mod, {}).get(leaf)
    if type_entry is not None:
        return "type", cur_mod, type_entry, leaf
    use_entry = tables.use_aliases_by_scope.get(cur_mod, {}).get(leaf)
    if use_entry is not None:
        return "use", cur_mod, use_entry, leaf
    return None


def _lookup_use_alias(
    name: str,
    scope_id: int,
    tables: _ScopeTables,
) -> tuple[int, list[str]] | None:
    cur: int | None = scope_id
    while cur is not None:
        entry = tables.use_aliases_by_scope.get(cur, {}).get(name)
        if entry is not None:
            return cur, entry
        cur = tables.parents.get(cur)
    return None


def _resolve_use_path(
    segments: list[str],
    scope_id: int,
    tables: _ScopeTables,
    budget: _AliasExpansionBudget,
    depth: int,
    seen_use: frozenset[tuple[int, str]] = frozenset(),
) -> list[str]:
    cur_segments = segments
    cur_scope = scope_id
    cur_depth = depth
    cur_seen = seen_use
    while cur_segments:
        head = cur_segments[0]
        if head == "self" and len(cur_segments) >= 2:
            self_hit = _lookup_self_target(cur_segments, cur_scope, tables, budget, cur_depth)
            if self_hit is None or self_hit[0] != "use":
                break
            _kind, def_scope, target, key_name = self_hit
            key = (def_scope, key_name)
            if key in cur_seen:
                break
            budget.enter(cur_depth + 1, key_name)
            cur_seen = cur_seen | {key}
            cur_segments = list(target)  # type: ignore[arg-type]
            cur_scope = def_scope
            cur_depth += 1
            continue
        found = _lookup_use_alias(head, cur_scope, tables)
        if found is None:
            break
        def_scope, target = found
        key = (def_scope, head)
        if key in cur_seen:
            break
        budget.enter(cur_depth + 1, head)
        cur_seen = cur_seen | {key}
        cur_segments = target + cur_segments[1:]
        cur_scope = def_scope
        cur_depth += 1
    return cur_segments


def _unwrap_pathbuf_wrappers(
    tokens: list[_RustToken],
    budget: _AliasExpansionBudget,
    depth: int,
) -> tuple[list[_RustToken], int]:
    cur = tokens
    cur_depth = depth
    while cur:
        if (
            len(cur) >= 2
            and cur[0][1] == "("
            and _find_matching_token(cur, 0, "(", ")") == len(cur) - 1
        ):
            cur_depth += 1
            budget.enter(cur_depth, "(")
            cur = cur[1:-1]
            continue
        kind, val, _ = cur[0]
        if (kind == "PUNCT" and val == "&") or kind == "LIFETIME" or (kind == "IDENT" and val == "mut"):
            cur_depth += 1
            budget.enter(cur_depth, val)
            cur = cur[1:]
            continue
        break
    return cur, cur_depth


def _skip_fn_return_type(tokens: list[_RustToken], start: int) -> int:
    """Advance past a `fn(...) -> Ret` return type until a top-level boundary token."""
    stack: list[str] = []
    idx = start
    n = len(tokens)
    while idx < n:
        kind, val, _ = tokens[idx]
        if kind == "PUNCT":
            if not stack and (val in {",", ";", "=", "+"} or val in _CLOSE_DELIMS):
                return idx
            if val in _OPEN_TO_CLOSE:
                stack.append(val)
            elif val in _CLOSE_DELIMS and stack and _OPEN_TO_CLOSE[stack[-1]] == val:
                stack.pop()
        idx += 1
    return n


def _skip_fn_pointer(tokens: list[_RustToken], idx: int) -> int:
    """Advance past a `fn<...>(...) [-> Ret]` pointer type starting at `fn`."""
    n = len(tokens)
    look = idx + 1
    if look < n and tokens[look][1] == "<":
        close = _find_matching_token(tokens, look, "<", ">")
        look = close + 1 if close != -1 else n
    if look < n and tokens[look][1] == "(":
        close = _find_matching_token(tokens, look, "(", ")")
        if close == -1:
            return n
        look = close + 1
        if look < n and tokens[look][1] == "->":
            return _skip_fn_return_type(tokens, look + 1)
        return look
    return idx + 1


def _lookup_path_target(
    segments: list[str],
    scope_id: int,
    tables: _ScopeTables,
    budget: _AliasExpansionBudget,
    depth: int,
) -> tuple[str, int, object, str] | None:
    if len(segments) == 1:
        found = _lookup_nearest_name(segments[0], scope_id, tables)
        if found is None:
            return None
        return found[0], found[1], found[2], segments[0]
    if segments[0] == "self":
        return _lookup_self_target(segments, scope_id, tables, budget, depth)
    return None


def _is_pathbuf_type(
    tokens: list[_RustToken],
    scope_id: int,
    tables: _ScopeTables,
    visiting: frozenset[tuple[int, str]],
    bindings: dict[str, tuple[list[_RustToken], int, dict[str, tuple]]],
    budget: _AliasExpansionBudget,
    depth: int,
) -> bool:
    unwrapped, cur_depth = _unwrap_pathbuf_wrappers(tokens, budget, depth)
    parsed = _read_token_path(unwrapped, 0)
    if parsed is None:
        return False
    segments, end_idx = parsed
    if end_idx != len(unwrapped):
        return False
    if len(segments) == 1 and segments[0] in bindings:
        bound_tokens, bound_scope, bound_bindings = bindings[segments[0]]
        budget.enter(cur_depth + 1, segments[0])
        return _is_pathbuf_type(
            bound_tokens,
            bound_scope,
            tables,
            visiting,
            bound_bindings,
            budget,
            cur_depth + 1,
        )
    if segments[-1] == "PathBuf":
        return True
    found = _lookup_path_target(segments, scope_id, tables, budget, cur_depth)
    if found is not None:
        kind, def_scope, payload, key_name = found
        if kind == "type":
            _params, body = payload  # type: ignore[misc]
            key = (def_scope, key_name)
            if key not in visiting:
                budget.enter(cur_depth + 1, key_name)
                return _is_pathbuf_type(
                    body,
                    def_scope,
                    tables,
                    visiting | {key},
                    {},
                    budget,
                    cur_depth + 1,
                )
        else:
            target = payload  # type: ignore[assignment]
            key = (def_scope, key_name)
            budget.enter(cur_depth + 1, key_name)
            resolved = _resolve_use_path(
                target,
                def_scope,
                tables,
                budget,
                cur_depth + 1,
                frozenset({key}),
            )
            return resolved[-1] == "PathBuf"
    return False


def _is_path_registry_type(
    tokens: list[_RustToken],
    scope_id: int,
    tables: _ScopeTables,
    budget: _AliasExpansionBudget,
    visiting: frozenset[tuple[int, str]] = frozenset(),
    bindings: dict[str, tuple[list[_RustToken], int, dict[str, tuple]]] | None = None,
    depth: int = 0,
) -> bool:
    active_bindings = {} if bindings is None else bindings
    idx = 0
    n = len(tokens)
    while idx < n:
        kind, val, _ = tokens[idx]
        # Skip function pointer parameter and return types (`fn(...) -> Ret`).
        if kind == "IDENT" and val == "fn":
            idx = _skip_fn_pointer(tokens, idx)
            continue
        if (kind == "PUNCT" and val == "::") or kind == "IDENT":
            parsed = _read_token_path(tokens, idx)
            if parsed is not None:
                segments, next_idx = parsed
                has_generics = next_idx < n and tokens[next_idx][1] == "<"
                if has_generics:
                    close = _find_matching_token(tokens, next_idx, "<", ">")
                    if close == -1:
                        return False
                    args = _split_token_args(tokens[next_idx + 1 : close])
                    resolved_segments = segments
                    if len(segments) == 1 and segments[0] in active_bindings:
                        bound_tokens, bound_scope, bound_bindings = active_bindings[segments[0]]
                        budget.enter(depth + 1, segments[0])
                        if _is_path_registry_type(
                            bound_tokens,
                            bound_scope,
                            tables,
                            budget,
                            visiting,
                            bound_bindings,
                            depth + 1,
                        ):
                            return True
                    else:
                        found = _lookup_path_target(segments, scope_id, tables, budget, depth)
                        if found is not None:
                            entry_kind, def_scope, payload, key_name = found
                            if entry_kind == "type":
                                params, body = payload  # type: ignore[misc]
                                key = (def_scope, key_name)
                                if key not in visiting:
                                    budget.enter(depth + 1, key_name)
                                    next_bindings = (
                                        {
                                            param: (arg, scope_id, active_bindings)
                                            for param, arg in zip(params, args)
                                        }
                                        if len(params) == len(args)
                                        else {}
                                    )
                                    if _is_path_registry_type(
                                        body,
                                        def_scope,
                                        tables,
                                        budget,
                                        visiting | {key},
                                        next_bindings,
                                        depth + 1,
                                    ):
                                        return True
                            else:
                                target = payload  # type: ignore[assignment]
                                key = (def_scope, key_name)
                                budget.enter(depth + 1, key_name)
                                resolved_segments = _resolve_use_path(
                                    target,
                                    def_scope,
                                    tables,
                                    budget,
                                    depth + 1,
                                    frozenset({key}),
                                )
                        elif len(segments) > 1 and segments[0] in _lookup_use_alias_keys(
                            scope_id, tables
                        ):
                            resolved_segments = _resolve_use_path(
                                segments,
                                scope_id,
                                tables,
                                budget,
                                depth,
                            )
                    if resolved_segments[-1] in _PATH_MAP_NAMES and args:
                        budget.enter(depth + 1, resolved_segments[-1])
                        if _is_pathbuf_type(
                            args[0],
                            scope_id,
                            tables,
                            visiting,
                            active_bindings,
                            budget,
                            depth + 1,
                        ):
                            return True
                    for arg in args:
                        budget.enter(depth + 1, resolved_segments[-1])
                        if _is_path_registry_type(
                            arg,
                            scope_id,
                            tables,
                            budget,
                            visiting,
                            active_bindings,
                            depth + 1,
                        ):
                            return True
                    idx = close + 1
                    continue
                if len(segments) == 1 and segments[0] in active_bindings:
                    bound_tokens, bound_scope, bound_bindings = active_bindings[segments[0]]
                    budget.enter(depth + 1, segments[0])
                    if _is_path_registry_type(
                        bound_tokens,
                        bound_scope,
                        tables,
                        budget,
                        visiting,
                        bound_bindings,
                        depth + 1,
                    ):
                        return True
                else:
                    found = _lookup_path_target(segments, scope_id, tables, budget, depth)
                    if found is not None and found[0] == "type":
                        def_scope = found[1]
                        _params, body = found[2]  # type: ignore[misc]
                        key_name = found[3]
                        key = (def_scope, key_name)
                        if key not in visiting:
                            budget.enter(depth + 1, key_name)
                            if _is_path_registry_type(
                                body,
                                def_scope,
                                tables,
                                budget,
                                visiting | {key},
                                {},
                                depth + 1,
                            ):
                                return True
                idx = next_idx
                continue
        idx += 1
    return False


def _lookup_use_alias_keys(scope_id: int, tables: _ScopeTables) -> set[str]:
    keys: set[str] = set()
    cur: int | None = scope_id
    while cur is not None:
        keys.update(tables.use_aliases_by_scope.get(cur, ()))
        cur = tables.parents.get(cur)
    return keys


def _scan_ad_hoc_path_registry_statics(
    masked: str,
) -> tuple[list[int], list[tuple[int, str, str]]]:
    """Return `(violation_offsets, limit_errors)` for `static` PathBuf-keyed maps."""
    tokens = _tokenize_rust_code(masked)
    aliases_by_scope: dict[int, dict[str, tuple[list[str], list[_RustToken]]]] = {}
    use_aliases_by_scope: dict[int, dict[str, list[str]]] = {}
    parents: dict[int, int | None] = {0: None}
    scope_is_module: dict[int, bool] = {0: True}
    child_modules: dict[tuple[int, str], int] = {}
    statics: list[tuple[int, int, list[_RustToken]]] = []
    limit_errors: list[tuple[int, str, str]] = []

    scope_stack = [0]
    next_scope = 1
    pending_mod_name: str | None = None
    idx = 0
    n = len(tokens)
    while idx < n:
        kind, val, offset = tokens[idx]
        if kind == "IDENT" and val == "mod":
            if idx + 2 < n and tokens[idx + 1][0] == "IDENT" and tokens[idx + 2][1] == "{":
                pending_mod_name = _normalize_ident(tokens[idx + 1][1])
                idx += 2
                continue
        if kind == "PUNCT" and val == "{":
            parent = scope_stack[-1]
            parents[next_scope] = parent
            if pending_mod_name is not None:
                scope_is_module[next_scope] = True
                child_modules[(parent, pending_mod_name)] = next_scope
                pending_mod_name = None
            else:
                scope_is_module[next_scope] = False
            scope_stack.append(next_scope)
            next_scope += 1
            idx += 1
            continue
        if kind == "PUNCT" and val == "}":
            if len(scope_stack) > 1:
                scope_stack.pop()
            idx += 1
            continue
        if kind == "IDENT" and val == "use":
            parsed_use = _parse_balanced_type(tokens, idx + 1, {";"})
            if parsed_use is not None:
                use_tokens, end_idx = parsed_use
                scope_uses = use_aliases_by_scope.setdefault(scope_stack[-1], {})
                try:
                    _parse_use_tree(use_tokens, [], scope_uses, depth=0)
                except _AliasExpansionLimitExceeded as err:
                    limit_errors.append((offset, err.type_name, err.reason))
                idx = end_idx + 1
                continue
        if kind == "IDENT" and val == "type":
            j = idx + 1
            if j < n and tokens[j][0] == "IDENT":
                alias_name = _normalize_ident(tokens[j][1])
                j += 1
                params: list[str] = []
                if j < n and tokens[j][1] == "<":
                    parsed_params = _parse_generic_params(tokens, j)
                    if parsed_params is None:
                        idx += 1
                        continue
                    params, j = parsed_params
                if j < n and tokens[j][1] == "=":
                    parsed_body = _parse_balanced_type(tokens, j + 1, {";"})
                    if parsed_body is not None:
                        body_tokens, end_idx = parsed_body
                        aliases_by_scope.setdefault(scope_stack[-1], {})[alias_name] = (
                            params,
                            body_tokens,
                        )
                        idx = end_idx + 1
                        continue
        if kind == "IDENT" and val == "static":
            j = idx + 1
            if j < n and tokens[j][0] == "IDENT" and tokens[j][1] == "mut":
                j += 1
            if j < n and tokens[j][0] == "IDENT" and j + 1 < n and tokens[j + 1][1] == ":":
                parsed_ty = _parse_balanced_type(tokens, j + 2, {"=", ";"})
                if parsed_ty is not None:
                    ty_tokens, end_idx = parsed_ty
                    statics.append((offset, scope_stack[-1], ty_tokens))
                    idx = end_idx + 1
                    continue
        idx += 1

    tables = _ScopeTables(
        aliases_by_scope=aliases_by_scope,
        use_aliases_by_scope=use_aliases_by_scope,
        parents=parents,
        scope_is_module=scope_is_module,
        child_modules=child_modules,
    )
    hits: list[int] = []
    for offset, scope_id, ty_tokens in statics:
        budget = _AliasExpansionBudget()
        try:
            if _is_path_registry_type(ty_tokens, scope_id, tables, budget):
                hits.append(offset)
        except _AliasExpansionLimitExceeded as err:
            limit_errors.append((offset, err.type_name, err.reason))
    return hits, limit_errors


def _find_ad_hoc_path_registry_statics(masked: str) -> list[int]:
    """Return offsets of `static` declarations whose type contains a PathBuf-keyed map."""
    hits, limit_errors = _scan_ad_hoc_path_registry_statics(masked)
    if limit_errors:
        offset, type_name, reason = limit_errors[0]
        raise SystemExit(
            f"Ad-hoc package path registry scan stopped at offset {offset}: type `{type_name}` {reason}"
        )
    return hits


def check_no_ad_hoc_package_path_registries(root: Path, working_files: list[str]) -> None:
    """Forbid ad-hoc static PathBuf-keyed maps in `packages/**/src/**/*.rs` (use CanonicalPathRegistry)."""
    violations: list[str] = []
    for rel in sorted(working_files):
        if not rel.endswith(".rs") or not rel.startswith("packages/"):
            continue
        parts = Path(rel).parts
        if "src" not in parts or _is_test_rs_file(rel):
            continue
        path = root / rel
        if not path.is_file():
            continue
        stripped = _strip_cfg_test_blocks(path.read_text(errors="ignore"))
        masked = _mask_non_code(stripped)
        hits, limit_errors = _scan_ad_hoc_path_registry_statics(masked)
        for offset in hits:
            line = stripped.count("\n", 0, offset) + 1
            violations.append(
                f"{rel}:{line}: ad-hoc static PathBuf map is forbidden; use `impasto::CanonicalPathRegistry`"
            )
        for offset, type_name, reason in limit_errors:
            line = stripped.count("\n", 0, offset) + 1
            violations.append(
                f"{rel}:{line}: type `{type_name}` {reason}; simplify type nesting for static path registry scan"
            )

    if violations:
        raise SystemExit(
            "Ad-hoc package path registry detected:\n"
            + "\n".join(f"  - {item}" for item in violations)
        )


def dependencies(package, *features, default_features=False):
    flags = [] if default_features else ["--no-default-features"]
    cmd = ["cargo", "tree", "--locked"]
    cmd.extend([
        "-p",
        package,
        *flags,
        *features,
        "--target",
        "all",
        "--edges",
        "normal,build",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ])
    output = subprocess.check_output(cmd, cwd=ROOT, text=True)
    return {line.split()[0] for line in output.splitlines() if line.strip()} - {package}


def verify_plugin_workspace_membership(
    workspace_root: Path,
    workspace_crates: set[Path],
) -> None:
    for _plugin_dir, manifest in discover_plugin_rust_projects(workspace_root):
        resolved_manifest = manifest.resolve()
        if resolved_manifest not in workspace_crates:
            raise SystemExit(
                f"{manifest.relative_to(workspace_root)} is missing from the workspace"
            )


NETWORK_TLS_TARGETS = (
    "aarch64-linux-android",
    "aarch64-apple-ios",
    "aarch64-apple-ios-sim",
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-ohos",
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
)
IOS_NETWORK_FORBIDDEN_FEATURES = {
    "NSURLSession",
    "NSURLRequest",
    "NSURLResponse",
    "NSURLError",
}


def check_unified_network_tls_dependencies(root: Path) -> None:
    """Enforce unified openwire/tokio-tungstenite + rustls (aws-lc-rs + webpki-roots) stack.

    Verifies zero `rustls-platform-verifier*` in Cargo.lock and normal dependency trees across
    mobile/desktop targets, single crypto provider (`aws-lc-rs`, no runtime `ring`), and zero
    iOS `NSURLSession` / `security-framework` networking dependencies.
    """
    lock_text = (root / "Cargo.lock").read_text()
    for forbidden in ('name = "rustls-platform-verifier"', 'name = "rustls-platform-verifier-android"'):
        if forbidden in lock_text:
            raise SystemExit(f"Cargo.lock still contains forbidden platform verifier crate: {forbidden}")

    checks = (
        ("impasto-http", ()),
        ("impasto-websocket", ()),
        ("impasto-engine", ("--features", "host")),
        ("impasto-dev-host", ()),
    )
    for target in NETWORK_TLS_TARGETS:
        is_ios = target in {"aarch64-apple-ios", "aarch64-apple-ios-sim"}
        for package, extra_args in checks:
            cmd = [
                "cargo",
                "tree",
                "--locked",
                "-p",
                package,
                *extra_args,
                "--target",
                target,
                "-e",
                "normal",
                "--prefix",
                "none",
                "--format",
                "{p} {f}",
            ]
            output = subprocess.check_output(cmd, cwd=root, text=True)
            for line in output.splitlines():
                stripped = line.strip()
                if not stripped:
                    continue
                parts = stripped.split()
                crate_name = parts[0]
                if crate_name in {"rustls-platform-verifier", "rustls-platform-verifier-android"}:
                    raise SystemExit(
                        f"{package} ({target}) pulls forbidden platform verifier crate: {stripped}"
                    )
                if crate_name == "ring":
                    raise SystemExit(
                        f"{package} ({target}) pulls runtime `ring` alongside `aws-lc-rs`: {stripped}"
                    )
                if is_ios and package != "impasto-dev-host":
                    if crate_name == "security-framework":
                        raise SystemExit(
                            f"{package} ({target}) must not depend on Apple security-framework: {stripped}"
                        )
                    if crate_name == "objc2-foundation":
                        features_str = " ".join(parts[2:]) if len(parts) > 2 else ""
                        features = {f.strip(",") for f in features_str.replace(",", " ").split()}
                        if hit := (features & IOS_NETWORK_FORBIDDEN_FEATURES):
                            raise SystemExit(
                                f"{package} ({target}) enables forbidden iOS Foundation URL features: {sorted(hit)}"
                            )


def main():
    # Layer 1: impasto-embedder must have zero workspace deps and stay free of engine/VM/Skia/bundler.
    embedder_deps = dependencies("impasto-embedder")
    if forbidden := {
        name
        for name in embedder_deps
        if name.startswith(("impasto-", "rquickjs", "quickjs-jit", "oxc", "rolldown", *RASTER_PREFIXES))
        or name in {"impasto", "taffy", "kurbo"}
    }:
        raise SystemExit(
            f"Layer 1 impasto-embedder reaches higher-layer or renderer/VM crates: {sorted(forbidden)}"
        )

    # Layer 2: impasto-engine (default pure-Rust core) stays free of Skia, QuickJS, and higher layers.
    engine_deps = dependencies("impasto-engine")
    if forbidden := {
        name
        for name in engine_deps
        if name in {"impasto", "impasto-javascript", "impasto-cli", "impasto-dev-host", "tokio", "openwire"}
        or name.startswith(("rquickjs", "quickjs-jit", "oxc", "rolldown", *RASTER_PREFIXES))
    }:
        raise SystemExit(f"Layer 2 impasto-engine (default) reaches forbidden crates: {sorted(forbidden)}")

    # Layer 2 with raster feature: single Skia path, no distance-field crates, no JS VM.
    raster_deps = dependencies("impasto-engine", "--features", "raster")
    check_raster_architecture(raster_deps, ROOT)
    if forbidden := {
        name
        for name in raster_deps
        if name in {"impasto", "impasto-javascript", "impasto-cli", "impasto-dev-host"}
        or name.startswith(("rquickjs", "quickjs-jit"))
    }:
        raise SystemExit(f"Layer 2 impasto-engine (raster) reaches JS VM or upper layers: {sorted(forbidden)}")

    # Pure-safe modules in impasto-engine and impasto-javascript::session must forbid unsafe_code.
    engine_lib = (ROOT / "crates/engine/src/lib.rs").read_text()
    for safe_mod in (
        "canvas",
        "cast",
        "error",
        "input",
        "motion",
        "scene",
        "semantics",
        "session",
        "shader",
        "style",
        "text",
        "tree",
    ):
        if not re.search(rf"#\[forbid\(unsafe_code\)\]\s*(?:#\[[^\]]+\]\s*)*(?:pub\s+)?mod\s+{safe_mod};", engine_lib):
            raise SystemExit(f"crates/engine/src/lib.rs must mark `mod {safe_mod}` with #[forbid(unsafe_code)]")
    js_session_mod = ROOT / "crates/javascript/src/session/mod.rs"
    if "#![forbid(unsafe_code)]" not in js_session_mod.read_text():
        raise SystemExit("crates/javascript/src/session/mod.rs must declare #![forbid(unsafe_code)]")

    # Layer 3: impasto facade (default features) stays free of Skia, QuickJS, tokio, and upper layers.
    sdk_deps = dependencies("impasto")
    if forbidden := {
        name
        for name in sdk_deps
        if name in {"impasto-javascript", "impasto-cli", "impasto-dev-host"}
        or name.startswith(("rquickjs", "quickjs-jit", "tokio", "oxc", "rolldown", *RASTER_PREFIXES))
    }:
        raise SystemExit(f"Layer 3 impasto facade (default) reaches host/VM/Skia crates: {sorted(forbidden)}")

    # Layer 4: impasto-javascript (default runtime) stays free of Skia, bundler (oxc/rolldown), and networking.
    js_runtime_deps = dependencies("impasto-javascript", default_features=True)
    if forbidden := {
        name
        for name in js_runtime_deps
        if name in {"impasto-cli", "impasto-dev-host"}
        or name.startswith(("oxc", "rolldown", *RASTER_PREFIXES))
    }:
        raise SystemExit(
            f"Layer 4 impasto-javascript (default) reaches Skia/bundler/CLI crates: {sorted(forbidden)}"
        )
    check_javascript_no_networking(js_runtime_deps)

    metadata_raw = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        cwd=ROOT,
        text=True,
    )
    packages_meta = json.loads(metadata_raw)["packages"]
    crates = {Path(p["manifest_path"]).resolve(): p["name"] for p in packages_meta}

    verify_plugin_workspace_membership(ROOT, set(crates.keys()))
    for plugin_dir, manifest in discover_plugin_rust_projects(ROOT):
        resolved_manifest = manifest.resolve()
        name = crates[resolved_manifest]
        if forbidden := {
            dep
            for dep in dependencies(name, default_features=True)
            if dep in {"impasto-javascript", "impasto-cli", "impasto-dev-host"}
            or dep.startswith(("rquickjs", "quickjs-jit", *RASTER_PREFIXES))
        }:
            raise SystemExit(f"{name} reaches VM, Skia, or CLI crates: {sorted(forbidden)}")
    check_plugin_conventions(ROOT, crates)
    check_bundled_plugins_complete(ROOT)

    toolchain_crates = {"impasto-cli", "impasto-dev-host"}
    for _pkg_manifest, package in sorted(crates.items()):
        if package in toolchain_crates:
            continue
        if forbidden := dependencies(package, default_features=True) & toolchain_crates:
            raise SystemExit(f"{package} reaches host-only tools: {sorted(forbidden)}")

    source = ROOT / "crates/javascript/src"
    for module in ("compiler", "runtime", "standard"):
        for path in (source / module).rglob("*.rs"):
            if match := UI_IMPORT.search(path.read_text()):
                raise SystemExit(f"{path.relative_to(ROOT)} contains {match[0]}")

    tracked_files = [
        f
        for f in subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0")
        if f
    ]
    working_files = [
        f
        for f in subprocess.check_output(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"], cwd=ROOT
        )
        .decode()
        .split("\0")
        if f and (ROOT / f).is_file()
    ]
    rs_files = [
        ROOT / f
        for f in working_files
        if f.endswith(".rs") and f.startswith(("crates/", "packages/", "examples/"))
    ]
    check_workspace_lints_and_no_deny_warnings(
        ROOT, list(crates), rs_files
    )
    untracked_manifests = {f for f in working_files if Path(f).name == "Cargo.toml"}
    check_repo_hygiene(ROOT, sorted(set(tracked_files) | untracked_manifests))
    check_no_directory_shells(ROOT, working_files)
    check_generated_paths_exist(ROOT)
    check_no_library_env_reads(ROOT)
    check_engine_tree_boundaries(ROOT)
    impl_tree_count = check_impl_tree_budget(ROOT)
    check_embedder_images_boundary(ROOT)
    top_files = check_non_test_file_line_budget(ROOT, working_files)
    fn_warnings = check_function_line_budgets(ROOT, working_files)
    check_no_new_thread_locals(ROOT, working_files)
    check_no_ad_hoc_package_path_registries(ROOT, working_files)
    check_no_builtin_plugin_deps(ROOT, working_files)
    check_no_legacy_root_impasto_imports(ROOT, working_files)
    check_vsync_token_api(ROOT)
    check_vsync_tla_spec_integrity(ROOT)
    check_unified_network_tls_dependencies(ROOT)
    check_markdown_links(ROOT, working_files)

    if fn_warnings:
        top_fns = ", ".join(
            f"{rel}:{line} {name} ({count}L)" for count, rel, name, line in fn_warnings[:5]
        )
        print(
            f"Warning: {len(fn_warnings)} production function(s) exceed 150-line soft budget "
            f"(non-blocking). Largest: {top_fns}."
        )

    top_summary = ", ".join(f"{rel} ({lines})" for lines, rel in top_files)
    print(
        "Impasto API, JavaScript host, standalone runtime, reactive, style, engine "
        f"(impl Tree: {impl_tree_count}/12), raster, embedder (images boundary), "
        "plugin boundaries, workspace lints, file/test line budgets, thread_local! ratchet, "
        "package path registries, plugin manifests, split module imports, Vsync token API, and doc links passed. "
        f"Largest non-test files: {top_summary}."
    )


if __name__ == "__main__":
    main()
