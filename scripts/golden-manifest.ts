/**
 * Who owns which golden fixture.
 *
 * `fixtures/golden/` is shared by two producers: the web exporter and the Rust
 * v2 studies. `fixtures/golden/MANIFEST.json` lists every file under exactly one
 * of them. A producer checks and rewrites its own files only. The Rust side reads
 * the same list in `crates/ap-testkit/src/ownership.rs`.
 */

import fs from 'node:fs';
import path from 'node:path';

/** The producer behind `scripts/export-golden-fixtures.ts`. */
export const WEB_PRODUCER = 'web-reference-v0';

/** Every producer whose files are verified somewhere. */
const PRODUCERS = ['algopal-v2-rust', WEB_PRODUCER];

/** Files at the top of the golden folder that describe it. */
const DOCUMENTS = ['MANIFEST.json', 'README.md'];

export interface GoldenManifest {
  /** Files of the web reference, as `/`-separated paths, in listed order. */
  web: string[];
  /** Files of every producer, in listed order. */
  all: string[];
  /** What is wrong with the list itself. */
  problems: string[];
}

export function readManifest(goldenDir: string): GoldenManifest {
  const raw = JSON.parse(fs.readFileSync(path.join(goldenDir, 'MANIFEST.json'), 'utf8')) as {
    schema?: unknown;
    producers?: Record<string, { files?: unknown }>;
  };
  if (raw.schema !== 1 || typeof raw.producers !== 'object' || raw.producers === null) {
    throw new Error('fixtures/golden/MANIFEST.json does not have schema 1 with a list of producers.');
  }

  const listed = (producer: string): string[] => {
    const files = raw.producers?.[producer]?.files;
    if (!Array.isArray(files) || !files.every((file) => typeof file === 'string')) {
      throw new Error(`fixtures/golden/MANIFEST.json has no file list for ${producer}.`);
    }
    return files;
  };

  const all = PRODUCERS.flatMap(listed);
  const repeated = new Set(all.filter((file, index) => all.indexOf(file) !== index));
  return {
    web: listed(WEB_PRODUCER),
    all,
    problems: [
      ...Object.keys(raw.producers)
        .filter((producer) => !PRODUCERS.includes(producer))
        .map((producer) => `unknown producer: ${producer}`),
      ...[...repeated].map((file) => `listed twice: ${file}`),
    ],
  };
}

/** Every file below `dir` as a sorted `/`-separated path. */
export function filesBelow(dir: string): string[] {
  return fs
    .readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => !entry.isDirectory())
    .map((entry) => path.relative(dir, path.join(entry.parentPath, entry.name)).split(path.sep).join('/'))
    .sort();
}

/** Every file of the golden folder except the two that describe it. */
export function fixturesOnDisk(goldenDir: string): string[] {
  return filesBelow(goldenDir).filter((file) => !DOCUMENTS.includes(file));
}

/** The entries of `left` that `right` does not have. */
export function without(left: string[], right: string[]): string[] {
  const known = new Set(right);
  return left.filter((entry) => !known.has(entry));
}
