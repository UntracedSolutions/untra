'use strict';
// Загрузчик бинарника untra: выбор платформы, скачивание из релиза, проверка sha256.
// Сеть — только при первом запуске (ленивая загрузка), postinstall не используется.

const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const https = require('node:https');
const { spawnSync } = require('node:child_process');

// Таблицы агента, которые бинарник читает с диска рядом с собой (ADR 040 п. 1).
const DATA_DIR = 'chromium-data';
const DATA_FILE = /^chromium-data\/[\w./-]*[\w-]$/;
const DEFAULT_BASE = 'https://github.com/UntracedSolutions/untra/releases/download';

const TARGETS = {
  'darwin-arm64': 'aarch64-apple-darwin',
  'darwin-x64': 'x86_64-apple-darwin',
  'linux-arm64': 'aarch64-unknown-linux-gnu',
  'linux-x64': 'x86_64-unknown-linux-gnu',
};

function platformTarget(platform, arch) {
  const target = TARGETS[`${platform}-${arch}`];
  if (!target) {
    throw new Error(`untra: платформа ${platform}-${arch} не поддержана (есть: ${Object.keys(TARGETS).join(', ')})`);
  }
  return target;
}

function assetName(version, target) {
  return `untra-v${version}-${target}.tar.gz`;
}

// Шаблон: {base}/v{version}/{asset}; base можно заменить UNTRA_DOWNLOAD_BASE (зеркало).
function assetUrl(version, target, base = DEFAULT_BASE) {
  const root = base.replace(/\/+$/, '');
  return `${root}/v${version}/${assetName(version, target)}`;
}

// Хеши зашиты в пакет при выпуске (checksums.json, скрипт packaging/gen_checksums.py):
// {"version": "...", "targets": {"<target>": {"archive": "<hex>", "binary": "<hex>"}}}.
// С зеркала хеши не берутся.
function loadChecksums() {
  return JSON.parse(fs.readFileSync(path.join(__dirname, '..', 'checksums.json'), 'utf8'));
}

function expectedHashes(checksums, version, target) {
  const e = checksums && checksums.version === version && checksums.targets && checksums.targets[target];
  if (!e || !/^[0-9a-f]{64}$/.test(e.archive || '') || !/^[0-9a-f]{64}$/.test(e.binary || '')) {
    throw new Error(`untra: в пакете нет хешей для ${target} версии ${version}`);
  }
  return e;
}

function sha256(buf) {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

function verify(buf, expected) {
  const actual = sha256(buf);
  if (!expected || actual !== String(expected).toLowerCase()) {
    throw new Error(`untra: sha256 не совпал (ожидалось ${expected}, получено ${actual})`);
  }
}

function get(url, redirects = 5) {
  return new Promise((resolve, reject) => {
    https
      .get(url, { headers: { 'user-agent': 'untra-npm-loader' } }, (res) => {
        if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
          res.resume();
          if (redirects === 0) return reject(new Error(`untra: слишком много перенаправлений: ${url}`));
          return resolve(get(new URL(res.headers.location, url).toString(), redirects - 1));
        }
        if (res.statusCode !== 200) {
          res.resume();
          return reject(new Error(`untra: ${url}: HTTP ${res.statusCode}`));
        }
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => resolve(Buffer.concat(chunks)));
        res.on('error', reject);
      })
      .on('error', reject);
  });
}

function cacheDir(version, env = process.env) {
  const root = env.UNTRA_HOME || path.join(env.XDG_CACHE_HOME || path.join(os.homedir(), '.cache'), 'untra');
  return path.join(root, version);
}

// Возвращает путь к бинарнику; скачивает при отсутствии. Хеш бинарника из кэша сверяется при каждом запуске.
// fetch, extract и checksums подменяются в тестах.
async function ensureBinary(opts = {}) {
  const env = opts.env || process.env;
  const version = opts.version || require('../package.json').version;
  const target = platformTarget(opts.platform || process.platform, opts.arch || process.arch);
  const expected = expectedHashes(opts.checksums || loadChecksums(), version, target);
  const dir = cacheDir(version, env);
  const bin = path.join(dir, 'untra');
  const data = path.join(dir, DATA_DIR);
  if (fs.existsSync(bin) && fs.existsSync(data)) {
    verify(fs.readFileSync(bin), expected.binary);
    return bin;
  }

  const base = env.UNTRA_DOWNLOAD_BASE || DEFAULT_BASE;
  const fetch = opts.fetch || get;
  const extract = opts.extract || extractTarGz;
  const archive = await fetch(assetUrl(version, target, base));
  verify(archive, expected.archive);

  fs.mkdirSync(dir, { recursive: true });
  const tmp = fs.mkdtempSync(path.join(dir, 'tmp-'));
  try {
    extract(archive, tmp);
    const extracted = path.join(tmp, 'untra');
    if (!fs.existsSync(extracted)) throw new Error('untra: в архиве нет файла untra');
    verify(fs.readFileSync(extracted), expected.binary);
    const extractedData = path.join(tmp, DATA_DIR);
    if (!fs.existsSync(extractedData)) throw new Error(`untra: в архиве нет каталога ${DATA_DIR}`);
    fs.chmodSync(extracted, 0o755);
    // Данные — раньше бинарника: его наличие означает законченную установку.
    if (!fs.existsSync(data)) fs.renameSync(extractedData, data);
    fs.renameSync(extracted, bin);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  return bin;
}

// Из архива извлекаются только файл untra (по точному имени записи) и файлы каталога chromium-data.
function extractTarGz(buf, dest) {
  const list = spawnSync('tar', ['-tzf', '-'], { input: buf, maxBuffer: 1 << 24 });
  if (list.status !== 0) throw new Error(`untra: tar не смог прочитать архив (${list.status})`);
  const names = list.stdout.toString('utf8').split('\n').map((n) => n.replace(/^\.\//, ''));
  if (!names.includes('untra')) throw new Error('untra: в архиве нет файла untra');
  const prefix = list.stdout.toString('utf8').startsWith('./') ? './' : '';
  const entries = names
    .filter((n) => n === 'untra' || (DATA_FILE.test(n) && !n.split('/').includes('..')))
    .map((n) => prefix + n);
  const r = spawnSync('tar', ['-xzf', '-', '-C', dest, '--no-same-owner', '--no-same-permissions', ...entries], { input: buf });
  if (r.status !== 0) throw new Error(`untra: tar не смог распаковать архив (${r.status})`);
}

module.exports = {
  DEFAULT_BASE,
  TARGETS,
  platformTarget,
  assetName,
  assetUrl,
  loadChecksums,
  expectedHashes,
  sha256,
  verify,
  cacheDir,
  ensureBinary,
};
