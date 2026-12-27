import {metadataResponse} from "./nested-json";
import {interruptedProvider} from "./interrupted-provider";
import {mock} from "bun:test";
import {CliError} from "../../src/utils/errors";
import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";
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
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const grant=req.method==="POST"?await req.json():null;
  calls.push([req.method,u.pathname+u.search,req.headers.get("authorization"),grant,req.headers.get("accept"),req.headers.get("content-type")]);
  if(mode.startsWith("move")&&!u.pathname.startsWith("/moved/"))return new Response(null,{status:307,headers:{location:"/moved"+u.pathname+u.search}});
  if(mode==="bom-error")return new Response("\ufeffdenied",{status:403});
  if(mode.startsWith("no-body:")&&(!grant||!mode.endsWith(":sites")))return new Response(null,{status:Number(mode.split(":")[1])});
  if(mode==="empty-body")return new Response("");
  if(mode==="bad-json")return new Response("not JSON");
  if(mode==="bom")return new Response("\ufeff"+JSON.stringify(grant?
    {access_token:"new-access",refresh_token:"new-refresh",expires_in:3600}:
    u.pathname.endsWith("/myself")?{displayName:"User"}:sites.slice(0,1)));
  if(grant){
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
  if(u.pathname.endsWith("/myself")){
    if(mode.startsWith("site-"))return Response.json({});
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
globalThis.fetch=((input,init)=>{
  const u=new URL(String(input));
  assert.equal(u.origin,u.pathname==="/oauth/token"?"https://auth.atlassian.com":"https://api.atlassian.com");
  return originalFetch(origin()+u.pathname+u.search,init);
}) as typeof fetch;

function authorization(url:string){
  const u=new URL(url);
  assert(u.searchParams.get("state"));
  u.searchParams.delete("state");
  return [u.origin+u.pathname,Object.fromEntries(u.searchParams)];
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
    stdin:op==="setup"||op==="renew"?Buffer.from("fixture-code\n"+(tty?"\x1b[B\n":"")):"ignore",
    stdout:"pipe",stderr:"pipe",timeout:10000
  });
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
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
for(const svc of ["jira","confluence"]){
  for(const mode of ["","short","string","omitted","none","multiple","reject","forbidden","tty"])await check(svc,"setup",mode);
  for(const mode of ["","retain","reject","none","multiple"])await check(svc,"renew",mode);
  for(const op of ["local","hub","forced"])for(const mode of ["","numeric-token","empty-token","short","string","omitted","absent","unset","expired","retain","reject","string-expiry","fractional-expiry","null-expiry","invalid-expiry"])await check(svc,op,mode);
  for(const mode of ["","401","403","404","429","500","site-absent","site-empty","site-null"])await check(svc,"validate",mode);
}
for(const service of ["jira","confluence"])for(const op of ["setup","forced","validate"]){
  for(const mode of ["move","bom","bom-error","bad-json","empty-body"])await check(service,op,mode);
}
for(const mode of ["fallback","move-fallback","email","site","numeric-user","null-user"])await check("jira","validate",mode);
for(const svc of ["jira","confluence"])for(const op of ["setup","renew","forced"]){
  const cases=["issued-error","extra-token-data","nested","null-token","null-refresh","empty-refresh"];
  if(op!=="forced")cases.push("international","slow","null-list","object-list","null-entry","null-choice","missing-url","null-url","bad-url");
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
broken.stop();
server.stop(true);
console.log("Matched "+count+" Jira and Confluence setup, validation and token refresh cases");
