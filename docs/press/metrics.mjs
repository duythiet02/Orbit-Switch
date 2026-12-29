import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

const base = 'https://api.github.com/repos/duythiet02/Orbit-Switch';
async function read(path) {
  const headers = {Accept: 'application/vnd.github+json'};
  const token = process.env.ORBIT_METRICS_TOKEN;
  if (token) headers.Authorization = 'Bearer ' + token;
  for (let attempt = 0; ; attempt++) {
    const response = await fetch(base + path, {
      headers, redirect: 'error', signal: AbortSignal.timeout(15000),
    });
    if (response.ok) return response.json();
    const remaining = response.headers.get('x-ratelimit-remaining');
    const retry = response.headers.get('retry-after');
    const limited = response.status === 429 ||
      (response.status === 403 && (remaining === '0' || retry !== null));
    const seconds = retry !== null ? Number(retry) : limited ? 60 : 2 ** attempt;
    if (attempt >= 2 || (!limited && response.status < 500) ||
        !Number.isFinite(seconds) || seconds < 0 || seconds > 75) {
      throw new Error(`GitHub API ${path || '/'} returned ${response.status} (remaining: ${remaining ?? 'unknown'})`);
    }
    await response.body?.cancel();
    await delay(Math.max(1, seconds) * 1000);
  }
}

export async function getMetrics() {
  const repo = await read('');
  let downloads = 0;
  for (let page = 1; ; page++) {
    const releases = await read('/releases?per_page=100&page=' + page);
    for (const release of releases) {
      if (release.draft) continue;
      for (const asset of release.assets) {
        if (asset.name === 'Orbit.exe') downloads += asset.download_count;
      }
    }
    if (releases.length < 100) break;
  }
  return {downloads, stars: repo.stargazers_count, forks: repo.forks_count};
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const {downloads, stars, forks} = await getMetrics();
  console.log([new Date().toISOString(), downloads, stars, forks].join(','));
}
