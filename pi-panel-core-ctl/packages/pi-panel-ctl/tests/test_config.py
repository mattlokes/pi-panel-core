"""panel.toml: loading, validation, and saves that keep a hand-edited file intact."""

from __future__ import annotations

import os
import stat
import tomllib

import pytest

from pi_panel_ctl.config import CtlConfig, resolve_path
from pi_panel_ctl.model import Rotation, RotationEntry, ValidationError

HAND_EDITED = """\
# My panel. Photos by day, nothing at night.
schema = 1
enabled = ["photos", "clock"]   # clock is the fallback
transition = "fade"

[clock]
# big and in the corner
enabled = true
size = 120
"""


def test_missing_file_gives_defaults(tmp_path):
    cfg = CtlConfig.load(tmp_path / "panel.toml")
    assert cfg.enabled == [] and cfg.transition == "fade"


@pytest.mark.parametrize("text, message", [
    ('enabled = ["a"\n', "panel.toml"),                       # TOML syntax error
    ("colour = 1\n", "unknown key(s): colour"),
    ("schema = 2\n", "newer than this pi-panel"),
    ('enabled = "photos"\n', "enabled must be a list"),
    ("default_seconds = 0\n", "default_seconds must be a number > 0"),
    ('transition = "wipe"\n', "transition must be fade or cut"),
    ("rotation = 3\n", "rotation must be [[rotation]] tables"),
    ('[[rotation]]\nname = "a"\nentries = [{app = "x", seconds = 0}]\n', "rotation 1: entry 0"),
    ('[[rotation]]\nname = "a"\n[[rotation]]\nname = "a"\n', "duplicate rotation 'a'"),
    ('[clock]\ncolour = "red"\n', "clock: unknown clock key"),
    ('[[schedule]]\nname = "n"\n', "schedule 1:"),
])
def test_bad_files_are_validation_errors_naming_the_file(tmp_path, text, message):
    path = tmp_path / "panel.toml"
    path.write_text(text)
    with pytest.raises(ValidationError) as exc:
        CtlConfig.load(path)
    assert str(path) in str(exc.value) and message in str(exc.value)


def test_save_keeps_comments_and_untouched_keys(tmp_path):
    path = tmp_path / "panel.toml"
    path.write_text(HAND_EDITED)
    cfg = CtlConfig.load(path)
    base = cfg.to_toml()
    cfg.enabled.append("cam")
    cfg.rotations["evening"] = Rotation("evening", (RotationEntry("clock", 30),))
    base = cfg.save(path, base)

    text = path.read_text()
    assert "# My panel. Photos by day, nothing at night." in text
    assert "# big and in the corner" in text
    assert 'entries = [{app = "clock", seconds = 30}]' in text   # inline, readable
    again = CtlConfig.load(path)
    assert again.enabled == ["photos", "clock", "cam"]
    assert again.clock.size == 120
    assert list(again.rotations) == ["evening"]
    assert base == again.to_toml()


def test_save_keeps_hand_edits_made_since_load(tmp_path):
    """ctl only writes what it changed: a key edited by hand since ctl loaded the
    file (and not changed by ctl) is left alone."""
    path = tmp_path / "panel.toml"
    path.write_text(HAND_EDITED)
    cfg = CtlConfig.load(path)
    base = cfg.to_toml()
    path.write_text(path.read_text().replace('transition = "fade"', 'transition = "cut"'))
    cfg.enabled.remove("clock")
    cfg.save(path, base)
    again = CtlConfig.load(path)
    assert again.transition == "cut" and again.enabled == ["photos"]


def test_removing_the_last_rotation_removes_the_table(tmp_path):
    path = tmp_path / "panel.toml"
    cfg = CtlConfig(rotations={"a": Rotation("a", (RotationEntry("x", 5),))})
    base = cfg.save(path)
    del cfg.rotations["a"]
    cfg.save(path, base)
    assert "rotation" not in tomllib.loads(path.read_text())


def test_new_file_has_schema_header_and_mode_0660(tmp_path):
    path = tmp_path / "sub" / "panel.toml"
    CtlConfig(enabled=["photos"]).save(path)
    text = path.read_text()
    assert text.startswith("# pi-panel's main configuration.")
    assert tomllib.loads(text)["schema"] == 1
    assert stat.S_IMODE(os.stat(path).st_mode) == 0o660   # group: the login users


def test_unparseable_file_is_kept_aside_on_save(tmp_path):
    path = tmp_path / "panel.toml"
    path.write_text("enabled = [\n")
    CtlConfig(enabled=["photos"]).save(path)
    assert (tmp_path / "panel.toml.bad").read_text() == "enabled = [\n"
    assert CtlConfig.load(path).enabled == ["photos"]


def test_resolve_path_prefers_panel_toml_and_falls_back_to_ctl_toml(tmp_path):
    assert resolve_path(tmp_path) == tmp_path / "panel.toml"
    (tmp_path / "ctl.toml").write_text("")
    assert resolve_path(tmp_path) == tmp_path / "ctl.toml"
    (tmp_path / "panel.toml").write_text("")
    assert resolve_path(tmp_path) == tmp_path / "panel.toml"


# --- [mqtt] -----------------------------------------------------------------

EXAMPLE = __import__("pathlib").Path(__file__).resolve().parents[3] / "panel.toml.example"


def test_shipped_example_loads():
    cfg = CtlConfig.load(EXAMPLE)
    assert cfg.enabled == ["immich", "now-playing", "webrtc-client"]
    assert cfg.mqtt_enabled() and cfg.mqtt["host"] == "mqtt.home.local"


def test_bad_mqtt_key_is_refused_at_load(tmp_path):
    path = tmp_path / "panel.toml"
    path.write_text("[mqtt]\nhost = 'b'\nprot = 1883\n")
    with pytest.raises(ValidationError, match=r"\[mqtt\] unknown key\(s\): prot"):
        CtlConfig.load(path)


@pytest.mark.parametrize("text, enabled", [
    ("", False),                                   # no table: no bridge
    ("[mqtt]\nhost = 'b'\n", True),                # a table means on
    ("[mqtt]\nenabled = false\n", False),
])
def test_mqtt_enabled(tmp_path, text, enabled):
    path = tmp_path / "panel.toml"
    path.write_text(text)
    assert CtlConfig.load(path).mqtt_enabled() is enabled


def test_saves_keep_the_mqtt_table(tmp_path):
    path = tmp_path / "panel.toml"
    path.write_text("[mqtt]\nhost = 'b'  # the broker\n\n[mqtt.homeassistant]\nenabled = false\n")
    cfg = CtlConfig.load(path)
    base = cfg.to_toml()
    cfg.enabled = ["photos"]
    cfg.save(path, base)
    assert "host = 'b'  # the broker" in path.read_text()
    again = CtlConfig.load(path)
    assert again.mqtt == {"host": "b", "homeassistant": {"enabled": False}}
    # A fresh file written from scratch carries it too.
    other = tmp_path / "other.toml"
    again.save(other)
    assert CtlConfig.load(other).mqtt == again.mqtt


EFFECTS_TOML = """\
enabled = ["photos"]

# Winter.
[effects]
skip_slots = ["cam"]   # video

[effects.snow]
enabled = true         # keep this comment
intensity = 80
shape = "dots"
size = 150

[effects.lights]
enabled = true
preset = "magic"
brightness = 60

[effects.bank]
enabled = true
plough = true
"""


def test_effects_table_with_preset(tmp_path):
    path = tmp_path / "panel.toml"
    path.write_text(EFFECTS_TOML)
    cfg = CtlConfig.load(path)
    fx = cfg.effects.to_compositor()
    assert fx["snow"] == {"enabled": True, "intensity": 80, "shape": "dots", "size": 150}
    assert fx["lights"]["bulb"] == "fairy" and fx["lights"]["sequence"] == "twinkle"
    assert fx["lights"]["brightness"] == 60          # the table wins over the preset
    assert fx["frost"]["enabled"] is False           # parts left out keep the defaults
    assert fx["bank"] == {"enabled": True, "max_height": 6, "plough": True}
    assert fx["skip_slots"] == ["cam"]
    assert cfg.effects.to_dict()["lights"]["preset"] == "magic"


def test_effects_merge_keeps_comments(tmp_path):
    path = tmp_path / "panel.toml"
    path.write_text(EFFECTS_TOML)
    cfg = CtlConfig.load(path)
    base = cfg.to_toml()
    cfg.effects = cfg.effects.merged({"snow": {"intensity": 30}})
    cfg.save(path, base)
    text = path.read_text()
    assert "# keep this comment" in text and "# video" in text and "# Winter." in text
    assert CtlConfig.load(path).effects.to_dict()["snow"]["intensity"] == 30


@pytest.mark.parametrize("toml, message", [
    ('[effects]\nsparkle = true\n', "unknown effects key"),
    ('[effects.snow]\ncolour = "red"\n', "unknown snow key"),
    ('[effects.frost]\nintensity = 0\n', "frost.intensity"),
    ('[effects.snow]\nshape = "stars"\n', "snow.shape"),
    ('[effects.snow]\nsize = 10\n', "snow.size"),
    ('[effects.bank]\nplough = 1\n', "bank.plough"),
    ('[effects.lights]\npreset = "disco"\n', "lights preset"),
    ('effects = 3\n', "effects must be a table"),
])
def test_effects_errors(tmp_path, toml, message):
    path = tmp_path / "panel.toml"
    path.write_text(toml)
    with pytest.raises(ValidationError, match=message):
        CtlConfig.load(path)
