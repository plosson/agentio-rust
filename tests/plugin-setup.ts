import { strict as assert } from "node:assert";
import { existsSync, mkdtempSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { decryptVault } from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/setup-"),file=home+"/fixture.ts",binary="./target/release/agentio",pass="docker setup test vault";
const envs=["bun","rust"].map(name=>({...process.env,HOME:home,AGENTIO_HOME:home+"/"+name,AGENTIO_PLUGIN_PATHS:file,
 AGENTIO_PASSPHRASE:pass,AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",AGENTIO_TOKEN:""}));
writeFileSync(file,`
async function input(ctx){
 const spec=JSON.parse(process.env.FIXTURE);
 if(spec.mode==="context")return Object.keys(ctx).sort();
 if(spec.mode==="secretPair")return [await ctx.prompt("Secret",{secret:true}),await ctx.confirm("Proceed?")];
 if(spec.mode==="askPair")return [await ctx.ask({kind:"secret",label:"Secret"}),await ctx.ask({kind:"text",label:"Name",default:"default"})];
 if(spec.mode==="pair")return [await ctx.prompt("Name"),await ctx.confirm("Proceed?")];
 if(spec.mode==="confirm")return ctx.confirm(spec.label);
 if(spec.mode==="prompt")return ctx.prompt(spec.label,{secret:spec.kind==="secret"});
 if(spec.mode==="terminal")return ctx.runInTerminal(["sh","-c","read value; echo out-$value; echo err-$value >&2; exit 7"]);
 if(spec.mode==="absent")return ctx.runInTerminal(["unavailable-test-helper"]);
 if(spec.mode==="private"){
   process.env.AGENTIO_TOKEN="test";
   process.env.AGENTIO_VAULT_KEY="test";
   return ctx.runInTerminal(["sh","-c",'test -z "$AGENTIO_TOKEN$AGENTIO_PASSPHRASE$AGENTIO_VAULT_KEY"']);
 }
 if(spec.mode==="abandon"){
   const pidFile=process.env.AGENTIO_HOME+"/helper-pid";
   void ctx.runInTerminal(["sh","-c",'echo $$ > "$1"; exec sleep 15',"wait",pidFile]);
   for(let i=0;i<200;i++){
     if(await Bun.file(pidFile).exists())throw Error("setup interrupted");
     await Bun.sleep(10);
   }
   throw Error("missing helper");
 }
 if(spec.mode==="parallel"){
   const marker=process.env.AGENTIO_HOME+"/helper-ready";
   const first=ctx.runInTerminal(["sh","-c",'i=0; while [ ! -f "$1" ]; do i=$((i+1)); [ "$i" -lt 100 ] || exit 91; sleep .02; done; exit 21',"wait",marker]);
   // A concurrent question larger than the channel buffer must stay in
   // one frame, and a spawn error must reach just the rejected promise.
   const choice=ctx.ask({kind:"choice",label:"Pick",choices:[{value:"one",label:"x".repeat(300000)}],default:"one"});
   const missing=ctx.runInTerminal(["./missing-helper"]).catch(e=>e.code);
   const second=ctx.runInTerminal(["sh","-c","exit 22"]).then(async code=>{
     await Bun.write(marker,"ready");
     return code;
   });
   return Promise.all([first,second,choice,missing]);
 }
 if(spec.mode==="helpers"){
   const cwd=process.cwd();
   try{
     process.chdir(process.env.HOME);
     process.env.SETUP_MARKER="from-hook";
     delete process.env.REMOVE_BEFORE_START;
     process.env.PATH=process.env.HOME+":"+process.env.PATH;
     const answers=[];
     for(const command of [["setup-helper"],["./setup-helper"],["sh","-c","kill -TERM $$"],
        ["sh","-c","kill -INT $$"],["missing-setup-tool"],["./missing-helper"],["/tmp"],[]]){
       try {answers.push(await ctx.runInTerminal(command))}
       catch(e){answers.push({name:e.name,message:e.message,code:e.code,errno:e.errno,path:e.path,syscall:e.syscall})}
     }
     return answers;
   }finally{process.chdir(cwd)}
 }
 if(spec.mode==="catch"){
   try{return await ctx.ask(spec)}catch(e){return {name:e.name,code:e.code,message:e.message}}
 }
 return ctx.ask(spec);
}
export default {apiVersion:1,id:"example",displayName:"Example",description:"Input fixture",
 profile:{
  browserSignIn:true,addOptions:[{flags:"--tag <name>",description:"Tag",repeatable:true}],
  async setup(options,ctx){
   const answer=await input(ctx);
   const spec=JSON.parse(process.env.FIXTURE);
   return {credentials:{answer,options},suggestedProfileName:spec.dynamic?spec.suggestion:"demo",info:JSON.parse(process.env.FIXTURE).kind==="secret"?undefined:JSON.stringify({answer,options})}
  },
  async reauthenticate(previous,name,ctx){return {...previous,answer:await input(ctx),name}},
  validate(){return {valid:true}}
 },commands:[{path:"info",description:"Show input",examples:["agentio example info"],run(_,ctx){return JSON.parse(process.env.FIXTURE).mode==="context"?Object.keys(ctx).sort():ctx.credentials}}]
}`);
function run(args:string[],rust:boolean,spec:any={},input:string|Buffer=""){
 const env={...envs[Number(rust)],REMOVE_BEFORE_START:"yes",FIXTURE:JSON.stringify(spec)};
 const proc=Bun.spawnSync([...(rust?[binary]:["bun","../src/index.ts"]),...args],{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:10000});
 return {status:proc.exitCode,out:proc.stdout.toString(),err:proc.stderr.toString()};
}
let count=0,failures=0;
function check(args:string[],spec:any,input:string|Buffer=""){
 const b=run(args,false,spec,input),r=run(args,true,spec,input);
 count++;
 if(JSON.stringify(b)!==JSON.stringify(r)){
   failures++;console.error(count,args.slice(0,3).join(" "),spec.kind||spec.mode,JSON.stringify(b).slice(0,300),JSON.stringify(r).slice(0,300));
 }
}
const add=["example","profile","add","--profile","work"];
try{
 for(const env of envs)assert.equal(Bun.spawnSync([binary,"vault","init","--no-migrate"],{env}).exitCode,0);
 // The first helper depends on the second promise resolving. Each
 // completion must reach its own caller even when they finish in reverse.
 for(const args of [["example","profile","add","--profile","parallel"],["profile","reauth","example","parallel"]]){
   const results=[];
   for(const [index,env] of envs.entries()){
     rmSync(env.AGENTIO_HOME+"/helper-ready",{force:true});
     const result=run(args,!!index,{mode:"parallel"});
     assert.equal(result.status,0,result.err);
     const data=await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass);
     results.push({result,answer:JSON.parse(data).credentials.example.parallel.answer});
   }
   assert.deepEqual(results[0].answer,[21,22,"one","ENOENT"]);
   assert.deepEqual(results[1],results[0]);
   count++;
 }
 // The Rust host must reap an outstanding helper if a hook fails.
 const location=envs[1].AGENTIO_HOME;
 const beforeFailure=readFileSync(location+"/vault.enc");
 const failedSetup=run(add,true,{mode:"abandon"});
 assert.match(failedSetup.err,/setup interrupted/);
 const pid=Number(readFileSync(location+"/helper-pid","utf8"));
 assert(pid>1);
 assert.throws(()=>process.kill(pid,0),{code:"ESRCH"});
 assert(beforeFailure.equals(readFileSync(location+"/vault.enc")));
 const context={mode:"context"};
 const addDynamic=["example","profile","add"];
 const suggestions=[undefined,null,42,[],{},false,0,"","constructor"];
 for(const suggestion of suggestions)check(addDynamic,{...context,dynamic:true,suggestion});
 check([...addDynamic,"--profile","override"],context);
 const single=envs.map(env=>readFileSync(env.AGENTIO_HOME+"/vault.enc"));
 for(const suggestion of suggestions){
   const spec={...context,dynamic:true,suggestion};
   for(const flags of [[],["--read-only"],["--profile","custom"]]){
     check([...addDynamic,...flags],spec);
     envs.forEach((env,i)=>writeFileSync(env.AGENTIO_HOME+"/vault.enc",single[i]));
   }
 }
 check([...addDynamic,"--profile","other"],context);
 for(const suggestion of suggestions)check(addDynamic,{...context,dynamic:true,suggestion});
 check(["example","profile","add","--profile","sdk"],context);
 check(["profile","reauth","example","sdk"],context);
 check(["example","info","--json","--profile","sdk"],context);
 writeFileSync(home+"/setup-helper",`#!/bin/sh
[ "$PWD" = "$HOME" ] && [ "$SETUP_MARKER" = from-hook ] && [ -z "$REMOVE_BEFORE_START" ] || exit 33
exit 12
`,{mode:0o700});
 for(const command of [["example","profile","add","--profile","helper"],["profile","reauth","example","helper"]]){
   const snapshots=[];
   for(const [index,env] of envs.entries()){
     const result=run(command,!!index,{mode:"helpers"});
     assert.equal(result.status,0,result.err);
     const data=await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass);
     snapshots.push({result,answer:JSON.parse(data).credentials.example.helper.answer});
   }
   assert.deepEqual(snapshots[0].answer.slice(0,4),[12,12,143,130]);
   assert.deepEqual(snapshots[1],snapshots[0]);
   count++;
 }
 const renewal=["profile","reauth","example","helper"];
 const failed=envs.map((env,index)=>{
   const path=env.AGENTIO_HOME+"/vault.enc",before=readFileSync(path);
   const result=run(renewal,!!index,{mode:"absent"});
   assert.notEqual(result.status,0);
   assert(before.equals(readFileSync(path)));
   return result;
 });
 assert.deepEqual(failed[1],failed[0]);
 // Exercise readline delimiters independently of the masked password editor.
 for(const input of ["first\rsecond\n","only\r","first\r\nsecond","no newline","\rignored",
   Buffer.from([97,255,98,10]),Buffer.from([97,226,130])]){
   check(add,{kind:"text",label:"Name"},input);
   check(add,{mode:"prompt",label:"Name"},input);
 }
 for(const input of ["no\ryes\n","yes\rno\n","yes\r\n","no\nYES","yes"]){
   check(add,{mode:"confirm",label:"Proceed?"},input);
 }
 for(const input of ["first\nyes\n","first\ryes\r","first\r\nyes\r\n"]){
   check(add,{mode:"pair"},input);
 }
 // Closing stdin before the first answer must not commit a partial setup or renewal.
 for(const args of [add,renewal]){
   for(const input of ["","unterminated"]){
     const before=envs.map(env=>readFileSync(env.AGENTIO_HOME+"/vault.enc"));
     check(args,{mode:"pair"},input);
     envs.forEach((env,i)=>assert(before[i].equals(readFileSync(env.AGENTIO_HOME+"/vault.enc"))));
   }
 }
 const choices=[{value:"blue",label:"Blue"},{value:"red",label:"Red"}];
 const cases:[any,string][]=[
  [{kind:"text"},"\ufeff  text\ufeff\n"],[{kind:"text",default:"default"},"\ufeff\n"],
  [{kind:"email"},"test@a\ufeffb\n"],[{kind:"email"},"test@a\u0085b\n"],
  [{kind:"text"},"\u0085text\u0085\n"],[{kind:"url"},"\ufeffexample.org\n"],
  [{kind:"text"},"  trimmed  \n"],[{kind:"text"},"\n"],[{kind:"text"},""],
  [{kind:"text",required:false},"\n"],[{kind:"text",default:"sample",help:"Enter a name."}," \n"],
  [{kind:"text",default:"sample"},"other\n"],[{kind:"file"},"/tmp/example-not-created\n"],
  ...["a@b","user@EXAMPLE.org","bad","bad@","@invalid","a@@b","user name@host","a@b c"].map(v=>[{kind:"email"},v+"\n"]),
  ...["Example.org:443/path///?foo#bar","http://127.0.0.1:8080/hello/","ftp://invalid","https://user:pass@example.org","bad host",""].map(v=>[{kind:"url"},v+"\n"]),
  [{kind:"choice",choices,default:"red"},"blue\n"],[{kind:"choice",choices},"blue\n"],[{kind:"choice",choices,default:"invalid"},""],
  [{mode:"prompt",label:"Answer:"}," hello \n"],[{mode:"prompt",label:"Input "}," ok\n"],
  ...["YES","y","\ufeffY","\u0085y","N","no","true",""].map(v=>[{mode:"confirm"},v+"\n"]),
  [{mode:"terminal"},"test\n"],[{kind:"email",mode:"catch"},"invalid\n"]
 ] as [any,string][];
 for(const [spec,input] of cases)check(add,{label:"Value",...spec},input);
 const spec={kind:"text",label:"Name"};
 check([...add,"--read-only","--no-browser","--tag","first","--tag","second"],spec,"one\n");
 check(["profile","add","example","--profile","global","--description","test","--no-browser"],spec,"two\n");
 check(["profile","reauth","example","work","--no-browser"],{kind:"email",label:"Address"},"incorrect\n");
 check(["profile","reauth","example","work","--no-browser"],{kind:"url",label:"Server"},"example.org\n");
 for(const name of ["work","global"])check(["example","info","--json","--profile",name],spec);
 // Check redraws separately from the answer committed to the vault.
 for(const [label,keys] of [
   ["鍵","ab\n"],["🏡 Secret","ab\n"],["Name: ","ab\n"],["Cafe\u0301","ab\n"],
   ["Token","abc\tcd\x1b[D!\n"],["Key","a\tb\tc\n"],
   ["Token","鍵a\n"],["Token","e\u0301a\n"],["Token","ab\x1b[D!\r"],
   ["Token","x".repeat(90)+"\n"],["Token","\x03"],
 ]){
   check(add,{mode:"prompt",kind:"secret",label},keys);
 }
 check(["profile","reauth","example","work"],{mode:"prompt",kind:"secret",label:"Token"},"abc\n");
 // A client waiting for each prompt must still be able to confirm.
 for(const [index,env] of envs.entries()){
   const child=Bun.spawn([...(index?[binary]:["bun","../src/index.ts"]),...add],{
     env:{...env,FIXTURE:JSON.stringify({mode:"secretPair",kind:"secret"})},
     stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
   try{
     async function answer(stream:ReadableStream<Uint8Array>,prompt:string,keys:string){
       let output="",sent=false;
       for await(const part of stream){
         output+=Buffer.from(part).toString();
         if(!sent && output.includes(prompt)){
           sent=true;
           child.stdin.write(keys);
           await child.stdin.flush();
         }
       }
       assert(sent,prompt);
       assert(!output.includes("fixture"));
     }
     await Promise.all([answer(child.stdout,"Secret","fixture\n"),answer(child.stderr,"Proceed?","y\n")]);
     assert.equal(await child.exited,0);
     const data=await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass);
     assert.deepEqual(JSON.parse(data).credentials.example.work.answer,["fixture",true]);
   }finally{child.kill()}
 }
 // A pasted second line must never authorize the next step.
 for(const mode of ["secretPair","askPair"]){
   for(const input of ["ab\n","ab\ny\n","ab\r\n","ab\nextra"]){
     const before=envs.map(env=>readFileSync(env.AGENTIO_HOME+"/vault.enc"));
     check(add,{mode,kind:"secret"},input);
     for(const [i,env] of envs.entries()){
       assert(before[i].equals(readFileSync(env.AGENTIO_HOME+"/vault.enc")),mode+" saved after EOF");
     }
   }
 }
 let masked=0;
 for(const mode of ["ask","prompt","catch"]){
   const spec={mode,kind:"secret",label:"Token",default:"fallback"};
   for(const [keys,expected] of [
     ["  fixture-aX\x7fb  \n",mode==="prompt"?"  fixture-ab  ":"fixture-ab"],
     ["fixture-\tvalue\n","fixture-\tvalue"],
     ["fixture-🌿\x7fvalue\x1b[D!\r","fixture-valu!e"],
     ["\n",mode==="prompt"?"":"fallback"],
   ]){
     const outputs=[];
     for(const [index,env] of envs.entries()){
       const result=run(add,!!index,spec,keys);
       outputs.push(result);
       assert.equal(result.status,0,result.err);
       assert(!result.out.includes("fixture")&&!result.err.includes("fixture"));
       assert.match(result.out,/Profile "work" configured!/);
       const data=await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass);
       assert.equal(JSON.parse(data).credentials.example.work.answer,expected);
     }
     assert.deepEqual(outputs[1],outputs[0],mode);
     masked++;
   }
   for(const args of [add,["profile","reauth","example","work"]]){
     for(const input of ["","fixture-unfinished","\x04"]){
       const outputs=[];
       for(const [index,env] of envs.entries()){
         const path=env.AGENTIO_HOME+"/vault.enc",before=readFileSync(path);
         const result=run(args,!!index,spec,input);
         outputs.push(result);
         assert.equal(result.status,0,result.err);
         assert.doesNotMatch(result.out+result.err,/fixture|configured!|Error/);
         assert(before.equals(readFileSync(path)),mode+" "+args.join(" ")+" wrote after EOF");
       }
       assert.deepEqual(outputs[1],outputs[0],mode+" "+args.join(" "));
       masked++;
     }
   }
 }
 console.log("Matched "+masked+" masked setup and renewal input cases including cancelled vault writes");
 const [b,r]=await Promise.all(envs.map(async env=>JSON.parse(await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass))));
 assert.deepEqual(r.credentials.example,b.credentials.example);
 assert.deepEqual(r.config.profiles.example,b.config.profiles.example);
 assert.equal(failures,0);
 // A waiting prompt must leave the vault available to another CLI. Naming
 // the delayed profile must use the current vault after the answer arrives.
 const env={...envs[1],FIXTURE:JSON.stringify(spec)};
 const first=Bun.spawn([binary,"example","profile","add"],{env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:18000});
 try{
   const prompt=await first.stderr.getReader().read();
   assert.match(new TextDecoder().decode(prompt.value),/Name/);
   const second=run(["profile","add","example"],true,spec,"fast\n");
   assert.equal(second.status,0,second.err);
   assert.match(second.out,/Profile "demo"/);
   first.stdin.write("slow\n");first.stdin.end();
   assert.equal(await first.exited,0);
   assert.match(await new Response(first.stdout).text(),/Profile "demo-2"/);
 }finally{first.kill()}
 async function stored(name:string){
   const data=await decryptVault(readFileSync(env.AGENTIO_HOME+"/vault.enc","utf8"),pass);
   return JSON.parse(data).credentials.example[name].answer;
 }
 assert.equal(await stored("demo"),"fast");
 assert.equal(await stored("demo-2"),"slow");
 async function interactive(name:string,question:any,marker:string,keys:string,expected:string){
   const child=Bun.spawn(["script","-qec",binary+" example profile add --profile "+name,"/dev/null"],{
     env:{...env,FIXTURE:JSON.stringify(question)},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
   let sent=false,transcript="";
   try{
     for await(const part of child.stdout){
       transcript+=new TextDecoder().decode(part);
       if(!sent&&transcript.includes(marker)){
         await Bun.sleep(100);
         child.stdin.write(keys);child.stdin.flush();sent=true;
       }
     }
     assert(sent);
     assert.equal(await child.exited,0,transcript);
     assert.equal(await stored(name),expected);
     if(question.kind==="secret"){
       assert(!transcript.includes(expected));
       assert(transcript.includes("****"));
     }
   }finally{child.kill()}
 }
 // The Rust host strips vault secrets even if the hook sets them again.
 const isolated=run(["example","profile","add","--profile","isolated"],true,{mode:"private"});
 assert.equal(isolated.status,0,isolated.err);
 assert.equal(await stored("isolated"),0);
 const pick={label:"Color",kind:"choice",choices,default:"red"};
 await interactive("color",pick,"2. Red","\r","red");
 await interactive("changed",pick,"2. Red","\x1b[A\r","blue");
 const many={...pick,choices:[...choices,...Array.from({length:10},(_,i)=>({label:"Color "+i,value:"c"+i})),{label:"Émeraude",value:"green"}]};
 await interactive("typed",many,"2. Red","Ém\r","green");
 await interactive("number",many,"2. Red","11\r","c8");
 await interactive("hidden",{label:"Private",kind:"secret"},"Private: ","fixture-hidden-value\r","fixture-hidden-value");
 await interactive("unicode",{label:"Private",kind:"secret"},"Private: ","fixture-hidden-🌿\x7fvalue\r","fixture-hidden-value");
 await interactive("middle",{label:"Private",kind:"secret"},"Private: ","fixture-hidden-valuXe\x1b[D\x1b[D\x1b[3~\r","fixture-hidden-value");
 console.log("Concurrent profile creation, terminal choice defaults, arrow selection and hidden input passed");

 console.log("Matched "+count+" setup and renewal cases, saved credentials and metadata");
}finally{rmSync(home,{recursive:true,force:true})}
