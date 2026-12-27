import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const phrase="terminal selection fixture",rust="./target/release/agentio";
const labels=["Red","Blue","Green","Black","Brown","Gray","Amber","Pink","Gold","Émeraude","Burgundy","Café","青空","🌿Leaf","Blackberry"];
// A pipe separates keystrokes by more than Inquirer's 700 ms search timeout.
const cases=[
  "\x1b2","bl\x1b2","1\x1b[B\x1b3","gr\x1b[B\x1b9","12\x1b[D\x1b3",
  "blac\x1f\x1f","gra\x1f\x1e","blu\x1fack","br\x1f","1\x1f2",
  "lue\x1b[7$b","blue\x1bOdgr","grx\x01\x1b[3^bl","bl\x1b[15$a","bue\x01\x1b[cl",
  "bl\x1b[b","bl\x1bOb","bl\x1b[a","bl\x1bOa","bl\x1b[bgr","b\x1bObbr",
  "b|r","1|2","1e1","+3","0x09","0o12","0b101",
  "", "1", "10","15","02","16"," 3","g","gr","gra","bl","bla","BLACkB","éM","青","🌿","café",
  "gr\x7fb","blue\x15gr","blue\x17gr","bl\x1b[Dra","bl\x1b[D\x1b[3~r","bue\x01\x06l",
  "lue\x1b[Hb","bck\x1b[1~\x1b[Cal","blX\x02\x0ba","bXl\x1b[D\x7fr",
  "blu\x01\x05e","gra\x01\x0b\x19","blue\x01\x0bgr","12\x01\x04","12\x02\x04",
  "bl\x1b[1;5B","bl\x1b[Bgr","1\x1b[A","15\x1b[B","blue\x01","br\x15","gr\x17",
  "1\x1b[D1","1\x01" + "2","12\x01\x1b[3~","bXue\x01\x06\x04l","b\x1b[Fl","bl\x1b[1;5Da",
  "b\x1b[1;2Dr","br\x1b[H\x1b[F","b\x1b[2~r","b\x1b[5~r","b\x1b[6~r","b\x1b[3~r",
  "b\x1b[1;5Cr","b\x01r","bl\x1b[D\x1b[Cr","bl\x02\x06a","b\x15\x19r","b\x17r",
  "b\x1b[Dr","b\x1b[Cr","b\x1bb\x1bfr","b\x1b[3;5~r",
];
async function exercise(binary:string){
 const home=mkdtempSync("/tmp/choice-search-"),file=home+"/fixture.ts";
 const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PLUGIN_PATHS:file,AGENTIO_PASSPHRASE:phrase,
  AGENTIO_TOKEN:"",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",TERM:"xterm"};
 writeFileSync(file,[
  'const choices='+JSON.stringify(labels.map(label=>({label,value:label})))+';',
  'export default {apiVersion:1,id:"palette",displayName:"Palette",description:"Selection fixture",',
  'profile:{validate(){return {valid:true}},async setup(_,ctx){const answers=[];',
  'for(let i=0;i<'+cases.length+';i++)answers.push(await ctx.ask({kind:"choice",label:"Pick-"+i+"!",choices,default:"Gray"}));',
  'return {credentials:{answers}}}},commands:[{path:"show",description:"Show",examples:["agentio palette show"],run(){return {}}}]};'
 ].join("\n"));
 assert.equal(Bun.spawnSync([rust,"vault","init","--no-migrate"],{env}).exitCode,0);
 const command=['before=$(stty -g)',binary+" palette profile add --profile demo",
  'code=$?','[ "$(stty -g)" = "$before" ] || exit 99','exit "$code"'].join("; ");
 const p=Bun.spawn(["script","-qec",command,"/dev/null"],{env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:30000});
 let transcript="",i=0;
 try{
  for await(const part of p.stdout){
    transcript+=Buffer.from(part).toString();
    if(i<cases.length && transcript.includes("Pick-"+i+"!")){
      await Bun.sleep(50);
      for(const [part,keys] of (cases[i++]+"\r").split("|").entries()){
        if(part)await Bun.sleep(850);
        p.stdin.write(keys);await p.stdin.flush();
      }
      transcript="";
    }
  }
  assert.equal(await p.exited,0,binary+" at "+i+" "+transcript.slice(-450));
  assert.equal(i,cases.length);
  const data=JSON.parse(await decryptVault(readFileSync(home+"/vault.enc","utf8"),phrase));
  return data.credentials.palette.demo.answers;
 }finally{p.kill();rmSync(home,{recursive:true,force:true})}
}
const expected=await exercise("bun ../src/index.ts"),actual=await exercise(rust);
for(const [i,keys] of cases.entries())if(actual[i]!==expected[i])console.error(i,JSON.stringify(keys),expected[i],actual[i]);
assert.deepEqual(actual,expected);
console.log(cases.length,"interactive choice searches matched Bun and restored terminal settings");
