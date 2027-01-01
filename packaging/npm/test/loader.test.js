'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const L = require('../lib/loader');

const T = 'x86_64-unknown-linux-gnu';

test('выбор платформы', () => {
  assert.strictEqual(L.platformTarget('darwin', 'arm64'), 'aarch64-apple-darwin');
  assert.strictEqual(L.platformTarget('linux', 'x64'), T);
  assert.throws(() => L.platformTarget('win32', 'x64'), /не поддержана/);
  assert.throws(() => L.platformTarget('linux', 'ia32'), /не поддержана/);
});

test('шаблон URL', () => {
  assert.strictEqual(
    L.assetUrl('1.2.3', 'aarch64-apple-darwin'),
    'https://github.com/UntracedSolutions/untra/releases/download/v1.2.3/untra-v1.2.3-aarch64-apple-darwin.tar.gz',
  );
});

test('проверка хеша и разбор зашитых хешей', () => {
  const data = Buffer.from('abc');
  const h = L.sha256(data);
  assert.strictEqual(h, 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
  L.verify(data, h);
  assert.throws(() => L.verify(data, '0'.repeat(64)), /sha256 не совпал/);
  assert.throws(() => L.verify(data, null), /sha256 не совпал/);
  assert.throws(() => L.expectedHashes({ version: '1', targets: {} }, '1', T), /нет хешей/);
  assert.throws(() => L.expectedHashes({ version: '2', targets: { [T]: { archive: h, binary: h } } }, '1', T), /нет хешей/);
  assert.deepStrictEqual(L.expectedHashes({ version: '1', targets: { [T]: { archive: h, binary: h } } }, '1', T), { archive: h, binary: h });
});

function mk(archive, bin) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'untra-test-'));
  const checksums = { version: '9.9.9', targets: { [T]: { archive: L.sha256(archive), binary: L.sha256(bin) } } };
  const calls = [];
  const fetch = async (url) => {
    calls.push(url);
    return archive;
  };
  const extract = (_b, dest) => {
    fs.writeFileSync(path.join(dest, 'untra'), bin);
    fs.mkdirSync(path.join(dest, 'chromium-data'));
  };
  return { home, calls, opts: { env: { UNTRA_HOME: home }, version: '9.9.9', platform: 'linux', arch: 'x64', checksums, fetch, extract } };
}

test('ensureBinary: хеши верны — бинарник в кэше, второй раз без сети', async () => {
  const { home, calls, opts } = mk(Buffer.from('archive'), Buffer.from('bin'));
  const bin = await L.ensureBinary(opts);
  assert.strictEqual(fs.readFileSync(bin, 'utf8'), 'bin');
  assert.strictEqual(calls.length, 1);
  await L.ensureBinary(opts);
  assert.strictEqual(calls.length, 1);
  assert.ok(home);
});

test('ensureBinary: подмена бинарника в кэше — отказ при запуске', async () => {
  const { home, opts } = mk(Buffer.from('archive'), Buffer.from('bin'));
  const bin = await L.ensureBinary(opts);
  fs.writeFileSync(bin, 'tampered');
  await assert.rejects(L.ensureBinary(opts), /sha256 не совпал/);
  assert.ok(home);
});

test('ensureBinary: неверный хеш архива — отказ, бинарника нет', async () => {
  const { home, opts } = mk(Buffer.from('archive'), Buffer.from('bin'));
  opts.fetch = async () => Buffer.from('evil');
  opts.extract = () => assert.fail('не должен распаковывать');
  await assert.rejects(L.ensureBinary(opts), /sha256 не совпал/);
  assert.ok(!fs.existsSync(path.join(home, '9.9.9', 'untra')));
});

test('ensureBinary: бинарник из архива с чужим хешем — отказ', async () => {
  const { home, opts } = mk(Buffer.from('archive'), Buffer.from('bin'));
  opts.extract = (_b, dest) => fs.writeFileSync(path.join(dest, 'untra'), 'other');
  await assert.rejects(L.ensureBinary(opts), /sha256 не совпал/);
  assert.ok(!fs.existsSync(path.join(home, '9.9.9', 'untra')));
});

test('ensureBinary: нет хешей для платформы — отказ до сети', async () => {
  const { opts, calls } = mk(Buffer.from('a'), Buffer.from('b'));
  opts.checksums = { version: '9.9.9', targets: {} };
  await assert.rejects(L.ensureBinary(opts), /нет хешей/);
  assert.strictEqual(calls.length, 0);
});

test('ensureBinary: пропал chromium-data — скачивает заново; архив без него — отказ', async () => {
  const { home, calls, opts } = mk(Buffer.from('archive'), Buffer.from('bin'));
  const data = path.join(home, '9.9.9', 'chromium-data');
  await L.ensureBinary(opts);
  fs.rmSync(data, { recursive: true });
  await L.ensureBinary(opts);
  assert.strictEqual(calls.length, 2);
  assert.ok(fs.existsSync(data));
  fs.rmSync(path.join(home, '9.9.9'), { recursive: true });
  opts.extract = (_b, dest) => fs.writeFileSync(path.join(dest, 'untra'), 'bin');
  await assert.rejects(L.ensureBinary(opts), /нет каталога chromium-data/);
  assert.ok(!fs.existsSync(path.join(home, '9.9.9', 'untra')));
});

test('extractTarGz: только untra и chromium-data, прочие записи не извлекаются', () => {
  const src = fs.mkdtempSync(path.join(os.tmpdir(), 'untra-src-'));
  const dest = fs.mkdtempSync(path.join(os.tmpdir(), 'untra-dst-'));
  fs.writeFileSync(path.join(src, 'untra'), 'bin');
  fs.writeFileSync(path.join(src, 'evil'), 'x');
  fs.mkdirSync(path.join(src, 'chromium-data/a'), { recursive: true });
  fs.writeFileSync(path.join(src, 'chromium-data/a/b.css'), 'c');
  const tar = spawnSync('tar', ['-czf', '-', '-C', src, 'evil', 'untra', 'chromium-data']);
  // extractTarGz не экспортируется; проверяем через ensureBinary с настоящим tar
  const checksums = { version: '9.9.9', targets: { [T]: { archive: L.sha256(tar.stdout), binary: L.sha256(Buffer.from('bin')) } } };
  return L.ensureBinary({ env: { UNTRA_HOME: dest }, version: '9.9.9', platform: 'linux', arch: 'x64', checksums, fetch: async () => tar.stdout }).then((bin) => {
    assert.strictEqual(fs.readFileSync(bin, 'utf8'), 'bin');
    assert.ok(!fs.existsSync(path.join(dest, '9.9.9', 'evil')));
    assert.strictEqual(fs.readFileSync(path.join(dest, '9.9.9', 'chromium-data/a/b.css'), 'utf8'), 'c');
  });
});
