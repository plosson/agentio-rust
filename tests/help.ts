import { readFileSync } from 'node:fs';
import { strict as assert } from 'node:assert';
import { createProgram } from '../../src/cli';
import type { Command } from 'commander';

assert(process.env.NODE_ENV === 'test' && process.env.AGENTIO_HOME?.startsWith('/tmp/'));
const catalog = JSON.parse(readFileSync('catalog.json','utf8'));
const program = createProgram();
const visited = new Set<string>();
let count = 0;

function check(args: string[], expected: string) {
  const command = ['agentio', ...args].join(' ');
  const result = Bun.spawnSync(['./target/release/agentio', ...args], {
    stdin: 'ignore', timeout: 10000,
  });
  assert.equal(result.exitCode, 0, command);
  assert.equal(result.stdout.toString(), expected, command);
  assert.equal(result.stderr.toString(), '', command);
  count++;
}

function visit(current: Command, path: string[], parentHelp = false) {
  const key = path.join(' ');
  assert(!visited.has(key), key);
  visited.add(key);
  let expected = '';
  current.configureOutput({writeOut: s => {expected += s}, getOutHelpWidth: () => 80});
  current.outputHelp();
  const parent = path.slice(0, -1);
  const variants = [path, ...current.aliases().map(alias => [...parent, alias])];
  for (const route of variants) {
    for (const flag of ['--help', '-h']) check([...route, flag], expected);
    if (parentHelp) check([...parent, 'help', route.at(-1)!], expected);
  }

  // Commander omits implicit help for groups with their own action.
  const hasHelp = current.createHelp().visibleCommands(current)
    .some(cmd => cmd.name() === 'help' && !current.commands.includes(cmd));
  for (const child of current.commands) visit(child, [...path, child.name()], hasHelp);
}

visit(program, []);
assert.deepEqual([...visited].sort(), Object.keys(catalog.help).sort());
console.log(`Matched ${visited.size} help pages across ${count} invocations`);
