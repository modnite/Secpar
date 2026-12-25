import { writeFile } from 'node:fs/promises';
const headers = { 'User-Agent': 'Secpar-site', Accept: 'application/vnd.github+json' };
if (process.env.GITHUB_TOKEN) headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
const response = await fetch('https://api.github.com/repos/modnite/Secpar/releases?per_page=100', { headers, signal: AbortSignal.timeout(20000) });
if (!response.ok) throw Error(`Release lookup failed (${response.status})`);
const releases = await response.json(), result = {};
const names = { windows: 'Secpar-Windows-x64-setup.exe', linux: 'Secpar-Linux-x64.AppImage', arch: 'Secpar-Linux-x64.pkg.tar.zst', android: 'Secpar.apk' };
// Newer formats: listed once a release carries them, and never a reason to fail the deploy.
const optional = { 'windows-portable': 'Secpar-Windows-x64-portable.zip', 'linux-portable': 'Secpar-Linux-x64-portable.tar.gz', 'mac-x64': 'Secpar-macOS-Intel.tar.gz', 'mac-arm64': 'Secpar-macOS-AppleSilicon.tar.gz' };
// The oldest macOS each Mac app runs on. The app doesn't offer a version its Mac can't run. Raise it
// with the release that needs it, together with LSMinimumSystemVersion in desktop/packaging/mac_info.py.
const minimum = { 'mac-x64': '10.15', 'mac-arm64': '11.0' };
for (const [platform, name] of [...Object.entries(names), ...Object.entries(optional)]) {
  // vX.Y.Z or a revision of it, vX.Y.Z-rN, which follows vX.Y.Z and comes before the next release.
  const part = tag => { const [base, rev] = tag.slice(1).split('-r'); return [...base.split('.').map(Number), Number(rev ?? 0)]; };
  const candidates = releases.filter(r => !r.draft && /^v\d+\.\d+\.\d+(-r\d+)?$/.test(r.tag_name)).sort((a, b) => {
    const x = part(a.tag_name), y = part(b.tag_name);
    return y[0] - x[0] || y[1] - x[1] || y[2] - x[2] || y[3] - x[3];
  });
  for (const release of candidates) {
    const asset = release.assets.find(a => a.name === name);
    if (!asset) continue;
    const expected = `https://github.com/modnite/Secpar/releases/download/${release.tag_name}/${name}`;
    if (asset.browser_download_url !== expected || !/^sha256:[a-f0-9]{64}$/.test(asset.digest) || !(asset.size > 0)) continue;
    result[platform] = { version: release.tag_name.slice(1), url: expected, size: asset.size, sha256: asset.digest.slice(7), minimum: minimum[platform] };
    break;
  }
  if (!result[platform] && names[platform]) throw Error(`No verified ${platform} download found`);
}
await writeFile(new URL('./public/releases.json', import.meta.url), JSON.stringify(result, null, 2) + '\n');
console.log('Updated public platform downloads:', Object.keys(result).join(', '));
