import { strict as assert } from "node:assert";
import { mkdtempSync,writeFileSync } from "node:fs";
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
 "higgsfield run invalid","higgsfield estimate demo//bad --json","higgsfield list --limit 0","higgsfield upload invalid.pdf --json",
 "jev yesno","jev yesno --unknown","jev yesno ok --threshold 1.1 --json","jev choice test","jev score test --level a",
 "elastic search logs --sort bad:none","elastic search logs --fields ,","elastic es POST //bad","elastic es OTHER /","elastic index test --body []","elastic search logs --body bad",
 "notes list --limit +2","notes search query --limit 1001","notes get id --format bad --json","notes create --title name --format html","notes update id --body text --file file",
 "memory search test --limit +1","memory entity Demo --scan 10001","memory add --ref doc --time nope","memory episodes --limit 0","memory forget --ref doc --scan 1.5",
 'confluence get 123 --format invalid','confluence create --title Demo','confluence create --title Demo --space ENG',
 'confluence update 123','confluence comment 123','confluence create --space ENG',
 'discourse get -2','discourse get -1.5','discourse get -.5','discourse get -1e+4','discourse get -1E4','discourse get -1.',
 'gchat send --json -2','slack canvases share doc --to user -3','kite canvas update doc --unset field -4',
 'jira search --limit +1','jira search --limit 0 --json','jira search --fields ,','jira get A-1 --fields , --json',
 'jira users search query --limit 1.5','jira comment A-1','jira users search query --limit 0 --json',
 'github install invalid','github uninstall /repo','github install owner/','github uninstall a/b/c',
 'whatsapp profile add --json --phone foo','whatsapp profile add --phone ++123456789','whatsapp profile add --json --phone 000',
 'whatsapp profile add --profile demo --json','whatsapp status','whatsapp contacts --profile unknown',
 'whatsapp send demo','chatgpt profile add --method invalid','chatgpt profile add --method chatgpt --api-key fixture',
 'chatgpt ask --json','claude ask --json',
 'vault export --all','vault export --key invalid','vault import','vault import --key invalid',
 'vault import missing --key '+'0'.repeat(64),'vault import --key '+'0'.repeat(64),
 'gmail send','gmail draft','gmail draft demo','gmail draft --to x','gmail send --to x --subject Hi',
 'gmail send --to x --subject Hi --body text','gmail send --spec absent','gmail send --subject EOF',
 'gmail draft --subject-file absent','gmail send --body-file absent','gmail draft --body text --body-file missing',
 'gmail send --to x --subject Hi --body text --inline wrong',
 'gchat list --space team --format csv','gchat get one --space team --format csv','gchat send','gchat send --json',
 'gchat send Hello --json','gchat send --json missing','gchat send Hello --space team',
 'gchat attachments --space team --since invalid','gchat attachments --space team --until invalid','gchat user one',
 'gmail filters create','gmail filters create --from test','gmail filters create --size 10',
 'gmail filters create --size x --size-comparison larger','gmail filters create --size 1 --size-comparison invalid',
 'gmail archive','gmail label','gmail label --apply test','gmail label id --apply test',
 'gmail mark one','gmail mark one --read --unread','gmail mark one --read',
 'gmail list --profile','secrets get','notes list --bad','notes list one two','gmail list --json','secrets list --json=yes',
 'secrets profile remove','secrets get TEST extra','notes list --profilee','profile add','notes list --json',
 'secrets get TEST --profile example','secrets profile remove --profile example','profile reauth notes',
 'profile reauth notes demo','profile add whatsapp','gmail list','gdrive list --json','gcal calendars','gdocs list',
 'gdrive profile add --readonly --full','gdrive profile add --read-only --full',
 'gdrive share demo --user test --anyone','gdrive share demo --anyone --role owner','gdrive unshare demo',
 'gdrive list --max-depth 3','gdrive list --fields abc,def --json','gdrive list --limit 0','gdrive search --query x --fields invalid',
 'gdrive move','gdrive move --batch -','gdrive move demo --to other --chunk 0','gdrive shortcut demo','gdrive shortcut --batch -',
 'gcal respond primary abc --status maybe','gcal freebusy ,,, --from start --to end',
 'gcal update primary abc --attendee a --add-attendee b','gcal update primary abc --timezone Mars/Olympus',
 'gcal update primary abc --timezone +01:00','gcal update primary abc --timezone Europe/Brussels',
 'gcal create --summary Demo --from start --to end --reminder email:',
 'gcal create --summary Demo --from start --to end --reminder sms:10 --timezone Invalid/Zone',
 'gcal create --summary Demo --from start --to end --timezone Europe/Imaginary',
 'gcal create --summary Demo --from start --to end --timezone UTC',
 'gtasks move demo task','gtasks update demo task --status invalid','gtasks lists','gtasks lists --limit 4',
 'gtasks add demo','gtasks lists create','gtasks move demo task --parent parent',
 'gdocs update work --force','gdocs update work --content X --file not-read','gdocs create --title Demo',
 'gdocs batch work','gdocs batch work --requests-json {}','gdocs batch work --requests-json []',
 'gdocs structure work --tab child --all-tabs','gdocs batch work --requests-json [] --file not-read',
 'gsheets append work A1','gsheets update work A1 --values-json {}','gslides batch work',
 'gsheets batch work --file missing --requests-json []','gslides batch work --requests-json {}',
 'gsheets batch work --requests-json []','gslides export work',
 'gscript put work Code','gscript put work Code --source x --from missing','gscript push','gscript push --id work',
 'gsheets list','gslides list','gscript list','gtasks lists list','jira projects','confluence spaces','discourse list','discourse get abc','discourse get 0x','discourse get +abc --profile missing',
 'dropbox list','revolut accounts','falco peppol list','spotify account --json','kite views --json','memory episodes --json',
 'picsi account --json','metube list --json','metube clear','metube clear --profile absent --json','higgsfield list --json','elastic info --json','recommand whoami --json'
])compare(cmd);
const project=mkdtempSync('/tmp/cli-project-');
writeFileSync(project+'/.clasp.json','{');
for(const cmd of [
  'gscript pull work '+project,'gscript push '+project,
  'gscript push '+project+'/missing --id work','gscript put work Code --from '+project,
  'gscript put work Code --from '+project+'/missing','gdocs update work --file '+project,
  'gslides batch work --file '+project+'/missing','gsheets append work A1 --values-json [1,]',
])compare(cmd);
writeFileSync(project+'/.clasp.json',JSON.stringify({scriptId:'work'}));
writeFileSync(project+'/appsscript.json','{}');
compare('gscript push '+project);
compare('gscript pull other '+project);
for(const id of ['one','two'])assert.equal(run(['secrets','profile','add','--profile',id]).status,0);
compare('secrets list --json');
compare('profile reauth secrets');
console.log('Matched '+comparisons+' parser and profile failures, including exit status, stdout and stderr');

// Commander prints an uncaught JavaScript exception for these parser errors.
// Compare its exit status, stdout, error code and diagnostic without engine frames.
for(const [command,option] of [['whatsapp conversations --limit 0','--limit'],['whatsapp read demo --last 501','--last'],
 ['whatsapp read demo --last \u00853','--last'],['whatsapp chats --limit 3\u0085','--limit']]){
 const args=command.split(' ');
 const rust=run(args),bun=run(args,true);
 const message=option+' must be a whole number from 1 to 500';
 assert.equal(bun.status,1);
 assert(bun.err.includes('CliError: '+message)&&bun.err.includes('INVALID_PARAMS'));
 assert.deepEqual(rust,{status:bun.status,out:bun.out,err:'Error [INVALID_PARAMS]: '+message+'\n'});
}
console.log('Matched WhatsApp limit and last validation diagnostics and exit codes');
