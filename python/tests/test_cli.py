from pathlib import Path

import pytest

from yaroc.utils.cli import (
    config_search_paths,
    get_version,
    load_config_or_exit,
    parse_daemon_args,
)


def test_parse_daemon_args_defaults():
    ns = parse_daemon_args("yarocd", "YAROC daemon", "yarocd.toml", [])
    assert ns.config is None


def test_parse_daemon_args_explicit_config():
    ns_long = parse_daemon_args(
        "yarocd", "YAROC daemon", "yarocd.toml", ["--config", "/tmp/a.toml"]
    )
    assert ns_long.config == "/tmp/a.toml"

    ns_short = parse_daemon_args("yarocd", "YAROC daemon", "yarocd.toml", ["-c", "/tmp/b.toml"])
    assert ns_short.config == "/tmp/b.toml"


def test_parse_daemon_args_version(capsys):
    with pytest.raises(SystemExit) as exc:
        parse_daemon_args("yarocd", "YAROC daemon", "yarocd.toml", ["--version"])
    assert exc.value.code == 0
    out = capsys.readouterr().out
    assert "yarocd" in out
    assert get_version() in out


def test_load_config_missing_default_exits_cleanly(tmp_path, monkeypatch, capsys):
    monkeypatch.chdir(tmp_path)
    xdg_dir = tmp_path / "xdg"
    xdg_dir.mkdir()
    monkeypatch.setenv("XDG_CONFIG_HOME", str(xdg_dir))

    with pytest.raises(SystemExit) as exc:
        load_config_or_exit("does-not-exist.toml")
    assert exc.value.code == 1

    err = capsys.readouterr().err
    assert "Config file 'does-not-exist.toml' not found" in err
    for searched in config_search_paths("does-not-exist.toml"):
        assert str(searched) in err
    assert "conf/does-not-exist.toml.example" in err


def test_load_config_explicit_missing_does_not_fallback(tmp_path, monkeypatch, capsys):
    xdg_dir = tmp_path / "xdg"
    yaroc_dir = xdg_dir / "yaroc"
    yaroc_dir.mkdir(parents=True)
    (yaroc_dir / "yarocd.toml").write_text('log_level = "debug"\n')
    monkeypatch.setenv("XDG_CONFIG_HOME", str(xdg_dir))

    missing = tmp_path / "definitely-missing-yarocd.toml"
    with pytest.raises(SystemExit) as exc:
        load_config_or_exit("yarocd.toml", explicit_path=str(missing))
    assert exc.value.code == 1

    err = capsys.readouterr().err
    assert str(missing) in err


def test_load_config_invalid_toml_exits_cleanly(tmp_path, capsys):
    bad_toml = tmp_path / "bad.toml"
    bad_toml.write_text("invalid = [unclosed\n")

    with pytest.raises(SystemExit) as exc:
        load_config_or_exit("yarocd.toml", explicit_path=str(bad_toml))
    assert exc.value.code == 1

    err = capsys.readouterr().err
    assert "Invalid TOML" in err
    assert str(bad_toml) in err


def test_load_config_valid_returns_path_and_dict(tmp_path):
    cfg_file = tmp_path / "yarocd.toml"
    cfg_file.write_text('log_level = "debug"\n')

    loaded_path, data = load_config_or_exit("yarocd.toml", explicit_path=str(cfg_file))
    assert loaded_path == Path(cfg_file)
    assert data == {"log_level": "debug"}
