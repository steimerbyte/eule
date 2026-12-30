#!/usr/bin/env python3
"""Produktionsbezogenes Datei-/Funktionsbudget für camera-hub.

Regeln (rust-idiomatic Owner-Rule `proj-file-size-budget`, R-IDIOM-01):
- Datei (Produktionscode): Ziel <= 800 LOC, Hard-Cap 1000 LOC (FAIL).
- Funktion (Produktionscode): Ziel <= 60 Zeilen, Hard-Cap 80 Zeilen (FAIL),
  hoechstens 7 Parameter (FAIL; `self` zaehlt wie bei clippy mit). Ein direkt
  vor der Funktion stehendes, begruendetes `#[expect(clippy::too_many_arguments,
  reason = "...")]` bzw. `#[allow(clippy::too_many_arguments, reason = "...")]`
  (nicht-leerer reason) macht >7 Parameter zu PASS mit Warnung/Exception-Zaehler;
  ein Allow/Expect ohne reason bleibt FAIL.
- Produktions-LOC sind alle Zeilen vor dem Testabschnitt inkl. Kommentaren und
  Leerzeilen.
- Ausgeschlossen: Pfade unter `tests/`, `benches/`, `examples/`; Dateien
  `tests.rs`, `*_test.rs`, `test_*.rs`; Top-Level-`#[cfg(test)]`-Testmodule
  (ab dem Attribut bis zum modulschliessenden `}`; bei `#[cfg(test)] mod x;`
  nur die Attribut-/Deklarationszeilen).

Die Erkennung ist eine bewusst einfache, lexer-artige Heuristik (kein
vollstaendiger Rust-Parser): Zeilen-/Blockkommentare (nested), Strings inkl.
Raw-/Byte-/C-Strings, Char-Literale und Lifetimes werden uebersprungen, sodass
Klammern in Strings/Kommentaren die Zaehlung nicht stoeren. `fn`-Definitionen
werden anhand von `fn <name> [<generics>] (...)` gefunden; Deklarationen ohne
Body (`;`, z.B. extern/trait) zaehlen nicht.
"""

from __future__ import annotations

import argparse
import bisect
import json
import re
import sys
from pathlib import Path

FILE_WARN = 800
FILE_FAIL = 1000
FN_WARN = 60
FN_FAIL = 80
PARAM_FAIL = 7

EXCLUDED_DIRS = {"tests", "benches", "examples"}

_FN_RE = re.compile(r"(?<![A-Za-z0-9_])fn\s+([A-Za-z_][A-Za-z0-9_]*)")
_CFG_TEST_RE = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]")
_ITEM_START_RE = re.compile(
    r"^(?:pub(?:\s*\([^)]*\))?\s+)?"
    r"(?:const\s+|async\s+|unsafe\s+|extern(?:\s+\"[^\"]*\")?\s+)?"
    r"(mod|fn|use|trait|impl|const|static|struct|enum|type|union|macro_rules)\b"
)
_IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_REASON_RE = re.compile(r'\breason\s*=\s*"((?:[^"\\]|\\.)*)"')
_FN_QUALIFIERS = {"pub", "unsafe", "async", "const", "extern", "default"}


def sanitize_rust(src: str) -> str:
    """Ersetzt Kommentare/Strings/Chars durch Leerzeichen, Zeilen bleiben erhalten.

    Ergebnis hat dieselbe Laenge wie `src`; `\n` bleibt an seiner Position.
    So koennen Klammern und Schluesselwoerter ausserhalb von Literalen/Kommentaren
    zuverlaessig gesucht werden.
    """
    out = list(src)
    n = len(src)
    i = 0

    def blank(a: int, b: int) -> None:
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = src[i]

        # Zeilenkommentar
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            j = src.find("\n", i)
            if j == -1:
                j = n
            blank(i, j)
            i = j
            continue

        # Blockkommentar (Rust darf verschachteln)
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            j = i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth += 1
                    j += 2
                elif src.startswith("*/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            blank(i, j)
            i = j
            continue

        # Raw-Strings: r"..", r#".."#, br#".."#, cr#".."#
        if c in "rbc":
            j = -1
            if src.startswith("br", i) or src.startswith("cr", i):
                j = i + 2
            elif c == "r":
                j = i + 1
            if j != -1:
                k = j
                while k < n and src[k] == "#":
                    k += 1
                if k < n and src[k] == '"':
                    hashes = k - j
                    close = '"' + "#" * hashes
                    end = src.find(close, k + 1)
                    end = n if end == -1 else end + len(close)
                    blank(i, end)
                    i = end
                    continue
            # Byte-/C-Strings: b"..", c".."
            if c in "bc" and i + 1 < n and src[i + 1] == '"':
                j = i + 2
                while j < n:
                    if src[j] == "\\":
                        j += 2
                        continue
                    if src[j] == '"':
                        j += 1
                        break
                    j += 1
                blank(i, j)
                i = j
                continue

        # Normaler String
        if c == '"':
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                    continue
                if src[j] == '"':
                    j += 1
                    break
                j += 1
            blank(i, j)
            i = j
            continue

        # Char-Literal oder Lifetime
        if c == "'":
            if i + 1 < n and src[i + 1] == "\\":
                j = i + 2
                if j < n and src[j] == "u" and j + 1 < n and src[j + 1] == "{":
                    k = src.find("}", j + 2)
                    j = k + 1 if k != -1 else n
                elif j < n and src[j] == "x":
                    j += 3
                else:
                    j += 1
                if j < n and src[j] == "'":
                    j += 1
                    blank(i, j)
                    i = j
                    continue
                i += 1
                continue
            if i + 2 < n and src[i + 2] == "'":
                blank(i, i + 3)
                i += 3
                continue
            # Lifetime wie 'a / 'static / '_ : Apostroph stehen lassen
            i += 1
            continue

        i += 1

    return "".join(out)


def match_bracket(s: str, open_idx: int, open_ch: str, close_ch: str) -> int:
    """Liefert den Index NACH der passenden schliessenden Klammer oder -1."""
    if open_idx < 0 or open_idx >= len(s) or s[open_idx] != open_ch:
        return -1
    depth = 0
    for idx in range(open_idx, len(s)):
        if s[idx] == open_ch:
            depth += 1
        elif s[idx] == close_ch:
            depth -= 1
            if depth == 0:
                return idx + 1
    return -1


def _line_of(newlines: list[int], idx: int) -> int:
    return bisect.bisect_right(newlines, idx) + 1


def _skip_ws(s: str, idx: int) -> int:
    n = len(s)
    while idx < n and s[idx].isspace():
        idx += 1
    return idx


def _item_end(sanitized: str, item_start: int) -> int:
    """Liefert den Index des letzten Zeichens eines Items (ohne fuehrende Attrs).

    Heuristik: `;`-Deklaration, `{ ... }`-Block oder `{...};`-Block; sucht die
    erste `{`/`;` ausserhalb von ()/[].
    """
    n = len(sanitized)
    paren = bracket = 0
    j = item_start
    while j < n:
        c = sanitized[j]
        if c == "(":
            paren += 1
        elif c == ")":
            paren = max(0, paren - 1)
        elif c == "[":
            bracket += 1
        elif c == "]":
            bracket = max(0, bracket - 1)
        elif paren == 0 and bracket == 0:
            if c == ";":
                return j
            if c == "{":
                close = match_bracket(sanitized, j, "{", "}")
                end = close if close != -1 else n
                # optionales `;` nach einem Block-Item (z.B. `struct X { }` / `mod` ohne)
                k = end
                while k < n and sanitized[k].isspace():
                    k += 1
                if k < n and sanitized[k] == ";":
                    return k
                return end - 1
        j += 1
    return n - 1


def find_test_ranges(src: str, sanitized: str | None = None) -> list[tuple[int, int]]:
    """Liefert 1-basierte Zeilenbereiche (inklusive) fuer `#[cfg(test)]`-Items.

    Erfasst Top-Level- und verschachtelte `#[cfg(test)]`-Module sowie sonstige
    `#[cfg(test)]`-Items (z.B. Test-Helfer) anhand ihrer Item-Grenzen; bei
    `#[cfg(test)] mod x;` werden nur die Attribut-/Deklarationszeilen ausgeschlossen.
    """
    if sanitized is None:
        sanitized = sanitize_rust(src)
    newlines = [i for i, ch in enumerate(sanitized) if ch == "\n"]
    n = len(sanitized)
    ranges: list[tuple[int, int]] = []
    i = 0
    while i < n:
        c = sanitized[i]
        if c == "#" and sanitized.startswith("#[", i):
            attr_end = match_bracket(sanitized, i + 1, "[", "]")
            if attr_end == -1:
                i += 1
                continue
            if _CFG_TEST_RE.fullmatch(sanitized[i:attr_end].strip()):
                j = attr_end
                # Weitere Attribute zwischen #[cfg(test)] und dem Item ueberspringen.
                while True:
                    k = _skip_ws(sanitized, j)
                    if sanitized.startswith("#[", k):
                        e = match_bracket(sanitized, k + 1, "[", "]")
                        if e == -1:
                            j = k
                            break
                        j = e
                        continue
                    j = k
                    break
                mod_match = re.match(r"mod\b", sanitized[j:])
                if mod_match:
                    k = _skip_ws(sanitized, j + mod_match.end())
                    name_match = _IDENT_RE.match(sanitized, k)
                    if name_match:
                        k = _skip_ws(sanitized, name_match.end())
                        if k < n and sanitized[k] == ";":
                            ranges.append((_line_of(newlines, i), _line_of(newlines, k)))
                            i = k + 1
                            continue
                        if k < n and sanitized[k] == "{":
                            close = match_bracket(sanitized, k, "{", "}")
                            end_idx = (close - 1) if close != -1 else (n - 1)
                            if end_idx < k:
                                end_idx = k
                            ranges.append((_line_of(newlines, i), _line_of(newlines, end_idx)))
                            i = close if close != -1 else n
                            continue
                if _ITEM_START_RE.match(sanitized[j:]):
                    end_idx = _item_end(sanitized, j)
                    if end_idx >= j:
                        ranges.append((_line_of(newlines, i), _line_of(newlines, end_idx)))
                        i = end_idx + 1
                        continue
            i = attr_end
            continue
        i += 1
    return ranges


def _excluded_lines(src: str) -> set[int]:
    lines = src.splitlines()
    excluded: set[int] = set()
    for start, end in find_test_ranges(src):
        for ln in range(start, end + 1):
            if 1 <= ln <= len(lines):
                excluded.add(ln)
    return excluded


def production_source(src: str) -> str:
    """Quelltext mit entfernten Testabschnitten; Zeilennummern bleiben stabil."""
    excluded = _excluded_lines(src)
    if not excluded:
        return src
    lines = src.splitlines()
    return "\n".join("" if (idx + 1) in excluded else line for idx, line in enumerate(lines))


def production_loc(src: str) -> int:
    """Anzahl Produktionszeilen (alle Zeilen vor dem Testabschnitt)."""
    total = len(src.splitlines())
    return max(0, total - len(_excluded_lines(src)))


def _skip_generics(s: str, idx: int) -> int:
    """Ueberspringt `<...>` ab idx; liefert Index hinter `>` oder -1."""
    if idx >= len(s) or s[idx] != "<":
        return -1
    depth = 0
    n = len(s)
    i = idx
    while i < n:
        c = s[i]
        if c == "<":
            depth += 1
        elif c == ">":
            if i > 0 and s[i - 1] == "-":
                pass  # `->` in Fn-Trait-Bounds schliesst keine Generics
            else:
                depth -= 1
                if depth == 0:
                    return i + 1
        i += 1
    return -1


def _preceding_fn_attrs(sanitized: str, raw: str, fn_start: int) -> list[str]:
    """Sammelt Attribute direkt vor einem `fn`-Item (auch vor pub/unsafe/...).

    Rueckwaerts ueber Whitespace (Kommentare sind in `sanitized` Whitespace),
    Attribute und Item-Qualifier wie `pub(crate)`/`unsafe`/`async`/`const`/`extern`.
    """
    attrs: list[str] = []
    pos = fn_start - 1
    while pos >= 0:
        while pos >= 0 and sanitized[pos].isspace():
            pos -= 1
        if pos < 0:
            break
        c = sanitized[pos]
        if c == "]":
            depth = 0
            j = pos
            bracket_start = -1
            while j >= 0:
                if sanitized[j] == "]":
                    depth += 1
                elif sanitized[j] == "[":
                    depth -= 1
                    if depth == 0:
                        bracket_start = j
                        break
                j -= 1
            if bracket_start <= 0 or sanitized[bracket_start - 1] != "#":
                break
            attr_start = bracket_start - 1
            if attr_start > 0 and sanitized[attr_start - 1] == "!":
                break
            attrs.append(raw[attr_start : pos + 1])
            pos = attr_start - 1
            continue
        if c == ")":
            depth = 0
            j = pos
            paren_start = -1
            while j >= 0:
                if sanitized[j] == ")":
                    depth += 1
                elif sanitized[j] == "(":
                    depth -= 1
                    if depth == 0:
                        paren_start = j
                        break
                j -= 1
            if paren_start <= 0:
                break
            k = paren_start - 1
            while k >= 0 and sanitized[k].isspace():
                k -= 1
            end = k + 1
            while k >= 0 and (sanitized[k].isalnum() or sanitized[k] == "_"):
                k -= 1
            if sanitized[k + 1 : end] != "pub":
                break
            pos = k
            continue
        if c.isalnum() or c == "_":
            end = pos + 1
            k = pos
            while k >= 0 and (sanitized[k].isalnum() or sanitized[k] == "_"):
                k -= 1
            word = sanitized[k + 1 : end]
            if word not in _FN_QUALIFIERS:
                break
            pos = k
            continue
        break
    return attrs


def _param_exception(attrs: list[str]) -> str | None:
    """Liefert ein begruendetes too_many_arguments-Allow/Expect oder None."""
    for attr in attrs:
        code_only = sanitize_rust(attr)
        if not re.match(r"#\[\s*(?:expect|allow)\b", code_only):
            continue
        if not re.search(r"\bclippy::too_many_arguments\b", code_only):
            continue
        reason_match = _REASON_RE.search(attr)
        if reason_match and reason_match.group(1).strip():
            return " ".join(attr.split())
    return None


def count_params(params_text: str) -> int:
    """Zaehlt Top-Level-Parameter (Kommas in (), [], {}, <> zaehlen nicht)."""
    if not params_text.strip():
        return 0
    paren = bracket = brace = angle = 0
    count = 1
    for i, c in enumerate(params_text):
        if c == "(":
            paren += 1
        elif c == ")":
            paren = max(0, paren - 1)
        elif c == "[":
            bracket += 1
        elif c == "]":
            bracket = max(0, bracket - 1)
        elif c == "{":
            brace += 1
        elif c == "}":
            brace = max(0, brace - 1)
        elif c == "<":
            angle += 1
        elif c == ">":
            if i > 0 and params_text[i - 1] == "-":
                pass  # `->`
            else:
                angle = max(0, angle - 1)
        elif c == "," and paren == 0 and bracket == 0 and brace == 0 and angle == 0:
            count += 1
    if params_text.rstrip().endswith(","):
        count -= 1
    return max(0, count)


def find_functions(src: str) -> list[dict]:
    """Findet `fn`-Definitionen mit Body im (Produktions-)Quelltext."""
    sanitized = sanitize_rust(src)
    newlines = [i for i, ch in enumerate(sanitized) if ch == "\n"]
    n = len(sanitized)
    functions: list[dict] = []
    for match in _FN_RE.finditer(sanitized):
        pos = _skip_ws(sanitized, match.end())
        if pos < n and sanitized[pos] == "<":
            pos = _skip_generics(sanitized, pos)
            if pos == -1:
                continue
            pos = _skip_ws(sanitized, pos)
        if pos >= n or sanitized[pos] != "(":
            continue
        close_paren = match_bracket(sanitized, pos, "(", ")")
        if close_paren == -1:
            continue
        params = count_params(sanitized[pos + 1 : close_paren - 1])

        # Nach der Parameterliste bis `{` (Body) oder `;` (Deklaration) suchen.
        j = close_paren
        paren = bracket = 0
        body_start = -1
        declaration = False
        while j < n:
            c = sanitized[j]
            if c == "(":
                paren += 1
            elif c == ")":
                paren = max(0, paren - 1)
            elif c == "[":
                bracket += 1
            elif c == "]":
                bracket = max(0, bracket - 1)
            elif paren == 0 and bracket == 0:
                if c == "{":
                    body_start = j
                    break
                if c == ";":
                    declaration = True
                    break
            j += 1
        if declaration or body_start == -1:
            continue
        close_brace = match_bracket(sanitized, body_start, "{", "}")
        end_idx = (close_brace - 1) if close_brace != -1 else (n - 1)
        if end_idx < body_start:
            end_idx = body_start
        start_line = _line_of(newlines, match.start())
        end_line = _line_of(newlines, end_idx)
        attrs = _preceding_fn_attrs(sanitized, src, match.start())
        functions.append(
            {
                "name": match.group(1),
                "start_line": start_line,
                "end_line": end_line,
                "lines": end_line - start_line + 1,
                "params": params,
                "param_exception": _param_exception(attrs),
            }
        )
    return functions


def analyze_source(src: str) -> dict:
    """Produktions-LOC und Funktionen einer Quelldatei."""
    prod_loc = production_loc(src)
    prod_src = production_source(src)
    functions = find_functions(prod_src)
    return {"prod_loc": prod_loc, "functions": functions}


def _is_excluded(rel: Path) -> bool:
    name = rel.name
    if name == "tests.rs" or name.endswith("_test.rs") or name.startswith("test_"):
        return True
    return any(part in EXCLUDED_DIRS for part in rel.parts)


def iter_source_files(root: Path) -> list[tuple[str, Path, Path]]:
    """Liefert (crate, absolut/relativ-Pfad, rel) fuer crates/*/src/**/*.rs ohne Tests."""
    root = Path(root)
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return []
    result: list[tuple[str, Path, Path]] = []
    for path in sorted(crates_dir.glob("*/src/**/*.rs")):
        if not path.is_file():
            continue
        rel = path.relative_to(root)
        if _is_excluded(rel):
            continue
        crate = rel.parts[1]
        result.append((crate, path, rel))
    return result


def analyze_repo(root: Path) -> dict:
    root = Path(root)
    crate_stats: dict[str, dict] = {}
    violations: list[dict] = []
    summary = {
        "files": 0,
        "files_over_800": 0,
        "files_over_1000": 0,
        "functions": 0,
        "functions_over_60": 0,
        "functions_over_80": 0,
        "functions_over_7_params": 0,
        "param_exceptions": 0,
        "failures": 0,
        "warnings": 0,
    }

    for crate, path, rel in iter_source_files(root):
        src = path.read_text(encoding="utf-8")
        info = analyze_source(src)
        prod_loc = info["prod_loc"]
        functions = info["functions"]
        rel_posix = rel.as_posix()

        stats = crate_stats.setdefault(
            crate,
            {
                "files": 0,
                "prod_loc": 0,
                "max_file": {"path": "", "lines": 0},
                "warnings": 0,
                "failures": 0,
            },
        )
        stats["files"] += 1
        stats["prod_loc"] += prod_loc
        if prod_loc > stats["max_file"]["lines"]:
            stats["max_file"] = {"path": rel_posix, "lines": prod_loc}
        summary["files"] += 1

        if prod_loc > FILE_WARN:
            summary["files_over_800"] += 1
            if prod_loc > FILE_FAIL:
                summary["files_over_1000"] += 1
                violations.append(
                    {
                        "kind": "file",
                        "level": "fail",
                        "crate": crate,
                        "path": rel_posix,
                        "lines": prod_loc,
                        "message": f"Datei {prod_loc} Produktions-LOC > Hard-Cap {FILE_FAIL}",
                    }
                )
                stats["failures"] += 1
                summary["failures"] += 1
            else:
                violations.append(
                    {
                        "kind": "file",
                        "level": "warn",
                        "crate": crate,
                        "path": rel_posix,
                        "lines": prod_loc,
                        "message": f"Datei {prod_loc} Produktions-LOC > Ziel {FILE_WARN}",
                    }
                )
                stats["warnings"] += 1
                summary["warnings"] += 1

        for func in functions:
            summary["functions"] += 1
            fn_lines = func["lines"]
            fn_params = func["params"]
            if fn_lines > FN_WARN:
                summary["functions_over_60"] += 1
                if fn_lines > FN_FAIL:
                    summary["functions_over_80"] += 1
                    violations.append(
                        {
                            "kind": "function",
                            "level": "fail",
                            "crate": crate,
                            "path": rel_posix,
                            "name": func["name"],
                            "start_line": func["start_line"],
                            "lines": fn_lines,
                            "params": fn_params,
                            "message": (
                                f"Funktion {func['name']} (Zeile {func['start_line']}): "
                                f"{fn_lines} Zeilen > Hard-Cap {FN_FAIL}"
                            ),
                        }
                    )
                    stats["failures"] += 1
                    summary["failures"] += 1
                else:
                    violations.append(
                        {
                            "kind": "function",
                            "level": "warn",
                            "crate": crate,
                            "path": rel_posix,
                            "name": func["name"],
                            "start_line": func["start_line"],
                            "lines": fn_lines,
                            "params": fn_params,
                            "message": (
                                f"Funktion {func['name']} (Zeile {func['start_line']}): "
                                f"{fn_lines} Zeilen > Ziel {FN_WARN}"
                            ),
                        }
                    )
                    stats["warnings"] += 1
                    summary["warnings"] += 1
            if fn_params > PARAM_FAIL:
                exception = func.get("param_exception")
                if exception:
                    summary["param_exceptions"] += 1
                    violations.append(
                        {
                            "kind": "function",
                            "level": "warn",
                            "crate": crate,
                            "path": rel_posix,
                            "name": func["name"],
                            "start_line": func["start_line"],
                            "lines": fn_lines,
                            "params": fn_params,
                            "exception": exception,
                            "message": (
                                f"Funktion {func['name']} (Zeile {func['start_line']}): "
                                f"{fn_params} Parameter > {PARAM_FAIL} — begründete Ausnahme "
                                f"{exception} (PASS mit Warnung)"
                            ),
                        }
                    )
                    stats["warnings"] += 1
                    summary["warnings"] += 1
                else:
                    summary["functions_over_7_params"] += 1
                    violations.append(
                        {
                            "kind": "function",
                            "level": "fail",
                            "crate": crate,
                            "path": rel_posix,
                            "name": func["name"],
                            "start_line": func["start_line"],
                            "lines": fn_lines,
                            "params": fn_params,
                            "message": (
                                f"Funktion {func['name']} (Zeile {func['start_line']}): "
                                f"{fn_params} Parameter > {PARAM_FAIL}"
                            ),
                        }
                    )
                    stats["failures"] += 1
                    summary["failures"] += 1

    return {
        "root": str(root),
        "crates": crate_stats,
        "violations": violations,
        "summary": summary,
    }


def format_report(report: dict, list_all: bool) -> str:
    lines: list[str] = []
    lines.append("Datei-/Funktionsbudget (Produktionscode; Tests/Testmodule ausgeschlossen)")
    for crate in sorted(report["crates"]):
        stats = report["crates"][crate]
        lines.append(
            f"[{crate}] Dateien={stats['files']} Prod-LOC={stats['prod_loc']} "
            f"max={stats['max_file']['lines']} ({stats['max_file']['path']}) "
            f"Warnungen={stats['warnings']} FAILs={stats['failures']}"
        )
        crate_violations = [v for v in report["violations"] if v["crate"] == crate]
        for violation in crate_violations:
            if violation["level"] == "fail" or list_all:
                location = violation["path"]
                if violation["kind"] == "function":
                    location = f"{violation['path']}:{violation['start_line']}"
                label = "FAIL" if violation["level"] == "fail" else "WARN"
                lines.append(f"  {label} {violation['kind']} {location} — {violation['message']}")
    summary = report["summary"]
    lines.append("Zusammenfassung:")
    lines.append(f"  Dateien > {FILE_WARN} LOC (Ziel): {summary['files_over_800']}")
    lines.append(f"  Dateien > {FILE_FAIL} LOC (FAIL): {summary['files_over_1000']}")
    lines.append(f"  Funktionen > {FN_WARN} Zeilen (Ziel): {summary['functions_over_60']}")
    lines.append(f"  Funktionen > {FN_FAIL} Zeilen (FAIL): {summary['functions_over_80']}")
    lines.append(f"  Funktionen > {PARAM_FAIL} Parameter (FAIL): {summary['functions_over_7_params']}")
    lines.append(
        f"  Parameter-Ausnahmen mit begründetem reason (Warnung/PASS): {summary['param_exceptions']}"
    )
    lines.append(
        f"  Gesamt: {summary['files']} Dateien, {summary['functions']} Funktionen, "
        f"{summary['failures']} FAILs, {summary['warnings']} Warnungen"
    )
    if summary["failures"]:
        lines.append("Ergebnis: FAIL (Exit 1)")
    else:
        lines.append("Ergebnis: OK")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Prüft das produktionsbezogene Datei-/Funktionsbudget (rust-idiomatic).",
    )
    default_root = Path(__file__).resolve().parent.parent
    parser.add_argument("--root", type=Path, default=default_root, help="Repository-Wurzel")
    parser.add_argument(
        "--list",
        action="store_true",
        help="listet alle Verstöße inkl. Warnungen (>800 LOC / >60 Zeilen)",
    )
    parser.add_argument("--json", action="store_true", help="maschinenlesbare JSON-Ausgabe")
    args = parser.parse_args(argv)

    root = args.root.resolve()
    if not (root / "crates").is_dir():
        print(f"Fehler: {root}/crates nicht gefunden", file=sys.stderr)
        return 2
    report = analyze_repo(root)
    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
    else:
        print(format_report(report, args.list))
    return 1 if report["summary"]["failures"] else 0


if __name__ == "__main__":
    sys.exit(main())
