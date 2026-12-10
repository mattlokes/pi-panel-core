#!/usr/bin/env python3
"""Build the effects engine (effects/, Rust) for meson.

    cargo-build.py CRATE_DIR TARGET_DIR OUTPUT

Runs `cargo build --release --lib` from CRATE_DIR, so that its
.cargo/config.toml (Debian's crate registry, offline) applies, with the cargo
target directory inside meson's build tree, and copies the static library to
OUTPUT.  Cargo decides itself what needs rebuilding.

CARGO (the cargo binary) and CARGO_BUILD_JOBS (default 2, for the Pi 4 CI
runner) are read from the environment.
"""

import os
import shutil
import subprocess
import sys


def main() -> int:
    if len(sys.argv) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    crate, target, output = (os.path.abspath(a) for a in sys.argv[1:])
    cargo = os.environ.get("CARGO", "cargo")
    jobs = os.environ.get("CARGO_BUILD_JOBS", "2")
    cmd = [cargo, "build", "--release", "--lib", "--offline",
           "--target-dir", target, "-j", jobs]
    result = subprocess.run(cmd, cwd=crate)
    if result.returncode != 0:
        return result.returncode
    built = os.path.join(target, "release", "libpipanel_effects.a")
    tmp = output + ".tmp"
    shutil.copyfile(built, tmp)
    os.replace(tmp, output)
    return 0


if __name__ == "__main__":
    sys.exit(main())
