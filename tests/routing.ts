import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {createProgram} from "../../src/cli";
import catalog from "../catalog.json";
import type {Command} from "commander";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/routes-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",NODE_ENV:"test",
  AGENTIO_PASSPHRASE:"disposable routing test phrase",AGENTIO_NO_AUTO_UPDATE:"1"};
const rust=["./target/release/agentio"],reference=["bun","../src/index.ts"];
function run(cmd:string[],args:string[]){
  const p=Bun.spawnSync([...cmd,...args],{env,stdin:"ignore",timeout:10000});
  assert.notEqual(p.exitCode,null,args.join(" "));
  return {status:p.exitCode,out:p.stdout.toString(),err:p.stderr.toString()};
}
let count=0,failed=0;
function check(args:string[]){
  const expected=run(reference,args),actual=run(rust,args);
  count++;
  try{assert.deepEqual(actual,expected)}
  catch(e){
    failed++;
    const summary=(r:typeof actual)=>[r.status,r.out.slice(0,90),r.err.slice(0,140)];
    console.error(JSON.stringify([args,summary(expected),summary(actual)]));
  }
}
function groups(cmd:Command,path:string[]){
  if(!cmd.commands.length)return;
  check(path);
  for(const child of cmd.commands)groups(child,[...path,child.name()]);
}
try{
  // One shell argument must never dispatch multiple levels of the command tree.
  for(const args of [
    ["gmail list","--help"],["gmail","filters list","--help"],["gmail","filters list"],
    ["secrets","profile remove","demo"],["help","gmail list"],["gmail","help","filters list"],
    ["gmail","-1"],["gmail","-2e5"],["gmail","help","-1"],["gmail","líšt"],
    ["gmail","list","--límít"],["gmail","list","--lim😀"],["gcal","évent"],
    ["gmail","--","list"],["gmail","--","list","--help"],["gmail","--","filters","list","--json"],
    ["gmail","--","--help"],["gmail","--"],["gmail","--","help","list"],
    ["--","gmail","list"],["--","gmail","list","--help"],["--","help","gmail"],
    ["--","status","--json"],["--","--help"],["gtasks","--","complete","id"],
    ["gmail","--","list","--profile","demo"],["gmail","filters","--","list","--json"],
    ["gmail","filters","--","list"],["gmail","--","filters","--help"],
    ["gtasks","--","lists","--json"],["gtasks","lists","--","--json"],
    ["gtasks","lists","--","list","--json"],["gtasks","lists","--","list"],
    ["whatsapp","--","inbox","--help"],["whatsapp","--","status"],
    ["gmail","draft","--","delete","demo"],["gmail","--","draft","delete","demo"],
    ["gmail","--","draft","delete","--profile","demo"],
  ])check(args);
  const cases=[
    "help","help gmail","help gmail list","status --help extra","--help gmail","--version hi",
    "gmal list","not-a-service","--versin","--version=hi","--unknown --help",
    "gmail lsti","gmail filters wrong --bad","gmail filters help list","gmail help filters list",
    "gmail help unknown","gmail --help list","gmail list --limit 3 --help","gmail list --help xyz",
    "gmail --json list","gmail list --version","gmail --version","gmail list --bad --help",
    "gmail list --profile --help","gmail list --limit --help","gmail list --help --limit",
    "gmail list --profile=x --help","gmail list -- --help","gmail --bad --help",
    "gmail list --profile --help --help","gmail list --limit=3 -h","gmail draft delete --help",
    "gcal help list","gcal help event","gtasks help complete","gtasks help uncomplete",
    "gtasks lists bad","gtasks lists --help","kite versions --help","kite canvas versions --help",
    "whatsapp help chats","whatsapp help inbox","whatsapp status","whatsapp send hi",
    "reauth","reauth --all --all","reauth --invalid","reauth extra","reauth --help",
    "logout foo","logout --help","logout --unknown","profile help","profile help reauth",
    "profile reauth","vault --json status","setup","setup --help","config -h","docs --format json -h",
    "skill --list --help","plugin verify --help","plugin verify --bad","chatgpt ask --json",
    "claude ask --json","secrets list --json","key create --bad","key create --url",
    "gdrive download file -oresult.txt","notes create -tTitle","rss discover example.org",
    "gmail list --limt 2","jira search -h","secrets set EXAMPLE -- --help",
    "gtasks done --help","gcal list --help","whatsapp inbox --help"
  ];
  // Grouped short flags, values that resemble flags, and literal operands.
  // Run without a configured vault so no deletion can reach a service.
  for(const cmd of ["memory forget --ref example","slack canvases delete F000001"]){
    for(const flags of ["-yy","-yh","-hy","-yq","-yyq","-y-yes","-y-help","-y-json","-y-profile demo",
        "-y-unknown","-y-","-y- --json","-y -h","-- -yh","--profile -yh","--profile=-yh","-y=1","-y-3","-y-3.5"]){
      cases.push(cmd+" "+flags);
    }
  }
  for(const flags of ["-tTitle","-t=Title","-t-h","-t -h","-th","-t--json","-t -l -g test","-tA -gB -lC",
      "-tOne -tTwo","-t","-g --","-ltitle --json","-- -tTitle"]){
    cases.push("pagerio send sample "+flags);
  }
  for(const cmd of ["gmail list","memory forget","slack canvases delete","pagerio send","gtasks list","spotify player queue"]){
    for(const suffix of ["--help --","-- --help","-- -h","-- --profile demo","-- --bad","-- -1","--xyz --help","--profile -- --help"]){
      cases.push(cmd+" "+suffix);
    }
  }
  for(const c of cases)check(c.split(" "));
  // Commander keeps a separator in the unknown-option tail. It only
  // makes help literal when reached before any unrecognized flag.
  for(const path of ["","gmail","gmail filters","gmail list","gtasks lists","gmail draft",
      "spotify player queue","status","setup","config","docs","reauth","skill","jev yesno"]){
    for(const tail of ["--oops -- --help","--oops -- -h","-- --help","-1 -- --help"])
      check((path+" "+tail).trim().split(" "));
  }
  for(const path of ["gmail","gmail filters","gtasks lists","kite versions","whatsapp","gcal","slack canvases"]){
    for(const tail of ["help -- list","help -- --help","-- help --help"])check((path+" "+tail).split(" "));
  }
  for(const tail of ["gmail list","gmail list --help","gcal list --help","whatsapp inbox --help","status --json",
      "gmail filters list --help","--help","--version","help gmail"])check(["--","--",...tail.split(" ")]);
  // The vault pre-action exempts commands named update. Their own input
  // checks precede profile access even on an unconfigured installation.
  for(const cmd of catalog.docs.commands.filter(c=>c.command.endsWith(" update"))){
    const args=cmd.command.split(" ").slice(1);
    for(const arg of catalog.syntax[cmd.command])if(arg.required)args.push("example");
    for(const opt of cmd.options)if(opt.required){
      args.push(opt.long);
      if(opt.takesValue==="required")args.push("example");
    }
    if(cmd.command.includes(" profile "))args.push("--read-only");
    check(args);
    if(cmd.options.some(opt=>opt.long==="--json"))check([...args,"--json"]);
  }
  groups(createProgram(),[]);
  assert.equal(run(rust,["vault","init","--no-migrate"]).status,0);
  for(const args of [[],["--help"],["help"],["unknown"],["unknown","--help"],["reauth","--all","--all"],
      ["config","obsolete"],["setup","--unknown"],["logout","extra"],["gdrive","download","file","-odemo"],
      ["notes","create","-tTitle"],["notes","create","-t","--help"]])check(args);
  assert.equal(failed,0);
  console.log(count+" command routing, group usage and vault prerequisite comparisons passed");
}finally{rmSync(home,{recursive:true,force:true})}
