import { pathToFileURL } from 'node:url';

const base = 'https://api.github.com/repos/duythiet02/Orbit-Switch';
async function read(path) {
  const response = await fetch(base + path, {signal: AbortSignal.timeout(15000)});
  if (!response.ok) throw new Error('GitHub API returned ' + response.status);
  return response.json();
}

export async function getMetrics() {
  const repo = await read('');
  let downloads = 0;
  for (let page = 1; ; page++) {
    const releases = await read('/releases?per_page=100&page=' + page);
    for (const release of releases) {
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
