"""Windows target lint from Unix hosts.

Runs clippy for the Windows target to catch cfg(windows) compile and lint
failures. Clippy only type-checks, so no Windows SDK, linker, or C toolchain is
needed: just the Rust standard library for the target.
"""

import argparse
import subprocess
import sys


TARGET = "x86_64-pc-windows-msvc"


def lint_commands() -> list[list[str]]:
    return [
        ["rustup", "target", "add", TARGET],
        # --tests also checks Windows-only test code, which Unix builds never compile.
        [
            "cargo",
            "clippy",
            "--bin",
            "goat-herdr",
            "--tests",
            "--locked",
            "--target",
            TARGET,
            "--",
            "-D",
            "warnings",
        ],
    ]


def lint() -> None:
    for command in lint_commands():
        subprocess.run(command, check=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("lint", help="Run clippy for the Windows target")
    parser.parse_args()
    try:
        lint()
    except OSError as error:
        print(error, file=sys.stderr)
        return 1
    except subprocess.CalledProcessError as error:
        return error.returncode
    return 0


if __name__ == "__main__":
    sys.exit(main())
