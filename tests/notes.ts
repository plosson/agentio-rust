import {metadataResponse} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/notes-");
const key="fixture-notes-key";
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const id="x-coredata://AB-CD/Note/p1?x=1 &!()'~*";
const note={name:"Team",id,modified:"today",created:"yesterday",folder:"My notes",
  body:"plain",bodyHtml:"<strong>bold</strong>",bodyMarkdown:"**bold**"};
let mode="",count=0;
const calls:any[]=[];
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url),path=u.pathname.replace(/^\/mac/,"");
  assert.equal(req.headers.get("authorization"),path==="/health"?null:"Bearer "+key);
  assert.equal(req.headers.get("accept"),"application/json");
  const body=await req.text();
  calls.push([req.method,u.pathname+u.search,req.headers.get("content-type"),body]);
  if(mode==="deep-note")return new Response('{"note":'+JSON.stringify(note).slice(0,-1)+',"attachments":'+"[".repeat(800)+"0"+"]".repeat(800)+"}}");
  if(mode==="metadata"){
    if(path==="/health")return metadataResponse({ok:true,platform:"darwin",version:3,extra:"@extra@"});
    if(path==="/v1/folders")return metadataResponse({folders:[{id:"f",name:"Team",extra:"@extra@"}],extra:"@extra@"});
    if(req.method==="DELETE")return metadataResponse({id:"removed",extra:"@extra@"});
    const result={...note,extra:"@extra@"};
    return metadataResponse({note:result,notes:[result],extra:"@extra@"});
  }
  if(mode==="metadata-error")return metadataResponse({error:"ValidationError",issues:{fieldErrors:{folder:["invalid"]},extra:"@extra@"},extra:"@extra@"},422);
  if(mode==="moved"){
    if(!u.search)return new Response(null,{status:307,headers:{location:u.pathname+"?next=1"}});
    return Response.json(req.method==="DELETE"?{id:"removed"}:{note});
  }
  if(mode==="typed"){
    const other={id:123,name:42,folder:27,created:1728000000000,modified:1728100000000,bodyMarkdown:"body"};
    return Response.json({note:other,notes:[other],folders:[{id:1,name:42,account:5}]});
  }
  if(mode.startsWith("rows-")){
    const rows:Record<string,unknown>={"rows-object":{},"rows-empty":{length:0},"rows-text":"A🍏","rows-number":2};
    return Response.json({notes:rows[mode],folders:rows[mode]});
  }
  if(mode==="version" && path==="/health")return Response.json({ok:true,platform:"darwin",version:[3,"beta"]});
  if(mode==="version")return Response.json({folders:[]});
  if(mode==="null-note")return Response.json({note:null,folders:[null],notes:[null]});
  if(mode==="sparse")return Response.json({note:{},folders:[{}],notes:[{}]});
  if(mode==="decimal")return new Response('{"note":{"id":"a","score":1.0,"properties":{"z":0,"1":-0.0}}}');
  if(mode==="mixed-validation")return Response.json({error:"ValidationError",issues:{formErrors:["bad",null,1],fieldErrors:{name:["missing",false],folder:null}}},{status:422});
  if(mode.startsWith("issues-")){
    const cases:Record<string,unknown>={
      "issues-form":{formErrors:"bad"},
      "issues-object":{formErrors:{}},
      "issues-field":{fieldErrors:{name:"required"}},
      "issues-list":{fieldErrors:[["first"],null,["last"]]},
      "issues-order":{fieldErrors:{title:["blank"],"10":["tenth"],"2":["second"]}}
    };
    return Response.json({error:"ValidationError",issues:cases[mode]},{status:422});
  }
  if(mode==="bad")return new Response("html");
  if(mode==="html")return new Response("<html>",{status:500});
  if(Number(mode))return Response.json({},{status:Number(mode)});
  if(path==="/health")return Response.json({ok:mode!=="sick",platform:mode==="linux"?"linux":"darwin",version:mode==="missing"?null:3});
  if(mode==="ValidationError")return Response.json({error:mode,issues:{formErrors:["bad form"],fieldErrors:{folder:["invalid","missing"],name:["empty"]}}},{status:422});
  if(mode==="invalid")return Response.json({error:"ValidationError"},{status:400});
  if(mode==="empty")return Response.json({});
  if(mode&&mode!=="missing")return Response.json({error:mode,message:" error "+key+" "},{status:500});
  if(path==="/v1/folders")return Response.json({folders:[{id:"f",name:"Team",account:"Work"},{id:"g",name:"Other",account:""}],total:2});
  if(req.method==="DELETE")return Response.json({id:"removed"});
  if(path==="/v1/notes"&&req.method==="GET")return Response.json({notes:[note,{id:"new",name:"",folder:"",modified:""}],total:2});
  if(path==="/v1/notes"||decodeURIComponent(path)==="/v1/notes/"+id)return Response.json({note});
  return new Response("unexpected",{status:404});
}});
const base=server.url.origin+"/mac";
async function run(client:string[],args:string[],input="",side=client===rust?"rust":"bun"){
  calls.length=0;
  const env={...process.env,HOME:home,AGENTIO_HOME:home+"/"+side,AGENTIO_PASSPHRASE:"synthetic notes passphrase",
    AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
  const child=Bun.spawn([...client,...args],{env,stdin:input?Buffer.from(input):"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert(!out.includes(key)&&!err.includes(key),"credential exposed");
  return {code,out,err,calls:calls.splice(0)};
}
for(const side of ["rust","bun"])assert.equal((await run(rust,["vault","init","--no-migrate"],"",side)).code,0);
const main=["--profile","main"];
async function compare(args:string[],scenario="",input="",ok=true){
  mode=scenario;
  const cmd=["notes",...args,...(args.includes("--profile")?[]:main)];
  const expected=await run(bun,cmd,input),actual=await run(rust,cmd,input);
  assert.deepEqual(actual,expected,cmd.join(" ").replaceAll(key,"***")+" "+scenario);
  assert.equal(expected.code===0,ok,JSON.stringify(expected));
  if(scenario==="metadata"&&args[0]==="update"){
    assert.equal(actual.calls.length,1);
    assert.equal(actual.calls[0][0],"PATCH");
    assert.deepEqual(JSON.parse(actual.calls[0][3]),args.includes("--title")?{name:"Renamed"}:{folder:"Archive"});
  }
  if(args.includes("interrupted")&&args[0]!=="profile")assert.equal(actual.calls.length,1);
  count++;
}
const setup=["profile","add","--url",base+"///?ignored#anchor","--api-key"," "+key+" "];
await compare(setup);
await compare(["profile","add","--url",base,"--profile","prompt"],"",key+"\n");
await compare([...setup,"--profile","reader","--read-only"]);
for(const mode of ["missing","empty","PermissionDenied","NotesError","Unauthorized","sick","linux","401","bad"])
  await compare([...setup,"--profile","test"+mode],mode,"",["missing","empty","PermissionDenied","NotesError"].includes(mode));
for(const flags of [["--api-key"," "],["--url",""],["--url","file:///tmp"]])
  await compare([...setup,"--profile","bad",...flags],"","",false);
const create=["create","--title"," Project "],update=["update",id];
for(const flags of [[],["--json"]]){
  for(const args of [[...update,"--folder","Archive"],[...update,"--title","Renamed"],create,["delete",id],["get",id],["list"],["folders"]])
    await compare([...args,...flags],"metadata");
  await compare([...update,"--folder","Bad",...flags],"metadata-error","",false);
}
await compare([...setup,"--profile","metadata"],"metadata");
for(const format of ["text","html","markdown"])await compare(["get",id,"--format",format],"deep-note");
await compare([...update,"--folder","Archive","--json"],"deep-note");
for(const body of ["  ```js\n x\n  y\n  ```","   ```\n\tkeep\n   ```"]){
  await compare([...create,"--body",body]);
  await compare([...update,"--body",body]);
}
await compare([...setup,"--profile","version"],"version");
for(const cmd of [["get",id],create,[...update,"--title","typed"],["folders"],["list"]]){
  await compare(cmd,"typed");
  await compare([...cmd,"--json"],"typed");
}
for(const scenario of ["rows-object","rows-empty","rows-text","rows-number"]){
  for(const cmd of [["folders"],["list"],["search","sample"]]){
    await compare(cmd,scenario,"",scenario==="rows-empty"||scenario==="rows-text");
    await compare([...cmd,"--json"],scenario);
  }
}
for(const filename of [".html","dotted.name.TXT","space and 🍏.HtMl","note.noext"]){
  const file=home+"/"+filename;
  await Bun.write(file,"See (https://example.org/a(b(c)d)), now.\n<&>\n");
  await compare([...create,"--file",file]);
  await compare([...update,"--file",file]);
}
await compare([...create,"--folder","Work"]);
for(const text of [
  "- [ ]\n  draft\n- [x] published", "1. [X]\n  next", "> - [ ]\n  next",
  "- Plan\n  - [x]\n  next", "- [ ] \n\n- later", "- [x] \n1. next",
  "***bold** and *italic**", "****bold** and *italic***", "**~~**a**~~**",
  "![**Café ~~closed~~ today**](cover)", "- [ ] ![_~~old~~ & _new__](icon)",
  "![Before [Hello, **世界**!](page) after](cover)", "***one & two** and *three**",
  "- [x] **one* and **two***", "![***naïve***](icon)",
  "Contact foo\\@example.org or visit https://example.org/a\\_b",
  "A | B\n---|---\nhttps://example.org/a\\|b | foo\\@example.org",
  "- [x] release\n\n  - [ ] follow up", "- [ ] issue\n\n    details\n- [x] done",
  "  ~~~js\n  const value = true;\n  ~~~", "> - [ ] task\n    - child",
]){
  await compare([...create,"--body",text]);
  await compare([...update,"--file","-","--format","markdown"],"",text);
}
await compare(["get",id,"--json"],"decimal");
for(const scenario of ["mixed-validation","issues-form","issues-object","issues-field","issues-list","issues-order"]){
  for(const flags of [[],["--json"]])await compare([...update,"--body","demo",...flags],scenario,"",false);
}
for(const flags of [[],["--json"]]){
  await compare(["delete","\ufeff"+id+"\ufeff",...flags],"empty");
  for(const scenario of ["empty","null-note","sparse"]){
    await compare(["get",id,...flags],scenario,"",scenario==="sparse"||flags.length>0);
    for(const cmd of [create,[...update,"--title","renamed"]])await compare([...cmd,...flags],scenario,"",scenario==="sparse");
    for(const cmd of [["folders"],["list"],["search","anything"]])await compare([...cmd,...flags],scenario,"",scenario!=="null-note"||flags.length>0);
  }
}
for(const body of ["- a\n    b","foo@site.org,bar@site.org","![a <i>label</i>](img)","[link](x?a=1&amp;b=2)","- [ ] \n- [x] ","  intro\n  indented"])
  await compare([...create,"--body",body]);
for(const args of [create,[...update,"--title","Changed"],["delete",id]])await compare(args,"moved");
for(const json of [[],["--json"]]){
  for(const args of [["folders"],["list"],["list","--limit"," 001 "],["search"," +/? ! ~ é ","--folder"," My Folder ","--limit","1000"],
    ["get"," "+id+" "],["get",id,"--format","html"],["get",id,"--format","text"],create,
    [...create,"--folder","Work","--body","a\r\n\n\"<&>'\n","--format","text"],
    [...update,"--title","Changed"],[...update,"--folder","Work"],[...update,"--body",""],["delete",id]])
    await compare([...args,...json]);
  for(const args of [["list"],["folders"],["delete"," "+id+" "]])await compare([...args,...json],"empty");
  for(const args of [create,[...update,"--folder","Work"],["delete",id]])await compare([...args,"--profile","reader",...json],"","",false);
}
for(const scenario of ["html","bad","PermissionDenied","LockedNote","NotFound","Unauthorized","PlatformUnsupported","ValidationError",
  "invalid","NotesError","Unknown","401","403","404","429","500"])await compare(["get",id,"--json"],scenario,"",false);
for(const args of [["search"," "],["list","--folder"," "],["list","--limit","+1"],["list","--limit","0"],["get"," "],
  ["get",id,"--format","bad","--json"],["create","--title"," "],update,[...update,"--format","html"],
  [...update,"--file","-"],[...update,"--file",home],[...update,"--file",home+"/missing"],[...create,"--body","a","--file","b"],
  [...create,"--body","a","--format","invalid"]])await compare(args,"","",false);
for(const ext of ["TXT","htm","html","md"]){
  const file=home+"/input."+ext;
  await Bun.write(file,"**Test**\r\n\n<&>\n");
  await compare([...create,"--file",file]);
  await Bun.write(file,"\ufeff**café**\r\n\n  detail\n");
  await compare([...create,"--file",file]);
  await compare([...update,"--file",file,"--format","html"]);
}
await compare([...update,"--file","-","--format","text"],"","\ufeff title \ufeff");
await compare([...update,"--file","-","--format","text"],"","  stdin\r\n  text \n");
await compare([...update,"--file","-","--format","text"],"","   \n");
for(const body of ["![diagram](https://img.org/a.png)","[search](https://example.org?q=abc&b=2)","- nested\n  - list","https://example.org?q=A&b=C, yes","~~~ts\nconst s = 'x';\n~~~","x`a & b`","a &amp; b","a <b>word</b>","# Heading\n\nA *note* with **strong** & 'quoted' \"text\"","- eggs\n- milk","- [ ] a\n- [x] b",
  "~~gone~~", "A | B\n:-- | --:\nx | y","A | B\n-- | --\n1|2\n3|4","A|B\n-|-",
  "## title\n\n1. a\n2. b\n\n> quote\n\n---\n\na  \nb","[link](https://example.org)",
  "plain\nnext\n\nwww.test.org hi@example.org","<div>raw</div>","~~~js\ncode\n~~~"])
  await compare([...create,"--body",body]);
for (const args of [
  ["get", "\ufeff" + id + "\ufeff"], ["list", "--limit", "\ufeff2"],
  [...update, "--title", "Renamed", "--folder", "Work"],
  [...update, "--folder", "Work", "--body", ""],
  [...update, "--body", "- [ ] review\n\n- [x] done", "--title", "Tasks", "--folder", "Work"],
  [...create, "--body", "Read (https://example.org/été_path), demo+tag@example.org &copy;"],
  [...create, "--body", "[![before ![inner](icon) after](cover)](destination)"],
  [...create, "--body", "![Screenshot](/[demo].png)"],
]) await compare([...args, "--json"]);
for (const args of [["search", "\ufeff"], [...update, "--title", "\ufeff"], [...update, "--folder", "\ufeff"]])
  await compare([...args, "--json"], "", "", false);
// A server can close after valid JSON but before completing the transfer.
// Never acknowledge the change or automatically retry a write.
let chunked=false,status=200;
const interrupted=await interruptedProvider(async req=>{
  const path=new URL(req.url).pathname;
  assert.equal(req.headers.get("authorization"),path==="/health"?null:"Bearer "+key);
  calls.push([req.method,path,await req.text()]);
  if(path==="/health")return {status:200,complete:true,data:{ok:true,version:3,platform:"darwin"}};
  if(path==="/v1/folders")return {status:200,complete:true,data:{folders:{length:1}}};
  return {status,chunked,data:status===200?{note,id}:{error:"ValidationError",issues:{formErrors:["incomplete"]}}};
});
try{
  const profile=["--profile","interrupted"];
  await compare(["profile","add","--url",interrupted.origin,"--api-key",key,...profile]);
  for(chunked of [true,false]){
    for(status of [200,401,500]){
      for(const args of [create,[...update,"--body","content"],["delete",id]]){
        await compare([...args,...profile,"--json"],"","",false);
      }
    }
  }
}finally{interrupted.stop()}
server.stop(true);
console.log("Matched "+count+" Notes CLI cases including setup, requests, bodies, errors and output");
