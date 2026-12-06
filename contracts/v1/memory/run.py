#!/usr/bin/env python3
"""Run the memory wire and domain contract tests against the workspace crate."""

from pathlib import Path
import subprocess


def main():
    root = Path(__file__).resolve().parents[3]
    workspace = root if (root / "Cargo.toml").is_file() else root / "rust"
    subprocess.run(
        ["cargo", "test", "--locked", "--offline", "-p", "dostoevsky-memory", "--test", "contracts"],
        cwd=workspace,
        check=True,
    )


if __name__ == "__main__":
    main()
