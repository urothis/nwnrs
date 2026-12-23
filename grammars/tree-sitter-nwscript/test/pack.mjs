#!/usr/bin/env node

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const root = fileURLToPath(new URL('../../..', import.meta.url));

test('grammar metadata agrees with the npm package and parser', async () => {
  const read = async name => JSON.parse(await readFile(new URL(`../${name}`, import.meta.url), 'utf8'));
  const pkg = await read('package.json');
  const { grammars, metadata } = await read('tree-sitter.json');
  const parser = await read('src/grammar.json');
  assert.equal(grammars[0].name, 'nwscript');
  assert.equal(parser.name, grammars[0].name);
  assert.equal(metadata.license, 'GPL-3.0-only');
  assert.equal(metadata.license, pkg.license);
  assert.equal(metadata.version, pkg.version);
});

test('packed Tree-sitter npm artifact contains generated sources and loads', async () => {
  const temporary = await mkdtemp(join(tmpdir(), 'nwnrs-tree-sitter-npm-'));
  try {
    const npmEnvironment = { ...process.env, npm_config_cache: join(temporary, 'npm-cache') };
    // Codex/VS Code extension hosts may export this globally. It makes
    // node-gyp-build look for an Electron ABI even though this smoke test runs
    // the ordinary Node executable.
    delete npmEnvironment.ELECTRON_RUN_AS_NODE;
    delete npmEnvironment.npm_config_runtime;
    delete npmEnvironment.NPM_CONFIG_RUNTIME;
    const packed = JSON.parse(execFileSync(
      'npm',
      ['pack', '--workspace=@nwnrs/tree-sitter-nwscript', '--pack-destination', temporary, '--json'],
      { cwd: root, encoding: 'utf8', env: npmEnvironment },
    ));
    const tarball = join(temporary, Object.values(packed)[0].filename);
    const entries = execFileSync('tar', ['-tzf', tarball], { encoding: 'utf8' });
    for (const required of [
      'package/LICENSE',
      'package/src/parser.c',
      'package/src/node-types.json',
      'package/bindings/node/binding.cc',
    ]) {
      assert.match(entries, new RegExp(`^${required.replaceAll('.', '\\.')}$`, 'mu'));
    }

    execFileSync('npm', ['init', '-y'], {
      cwd: temporary,
      stdio: 'ignore',
      env: npmEnvironment,
    });
    // The parser runtime is deliberately a peer: editors choose the runtime
    // appropriate for their process. Avoid installing that peer here because
    // node-tree-sitter does not publish binaries for every Node ABI. Rust and
    // Tree-sitter CLI tests exercise parsing; this clean-room package test
    // proves the published grammar's own N-API binding can build and load.
    execFileSync('npm', [
      'install', '--ignore-scripts', '--legacy-peer-deps', '--no-audit', '--no-fund',
      tarball,
    ], { cwd: temporary, stdio: 'inherit', env: npmEnvironment });
    const runtime = { cwd: temporary, env: npmEnvironment };
    if (Number(execFileSync('npm', ['--version'], runtime).toString().split('.')[0]) >= 12) {
      execFileSync('npm', ['install-scripts', 'approve', '@nwnrs/tree-sitter-nwscript'], runtime);
    }
    execFileSync('npm', ['rebuild', '@nwnrs/tree-sitter-nwscript'], {
      cwd: temporary,
      stdio: 'inherit',
      env: npmEnvironment,
    });
    const smokeScript = "const language=require('@nwnrs/tree-sitter-nwscript'); if(!language || typeof language !== 'object') process.exit(1);";
    const loaded = execFileSync('node', [
      '-e', smokeScript,
    ], { cwd: temporary, encoding: 'utf8', env: npmEnvironment });
    assert.equal(loaded, '');
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
});
