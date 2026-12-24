// JS ABI for explicitly trusted external modules. The Rust host owns the
// catalog, credential persistence, access checks and terminal prompts.
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { spawn } from "node:child_process";
const lines = createInterface({input:process.stdin})[Symbol.asyncIterator]();
const receive = async () => JSON.parse((await lines.next()).value);
const send = data => process.stdout.write(JSON.stringify(data)+"\n");
console.log = console.error;
async function ask(spec) {
  send({ask:spec});
  return (await receive()).answer;
}
function fail(code,message,suggestion) {
  throw Object.assign(new Error(message), {code,suggestion});
}
try {
  const request = await receive();
  const module = await import(pathToFileURL(request.path).href);
  const plugin = module.default ?? module.plugin;
  if (!plugin || !Array.isArray(plugin.commands)) fail("INVALID_PARAMS","Expected a declarative Agentio plugin");
  const {profile,commands}=plugin;
  const context = {
    credentials:request.credentials ?? {},profile:request.profile ?? "",
    fetch,log:console.error,fail,signal:new AbortController().signal,
    ask, prompt:(label,options)=>ask({label,kind:options?.secret?"secret":"text",required:false}),
    confirm:async label=>/^(y|yes)$/i.test(await ask({label,required:false})),
    openUrl:url=>{console.error(url);return false},
    async oauth(opts) {
      const redirectUri="http://"+(opts.host??"localhost")+":"+(opts.port??8765)+(opts.path??"/callback");
      console.error(opts.authorizationUrl(redirectUri));
      const redirect=new URL(await ask({label:"Paste the redirect URL",kind:"secret"}));
      if(redirect.origin+redirect.pathname!==redirectUri || (opts.expectedState!==undefined && redirect.searchParams.get("state")!==opts.expectedState) || !redirect.searchParams.get("code"))fail("AUTH_FAILED","Invalid authorization redirect");
      return {...Object.fromEntries(redirect.searchParams),redirectUri};
    },
    runInTerminal:args=>new Promise((resolve,reject)=>{
      const child=spawn(args[0],args.slice(1),{stdio:["ignore",2,2]});
      child.on("error",reject).on("close",resolve);
    })
  };
  let result;
  switch(request.action){
    case "describe":
      result={apiVersion:plugin.apiVersion,id:plugin.id,displayName:plugin.displayName,description:plugin.description,
        profile:profile?{setup:typeof profile.setup==="function",validate:typeof profile.validate==="function",browserSignIn:profile.browserSignIn,addOptions:profile.addOptions,refresh:profile.refresh?(profile.refresh.secretFields??[]):undefined,reauth:typeof profile.reauthenticate==="function"}:null,
        commands:commands.map(c=>({...c,run:typeof c.run==="function"}))};
      break;
    case "setup":result=await profile.setup(request.options,context);break;
    case "validate":result=await profile.validate(context);break;
    case "reauth":result=await profile.reauthenticate(context.credentials,context.profile,context);break;
    case "refresh":{
      const r=profile.refresh, c=context.credentials;
      if(r?.applies(c)&&r.isStale(c,Date.now(),request.buffer??300000))result=await r.run(c);
      break;
    }
    case "run":{
      const command=commands.find(c=>c.path===request.command);
      const raw=await command.run(request.input,context);
      result=!request.input.options.json&&command.format?{formatted:command.format(raw)}:{raw};
      break;
    }
    default:fail("INVALID_PARAMS","Invalid plugin action");
  }
  send({result});
} catch(error) {
  send({error:String(error.message??error),code:error.code,suggestion:error.suggestion});
}
lines.return?.();
