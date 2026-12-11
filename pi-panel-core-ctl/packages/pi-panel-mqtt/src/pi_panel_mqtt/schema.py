"""The MQTT contract: every topic and payload shape, in one place.

State topics are retained, and published only when they change:

    <base>/<device>/availability             online/offline  the bridge (MQTT last will)
    <base>/<device>/ctl/availability         online/offline  pi-panel-ctl reachable
    <base>/<device>/compositor/availability  online/offline  the display server, as ctl sees it
    <base>/<device>/state                    JSON io.pipanel.Ctl State
    <base>/<device>/apps                     JSON [App]
    <base>/<device>/rotations                JSON {"selected": ..., "rotations": [names]}
    <base>/<device>/app/<name>/actions       JSON [{name, label}] from the app's io.pipanel.App

Command topics are never retained (a retained command re-fires at every
broker reconnect):

    command/show                  app name, or JSON {"app", "seconds"?, "priority"?}: a hold
    command/switch                app name: show it now, as a person picks (the select)
    command/release               hold token
    command/next, command/previous
    command/rotation/paused       ON / OFF
    command/rotation/select       rotation name
    command/app/<name>/restart
    command/app/<name>/enabled    ON / OFF
    command/app/<name>/action/<action>
    command/clock                 JSON {"enabled"?, "format"?, "position"?, "size"?}
    command/clock/enabled         ON / OFF
    command/clock/format          strftime(3) format, e.g. %H:%M
    command/clock/position        top_left, top_right, bottom_left, bottom_right, center
    command/clock/size            text height in px; 0 = automatic
    command/effects               JSON, as io.pipanel.Ctl.SetEffects, e.g. {"snow": {"intensity": 70}}
    command/effects/snow/enabled    ON / OFF
    command/effects/snow/intensity  10-100
    command/effects/snow/shape      flakes, dots
    command/effects/snow/size       50-300 (% of the original flake sizes)
    command/effects/bank/enabled    ON / OFF (the snow bank)
    command/effects/bank/plough     ON / OFF (a snow plough clears the bank)
    command/effects/frost/enabled   ON / OFF
    command/effects/frost/intensity 10-100
    command/effects/lights/enabled  ON / OFF
    command/effects/lights/preset   vintage, wonderland, magic (custom: no change)
    command/effects/lights/bulb     incandescent, c9, led, fairy
    command/effects/lights/style    scalloped, roof, natural
    command/effects/lights/palette  multi, warm, redgreen, ice
    command/effects/lights/sequence steady, alternating, fade, chase, breathing, twinkle
    command/effects/lights/speed    normal, fast
    command/effects/lights/brightness 10-100

The clock overlay's and the effects' settings are part of the state topic
(`clock`, `effects`).

    command/result                JSON outcome of the last command (not retained)
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Any

ONLINE = "online"
OFFLINE = "offline"
ON = "ON"
OFF = "OFF"
CLOCK_POSITIONS = ("top_left", "top_right", "bottom_left", "bottom_right", "center")
CLOCK_KEYS = ("enabled", "format", "position", "size")
SNOW_SHAPES = ("flakes", "dots")
# The lights' choices (ctl checks them too). "custom" is what ctl reports
# once a field changed without a preset; as a command it changes nothing.
LIGHT_PRESETS = ("vintage", "wonderland", "magic", "custom")
LIGHT_CHOICES = {
    "bulb": ("incandescent", "c9", "led", "fairy"),
    "style": ("scalloped", "roof", "natural"),
    "palette": ("multi", "warm", "redgreen", "ice"),
    "sequence": ("steady", "alternating", "fade", "chase", "breathing", "twinkle"),
    "speed": ("normal", "fast"),
}
EFFECTS_KEYS = ("snow", "frost", "lights", "bank", "skip_slots", "max_fps", "max_flakes")
# command/effects/<part>/<field>, and how its payload is read.
EFFECT_FIELDS = {
    ("snow", "enabled"): "on", ("snow", "intensity"): "int", ("snow", "shape"): "text",
    ("snow", "size"): "int",
    ("bank", "enabled"): "on", ("bank", "plough"): "on",
    ("frost", "enabled"): "on", ("frost", "intensity"): "int",
    ("lights", "enabled"): "on", ("lights", "preset"): "preset", ("lights", "brightness"): "int",
    **{("lights", key): "text" for key in ("bulb", "style", "palette", "sequence", "speed")},
}


@dataclass(frozen=True, slots=True)
class Topics:
    base: str = "pi-panel"
    device_id: str = "unknown"

    @property
    def prefix(self) -> str:
        return f"{self.base}/{self.device_id}"

    # --- state (retained) ------------------------------------------------
    @property
    def availability(self) -> str:
        return f"{self.prefix}/availability"

    @property
    def ctl_availability(self) -> str:
        return f"{self.prefix}/ctl/availability"

    @property
    def compositor_availability(self) -> str:
        return f"{self.prefix}/compositor/availability"

    @property
    def state(self) -> str:
        return f"{self.prefix}/state"

    @property
    def apps(self) -> str:
        return f"{self.prefix}/apps"

    @property
    def rotations(self) -> str:
        return f"{self.prefix}/rotations"

    def app_actions(self, app: str) -> str:
        return f"{self.prefix}/app/{app}/actions"

    # --- commands (never retained) ---------------------------------------
    @property
    def command_prefix(self) -> str:
        return f"{self.prefix}/command/"

    @property
    def command_wildcard(self) -> str:
        return f"{self.prefix}/command/#"

    def command(self, *parts: str) -> str:
        return self.command_prefix + "/".join(parts)

    @property
    def result(self) -> str:
        return self.command("result")


def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def encode(payload: Any) -> bytes:
    return json.dumps(payload, separators=(",", ":"), sort_keys=True).encode()


def result_payload(command: str, request: str, ok: bool, detail: Any = None) -> bytes:
    """Outcome of one command, including ctl's error name and parameters."""
    return encode({"command": command, "request": request, "ok": ok,
                   "detail": detail, "ts": now_iso()})
