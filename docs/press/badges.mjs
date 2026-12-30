import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { getMetrics } from './metrics.mjs';

const outDir = process.argv[2] || fileURLToPath(new URL('../../badges', import.meta.url));
const metrics = await getMetrics();
const badges = [
  ['downloads', 'Orbit.exe downloads', metrics.downloads, 162, '#1357CB', 'M8 2v8m-3-3 3 3 3-3M2 10v3h12v-3'],
  ['stars', 'Stars', metrics.stars, 74, '#AC5000', 'M8 1.4l2.05 4.1 4.55.66-3.3 3.21.78 4.54L8 11.76l-4.08 2.15.78-4.54-3.3-3.21 4.55-.66Z'],
  ['forks', 'Forks', metrics.forks, 76, '#6241C5', 'M3 5v1q0 2 5 2t5-2V5M8 8v3M5 3a2 2 0 1 1-4 0 2 2 0 1 1 4 0M15 3a2 2 0 1 1-4 0 2 2 0 1 1 4 0M10 13a2 2 0 1 1-4 0 2 2 0 1 1 4 0'],
];
await mkdir(outDir, {recursive: true});
for (const [name, label, value, left, color, icon] of badges) {
  if (!Number.isSafeInteger(value) || value < 0) throw new Error('Invalid ' + name);
  const count = value.toLocaleString('en-US');
  const width = left + 22 + count.length * 9;
  const title = label + ': ' + count;
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="32" role="img" aria-label="${title}">
  <title>${title}</title>
  <defs>
    <linearGradient id="glass" x2="0" y2="1">
      <stop stop-color="#fff" stop-opacity=".27"/><stop offset=".55" stop-color="#fff" stop-opacity="0"/>
    </linearGradient>
  </defs>
  <rect width="${width}" height="32" rx="16" fill="#EDF3FF"/>
  <rect x=".5" y=".5" width="${width-1}" height="31" rx="15.5" fill="none" stroke="#CEDCF7"/>
  <rect x="${left}" y="3" width="${width-left-3}" height="26" rx="13" fill="${color}"/>
  <rect x="1" y="1" width="${width-2}" height="30" rx="15" fill="url(#glass)"/>
  <path transform="translate(10 8)" d="${icon}" stroke="${color}" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.6" fill="none"/>
  <g font-family="Arial, sans-serif" font-size="12" font-weight="bold">
    <text x="32" y="20" fill="#20365C">${label}</text>
    <text x="${(left+width-3)/2}" y="20" text-anchor="middle" fill="white">${count}</text>
  </g>
</svg>\n`;
  await writeFile(path.join(outDir, name + '.svg'), svg);
}
