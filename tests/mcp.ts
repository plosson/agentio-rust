import { decryptVault, encryptVault } from "../../src/vault/crypto";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { strict as assert } from "node:assert";
import { mkdtempSync } from "node:fs";
if (!await Bun.file('/.dockerenv').exists()) throw Error('Run only in Docker');
const dir=mkdtempSync('/tmp/mcp-');
const env={...process.env,HOME:dir,AGENTIO_HOME:dir+'/config',AGENTIO_PASSPHRASE:'docker fixture password'};
let changed=false, calls=0, closed=0;
const server=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
 const legacy=new URL(req.url).pathname==='/legacy';
 if(req.headers.get('authorization')!=='Bearer fixture')return new Response(null,{status:401});
 if(req.method==='DELETE'){closed++;return new Response(null,{status:204})}
 const {method,id,params}=await req.json();
 const reply=(result:unknown,headers={})=>Response.json({jsonrpc:'2.0',id,result},{headers});
 if(method==='server/discover')return legacy?new Response(null,{status:400}):reply({serverInfo:{name:'Example'}});
 if(method==='initialize')return reply({protocolVersion:'2025-11-25',serverInfo:{name:'Fixture'}},{'mcp-session-id':'hello'});
 if(legacy&&req.headers.get('mcp-session-id')!=='hello')return new Response(null,{status:403});
 if(method==='notifications/initialized')return new Response(null,{status:202});
 if(method==='tools/list'){
  if(params.cursor==='next')return reply({tools:[{name:'write_note',annotations:{readOnlyHint:changed},inputSchema:{type:'object'}}]});
  return reply({tools:[{name:'getNote',annotations:{readOnlyHint:true},description:'Get a note',inputSchema:{type:'object',properties:{noteId:{type:'integer'},profile:{type:'string'},archived:{type:'boolean'}},required:['noteId']}}],nextCursor:'next'});
 }
 if(method==='tools/call'){
   calls++;
   const result={structuredContent:params.arguments,content:[{type:'text',text:params.name}]};
   return new Response('event: message\ndata: '+JSON.stringify({id,jsonrpc:'2.0',result})+'\n\n',{headers:{'content-type':'text/event-stream'}});
 }
 return new Response(null,{status:400})
}});
async function run(args:string[],expected=0,bun=false,context=env){
 const proc=Bun.spawn([...(bun?['bun','../src/index.ts']:['./target/release/agentio']),...args],{env:context,stdin:'ignore',stdout:'pipe',stderr:'pipe'});
 const [status,out,err]=await Promise.all([proc.exited,new Response(proc.stdout).text(),new Response(proc.stderr).text()]);
 assert.equal(status,expected,args.join(' ')+' '+err+' '+out);return out.trim()
}
try{
 await run(['vault','init','--no-migrate']);
 for(const [cmd,path] of [['wiki','modern'],['archive','legacy']]){
  changed=false;
  await run(['mcp','add',cmd,String(server.url)+path,'--bearer','fixture','--read-only']);
  const list=['mcp','list','--json'];
  assert.deepEqual(JSON.parse(await run(list)),JSON.parse(await run(list,0,true)));
  assert.deepEqual(JSON.parse(await run([cmd,'get-note','--note-id','4','--arg-profile','test','--archived','--json'])),{noteId:4,profile:'test',archived:true});
  await run([cmd,'call','write_note'],2);
  changed=true;
  const delta=JSON.parse(await run([cmd,'refresh','--json']));
  assert.deepEqual(delta.held,['write_note']);
  await run([cmd,'write-note'],2);
  if(cmd==="wiki"){
   // Older local catalogs can contain numeric values for a held tool.
   const path=(await Bun.file(env.AGENTIO_HOME+"/vault.path").text()).trim();
   const original=await Bun.file(path).text();
   const vault=JSON.parse(await decryptVault(original,env.AGENTIO_PASSPHRASE));
   const tools=vault.config.mcp[cmd].catalog.tools;
   tools.find(t=>t.name==="write_note").held=1;
   tools.find(t=>t.name==="getNote").held=0;
   await Bun.write(path,await encryptVault(JSON.stringify(vault),env.AGENTIO_PASSPHRASE));
   const before=calls;
   for(const args of [[cmd,"tools"],[cmd,"tools","--json"]]){
    assert.equal(await run(args),await run(args,0,true));
   }
   for(const bun of [false,true]){
    await run([cmd,"write-note"],2,bun);
    await run([cmd,"call","write_note"],2,bun);
   }
   assert.equal(calls,before,"held tools must not reach the server");
   await Bun.write(path,original);
  }
  await run([cmd,'refresh','--accept-changes']);
  assert.equal(await run([cmd,'write-note']),'write_note');
  await run([cmd,'profile','remove','--profile','default']);
  await run(['mcp','remove',cmd]);
 }
 assert.equal(calls,4);assert(closed>0);
 changed=false;
 await run(['mcp','add','hidden',String(server.url)+'modern','--bearer','fixture']);
 const daemon=spawn('./target/release/agentio',['daemon','start','--host','127.0.0.1','--port','0','--json'],{env});
 let audit="";
 daemon.stderr.on("data", chunk=>audit+=chunk);
 const lines=createInterface({input:daemon.stdout});
 const timer=setTimeout(()=>daemon.kill(),60000);
 try{
  const {url}=JSON.parse((await once(lines,'line'))[0]);
  const token=await run(['key','create','manager','--profiles','hidden/default','--url',url,'--can-manage-profiles']);
  const remote=(args:string[],expected=0,key=token,bun=false)=>run(args,expected,bun,{...env,AGENTIO_HOME:dir+'/client',AGENTIO_TOKEN:key});
  await remote(['mcp','add','shared',String(server.url)+'modern','--bearer','fixture']);
  const reader=await run(['key','create','reader','--profiles','shared/default','--read-only','--url',url]);
  const list=['mcp','list','--json'];
  assert.deepEqual(JSON.parse(await remote(list,0,reader)).map(v=>v.cmd),['shared']);
  assert.deepEqual(JSON.parse(await remote(list,0,reader)),JSON.parse(await remote(list,0,reader,true)));
  for(const args of [['--help'],['docs','--service','hidden,shared','--format','json'],['skill','--list'],['skill','shared']]){
    const output=await remote(args,0,reader);
    assert.equal(output,await remote(args,0,reader,true));
    assert(!output.includes("agentio hidden"));
    assert(output.includes("shared"));
  }
  const plugin=dir+'/local.ts';
  const module=(id:string)=>`export default {apiVersion:1,id:"${id}",displayName:"Local",description:"Local extension",
    profile:{setup(){return {credentials:{}}},validate(){return {valid:true}}},
    commands:[{path:"items list",description:"Local items",examples:["agentio ${id} items list"],run(){return []}}]}`;
  await Bun.write(plugin,module("localext"));
  const mixed={...env,AGENTIO_HOME:dir+'/client',AGENTIO_TOKEN:reader,AGENTIO_PLUGIN_PATHS:plugin};
  for(const args of [['--help'],['profile','add','--help'],['docs','--format','json'],['skill','--list']]){
    const output=await run(args,0,false,mixed);
    assert.equal(output,await run(args,0,true,mixed));
    assert(output.includes("localext")&&output.includes("shared"));
    assert(!output.includes("agentio hidden"));
  }
  await Bun.write(plugin,module("shared"));
  for(const args of [['shared','--help'],['skill','shared'],['docs','--service','shared']]){
    const output=await run(args,0,false,mixed);
    assert.equal(output,await run(args,0,true,mixed));
    assert(output.includes("Local")&&!output.includes("get-note"));
  }
  const get=(id,key)=>fetch(url+'/v1/services/'+id,{headers:{authorization:'Bearer '+key}});
  assert.equal((await get('hidden',reader)).status,404);
  const old=await (await get('shared',token)).json();
  assert.equal(old.kind,'mcp');
  assert.equal(JSON.stringify(old).includes('Bearer fixture'),false);
  assert.deepEqual(JSON.parse(await remote(['shared','get-note','--note-id','9','--json'],0,reader)),{noteId:9});
  await remote(['shared','write-note'],2,reader);
  await remote(['shared','refresh'],2,reader);
  await remote(['shared','refresh']);
  const put=body=>fetch(url+'/v1/services/shared',{method:'PUT',headers:{authorization:'Bearer '+token,'content-type':'application/json'},body:JSON.stringify(body)});
  assert.equal((await put({...old,ifHash:old.hash})).status,400);
  const latest=await (await get('shared',token)).json();
  assert.equal((await put({...latest,ifHash:latest.hash,definition:{...latest.definition,credentials:{token:'hidden'}}})).status,200);
  const sanitized=await (await get('shared',token)).json();
  assert.deepEqual(sanitized,latest);
  assert(!JSON.stringify(sanitized).includes('hidden'));
  await remote(['shared','profile','remove','--profile','default']);
  await remote(['mcp','remove','shared']);
  assert.deepEqual(JSON.parse(await remote(list,0,reader)),[]);
  for (const action of ["define","undefine"]) assert.match(audit,new RegExp("action="+action+" key=.* profile=shared/- outcome=ok"));
  assert.doesNotMatch(audit,/Bearer fixture|agio1[.]/);
  console.log('Scoped remote MCP discovery, tool policies and concurrent update checks passed');
 }finally{clearTimeout(timer);daemon.kill();lines.close()}
 console.log('MCP catalog interoperability, legacy and modern transport, argument and held-access checks passed');
}finally{server.stop(true)}
