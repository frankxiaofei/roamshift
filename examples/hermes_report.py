"""Analyze a verified receipt using the operator's installed Hermes CLI."""

from decimal import Decimal, ROUND_HALF_UP
import os
import re
import subprocess
import tempfile

from placement import log, require


def report(lines, size):
    require(lines > 0, "Cannot divide by zero")
    prompt = (
        f"A file has {lines} lines and {size} bytes. Calculate bytes per line. "
        "Round half up to two decimal places. Return only the number. Use no tools."
    )
    args = [
        "hermes", "chat", "--cli", "-Q", "--ignore-rules",
        "--max-turns", "1", "--source", "tool", "-q", prompt,
    ]
    allowed = ("HOME", "HERMES_HOME", "PATH", "LANG", "TMPDIR")
    env = {key: os.environ[key] for key in allowed if key in os.environ}
    with tempfile.TemporaryDirectory() as cwd:
        result = subprocess.run(
            args, env=env, cwd=cwd, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=150,
        )
    require(result.returncode == 0, "Hermes failed. Check your local profile and provider.")
    require("session_id:" in result.stderr, "Missing Hermes session receipt")
    answer = result.stdout.strip().splitlines()[-1:]
    require(answer and re.fullmatch(r"\d+\.\d{2}", answer[0]), "Expected a numeric reply")
    expected = (Decimal(size) / lines).quantize(Decimal("0.01"), rounding=ROUND_HALF_UP)
    log("hermes", bytes_per_line=answer[0], expected=str(expected))
    require(Decimal(answer[0]) == expected, "Incorrect model calculation")
