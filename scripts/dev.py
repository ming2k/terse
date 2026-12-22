"""Shared entry point for worktree setup, graph checks, Git hooks, and with-optics.sh."""

import os
from pathlib import Path
import subprocess
import sys

from lib import optics


def worktree(command, expected=None):
    if command == "setup":
        branch = optics.run("git", "rev-parse", "--abbrev-ref", "HEAD", capture=True)
        if branch not in ("main", "local"):
            raise ValueError("setup requires main or local")
        if (
            optics.run(
                "git",
                "config",
                "--default",
                ".githooks",
                "--get",
                "core.hooksPath",
                capture=True,
            )
            != ".githooks"
        ):
            raise ValueError(
                "Custom core.hooksPath detected. Integrate .githooks manually before setup."
            )
        config = optics.cargo_config()
        if branch == "local" and not config.exists():
            template = optics.ROOT / ".cargo/optics-local.toml"
            with config.open("xb") as output:
                output.write(template.read_bytes())
    local = optics.local_checkout()
    mode = "local" if local else "release"
    if expected and expected != mode:
        raise ValueError(
            f"expected {expected}, found {mode}; check the worktree Cargo configuration"
        )
    resolved = optics.resolve_optics(local, refresh=command == "setup")
    if command == "setup":
        optics.run("git", "config", "extensions.worktreeConfig", "true")
        optics.run("git", "config", "--worktree", "core.hooksPath", ".githooks")
    print(mode, local or " ".join(resolved))


def main(command="", *args):
    if command in ("setup", "doctor") and not args:
        worktree(command)
    elif command == "verify-graph" and not args:
        worktree(command, "release")
    elif command == "mode" and not args:
        print("local" if optics.local_checkout() else "release")
    elif command == "ci-optics" and len(args) == 1:
        src = Path(args[0]).resolve()
        tag, revision = optics.resolve_optics(None)
        optics.compile_release(
            src, src / "build", Path("/usr/local"), tag, revision, os.environ
        )
    elif command == "exec" and args:
        env = optics.build_env(optics.local_checkout(), for_command=True)
        env["TERSE_OPTICS_READY"] = "1"
        os.execvpe(args[0], args, env)
    else:
        raise ValueError(
            "use setup, doctor, verify-graph, mode, ci-optics <src>, or with-optics.sh COMMAND [ARGS...]"
        )


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except subprocess.CalledProcessError as error:
        print(error, file=sys.stderr)
        sys.exit(error.returncode)
    except (OSError, ValueError) as error:
        sys.exit(f"terse: {error}")
