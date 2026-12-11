"""ctld end to end: fake compositor + fake systemd, real Varlink in between."""

from __future__ import annotations

import asyncio
import json
import os
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Any, Callable

import pytest

from pi_panel_varlink import Broadcaster, Client, Interface, Server, VarlinkError, load_interface

from pi_panel_ctl.config import CtlConfig
from pi_panel_ctl.daemon import Ctl
from pi_panel_ctl.units import FakeUnits

from .fake_compositor import FakeCompositor

CTL = "io.pipanel.Ctl"


async def until(predicate: Callable[[], bool], timeout: float = 3.0) -> None:
    deadline = asyncio.get_running_loop().time() + timeout
    while not predicate():
        if asyncio.get_running_loop().time() > deadline:
            raise AssertionError("condition not reached in time")
        await asyncio.sleep(0.01)


def write_registry(path: Path, packages: dict[str, dict[str, Any]]) -> None:
    path.write_text(json.dumps({"version": 1, "packages": {
        name: {"name": name, **entry} for name, entry in packages.items()}}))


@pytest.fixture
def workdir(monkeypatch):
    d = Path(tempfile.mkdtemp(prefix="pc", dir="/tmp"))
    monkeypatch.setenv("PI_PANEL_RUNTIME_DIR", str(d / "run"))
    yield d
    shutil.rmtree(d, ignore_errors=True)


class Panel:
    """ctld wired to a fake compositor and fake units, serving its socket."""

    def __init__(self, workdir: Path, packages: dict[str, dict[str, Any]], enabled: list[str],
                 **config: Any) -> None:
        self.dir = workdir
        self.registry = workdir / "packages.json"
        self.config_path = workdir / "panel.toml"
        write_registry(self.registry, packages)
        CtlConfig(enabled=enabled, **config).save(self.config_path)
        self.comp_path = str(workdir / "comp.varlink")
        self.ctl_path = str(workdir / "ctl.varlink")
        self.compositor = FakeCompositor(self.comp_path)
        self.units = FakeUnits()
        self.ctl: Ctl | None = None
        self.runner: asyncio.Task | None = None

    async def __aenter__(self) -> "Panel":
        await self.compositor.start()
        self.ctl = Ctl(config_path=self.config_path, registry_path=self.registry,
                       units=self.units, compositor_address=self.comp_path)
        await self.ctl.serve(self.ctl_path)
        self.runner = asyncio.create_task(self.ctl.run())
        await until(lambda: self.ctl.compositor.online)
        return self

    async def __aexit__(self, *exc: object) -> None:
        self.runner.cancel()
        with pytest.raises(asyncio.CancelledError):
            await self.runner
        await self.ctl.close()
        await self.compositor.stop()

    @property
    def client(self) -> Client:
        return Client(self.ctl_path)

    async def call(self, method: str, params: dict | None = None) -> dict:
        return await self.client.call(f"{CTL}.{method}", params)


APPS = {
    "photos": {"kind": "app", "version": "1.0"},
    "clock": {"kind": "app"},
    "cam": {"kind": "app"},
    "mqtt": {"kind": "plugin"},
}


async def test_startup_starts_enabled_units_and_registers_app_slots(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "clock", "mqtt"]) as p:
        await until(lambda: set(p.compositor.slots) == {"photos", "clock", "welcome"})
        assert p.units.state("pi-panel-app@photos.service") == "active"
        assert p.units.state("pi-panel-plugin@mqtt.service") == "active"
        assert p.units.state("pi-panel-app@cam.service") != "active"
        assert p.compositor.slots["photos"]["match_unit"] == "pi-panel-app@photos.service"


async def test_rotation_shows_first_mapped_app(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "clock"]) as p:
        await until(lambda: "clock" in p.compositor.slots)
        p.compositor.map("clock")
        p.compositor.map("photos")
        # implicit default rotation: enabled apps in order -> photos first
        await until(lambda: p.compositor.active == "photos")
        state = (await p.call("GetState"))["state"]
        assert state["showing"] == "photos" and state["reason"] == "rotation"


async def test_timed_show_then_back(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "cam"]) as p:
        await until(lambda: "cam" in p.compositor.slots)
        p.compositor.map("photos")
        p.compositor.map("cam")
        await until(lambda: p.compositor.active == "photos")
        token = (await p.call("Show", {"app": "cam", "seconds": 0.3, "priority": 5}))["token"]
        await until(lambda: p.compositor.active == "cam")
        state = (await p.call("GetState"))["state"]
        assert state["reason"] == "hold" and state["holds"][0]["token"] == token
        await until(lambda: p.compositor.active == "photos")


async def test_hold_waits_for_window(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "cam"]) as p:
        await until(lambda: "cam" in p.compositor.slots)
        p.compositor.map("photos")
        await until(lambda: p.compositor.active == "photos")
        await p.call("Show", {"app": "cam"})
        await asyncio.sleep(0.1)
        assert p.compositor.active == "photos"     # not mapped yet: no switch attempted
        p.compositor.map("cam")
        await until(lambda: p.compositor.active == "cam")


async def test_switch_to_overrides_an_untimed_hold(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "clock", "cam"]) as p:
        await until(lambda: "cam" in p.compositor.slots)
        for app in ("photos", "clock", "cam"):
            p.compositor.map(app)
        await p.call("Show", {"app": "cam", "priority": 10})     # e.g. music playing
        await until(lambda: p.compositor.active == "cam")
        await p.call("SwitchTo", {"app": "clock"})                # in the rotation: no hold
        await until(lambda: p.compositor.active == "clock")
        state = (await p.call("GetState"))["state"]
        assert (state["reason"], state["holds"]) == ("rotation", [])
        with pytest.raises(VarlinkError) as exc:
            await p.call("SwitchTo", {"app": "nope"})
        assert exc.value.error == f"{CTL}.NoSuchApp"


async def test_errors(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        with pytest.raises(VarlinkError) as exc:
            await p.call("Show", {"app": "nope"})
        assert exc.value.error == f"{CTL}.NoSuchApp"
        with pytest.raises(VarlinkError) as exc:
            await p.call("Release", {"token": "zzz"})
        assert exc.value.error == f"{CTL}.NoSuchHold"
        with pytest.raises(VarlinkError) as exc:
            await p.call("SetRotation", {"rotation": {"name": "r", "entries": [
                {"app": "ghost", "seconds": 5}]}})
        assert exc.value.error == f"{CTL}.InvalidRotation"
        with pytest.raises(VarlinkError) as exc:
            await p.call("SetSchedule", {"schedule": {
                "name": "x", "days": "daily", "start": "07:00", "end": "08:00",
                "action": "show", "app": "ghost", "priority": 0}})
        assert exc.value.error == f"{CTL}.InvalidSchedule"
        with pytest.raises(VarlinkError) as exc:
            await p.call("Show", {"app": "photos", "seconds": -1})
        assert exc.value.error == "org.varlink.service.InvalidParameter"


async def test_rotation_and_schedule_config_is_persisted(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "clock"]) as p:
        await p.call("SetRotation", {"rotation": {"name": "evening", "entries": [
            {"app": "clock", "seconds": 30}]}})
        await p.call("SelectRotation", {"name": "evening"})
        await p.call("SetSchedule", {"schedule": {
            "name": "night", "days": "daily", "start": "23:00", "end": "06:30",
            "action": "power_off", "priority": 10}})
        rots = await p.call("GetRotations")
        assert rots["selected"] == "evening"
        assert {r["name"] for r in rots["rotations"]} == {"evening", "default"}
    saved = CtlConfig.load(workdir / "panel.toml")
    assert saved.selected_rotation == "evening"
    assert "evening" in saved.rotations and "default" not in saved.rotations  # implicit one not saved
    assert [s.name for s in saved.schedules] == ["night"]


async def test_enable_and_disable_package(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        await p.call("EnablePackage", {"name": "cam", "enabled": True})
        await until(lambda: "cam" in p.compositor.slots)
        assert p.units.state("pi-panel-app@cam.service") == "active"
        await p.call("EnablePackage", {"name": "cam", "enabled": False})
        await until(lambda: "cam" not in p.compositor.slots)
        assert p.units.state("pi-panel-app@cam.service") == "inactive"
    assert CtlConfig.load(workdir / "panel.toml").enabled == ["photos"]


async def test_restart_package_reports_unit_failure(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        await p.call("RestartPackage", {"name": "photos"})
        assert ("restart", "pi-panel-app@photos.service") in p.units.jobs
        p.units.fail.add("pi-panel-app@clock.service")
        with pytest.raises(VarlinkError) as exc:
            await p.call("RestartPackage", {"name": "clock"})
        assert exc.value.error == f"{CTL}.UnitFailed"


async def test_rescan_picks_up_new_packages(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "new"]) as p:
        assert "new" not in p.compositor.slots
        write_registry(p.registry, {**APPS, "new": {"kind": "app"}})
        apps = (await p.call("Rescan"))["apps"]
        assert "new" in {a["name"] for a in apps}
        await until(lambda: "new" in p.compositor.slots)


async def test_compositor_restart_reregisters_slots(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "clock"]) as p:
        await until(lambda: set(p.compositor.slots) == {"photos", "clock", "welcome"})
        await p.compositor.stop()
        await until(lambda: not p.ctl.compositor.online)
        assert (await p.call("GetState"))["state"]["compositor_online"] is False
        # BindsTo= stops the Wayland clients with the compositor.
        for unit in ("pi-panel-app@photos.service", "pi-panel-welcome.service"):
            p.units.set_state(unit, "inactive")

        p.compositor = FakeCompositor(p.comp_path)   # a fresh compositor knows nothing
        await p.compositor.start()
        await until(lambda: set(p.compositor.slots) == {"photos", "clock", "welcome"}, timeout=5)
        # ...and ctl starts them again.
        await until(lambda: p.units.state("pi-panel-app@photos.service") == "active")
        await until(lambda: p.units.state("pi-panel-welcome.service") == "active")


async def test_subscribe_streams_state_changes(workdir):
    async with Panel(workdir, APPS, enabled=["photos", "clock"]) as p:
        stream = p.client.call_more(f"{CTL}.Subscribe")
        snap = (await anext(stream))["event"]
        assert snap["kind"] == "snapshot" and {a["name"] for a in snap["apps"]} == set(APPS)
        await until(lambda: "photos" in p.compositor.slots)
        p.compositor.map("photos")
        for _ in range(20):
            event = (await asyncio.wait_for(anext(stream), 3))["event"]
            if event["state"]["showing"] == "photos":
                break
        else:
            pytest.fail("never saw photos on screen")
        await stream.aclose()


async def test_app_visibility_is_pushed_to_app_socket(workdir):
    """An app with `varlink = true` hears SetVisible as it is shown/hidden."""
    packages = {**APPS, "photos": {"kind": "app", "varlink": True}}
    seen: list[bool] = []
    iface = Interface(load_interface("io.pipanel.App"))

    async def set_visible(call):
        seen.append(call.param("visible", bool))

    async def list_actions(call):
        return {"actions": [{"name": "next", "label": "Next photo"}]}

    iface.add_method("SetVisible", set_visible)
    iface.add_method("ListActions", list_actions)
    app_server = Server(product="photos", version="1")
    app_server.add_interface(iface)
    sock = Path(os.environ["PI_PANEL_RUNTIME_DIR"]) / "apps" / "photos" / "socket"
    sock.parent.mkdir(parents=True)
    await app_server.start(str(sock))
    try:
        async with Panel(workdir, packages, enabled=["photos", "clock"]) as p:
            await until(lambda: "clock" in p.compositor.slots)
            p.compositor.map("photos")
            p.compositor.map("clock")
            await until(lambda: seen[-1:] == [True])
            await p.call("Show", {"app": "clock"})
            await until(lambda: seen[-1:] == [False])
            await until(lambda: any(a["name"] == "photos" and a["interfaces"] == ["io.pipanel.App"]
                                    for a in p.ctl.apps_list()))
            photos = next(a for a in (await p.call("ListApps"))["apps"] if a["name"] == "photos")
            assert photos["socket"] == str(sock)
    finally:
        await app_server.close()


async def test_power_follows_schedule(workdir):
    """A power_off rule that is active all day blanks the display."""
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        await p.call("SetSchedule", {"schedule": {
            "name": "always", "days": "daily", "start": "00:00", "end": "23:59",
            "action": "power_off", "priority": 1}})
        await until(lambda: p.compositor.power is False)
        token = (await p.call("Show", {"app": "photos", "priority": 5}))["token"]
        await until(lambda: p.compositor.power is True)
        await p.call("Release", {"token": token})
        await until(lambda: p.compositor.power is False)


# --- the welcome screen -------------------------------------------------------

WELCOME_UNIT = "pi-panel-welcome.service"


async def test_welcome_slot_and_unit_are_always_there(workdir):
    async with Panel(workdir, APPS, enabled=[]) as p:
        await until(lambda: "welcome" in p.compositor.slots)
        assert p.compositor.slots["welcome"]["match_unit"] == WELCOME_UNIT
        assert p.units.state(WELCOME_UNIT) == "active"
        # Not a package: never listed, never unregistered as "uninstalled".
        assert "welcome" not in [a["name"] for a in (await p.call("ListApps"))["apps"]]
        await p.call("Rescan")
        assert "welcome" in p.compositor.slots


async def test_welcome_shows_when_nothing_else_can(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        await until(lambda: "welcome" in p.compositor.slots and "photos" in p.compositor.slots)
        p.compositor.map("photos")
        p.compositor.map("welcome")
        await until(lambda: p.compositor.active == "photos")
        # The only app's window goes: the welcome screen, not black.
        p.compositor.unmap("photos")
        await until(lambda: p.compositor.active == "welcome")
        state = (await p.call("GetState"))["state"]
        assert state["showing"] is None and state["reason"] == "none"
        # It comes back: welcome hands over.
        p.compositor.map("photos")
        await until(lambda: p.compositor.active == "photos")


async def test_welcome_returns_when_the_last_app_is_disabled(workdir):
    async with Panel(workdir, APPS, enabled=[]) as p:
        await until(lambda: "welcome" in p.compositor.slots)
        p.compositor.map("welcome")
        await until(lambda: p.compositor.active == "welcome")
        await p.call("EnablePackage", {"name": "photos", "enabled": True})
        await until(lambda: "photos" in p.compositor.slots)
        p.compositor.map("photos")
        await until(lambda: p.compositor.active == "photos")
        await p.call("EnablePackage", {"name": "photos", "enabled": False})
        await until(lambda: p.compositor.active == "welcome")


async def test_power_off_schedule_beats_the_welcome_screen(workdir):
    async with Panel(workdir, APPS, enabled=[]) as p:
        await until(lambda: "welcome" in p.compositor.slots)
        await p.call("SetSchedule", {"schedule": {
            "name": "always", "days": "daily", "start": "00:00", "end": "23:59",
            "action": "power_off", "priority": 1}})
        await until(lambda: p.compositor.power is False)
        p.compositor.map("welcome")   # the fake activates a first window itself
        p.compositor.switches.clear()
        await asyncio.sleep(0.1)
        assert p.compositor.power is False and p.compositor.switches == []


async def test_a_package_named_welcome_is_ignored(workdir):
    async with Panel(workdir, {**APPS, "welcome": {"kind": "app"}}, enabled=["welcome"]) as p:
        await until(lambda: "welcome" in p.compositor.slots)
        assert p.compositor.slots["welcome"]["match_unit"] == WELCOME_UNIT
        assert p.units.state("pi-panel-app@welcome.service") == "unknown"


# --- CheckConfig ---------------------------------------------------------------

async def test_check_config_reports_package_checks_and_panel_toml(workdir):
    fail = f"{sys.executable} -c \"import sys; sys.exit('bad url in config.toml')\""
    ok = f"{sys.executable} -c \"print('fine')\""
    packages = {**APPS,
                "photos": {"kind": "app", "path": str(workdir), "check": fail},
                "clock": {"kind": "app", "path": str(workdir), "check": ok}}
    async with Panel(workdir, packages, enabled=["photos", "clock", "nothere"]) as p:
        results = (await p.call("CheckConfig"))["results"]
        assert results[0] == {"name": "panel.toml", "status": "ok", "detail": ""}
        by_name = {r["name"]: r for r in results}
        assert by_name["photos"]["status"] == "failed"
        assert "bad url" in by_name["photos"]["detail"]
        assert by_name["clock"] == {"name": "clock", "status": "ok", "detail": "fine"}
        assert by_name["nothere"]["status"] == "warning"

        # A hand edit that Reload would refuse still shows up.
        path = workdir / "panel.toml"
        path.write_text(path.read_text() + "\ncolour = 1\n")
        results = (await p.call("CheckConfig"))["results"]
        assert results[0]["status"] == "failed" and "colour" in results[0]["detail"]


def test_interface_files_parse_with_varlinkctl(tmp_path):
    """The .varlink files are served verbatim, so they must be valid IDL."""
    varlinkctl = shutil.which("varlinkctl")
    if not varlinkctl:
        pytest.skip("varlinkctl not installed")
    import subprocess
    from importlib.resources import files

    for text in (files("pi_panel_ctl.interfaces").joinpath("io.pipanel.Ctl.varlink").read_text(),
                 load_interface("io.pipanel.App")):
        f = tmp_path / "x.varlink"
        f.write_text(text)
        result = subprocess.run([varlinkctl, "validate-idl", str(f)], capture_output=True, text=True)
        assert result.returncode == 0, result.stderr


async def test_rotate_false_apps_stay_out_of_the_implicit_rotation(workdir):
    packages = {**APPS, "cam": {"kind": "app", "rotate": False}}
    async with Panel(workdir, packages, enabled=["photos", "cam"]) as p:
        default = next(r for r in (await p.call("GetRotations"))["rotations"]
                       if r["name"] == "default")
        assert [e["app"] for e in default["entries"]] == ["photos"]
        await until(lambda: "cam" in p.compositor.slots)   # still registered and running
        p.compositor.map("photos")
        p.compositor.map("cam")
        await until(lambda: p.compositor.active == "photos")
        await p.call("Show", {"app": "cam", "seconds": 0.3})   # ...and shown on request
        await until(lambda: p.compositor.active == "cam")
        await until(lambda: p.compositor.active == "photos")


CLOCK_ON = {"enabled": True, "format": "%a %H:%M", "position": "top_right", "size": 0}


async def test_clock_is_applied_persisted_and_reapplied(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        # Default: off, which is what the compositor starts with: nothing to send.
        await asyncio.sleep(0.1)
        assert p.compositor.clock_calls == []
        reply = await p.call("SetClock", {"enabled": True, "format": "%a %H:%M",
                                          "position": "top_right"})
        assert reply["clock"] == CLOCK_ON
        await until(lambda: p.compositor.clock == CLOCK_ON)
        assert (await p.call("GetState"))["state"]["clock"] == CLOCK_ON
        # Omitted fields are kept.
        await p.call("SetClock", {"size": 48})
        await until(lambda: p.compositor.clock["size"] == 48)
        assert p.compositor.clock["format"] == "%a %H:%M"
        # A restarted compositor forgets the clock; ctl puts it back.
        p.compositor.reset_clock()
        await until(lambda: p.compositor.clock == {**CLOCK_ON, "size": 48})
    saved = CtlConfig.load(workdir / "panel.toml").clock
    assert saved.to_dict() == {**CLOCK_ON, "size": 48}


async def test_clock_from_config_is_applied_at_startup(workdir):
    from pi_panel_ctl.model import ClockSettings
    async with Panel(workdir, APPS, enabled=["photos"],
                     clock=ClockSettings.from_dict(CLOCK_ON)) as p:
        await until(lambda: p.compositor.clock == CLOCK_ON)


async def test_clock_validation(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        for bad in ({"format": ""}, {"format": "%c" * 40}, {"size": 5}, {"size": 2000},
                    {"size": True}, {"position": "middle"}, {"enabled": "yes"}):
            with pytest.raises(VarlinkError) as exc:
                await p.call("SetClock", bad)
            assert exc.value.error == f"{CTL}.InvalidClock", bad
        assert (await p.call("GetState"))["state"]["clock"]["enabled"] is False


async def test_clock_refused_by_compositor_is_not_retried_in_a_loop(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        p.compositor.clock_unavailable = True
        await p.call("SetClock", {"enabled": True})
        await until(lambda: len(p.compositor.clock_calls) == 1)
        await p.call("Next")        # more reconcile passes
        await asyncio.sleep(0.2)
        assert len(p.compositor.clock_calls) == 1
        # A different setting is a new attempt.
        p.compositor.clock_unavailable = False
        await p.call("SetClock", {"size": 40})
        await until(lambda: p.compositor.clock["enabled"] is True)


# --- panel.toml: Reload ------------------------------------------------------

async def test_reload_applies_a_hand_edit(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        path = workdir / "panel.toml"
        path.write_text(path.read_text().replace('enabled = ["photos"]',
                                                 'enabled = ["photos", "cam"]'))
        await p.call("Reload")
        await until(lambda: "cam" in p.compositor.slots)
        assert p.units.state("pi-panel-app@cam.service") == "active"


async def test_reload_refuses_a_bad_file_and_keeps_running_config(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        path = workdir / "panel.toml"
        good = path.read_text()
        path.write_text(good + "\ncolour = 1\n")
        with pytest.raises(VarlinkError) as exc:
            await p.call("Reload")
        assert exc.value.error == f"{CTL}.InvalidConfig"
        assert "colour" in exc.value.parameters["message"]
        assert p.ctl.config.enabled == ["photos"]
        assert p.units.state("pi-panel-app@photos.service") == "active"


async def test_varlink_change_keeps_comments_in_panel_toml(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        path = workdir / "panel.toml"
        path.write_text("# my notes\n" + path.read_text())
        await p.call("Reload")
        await p.call("EnablePackage", {"name": "cam", "enabled": True})
    text = (workdir / "panel.toml").read_text()
    assert "# my notes" in text
    assert CtlConfig.load(workdir / "panel.toml").enabled == ["photos", "cam"]


# --- the MQTT bridge unit -----------------------------------------------------

MQTT_UNIT = "pi-panel-mqtt.service"


def edit_mqtt(path: Path, table: str) -> None:
    text = path.read_text().split("[mqtt]")[0]
    path.write_text(text + table)


async def test_mqtt_unit_follows_panel_toml(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        path = workdir / "panel.toml"
        await until(lambda: p.units.state(MQTT_UNIT) == "inactive")
        assert ("start", MQTT_UNIT) not in p.units.jobs          # no [mqtt]: no bridge

        edit_mqtt(path, "[mqtt]\nhost = 'broker'\n")
        await p.call("Reload")
        assert p.units.state(MQTT_UNIT) == "active"

        p.units.jobs.clear()
        await p.call("EnablePackage", {"name": "cam", "enabled": True})
        assert not [j for j in p.units.jobs if j[1] == MQTT_UNIT]   # unchanged: left alone

        edit_mqtt(path, "[mqtt]\nhost = 'other-broker'\n")
        await p.call("Reload")
        assert ("restart", MQTT_UNIT) in p.units.jobs             # changed: restarted

        edit_mqtt(path, "[mqtt]\nenabled = false\nhost = 'other-broker'\n")
        await p.call("Reload")
        assert p.units.state(MQTT_UNIT) == "inactive"


async def test_bad_mqtt_table_is_refused_by_reload(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        path = workdir / "panel.toml"
        edit_mqtt(path, "[mqtt]\nhost = 'broker'\n")
        await p.call("Reload")
        edit_mqtt(path, "[mqtt]\nhost = 'broker'\nport = 'x'\n")
        with pytest.raises(VarlinkError) as exc:
            await p.call("Reload")
        assert "port must be an integer" in exc.value.parameters["message"]
        assert p.units.state(MQTT_UNIT) == "active"
        assert p.ctl.config.mqtt == {"host": "broker"}


async def test_effects_are_applied_persisted_and_reapplied(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        # Default: all off, as the compositor starts: nothing to send.
        await asyncio.sleep(0.1)
        assert p.compositor.effects_calls == []
        reply = await p.call("SetEffects", {"snow": {"enabled": True, "intensity": 70},
                                            "lights": {"enabled": True, "preset": "vintage"},
                                            "skip_slots": ["cam"]})
        assert reply["effects"]["lights"]["preset"] == "vintage"
        assert reply["effects"]["lights"]["bulb"] == "c9"
        await until(lambda: p.compositor.effects["snow"]
                    == {"enabled": True, "intensity": 70, "shape": "flakes", "size": 100})
        # The compositor gets whole parts, resolved, with no preset.
        lights = p.compositor.effects["lights"]
        assert lights["bulb"] == "c9" and lights["sequence"] == "fade" and "preset" not in lights
        assert p.compositor.effects["skip_slots"] == ["cam"]
        state = (await p.call("GetState"))["state"]
        assert state["effects"]["snow"]["intensity"] == 70
        # Omitted fields are kept; changing a lights field drops the preset.
        await p.call("SetEffects", {"lights": {"sequence": "twinkle"}})
        await until(lambda: p.compositor.effects["lights"]["sequence"] == "twinkle")
        assert p.compositor.effects["lights"]["bulb"] == "c9"
        # A restarted compositor forgets them; ctl puts them back.
        p.compositor.reset_effects()
        await until(lambda: p.compositor.effects["snow"]["enabled"] is True)
    saved = CtlConfig.load(workdir / "panel.toml").effects.to_dict()
    assert saved["snow"] == {"enabled": True, "intensity": 70, "shape": "flakes", "size": 100}
    assert saved["lights"]["sequence"] == "twinkle" and "preset" not in saved["lights"]


async def test_effects_validation(workdir):
    async with Panel(workdir, APPS, enabled=["photos"]) as p:
        for bad in ({"snow": {"intensity": 5}}, {"snow": {"intensity": 101}},
                    {"frost": {"enabled": "yes"}}, {"lights": {"bulb": "neon"}},
                    {"lights": {"preset": "disco"}}, {"bank": {"max_height": 30}}, {"bank": {"plough": "yes"}},
                    {"max_fps": 500}, {"max_flakes": -1}, {"skip_slots": [""]},
                    {"snow": {"shape": "stars"}}, {"snow": {"size": 400}}):
            with pytest.raises(VarlinkError) as exc:
                await p.call("SetEffects", bad)
            assert exc.value.error == f"{CTL}.InvalidEffects", bad
        assert (await p.call("GetState"))["state"]["effects"]["snow"]["enabled"] is False
