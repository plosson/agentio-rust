import {https,listener,providerCli} from "./provider-https";
import catalog from "../catalog.json";
import {metadataResponse} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {mock} from "bun:test";
import {CliError} from "../../src/utils/errors";
import {strict as assert} from "node:assert";
import {withDashboard} from "./with-dashboard";
import {decryptVault,encryptVault} from "../../src/vault/crypto";
import {existsSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs";
import {createSetupContext} from "../../src/plugins/host-context";
assert(existsSync("/.dockerenv"));

const app={clientId:"demo-id",clientSecret:"demo-secret"};
mock.module("../../src/config/credentials",()=>({JIRA_OAUTH_CONFIG:app,ATLASSIAN_OAUTH_CONFIG:app}));
const {jiraProfileAdd}=await import("../../src/plugins/jira/commands");
const {confluenceProfileAdd}=await import("../../src/plugins/confluence/commands");
const {jiraCredentialLifecycle,reauthenticateJira}=await import("../../src/plugins/jira/lifecycle");
const {confluenceCredentialLifecycle,reauthenticateConfluence}=await import("../../src/plugins/confluence/lifecycle");
const {JiraClient}=await import("../../src/plugins/jira/client");
const {ConfluenceClient}=await import("../../src/plugins/confluence/client");

let mode="",count=0;
const sites=[{name:"Team",url:"https://team.example.org",id:"a"},{name:"Second",url:"https://second.example.org",id:"b"}];
const calls:any[]=[];
const server=Bun.serve({...listener,async fetch(req){
  const u=new URL(req.url);
  if(https)assert.equal(u.hostname,u.pathname==="/oauth/token"?"auth.atlassian.com":"api.atlassian.com");
  const grant=["POST","PUT"].includes(req.method)?await req.json():null;
  if(https&&u.pathname==="/oauth/token"){
    assert(grant?.client_id===app.clientId&&grant.client_secret===app.clientSecret,"Missing synthetic OAuth app");
  }
  calls.push([req.method,u.pathname+u.search,req.headers.get("authorization"),grant,req.headers.get("accept"),req.headers.get("content-type")]);
  if(mode==="commands")return provider(u,req.method);
  if(mode.startsWith("move")&&!u.pathname.startsWith("/moved/"))return new Response(null,{status:307,headers:{location:"/moved"+u.pathname+u.search}});
  if(mode==="bom-error")return new Response("\ufeffdenied",{status:403});
  if(mode.startsWith("no-body:")&&(!grant||!mode.endsWith(":sites")))return new Response(null,{status:Number(mode.split(":")[1])});
  if(mode==="empty-body")return new Response("");
  if(mode==="bad-json")return new Response("not JSON");
  if(mode==="bom")return new Response("\ufeff"+JSON.stringify(grant?
    {access_token:"new-access",refresh_token:"new-refresh",expires_in:3600}:
    u.pathname.endsWith("/myself")?{displayName:"User"}:sites.slice(0,1)));
  if(grant){
    if(mode==="wide-grant")return Response.json({metadata:"x".repeat(4*1024*1024),access_token:"new-access",refresh_token:"new-refresh",expires_in:3600});
    if(mode==="reflected-token")return new Response(grant.refresh_token.value,{status:400});
    if(mode==="issued-error")return Response.json({error:"failed",nested:{access_token:"private-issued"}},{status:400});
    if(mode==="extra-token-data")return metadataResponse({access_token:"new-access",refresh_token:"new-refresh",expires_in:3600,extra:"@extra@"});
    if(mode==="nested")return Response.json({access_token:"new-access",refresh_token:"new-refresh",expires_in:3600,extra:JSON.parse("[".repeat(200)+"0"+"]".repeat(200))});
    if(mode==="null-token")return Response.json(null);
    if(mode==="null-refresh"||mode==="empty-refresh")return Response.json({access_token:"new-access",refresh_token:mode==="null-refresh"?null:"",expires_in:3600});
    if(mode==="reject")return new Response("denied",{status:400});
    return Response.json({access_token:"new-access",refresh_token:mode==="retain"?undefined:"new-refresh",expires_in:mode==="short"?75.25:mode==="string"?"7200":mode==="omitted"?undefined:3600});
  }
  if(u.pathname.endsWith("/accessible-resources")){
    if(mode==="wide-sites"||mode==="truncated-sites"){
      const body=JSON.stringify([{...sites[0],metadata:"x".repeat(4*1024*1024)}]);
      return new Response(mode==="wide-sites"?body:body.slice(0,-1));
    }
    if(mode==="invalid-label")return Response.json([sites[0],{...sites[1],name:["team",{toString:null}]}]);
    if(mode==="unused-label")return Response.json([{...sites[0],name:{toString:null}}]);
    if(mode==="invalid-url")return Response.json([{...sites[0],url:{toString:null}}]);
    if(mode==="switch")return Response.json([sites[1]]);
    if(mode==="numeric-site")return Response.json([sites[0],{...sites[1],id:42}]);
    if(mode==="extra-sites")return metadataResponse([{...sites[0],metadata:"@extra@"}]);
    if(mode==="international")return Response.json([{id:"c",url:"https://Bücher.example.org:8443/wiki"}]);
    if(mode==="slow")await Bun.sleep(850);
    if(mode==="null-list")return Response.json(null);
    if(mode==="object-list")return Response.json({sites});
    if(mode==="null-entry")return Response.json([null]);
    if(mode==="null-choice")return Response.json([sites[0],null]);
    if(mode==="missing-url")return Response.json([{id:"b"}]);
    if(mode==="null-url")return Response.json([{id:"b",url:null}]);
    if(mode==="bad-url")return Response.json([{id:"b",url:"not a URL"}]);
    if(mode==="forbidden")return new Response("denied",{status:403});
    if(mode==="none")return Response.json([]);
    return Response.json(mode==="multiple"||mode==="tty"?sites:sites.slice(0,1));
  }
  if(u.pathname.endsWith("/project/search"))return Response.json({values:[{id:"1",key:"TEAM",name:"Team"}],isLast:true});
  if(u.pathname.endsWith("/spaces"))return Response.json({results:[{id:"2",key:"TEAM",name:"Team",type:"global"}]});
  if(u.pathname.endsWith("/myself")){
    if(mode.startsWith("site-"))return Response.json({});
    if(mode==="wide-user")return Response.json({metadata:"x".repeat(4*1024*1024),displayName:"User"});
    if(mode==="numeric-user")return Response.json({displayName:42});
    if(mode==="null-user")return Response.json(null);
    if(mode.endsWith("fallback")||Number(mode))return new Response("no access",{status:403});
    return Response.json(mode==="site"?{}:{displayName:mode==="email"?null:"Demo User",emailAddress:"demo@example.org"});
  }
  return new Response(null,{status:Number(mode)||204});
}});
const broken=await interruptedProvider(async req=>{
  const u=new URL(req.url);
  const grant=req.method==="POST"?await req.json():null;
  calls.push([req.method,u.pathname+u.search,req.headers.get("authorization"),grant,req.headers.get("accept"),req.headers.get("content-type")]);
  const data=grant?{access_token:"new-access",refresh_token:"new-refresh",expires_in:3600}:sites;
  if(grant&&mode.endsWith(":sites"))return {status:200,data,complete:true};
  const status=Number(mode.split(":")[1]);
  return {status,data:status===200?data:{error:"denied"},chunked:mode.includes(":chunked")};
});
const origin=()=>mode.startsWith("cut:")?broken.origin:server.url.origin;
const originalFetch=globalThis.fetch;
if(!https)globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  assert.equal(u.origin,u.pathname==="/oauth/token"?"https://auth.atlassian.com":"https://api.atlassian.com");
  return originalFetch(origin()+u.pathname+u.search,init);
}) as typeof fetch;

function authorization(url:string){
  const u=new URL(url);
  assert(u.searchParams.get("state"));
  u.searchParams.delete("state");
  u.searchParams.sort();
  return [u.origin+u.pathname,Object.fromEntries(u.searchParams)];
}
async function chooseSite(child:Bun.Subprocess<"pipe","pipe","pipe">,index:number){
  let out="",step=0;
  try{
    for await(const part of child.stdout.pipeThrough(new TextDecoderStream())){
      out+=part;
      if(step===0&&out.includes("Redirect URL (or code):")){
        step++;
        await Bun.sleep(75);
        // An extra pasted Enter must not select the default site.
        child.stdin.write("fixture-code\r\r");
        await child.stdin.flush();
      }
      if(step===1&&out.includes("Second (https://second.example.org)")){
        step++;
        await Bun.sleep(75);
        child.stdin.write(index===1?"\x1b[B\r":"\r");
        await child.stdin.flush();
      }
    }
    assert.equal(step,2,out.slice(-350));
    return out;
  }finally{if(step!==2)child.kill()}
}
async function check(svc:string,op:string,scenario=""){
  mode=scenario;
  const tty=mode==="tty";
  const jira=svc==="jira";
  const lifecycle=jira?jiraCredentialLifecycle:confluenceCredentialLifecycle;
  const now=Date.now();
  const refreshToken=mode==="absent"?undefined:mode==="reflected-token"?{value:"private-field"}:
    mode==="numeric-token"?123:mode==="empty-token"?false:"old-refresh";
  const c={accessToken:"old-access",refreshToken,
    cloudId:"a",siteUrl:sites[0].url,other:"keep",expiryDate:mode==="unset"?undefined:now+(mode==="expired"?-1:450000)};
  if(mode==="site-absent"){delete c.siteUrl;delete c.cloudId}
  if(mode==="site-empty")c.siteUrl="";
  if(mode==="site-null"){c.siteUrl=null;c.cloudId=null}
  if(mode==="string-expiry")c.expiryDate=String(now+450000);
  if(mode==="fractional-expiry")c.expiryDate=now-0.25;
  if(mode==="null-expiry")c.expiryDate=null;
  if(mode==="invalid-expiry")c.expiryDate="invalid";
  let expected:any,url="",suggestion="",info="";
  try{
    if(op==="setup"||op==="renew"){
      const context=createSetupContext({noBrowser:true});
      context.oauth=async options=>{
        assert.equal(options.serviceName,"Atlassian");
        const redirectUri="http://localhost:"+options.port+"/callback";
        url=options.authorizationUrl(redirectUri);
        return {code:"fixture-code",redirectUri};
      };
      if(tty)context.ask=async spec=>spec.choices![1].value;
      context.log=()=>{};
      if(op==="renew"){
        expected=await (jira?reauthenticateJira:reauthenticateConfluence)(c,"demo",context);
      }else{
        const setup=await (jira?jiraProfileAdd:confluenceProfileAdd)({},context);
        expected=setup.credentials;
        suggestion=setup.suggestedProfileName;
        info=setup.info!;
      }
    }else if(op==="validate"){
      expected=await (jira?new JiraClient(c):new ConfluenceClient(c)).validate();
    }else{
      const due=op==="forced"||lifecycle.isStale(c,now,op==="hub"?600000:300000);
      expected=due&&lifecycle.applies(c)?await lifecycle.refresh(c):null;
    }
    if(expected?.expiryDate)expected.expiryDate=Math.round((expected.expiryDate-Date.now())/1000);
    if(Number.isNaN(expected?.expiryDate))expected.expiryDate=null;
  }catch(e){
    expected={error:e instanceof CliError?e.code:"UNKNOWN_ERROR",detail:e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")};
  }
  if(mode.startsWith("cut:")&&op!=="validate"){
    assert.match(expected.detail,/ECONNRESET/);
    assert.equal(calls.length,mode.endsWith(":sites")?2:1);
  }
  const reference=calls.splice(0);
  const args=[process.env.RUST_TEST_BIN!,"--exact","atlassian::comparison::fixture","--ignored","--nocapture"];
  const child=Bun.spawn(tty?["script","-qec",args.join(" "),"/dev/null"]:args,{
    env:{...process.env,AGENTIO_ATLASSIAN_CLIENT_ID:app.clientId,AGENTIO_ATLASSIAN_CLIENT_SECRET:app.clientSecret,
      ATL_INPUT:JSON.stringify(c),ATL_SERVICE:svc,ATL_OP:op,ATL_BASE:origin()},
    stdin:tty?"pipe":op==="setup"||op==="renew"?Buffer.from("fixture-code\n"):"ignore",
    stdout:"pipe",stderr:"pipe",timeout:10000
  });
  const [code,out,err]=await Promise.all([child.exited,tty?chooseSite(child,1):new Response(child.stdout).text(),new Response(child.stderr).text()]);
  assert.equal(code,0,err+out);
  const result=out.match(/RESULT ([^\r\n]+)/);
  assert(result,err+out);
  if(mode==="reflected-token"){
    assert.match(expected.detail,/private-field/);
    assert.doesNotMatch(out+err,/private-field/);
    expected.detail=expected.detail.replace("private-field","[redacted]");
  }
  if(mode==="issued-error"){
    assert.match(expected.detail,/private-issued/);
    assert.doesNotMatch(out+err,/private-issued/);
    expected.detail=expected.detail.replace(/\{.*\}$/,"[redacted]");
  }
  assert.deepEqual(JSON.parse(result[1]),JSON.parse(JSON.stringify(expected)));
  assert.deepEqual(calls.splice(0),reference);
  if(op==="setup"){
    const transcript=tty?out:err;
    assert(transcript.includes("Open this URL in a browser on any machine to authorize Atlassian:"));
    assert.deepEqual(authorization(transcript.match(/https:\/\/auth\.atlassian\.com\/authorize\?\S+/)![0]),authorization(url));
    if(!expected.error){
      assert(out.includes('Profile "'+suggestion+'" configured!'));
      assert(transcript.includes("Authorized for site: "+expected.siteUrl));
      assert(out.includes(info));
    }
  }
  count++;
}
async function compareLifecycle(){
for(const svc of ["jira","confluence"]){
  for(const mode of ["","short","string","omitted","none","multiple","reject","forbidden","tty"])await check(svc,"setup",mode);
  for(const mode of ["","retain","reject","none","multiple"])await check(svc,"renew",mode);
  for(const op of ["local","hub","forced"])for(const mode of ["","numeric-token","empty-token","short","string","omitted","absent","unset","expired","retain","reject","string-expiry","fractional-expiry","null-expiry","invalid-expiry"])await check(svc,op,mode);
  for(const mode of ["","401","403","404","429","500","site-absent","site-empty","site-null"])await check(svc,"validate",mode);
}
for(const service of ["jira","confluence"])for(const op of ["setup","forced","validate"]){
  for(const mode of ["move","bom","bom-error","bad-json","empty-body"])await check(service,op,mode);
}
for(const mode of ["fallback","move-fallback","email","site","wide-user","numeric-user","null-user"])await check("jira","validate",mode);
for(const svc of ["jira","confluence"])for(const op of ["setup","renew","forced"]){
  const cases=["wide-grant","issued-error","extra-token-data","nested","null-token","null-refresh","empty-refresh"];
  if(op!=="forced")cases.push("wide-sites","unused-label","invalid-label","invalid-url","extra-sites","international","slow","null-list","object-list","null-entry","null-choice","missing-url","null-url","bad-url");
  if(op==="renew")cases.push("tty");
  if(op==="forced")cases.push("reflected-token");
  for(const scenario of cases)await check(svc,op,scenario);
}
for(const service of ["jira","confluence"])for(const mode of ["cut:200","cut:403","cut:200:chunked"]){
  for(const op of ["setup","renew","forced","validate"])await check(service,op,mode);
  for(const op of ["setup","renew"])await check(service,op,mode+":sites");
}
for(const service of ["jira","confluence"])for(const mode of ["no-body:204","no-body:205"]){
  for(const op of ["setup","renew","forced","validate"])await check(service,op,mode);
  for(const op of ["setup","renew"])await check(service,op,mode+":sites");
}
}
if(!https)await compareLifecycle();
// Each command runs in a fresh process against the same encrypted vault.
const home=mkdtempSync("/tmp/atlassian-signin-"),phrase="temporary Atlassian fixture passphrase";
const env={...process.env,HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:phrase,AGENTIO_TOKEN:"",
  AGENTIO_ATLASSIAN_CLIENT_ID:app.clientId,AGENTIO_ATLASSIAN_CLIENT_SECRET:app.clientSecret,
  AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test",ATL_PORT:String(server.port)};
try{
  assert.equal(Bun.spawnSync(["./target/release/agentio","vault","init","--no-migrate"],{env}).exitCode,0);
  const vault=readFileSync(home+"/vault.path","utf8").trim(),empty=readFileSync(vault,"utf8");
  function cli(native:boolean,args:string[]){
    if(https&&!native)return ["bun","--preload","./tests/atlassian-test-app.ts","../src/index.ts",...args];
    return providerCli(native,args,"atlassian::comparison::signin_cli","atlassian-signin");
  }
  async function workflow(service:string,native:boolean){
    writeFileSync(vault,empty);
    async function run(scenario:string,args:string[]){
      mode=scenario;
      calls.length=0;
      const cmd=cli(native,args);
      const child=Bun.spawn(cmd,{env:{...env,ATL_ARGS:JSON.stringify(args)},stdout:"pipe",stderr:"pipe",
        stdin:Buffer.from("fixture-code\n"),timeout:10000});
      const [status,stdout,stderr]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      const out=native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout;
      const link=stderr.match(/https:\/\/auth\.atlassian\.com\/authorize\?\S+/)?.[0];
      if(scenario!=="saved")assert(link,stderr);
      const err=link?stderr.replace(link,JSON.stringify(authorization(link))):stderr;
      assert.equal(status===0,scenario!=="reject"&&scenario!=="truncated-sites"&&!scenario.startsWith("invalid-"),err);
      if(scenario.startsWith("invalid-"))assert.match(err,/No default value/);
      assert(!["new-access","new-refresh","demo-secret","fixture-code"].some(s=>(out+err).includes(s)));
      return {out,err,status,requests:calls.splice(0)};
    }
    async function stored(site:typeof sites[number]){
      const data=JSON.parse(await decryptVault(readFileSync(vault,"utf8"),phrase));
      const profiles=data.config.profiles[service];
      assert.equal(profiles.length,1);
      assert.equal(profiles[0].readOnly,true);
      const grant=data.credentials[service][profiles[0].name];
      assert.equal(grant.accessToken,"new-access");
      assert.equal(grant.refreshToken,"new-refresh");
      assert.equal(grant.cloudId,site.id);
      assert.equal(grant.siteUrl,site.url);
      assert(Math.abs(grant.expiryDate-Date.now()-3600000)<15000);
      delete grant.expiryDate;
      return {profiles,grant};
    }
    const add=await run("wide-sites",[service,"profile","add","--read-only"]);
    const first=await stored(sites[0]);
    const id=first.profiles[0].name;
    const renew=["profile","reauth",service,id,"--no-browser"];
    const before=readFileSync(vault,"utf8");
    const rejected=[];
    for(const failure of ["reject","invalid-url","invalid-label"]){
      rejected.push(await run(failure,renew));
      assert.equal(readFileSync(vault,"utf8"),before);
    }
    if(native){
      await run("truncated-sites",renew);
      assert.equal(readFileSync(vault,"utf8"),before);
    }
    async function list(site:string){
      const result=await run("saved",[service,service==="jira"?"projects":"spaces","--profile",id]);
      assert.match(result.out,/Team/);
      assert(result.requests.some(([,path,auth])=>path.startsWith("/ex/"+service+"/"+site+"/")&&auth==="Bearer new-access"));
      return result;
    }
    const original=await list("a");
    const switched=await run("switch",renew);
    const second=await stored(sites[1]);
    assert.deepEqual(second.profiles,first.profiles);
    const current=await list("b");
    // Run both real CLI prompts and read the chosen site back from disk.
    writeFileSync(vault,empty);
    const interactive=[];
    // A malformed second site must not become the default when renewing.
    // Selecting it explicitly fails before replacing the stored grant.
    for(const [scenario,index] of [["tty",1],["numeric-site",1],["numeric-site",0],["tty",0]] as const){
      mode=scenario;
      calls.length=0;
      const previous=readFileSync(vault,"utf8");
      const args=scenario==="tty"&&index===1?[service,"profile","add","--profile","demo","--read-only"]:
        ["profile","reauth",service,"demo","--no-browser"];
      const cmd=cli(native,args);
      const child=Bun.spawn(["script","-qec",cmd.join(" "),"/dev/null"],{
        env:{...env,ATL_ARGS:JSON.stringify(args),TERM:"xterm"},stdin:"pipe",stdout:"pipe",stderr:"pipe",timeout:10000});
      const transcript=await chooseSite(child,index);
      if(scenario==="numeric-site"&&index===1){
        assert.equal(await child.exited,1,transcript.slice(-350));
        const error=transcript.match(/Error: [^\r\n]+/)?.[0];
        assert(error?.includes("answer.trim"));
        assert.equal(readFileSync(vault,"utf8"),previous);
        interactive.push({error,requests:calls.splice(0)});
        continue;
      }
      assert.equal(await child.exited,0,transcript.slice(-350));
      interactive.push({saved:await stored(sites[index]),requests:calls.splice(0)});
    }
    return {add,first,rejected,original,switched,second,current,interactive};
  }
  for(const service of ["jira","confluence"]){
    const expected=await workflow(service,false);
    assert.deepEqual(await workflow(service,true),expected);
    count+=11;
  }
  // Subprocesses use the preload above. The parent now talks to a real hub.
  globalThis.fetch=originalFetch;
  await compareHubs();
}finally{rmSync(home,{recursive:true,force:true})}
broken.stop();
server.stop(true);
console.log("Matched "+count+" Jira and Confluence setup, validation and token refresh cases");

function provider(url:URL,method:string){
  const user={accountId:"acct:1",displayName:"Éloïse",active:true};
  const inactive={accountId:"acct:2",displayName:null,active:null};
  const issue={id:"100",key:"TEAM-1",fields:{summary:"Release",status:{name:"Open",statusCategory:{key:"new"}},
    project:{key:"TEAM"},issuetype:{name:"Task"},assignee:user,reporter:inactive,
    updated:null,parent:{key:"TEAM-0",fields:{summary:null}},resolutiondate:null}};
  const space={id:"42",key:"TEAM",name:"Team",type:"global"};
  const page={id:"77",spaceId:"42",title:"Release",status:"current",version:{number:method==="PUT"?7:6},
    body:{storage:{value:"<p>Notes</p> <BR /> <p>Details</p>"}},_links:{webui:"/spaces/TEAM/pages/77"}};
  const path=url.pathname.replace(/^\/ex\/jira\/a\/rest\/api\/3|^\/ex\/confluence\/a\/wiki\/api\/v2/,"");
  switch(path){
    case "/project/search":return Response.json({values:[space],isLast:true});
    case "/search/jql":return Response.json({issues:[issue],isLast:true});
    case "/user":return Response.json(user);
    case "/user/search":return Response.json([user,inactive]);
    case "/issue/TEAM-1":return Response.json(issue);
    case "/issue/TEAM-1/changelog":return Response.json({values:[
      {id:"previous",created:null,author:inactive,items:[{field:"Status",fromString:"Open",toString:"Done"}]}
    ],isLast:true});
    case "/issue/TEAM-1/comment":return Response.json(method==="POST"?{id:"9"}:{comments:[],total:0});
    case "/issue/TEAM-1/transitions":return method==="POST"?new Response(null,{status:204}):
      Response.json({transitions:[{id:"12",name:"Close",to:{id:"3",name:"Done",statusCategory:{key:"done",name:"Done"}}}]});
    case "/spaces":return Response.json({results:[space]});
    case "/spaces/42":return Response.json(space);
    case "/spaces/42/pages":return Response.json({results:[page]});
    case "/pages":
    case "/pages/77":
      if(method==="GET")return new Response(JSON.stringify(page).replace('"number":6','"number":6e0'),
        {headers:{"Content-Type":"application/json"}});
      return Response.json(page);
    case "/pages/77/footer-comments":return Response.json({results:[page]});
    case "/footer-comments":return Response.json({id:"9"});
    case "/ex/confluence/a/wiki/rest/api/search":return Response.json({results:[{content:{...page,type:"page",space}}]});
    default:return new Response("Unexpected fixture path "+path,{status:404});
  }
}

// Exercise the stored grant through the next client command, including after
// a rejected sign-in. Only the OAuth and Atlassian API endpoints are mocked.
async function compareHubs(){
  const operations=[
    ["jira","projects"],["jira","search","--limit","1","--json"],
    ["jira","users","get","acct:1"],["jira","users","search","Éloïse"],
    ["jira","get","TEAM-1","--comments","--changelog","--json"],
    ["jira","transitions","TEAM-1"],["jira","transition","TEAM-1","12"],
    ["jira","comment","TEAM-1","First\nsecond"],
    ["confluence","spaces"],["confluence","pages","--space","TEAM"],
    ["confluence","get","77"],["confluence","comments","77"],
    ["confluence","search","--text","release & notes"],
    ["confluence","create","--space","TEAM","--title","Release","--content","<Notes>"],
    ["confluence","update","77","--content","Updated"],["confluence","comment","77","Looks good"]
  ];
  const names=catalog.docs.commands.filter(c=>c.group==="service"&&/^agentio (jira|confluence) /.test(c.command))
    .map(c=>c.command);
  assert.deepEqual(operations.map(args=>names.find(n=>("agentio "+args.join(" ")+" ").startsWith(n+" "))).sort(),names.sort());
  const bun=["bun","../src/index.ts"],rust=["./target/release/agentio"];
  const services=["jira","confluence"];
  const profiles=Object.fromEntries(services.map(id=>[id,[{name:"demo",readOnly:true,description:"Owner settings"},{name:"writer",readOnly:false}]]));
  const credentials=Object.fromEntries(services.map(id=>[id,{demo:{cloudId:"a",siteUrl:sites[0].url,
    accessToken:"old-access",refreshToken:"old-refresh",expiryDate:1,other:"keep"},
    writer:{cloudId:"a",siteUrl:sites[0].url,accessToken:"write-access",expiryDate:Date.now()+3600000}}]));
  const seed=await encryptVault(JSON.stringify({version:1,config:{profiles},credentials}),phrase);
  async function exercise(daemon:string[],native:boolean){
    const dir=mkdtempSync(home+"/hub-"),file=dir+"/vault.enc";
    const owner={...env,HOME:dir,AGENTIO_HOME:dir};
    writeFileSync(file,seed,{mode:0o600});
    writeFileSync(dir+"/vault.path",file);
    return withDashboard(daemon,async(base,cookie)=>{
      const url=new URL(base).origin;
      const key=Bun.spawnSync([...daemon,"key","create","fixture","--url",url,"--can-manage-profiles",
        "--profiles","jira/demo,confluence/demo,jira/writer,confluence/writer","--requests-per-minute","unlimited"],{env:owner,stdin:"ignore",timeout:12000});
      assert.equal(key.exitCode,0,key.stderr.toString());
      const token=key.stdout.toString().trim();
      const results=[];
      async function invoke(args:string[],tty=false){
        // Bun bundles its own desktop app. Substitute only the test app for renewals.
        const cmd=https&&!native&&args[0]==="profile"?
          ["bun","--preload","./tests/atlassian-test-app.ts","../src/index.ts",...args]:
          providerCli(native,args,"atlassian::comparison::signin_cli","atlassian-signin");
        const client={...owner,HOME:dir+"/client",AGENTIO_HOME:dir+"/client",AGENTIO_PASSPHRASE:"",
          AGENTIO_TOKEN:token,ATL_ARGS:JSON.stringify(args),ATL_HUB_FIXTURE:url,TERM:"xterm"};
        calls.length=0;
        const child=Bun.spawn(tty?["script","-qec",cmd.join(" "),"/dev/null"]:cmd,{
          env:client,stdin:tty?"pipe":Buffer.from("fixture-code\n"),stdout:"pipe",stderr:"pipe",timeout:15000});
        const [code,stdout,stderr]=await Promise.all([child.exited,tty?chooseSite(child,1):new Response(child.stdout).text(),
          new Response(child.stderr).text()]);
        const transcript=stdout+stderr;
        assert(![token,"write-access","old-refresh","new-refresh","old-access","new-access","demo-secret"].some(v=>transcript.includes(v)));
        const auth=transcript.match(/https:\/\/auth\.atlassian\.com\/authorize\?\S+/)?.[0];
        if(args[0]==="profile")assert(auth,transcript.slice(-240));
        if(tty)assert(transcript.includes("Stored on the vault hub at "+url));
        const normalized=auth?stderr.replace(auth,"AUTH-URL"):stderr;
        return {code,auth:auth?authorization(auth):null,requests:calls.splice(0),
          out:tty?"":native&&!https?stdout.split("BEGIN OUTPUT\n")[1]:stdout,err:normalized.replaceAll(url,"HUB")};
      }
      for(const id of services){
        let previous=credentials[id].demo;
        for(const scenario of ["tty","none","multiple","reject","retain"]){
          mode=scenario;
          const start=Date.now();
          const renewed=await invoke(["profile","reauth",id,"demo","--no-browser"],scenario==="tty");
          const success=scenario==="tty"||scenario==="retain";
          assert.equal(renewed.code===0,success,id+" "+scenario+" "+renewed.err);
          const sitesPath="/oauth/token/accessible-resources";
          assert.deepEqual(renewed.requests.map(r=>r[1]),scenario==="reject"?["/oauth/token"]:["/oauth/token",sitesPath]);
          const data=JSON.parse(await decryptVault(readFileSync(file,"utf8"),phrase));
          assert.deepEqual(data.config.profiles[id],profiles[id]);
          const grant=data.credentials[id].demo;
          const site=sites[scenario==="retain"?0:1];
          if(!success)assert.deepEqual(grant,previous);
          assert.equal(grant.siteUrl,site.url);
          assert.equal(grant.cloudId,site.id);
          assert.equal(grant.accessToken,"new-access");
          assert.equal(grant.refreshToken,scenario==="retain"?undefined:"new-refresh");
          assert.equal(grant.other,"keep");
          if(success)assert(grant.expiryDate>=start+3600000&&grant.expiryDate<=Date.now()+3600000);
          previous=grant;
          const list=await invoke([id,id==="jira"?"projects":"spaces","--profile","demo"]);
          assert.equal(list.code,0,list.err);
          assert.match(list.out,/Team/);
          assert.equal(list.requests.length,1);
          assert(list.requests[0][1].startsWith("/ex/"+id+"/"+site.id+"/"));
          assert.equal(list.requests[0][2],"Bearer new-access");
          results.push({id,scenario,renewed,list});
        }
      }
      mode="commands";
      for(const args of operations){
        const result=await invoke([...args,"--profile","writer"]);
        assert.equal(result.code,0,args.join(" ")+" "+result.err+result.out);
        assert(result.requests.length>0,args.join(" "));
        for(const request of result.requests){
          assert(request[1].startsWith("/ex/"+args[0]+"/a/"));
          assert.equal(request[2],"Bearer write-access");
        }
        if(args[0]==="confluence"&&["get","comments"].includes(args[1])){
          assert(result.out.includes("Notes\n\nDetails"),result.out);
        }
        if(args[0]==="jira"&&args[1]==="get"){
          const issue=JSON.parse(result.out);
          assert.equal(issue.updated,null);
          assert.equal(issue.parent.summary,null);
          assert(!("resolutionDate" in issue));
          assert.deepEqual(issue.reporter,{accountId:"acct:2",displayName:"",active:null});
          assert.deepEqual(issue.changelog[0].author,issue.reporter);
        }
        results.push({args,result});
        if(["transition","comment","create","update"].includes(args[1])){
          assert(result.requests.some(r=>r[0]==="POST"||r[0]==="PUT"));
          const denied=await invoke([...args,"--profile","demo"]);
          assert.notEqual(denied.code,0);
          assert.deepEqual(denied.requests,[]);
          results.push({args,denied});
        }
      }
      const response=await fetch(base+"status?test=false",{headers:{cookie}});
      assert.equal(response.status,200);
      const status=await response.json();
      for(const id of services)assert.deepEqual(status.services[id].map((p:any)=>p.profile).sort(),["demo","writer"]);
      assert(!existsSync(dir+"/client/vault.path"));
      return results;
    },owner);
  }
  if(https){
    mode="commands";
    const dir=mkdtempSync(home+"/local-"),file=dir+"/vault.enc";
    writeFileSync(file,seed,{mode:0o600});
    writeFileSync(dir+"/vault.path",file);
    async function local(cli:string[],args:string[]){
      calls.length=0;
      const child=Bun.spawn([...cli,...args,"--profile","writer"],{
        env:{...env,HOME:dir,AGENTIO_HOME:dir},stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:15000});
      const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
      assert.equal(code,0,args.join(" ")+err);
      assert(calls.length&&calls.every(call=>call[2]==="Bearer write-access"));
      return {out,err,requests:calls.splice(0)};
    }
    for(const args of operations)assert.deepEqual(await local(rust,args),await local(bun,args),args.join(" "));
    console.log("Matched",operations.length,"Jira and Confluence commands locally");
  }
  const expected=await exercise(bun,false);
  for(const daemon of [bun,rust])for(const native of [false,true]){
    if(daemon===bun&&!native)continue;
    const actual=await exercise(daemon,native);
    for(const [index,result] of actual.entries())assert.deepEqual(result,expected[index]);
  }
  console.log("40 Atlassian hub renewals and 40 subsequent listings, 64 successful service commands and 20 read-only refusals matched across both clients and hubs");
}
