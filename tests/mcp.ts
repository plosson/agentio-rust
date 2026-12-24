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
async function run(args:string[],expected=0,bun=false){
 const proc=Bun.spawn([...(bun?['bun','../src/index.ts']:['./target/release/agentio']),...args],{env,stdin:'ignore',stdout:'pipe',stderr:'pipe'});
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
  await run([cmd,'refresh','--accept-changes']);
  assert.equal(await run([cmd,'write-note']),'write_note');
  await run([cmd,'profile','remove','--profile','default']);
  await run(['mcp','remove',cmd]);
 }
 assert.equal(calls,4);assert(closed>0);
 console.log('MCP catalog interoperability, legacy and modern transport, argument and held-access checks passed');
}finally{server.stop(true)}
