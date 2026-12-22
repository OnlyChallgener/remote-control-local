"""Print the UDID of an available iPad on the closest supported iOS runtime."""

import json
import subprocess
import sys


def version(value):
    parts = tuple(map(int, value.split(".")))
    return parts + (0,) * (3 - len(parts))


sdk = subprocess.check_output(
    ["xcrun", "--sdk", "iphonesimulator", "--show-sdk-version"], text=True
).strip()
listing = json.loads(subprocess.check_output(["xcrun", "simctl", "list", "-j"]))
candidates = []
for runtime in listing["runtimes"]:
    identifier = runtime["identifier"]
    if not runtime["isAvailable"] or ".SimRuntime.iOS-" not in identifier:
        continue
    release = version(runtime["version"])
    if release > version(sdk):
        continue
    for device in listing["devices"].get(identifier, []):
        if device["isAvailable"] and device["name"].startswith("iPad"):
            candidates.append((release, runtime["name"], device["name"], device["udid"]))
if not candidates:
    sys.exit(f"No available iPad simulator with an iOS runtime at or below SDK {sdk}")
_, runtime, name, udid = max(candidates)
print(f"Simulator SDK {sdk}: using {name} on {runtime} ({udid})", file=sys.stderr)
print(udid)
