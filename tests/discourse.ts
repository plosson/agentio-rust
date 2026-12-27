import {metadataResponse,nestedMetadata} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {setupForum} from "./discourse-setup";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/discourse-");
Object.assign(process.env,{HOME:home,AGENTIO_HOME:home+"/config",
  AGENTIO_PASSPHRASE:"synthetic forum test phrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"});
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const key="synthetic-key",username="sample";
const category={id:3,name:"Équipe",slug:"team",description:"<p>Welcome!</p>",topic_count:9,post_count:45};
const categories=[category,
  {...category,id:4,name:"Extra",slug:"extra",parent_category_id:3,description:"🌳".repeat(51)},
  {...category,id:5,name:"Empty",description:null},
  {...category,id:6,name:"Markup",description:"<b></b>"},
  {...category,id:7,name:"Text",description:"unclosed < arrow"}];
const topic={id:7,title:"Topic",slug:"topic",posts_count:2,reply_count:1,views:17,like_count:8,
  category_id:3,created_at:"2026-03-01",last_posted_at:"2026-03-02",pinned:true,closed:true,archived:true};
const posts=[{post_number:1,username:"p1",display_username:"First",created_at:"today",like_count:4,reply_count:1,
  cooked:"<p> A <b>short</b>   post <br> &amp; text</p>",raw:"ignored"},
  {post_number:2,username:"p2",created_at:"now",like_count:0,reply_count:0,cooked:"<p>2</p> x < y"}];
let mode="",count=0;
const calls:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const u=new URL(req.url);
  assert.equal(req.headers.get("api-key"),key);
  assert.equal(req.headers.get("api-username"),username);
  calls.push([req.method,u.pathname+u.search,req.headers.get("content-type")]);
  const path=u.pathname.replace(/^\/forum/,"");
  if(mode==="identity"){
    if(path==="/categories.json")return Response.json({category_list:{categories:[
      {...category,id:{id:3},name:"Object"}, {...category,id:[3],name:"Array"},
      {...category,id:3,name:"Number"},{...category,id:"3",name:"String"},{name:"Missing"},{id:null,name:"Null"}
    ]}});
    if(path.endsWith("latest.json"))return new Response(JSON.stringify({topic_list:{topics:[
      {...topic,category_id:{id:3},created_at:1,last_posted_at:"@number@"},
      {...topic,category_id:[3],created_at:[1],last_posted_at:[1]},
      {...topic,category_id:"3",created_at:0,last_posted_at:"@zero@"},
      {...topic,category_id:3,created_at:42,last_posted_at:"42"},
      {...topic,category_id:null},{...topic,category_id:undefined}
    ]}}).replace('"@number@"','1.0').replace('"@zero@"','-0.0'));
  }
  if(mode==="metadata-error")return metadataResponse({errors:["Forum unavailable"],extra:"@extra@"},403);
  if(mode==="metadata"){
    if(path==="/categories.json")return metadataResponse({category_list:{categories:[{...category,extra:"@extra@"}],extra:"@extra@"}});
    if(path.endsWith("latest.json"))return metadataResponse({topic_list:{topics:[{...topic,extra:"@extra@",posters:[{user_id:4,extra:"@extra@"}]}]}});
    return metadataResponse({...topic,post_stream:{posts:posts.map(p=>({...p,extra:"@extra@"})),extra:"@extra@"}});
  }
  if(mode==="long-topic"&&path.startsWith("/t/")){
    const many=Array.from({length:300},(_,i)=>({...posts[i%2],post_number:500-i*2,cooked:" <p>text "+i+"\n <b>next</b>\ufeff end</p>"}));
    return Response.json({...topic,posts_count:500,post_stream:{posts:many,stream:[1,3,7]}});
  }
  if(mode==="deep")return Response.json({category_list:{categories},extra:nestedMetadata});
  if(mode==="deep-error")return Response.json({errors:["Forum unavailable"],extra:nestedMetadata},{status:403});
  if(path==="/categories.json"){
    if(mode==="sparse")return Response.json({category_list:{categories:[{id:"3",name:"Team",slug:"team",parent_category_id:"1"},{}]}});
    if(mode==="numeric")return new Response('{"category_list":{"categories":[{"id":3.0,"name":"Team","slug":"team"}]}}');
    if(mode==="bad-cat")return Response.json({category_list:{categories:[category,null]}});
    if(mode==="cat-map")return Response.json({category_list:{categories:{}}});
    if(mode==="bad-desc")return Response.json({category_list:{categories:[{...category,description:42}]}});
    if(mode==="missing-name")return Response.json({category_list:{categories:[{slug:"odd"},category]}});
  }else if(path.endsWith("latest.json")){
    if(mode==="sparse")return Response.json({topic_list:{topics:[{id:"7",category_id:"3",closed:1,views:null,last_posted_at:null},{}]}});
    if(mode==="bad-topic")return Response.json({topic_list:{topics:[topic,null]}});
    if(mode==="topic-map")return Response.json({topic_list:{topics:false}});
    if(mode==="bad-poster")return Response.json({topic_list:{topics:[topic,{...topic,posters:[null]}]}});
    if(mode==="poster-map")return Response.json({topic_list:{topics:[{...topic,posters:{}}]}});
  }else if(path.startsWith("/t/")){
    if(mode==="sparse")return Response.json({id:"7",category_id:"3",post_stream:{posts:[{cooked:"a\u0085b\ufeffc"}]}});
    if(mode==="bad-post")return Response.json({...topic,post_stream:{posts:[posts[0],null]}});
    if(mode==="post-map")return Response.json({...topic,post_stream:{posts:"broken"}});
    if(mode==="null-topic")return Response.json(null);
    if(mode==="missing-body")return Response.json({...topic,post_stream:{posts:[posts[0],{}]}});
    if(mode==="bad-body")return Response.json({...topic,post_stream:{posts:[{...posts[0],cooked:10}]}});
  }
  if(mode==="partial"&&path!=="/categories.json")return Response.json({});
  if(mode==="missing")return Response.json({});
  if(mode==="null")return Response.json(null);
  if(mode==="bad-array")return Response.json({category_list:{}});
  if(mode==="error-object")return Response.json({errors:"not allowed"},{status:403});
  if(mode==="mixed")return Response.json({errors:["a,b",null,42,["nested",false],{}]},{status:400});
  if(mode==="html")return new Response("<html>");
  if(mode==="204"||mode==="205")return new Response(null,{status:Number(mode)});
  if(mode==="blank-ok")return new Response("");
  if(mode==="plain")return new Response("Forum error",{status:500});
  if(mode==="blank")return new Response("",{status:404});
  if(mode==="unknown")return Response.json({message:"invalid"},{status:400});
  if(mode==="redact")return Response.json({errors:["Bad "+key]},{status:403});
  if(mode==="malformed")return new Response("not JSON");
  if(Number(mode)||(mode==="categories-denied"&&path==="/categories.json"))
    return Response.json({errors:["Denied","Another problem"]},{status:Number(mode)||403});
  if(path==="/categories.json")return Response.json({category_list:{categories:mode==="empty"?[]:categories}});
  if(path==="/latest.json"||path==="/c/team/3/l/latest.json")return Response.json({topic_list:{topics:mode==="empty"?[]:[topic,
    {...topic,id:8,category_id:20,pinned:false,closed:false,archived:false,last_posted_at:topic.created_at}]}});
  if(path.startsWith("/t/"))return Response.json({...topic,post_stream:{posts:mode==="empty"?[]:posts}});
  return new Response("unexpected path",{status:404});
}});
const base=server.url.origin+"/forum";
async function run(client:string[],args:string[]){
  calls.length=0;
  const child=Bun.spawn([...client,...args],{env:process.env,stdin:"ignore",
    stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(!out.includes(key)&&!err.includes(key),"credential exposed");
  return {code,out,err,requests:calls.splice(0)};
}
assert.equal((await run(rust,["vault","init","--no-migrate"])).code,0);
const referenceEnv={...process.env,AGENTIO_HOME:home+"/bun"};
assert.equal(Bun.spawnSync([...rust,"vault","init","--no-migrate"],{env:referenceEnv}).exitCode,0);
const {discourseProfileAdd}=await import("../../src/plugins/discourse/commands");
const {checkAnswer}=await import("../../src/plugins/setup-inputs");
const {loadVault}=await import("../../src/vault/vault");
async function setup(url:string,scenario="",apiKey=key,user=username){
  mode=scenario;
  const answers=[url,apiKey,user],messages:string[]=[];
  let i=0,expected="",result;
  calls.length=0;
  try{
    result=await discourseProfileAdd({},{ask:async spec=>checkAnswer(spec,answers[i++]),log:s=>messages.push(s)} as any);
  }catch(e){if(!e.code)throw e;expected="Error ["+e.code+"]: "+e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")+"\n"}
  if(scenario.startsWith("cut:"))assert.match(expected,/NETWORK_ERROR.*Cannot connect/);
  const requests=calls.splice(0);
  const cli={...await setupForum(answers,["--read-only"],bun,referenceEnv),requests:calls.splice(0)};
  const actual={...await setupForum(answers,["--read-only"]),requests:calls.splice(0)};
  assert(!actual.out.includes(key)&&!actual.err.includes(key),"credential exposed");
  assert(!cli.out.includes(key)&&!cli.err.includes(key),"credential exposed");
  assert.deepEqual(actual,cli);
  assert.deepEqual(actual.requests,requests);
  for(const s of messages)assert(actual.err.includes(s),s);
  const data=await loadVault();
  if(expected){
    assert.notEqual(actual.code,0);
    assert(actual.err.endsWith(expected),JSON.stringify({actual,expected}));
    assert(!data.credentials.discourse?.[username]);
  }else{
    assert.equal(actual.code,0,actual.err);
    assert.deepEqual(data.credentials.discourse[username],result.credentials);
    assert(actual.out.endsWith('Profile "'+result.suggestedProfileName+'" configured!\n'+result.info+'\nAccess: read-only\n'));
  }
  count++;
}
for(const input of ["","ftp://invalid.test","https://u:pass@example.org","http://bad host","http://"])await setup(input);
await setup("Forum.Example.org:443/path///?q=a#part","","");
await setup(base,"",key,"");
for(const scenario of ["401","403","404","429","plain","malformed"])await setup(base,scenario);
const broken=await interruptedProvider(async req=>{
  if(mode==="connected")return {status:200,data:{category_list:{categories}},complete:true};
  const status=Number(mode.split(":")[1]);
  calls.push([req.method,new URL(req.url).pathname,req.headers.get("api-username")]);
  return {status,data:status===200?{category_list:{categories}}:{errors:["Denied"]},chunked:mode.endsWith(":chunked")};
});
for(const scenario of ["cut:200","cut:403","cut:200:chunked"])await setup(broken.origin,scenario);
for(const scenario of ["bad-cat","cat-map"]){
  mode=scenario;
  const answers=[base,key,username];
  const expected=await setupForum(answers,[],bun,referenceEnv);
  assert.notEqual(expected.code,0);
  assert.deepEqual(await setupForum(answers),expected);
  assert(!(await loadVault()).credentials.discourse?.[username]);
  count++;
}
await setup("  "+base+"///?ignored#anchor  ",""," "+key+" "," "+username+" ");
async function compare(args:string[],scenario=""){
  mode=scenario;
  const expected=await run(bun,args);
  const actual=await run(rust,args);
  assert.deepEqual(actual,expected,args.join(" ")+" "+scenario+" "+JSON.stringify({actual,expected}));
  count++;
  return actual;
}
await compare(["discourse","list","--page","2"],"identity");
for(const scenario of ["metadata","metadata-error"]){
  for(const args of [["categories"],["list"],["list","--category","team","--page","3"],["get","7"]])
    await compare(["discourse",...args],scenario);
  await compare(["status","--json"],scenario);
}
const large=await compare(["discourse","get","7"],"long-topic");
assert.equal(large.requests.length,2);
assert.equal(large.out.match(/\[Post #/g)?.length,300);
for(const args of [["discourse","profile","list"],["profile","list","discourse"],["status","--json"]])await compare(args);
for(const args of [["categories"],["list"],["get","7"]]){
  for(const scenario of ["","empty","categories-denied","204","205","401","403","404","429","500","plain","unknown","blank"]){
    await compare(["discourse",...args],scenario);
  }
}
for(const scenario of ["deep","deep-error"])await compare(["discourse","categories"],scenario);
for(const filter of ["team","éQUIPE","Équipe","TEAM","missing",""])await compare(["discourse","list","--category",filter,"--page","2"]);
for(const value of ["0","-2","3abc"," 02 ","1.5","+4","bad","01","9007199254740993"]){
  await compare(["discourse","list","--page",value]);
  await compare(["discourse","get",value]);
}
for(const scenario of ["malformed","html","blank-ok","null","missing","bad-array","error-object","mixed"]){
  await compare(["discourse","categories"],scenario);
  await compare(["status","--json"],scenario);
}
for(const op of [["list"],["get","7"]])await compare(["discourse",...op],"partial");
for(const scenario of ["sparse","bad-cat","cat-map","bad-desc"]){
  await compare(["discourse","categories"],scenario);
  await compare(["status","--json"],scenario);
}
for(const scenario of ["sparse","bad-cat","topic-map","bad-topic","poster-map","bad-poster"])
  await compare(["discourse","list"],scenario);
for(const scenario of ["sparse","numeric","missing-name"])await compare(["discourse","list","--category","team","--page","2"],scenario);
for(const scenario of ["sparse","bad-cat","bad-post","post-map","null-topic","missing-body","bad-body"])
  await compare(["discourse","get","7"],scenario);
mode="redact";
const redacted=await run(rust,["discourse","categories"]);
assert(redacted.err.includes("Bad [redacted]"));
server.stop(true);
await compare(["discourse","categories"]);
await compare(["status","--json"]);
mode="connected";
const connected=await setupForum([broken.origin,key,username],["--profile","interrupted"]);
assert.equal(connected.code,0,connected.err);
for(const scenario of ["cut:200","cut:403","cut:200:chunked"]){
  const result=await compare(["discourse","categories","--profile","interrupted"],scenario);
  assert.equal(result.requests.length,1);
  assert.match(result.err,/NETWORK_ERROR.*ECONNRESET/s);
}
broken.stop();
console.log("Matched "+count+" Discourse setup, credential, request, output and error cases");
