#!/usr/bin/env python3
"""Counts how an agent changes files, from the sessions that Claude Code keeps.

    python3 scripts/usage.py                          the last 7 days
    python3 scripts/usage.py --days 0 DIR_OR_FILE...  all of these sessions

Prints numbers only, never a command or the content of a file. aed itself collects
nothing. Needs Python 3.9 and nothing else.
"""

import argparse
import datetime
import json
import re
import sys
from collections import Counter
from pathlib import Path

HEREDOC = re.compile(r"<<-?\s*(['\"]?)(\w+)\1[^\n]*\n(.*?)\n\s*\2(?=\n|\Z)", re.DOTALL)
PYTHON = re.compile(r"\bpython[\d.]*\b")
PYTHON_WRITES = re.compile(
    r"\.write_text\(|\.write_bytes\(|\.write\(|\.writelines\("
    r"|open\([^)]*,\s*(?:mode\s*=\s*)?['\"][rab+t]*[wax+]"
)
# The script looks at how often the text is there before it replaces it.
PYTHON_CHECKS = re.compile(
    r"\.count\(|\bassert\b|\.index\(|\bsubn\(|\bnot in\b|\bif\b[^\n]*\bin\b|raise\b|sys\.exit"
)
SED = re.compile(r"(?:^|[\s;&|(])g?sed\s+(?:-\S+\s+)*(?:-i|--in-place|-[a-zA-Z]*i)")
PERL = re.compile(r"(?:^|[\s;&|(])perl\s+(?:-\S+\s+)*-\S*i")
AED = re.compile(r"(?:^|[\s;&|(/])aed\s+(?:-\S+\s+(?:(?!apply|replace|retry)[^-\s]\S*\s+)?)*(apply|replace|retry)\b")
EXIT = re.compile(r"exit (?:code )?(\d+)", re.IGNORECASE)


def kind(command):
    """What the command changes files with, or None. And whether it checks."""
    # Text that is passed to another program is no command.
    outside = HEREDOC.sub(" ", command)
    if AED.search(outside):
        return "aed", True
    if PYTHON.search(outside) and PYTHON_WRITES.search(command):
        return "python", bool(PYTHON_CHECKS.search(command))
    if SED.search(outside):
        return "sed -i", False
    if PERL.search(outside):
        return "perl -i", False
    return None, False


def entries(path, since):
    """The parts of the messages of a session, with the lines that are no JSON
    left out."""
    with path.open(encoding="utf-8", errors="replace") as file:
        for line in file:
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if not isinstance(entry, dict):
                continue
            message = entry.get("message")
            content = message.get("content") if isinstance(message, dict) else None
            if not isinstance(content, list):
                continue
            try:
                time = datetime.datetime.fromisoformat(
                    str(entry.get("timestamp")).replace("Z", "+00:00")
                )
                is_old = since is not None and time < since
            except (ValueError, TypeError):
                is_old = False
            if not is_old:
                yield from (part for part in content if isinstance(part, dict))


def result_text(part):
    content = part.get("content")
    if isinstance(content, list):
        content = "\n".join(str(one.get("text", "")) for one in content if isinstance(one, dict))
    return str(content or "")


def count(paths, since):
    counts, exits = Counter(), Counter()
    seen = set()
    for path in paths:
        waiting = {}
        # Whether the last change with aed failed.
        has_failed = False
        for part in entries(path, since):
            if part.get("type") == "tool_use":
                call = part.get("id")
                # A session that was continued repeats the older messages.
                if call in seen:
                    continue
                seen.add(call)
                name, given = part.get("name"), part.get("input")
                if name in ("Edit", "MultiEdit", "Write", "NotebookEdit"):
                    counts["edit tools"] += 1
                command = given.get("command") if isinstance(given, dict) else None
                if name != "Bash" or not isinstance(command, str):
                    continue
                what, is_checked = kind(command)
                if what is None:
                    continue
                counts[what] += 1
                if what == "python" and not is_checked:
                    counts["unchecked"] += 1
                if what == "aed":
                    waiting[call] = has_failed
                elif has_failed:
                    counts["back"] += 1
                    has_failed = False
            elif part.get("type") == "tool_result" and part.get("tool_use_id") in waiting:
                is_retry = waiting.pop(part["tool_use_id"])
                has_failed = bool(part.get("is_error"))
                if not is_retry:
                    counts["first"] += 1
                    counts["first done"] += not has_failed
                if has_failed:
                    found = EXIT.search(result_text(part))
                    exits[found.group(1) if found else "none"] += 1
    return counts, exits


def share(part, whole):
    return f"{part:6} of {whole:<6} {100 * part / whole:5.1f} %" if whole else "     -"


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("paths", nargs="*", type=Path, help="default: ~/.claude/projects")
    parser.add_argument("--days", type=float, default=7, help="how far back, 0 for all")
    parser.add_argument("--json", action="store_true", help="print the numbers as JSON")
    options = parser.parse_args()
    since = None
    if options.days > 0:
        now = datetime.datetime.now(datetime.timezone.utc)
        since = now - datetime.timedelta(days=options.days)
    files = []
    for path in options.paths or [Path.home() / ".claude" / "projects"]:
        if path.is_dir():
            files += sorted(path.rglob("*.jsonl"))
        elif path.is_file():
            files.append(path)
        else:
            sys.exit(f"{path}: no such file or directory")
    if since is not None:
        files = [file for file in files if file.stat().st_mtime >= since.timestamp()]
    counts, exits = count(files, since)
    if options.json:
        print(json.dumps({"sessions": len(files), **counts, "exits": exits}, sort_keys=True))
        return
    commands = sum(counts[name] for name in ("aed", "python", "sed -i", "perl -i"))
    print(f"sessions                       {len(files):6}")
    print(f"commands that change files      {commands:6}")
    for name in ("aed", "python", "sed -i", "perl -i"):
        print(f"  {name:<28} {share(counts[name], commands)}")
    print(f"python without any check       {share(counts['unchecked'], counts['python'])}")
    print(f"aed done at the first try      {share(counts['first done'], counts['first'])}")
    print(f"after aed failed, another tool {share(counts['back'], counts['aed'])}")
    for code, number in sorted(exits.items()):
        print(f"  aed failed with exit {code:<7} {number:6}")
    print(f"built-in edit tools            {counts['edit tools']:6}")


if __name__ == "__main__":
    main()
