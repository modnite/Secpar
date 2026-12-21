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

// Look around: tabs that swap the screenshots.
{
  const tabs = [...document.querySelectorAll('.tabs [role=tab]')];
  const pick = tab => {
    for (const t of tabs) {
      const on = t === tab;
      t.setAttribute('aria-selected', on);
      t.tabIndex = on ? 0 : -1;
      document.getElementById(t.getAttribute('aria-controls')).hidden = !on;
    }
  };
  tabs.forEach((t, i) => {
    t.addEventListener('click', () => pick(t));
    t.addEventListener('keydown', e => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (!step) return;
      const next = tabs[(i + step + tabs.length) % tabs.length];
      pick(next); next.focus(); e.preventDefault();
    });
  });
}

// Themes: the same screen in each theme and accent.
{
  const stage = document.querySelector('.theme-stage');
  const accents = [['mint', '#0affb6', '#006b4f'], ['blue', '#60a5fa', '#1d4ed8'], ['violet', '#a78bfa', '#6d28d9'], ['pink', '#f472b6', '#be185d'], ['orange', '#fb923c', '#c2410c'], ['cyan', '#22d3ee', '#0e7490'], ['lime', '#a3e635', '#4d7c0f'], ['gold', '#facc15', '#92400e'], ['red', '#f87171', '#b91c1c']];
  const names = { dark: 'Dark', oled: 'OLED', light: 'Light' };
  if (stage) {
    const box = stage.querySelector('.swatches');
    let theme = 'dark', accent = 'mint';
    for (const [name, dark, light] of accents) {
      const b = document.createElement('button');
      b.className = 'swatch'; b.setAttribute('role', 'radio'); b.dataset.accent = name;
      b.setAttribute('aria-label', name[0].toUpperCase() + name.slice(1));
      b.setAttribute('aria-checked', name === accent);
      b.style.setProperty('--c', dark); b.style.setProperty('--l', light);
      box.append(b);
    }
    const show = () => {
      stage.dataset.theme = theme;
      stage.style.setProperty('--a', accents.find(x => x[0] === accent)[1]);
      stage.querySelectorAll('[data-theme][role=radio]').forEach(b => b.setAttribute('aria-checked', b.dataset.theme === theme));
      stage.querySelectorAll('[data-accent]').forEach(b => b.setAttribute('aria-checked', b.dataset.accent === accent));
      const label = `${names[theme]} theme with the ${accent[0].toUpperCase() + accent.slice(1)} accent`;
      const d = document.getElementById('theme-desktop'), a = document.getElementById('theme-android');
      d.src = `/assets/themes/${theme}-${accent}.webp`; d.alt = `Computers on desktop in the ${label}`;
      a.src = `/assets/themes/android-${theme}-${accent}.webp`; a.alt = `Computers on an Android phone in the ${label}`;
    };
    stage.addEventListener('click', e => {
      const b = e.target.closest('button[role=radio]');
      if (!b) return;
      if (b.dataset.theme) theme = b.dataset.theme;
      if (b.dataset.accent) accent = b.dataset.accent;
      show();
    });
  }
}
