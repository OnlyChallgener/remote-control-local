"""Check the iOS callback field order and exported symbol sets across Rust, C and Swift."""

import re
from pathlib import Path


app = Path(__file__).resolve().parents[1]
root = app.parents[1]
rust = (root / "crates/rc-ios/src/lib.rs").read_text(encoding="utf-8")
header = (app / "RcCore/include/rc_core.h").read_text(encoding="utf-8")
swift = (app / "RemoteControl/Core/RcBridge.swift").read_text(encoding="utf-8")


def require_equal(label, actual, expected):
    if actual != expected:
        raise SystemExit(f"{label} mismatch:\n  actual:   {actual}\n  expected: {expected}")


rust_table = rust.split("pub struct RcCallbacks {", 1)[1].split("\n}", 1)[0]
c_table = header.split("typedef struct RcCallbacks {", 1)[1].split("} RcCallbacks;", 1)[0]
rust_fields = re.findall(r"^\s*pub (ctx|on_\w+):", rust_table, re.M)
c_fields = re.findall(r"(?:void\s+\*(ctx);|\(\*(on_\w+)\))", c_table)
c_fields = [a or b for a, b in c_fields]
require_equal("Rust / C callback order", rust_fields, c_fields)
swift_fields = re.findall(r"\bcb\.(ctx|on_\w+)\s*=", swift)
require_equal("Swift callback initialization", sorted(swift_fields), sorted(c_fields))

rust_exports = re.findall(r'extern "C" fn (rc_\w+)\(', rust)
rust_exports += re.findall(r"^(?:string_call|engine_call)!\((rc_\w+)", rust, re.M)
c_exports = re.findall(r"^\s*(?:void|bool|char\s*\*)\s*(rc_\w+)\s*\(", header, re.M)
require_equal("Rust / C exports", sorted(rust_exports), sorted(c_exports))
print(f"{len(c_fields)} callback fields and {len(c_exports)} exported symbols agree")
