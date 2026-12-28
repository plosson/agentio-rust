import {metadataResponse} from "./nested-json";
import {mock} from "bun:test";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,rmSync} from "node:fs";
import {gmail} from "@googleapis/gmail";
import {calendar} from "@googleapis/calendar";
import {tasks} from "@googleapis/tasks";
import {drive} from "@googleapis/drive";
import {chat} from "@googleapis/chat";

assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/google-status-");
process.env.HOME=process.env.AGENTIO_HOME=home;
const token="synthetic-google-status";
const calls:unknown[]=[];
let status=200,body:any,accountStatus=200,tokenStatus=200;
let stored:any;
mock.module("../../src/auth/token-store",()=>({
  getCredentials:async()=>stored,
  setCredentials:async(_service:string,_name:string,next:any)=>{stored=next}
}));
const {getFreshCredentials}=await import("../../src/auth/refresh");
let referenceScope:string;
let foreignRequests=0;
const foreign=Bun.serve({hostname:"127.0.0.1",port:0,fetch(){
  foreignRequests++;
  return new Response(null,{status:403});
}});
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const forward=body?.access_token==="redirected";
  if(u.pathname==="/token" || u.pathname==="/grant"){
    const form=new URLSearchParams(await req.text());
    if(form.has("redirect_uri")){
      const redirect=new URL(form.get("redirect_uri")!);
      assert(["127.0.0.1","localhost"].includes(redirect.hostname));
      form.set("redirect_uri","http://localhost");
    }
    calls.push([req.method,u.pathname,[...form].sort()]);
    if(body?.access_token==="wide")return Response.json({metadata:"x".repeat(1024*1024),...body},{status:tokenStatus});
    if(body?.access_token==="metadata")return metadataResponse({...body,metadata:"@extra@"},tokenStatus);
    if(body?.access_token==="foreign")return new Response(null,{status:307,headers:{location:foreign.url.href}});
    if(forward && u.pathname==="/token")return new Response(null,{status:307,headers:{location:"/grant"}});
    if(body?.access_token==="prefixed")return new Response("\ufeff"+JSON.stringify(body),{headers:{"content-type":"application/json"}});
    return Response.json(body,{status:tokenStatus});
  }
  calls.push([req.method,decodeURIComponent(u.pathname),[...u.searchParams].sort(),req.headers.get("authorization")]);
  if(forward && u.pathname==="/oauth2/v2/userinfo")return new Response(null,{status:302,headers:{location:"/email"}});
  if(body?.access_token==="prefixed" && u.pathname==="/oauth2/v2/userinfo")
    return new Response('\ufeff{"email":"new@example.org"}',{headers:{"content-type":"application/json"}});
  if(u.pathname==="/oauth2/v2/userinfo" || u.pathname==="/email")
    return Response.json(accountStatus===200?{email:"new@example.org"}:{},{status:accountStatus||200});
  return Response.json(body,{status});
}});

// Use the upstream SDK serializers and error handling with loopback transport.
function redirect(resource:any,method:string){
  const original=resource[method].bind(resource);
  resource[method]=(params:any)=>original(params,{rootUrl:server.url.href,
    headers:{Authorization:"Bearer "+token}});
}
const mail=gmail({version:"v1"}),cal=calendar({version:"v3"}),task=tasks({version:"v1"}),
  files=drive({version:"v3"}),spaces=chat({version:"v1"});
redirect(mail.users,"getProfile");
redirect(cal.calendarList,"get");
redirect(task.tasklists,"list");
redirect(files.files,"list");
redirect(spaces.spaces,"list");
mock.module("@googleapis/gmail",()=>({gmail:()=>mail}));
mock.module("@googleapis/calendar",()=>({calendar:()=>cal}));
mock.module("@googleapis/tasks",()=>({tasks:()=>task}));
mock.module("@googleapis/drive",()=>({drive:()=>files}));
mock.module("@googleapis/chat",()=>({chat:()=>spaces}));

process.env.GOOGLE_FIXTURE=server.url.origin;
await import("./google-oauth-preload");

async function rust(id:string,credentials:any,mode?:string){
  const fixture=mode?"token_fixture":"validation_fixture";
  const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","google::comparison::"+fixture,"--ignored","--nocapture"],{
    env:{...process.env,GOOGLE_STATUS:JSON.stringify(mode?[id,credentials,mode]:[id,credentials]),
      AGENTIO_GOOGLE_CLIENT_ID:"fixture",AGENTIO_GOOGLE_CLIENT_SECRET:"test-secret",GOOGLE_FIXTURE:server.url.origin},
    stdin:Buffer.from("demo\n"),stderr:"pipe",stdout:"pipe",timeout:10000
  });
  const out=await new Response(child.stdout).text();
  const err=await new Response(child.stderr).text();
  assert.equal(await child.exited,0,err);
  if(mode==="signin"){
    const url=new URL(err.match(/https:\/\/accounts.google.com\/[^\s]+/)![0]);
    assert.equal(url.searchParams.get("scope"),referenceScope);
    assert.equal(url.searchParams.get("prompt"),"consent");
    assert.equal(url.searchParams.get("access_type"),"offline");
    assert(url.searchParams.has("state"));
  }
  return JSON.parse(out.match(/^RESULT (.*)$/m)![1]);
}
let count=0,tokenCases=0;
async function compareTokens(plugin:any,snake:boolean){
  const lifecycle=plugin.credentialLifecycle;
  const expiry=snake?"expiry_date":"expiryDate";
  const old={email:"old@example.org",custom:123,scope:"original",
    ...(plugin.id==="gchat"?{type:"oauth"}:{}),
    ...(plugin.id==="gdrive"?{accessLevel:"full"}:{}),
    ...(snake?{access_token:"old",refresh_token:"original-refresh",token_type:"Old"}
      :{accessToken:"old",refreshToken:"original-refresh",tokenType:"Old"})};
  // Exercise the same lifecycle wrapper the CLI and hub use, including
  // failures which must leave the stored grant unchanged.
  const other=snake?{refreshToken:"wrong",expiryDate:1}:{refresh_token:"wrong",expiry_date:1};
  const fresh={access_token:"fresh"};
  const failed={...old,[expiry]:1};
  for(const [mode,credentials,code,response] of [
    ["forced",{...failed,[snake?"refresh_token":"refreshToken"]:123},200,{...fresh,refresh_token:"ignored"}],
    ["forced",{...failed,[snake?"refresh_token":"refreshToken"]:false},200,fresh],
    ["local",old,200,fresh],
    ["local",{...old,[expiry]:null},200,fresh],
    ["local",{...old,[expiry]:"1"},200,fresh],
    ["local",{...old,[expiry]:0.25},200,fresh],
    ["local",{...old,[expiry]:"invalid"},200,fresh],
    ["forced",other,200,fresh],
    ["hub",{...old,...other,[expiry]:1},200,fresh],
    ["forced",failed,200,{access_token:null}],
    ["local",failed,400,{error:"invalid_grant",error_description:"Rejected grant"}],
    ["hub",failed,401,{error:"invalid_client"}],
    ["forced",failed,403,{error:{message:"Access denied"}}],
    ["forced",failed,400,{reason:"bad request"}],
  ] as const){
    stored=credentials;tokenStatus=code;body=response;
    let expected:any=null;
    try{
      const result=await getFreshCredentials(plugin.id,"demo",{bufferMs:mode==="hub"?600000:300000,force:mode==="forced"});
      if(result.refreshed)expected=result.credentials;
      assert.equal(code,200);
    }catch(e:any){
      assert.equal(e.code,"TOKEN_EXPIRED");
      assert.deepEqual(stored,credentials);
      expected={code:e.code,detail:e.message+"\nSuggestion: "+e.suggestion};
    }
    const requests=calls.splice(0);
    const actual=await rust(plugin.id,credentials,mode);
    assert.deepEqual(calls.splice(0),requests,plugin.id+" "+mode+" requests");
    assert.deepEqual(actual,JSON.parse(JSON.stringify(expected)),plugin.id+" "+mode+" "+code);
    tokenCases++;
  }
  async function signIn(credentials:any){
    try{
      return await plugin.profile.reauthenticate(credentials,"demo",{
        log(){},oauth:async(options)=>{
          const redirectUri="http://localhost";
          referenceScope=new URL(options.authorizationUrl(redirectUri)).searchParams.get("scope")!;
          return {code:"demo",redirectUri};
        }
      });
    }catch(e){
      if(tokenStatus!==200){
        assert.equal(e.response.status,tokenStatus);
        return {code:"UNKNOWN_ERROR",detail:e.message};
      }
      if(!e.code||accountStatus===200)throw e;
      return {code:e.code,detail:e.message+"\nSuggestion: "+e.suggestion};
    }
  }
  for(const [code,response] of [
    [400,{error:"invalid_grant",error_description:"Code already used"}],
    [401,{error:"invalid_client"}],
    [403,{error:{message:"Access denied"}}],
    [400,{reason:"bad request"}],
  ] as const){
    tokenStatus=code;body=response;
    const expected=await signIn(old);
    const requests=calls.splice(0);
    assert.equal(requests.length,1);
    const actual=await rust(plugin.id,old,"signin");
    assert.deepEqual(calls.splice(0),requests);
    assert.deepEqual(actual,expected,plugin.id+" sign-in "+code);
    tokenCases++;
  }
  if(plugin.id==="gmail"){
    tokenStatus=400;
    for(const [reason,expected] of [
      ["Reflected demo and test-secret","Reflected [redacted] and [redacted]"],
      ["Multiline\nmessage","Request failed with status code 400"]
    ]){
      body={error:{message:reason}};
      const actual=await rust(plugin.id,old,"signin");
      assert.deepEqual(actual,{code:"UNKNOWN_ERROR",detail:expected});
      assert.equal(calls.splice(0).length,1);
    }
  }
  tokenStatus=200;
  for(const [mode,seconds,tokens,accessLevel] of [
    ["forced",1,{access_token:"wide",expires_in:3600,scope:"new",token_type:"Bearer"}],
    ["signin",1,{access_token:"wide",refresh_token:"replacement",scope:"new",expires_in:900}],
    ["forced",1,{access_token:"metadata",expires_in:3600,scope:"new",token_type:"Bearer"}],
    ["signin",1,{access_token:"metadata",refresh_token:"replacement",scope:"new",expires_in:900}],
    ["local",1,{access_token:"fresh",expires_in:3600,scope:"new",token_type:"Bearer"}],
    // The SDK retains the provider's JSON types. Only a request header
    // or a form field converts a value to its string representation.
    ["signin",1,{access_token:"fresh",refresh_token:321}],
    ["signin",1,{access_token:123,refresh_token:["replacement"]}],
    ["signin",1,{access_token:["token","second"],refresh_token:false}],
    ["signin",1,{access_token:0,refresh_token:0}],
    ["forced",1,{access_token:123,refresh_token:"ignored"}],
    ["forced",1,{access_token:["fresh"],expires_in:3600}],
    ["forced",1,{access_token:false}],
    ["forced",1,{access_token:"typed",scope:["read","write"],token_type:42}],
    ["signin",1,{access_token:"typed",scope:["read"],token_type:["Bearer"]}],
    ["forced",1,{access_token:"brief",expires_in:30.5}],
    ["forced",1,{access_token:"immediate",expires_in:"0"}],
    ["forced",1,{access_token:"absolute",expiry_date:1750000000000}],
    ["forced",1,{access_token:"no-expiry",expires_in:0}],
    ["local",480,{access_token:"unused"}],
    ["hub",480,{access_token:"fresh",expires_in:"7200"}],
    ["forced",3600,{access_token:"fresh",refresh_token:"ignored",scope:""}],
    ...(plugin.id==="gdrive"?["readonly","legacy","",false,42].map(accessLevel=>
      ["signin",1,{access_token:"drive-account"},accessLevel] as const):[]),
    ["signin",1,{access_token:"new-account"}],
    ["signin",1,{access_token:"redirected"}],
    ["signin",1,{access_token:"prefixed"}],
    ["forced",1,{access_token:"redirected"}],
    ["forced",1,{access_token:"prefixed"}],
    ["signin",1,{access_token:"brief",expires_in:"30.25"}],
    ["signin",1,{access_token:"missing-email"}],
    ["signin",1,{access_token:"denied"}],
    ["signin",1,{access_token:"other",refresh_token:"replacement",scope:"new",expires_in:900}],
  ] as const){
    const start=Date.now();
    const credentials={...old,[expiry]:start+seconds*1000};
    if(tokens.access_token==="drive-account")credentials.accessLevel=accessLevel;
    body=tokens;
    let expected=null;
    if(mode==="signin"){
      accountStatus=tokens.access_token==="missing-email"?0:tokens.access_token==="denied"?403:200;
      expected=await signIn(credentials);
    }else if(lifecycle.applies(credentials)&&(mode==="forced"||lifecycle.isStale(credentials,start,mode==="hub"?600000:300000))){
      expected=await lifecycle.refresh(credentials);
    }
    const requests=calls.splice(0);
    assert.equal(requests.length,(mode==="signin"?2:expected?1:0)*(tokens.access_token==="redirected"?2:1));
    const actual=await rust(plugin.id,credentials,mode);
    assert.deepEqual(calls.splice(0),requests);
    if(expected?.[expiry]){
      assert(Math.abs(actual[expiry]-expected[expiry])<=Date.now()-start+10);
      actual[expiry]=expected[expiry];
    }
    assert.deepEqual(actual,JSON.parse(JSON.stringify(expected)));
    tokenCases++;
  }
}
try{
  for(const id of ["gmail","gcal","gtasks","gchat","gdrive","gdocs","gsheets","gslides","gscript"]){
    const plugin=(await import("../../src/plugins/registry")).findServicePlugin(id)!;
    const snake=["gmail","gcal","gtasks"].includes(id);
    await compareTokens(plugin,snake);
    for(const [code,data,email="demo@example.org"] of [
      [200,{emailAddress:"mail@example.org",id:"calendar@example.org"}],
      [200,{emailAddress:"",id:""},""],
      [200,{},null],
      [200,{emailAddress:42,id:42},42],
      [200,{},false],
      [200,{},["demo"]],
      [401,{error:{message:"invalid_grant: sign-in expired"}}],
      [400,{error:{message:"Token has been expired or revoked."}}],
      [403,{error:{message:"Insufficient permission"}}],
      [429,{error:{message:"Rate limit exceeded"}}],
      [404,{error:{message:"Resource not found"}}],
      [503,{error:{errors:[{message:"first"},{message:"second"}]}}],
      [401,{error:"invalid_grant"}],
      [400,"Request rejected"],
      [500,{}],
      ...(id==="gchat"?[[200,{},"webhook"]]:[])
    ] as const){
      const credentials=email==="webhook"?{type:"webhook"}:{email,type:"oauth",
        ...(snake?{access_token:token}:{accessToken:token})};
      status=code;body=data;
      const result=await plugin.profile.createClient(credentials).validate();
      const reference=calls.splice(0);
      assert.equal(reference.length,email==="webhook"?0:(code===429 || code>=500)?4:1,id+" "+JSON.stringify(result));
      assert.equal(result.valid,status===200);
      const retry=!result.valid&&!result.error.includes("re-authenticate");
      const actual=await rust(id,credentials);
      assert.deepEqual({actual,calls:calls.splice(0)},{actual:{result,retry},calls:reference});
      count++;
    }
  }
  body={access_token:"foreign"};
  const blocked=await rust("gdrive",{refreshToken:"synthetic-refresh"},"forced");
  assert.equal(blocked.code,"TOKEN_EXPIRED");
  assert.equal(foreignRequests,0,"OAuth form must never reach a different origin");
  tokenStatus=400;
  body={error:{message:"Denied for synthetic-refresh and test-secret"}};
  const rejected=await rust("gdrive",{refreshToken:"synthetic-refresh"},"forced");
  assert.equal(rejected.code,"TOKEN_EXPIRED");
  assert.match(rejected.detail,/Denied for \[redacted\] and \[redacted\]/);
  assert(!rejected.detail.includes("synthetic-refresh")&&!rejected.detail.includes("test-secret"));
  status=403;
  body={error:{message:"Denied for synthetic-refresh"}};
  const sanitized=await rust("gdrive",{accessToken:token,refreshToken:"synthetic-refresh",expiryDate:Date.now()+3600000});
  assert.equal(sanitized.result.error,"Denied for [redacted]");
  body={error:{message:"Denied for 67890"}};
  const numeric=await rust("gmail",{access_token:token,refresh_token:67890,expiry_date:Date.now()+3600000});
  assert.equal(numeric.result.error,"Denied for [redacted]");
  body={error:{message:"Denied for "+token}};
  assert.equal((await rust("gmail",{access_token:token})).result.error,"Service returned HTTP 403");
  console.log(tokenCases+" Google refresh and reauthentication comparisons passed");
  console.log(count+" Google validation, request and retry comparisons passed, plus token redaction checks");
}finally{foreign.stop(true);server.stop(true);rmSync(home,{recursive:true,force:true})}
