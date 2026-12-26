const base = 'https://api.github.com/repos/duythiet02/Orbit-Switch';
async function read(path) {
  const response = await fetch(base + path, {signal: AbortSignal.timeout(15000)});
  if (!response.ok) throw new Error('GitHub API returned ' + response.status);
  return response.json();
}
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
console.log([new Date().toISOString(),downloads,repo.stargazers_count,repo.forks_count].join(','));
