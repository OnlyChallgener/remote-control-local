# Privacy & Virtual Display Stress Suite

Consolidated end-to-end stress runner for privacy screen and virtual display regressions. Runs with an isolated temporary `APPDATA` under `--out` and never mutates the real `%APPDATA%\remote-control\` directory.

## Usage

```sh
node tools/stress/privacy-vdisplay-stress.mjs --device <name-or-id> [options]
```

## Options

- `--device <name-or-id>`: Required. Target host resolved via `remote-control devices --json`.
- `--suite <s1-s5|golden|perm|all>`: Suite to run (default: `s1-s5`).
- `--exe <path>`: Path to local `remote-control.exe` (default: `target/fast/remote-control.exe`, fallback `target/release/remote-control.exe`).
- `--out <dir>`: Output directory for logs, `summary.json`, and isolated `APPDATA` (default: timestamped dir under `os.tmpdir()`).
- `--help`, `-h`: Print CLI usage and exit.

## Suites

- `s1-s5`: Interleaved add/remove with physical privacy (`S1`), rapid privacy toggle x3 (`S2`), slot 0 + 4 normal virtual display quota (`S3`), hard-kill grace reconnect (`S4`), and overlay display switching (`S5`).
- `golden`: Core regression checks `GP-1` through `GP-8` (mode retention, middle deletion, repeated toggles, add/remove under privacy, slot 0 quota, grace reuse, lock/unlock reconcile, overlay switching).
- `perm`: Suite A (`A1`–`A3` chained long-run and grace/post-grace disconnect) and Suite B (`B1`–`B4` `auto_privacy` x `remember_vdisp` matrix).
- `all`: Runs `s1-s5`, `golden`, and `perm` sequentially.
