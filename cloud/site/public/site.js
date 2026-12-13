const downloads = ['windows', 'windows-portable', 'linux', 'linux-portable', 'arch', 'android', 'mac-x64', 'mac-arm64'];
const trusted = url => { try { const u = new URL(url); return u.origin === 'https://github.com' && u.pathname.startsWith('/modnite/Secpar/releases/download/'); } catch { return false; } };

// The download that suits this device, like a browser's own download page: Windows gets the
// installer, a Mac the build for its chip, Linux the AppImage, Android the app. iPhones and
// anything unknown keep the plain link to the list.
async function detect() {
  const ua = navigator.userAgent, data = navigator.userAgentData;
  if (/Android/i.test(ua)) return { os: 'android', key: 'android', name: 'Android', detail: 'Android app, .apk' };
  if (/iPhone|iPad|iPod/i.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return null;
  if (/Windows/i.test(ua)) return { os: 'windows', key: 'windows', name: 'Windows', detail: 'Windows installer, .exe' };
  if (/Macintosh|Mac OS X/i.test(ua)) {
    let arm = null;
    try { if (data?.getHighEntropyValues) arm = (await data.getHighEntropyValues(['architecture'])).architecture === 'arm'; } catch {}
    if (arm === null) {
      // Safari and Firefox do not say which chip; the graphics name does (Apple M1 or Intel).
      try {
        const gl = document.createElement('canvas').getContext('webgl');
        const info = gl && gl.getExtension('WEBGL_debug_renderer_info');
        const gpu = info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : '';
        if (/Apple (M\d|GPU)/i.test(gpu)) arm = true; else if (/Intel|AMD|Radeon|NVIDIA/i.test(gpu)) arm = false;
      } catch {}
    }
    if (arm === null) return { os: 'mac', key: null, name: 'Mac', detail: '' };
    return arm ? { os: 'mac', key: 'mac-arm64', name: 'Mac', detail: 'Apple Silicon, .tar.gz' }
               : { os: 'mac', key: 'mac-x64', name: 'Mac', detail: 'Intel Mac, .tar.gz' };
  }
  if (/Linux|X11|CrOS/i.test(ua)) return { os: 'linux', key: 'linux', name: 'Linux', detail: 'AppImage for x86-64' };
  return null;
}

function present(found) {
  if (!found) return;
  const row = document.querySelector(`.download-row[data-os="${found.os}"]`);
  if (row) {
    row.classList.add('mine');
    row.querySelector('.detected')?.removeAttribute('hidden');
    row.parentElement.prepend(row);
  }
  const get = document.getElementById('get');
  const link = found.key && document.querySelector(`[data-download="${found.key}"]`);
  document.getElementById('get-label').textContent = `Download for ${found.name}`;
  if (!link) return; // A Mac whose chip is unknown: the button opens the list with both builds.
  get.href = link.href;
  get.dataset.key = found.key;
  document.getElementById('get-detail').textContent = found.detail;
  document.getElementById('get-note').hidden = false;
  link.classList.add('preferred');
}

const releases = fetch('/releases.json').then(r => { if (!r.ok) throw Error(); return r.json(); }).then(releases => {
  for (const platform of downloads) {
    const release = releases[platform];
    if (!release || !/^\d+\.\d+\.\d+(-r\d+)?$/.test(release.version) || !trusted(release.url)) continue;
    for (const link of document.querySelectorAll(`[data-download="${platform}"]`)) link.href = release.url;
    const label = document.querySelector(`[data-version="${platform}"]`);
    if (label) label.textContent = release.version;
  }
}).catch(() => {});

detect().then(found => releases.then(() => {
  present(found);
  // The hero button follows any newer link the list just received.
  const get = document.getElementById('get');
  const link = get.dataset.key && document.querySelector(`.choices [data-download="${get.dataset.key}"]`);
  if (link) get.href = link.href;
})).catch(() => {});
