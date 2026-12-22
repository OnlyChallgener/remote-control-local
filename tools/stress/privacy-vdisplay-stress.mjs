#!/usr/bin/env node
import fs from 'fs';
import os from 'os';
import path from 'path';
import { fileURLToPath } from 'url';
import { spawn, execFileSync } from 'child_process';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..', '..');
const VALID_SUITES = new Set(['s1-s5', 'golden', 'perm', 'all']);

const USAGE = `Usage: node tools/stress/privacy-vdisplay-stress.mjs --device <name-or-id> [options]

Options:
  --device <name-or-id>  Target host device name or ID (resolved via \`remote-control devices --json\`)
  --suite <name>         Suite to run: s1-s5 | golden | perm | all (default: s1-s5)
  --exe <path>           Path to local remote-control.exe
                         (default: repo target/fast/remote-control.exe, fallback target/release/remote-control.exe)
  --out <dir>            Output directory for logs, summary JSON, and isolated APPDATA
                         (default: timestamped directory under os.tmpdir())
  --help, -h             Show this help message and exit
`;

function parseArgs(argv) {
  const opts = { device: '', suite: 's1-s5', exe: '', out: '', help: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--help' || a === '-h') {
      opts.help = true;
    } else if (a === '--device' && i + 1 < argv.length) {
      opts.device = argv[++i];
    } else if (a.startsWith('--device=')) {
      opts.device = a.slice('--device='.length);
    } else if (a === '--suite' && i + 1 < argv.length) {
      opts.suite = argv[++i].toLowerCase();
    } else if (a.startsWith('--suite=')) {
      opts.suite = a.slice('--suite='.length).toLowerCase();
    } else if (a === '--exe' && i + 1 < argv.length) {
      opts.exe = argv[++i];
    } else if (a.startsWith('--exe=')) {
      opts.exe = a.slice('--exe='.length);
    } else if (a === '--out' && i + 1 < argv.length) {
      opts.out = argv[++i];
    } else if (a.startsWith('--out=')) {
      opts.out = a.slice('--out='.length);
    } else {
      throw new Error(`Unknown or incomplete argument: ${a}`);
    }
  }
  return opts;
}

function defaultExePath() {
  const fast = path.join(REPO_ROOT, 'target', 'fast', 'remote-control.exe');
  if (fs.existsSync(fast)) return fast;
  return path.join(REPO_ROOT, 'target', 'release', 'remote-control.exe');
}

function makeTimestamp() {
  return new Date().toISOString().replace(/[:.]/g, '-');
}

function resolveDeviceId(exe, query) {
  const raw = execFileSync(exe, ['devices', '--json'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
  const parsed = JSON.parse(raw);
  const list = Array.isArray(parsed) ? parsed : (Array.isArray(parsed.devices) ? parsed.devices : []);
  const q = query.trim();
  const qLower = q.toLowerCase();

  const exactId = list.find(d => String(d.id || '').toLowerCase() === qLower);
  if (exactId) return { id: exactId.id, name: exactId.name || exactId.id };

  const exactName = list.find(d => String(d.name || '').toLowerCase() === qLower);
  if (exactName) return { id: exactName.id, name: exactName.name || exactName.id };

  const prefixId = list.filter(d => String(d.id || '').toLowerCase().startsWith(qLower));
  if (prefixId.length === 1) return { id: prefixId[0].id, name: prefixId[0].name || prefixId[0].id };

  const msg = list.length
    ? list.map(d => `  - ${d.name || '(unnamed)'} (${String(d.id || '').slice(0, 12)})`).join('\n')
    : '  (no devices returned)';
  throw new Error(`Could not uniquely resolve device "${q}". Available devices:\n${msg}`);
}

const sleep = ms => new Promise(r => setTimeout(r, ms));

function parseSlots(vlist) {
  const out = [];
  for (const line of String(vlist || '').split(/\r?\n/)) {
    const m = line.match(/^\s*#?(\d+)\s+(.*)$/);
    if (m) out.push({ slot: Number(m[1]), line: line.trim() });
  }
  return out;
}

function hasSlot0(vlist) {
  return /^\s*#?0\s+/m.test(vlist) || String(vlist || '').includes('隐私屏');
}

function escapePsSingle(s) {
  return String(s).replace(/'/g, "''");
}

function escapeRegExp(s) {
  return String(s).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function createHarness({ exe, deviceId, deviceKey, outDir, isolatedAppData }) {
  const isolatedRcDir = path.join(isolatedAppData, 'remote-control');
  const isolatedVdispFile = path.join(isolatedRcDir, 'vdisplay-view.txt');
  fs.mkdirSync(outDir, { recursive: true });
  fs.mkdirSync(isolatedRcDir, { recursive: true });

  let remoteExe = '';
  let remoteHelperLog = '';
  let baseSnap = null;

  function resetIsolatedPrefs() {
    for (const f of ['vdisplay-view.txt', 'quality.txt', 'audio.txt', 'window.txt']) {
      const p = path.join(isolatedRcDir, f);
      if (fs.existsSync(p)) fs.unlinkSync(p);
    }
  }

  function setIsolatedPref(opts = {}) {
    const {
      autoPrivacy = 0,
      lockDisc = 0,
      remVdisp = 0,
      rem = '',
      dpi = '{}',
      remDpi = 0,
      phys = 1,
    } = opts;
    const primaryDev = baseSnap?.primaryDeviceName || '\\\\.\\DISPLAY1';
    const [wStr, hStr] = (baseSnap?.primaryRes || '1920x1080').split('x');
    const row = [
      deviceId,
      primaryDev,
      0,
      0,
      Number(wStr) || 1920,
      Number(hStr) || 1080,
      60,
      autoPrivacy,
      lockDisc,
      remVdisp,
      rem,
      dpi,
      remDpi,
      phys ? 0 : 1,
    ].join('\t');
    fs.writeFileSync(isolatedVdispFile, row + '\n', 'utf8');
  }

  function remoteExec(psScript, timeoutMs = 25000) {
    return new Promise(resolve => {
      const p = spawn(exe, ['exec', deviceId, '--timeout', String(Math.ceil(timeoutMs / 1000)), '--stdin'], {
        stdio: ['pipe', 'pipe', 'pipe'],
      });
      let out = '';
      let err = '';
      p.stdout.on('data', d => { out += d.toString('utf8'); });
      p.stderr.on('data', d => { err += d.toString('utf8'); });
      p.stdin.write(psScript);
      p.stdin.end();
      let timedOut = false;
      const t = setTimeout(() => {
        timedOut = true;
        try { p.kill('SIGKILL'); } catch {}
      }, timeoutMs + 5000);
      p.on('close', code => {
        clearTimeout(t);
        resolve({ code, timedOut, out: out.trim(), err: err.trim() });
      });
    });
  }

  async function discoverRemotePaths() {
    const r = await remoteExec(`
$ErrorActionPreference = 'SilentlyContinue'
$procExe = (Get-CimInstance Win32_Process -Filter "Name='remote-control.exe'" | Where-Object { $_.ExecutablePath } | Select-Object -First 1 -ExpandProperty ExecutablePath)
if (-not $procExe) { $procExe = (Get-Command remote-control.exe -ErrorAction SilentlyContinue).Source }
if (-not $procExe) {
  $cand = Join-Path $env:USERPROFILE 'Desktop\\remote-control.exe'
  if (Test-Path -LiteralPath $cand) { $procExe = $cand }
}
$hlog = Join-Path $env:APPDATA 'remote-control\\helper.log'
Write-Output "REMOTE_EXE=$procExe"
Write-Output "REMOTE_LOG=$hlog"
`);
    remoteExe = ((r.out.match(/REMOTE_EXE=(.*)/) || [])[1] || '').trim();
    remoteHelperLog = ((r.out.match(/REMOTE_LOG=(.*)/) || [])[1] || '').trim();
    if (!remoteExe) {
      throw new Error('Could not locate remote-control.exe on target host');
    }
  }

  async function wakeDisplay() {
    await remoteExec(`
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class WakeHelper {
    [DllImport("kernel32.dll")]
    public static extern uint SetThreadExecutionState(uint esFlags);
    [DllImport("user32.dll")]
    public static extern void mouse_event(uint dwFlags, int dx, int dy, uint dwData, UIntPtr dwExtraInfo);
}
"@
[WakeHelper]::SetThreadExecutionState(0x00000003) | Out-Null
[WakeHelper]::mouse_event(0x0001, 2, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 120
[WakeHelper]::mouse_event(0x0001, -2, 0, 0, [UIntPtr]::Zero)
Write-Output "WOKEN"
`);
  }

  async function vdispList() {
    const r = await remoteExec(`& '${escapePsSingle(remoteExe)}' vdisplay list 2>&1 | Out-String`);
    return r.out;
  }

  async function vdispAdd(w, h, hz = 60) {
    const r = await remoteExec(`& '${escapePsSingle(remoteExe)}' vdisplay add ${w} ${h} ${hz} 2>&1 | Out-String`);
    return r.out;
  }

  async function vdispClose(slot) {
    const r = await remoteExec(`& '${escapePsSingle(remoteExe)}' vdisplay close ${slot} 2>&1 | Out-String`);
    return r.out;
  }

  async function cleanupAllVdisp() {
    for (let pass = 0; pass < 6; pass++) {
      const list = await vdispList();
      const slots = parseSlots(list);
      if (slots.length === 0) break;
      for (const s of slots) {
        await vdispClose(s.slot);
      }
      await sleep(700);
    }
  }

  async function snapshot() {
    const r = await remoteExec(`
$ErrorActionPreference = 'SilentlyContinue'
$logon = @(Get-Process -Name 'LogonUI' | ForEach-Object { "$($_.Id)" }) -join ','
$ovl = @(Get-CimInstance Win32_Process -Filter "Name='remote-control.exe'" | Where-Object { $_.CommandLine -match 'privacy-overlay' }).Count
$svc = (Get-Service -Name 'remote-control' -ErrorAction SilentlyContinue).Status
$vlist = (& '${escapePsSingle(remoteExe)}' vdisplay list 2>&1 | Out-String).Trim()
Add-Type -AssemblyName System.Windows.Forms
$allScreens = @([System.Windows.Forms.Screen]::AllScreens)
$screens = @($allScreens | ForEach-Object { "$($_.DeviceName):$($_.Bounds.Width)x$($_.Bounds.Height):P=$($_.Primary)" })
$logLines = 0
if (Test-Path -LiteralPath '${escapePsSingle(remoteHelperLog)}') {
  $logLines = (Get-Content -LiteralPath '${escapePsSingle(remoteHelperLog)}' | Measure-Object -Line).Lines
}
Write-Output "LOGON=[$logon]"
Write-Output "OVL=$ovl"
Write-Output "SVC=$svc"
Write-Output "SCREEN_COUNT=$($allScreens.Count)"
Write-Output "SCREENS=$($screens -join ' ; ')"
Write-Output "LOG_LINES=$logLines"
Write-Output "VLIST_START"
Write-Output $vlist
Write-Output "VLIST_END"
`);
    const out = r.out;
    const logonMatch = out.match(/LOGON=\[([^\]]*)\]/);
    const screenCount = Number((out.match(/SCREEN_COUNT=(\d+)/) || [])[1] ?? -1);
    const screens = (out.match(/SCREENS=(.*)/) || [])[1] ?? '';
    const ovl = Number((out.match(/OVL=(\d+)/) || [])[1] ?? -1);
    const svc = ((out.match(/SVC=(\S+)/) || [])[1] ?? '').trim();
    const logLines = Number((out.match(/LOG_LINES=(\d+)/) || [])[1] ?? 0);
    const vlistMatch = out.match(/VLIST_START\r?\n([\s\S]*?)\r?\nVLIST_END/);
    const vlist = vlistMatch ? vlistMatch[1].trim() : '';

    const primaryEntry = screens.split(/\s*;\s*/).find(s => /:P=True$/i.test(s)) || screens.split(/\s*;\s*/)[0] || '';
    const pm = primaryEntry.match(/^(.*):(\d+x\d+):P=/i);
    const primaryDeviceName = pm ? pm[1] : '';
    const primaryShortName = primaryDeviceName.replace(/^\\\\\.\\/, '');
    const primaryRes = pm ? pm[2] : '';
    const physActive = primaryDeviceName ? screens.includes(`${primaryDeviceName}:`) : screenCount > 0;
    const locked = Boolean(logonMatch && logonMatch[1].trim().length > 0);
    const isHeadless = screenCount === 0 || (screenCount === 1 && !primaryDeviceName);

    return {
      screenCount,
      screens,
      primaryDeviceName,
      primaryShortName,
      primaryRes,
      physActive,
      isHeadless,
      locked,
      logonPids: logonMatch ? logonMatch[1].trim() : '',
      ovl,
      svc,
      logLines,
      vlist,
      slots: parseSlots(vlist),
      raw: out,
    };
  }

  async function helperDelta(fromLine, saveTag = '') {
    const r = await remoteExec(`
$ErrorActionPreference = 'SilentlyContinue'
$p = '${escapePsSingle(remoteHelperLog)}'
if (-not (Test-Path -LiteralPath $p)) { Write-Output "TOTAL=0"; exit 0 }
$lines = Get-Content -LiteralPath $p
$total = $lines.Count
Write-Output "TOTAL=$total"
if ($total -gt ${fromLine}) {
  $lines[${fromLine}..($total - 1)] -join "\`n"
}
`);
    const m = r.out.match(/^TOTAL=(\d+)\r?\n?([\s\S]*)$/);
    const total = m ? Number(m[1]) : fromLine;
    const delta = m ? m[2] : '';
    if (saveTag) {
      fs.writeFileSync(path.join(outDir, `${saveTag}_helper_delta.log`), delta, 'utf8');
    }
    const lines = delta.split(/\r?\n/);
    const rc87 = lines.filter(l => /rc=87|ERROR_INVALID_PARAMETER/i.test(l));
    const rc31 = lines.filter(l => /rc=31|ERROR_GEN_FAILURE/i.test(l));
    const rc1610 = lines.filter(l => /rc=1610|ERROR_BAD_CONFIGURATION/i.test(l));
    const ccdPinMissing = lines.filter(l => /ccd_pin_missing/i.test(l));
    const zombieLease = lines.filter(l => /zombie|stale lease|orphaned lease|lease.*leak/i.test(l));
    const overlayErrs = lines.filter(l => /privacy[-_ ]overlay.*(err|fail|panic|timeout)|overlay.*(err|fail|panic|timeout)/i.test(l));
    const errs = lines.filter(l => /calibrate mode.*failed|apply_ccd_plan|capture stopped|capture ended|panic|failed:/i.test(l));
    return {
      total,
      delta,
      counts: {
        rc87: rc87.length,
        rc31: rc31.length,
        rc1610: rc1610.length,
        ccdPinMissing: ccdPinMissing.length,
        zombieLease: zombieLease.length,
        overlayErrs: overlayErrs.length,
      },
      rc87,
      errs,
    };
  }

  function startView(caseName, seconds) {
    const scriptPath = path.join(outDir, `${caseName}.cmd`);
    const logPath = path.join(outDir, `${caseName}.log`);
    fs.writeFileSync(scriptPath, '', 'utf8');
    const logStream = fs.createWriteStream(logPath, { flags: 'w' });
    let combined = '';
    let exited = false;
    let exitCode = null;
    let exitSignal = null;

    const args = ['view', deviceId];
    if (deviceKey) args.push('--key', deviceKey);
    args.push('--seconds', String(seconds), '--script', scriptPath);

    const proc = spawn(exe, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, APPDATA: isolatedAppData },
    });
    proc.stdout.on('data', d => { const s = d.toString('utf8'); combined += s; logStream.write(s); });
    proc.stderr.on('data', d => { const s = d.toString('utf8'); combined += s; logStream.write(s); });

    const done = new Promise(resolve => {
      proc.on('close', (code, signal) => {
        exited = true;
        exitCode = code;
        exitSignal = signal;
        logStream.end();
        resolve({ code, signal });
      });
    });

    function sendCmd(cmd) {
      if (!exited) fs.appendFileSync(scriptPath, cmd + '\n', 'utf8');
    }

    function killHard() {
      if (!exited && proc.pid) {
        try {
          if (process.platform === 'win32') {
            execFileSync('taskkill', ['/F', '/PID', String(proc.pid)], { stdio: 'ignore' });
          } else {
            proc.kill('SIGKILL');
          }
        } catch {
          try { proc.kill('SIGKILL'); } catch {}
        }
      }
    }

    function viewSnapshot() {
      const lines = combined.split(/\r?\n/);
      const displays = lines.filter(l => /host displays:/i.test(l));
      const privs = lines.filter(l => /privacy screen:|host desktop:|stream now|remote unlock|remote lock state:/i.test(l));
      const errs = lines.filter(l => /@status failed|Error:|DisplayUnavailable|qsv sync timeout|pinned display/i.test(l)
        && !/已连接锁屏，解锁后将自动开启黑屏隐私遮罩/.test(l));
      return {
        pid: proc.pid,
        exited,
        exitCode,
        exitSignal,
        connected: /connected in \d+ ms/.test(combined),
        firstFrame: /first picture shown/.test(combined),
        failed: errs.length > 0,
        displays,
        lastDisplay: displays[displays.length - 1] || '',
        privs,
        lastPriv: privs.filter(l => /privacy screen:/i.test(l)).slice(-1)[0] || '',
        errs,
        raw: combined,
      };
    }

    async function waitReady(timeoutMs = 15000) {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        if (exited) return false;
        if (/first picture shown/.test(combined)) return true;
        await sleep(250);
      }
      return /first picture shown/.test(combined);
    }

    return { proc, done, sendCmd, killHard, viewSnapshot, waitReady };
  }

  async function runView(caseName, seconds, steps = []) {
    const tStart = Date.now();
    const v = startView(caseName, seconds);
    const notes = [];
    let killedIntentionally = false;
    for (const s of steps) {
      const wait = Math.max(0, s.atMs - (Date.now() - tStart));
      if (wait > 0) await sleep(wait);
      if (v.viewSnapshot().exited) { notes.push(`exited_before_${s.tag || s.cmd}`); break; }
      if (s.killSelf) {
        killedIntentionally = true;
        v.killHard();
        notes.push(`killed_pid=${v.proc.pid}_at_${Date.now() - tStart}ms`);
        break;
      }
      if (s.before) { const n = await s.before(v); if (n !== undefined) notes.push(n); }
      if (s.cmd) v.sendCmd(s.cmd);
      if (s.after) { const n = await s.after(v); if (n !== undefined) notes.push(n); }
    }
    const guard = setTimeout(() => v.killHard(), (seconds + 15) * 1000);
    await v.done;
    clearTimeout(guard);
    return {
      caseName,
      killedIntentionally,
      elapsedMs: Date.now() - tStart,
      ...v.viewSnapshot(),
      notes,
    };
  }

  async function ensureUnlockedAndClean(tag) {
    let h = await snapshot();
    if (h.locked) {
      console.log(`[${tag}] Host is locked (LogonUI=${h.logonPids}), unlocking via viewer...`);
      setIsolatedPref({ phys: 0, autoPrivacy: 0, remVdisp: 0, rem: '' });
      await runView(`${tag}_unlock`, 6, []);
      await sleep(1500);
      h = await snapshot();
    }
    await cleanupAllVdisp();
    await sleep(900);
    h = await snapshot();
    if (!h.isHeadless && !h.physActive) {
      console.log(`[${tag}] Primary display not active (${h.screens}), forcing privacy off...`);
      setIsolatedPref({ phys: 1, autoPrivacy: 0, remVdisp: 0, rem: '' });
      await runView(`${tag}_restore_phys`, 8, [{ atMs: 2500, cmd: 'privacy off' }]);
      await sleep(1200);
      await cleanupAllVdisp();
      await sleep(900);
      h = await snapshot();
    }
    return h;
  }

  async function waitForVdispClean(maxWaitMs = 140000, label = '') {
    const t0 = Date.now();
    let lastH = await snapshot();
    while (Date.now() - t0 < maxWaitMs) {
      const physOk = baseSnap.isHeadless || lastH.physActive;
      if (lastH.slots.length === 0 && physOk && !lastH.locked) {
        return { cleaned: true, elapsedSec: Math.round((Date.now() - t0) / 1000), health: lastH };
      }
      await sleep(3000);
      lastH = await snapshot();
      if (Math.round((Date.now() - t0) / 1000) % 15 < 3) {
        console.log(`  [${label}] waiting clean ${Math.round((Date.now() - t0) / 1000)}s: slots=${lastH.slots.length} phys=${lastH.physActive} locked=${lastH.locked}`);
      }
    }
    return { cleaned: false, elapsedSec: Math.round((Date.now() - t0) / 1000), health: lastH };
  }

  async function init() {
    await discoverRemotePaths();
    await wakeDisplay();
    await sleep(900);
    await cleanupAllVdisp();
    await sleep(700);
    baseSnap = await snapshot();
    return baseSnap;
  }

  return {
    get baseSnap() { return baseSnap; },
    resetIsolatedPrefs,
    setIsolatedPref,
    remoteExec,
    wakeDisplay,
    vdispList,
    vdispAdd,
    vdispClose,
    cleanupAllVdisp,
    snapshot,
    helperDelta,
    startView,
    runView,
    ensureUnlockedAndClean,
    waitForVdispClean,
    init,
  };
}

// =============================================================================
// Suite 1: s1-s5 (interleaved add/remove, rapid toggle, slot0+4 quota, grace kill, overlay switch)
// =============================================================================
async function runS1ToS5(h, results) {
  const base = h.baseSnap;
  const physCount = base.screenCount;
  const expectedBaseRes = base.primaryRes || '1920x1080';
  let logCursor = base.logLines;

  // S1: Interleaved add/remove + repeated physical privacy
  console.log('\n=== S1: Interleaved Add/Remove + Repeated Physical Privacy ===');
  h.resetIsolatedPrefs();
  await h.wakeDisplay();
  const s1Checks = {};
  let v1Slot = null;
  const s1View = await h.runView('S1_interleaved_long_chain', 56, [
    { atMs: 2200, cmd: 'privacy physical' },
    { atMs: 2600, cmd: 'privacy on' },
    { atMs: 8000, tag: 'chk_slot0', after: async () => {
      const snap = await h.snapshot();
      s1Checks.step1_slot0 = snap;
      return `step1: screens=${snap.screenCount} slots=${snap.slots.map(s => s.line).join(' | ')}`;
    }},
    { atMs: 9500, tag: 'add_v1', after: async () => {
      const out = await h.vdispAdd(1920, 1080, 60);
      await sleep(2200);
      const snap = await h.snapshot();
      s1Checks.step2_v1 = { out, snap };
      v1Slot = snap.slots.find(s => s.slot !== 0 && /1920[x×]1080/.test(s.line))?.slot ?? null;
      return `step2_v1: out=${out.trim()} v1Slot=${v1Slot} screens=${snap.screenCount}`;
    }},
    { atMs: 15500, cmd: 'privacy off' },
    { atMs: 21000, tag: 'chk_off1', after: async () => {
      const snap = await h.snapshot();
      s1Checks.step3_off1 = snap;
      return `step3_off1: screens=${snap.screenCount}`;
    }},
    { atMs: 22500, tag: 'add_v2', after: async () => {
      const out = await h.vdispAdd(1600, 900, 60);
      await sleep(2200);
      const snap = await h.snapshot();
      s1Checks.step4_v2 = { out, snap };
      return `step4_v2: out=${out.trim()} screens=${snap.screenCount}`;
    }},
    { atMs: 28000, cmd: 'privacy on' },
    { atMs: 33500, tag: 'chk_on2', after: async () => {
      const snap = await h.snapshot();
      s1Checks.step5_on2 = snap;
      return `step5_on2: screens=${snap.screenCount}`;
    }},
    { atMs: 35000, tag: 'del_v1_add_v3', after: async () => {
      const delOut = v1Slot !== null ? await h.vdispClose(v1Slot) : 'NO_V1_SLOT';
      await sleep(1800);
      const addOut = await h.vdispAdd(2560, 1440, 60);
      await sleep(2200);
      const snap = await h.snapshot();
      s1Checks.step6_v2_v3 = { delOut, addOut, snap };
      return `step6: del=${delOut.trim()} add=${addOut.trim()} screens=${snap.screenCount}`;
    }},
    { atMs: 46000, cmd: 'privacy off' },
    { atMs: 52000, tag: 'chk_off2', after: async () => {
      const snap = await h.snapshot();
      s1Checks.step7_off2 = snap;
      return `step7_off2: screens=${snap.screenCount}`;
    }},
  ]);
  const s1Delta = await h.helperDelta(logCursor, 'S1');
  logCursor = s1Delta.total;
  const s1StepChecks = {
    s1_step1Ok: Boolean(s1Checks.step1_slot0?.slots.some(s => s.slot === 0) && s1Checks.step1_slot0?.screenCount === 1),
    s1_step2Ok: Boolean(v1Slot !== null && s1Checks.step2_v1?.snap.screenCount === 2
      && s1View.displays.some(d => d.includes('1920x1080'))
      && !s1Checks.step2_v1?.snap.slots.some(s => s.slot !== 0 && /1280[x×]720/.test(s.line))),
    s1_step3Ok: Boolean(!s1Checks.step3_off1?.slots.some(s => s.slot === 0)
      && s1Checks.step3_off1?.slots.some(s => /1920[x×]1080/.test(s.line))
      && s1Checks.step3_off1?.screenCount === physCount + 1),
    s1_step5Ok: Boolean(!s1Checks.step5_on2?.slots.some(s => s.slot === 0)
      && s1Checks.step5_on2?.screenCount === 2
      && /1920[x×]1080/.test(s1Checks.step5_on2?.vlist || '')
      && /1600[x×]900/.test(s1Checks.step5_on2?.vlist || '')),
    s1_step6Ok: Boolean(!s1Checks.step6_v2_v3?.snap.slots.some(s => s.slot === 0)
      && s1Checks.step6_v2_v3?.snap.screenCount === 2
      && /1600[x×]900/.test(s1Checks.step6_v2_v3?.snap.vlist || '')
      && /2560[x×]1440/.test(s1Checks.step6_v2_v3?.snap.vlist || '')
      && s1View.displays.some(d => d.includes('1600x900') && d.includes('2560x1440'))),
    s1_step7Ok: s1Checks.step7_off2?.screenCount === physCount + 2,
  };
  const s1Ok = s1View.connected && s1View.firstFrame && !s1View.failed && s1Delta.counts.rc87 === 0
    && Object.values(s1StepChecks).every(Boolean);
  results.push({ id: 'S1', ok: s1Ok, elapsedMs: s1View.elapsedMs, checks: s1StepChecks, counts: s1Delta.counts, viewerErrs: s1View.errs, notes: s1View.notes });
  console.log(`S1 [${s1Ok ? 'PASS' : 'FAIL'}] elapsed=${s1View.elapsedMs}ms rc87=${s1Delta.counts.rc87}`);

  // S2: Rapid physical privacy toggle x3 with 2 virtual displays
  console.log('\n=== S2: Rapid Physical Privacy Toggle x3 with 2 Virtual Displays ===');
  h.resetIsolatedPrefs();
  await h.wakeDisplay();
  const preS2 = await h.snapshot();
  if (preS2.slots.length !== 2 || !/1600[x×]900/.test(preS2.vlist) || !/2560[x×]1440/.test(preS2.vlist)) {
    await h.cleanupAllVdisp();
    await sleep(800);
    await h.vdispAdd(1600, 900, 60);
    await sleep(1400);
    await h.vdispAdd(2560, 1440, 60);
    await sleep(1600);
  }
  const s2Rounds = [];
  const s2View = await h.runView('S2_rapid_toggle_x3', 50, [
    { atMs: 2200, cmd: 'privacy physical' },
    { atMs: 2600, cmd: 'privacy on' },
    { atMs: 8000, tag: 'r1_on', after: async () => { const s = await h.snapshot(); s2Rounds.push({ r: 1, phase: 'on', s }); return `r1_on:${s.screenCount}`; } },
    { atMs: 9500, cmd: 'privacy off' },
    { atMs: 14500, tag: 'r1_off', after: async () => { const s = await h.snapshot(); s2Rounds.push({ r: 1, phase: 'off', s }); return `r1_off:${s.screenCount}`; } },
    { atMs: 16500, cmd: 'privacy on' },
    { atMs: 22000, tag: 'r2_on', after: async () => { const s = await h.snapshot(); s2Rounds.push({ r: 2, phase: 'on', s }); return `r2_on:${s.screenCount}`; } },
    { atMs: 23500, cmd: 'privacy off' },
    { atMs: 28500, tag: 'r2_off', after: async () => { const s = await h.snapshot(); s2Rounds.push({ r: 2, phase: 'off', s }); return `r2_off:${s.screenCount}`; } },
    { atMs: 30500, cmd: 'privacy on' },
    { atMs: 36000, tag: 'r3_on', after: async () => { const s = await h.snapshot(); s2Rounds.push({ r: 3, phase: 'on', s }); return `r3_on:${s.screenCount}`; } },
    { atMs: 37500, cmd: 'privacy off' },
    { atMs: 43000, tag: 'r3_off', after: async () => { const s = await h.snapshot(); s2Rounds.push({ r: 3, phase: 'off', s }); return `r3_off:${s.screenCount}`; } },
  ]);
  const s2Delta = await h.helperDelta(logCursor, 'S2');
  logCursor = s2Delta.total;
  const s2RoundChecks = s2Rounds.map(x => {
    const resOk = /1600[x×]900/.test(x.s.vlist) && /2560[x×]1440/.test(x.s.vlist) && !/1280[x×]720/.test(x.s.vlist);
    const noSlot0 = !x.s.slots.some(sl => sl.slot === 0);
    const scOk = x.phase === 'on' ? x.s.screenCount === 2 : x.s.screenCount === physCount + 2;
    return { r: x.r, phase: x.phase, ok: resOk && noSlot0 && scOk, screenCount: x.s.screenCount };
  });
  const s2Drop720 = s2View.displays.some(d => d.includes('1280x720'));
  const s2Ok = s2View.connected && s2View.firstFrame && !s2View.failed && s2Delta.counts.rc87 === 0 && !s2Drop720
    && s2RoundChecks.length === 6 && s2RoundChecks.every(c => c.ok);
  results.push({ id: 'S2', ok: s2Ok, elapsedMs: s2View.elapsedMs, s2Drop720, roundChecks: s2RoundChecks, counts: s2Delta.counts, viewerErrs: s2View.errs, notes: s2View.notes });
  console.log(`S2 [${s2Ok ? 'PASS' : 'FAIL'}] elapsed=${s2View.elapsedMs}ms rounds=${s2RoundChecks.filter(c => c.ok).length}/6 rc87=${s2Delta.counts.rc87}`);

  await h.cleanupAllVdisp();
  await sleep(1000);

  // S3: Slot 0 + 4 normal virtual displays quota
  console.log('\n=== S3: Slot 0 + 4 Normal Virtual Displays Quota ===');
  h.resetIsolatedPrefs();
  await h.wakeDisplay();
  const s3Checks = {};
  let s3NormalSlots = [];
  const s3View = await h.runView('S3_slot0_and_4quota', 58, [
    { atMs: 2200, cmd: 'privacy physical' },
    { atMs: 2600, cmd: 'privacy on' },
    { atMs: 8000, tag: 'chk_slot0', after: async () => { const s = await h.snapshot(); s3Checks.slot0 = s; return `slot0:${s.screenCount}`; } },
    { atMs: 9500, tag: 'add_4', after: async () => {
      for (const [w, ht] of [[1920, 1080], [1600, 900], [1440, 900], [1366, 768]]) {
        await h.vdispAdd(w, ht, 60);
        await sleep(1300);
      }
      await sleep(1800);
      const s = await h.snapshot();
      s3Checks.full5 = s;
      s3NormalSlots = s.slots.filter(x => x.slot !== 0).map(x => x.slot);
      return `full5:${s.screenCount}`;
    }},
    { atMs: 29000, tag: 'close_4', after: async () => {
      for (const sl of s3NormalSlots) {
        await h.vdispClose(sl);
        await sleep(1200);
      }
      await sleep(1800);
      s3Checks.afterClose4 = await h.snapshot();
      return `afterClose4:${s3Checks.afterClose4.screenCount}`;
    }},
    { atMs: 45000, cmd: 'privacy off' },
    { atMs: 52000, tag: 'chk_restored', after: async () => { s3Checks.restored = await h.snapshot(); return `restored:${s3Checks.restored.screenCount}`; } },
  ]);
  const s3Delta = await h.helperDelta(logCursor, 'S3');
  logCursor = s3Delta.total;
  const s3StepChecks = {
    s3_slot0Ok: Boolean(s3Checks.slot0?.slots.some(x => x.slot === 0) && s3Checks.slot0?.screenCount === 1),
    s3_full5Ok: Boolean(s3Checks.full5?.slots.length === 5 && s3Checks.full5?.screenCount === 5 && s3NormalSlots.length === 4),
    s3_afterClose4Ok: Boolean(s3Checks.afterClose4?.slots.length === 1 && s3Checks.afterClose4?.slots[0]?.slot === 0 && s3Checks.afterClose4?.screenCount === 1),
    s3_restoredOk: Boolean(s3Checks.restored?.slots.length === 0 && s3Checks.restored?.screenCount === physCount),
  };
  const s3Ok = s3View.connected && s3View.firstFrame && !s3View.failed && s3Delta.counts.rc87 === 0
    && Object.values(s3StepChecks).every(Boolean);
  results.push({ id: 'S3', ok: s3Ok, elapsedMs: s3View.elapsedMs, checks: s3StepChecks, counts: s3Delta.counts, viewerErrs: s3View.errs, notes: s3View.notes });
  console.log(`S3 [${s3Ok ? 'PASS' : 'FAIL'}] elapsed=${s3View.elapsedMs}ms rc87=${s3Delta.counts.rc87}`);

  await h.cleanupAllVdisp();
  await sleep(1000);

  // S4: >=2 virtual displays + physical privacy hard-kill reconnect within grace window
  console.log('\n=== S4: >=2 Virtuals + Physical Privacy Hard-Kill Reconnect ===');
  h.resetIsolatedPrefs();
  await h.wakeDisplay();
  await h.vdispAdd(1920, 1080, 60);
  await sleep(1400);
  await h.vdispAdd(1600, 900, 60);
  await sleep(1600);
  const s4Checks = {};
  const s4View1 = await h.runView('S4a_before_kill', 30, [
    { atMs: 2200, cmd: 'privacy physical' },
    { atMs: 2600, cmd: 'privacy on' },
    { atMs: 8000, tag: 'chk_before_kill', after: async () => { s4Checks.beforeKill = await h.snapshot(); return `beforeKill:${s4Checks.beforeKill.screenCount}`; } },
    { atMs: 10000, tag: 'kill_self', killSelf: true },
  ]);
  const killTime = Date.now();
  await sleep(1200);
  const reconnectDelayMs = Date.now() - killTime;
  const s4View2 = await h.runView('S4b_after_reconn', 20, [
    { atMs: 4500, tag: 'chk_after_reconn', after: async () => { s4Checks.afterReconn = await h.snapshot(); return `afterReconn:${s4Checks.afterReconn.screenCount}`; } },
    { atMs: 9000, cmd: 'privacy off' },
    { atMs: 15000, tag: 'chk_after_off', after: async () => { s4Checks.afterOff = await h.snapshot(); return `afterOff:${s4Checks.afterOff.screenCount}`; } },
  ]);
  const s4Delta = await h.helperDelta(logCursor, 'S4');
  logCursor = s4Delta.total;
  const s4StepChecks = {
    s4_beforeOk: Boolean(s4Checks.beforeKill?.screenCount === 2 && !s4Checks.beforeKill?.slots.some(x => x.slot === 0)),
    s4_reconnOk: Boolean(s4View2.connected && s4View2.firstFrame && !s4View2.failed
      && s4Checks.afterReconn?.screenCount === 2
      && !s4Checks.afterReconn?.slots.some(x => x.slot === 0)
      && /1920[x×]1080/.test(s4Checks.afterReconn?.vlist || '')
      && /1600[x×]900/.test(s4Checks.afterReconn?.vlist || '')),
    s4_privStillOnInReconn: s4View2.privs.some(p => /privacy screen: on \(allowed=true, physical=true\)/.test(p)),
    s4_offOk: s4Checks.afterOff?.screenCount === physCount + 2,
  };
  const s4Ok = s4View1.connected && s4View1.killedIntentionally && s4Delta.counts.rc87 === 0
    && Object.values(s4StepChecks).every(Boolean);
  results.push({ id: 'S4', ok: s4Ok, reconnectDelayMs, elapsedMs: s4View1.elapsedMs + s4View2.elapsedMs, checks: s4StepChecks, counts: s4Delta.counts, viewer2Errs: s4View2.errs, notes: [...s4View1.notes, ...s4View2.notes] });
  console.log(`S4 [${s4Ok ? 'PASS' : 'FAIL'}] reconnDelay=${reconnectDelayMs}ms rc87=${s4Delta.counts.rc87}`);

  await h.cleanupAllVdisp();
  await sleep(1000);

  // S5: Overlay privacy mode display switching (physical=false)
  console.log('\n=== S5: Overlay Privacy Mode Display Switching ===');
  h.resetIsolatedPrefs();
  await h.wakeDisplay();
  await h.vdispAdd(1920, 1080, 60);
  await sleep(1600);
  const s5Checks = {};
  const s5Total = physCount + 1;
  const s5View = await h.runView('S5_overlay_switch', 24, [
    { atMs: 2200, cmd: 'privacy overlay' },
    { atMs: 2600, cmd: 'privacy on' },
    { atMs: 6500, tag: 'chk_overlay', after: async () => { s5Checks.overlayOn = await h.snapshot(); return `overlayOn:${s5Checks.overlayOn.screenCount}:ovl=${s5Checks.overlayOn.ovl}`; } },
    { atMs: 8500, cmd: `monitor ${s5Total}` },
    { atMs: 12500, cmd: 'monitor 1' },
    { atMs: 16500, cmd: `monitor ${s5Total}` },
    { atMs: 19500, cmd: 'privacy off' },
  ]);
  const s5Delta = await h.helperDelta(logCursor, 'S5');
  const s5StepChecks = {
    s5_sawOverlay: s5View.privs.some(p => /privacy screen: on \(allowed=true, physical=false\)/.test(p)),
    s5_listKept: s5Checks.overlayOn?.screenCount === s5Total,
    s5_switchedToVirt: new RegExp(`asking for display ${s5Total} of ${s5Total}[\\s\\S]*?(stream now 1920x1080|host streams 1920x1080)`).test(s5View.raw),
    s5_switchedToBase: base.isHeadless
      ? true
      : new RegExp(`asking for display 1 of ${s5Total}[\\s\\S]*?\\(streaming 1\\)[\\s\\S]*?(stream now ${escapeRegExp(expectedBaseRes)}|host streams ${escapeRegExp(expectedBaseRes)})`).test(s5View.raw),
  };
  const s5Ok = s5View.connected && s5View.firstFrame && !s5View.failed && s5Delta.counts.rc87 === 0
    && Object.values(s5StepChecks).every(Boolean);
  results.push({ id: 'S5', ok: s5Ok, elapsedMs: s5View.elapsedMs, checks: { ...s5StepChecks, ovlCount: s5Checks.overlayOn?.ovl }, counts: s5Delta.counts, viewerErrs: s5View.errs, notes: s5View.notes });
  console.log(`S5 [${s5Ok ? 'PASS' : 'FAIL'}] elapsed=${s5View.elapsedMs}ms rc87=${s5Delta.counts.rc87}`);
}

// =============================================================================
// Suite 2: golden (GP-1..GP-8)
// =============================================================================
async function runGolden(h, results) {
  const base = h.baseSnap;
  const primaryShort = base.primaryShortName;
  const primaryRes = base.primaryRes;
  await h.ensureUnlockedAndClean('pre_golden');

  // GP-1: Custom resolution does not drop to 1280x720
  console.log('\n=== GP-1: Custom Resolution Does Not Drop to 1280x720 ===');
  const add1 = await h.vdispAdd(2560, 1440, 60);
  await sleep(1500);
  h.setIsolatedPref({ phys: 0, autoPrivacy: 0 });
  const v1 = await h.runView('GP1_custom_res', 5, []);
  const list1 = await h.vdispList();
  const gp1Ok = v1.connected && v1.firstFrame && !v1.failed
    && v1.displays.some(d => d.includes('2560x1440'))
    && !v1.displays.some(d => d.includes('1280x720'));
  results.push({ id: 'GP-1', name: 'Custom resolution preserved (no 1280x720 drop)', ok: gp1Ok, add1, list1, errs: v1.errs });
  console.log(`GP-1 [${gp1Ok ? 'PASS' : 'FAIL'}]`);

  // GP-2: Delete middle of 3 virtual displays
  console.log('\n=== GP-2: Delete Middle of 3 Virtual Displays ===');
  await h.vdispAdd(1920, 1080, 60);
  await sleep(1200);
  await h.vdispAdd(1600, 900, 60);
  await sleep(1500);
  const slotsBefore = parseSlots(await h.vdispList());
  const midSlot = slotsBefore.find(s => /1920[x×]1080/.test(s.line))?.slot ?? slotsBefore[1]?.slot;
  const closeMid = midSlot !== undefined ? await h.vdispClose(midSlot) : 'NO_MID_SLOT';
  await sleep(1500);
  const v2 = await h.runView('GP2_mid_del', 5, []);
  const gp2Ok = v2.connected && v2.firstFrame && !v2.failed
    && v2.lastDisplay.includes('2560x1440') && v2.lastDisplay.includes('1600x900')
    && !v2.lastDisplay.includes('1920x1080') && !v2.lastDisplay.includes('1280x720');
  results.push({ id: 'GP-2', name: '3 virtual displays delete middle keeps remaining modes', ok: gp2Ok, midSlot, closeMid, errs: v2.errs });
  console.log(`GP-2 [${gp2Ok ? 'PASS' : 'FAIL'}]`);

  // GP-3: Existing 2 virtual displays + physical privacy x2
  console.log('\n=== GP-3: Existing 2 Virtuals + Physical Privacy x2 ===');
  h.setIsolatedPref({ phys: 1, autoPrivacy: 0 });
  let gp3On1 = '', gp3On2 = '', gp3Off2 = '';
  const v3 = await h.runView('GP3_priv_x2', 26, [
    { atMs: 2500, cmd: 'privacy on' },
    { atMs: 7500, tag: 'on1', after: async () => { gp3On1 = await h.vdispList(); return 'on1'; } },
    { atMs: 9000, cmd: 'privacy off' },
    { atMs: 14500, cmd: 'privacy on' },
    { atMs: 19500, tag: 'on2', after: async () => { gp3On2 = await h.vdispList(); return 'on2'; } },
    { atMs: 21000, cmd: 'privacy off' },
    { atMs: 24500, tag: 'off2', after: async () => { gp3Off2 = await h.vdispList(); return 'off2'; } },
  ]);
  const gp3PrimaryOk = base.isHeadless || !primaryShort || v3.lastDisplay.includes(primaryShort);
  const gp3Ok = v3.connected && v3.firstFrame && !v3.failed
    && !hasSlot0(gp3On1) && !hasSlot0(gp3On2)
    && /2560[x×]1440/.test(gp3On1) && /1600[x×]900/.test(gp3On1)
    && /2560[x×]1440/.test(gp3Off2) && /1600[x×]900/.test(gp3Off2)
    && gp3PrimaryOk;
  results.push({ id: 'GP-3', name: 'Existing 2 virtuals preserve modes and skip slot 0 on privacy toggle x2', ok: gp3Ok, errs: v3.errs, notes: v3.notes });
  console.log(`GP-3 [${gp3Ok ? 'PASS' : 'FAIL'}]`);

  // GP-4: Add/remove virtual display under physical privacy
  console.log('\n=== GP-4: Add/Remove Virtual Under Physical Privacy ===');
  h.setIsolatedPref({ phys: 1, autoPrivacy: 0 });
  let gp4Slot = null;
  let gp4ClosedOut = '';
  const v4 = await h.runView('GP4_priv_add_del', 26, [
    { atMs: 2500, cmd: 'privacy on' },
    { atMs: 7500, tag: 'add_under_priv', after: async () => {
      await h.vdispAdd(1920, 1080, 60);
      await sleep(1500);
      gp4Slot = parseSlots(await h.vdispList()).find(s => /1920[x×]1080/.test(s.line))?.slot ?? null;
      return `slot=${gp4Slot}`;
    }},
    { atMs: 14500, tag: 'del_under_priv', after: async () => {
      if (gp4Slot === null) return 'skip_del';
      gp4ClosedOut = await h.vdispClose(gp4Slot);
      return `closed=${gp4ClosedOut.trim()}`;
    }},
    { atMs: 20500, cmd: 'privacy off' },
  ]);
  const gp4Ok = v4.connected && v4.firstFrame && !v4.failed && gp4Slot !== null
    && /已关闭|closed/i.test(gp4ClosedOut) && v4.exitCode === 0;
  results.push({ id: 'GP-4', name: 'Add/remove virtual display under physical privacy stays connected', ok: gp4Ok, gp4Slot, gp4ClosedOut, errs: v4.errs });
  console.log(`GP-4 [${gp4Ok ? 'PASS' : 'FAIL'}]`);

  await h.cleanupAllVdisp();
  await sleep(1200);

  // GP-5: 0 virtuals -> physical privacy creates slot 0, 4-display limit excludes slot 0
  console.log('\n=== GP-5: 0 Virtuals Privacy Slot-0 + 4-Display Limit ===');
  h.setIsolatedPref({ phys: 1, autoPrivacy: 0 });
  let gp5Slot0List = '', gp5QuotaOuts = [], gp5AfterOffList = '';
  const v5 = await h.runView('GP5_slot0_and_quota', 36, [
    { atMs: 2500, cmd: 'privacy on' },
    { atMs: 7500, tag: 'chk_slot0', after: async () => { gp5Slot0List = await h.vdispList(); return 'slot0'; } },
    { atMs: 9000, tag: 'add_4', after: async () => {
      for (const [w, ht] of [[1920, 1080], [1600, 900], [1440, 900], [1366, 768]]) {
        gp5QuotaOuts.push((await h.vdispAdd(w, ht, 60)).trim());
        await sleep(1000);
      }
      return `added=${gp5QuotaOuts.length}`;
    }},
    { atMs: 28000, cmd: 'privacy off' },
    { atMs: 33000, tag: 'chk_off', after: async () => { gp5AfterOffList = await h.vdispList(); return 'off'; } },
  ]);
  const gp5PrimaryOk = base.isHeadless || !primaryShort || v5.lastDisplay.includes(primaryShort);
  const gp5Ok = v5.connected && v5.firstFrame && !v5.failed
    && hasSlot0(gp5Slot0List)
    && gp5QuotaOuts.length === 4 && gp5QuotaOuts.every(r => !/错误|error|failed|上限|limit/i.test(r))
    && !hasSlot0(gp5AfterOffList) && gp5PrimaryOk;
  results.push({ id: 'GP-5', name: '0 virtuals auto slot 0 + excluded from 4 quota + clean restore', ok: gp5Ok, errs: v5.errs });
  console.log(`GP-5 [${gp5Ok ? 'PASS' : 'FAIL'}]`);

  await h.cleanupAllVdisp();
  await sleep(1000);

  // GP-6: Disconnect grace reconnect
  console.log('\n=== GP-6: Disconnect Grace Reconnect ===');
  h.setIsolatedPref({ phys: 0, autoPrivacy: 0, remVdisp: 1, rem: '1920x1080@60:100' });
  const v6a = await h.runView('GP6a_grace_first', 7, []);
  await sleep(1500);
  const listDuringGrace = await h.vdispList();
  const v6b = await h.runView('GP6b_grace_reconn', 6, []);
  const gp6Ok = v6a.connected && v6a.firstFrame && !v6a.failed
    && parseSlots(listDuringGrace).length >= 1 && /1920[x×]1080/.test(listDuringGrace)
    && v6b.connected && v6b.firstFrame && !v6b.failed && v6b.displays.some(d => d.includes('1920x1080'));
  results.push({ id: 'GP-6', name: 'Disconnect grace window keeps and reuses temp virtual display', ok: gp6Ok, errs: [...v6a.errs, ...v6b.errs] });
  console.log(`GP-6 [${gp6Ok ? 'PASS' : 'FAIL'}]`);

  await h.cleanupAllVdisp();
  await sleep(1000);

  // GP-8 (run before GP-7 lock): Overlay privacy keeps monitor list & switching
  console.log('\n=== GP-8: Overlay Privacy Keeps Monitor List & Switching ===');
  await h.vdispAdd(1920, 1080, 60);
  await sleep(1500);
  h.setIsolatedPref({ phys: 0, autoPrivacy: 0 });
  const total8 = base.screenCount + 1;
  const v8 = await h.runView('GP8_overlay_switch', 14, [
    { atMs: 2500, cmd: 'privacy on' },
    { atMs: 5500, cmd: `monitor ${total8}` },
    { atMs: 8500, cmd: 'monitor 1' },
    { atMs: 11000, cmd: 'privacy off' },
  ]);
  const sawOverlay = v8.privs.some(p => /privacy screen: on \(allowed=true, physical=false\)/.test(p));
  const switchedVirt = /stream now 1920x1080|host streams 1920x1080/.test(v8.raw);
  const switchedBase = base.isHeadless || !primaryRes
    ? true
    : new RegExp(`asking for display 1 of ${total8}[\\s\\S]*?(stream now ${escapeRegExp(primaryRes)}|host streams ${escapeRegExp(primaryRes)})`).test(v8.raw);
  const gp8Ok = v8.connected && v8.firstFrame && !v8.failed && sawOverlay && switchedVirt && switchedBase;
  results.push({ id: 'GP-8', name: 'Overlay privacy keeps monitor list and allows display switching', ok: gp8Ok, errs: v8.errs });
  console.log(`GP-8 [${gp8Ok ? 'PASS' : 'FAIL'}]`);

  await h.cleanupAllVdisp();
  await sleep(1000);

  // GP-7: Lock-screen connect + unlock reconcile
  console.log('\n=== GP-7: Lock-Screen Connect + Unlock Reconcile ===');
  for (let attempt = 0; attempt < 3; attempt++) {
    await h.remoteExec('rundll32.exe user32.dll,LockWorkStation');
    await sleep(2500);
    const lc = await h.snapshot();
    if (lc.locked) break;
  }
  h.setIsolatedPref({ phys: 1, autoPrivacy: 1 });
  const v7 = await h.runView('GP7_lock_unlock_reconcile', 15, [
    { atMs: 10500, cmd: 'privacy off' },
  ]);
  await sleep(1500);
  const post7 = await h.snapshot();
  const sawLocked = v7.privs.some(p => /locked=true|Winlogon/.test(p));
  const sawUnlock = v7.privs.some(p => /remote unlock succeeded|locked=false/.test(p));
  const sawDefault = v7.privs.some(p => /host desktop: Default/.test(p));
  const gp7Ok = v7.connected && v7.firstFrame && !v7.failed && sawLocked && sawUnlock && sawDefault && post7.slots.length === 0;
  results.push({ id: 'GP-7', name: 'Lock-screen connect and unlock reconcile restores display', ok: gp7Ok, errs: v7.errs });
  console.log(`GP-7 [${gp7Ok ? 'PASS' : 'FAIL'}]`);
}

// =============================================================================
// Suite 3: perm (Suite A + B permutations)
// =============================================================================
async function runPerm(h, results) {
  const base = h.baseSnap;
  const primaryShort = base.primaryShortName;
  const primaryRes = base.primaryRes;
  const primaryToken = primaryShort && primaryRes ? `${primaryShort} ${primaryRes}` : '';
  const hasPrimary = str => (base.isHeadless || !primaryShort) ? true : new RegExp(`${escapeRegExp(primaryShort)}\\b`).test(str);
  const hasPrimaryRes = str => (base.isHeadless || !primaryToken) ? true : str.includes(primaryToken);

  // Suite A
  console.log('\n================ PERM SUITE A ================');
  await h.ensureUnlockedAndClean('pre_perm_A');
  let logOff = (await h.snapshot()).logLines;

  h.setIsolatedPref({ phys: 1, autoPrivacy: 0, remVdisp: 0, rem: '' });
  const vA1 = h.startView('A1_long_chain', 90);
  const a1Steps = {};
  let v1Slot = null;
  try {
    if (!(await vA1.waitReady(15000))) throw new Error('A1 viewer did not reach first picture');
    await sleep(1500);

    vA1.sendCmd('privacy on');
    await sleep(5000);
    const h1 = await h.snapshot();
    const s1 = vA1.viewSnapshot();
    a1Steps.step1 = hasSlot0(h1.vlist) && (base.isHeadless || !h1.physActive)
      && /privacy screen: on \(allowed=true, physical=true\)/.test(s1.lastPriv);

    await h.vdispAdd(1920, 1080, 60);
    await sleep(3000);
    const h2 = await h.snapshot();
    const s2 = vA1.viewSnapshot();
    v1Slot = h2.slots.find(s => s.slot !== 0 && /1920[x×]1080/.test(s.line))?.slot ?? null;
    a1Steps.step2 = hasSlot0(h2.vlist) && v1Slot !== null && (base.isHeadless || !h2.physActive)
      && /1920x1080/.test(s2.lastDisplay) && !/1280x720/.test(s2.lastDisplay);

    vA1.sendCmd('privacy off');
    await sleep(5000);
    const h3 = await h.snapshot();
    const s3 = vA1.viewSnapshot();
    a1Steps.step3 = !hasSlot0(h3.vlist) && (base.isHeadless || h3.physActive)
      && h3.slots.some(s => s.slot === v1Slot && /1920[x×]1080/.test(s.line))
      && hasPrimaryRes(s3.lastDisplay) && /1920x1080/.test(s3.lastDisplay);

    await h.vdispAdd(1600, 900, 60);
    await sleep(3000);
    const h4 = await h.snapshot();
    const s4 = vA1.viewSnapshot();
    a1Steps.step4 = (base.isHeadless || h4.physActive) && h4.slots.length === 2
      && hasPrimaryRes(s4.lastDisplay) && /1920x1080/.test(s4.lastDisplay) && /1600x900/.test(s4.lastDisplay);

    vA1.sendCmd('privacy on');
    await sleep(5000);
    const h5 = await h.snapshot();
    const s5 = vA1.viewSnapshot();
    a1Steps.step5 = !hasSlot0(h5.vlist) && (base.isHeadless || !h5.physActive) && h5.slots.length === 2
      && /1920x1080/.test(s5.lastDisplay) && /1600x900/.test(s5.lastDisplay)
      && (base.isHeadless || !primaryShort || !hasPrimary(s5.lastDisplay));

    if (v1Slot !== null) await h.vdispClose(v1Slot);
    await sleep(2500);
    await h.vdispAdd(2560, 1440, 60);
    await sleep(3500);
    const h6 = await h.snapshot();
    const s6 = vA1.viewSnapshot();
    const dA1 = await h.helperDelta(logOff, 'A1');
    logOff = dA1.total;
    a1Steps.step6 = !hasSlot0(h6.vlist) && (base.isHeadless || !h6.physActive)
      && !s6.exited && !s6.failed && dA1.counts.rc87 === 0 && h6.slots.length === 2
      && /1600x900/.test(s6.lastDisplay) && /2560x1440/.test(s6.lastDisplay)
      && !/1920x1080/.test(s6.lastDisplay) && !/1280x720/.test(s6.lastDisplay);

    const a1Ok = Object.values(a1Steps).every(Boolean);
    results.push({ id: 'A1', name: 'Interleaved add/remove + repeated physical privacy', ok: a1Ok, steps: a1Steps });
    console.log(`A1 [${a1Ok ? 'PASS' : 'FAIL'}]`);

    // A2: Grace reconnect within 5s
    const killA1At = Date.now();
    vA1.killHard();
    await vA1.done;
    await sleep(2000);
    const reconnElapsedMs = Date.now() - killA1At;
    h.setIsolatedPref({ phys: 1, autoPrivacy: 0, remVdisp: 0, rem: '' });
    const vA2 = h.startView('A2_grace_reconn', 40);
    const a2Ready = await vA2.waitReady(15000);
    await sleep(4000);
    const hA2 = await h.snapshot();
    const sA2 = vA2.viewSnapshot();
    const dA2 = await h.helperDelta(logOff, 'A2');
    logOff = dA2.total;
    const physOffInA2 = base.isHeadless || (!hA2.physActive && !sA2.displays.some(d => hasPrimary(d)));
    const a2Ok = a2Ready && sA2.connected && sA2.firstFrame && !sA2.failed && !sA2.exited
      && /privacy screen: on \(allowed=true, physical=true\)/.test(sA2.lastPriv)
      && !hasSlot0(hA2.vlist) && hA2.slots.length === 2
      && /1600x900/.test(sA2.lastDisplay) && /2560x1440/.test(sA2.lastDisplay) && !/1280x720/.test(sA2.lastDisplay)
      && physOffInA2 && dA2.counts.rc87 === 0;
    results.push({ id: 'A2', name: '>=2 virtuals + physical privacy grace reconnect', ok: a2Ok, reconnElapsedMs, errs: sA2.errs });
    console.log(`A2 [${a2Ok ? 'PASS' : 'FAIL'}] reconn=${reconnElapsedMs}ms`);

    // A3: Beyond grace disconnect locks and restores physical display
    vA2.killHard();
    await vA2.done;
    let a3H = null;
    for (let i = 0; i < 12; i++) {
      await sleep(3000);
      a3H = await h.snapshot();
      if (a3H.locked && (base.isHeadless || a3H.physActive)) break;
    }
    await h.helperDelta(logOff, 'A3');
    const a3Ok = Boolean(a3H && a3H.locked && (base.isHeadless || a3H.physActive) && !hasSlot0(a3H.vlist));
    results.push({ id: 'A3', name: '>=2 virtuals + physical privacy beyond grace disconnect', ok: a3Ok });
    console.log(`A3 [${a3Ok ? 'PASS' : 'FAIL'}]`);
  } finally {
    vA1.killHard();
  }

  // Suite B
  console.log('\n================ PERM SUITE B ================');
  await h.ensureUnlockedAndClean('pre_perm_B');
  logOff = (await h.snapshot()).logLines;

  // B1: auto_privacy=off, remVdisp=off
  h.setIsolatedPref({ phys: 1, autoPrivacy: 0, remVdisp: 0, rem: '' });
  const b1First = await h.runView('B1_first', 7, []);
  await sleep(2500);
  const b1Clean = await h.snapshot();
  const b1Reconn = await h.runView('B1_reconn', 7, []);
  const hB1 = await h.snapshot();
  const b1Ok = b1First.connected && b1Reconn.connected && b1Reconn.firstFrame && !b1Reconn.failed
    && b1Clean.slots.length === 0 && hB1.slots.length === 0
    && (base.isHeadless || hB1.physActive) && hasPrimaryRes(b1Reconn.lastDisplay)
    && /privacy screen: off/.test(b1Reconn.lastPriv);
  results.push({ id: 'B1', name: 'auto_privacy=off, remember_vdisp=off', ok: b1Ok });
  console.log(`B1 [${b1Ok ? 'PASS' : 'FAIL'}]`);

  // B2: auto_privacy=off, remVdisp=on
  await h.ensureUnlockedAndClean('pre_perm_B2');
  logOff = (await h.snapshot()).logLines;
  h.setIsolatedPref({ phys: 1, autoPrivacy: 0, remVdisp: 1, rem: '1920x1080@60:100,1600x900@60:100' });
  const b2First = await h.runView('B2_first', 10, []);
  const b2Wait = await h.waitForVdispClean(140000, 'B2_clean');
  let b2ReconnH = null;
  const b2Reconn = await h.runView('B2_reconn', 10, [
    { atMs: 7500, tag: 'chk', after: async () => { b2ReconnH = await h.snapshot(); return 'chk'; } },
  ]);
  const dB2 = await h.helperDelta(logOff, 'B2');
  const b2Ok = b2First.connected && b2Reconn.connected && b2Reconn.firstFrame && !b2Reconn.failed
    && b2Wait.cleaned && b2ReconnH && !hasSlot0(b2ReconnH.vlist) && b2ReconnH.slots.length === 2
    && (base.isHeadless || b2ReconnH.physActive) && hasPrimaryRes(b2Reconn.lastDisplay)
    && /1920x1080/.test(b2Reconn.lastDisplay) && /1600x900/.test(b2Reconn.lastDisplay)
    && !/1280x720/.test(b2Reconn.lastDisplay) && /privacy screen: off/.test(b2Reconn.lastPriv)
    && dB2.counts.rc87 === 0;
  results.push({ id: 'B2', name: 'auto_privacy=off, remember_vdisp=on', ok: Boolean(b2Ok) });
  console.log(`B2 [${b2Ok ? 'PASS' : 'FAIL'}]`);

  // B3: auto_privacy=on, remVdisp=off
  await h.ensureUnlockedAndClean('pre_perm_B3');
  logOff = (await h.snapshot()).logLines;
  h.setIsolatedPref({ phys: 1, autoPrivacy: 1, remVdisp: 0, rem: '' });
  const b3First = await h.runView('B3_first', 9, []);
  const b3Wait = await h.waitForVdispClean(25000, 'B3_clean');
  let b3ReconnH = null;
  const b3Reconn = await h.runView('B3_reconn', 10, [
    { atMs: 7500, tag: 'chk', after: async () => { b3ReconnH = await h.snapshot(); return 'chk'; } },
  ]);
  const dB3 = await h.helperDelta(logOff, 'B3');
  const b3Ok = b3First.connected && b3Reconn.connected && b3Reconn.firstFrame && !b3Reconn.failed
    && b3Wait.cleaned && b3ReconnH && hasSlot0(b3ReconnH.vlist) && (base.isHeadless || !b3ReconnH.physActive)
    && /privacy screen: on \(allowed=true, physical=true\)/.test(b3Reconn.lastPriv)
    && dB3.counts.rc87 === 0;
  results.push({ id: 'B3', name: 'auto_privacy=on, remember_vdisp=off', ok: Boolean(b3Ok) });
  console.log(`B3 [${b3Ok ? 'PASS' : 'FAIL'}]`);

  // B4: auto_privacy=on, remVdisp=on
  await h.ensureUnlockedAndClean('pre_perm_B4');
  logOff = (await h.snapshot()).logLines;
  h.setIsolatedPref({ phys: 1, autoPrivacy: 1, remVdisp: 1, rem: '1920x1080@60:100,1600x900@60:100' });
  const b4First = await h.runView('B4_first', 11, []);
  const b4Wait = await h.waitForVdispClean(140000, 'B4_clean');
  let b4ReconnH = null;
  const b4Reconn = await h.runView('B4_reconn', 12, [
    { atMs: 9000, tag: 'chk', after: async () => { b4ReconnH = await h.snapshot(); return 'chk'; } },
  ]);
  const dB4 = await h.helperDelta(logOff, 'B4');
  const b4Ok = b4First.connected && b4Reconn.connected && b4Reconn.firstFrame && !b4Reconn.failed
    && b4Wait.cleaned && b4ReconnH && !hasSlot0(b4ReconnH.vlist) && b4ReconnH.slots.length === 2
    && (base.isHeadless || !b4ReconnH.physActive)
    && /1920x1080/.test(b4Reconn.lastDisplay) && /1600x900/.test(b4Reconn.lastDisplay)
    && !/1280x720/.test(b4Reconn.lastDisplay)
    && /privacy screen: on \(allowed=true, physical=true\)/.test(b4Reconn.lastPriv)
    && dB4.counts.rc87 === 0;
  results.push({ id: 'B4', name: 'auto_privacy=on, remember_vdisp=on', ok: Boolean(b4Ok) });
  console.log(`B4 [${b4Ok ? 'PASS' : 'FAIL'}]`);
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    process.stdout.write(USAGE);
    process.exit(0);
  }
  if (!opts.device) {
    process.stderr.write('Error: --device <name-or-id> is required.\n\n' + USAGE);
    process.exit(1);
  }
  if (!VALID_SUITES.has(opts.suite)) {
    process.stderr.write(`Error: invalid --suite "${opts.suite}". Expected s1-s5 | golden | perm | all.\n`);
    process.exit(1);
  }

  const exe = opts.exe ? path.resolve(opts.exe) : defaultExePath();
  if (!fs.existsSync(exe)) {
    throw new Error(`Executable not found: ${exe} (pass --exe <path> or build target/fast|release)`);
  }

  const resolved = resolveDeviceId(exe, opts.device);
  const outDir = opts.out ? path.resolve(opts.out) : path.join(os.tmpdir(), `rc-stress-${makeTimestamp()}`);
  const isolatedAppData = path.join(outDir, 'appdata');
  const realKeyPath = process.env.APPDATA ? path.join(process.env.APPDATA, 'remote-control', 'device.key') : '';
  const deviceKey = realKeyPath && fs.existsSync(realKeyPath) ? realKeyPath : '';

  const harness = createHarness({ exe, deviceId: resolved.id, deviceKey, outDir, isolatedAppData });
  const baseSnap = await harness.init();
  console.log(`TARGET=${resolved.name} SUITE=${opts.suite} OUT=${outDir}`);
  console.log(`BASELINE: screens=${baseSnap.screenCount} headless=${baseSnap.isHeadless} primary=${baseSnap.primaryShortName || 'none'}:${baseSnap.primaryRes || 'n/a'} ovl=${baseSnap.ovl} svc=${baseSnap.svc}`);

  const results = [];
  let finalSnap = null;
  try {
    if (opts.suite === 's1-s5' || opts.suite === 'all') {
      await runS1ToS5(harness, results);
    }
    if (opts.suite === 'golden' || opts.suite === 'all') {
      await runGolden(harness, results);
    }
    if (opts.suite === 'perm' || opts.suite === 'all') {
      await runPerm(harness, results);
    }
  } finally {
    console.log('\n=== FINAL CLEANUP ===');
    await harness.cleanupAllVdisp();
    await sleep(1000);
    await harness.wakeDisplay();
    await sleep(600);
    finalSnap = await harness.snapshot();
    fs.writeFileSync(path.join(outDir, 'summary.json'), JSON.stringify({ target: resolved.name, suite: opts.suite, baseSnap, results, finalSnap }, null, 2), 'utf8');
    console.log(`FINAL: screens=${finalSnap.screenCount} slots=${finalSnap.slots.length} ovl=${finalSnap.ovl}`);
    console.log('\n=== SUMMARY ===');
    for (const r of results) {
      console.log(`${r.id} [${r.ok ? 'PASS' : 'FAIL'}]${r.name ? ' ' + r.name : ''}`);
    }
  }

  const allOk = results.length > 0 && results.every(r => r.ok);
  process.exit(allOk ? 0 : 1);
}

main().catch(err => {
  process.stderr.write(`${err?.message || err}\n`);
  process.exit(1);
});
