import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/viewport-"),phrase="temporary viewport fixture",key="ae34".repeat(16);
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",NODE_ENV:"test",AGENTIO_NO_AUTO_UPDATE:"1",TERM:"xterm"};
const names=Array.from({length:10},(_,i)=>"box"+i+"-"+"界".repeat(14)+"-end"+i);
const vault={version:1,config:{profiles:{notes:names}},credentials:{notes:Object.fromEntries(names.map(name=>[name,{label:name}]))}};
async function exercise(binary:string){
 const out=home+"/out";
 const p=Bun.spawn(["script","-qec","stty cols 32 rows 18; "+binary+" vault export --file "+out+" --key "+key,"/dev/null"],{env,stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:12000});
 const decoder=new TextDecoder();
 let text="",step=0;
 const frames:string[][]=[];
 try{
   for await (const chunk of p.stdout){
     text+=decoder.decode(chunk,{stream:true});
     const stripped=text.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"");
     const wanted=["What would you like","box0","box8","box9","box0"][step];
     if(!wanted||!stripped.includes(wanted))continue;
     // A read may end halfway through a UTF-8 glyph or terminal repaint.
     if(!stripped.includes(step>0?"⏎ submit":"⏎ select"))continue;
     const screen=stripped.replaceAll("\r","");
     if(step===0){
       assert.equal(screen,"? What would you like to export?\n❯ All profiles (10)\n  Select specific profiles\n\n↑↓ navigate • ⏎ select");
     }
     if(step>0){
       if(step===1){
         const confirmation=screen.slice(screen.indexOf("✔ What"),screen.indexOf("? Select profiles to export:"));
         const lines=confirmation.trimEnd().split("\n").map(line=>line.trimEnd());
         assert.deepEqual(lines,["✔ What would you like to","export? Select specific profiles"]);
         frames.push(lines);
       }
       const rows=stripped.replaceAll("\r","").split("\n").filter(line=>line.includes("notes:")||line.startsWith("界"));
       assert.equal(rows.length,7,binary+" page "+step);
       assert.equal(rows.filter(row=>row.startsWith("❯")).length,1);
       const title="? Select profiles to export:";
       const page=screen.slice(screen.lastIndexOf(title));
       assert(page.endsWith("\n\n↑↓ navigate • space select • a\nall • i invert • ⏎ submit"),page);
       frames.push(page.split("\n"));
     }
     await Bun.sleep(100);
     text="";
     p.stdin.write(["2\r","9","\x1b[B","1","\r"][step++]);
     await p.stdin.flush();
   }
   assert.equal(await p.exited,0,binary+" "+step+" "+text.slice(-170));
   assert.equal(step,5);
   const summary=text.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,"").replaceAll("\r","");
   const rows=summary.slice(summary.indexOf("✔ Select profiles"),summary.indexOf("Exported 2 profiles")).trimEnd().split("\n");
   assert.equal(rows.length,4,rows.join("\n"));
   frames.push(rows);
   const saved=JSON.parse(await decryptVault(readFileSync(out,"utf8"),key));
   assert.deepEqual(saved.config.profiles.notes,[names[0],names[8]]);
   assert.deepEqual(Object.keys(saved.credentials.notes),[names[0],names[8]]);
   rmSync(out);
   return frames;
 }finally{p.kill()}
}
try{
 writeFileSync(home+"/vault.path",home+"/vault.enc\n");
 writeFileSync(home+"/vault.enc",await encryptVault(JSON.stringify(vault),phrase));
 const expected=await exercise("bun ../src/index.ts");
 assert.deepEqual(await exercise("./target/release/agentio"),expected);
 console.log("Narrow-terminal profile pages, focus, checkbox state, confirmation rows and exported records matched Bun");
}finally{rmSync(home,{recursive:true,force:true})}
