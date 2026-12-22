"""LabRemote Android release gates. No network or credentials are used for verification."""
from __future__ import annotations

import argparse
import hashlib
import os
import re
import shutil
import struct
import subprocess
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "com.rc.android.local.debug"
# Public signer certificate of the independently signed 1.3.7-local.1 APK.
PUBLIC_CERT = "f9f5004b69d161d7c1cb8b58e946712d7940f7688acd24cfed8d93b70722e17f"
VM = "com.rc.android.state.RcViewModel"
NATIVE = "com.rc.android.nativebridge.RcNative"
# Runtime calls get_method_id on the concrete callback object, not its interface.
# Original frame signature stays available; the key callback/ack are added, never substituted.
REQUIRED = {
    VM: {
        "onAudioPcm": ("(JIILjava/nio/ByteBuffer;)V", False),
        "onCursorPos": ("(JZII)V", False),
        "onStats": ("(JIIILjava/lang/String;)V", False),
        "onVideoFrame": ("(JIZIIJLjava/nio/ByteBuffer;)V", False),
        "onKeyVideoFrame": ("(JIIIJLjava/nio/ByteBuffer;J)V", False),
    },
    NATIVE: {"nativeKeyOutput": ("(JJ)V", True)},
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def mapping_names(path):
    # R8 can omit identity mappings. The final DEX, including declarations and
    # descriptors, is always checked; an absent identity line is never proof.
    owners = {c: c for c in REQUIRED}
    src = None
    seen = set()
    for ln in path.read_text("utf-8").splitlines():
        if not ln or ln.lstrip().startswith("#"):
            continue
        if not ln[0].isspace():
            pair = re.fullmatch(r"(\S+) -> (\S+):", ln)
            src = pair[1] if pair else None
            if src in REQUIRED:
                require(src not in seen, f"Duplicate mapping for {src}")
                seen.add(src)
                owners[src] = pair[2]
        elif src in REQUIRED:
            m = re.search(r"(?:^|\s)(\w+)\([^)]*\)(?::[\d:]+)? -> (\S+)$", ln)
            if m and m[1] in REQUIRED[src]:
                require(m[1] == m[2], f"R8 changed JNI name {src}.{m[1]} -> {m[2]}")
    require(bool(seen), "Mapping contains neither JNI boundary class (wrong or empty mapping)")
    require(owners[NATIVE] == NATIVE, "R8 renamed the fixed RcNative JNI class")
    return {"L" + c.replace(".", "/") + ";": orig for orig, c in owners.items()}


def dex_methods(b, owners):
    """Read definitions in class_data, not just names in the global reference pool."""
    require(b[:4] == b"dex\n" and b[4:8] in (b"035\0", b"037\0", b"038\0", b"039\0", b"040\0"),
            "Unsupported DEX in private APK")
    u16 = lambda o: struct.unpack_from("<H", b, o)[0]
    u32 = lambda o: struct.unpack_from("<I", b, o)[0]
    require(u32(32) == len(b) and u32(40) == 0x12345678, "Unexpected DEX header")
    def ul(o):
        val = 0
        for shift in range(0, 35, 7):
            x = b[o]; o += 1
            val |= (x & 127) << shift
            if x < 128:
                return val, o
        raise ValueError("Invalid DEX integer")
    def string(i):
        _, o = ul(u32(u32(60) + 4*i))
        # All boundary names/descriptors are ASCII; unrelated Unicode names cannot match.
        return b[o:b.index(b"\0", o)].decode("utf-8", "replace")
    def typ(i):
        return string(u32(u32(68) + 4*i))
    def proto(i):
        p = u32(76) + 12*i
        args = u32(p+8)
        return "(" + ("".join(typ(u16(args+4+2*j)) for j in range(u32(args))) if args else "") + ")" + typ(u32(p+4))
    for i in range(u32(96)):
        c = u32(100) + i*32
        cls = u32(c)
        name = typ(cls)
        if name not in owners:
            continue
        o = u32(c+24)
        if not o:
            continue
        counts = []
        for _ in range(4):
            v, o = ul(o); counts.append(v)
        for _ in range(counts[0]+counts[1]):
            _, o = ul(o); _, o = ul(o)
        for count in counts[2:]:
            idx = 0
            for _ in range(count):
                delta, o = ul(o); flags, o = ul(o); code, o = ul(o)
                idx += delta
                m = u32(92) + 8*idx
                require(u16(m) == cls, "Unexpected DEX method owner")
                yield owners[name], string(u32(m+4)), proto(u16(m+2)), flags, code


def verify_jni(apk, mapping):
    owners = mapping_names(mapping)
    found = set()
    with zipfile.ZipFile(apk) as z:
        dex = [p for p in z.infolist() if re.fullmatch(r"classes(?:[2-9]|[1-9][0-9]+)?\.dex", p.filename)]
        require(dex and len(dex)==len({p.filename for p in dex}), "Missing or duplicate packaged DEX files")
        for p in dex:
            for owner, name, desc, flags, code in dex_methods(z.read(p), owners):
                spec = REQUIRED[owner].get(name)
                if not spec or spec[0] != desc:
                    continue
                require(bool(flags & 0x100)==spec[1] and flags & 0x401 == 1 and bool(code) != spec[1],
                        f"JNI target is not public/concrete with the expected native flag: {owner}.{name}")
                require((owner,name) not in found, f"Duplicate JNI declaration: {owner}.{name}")
                found.add((owner,name))
    missing = sorted(f"{cls}.{name}{desc}" for cls, methods in REQUIRED.items()
                     for name,(desc,_) in methods.items() if (cls,name) not in found)
    require(not missing, "Missing actual DEX declaration: " + ", ".join(missing))
    print("R8/DEX: old frame, ticketed key frame and native key-output ACK signatures verified.")


def checked(args):
    return subprocess.run([str(x) for x in args], check=True, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, encoding="utf-8", errors="replace").stdout


def payload(apk):
    entries = {}
    with zipfile.ZipFile(apk) as z:
        for e in z.infolist():
            if e.is_dir():
                continue
            require(e.filename not in entries, "Duplicate APK payload entry")
            if re.fullmatch(r"META-INF/(?:MANIFEST\.MF|[^/]+\.(?:SF|RSA|DSA|EC))", e.filename, re.I):
                continue  # only JAR signature metadata; preserve all other META-INF resources.
            with z.open(e) as fp:
                entries[e.filename] = hashlib.file_digest(fp, "sha256").hexdigest()
    return entries


def metadata(apk, aapt):
    lines = checked([aapt, "dump", "badging", apk]).splitlines()
    package = next((x for x in lines if x.startswith("package: ")), "")
    m = dict(re.findall(r"(\w+)='([^']*)'", package))
    require(m.get("name")==PACKAGE and "application-debuggable" not in lines, "Wrong/debuggable APK")
    return m["versionName"], int(m["versionCode"])


def certificate(apk, signer):
    out = checked([*signer, "verify", "--verbose", "--print-certs", apk])
    digests = re.findall(r"(?im)^Signer #\d+ certificate SHA-256 digest:\s*([0-9a-f]{64})\s*$", out)
    require(len(digests)==1, "Expected exactly one verified APK signer")
    return digests[0].lower()


def same_signer(previous, current):
    require(previous == PUBLIC_CERT, "Previous APK is not the trusted private signer")
    require(current == previous, "Signer mismatch: this APK cannot upgrade the previous private APK")


def release(args):
    tools = args.build_tools.resolve()
    suffix = ".exe" if os.name=="nt" else ""
    aapt = tools/("aapt"+suffix)
    align = tools/("zipalign"+suffix)
    signer = ["java", "-jar", tools/"lib/apksigner.jar"]
    props = dict(l.split("=",1) for l in (ROOT/"local-build.properties").read_text().splitlines()
                 if "=" in l and not l.startswith("#"))
    version, serial = props["version"], int(props["serial"])
    old_cert = certificate(args.previous, signer)
    same_signer(old_cert, old_cert)
    _, old_code = metadata(args.previous, aapt)
    require(serial > old_code, "versionCode must strictly increase over the previous installed release")
    require(metadata(args.staged, aapt) == (version,serial), "Staging version differs from source")
    certificate(args.staged, signer)  # CI signer is authenticated by the CI path, never the user release signer.
    verify_jni(args.staged, args.mapping)
    with tempfile.TemporaryDirectory(prefix="labremote-sign-") as td:
        if args.signed:
            signed = Path(td)/"verified-candidate.apk"
            shutil.copyfile(args.signed, signed)
        else:
            signed = Path(td)/"verified-candidate.apk"
            cmd = [*signer, "sign", "--ks", args.keystore]
            if args.key_alias:
                cmd += ["--ks-key-alias", args.key_alias]
            # apksigner prompts on the operator's terminal. No password flags, history, logging or CI secrets.
            subprocess.run([str(x) for x in [*cmd, "--out", signed, args.staged]], check=True)
        same_signer(old_cert, certificate(signed, signer))
        require(metadata(signed, aapt) == (version, serial), "Signed APK identity/version mismatch")
        checked([align, "-c", "4", signed])
        require(payload(args.staged) == payload(signed), "Signed APK payload is not the tested CI APK")
        with signed.open("rb") as fp:
            digest = hashlib.file_digest(fp, "sha256").hexdigest()
        print(f"Verified {PACKAGE} v{version} ({serial}), certificate SHA-256 {old_cert}, APK SHA-256 {digest}")
        if args.dest:
            args.dest.mkdir(parents=True, exist_ok=True)
            name = f"LabRemote-v{version}-arm64.apk"
            out = args.dest/name
            # Atomically create the verified file without replacing another release.
            with tempfile.TemporaryDirectory(dir=args.dest, prefix=".release-") as stage:
                tmp = Path(stage)/name
                shutil.copyfile(signed, tmp)
                with tmp.open("rb") as fp:
                    require(hashlib.file_digest(fp, "sha256").hexdigest()==digest, "Copied APK checksum mismatch")
                signote = Path(stage)/(name+".sha256")
                signote.write_text(f"{digest}  {name}\n", encoding="ascii")
                side = out.with_suffix(".apk.sha256")
                require(not out.exists() and not side.exists(), "Release path already exists; not overwriting")
                os.link(signote, side)
                try:
                    os.link(tmp, out)
                except BaseException:
                    side.unlink()
                    raise
            print(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    j = modes.add_parser("jni")
    j.add_argument("--apk", required=True, type=Path)
    j.add_argument("--mapping", required=True, type=Path)
    r = modes.add_parser("release")
    for flag in ("staged", "mapping", "previous", "build-tools"):
        r.add_argument("--"+flag, required=True, type=Path)
    candidates = r.add_mutually_exclusive_group(required=True)
    candidates.add_argument("--signed", type=Path, help="Existing locally signed candidate to verify")
    candidates.add_argument("--keystore", type=Path, help="Used only by apksigner locally (interactive password)")
    r.add_argument("--key-alias")
    r.add_argument("--dest", type=Path, help="Publish only after all checks pass; never replace files")
    a = parser.parse_args()
    if a.mode=="jni":
        verify_jni(a.apk, a.mapping)
    else:
        require(a.signed or a.dest, "--dest is required when signing a new candidate")
        require(not a.signed or not a.key_alias, "--key-alias only applies to local signing")
        release(a)


if __name__=="__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, IndexError, zipfile.BadZipFile, struct.error,
            subprocess.CalledProcessError) as err:
        raise SystemExit(f"Release gate failed: {err}")
