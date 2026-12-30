import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

const repo = process.env.GITHUB_REPOSITORY || 'duythiet02/Orbit-Switch';
const base = `https://api.github.com/repos/${repo}`;
async function read(path) {
  const headers = {
    Accept: 'application/vnd.github+json',
    'User-Agent': 'Orbit-Switch-Metrics',
  };
  const token = process.env.ORBIT_METRICS_TOKEN;
  if (token) headers.Authorization = 'Bearer ' + token;
  for (let attempt = 0; ; attempt++) {
    let response;
    try {
      response = await fetch(base + path, {
        headers, redirect: 'error', signal: AbortSignal.timeout(15000),
      });
    } catch (err) {
      if (attempt >= 2) throw err;
      await delay(2 ** attempt * 1000);
      continue;
    }
    if (response.ok) return response.json();
    const remaining = response.headers.get('x-ratelimit-remaining');
    const resetHeader = response.headers.get('x-ratelimit-reset');
    const retry = response.headers.get('retry-after');
    const limited = response.status === 429 ||
      (response.status === 403 && (remaining === '0' || retry !== null));
    let seconds;
    if (retry !== null) {
      const numeric = Number(retry);
      seconds = Number.isFinite(numeric)
        ? numeric
        : (Date.parse(retry) - Date.now()) / 1000;
    } else if (limited && resetHeader !== null && Number.isFinite(Number(resetHeader))) {
      seconds = Math.max(1, Number(resetHeader) - Date.now() / 1000);
    } else {
      seconds = limited ? 60 : 2 ** attempt;
    }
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

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const {downloads, stars, forks} = await getMetrics();
  console.log([new Date().toISOString(), downloads, stars, forks].join(','));
}
