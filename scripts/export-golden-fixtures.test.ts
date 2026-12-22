/**
 * Ownership tests for the golden fixture exporter (audit F04).
 *
 * Every test runs the real exporter on its own copy of `fixtures/`. The exporter
 * works in its current folder, so the repository's fixtures are never written.
 */

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import zlib from 'node:zlib';

const REPO = process.cwd();
const EXPORTER = path.join(REPO, 'scripts', 'export-golden-fixtures.ts');
const TSX = require.resolve('tsx/cli');

const RUST_STUDIES = [
  'research/btc_1h__cpcv.json',
  'research/btc_1h__reality_check.json',
  'research/spy_1h__cpcv.json',
  'research/spy_1h__reality_check.json',
];
const WEB_JSON = 'cli/commands.json';
const WEB_GZIP = 'risk/cases.json.gz';
const WEB_YAML = 'dsl/inputs/case_02_ema_trend.yaml';

const copies: string[] = [];
after(() => {
  for (const copy of copies) fs.rmSync(copy, { recursive: true, force: true });
});

/** A disposable project folder that holds nothing but a copy of the fixtures. */
function copyOfFixtures(): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'algopal-fixtures-'));
  copies.push(root);
  for (const part of ['datasets', 'golden']) {
    fs.cpSync(path.join(REPO, 'fixtures', part), path.join(root, 'fixtures', part), { recursive: true });
  }
  return root;
}

function golden(root: string, relative: string): string {
  return path.join(root, 'fixtures', 'golden', ...relative.split('/'));
}

/** Every file below the golden folder with its bytes, keyed by relative path. */
function snapshot(root: string): Map<string, string> {
  const base = golden(root, '.');
  const files = fs
    .readdirSync(base, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => path.join(entry.parentPath, entry.name));
  return new Map(
    files.map((file) => [
      path.relative(base, file).split(path.sep).join('/'),
      fs.readFileSync(file).toString('base64'),
    ])
  );
}

function run(root: string, ...args: string[]): { status: number | null; output: string } {
  assert.notEqual(path.resolve(root), path.resolve(REPO), 'the exporter must never run on the repository');
  const result = spawnSync(process.execPath, [TSX, EXPORTER, ...args], { cwd: root, encoding: 'utf8' });
  return { status: result.status, output: `${result.stdout}${result.stderr}`.replaceAll('\\', '/') };
}

function editManifest(root: string, edit: (producers: Record<string, { files: string[] }>) => void): void {
  const file = golden(root, 'MANIFEST.json');
  const manifest = JSON.parse(fs.readFileSync(file, 'utf8')) as {
    producers: Record<string, { files: string[] }>;
  };
  edit(manifest.producers);
  fs.writeFileSync(file, JSON.stringify(manifest, null, 2));
}

test('the check passes on the frozen fixtures and leaves them alone', () => {
  const root = copyOfFixtures();
  const before = snapshot(root);
  const { status, output } = run(root, '--check');
  assert.equal(status, 0, output);
  assert.match(output, /505 web fixtures match, 509 files listed/);
  assert.deepEqual(snapshot(root), before);
});

test('an export rewrites its own changed files and nothing else', () => {
  const root = copyOfFixtures();
  const frozen = snapshot(root);
  fs.appendFileSync(golden(root, WEB_JSON), ' ');
  fs.writeFileSync(golden(root, WEB_GZIP), 'not a gzip file');
  fs.rmSync(golden(root, WEB_YAML));
  // Bytes only their owner can know: an export must not put anything back here.
  for (const owned of ['README.md', ...RUST_STUDIES]) fs.appendFileSync(golden(root, owned), '\n');
  const before = snapshot(root);

  const { status, output } = run(root);
  assert.equal(status, 0, output);

  const exported = snapshot(root);
  for (const owned of ['README.md', ...RUST_STUDIES]) {
    assert.equal(exported.get(owned), before.get(owned), `${owned} must survive a web export`);
  }
  for (const own of [WEB_JSON, WEB_YAML]) {
    assert.equal(exported.get(own), frozen.get(own), `${own} must be restored`);
  }
  const text = zlib.gunzipSync(Buffer.from(exported.get(WEB_GZIP) ?? '', 'base64'));
  const original = zlib.gunzipSync(Buffer.from(frozen.get(WEB_GZIP) ?? '', 'base64'));
  assert.ok(text.equals(original), `${WEB_GZIP} must be restored`);
  assert.deepEqual([...exported.keys()], [...frozen.keys()], 'no file may appear or disappear');

  const restored = new Set([WEB_JSON, WEB_GZIP, WEB_YAML]);
  const touched = [...before.keys()].filter((name) => exported.get(name) !== before.get(name));
  assert.deepEqual(touched.filter((name) => !restored.has(name)), [], 'unchanged files keep their bytes');
});

test('the check names every changed, unknown and missing file', () => {
  const root = copyOfFixtures();
  fs.appendFileSync(golden(root, WEB_JSON), ' ');
  fs.writeFileSync(golden(root, WEB_GZIP), zlib.gzipSync('{}'));
  fs.rmSync(golden(root, WEB_YAML));
  fs.rmSync(golden(root, RUST_STUDIES[0]));
  fs.writeFileSync(golden(root, 'research/btc_1h__someone_else.json'), '{}');

  const { status, output } = run(root, '--check');
  assert.equal(status, 1, output);
  assert.match(output, new RegExp(`differs from the export: ${WEB_JSON}`));
  assert.match(output, new RegExp(`differs from the export: ${WEB_GZIP}`));
  assert.match(output, new RegExp(`listed but not on disk: ${WEB_YAML}`));
  assert.match(output, new RegExp(`listed but not on disk: ${RUST_STUDIES[0]}`));
  assert.match(output, /on disk but not listed: research\/btc_1h__someone_else\.json/);
  assert.doesNotMatch(output, /README|MANIFEST/, 'the two documents are not fixtures');
});

test('the check refuses a file with two owners, an unknown owner or the wrong one', () => {
  const root = copyOfFixtures();
  editManifest(root, (producers) => {
    producers['algopal-v2-rust'].files.push(WEB_JSON);
    producers['web-reference-v0'].files.push(WEB_GZIP);
  });
  const twice = run(root, '--check');
  assert.equal(twice.status, 1, twice.output);
  assert.match(twice.output, new RegExp(`listed twice: ${WEB_JSON}`));
  assert.match(twice.output, new RegExp(`listed twice: ${WEB_GZIP}`));

  const moved = copyOfFixtures();
  editManifest(moved, (producers) => {
    producers['nobody'] = { files: producers['algopal-v2-rust'].files.splice(0, 1) };
  });
  const nobody = run(moved, '--check');
  assert.equal(nobody.status, 1, nobody.output);
  assert.match(nobody.output, /unknown producer: nobody/);
});

test('an export stops before writing when its files are not the listed ones', () => {
  const root = copyOfFixtures();
  editManifest(root, (producers) => {
    const web = producers['web-reference-v0'].files;
    web.splice(web.indexOf(WEB_YAML), 1);
    web.push(...producers['algopal-v2-rust'].files.splice(0, 1));
  });
  fs.appendFileSync(golden(root, WEB_JSON), ' ');
  const before = snapshot(root);

  const { status, output } = run(root);
  assert.equal(status, 1, output);
  assert.match(output, new RegExp(`exported but not listed: ${WEB_YAML}`));
  assert.match(output, new RegExp(`listed but not exported: ${RUST_STUDIES[0]}`));
  assert.deepEqual(snapshot(root), before, 'a refused export writes nothing');
});
