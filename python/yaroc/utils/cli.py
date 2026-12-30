import argparse
import importlib.metadata
import os
import sys
import tomllib
from pathlib import Path
from typing import Any

from ..rs import find_config_file


def get_version() -> str:
    try:
        return importlib.metadata.version("yaroc")
    except importlib.metadata.PackageNotFoundError:
        return "unknown"


def parse_daemon_args(
    prog: str,
    description: str,
    default_config: str,
    argv: list[str] | None = None,
) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog=prog, description=description)
    parser.add_argument(
        "-c",
        "--config",
        metavar="PATH",
        default=None,
        help=(
            f"Path to configuration file (default: searches ./{default_config}, "
            f"then platform config directory)"
        ),
    )
    parser.add_argument(
        "-V",
        "--version",
        action="version",
        version=f"%(prog)s {get_version()}",
    )
    return parser.parse_args(argv)


def config_search_paths(filename: str) -> list[Path]:
    paths: list[Path] = [Path.cwd() / filename]
    if sys.platform == "win32":
        appdata = os.environ.get("APPDATA")
        if appdata:
            paths.append(Path(appdata) / "yaroc" / filename)
        userprofile = os.environ.get("USERPROFILE")
        if userprofile:
            paths.append(Path(userprofile) / ".config" / "yaroc" / filename)
    else:
        xdg_config_home = os.environ.get("XDG_CONFIG_HOME")
        if xdg_config_home:
            paths.append(Path(xdg_config_home) / "yaroc" / filename)
        else:
            home = os.environ.get("HOME")
            if home:
                paths.append(Path(home) / ".config" / "yaroc" / filename)
    return paths


def load_config_or_exit(
    default_filename: str,
    explicit_path: str | None = None,
) -> tuple[Path, dict[str, Any]]:
    if explicit_path is not None:
        config_path = Path(explicit_path)
        if not config_path.is_file():
            print(f"Error: Config file not found: {config_path}", file=sys.stderr)
            sys.exit(1)
    else:
        config_path = Path(find_config_file(default_filename))
        if not config_path.is_file():
            searched = "\n".join(f"  - {p}" for p in config_search_paths(default_filename))
            print(
                f"Error: Config file '{default_filename}' not found.\n"
                f"Searched:\n{searched}\n"
                f"Create one from conf/{default_filename}.example or pass --config <PATH>.",
                file=sys.stderr,
            )
            sys.exit(1)

    try:
        with open(config_path, "rb") as f:
            data = tomllib.load(f)
    except tomllib.TOMLDecodeError as err:
        print(f"Error: Invalid TOML in {config_path}: {err}", file=sys.stderr)
        sys.exit(1)
    except OSError as err:
        print(f"Error: Unable to read config file {config_path}: {err}", file=sys.stderr)
        sys.exit(1)

    return config_path, data
