import {commands} from "./atlassian-commands";
import {documents} from "./atlassian-documents";
import {strict as assert} from "node:assert";
const {registerJiraCommands}=await import("../../src/plugins/jira/commands");
const user={accountId:"account:1",displayName:"Éloïse",emailAddress:"demo@example.org",active:false,accountType:"atlassian"};
const anonymous={accountId:"hidden"};
const description={type:"doc",content:[
  {type:"paragraph",content:[{type:"text",text:"first"},{type:"hardBreak"},{type:"text",text:"second"}]},
  {type:"bulletList",content:[{type:"listItem",content:[{type:"text",text:"next"}]}]}
]};
const fields={summary:"A problem",status:{name:"Open",statusCategory:{key:"new"}},project:{key:"OPS"},
  issuetype:{name:"Bug"},created:"2026-03-01",updated:"2026-03-02"};
const issue={id:"100",key:"OPS-1",fields:{...fields,assignee:user,reporter:anonymous,priority:{name:"High"},
  parent:{id:"99",key:"OPS-0",fields:{issuetype:{name:"Epic"},summary:"Release"}},
  labels:["a","b"],components:[{name:"Web"}],fixVersions:[{name:"1.2"}],description,
  customfield_42:{name:"abc"},duedate:"2026-04-04",resolution:{name:"Fixed"},resolutiondate:"2026-03-03"}};
const minimal={id:"101",key:"OPS-2",fields:{...fields,priority:null,assignee:null,resolutiondate:null}};
const {check,finish,transport}=commands("jira",registerJiraCommands,(url,method,mode,i)=>{
  const path=url.pathname.replace("/ex/jira/team/rest/api/3","");
  const params=url.searchParams;
  if(mode==="history-types"){
    if(path.endsWith("/comment"))return Response.json({comments:[
      {id:null,author:{accountId:7,displayName:42},body:description,created:null,updated:null},
      {id:0,author:{accountId:0,displayName:false},created:123,updated:false},
      {author:{accountId:["a","b"],displayName:["name"]},body:description}
    ]});
    if(path.endsWith("/changelog"))return Response.json({isLast:true,values:[
      {id:null,created:null,items:[{field:null,fieldId:5,from:0,to:false,toString:null}]},
      {items:[{fromString:false,toString:0},{field:"Priority",from:[1,2],toString:["changed"]}]}
    ]});
  }
  if(Object.hasOwn(documents,mode)){
    const data=path.endsWith("/comment")?{total:1,comments:[{id:"1",body:"@doc@",author:user}]}:
      {...issue,fields:{...issue.fields,description:"@doc@"}};
    return new Response(JSON.stringify(path==="/search/jql"?{issues:[data,minimal],isLast:true}:data)
      .replace('"@doc@"',()=>documents[mode]));
  }
  const status=Number(mode)||(mode==="transient"&&i<3?(i===1?429:503):0);
  if(status)return new Response('{"errorMessages":["denied"]}',{status,headers:{"Retry-After":"0"}});
  if(path==="/project/search")return Response.json({values:mode==="empty"?[]:[{key:"OPS",name:"Team",isPrivate:true,projectTypeKey:"software"}]});
  if(path==="/search/jql"){
    if(mode==="advancing"){
      return Response.json({issues:[{...minimal,key:"OPS-"+i,id:String(i)}],nextPageToken:i<4?"same +/=":null});
    }
    if(mode==="numeric")return Response.json({issues:[minimal],nextPageToken:i===1?42:0});
    if(mode==="bulk"){
      const start=Number(params.get("nextPageToken")||0);
      const size=Math.min(100,Number(params.get("maxResults")),1225-start);
      const issues=Array.from({length:size},(_,i)=>({...minimal,id:String(start+i),key:"OPS-"+(start+i)}));
      const end=start+size;
      return Response.json({issues,isLast:end===1225,nextPageToken:end===1225?undefined:String(end)});
    }
    if(mode==="empty")return Response.json({});
    if(mode==="stop")return Response.json({issues:[],nextPageToken:"continue"});
    if(params.get("nextPageToken"))return Response.json({issues:[minimal],isLast:true,nextPageToken:"ignored"});
    return Response.json({issues:[issue],nextPageToken:"resume +/="});
  }
  if(path==="/user")return Response.json(mode==="missing"?{}:user);
  if(path==="/user/search")return Response.json(mode==="empty"?[]:params.get("startAt")==="0"?[user,{},anonymous]:[user]);
  if(path.endsWith("/transitions")){
    if(method==="POST")return new Response(null,{status:204});
    return Response.json({transitions:mode==="empty"?[]:[{id:"12",name:"Close",to:{id:"3",name:"Done",statusCategory:{key:"done",name:"Done"}}}]});
  }
  const first=params.get("startAt")==="0";
  if(path.endsWith("/comment")){
    if(method==="POST")return Response.json({id:"42"});
    return Response.json({total:mode==="no-total"?undefined:mode==="string-total"?"2":2,isLast:true,comments:mode==="empty"?[]:[
      {id:first?"1":"2",body:description,author:first?user:{accountId:""},created:"today",updated:"now"}]});
  }
  if(path.endsWith("/changelog"))return Response.json({isLast:!first,values:mode==="empty"?[]:[
    {id:first?"1":"2",created:"today",author:first?user:undefined,items:[
      {field:"Status",fieldId:"status",from:"1",to:"2",toString:"Resolved"},
      {field:"Assignee",fieldId:"",fromString:"Old",to:null},
      {field:"Resolution",from:"Fixed",to:null,toString:null},
      {field:"Priority",to:"123",toString:null}]}]});
  if(path.startsWith("/issue/"))return Response.json(mode==="minimal"?minimal:issue);
  throw Error(path);
});
for(const [limit,token,pages] of [["1000","0",10],["20000","0",13],["all","1000",3],["1225","0",13]] as const){
  const calls=await check(["search","--limit",limit,"--page-token",token,"--json"],"bulk");
  assert.equal(calls.length,pages);
  assert(calls.every(call=>Number(call[2].maxResults)<=5000));
}
await check(["projects"]);
await check(["projects"],"empty");
for(const limit of ["1","0","01","all","-3","5abc","1.2","+2","bad"])await check(["projects","--limit",limit]);
for(const flag of [[],["--json"]]){
  const extras=["--fields"," customfield_42, duedate,missing,summary customfield_42 "];
  for(const mode of Object.keys(documents)){
    await check(["get","OPS-1","--comments",...extras,...flag],mode);
    await check(["search",...extras,...flag],mode);
  }
  await check(["get","OPS-1","--comments","--changelog",...flag],"history-types");
  await check(["search",...flag]);
  for(const mode of ["advancing","numeric"]){
    await check(["search","--limit","1",...flag],mode);
    await check(["search","--limit","all",...flag],mode);
  }
  await check(["search","--limit","3","--page-token","same +/=",...flag],"advancing");
  await check(["search","--limit","1",...flag,...extras]);
  await check(["search","--page-token","resume +/=",...flag]);
  await check(["search","--jql","updated >= -7d","--project","OPS","--status","In Progress","--assignee","demo","--limit","ALL",...flag]);
  await check(["search","--page-token","","--project","",...flag]);
  for(const mode of ["empty","stop","transient"])await check(["search",...flag],mode);
  for(const mode of ["","empty","minimal","no-total","string-total"])await check(["get","OPS-1","--comments","--changelog",...extras,...flag],mode);
  await check(["get","é /+?",...flag]);
  await check(["get","OPS-1","--comments",...flag]);
  await check(["get","OPS-1","--changelog",...flag]);
  await check(["users","get","acct:abc +/",...flag]);
  await check(["users","get","missing",...flag],"missing");
  for(const limit of ["all","1","3","50","1001"])await check(["users","search","Él + a","--limit",limit,...flag]);
  await check(["users","search","foo",...flag],"empty");
}
for(const n of ["-1","+1","0","1.2","NaN"," foo "," all ","0001"]){
  await check(["search","--limit",n]);
  await check(["users","search","name","--limit",n]);
}
await check(["search","--fields"," , "]);
await check(["get","x","--fields",","]);
await check(["users","search"," ","--limit","bad"]);
await check(["comment","OPS-1"]);
await check(["comment","OPS-1",""],"","  stdin\n");
await check(["comment","OPS-1"],"","a\nb\n\nc\n");
await check(["transitions","OPS-1"]);
await check(["transitions","OPS-1"],"empty");
await check(["transition","OPS-1","bad"]);
for(const args of [["comment","OPS-1","text\nline\n\nnext"],["transition","OPS-1","12"]]){
  await check(args);
  await check(args,"","",true);
  await check(args,"","",true,true);
  await check(args,"transient");
}
for(const code of [400,401,403,404,429,500,503]){
  for(const args of [["search","--json"],["users","get","abc"],["users","search","abc"],["comment","OPS-1","body"]]){
    const calls=await check(args,String(code));
    assert.equal(calls.length,[429,503].includes(code)?5:1);
  }
}
await transport(["projects"],["comment","OPS-1","hello"]);
for(const args of [["projects"],["comment","OPS-1","body"]]){
  const trace=await check(args,"move-retry");
  assert.equal(trace.length,4);
  assert.deepEqual(trace[0],trace[2]);
  assert.deepEqual(trace[1],trace[3]);
}
for(const value of ["\ufeff","\u0085"]){
  await check(["users","search",value]);
  await check(["search","--limit",value+"1"]);
  await check(["search","--fields","duedate"+value+"customfield_42"]);
}
await check(["projects","--limit","1"+"0".repeat(25)]);
await check(["search","--project",'a"b',"--assignee","a + ~ *"]);
const raw=(value:unknown)=>"raw:"+JSON.stringify(value);
// Distinguish a missing property from an explicit null. In particular,
// an active flag can be false, null or omitted on a directory entry.
for(const flags of [[],["--json"]]){
  for(const person of [
    {...user,displayName:null,active:null},
    {accountId:72,displayName:42,active:0,emailAddress:123,accountType:["app"]},
    {accountId:["team","alpha"],displayName:["Team","Alpha"],active:"yes"},
    {accountId:"legacy",displayName:{name:"User"},active:false},
    {accountId:0,displayName:"Hidden"}
  ]){
    await check(["users","get","abc",...flags],raw(person));
    await check(["users","search","user",...flags],raw([anonymous,person]));
    const row={...issue,fields:{...fields,assignee:person,reporter:anonymous}};
    await check(["get","OPS-1","--changelog",...flags],raw({...row,isLast:true,
      values:[{id:"event",created:"today",author:person,items:[{field:"Status",fromString:"Open",toString:"Done"}]}]}));
    await check(["search",...flags],raw({issues:[row]}));
  }
  for(const row of [
    {id:null,key:null,fields:{summary:null,status:{name:null,statusCategory:{key:null}},project:{key:null},
      issuetype:{name:null},priority:{name:null},created:null,updated:null,resolution:{name:null},resolutiondate:null}},
    {fields:{...fields,parent:{id:null,key:null,fields:{summary:null,issuetype:{name:null}}}}},
    {fields:{...fields,parent:{},labels:null,components:null,fixVersions:null}},
    {fields:{...fields,labels:["A",null,3],components:[{}, {name:"UI"}],fixVersions:[{name:null},{name:2}]}},
    {fields:{...fields,priority:{name:4},resolution:{name:""},resolutiondate:"",parent:{key:42,fields:{summary:3}}}},
    {fields:{...fields,labels:"pending"}},
  ]){
    await check(["get","OPS-1",...flags],raw(row));
    await check(["search",...flags],raw({issues:[row]}));
  }
}
// A conversion error in text output must leave prior lines intact.
// JSON and search summaries don't format every field.
for(const flags of [[],["--json"]]){
  const bad={toString:null};
  for(const person of [{...user,displayName:bad},{...user,accountId:[bad]},{...user,emailAddress:bad}]){
    await check(["users","get","abc",...flags],raw(person));
    await check(["users","search","user",...flags],raw([anonymous,person]));
  }
  for(const change of [{summary:bad},{assignee:{...user,displayName:bad}},{priority:{name:bad}},
      {parent:{key:bad}},{parent:{fields:{summary:[bad]}}},{updated:bad},{labels:[bad]},
      {components:[{name:bad}]},{resolution:{name:bad}},{resolutiondate:bad}]){
    const row={...issue,fields:{...fields,...change}};
    await check(["get","OPS-1",...flags],raw(row));
    await check(["search",...flags],raw({issues:[minimal,row]}));
  }
  const doc={content:[{type:"paragraph",content:[{type:"text",text:[bad]}]}]};
  const row={...issue,fields:{...fields,description:doc}};
  assert.equal((await check(["get","OPS-1","--comments",...flags],raw(row))).length,1);
  await check(["get","OPS-1","--comments",...flags],raw({...issue,comments:[{body:doc}]}));
  for(const item of [{fromString:bad},{toString:[bad]},{field:bad}])
    await check(["get","OPS-1","--changelog",...flags],raw({...issue,isLast:true,values:[{items:[item]}]}));
}
// Every transition must map successfully before a write, including
// rows after the requested transition. Compare the full request trace.
const validTransition={id:"12",name:"Close",to:{name:"Done",statusCategory:{key:"done"}}};
for(const data of [null,{}, {transitions:null},
  ...[null,{}, {to:null},{to:{}},{to:{statusCategory:null}}].map(row=>({transitions:[validTransition,row]}))]){
  for(const args of [["transitions","OPS-1"],["transition","OPS-1","12"]]){
    const calls=await check(args,raw(data));
    assert.deepEqual(calls.map(c=>c[0]),["GET"]);
  }
}
for(const data of [null,{}, {fields:null},...[{}, {status:null},{status:{}},{status:{statusCategory:null}},
    {status:fields.status},{status:fields.status,project:fields.project},
    {...fields,description:{content:{}}},{...fields,components:[null]},{...fields,components:{}},{...fields,fixVersions:[null]}].map(fields=>({fields}))]){
  const calls=await check(["get","OPS-1","--comments","--changelog","--json"],raw(data));
  assert.equal(calls.length,1);
  assert.equal((await check(["search","--json"],raw({issues:[issue,data],nextPageToken:"later"}))).length,1);
}
for(const data of [null,{issues:{}}])await check(["search"],raw(data));
for(const data of [null,{}, {values:null},{values:[null]}])await check(["projects"],raw(data));
for(const data of [null,{}, {bad:"value"},false,3])await check(["users","search","user"],raw(data));
for(const data of [null,{}])await check(["comment","OPS-1","hello"],raw(data));
for(const flags of [[],["--json"]]){
  await check(["get","OPS-1","--fields","10,2,custom",...flags],raw({...issue,fields:{...fields,custom:1e-7,10:123,2:"a"}}));
  await check(["get","OPS-1",...flags],raw({fields:{status:{statusCategory:{}},issuetype:{},project:{}}}));
}
for(const data of [{comments:[null]},{comments:{}},{values:[null]},{values:[{items:[null]}]},{values:{}}]){
  const calls=await check(["get","OPS-1",...("comments" in data?["--comments"]:[]),"--changelog"],raw({...issue,isLast:true,...data}));
  assert.equal(calls.length,2);
}
finish();
