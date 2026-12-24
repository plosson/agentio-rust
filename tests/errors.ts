import { strict as assert } from "node:assert";
import { mkdtempSync } from "node:fs";
if(!await Bun.file('/.dockerenv').exists())throw Error('Docker only');
const home=mkdtempSync('/tmp/cli-errors-');
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:'disposable error fixture password'};
function run(args:string[],reference=false){
 const command=reference?['bun','../src/index.ts']:['./target/release/agentio'];
 const child=Bun.spawnSync([...command,...args],{env,stdin:'ignore'});
 return {status:child.exitCode,out:child.stdout.toString(),err:child.stderr.toString()}
}
let comparisons=0;
function compare(command:string){
 const args=command.split(' ');
 const rust=run(args),bun=run(args,true);
 assert.notEqual(bun.status,0,command);
 assert.deepEqual(rust,bun,command);
 comparisons++;
}
assert.equal(run(['vault','init','--no-migrate']).status,0);
for(const cmd of [
 'vault export --all','vault export --key invalid','vault import','vault import --key invalid',
 'vault import missing --key '+'0'.repeat(64),'vault import --key '+'0'.repeat(64),
 'gmail list --profile','secrets get','notes list --bad','notes list one two','gmail list --json','secrets list --json=yes',
 'secrets profile remove','secrets get TEST extra','notes list --profilee','profile add','notes list --json',
 'secrets get TEST --profile example','secrets profile remove --profile example','profile reauth notes',
 'profile reauth notes demo','profile add whatsapp','gmail list','gdrive list --json','gcal calendars','gdocs list',
 'gsheets list','gslides list','gscript list','gtasks lists list','jira projects','confluence spaces','discourse list',
 'dropbox list','revolut accounts','falco peppol list','spotify account --json','kite views --json','memory episodes --json',
 'picsi account --json','metube list --json','higgsfield list --json','elastic info --json','recommand whoami --json'
])compare(cmd);
for(const id of ['one','two'])assert.equal(run(['secrets','profile','add','--profile',id]).status,0);
compare('secrets list --json');
compare('profile reauth secrets');
console.log('Matched '+comparisons+' parser and profile failures, including exit status, stdout and stderr');
