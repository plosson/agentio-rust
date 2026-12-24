// Take metadata from the same registration code used by the SDK generator.
import { createProgram } from '../src/cli';
import { renderDocs } from '../src/commands/docs';
import { ALL_SERVICES } from '../src/types/config';
import { collectCommands } from '../src/utils/command-tree';
import { findServicePlugin } from '../src/plugins/registry';
import type { Command } from 'commander';

const program = createProgram();
const help: Record<string, string> = {};
const syntax: Record<string, unknown> = {};
function visit(command: Command, path: string[]) {
  // Commander hides undescribed positional arguments from help.visibleArguments.
  // The runtime parser must use the full signature without changing SDK docs.
  syntax[['agentio', ...path].join(' ')] = command.registeredArguments.map(arg => ({
    name: arg.name(), required: arg.required, variadic: arg.variadic, choices: arg.argChoices,
  }));
  let text = '';
  command.configureOutput({ writeOut: chunk => { text += chunk; }, getOutHelpWidth: () => 80 });
  command.outputHelp();
  help[path.join(' ')] = text;
  for (const child of command.commands) visit(child, [...path, child.name()]);
}
visit(program, []);
const commands = collectCommands(program, 'agentio');
const plugins = Object.fromEntries(program.commands.map(cmd => {
  const plugin = findServicePlugin(cmd.name());
  return [cmd.name(), { title: plugin?.displayName, description: plugin?.description,
    brandUrl: plugin?.brand && "url" in plugin.brand ? plugin.brand.url : undefined,
    admin: plugin ? {
      displayName: plugin.displayName,
      color: plugin.brand?.color && /^#[0-9a-f]{6}$/i.test(plugin.brand.color) ? plugin.brand.color : undefined,
      addable: Boolean(plugin.profile || ('session' in plugin && plugin.session)),
      session: 'session' in plugin && Boolean(plugin.session),
      reauth: Boolean(plugin.profile?.reauthenticate),
    } : undefined }];
}));
await Bun.write(process.argv[2]!, JSON.stringify({
  docs: JSON.parse(renderDocs(program, { format: 'json' })), help, syntax, plugins, services: ALL_SERVICES,
  examples: Object.fromEntries(commands.map(c => [c.fullPath, c.examples])),
}));
