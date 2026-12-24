import { readFileSync } from 'node:fs';
import { strict as assert } from 'node:assert';
import { createProgram } from '../../src/cli';
import type { Command } from 'commander';

assert(process.env.NODE_ENV === 'test' && process.env.AGENTIO_HOME?.startsWith('/tmp/'));
const catalog = JSON.parse(readFileSync('catalog.json','utf8'));
const program = createProgram();
let count = 0;
for (const {command} of catalog.docs.commands) {
  const path = command.split(' ').slice(1);
  let current: Command = program;
  for (const name of path) {
    current = current.commands.find(cmd => cmd.name() === name)!;
    assert(current, command);
  }
  let expected = '';
  current.configureOutput({writeOut: s => {expected += s},getOutHelpWidth:()=>80});
  current.outputHelp();
  const result = Bun.spawnSync(['./target/release/agentio', ...path, '--help']);
  assert.equal(result.exitCode, 0, command);
  assert.equal(result.stdout.toString(),expected,command);
  assert.equal(result.stderr.toString(),'',command);
  count++;
}
console.log(`Matched ${count} command help pages`);
