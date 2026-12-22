import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';

const args = new Set(process.argv.slice(2));
const tag = process.env.TAG || '';
const exePath = process.env.EXE_PATH || '';
const apkPath = (process.env.APK_PATH || '').trim();
const ipaPath = (process.env.IPA_PATH || '').trim();
const assetsDir = (process.env.ASSETS_DIR || '').trim();
const manifestOut = process.env.OUT_MANIFEST !== undefined ? process.env.OUT_MANIFEST.trim() : 'latest.json';
const githubRepo = process.env.GITHUB_REPO || '';
const cnbRepo = (process.env.CNB_REPO || '').trim();
const signingKeyHex = (process.env.UPDATE_SIGNING_KEY || '').trim();
const cnbToken = (process.env.CNB_TOKEN || '').trim();
const notesEnv = (process.env.NOTES || '').trim();
const inheritAndroid = process.env.INHERIT_ANDROID === '1';
const inheritPc = process.env.INHERIT_PC === '1';
const prevManifestUrl = (process.env.PREV_MANIFEST_URL || '').trim();

function stripTagPrefix(rawTag) {
  return rawTag.replace(/^(?:pc-|android-|macos-|linux-|ios-|relay-)?v/, '');
}

function resolveReleaseNotes(rawTag, version) {
  if (notesEnv) return notesEnv;
  const keys = [rawTag, version].filter(Boolean);
  if (keys.length === 0) return '';
  try {
    const changelogPath = path.resolve('CHANGELOG.md');
    if (!fs.existsSync(changelogPath)) return '';
    const md = fs.readFileSync(changelogPath, 'utf8');
    for (const key of keys) {
      const escaped = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      const re = new RegExp(`^##\\s+v?${escaped}(?=$|\\s)[^\\n]*\\n([\\s\\S]*?)(?=^##\\s+|$(?!\\n))`, 'm');
      const m = md.match(re);
      if (m) return m[1].trim();
    }
    return '';
  } catch {
    return '';
  }
}

const version = stripTagPrefix(tag);
const notes = resolveReleaseNotes(tag, version);

function requireEnv(name, val) {
  if (!val) throw new Error(`Missing required env: ${name}`);
  return val;
}

async function fetchPreviousManifest() {
  const candidates = [];
  if (prevManifestUrl) candidates.push(prevManifestUrl);
  if (githubRepo) {
    candidates.push(`https://github.com/${githubRepo}/releases/latest/download/latest.json`);
  }
  if (cnbRepo) {
    candidates.push(`https://cnb.cool/${cnbRepo}/-/releases/download/latest/latest.json`);
  }
  let lastErr = null;
  for (const url of candidates) {
    try {
      const res = await fetch(url, { redirect: 'follow' });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const prev = await res.json();
      if (prev && typeof prev === 'object') {
        return { url, prev };
      }
      throw new Error('previous latest.json is not a JSON object');
    } catch (e) {
      lastErr = new Error(`${url}: ${e.message}`);
      console.warn(`Failed to fetch previous manifest from ${url}: ${e.message}`);
    }
  }
  throw lastErr || new Error('No previous manifest URL available');
}

async function buildManifest() {
  requireEnv('TAG', tag);
  requireEnv('GITHUB_REPO', githubRepo);
  if (!exePath && !apkPath) {
    throw new Error('At least one of EXE_PATH or APK_PATH must be provided');
  }

  let manifest;
  if (exePath) {
    requireEnv('UPDATE_SIGNING_KEY', signingKeyHex);
    const buf = fs.readFileSync(exePath);
    const sha256 = crypto.createHash('sha256').update(buf).digest('hex');

    const pkcs8Prefix = Buffer.from('302e020100300506032b657004220420', 'hex');
    const seed = Buffer.from(signingKeyHex, 'hex');
    if (seed.length !== 32) {
      throw new Error(`UPDATE_SIGNING_KEY must be 64 hex chars, got ${signingKeyHex.length}`);
    }
    const privKey = crypto.createPrivateKey({
      key: Buffer.concat([pkcs8Prefix, seed]),
      format: 'der',
      type: 'pkcs8',
    });

    const payload = Buffer.from(`remote-control-update-v1\n${version}\n${sha256}\n`, 'utf8');
    const sig = crypto.sign(null, payload, privKey).toString('hex');

    const urls = [];
    if (cnbRepo) {
      urls.push(`https://cnb.cool/${cnbRepo}/-/releases/download/${tag}/remote-control.exe`);
    }
    urls.push(`https://github.com/${githubRepo}/releases/download/${tag}/remote-control.exe`);

    manifest = { version, sha256, notes, urls, sig };
  } else if (inheritPc) {
    const { url, prev } = await fetchPreviousManifest();
    if (!prev.version || !prev.sha256 || !prev.sig || !Array.isArray(prev.urls)) {
      throw new Error(`Previous manifest from ${url} is missing required top-level PC fields`);
    }
    manifest = {
      version: prev.version,
      sha256: prev.sha256,
      notes: prev.notes || '',
      urls: prev.urls,
      sig: prev.sig,
    };
    console.log(`Inherited PC manifest from ${url}: version=${manifest.version}`);
  } else {
    throw new Error('Missing EXE_PATH (set INHERIT_PC=1 for Android-only releases)');
  }

  // Phone section. Android checks the APK's own signing certificate, so it needs no manifest
  // signature; the PC signature above covers only version + exe sha256, so this section can sit
  // beside it. versionCode must match apps/rc-android/app/build.gradle.kts.
  if (apkPath) {
    const apk = fs.readFileSync(apkPath);
    const noBuild = version.split('+')[0];
    const dashIdx = noBuild.indexOf('-');
    const parts = (dashIdx >= 0 ? noBuild.slice(0, dashIdx) : noBuild)
      .split('.').map((p) => parseInt(p, 10) || 0);
    const base = (parts[0] || 0) * 1_000_000 + (parts[1] || 0) * 1_000 + (parts[2] || 0);
    const preMatch = dashIdx >= 0 ? noBuild.slice(dashIdx + 1).match(/(\d+)$/) : null;
    const stage = dashIdx < 0 ? 99 : Math.min(98, Math.max(1, preMatch ? parseInt(preMatch[1], 10) : 1));
    const code = Math.max(1, base * 100 + stage);
    const name = path.basename(apkPath);
    const apkUrls = [];
    if (cnbRepo) apkUrls.push(`https://cnb.cool/${cnbRepo}/-/releases/download/${tag}/${name}`);
    apkUrls.push(`https://github.com/${githubRepo}/releases/download/${tag}/${name}`);
    manifest.android = {
      version,
      notes,
      code,
      sha256: crypto.createHash('sha256').update(apk).digest('hex'),
      size: apk.length,
      urls: apkUrls,
    };
  } else if (inheritAndroid) {
    const { url, prev } = await fetchPreviousManifest();
    if (!prev.android || typeof prev.android !== 'object') {
      throw new Error(`Previous manifest from ${url} has no android section`);
    }
    const android = { ...prev.android };
    if (!android.version && prev.version) {
      android.version = stripTagPrefix(String(prev.version));
    }
    if (!android.notes && prev.notes) {
      android.notes = prev.notes;
    }
    manifest.android = android;
    console.log(
      `Inherited android manifest from ${url}: version=${android.version || '?'}, code=${android.code || '?'}`,
    );
  }
  fs.writeFileSync(manifestOut, JSON.stringify(manifest, null, 2) + '\n', 'utf8');
  console.log(
    `Generated ${manifestOut}: pc=${manifest.version}, android=${manifest.android ? `${manifest.android.version} (${manifest.android.code})` : 'none'}`,
  );
}

async function cnbFetch(urlPath, opts = {}) {
  const url = urlPath.startsWith('http') ? urlPath : `https://api.cnb.cool${urlPath}`;
  const headers = {
    Accept: 'application/vnd.cnb.api+json',
    Authorization: `Bearer ${cnbToken}`,
    ...(opts.headers || {}),
  };
  const res = await fetch(url, { ...opts, headers });
  const text = await res.text();
  if (!res.ok) {
    const err = new Error(`CNB ${opts.method || 'GET'} ${url} -> ${res.status}: ${text}`);
    err.status = res.status;
    throw err;
  }
  return text ? JSON.parse(text) : null;
}

async function defaultBranch() {
  const branches = await cnbFetch(`/${cnbRepo}/-/git/branches`);
  if (!Array.isArray(branches) || branches.length === 0) {
    throw new Error(`CNB repo ${cnbRepo} has no branches; initialize it with at least one commit (e.g. README)`);
  }
  const names = branches.map((b) => b.name);
  return names.includes('main') ? 'main' : names.includes('master') ? 'master' : names[0];
}

async function ensureRelease(relTag, title, branch, makeLatest) {
  try {
    return await cnbFetch(`/${cnbRepo}/-/releases/tags/${encodeURIComponent(relTag)}`);
  } catch (e) {
    if (e.status !== 404) throw e;
  }
  return await cnbFetch(`/${cnbRepo}/-/releases`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      tag_name: relTag,
      name: title,
      body: relTag === 'latest' ? 'Latest update manifest pointer' : notes || `Release ${relTag}`,
      target_commitish: branch,
      make_latest: makeLatest ? 'true' : 'false',
      draft: false,
      prerelease: false,
    }),
  });
}

async function uploadAsset(releaseId, filePath, assetName) {
  const data = fs.readFileSync(filePath);
  const info = await cnbFetch(`/${cnbRepo}/-/releases/${releaseId}/asset-upload-url`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      asset_name: assetName,
      size: data.length,
      overwrite: true,
    }),
  });

  const putRes = await fetch(info.upload_url, {
    method: 'PUT',
    body: data,
  });
  if (!putRes.ok) {
    throw new Error(`PUT asset ${assetName} failed: ${putRes.status} ${await putRes.text()}`);
  }

  await cnbFetch(info.verify_url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ttl: 0 }),
  });
  console.log(`Uploaded ${assetName} (${data.length} bytes) to CNB release ${releaseId}`);
}

async function syncCnb() {
  if (!cnbRepo || !cnbToken) {
    console.log('Skipping CNB sync (CNB_REPO or CNB_TOKEN not set).');
    return;
  }
  requireEnv('TAG', tag);

  const branch = await defaultBranch();
  const hasManifest = Boolean(manifestOut && fs.existsSync(manifestOut));
  const assets = new Map();
  if (assetsDir && fs.existsSync(assetsDir)) {
    for (const entry of fs.readdirSync(assetsDir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (!entry.isFile() || entry.name === 'latest.json') continue;
      assets.set(entry.name, path.join(assetsDir, entry.name));
    }
  }
  for (const p of [exePath, apkPath, ipaPath]) {
    if (p) assets.set(path.basename(p), p);
  }
  const rel = await ensureRelease(tag, tag, branch, Boolean(hasManifest || exePath || apkPath));
  for (const [assetName, filePath] of assets) {
    await uploadAsset(rel.id, filePath, assetName);
  }
  if (hasManifest) {
    await uploadAsset(rel.id, manifestOut, 'latest.json');
    const latestRel = await ensureRelease('latest', 'latest', branch, false);
    await uploadAsset(latestRel.id, manifestOut, 'latest.json');
  }
}

if (args.has('--manifest')) await buildManifest();
if (args.has('--sync-cnb')) await syncCnb();
