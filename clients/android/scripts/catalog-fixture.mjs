// 仅本机只读目录/资源夹具；模式通过本机文件切换，不开放 HTTP 写入口。
import http from 'node:http';
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { resolve, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../samples/sky-blade-bastion/', import.meta.url));
const modeFile = process.argv[2];
if (!modeFile) throw new Error('Usage: node catalog-fixture.mjs <mode-file>');
const manifest = JSON.parse(readFileSync(resolve(root, 'gamewars.game.json'), 'utf8'));
const files = [];
function walk(dir) {
  for (const name of readdirSync(dir)) {
    const path = resolve(dir, name);
    if (statSync(path).isDirectory()) walk(path);
    else {
      const body = readFileSync(path);
      files.push({
        path: relative(root, path).split(sep).join('/'),
        sha256: createHash('sha256').update(body).digest('hex'),
        size: body.length,
      });
    }
  }
}
walk(root);
const mime = { '.html': 'text/html', '.js': 'application/javascript', '.css': 'text/css', '.json': 'application/json', '.mp4': 'video/mp4' };
const totals = { get: 0, rejectedWrites: 0, modes: {} };
const probeSize = 32 * 1024 * 1024;
const probeBlock = Buffer.from(Array.from({ length: 256 }, (_, i) => i));
let probe;
function resourceProbe() {
  if (!probe) {
    const body = Buffer.alloc(probeSize, probeBlock);
    const file = { path: 'probe.bin', size: body.length, sha256: createHash('sha256').update(body).digest('hex') };
    probe = { body, file };
  }
  return probe;
}
function feed(mode, pub = mode === 'unlisted' ? 'pub-catalog-unlisted' : 'pub-catalog-normal') {
  const entries = mode === 'resources' ? [...files, resourceProbe().file] : files;
  return {
    items: [{
      publicationId: pub, gameId: 'game-catalog-fixture', versionId: 'ver-catalog-fixture',
      slug: 'catalog-fixture', label: 'fixture', title: '模拟云端：机械龙战',
      summary: '仅本机目录验收，不连接线上', orientation: manifest.orientation,
      controls: manifest.controls, entryPath: mode === 'unlisted' ? 'unlisted.html' : manifest.entry,
      totalBytes: entries.reduce((total, file) => total + file.size, 0), bootFiles: manifest.bootFiles,
      files: mode === 'unlisted' ? [] : entries,
      overviewClip: { ...manifest.overviewClip, clipUrl: `/v1/games/play/${pub}/${manifest.overviewClip.clipPath}` },
      defaultSliceId: manifest.climaxSlices[0].id,
      climaxSlices: manifest.climaxSlices.map(slice => ({
        ...slice, preloadBytes: 0, clipUrl: `/v1/games/play/${pub}/${slice.clipPath}`,
      })),
    }],
    nextAfter: null,
  };
}
const server = http.createServer((req, res) => {
  const send = (status, body, type = 'application/json') => {
    res.writeHead(status, { 'Content-Type': type, 'Content-Length': Buffer.byteLength(body) });
    res.end(body);
  };
  if (req.method !== 'GET' && req.method !== 'HEAD') {
    totals.rejectedWrites++;
    return send(405, '{"error":"READ_ONLY_FIXTURE"}');
  }
  totals.get++;
  const path = new URL(req.url, 'http://127.0.0.1').pathname;
  const mode = readFileSync(modeFile, 'utf8').trim();
  if (path === '/v1/games/feed') {
    totals.modes[mode] = (totals.modes[mode] ?? 0) + 1;
    console.log(JSON.stringify({ event: 'feed', mode }));
    if (mode === 'timeout') return; // 保留连接，走客户端真实 read timeout。
    if (mode === 'error') return send(503, '{"error":"CATALOG_TEMPORARY_FAILURE"}');
    if (mode === 'malformed') return send(200, '{"items":');
    if (mode === 'empty') return send(200, '{"items":[],"nextAfter":null}');
    if (mode === 'resources') {
      const items = Array.from({ length: 20 }, (_, i) => {
        const [item] = feed(mode, `pub-probe-${i}`).items;
        return { ...item, title: `性能夹具 ${i}`, gameId: `game-probe-${i}`, versionId: `ver-probe-${i}` };
      });
      return send(200, JSON.stringify({ items, nextAfter: null }));
    }
    if (mode === 'normal' || mode === 'unlisted') return send(200, JSON.stringify(feed(mode)));
    return send(500, '{"error":"INVALID_FIXTURE_MODE"}');
  }
  if (path === '/fixture-stats') return send(200, JSON.stringify(totals));
  const match = /^\/v1\/games\/play\/(pub-catalog-normal|pub-catalog-unlisted|pub-probe-\d+)\/(.+)$/.exec(path);
  if (match) {
    if (match[1] === 'pub-catalog-unlisted') return send(410, '{"error":"PUBLICATION_UNLISTED"}');
    if (mode === 'resources' && match[1].startsWith('pub-probe-') && match[2] === 'probe.bin') {
      return send(200, resourceProbe().body, 'application/octet-stream');
    }
    const item = files.find(item => item.path === match[2]);
    if (!item) return send(404, '{"error":"GAME_FILE_NOT_FOUND"}');
    const body = readFileSync(resolve(root, item.path));
    const type = mime[Object.keys(mime).find(ext => item.path.endsWith(ext))] ?? 'application/octet-stream';
    const range = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range ?? '');
    if (range) {
      const start = Number(range[1]);
      const end = range[2] ? Math.min(Number(range[2]), body.length - 1) : body.length - 1;
      if (start > end) return send(416, '');
      res.writeHead(206, { 'Content-Type': type, 'Content-Range': `bytes ${start}-${end}/${body.length}`,
        'Content-Length': end - start + 1, 'Accept-Ranges': 'bytes' });
      return res.end(req.method === 'HEAD' ? undefined : body.subarray(start, end + 1));
    }
    return send(200, body, type);
  }
  send(404, '{"error":"NOT_FOUND"}');
});
server.listen(18765, '127.0.0.1', () => console.log('CATALOG_FIXTURE_READY 127.0.0.1:18765'));
