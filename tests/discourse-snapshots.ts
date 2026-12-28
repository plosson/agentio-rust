import assert from "node:assert/strict";
import {existsSync,mkdtempSync} from "node:fs";
import {networkInterfaces} from "node:os";
import {setupForum} from "./tests/discourse-setup.ts";

assert(existsSync("/.dockerenv"));
const fetchStage=process.env.FORUM_STAGE==="fetch";
if(!fetchStage){
  assert.equal(process.env.FORUM_STAGE,"replay");
  assert.deepEqual(Object.keys(networkInterfaces()),["lo"]);
}
const snapshots=new Map<string,Uint8Array>();
async function snapshot(route:string){
  const file=Bun.file("/forum/"+snapshots.size);
  if(fetchStage){
    const res=await fetch("https://users.rust-lang.org"+route,{
      redirect:"error",signal:AbortSignal.timeout(20000)
    });
    assert(res.ok,route+" HTTP "+res.status);
    assert(res.headers.get("content-type")?.startsWith("application/json"));
    const writer=file.writer();
    let size=0;
    for await(const part of res.body!){
      size+=part.byteLength;
      assert(size<=8*1024*1024,"Forum response exceeds 8 MiB");
      writer.write(part);
    }
    await writer.end();
  }
  const bytes=await file.bytes();
  snapshots.set(route,bytes);
  return JSON.parse(new TextDecoder().decode(bytes));
}
const categories=(await snapshot("/categories.json")).category_list.categories;
const latest=(await snapshot("/latest.json")).topic_list.topics;
assert(categories.length>0&&latest.length>=2);
const category=categories.find(c=>Number.isSafeInteger(c.id)&&/^[a-z0-9-]+$/.test(c.slug)&&c.topic_count>0);
assert(category);
const filtered="/c/"+category.slug+"/"+category.id+"/l/latest.json";
assert((await snapshot(filtered)).topic_list.topics.length>0);
assert((await snapshot("/latest.json?page=1")).topic_list.topics.length>0);
const topics=latest.filter(t=>!t.pinned&&Number.isSafeInteger(t.id)&&t.posts_count>1).slice(0,2);
assert.equal(topics.length,2);
for(const {id} of topics){
  const topic=await snapshot("/t/"+id+".json");
  assert.equal(topic.id,id);
  assert(topic.post_stream.posts.length>0);
}
if(fetchStage){
  console.log("Downloaded",snapshots.size,"anonymous Discourse responses");
  process.exit(0);
}

const calls:string[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const url=new URL(req.url),route=url.pathname+url.search;
  calls.push(route);
  if(req.method!=="GET"||!snapshots.has(route)||req.headers.get("api-key")!=="fixture"||
      req.headers.get("api-username")!=="reader")return new Response(null,{status:400});
  return new Response(snapshots.get(route),{headers:{"content-type":"application/json"}});
}});
const home=mkdtempSync("/tmp/forum-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",
  AGENTIO_PASSPHRASE:"disposable forum comparison",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
async function run(cli:string[],args:string[],expectedCode=0){
  calls.length=0;
  const child=Bun.spawn([...cli,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(code,expectedCode,args.join(" ")+" "+err.slice(0,150));
  return {out,err,routes:[...calls]};
}
try{
  await run(rust,["vault","init","--no-migrate"]);
  const setup=await setupForum([server.url.origin,"fixture","reader"],[],rust,env);
  assert.equal(setup.code,0,setup.err);
  const cases=[
    ["discourse","categories"],["discourse","list"],["discourse","list","--page","1"],
    ...[category.slug,category.name].map(value=>["discourse","list","--category",value]),
    ...topics.map(t=>["discourse","get",String(t.id)]),["status","--json"]
  ];
  for(const args of cases){
    const expected=await run(bun,args),actual=await run(rust,args);
    assert(expected.out.length>0&&expected.routes.length>0);
    if(args[0]==="status")assert.equal(JSON.parse(expected.out).services.discourse[0].status,"ok");
    if(args[1]==="get")assert(expected.out.includes("[Post #"));
    assert.deepEqual(actual.routes,expected.routes);
    assert.equal(actual.err,expected.err);
    assert(actual.out===expected.out,args.join(" ")+" output differs");
  }
  const invalid=["discourse","list","--category",String(category.id)];
  const missing=await run(bun,invalid,5);
  assert.match(missing.err,/NOT_FOUND/);
  assert.deepEqual(await run(rust,invalid,5),missing);
  console.log("Matched",cases.length+1,"Discourse CLI comparisons on public Rust forum snapshots");
}finally{server.stop(true)}
