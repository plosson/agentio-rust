// JS ABI for explicitly trusted external modules. The Rust host owns the
// catalog, credential persistence, access checks and terminal prompts.
import { getSystemErrorName, getSystemErrorMessage } from "node:util";
import { writeSync } from "node:fs";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
const lines = createInterface({input:process.stdin})[Symbol.asyncIterator]();
// The socket can accept only part of a large credential or catalog.
async function send(data) {
  const bytes=Buffer.from(JSON.stringify(data)+"\n");
  for(let offset=0;offset<bytes.length;){
    try {
      const n=writeSync(0,bytes,offset,bytes.length-offset);
      if(!n)throw Error("Plugin channel closed");
      offset+=n;
    } catch(error) {
      if(error.code==="EINTR")continue;
      if(error.code!=="EAGAIN"&&error.code!=="EWOULDBLOCK")throw error;
      await Bun.sleep(1);
    }
  }
}

// A setup hook can await several helpers at once. Serialize complete
// frames on the socket, but resolve each promise as its own reply arrives.
const exchanges=new Map();
let nextExchange=0;
async function exchange(message) {
  const exchangeId=++nextExchange;
  const reply=await new Promise((resolve,reject)=>{
    exchanges.set(exchangeId,resolve);
    writes=writes.then(()=>send({...message,exchangeId})).catch(error=>{
      exchanges.delete(exchangeId);
      reject(error);
    });
  });
  if (reply.error!==undefined) fail(reply.code,reply.error,reply.suggestion);
  return reply.answer;
}
class CliError extends Error {
  constructor(code,message,suggestion) {
    super(message);
    this.name="CliError";
    this.code=code;
    this.suggestion=suggestion;
  }
}
function fail(code,message,suggestion) {
  throw new CliError(code,message,suggestion);
}
function exception(error) {
  if(!(error instanceof Error)){
    // Status and bulk renewal stringify thrown values. The top-level CLI
    // uses a generic diagnostic for these instead.
    let text;
    try { text=String(error); } catch { text="An unexpected error occurred"; }
    return {error:text,thrownValue:true};
  }
  // Libraries also use .code for their own errors. Only SDK failures and
  // Agentio CliError instances carry CLI exit codes and suggestions.
  if(error instanceof CliError || (error.name==="CliError" && error.constructor?.name==="CliError")){
    return {error:error.message,code:error.code,suggestion:error.suggestion};
  }
  return {error:error.message};
}
// Rust owns the terminal. Forward changes made by a hook without copying
// unrelated environment values into each private protocol message.
const initialEnv = {...process.env};
async function runInTerminal(command) {
  const argv = [...command].map(String);
  if (!argv.length) throw Object.assign(new TypeError("cmd must not be empty"), {code:"ERR_INVALID_ARG_TYPE"});
  const path = argv[0];
  if (!path.includes("/")) {
    const executable = Bun.which(path, {PATH:process.env.PATH,cwd:process.cwd()});
    if (!executable) {
      throw Object.assign(new Error('Executable not found in $PATH: "' + path + '"'),
        {code:"ENOENT",errno:-2,...(path ? {path} : {})});
    }
    argv[0] = executable;
  }
  const changes = Object.create(null);
  for (const name of new Set([...Object.keys(initialEnv), ...Object.keys(process.env)])) {
    if (initialEnv[name] !== process.env[name]) changes[name] = process.env[name] ?? null;
  }
  const result = await exchange({terminal:{argv,cwd:process.cwd(),changes}});
  if (typeof result === "number") return result;
  const {errno} = result;
  const code = getSystemErrorName(errno);
  const message = code + ": " + getSystemErrorMessage(errno) + ", posix_spawn '" + path + "'";
  throw Object.assign(new Error(message), {code,errno,path,syscall:"posix_spawn"});
}
// Keep the export selected at import time. A later module can extend
// that object before the registry reads any of its command metadata.
const plugins=new Map();
const registeredCommands=new Map();
async function load(paths) {
  for(const path of paths){
    const module=await import(pathToFileURL(path).href);
    const plugin=module.default ?? module.plugin;
    if (!plugin) throw Error(`External plugin ${path} has no default or named "plugin" export`);
    if (typeof plugin !== "object" || !("commands" in plugin)) throw Error(`External plugin ${path} must use the declarative Agentio plugin contract`);
    plugins.set(path,plugin);
  }
}

// Only transport public SDK data. A command may be a class instance
// with inherited properties or references to a cyclic application object.
function fields(value,names){
  if(value==null)return value;
  return Object.fromEntries(names.map(name=>[name,value[name]]));
}
function entries(values,project){
  return Array.isArray(values)?values.map(project):values;
}
function option(spec){
  return fields(spec,["flags","description","defaultValue","repeatable"]);
}
function describe(command){
  if(!command)return null;
  return {
    ...fields(command,["path","description","access","input","examples"]),
    arguments:entries(command.arguments,arg=>fields(arg,["name","description","required","variadic"])),
    options:entries(command.options,option),
    run:typeof command.run==="function"
  };
}
let prepared;
async function handle(request) {
  if(request.action==="load")return load(request.paths);
  const plugin=plugins.get(request.path);
  if(!plugin)throw Error("Plugin module was not loaded");
  const {profile}=plugin;
  if(request.credentialsJson!=null)request.credentials=JSON.parse(request.credentialsJson);
  const runContext = {
    credentials:request.credentials ?? {},profile:request.profile ?? "",
    fetch,log:console.error,fail,signal:new AbortController().signal,
  };
  const setupContext = {
    fetch,log:console.error,fail,
    ask:spec=>exchange({ask:spec}),
    prompt:(label,options)=>exchange({prompt:label,secret:!!options?.secret}),
    confirm:label=>exchange({confirm:label}),
    openUrl(raw) {
      if (request.options?.noBrowser) return false;
      try {
        const url = new URL(raw);
        if (!["http:","https:"].includes(url.protocol) || url.username || url.password) return false;
        const opener = Bun.which(process.platform==="darwin"?"open":"xdg-open");
        if (!opener) return false;
        const env = Object.fromEntries(Object.entries(process.env).filter(([k])=>!k.startsWith("AGENTIO_")));
        Bun.spawn([opener,url.href],{stdin:"ignore",stdout:"ignore",stderr:"ignore",env}).unref();
        return true;
      } catch { return false; }
    },
    async oauth(opts) {
      const {serviceName,expectedState,host,port,path}=opts;
      const {redirectUri}=await exchange({oauthReserve:{serviceName,expectedState,host,port,path}});
      let url;
      try {
        url=String(opts.authorizationUrl(redirectUri));
      } catch(error) {
        await exchange({oauthCancel:redirectUri});
        throw error;
      }
      const {code,bare,state,iss}=await exchange({oauthAuthorize:url,redirectUri});
      // JSON cannot transport own properties whose value is undefined.
      return bare ? {code,redirectUri} : {code,state:state ?? undefined,iss:iss ?? undefined,redirectUri};
    },
    runInTerminal
  };
  let result;
  switch(request.action){
    case "describe":{
      const commands=plugin.commands;
      registeredCommands.set(request.path,commands);
      result={apiVersion:plugin.apiVersion,id:plugin.id,displayName:plugin.displayName,brand:fields(plugin.brand,["color","iconPath","url"]),description:plugin.description,
        profile:profile?{setup:typeof profile.setup==="function",validate:typeof profile.validate==="function",browserSignIn:profile.browserSignIn,addOptions:entries(profile.addOptions,option),refresh:profile.refresh?(profile.refresh.secretFields??[]):undefined,reauth:typeof profile.reauthenticate==="function"}:null,
        commands:Array.isArray(commands)?commands.map(describe):null};
      break;
    }
    case "setup":result=await profile.setup(request.options,setupContext);break;
    case "validate":{
      result=await profile.validate(runContext);
      // Read the SDK fields before crossing the JSON boundary, where
      // undefined and null would otherwise become indistinguishable.
      const valid=Boolean(result.valid);
      const retry=!valid && request.initialLocal && !result.error?.includes("re-authenticate");
      return {valid,info:result.info,error:result.error,retry};
    }
    case "reauth":result=await profile.reauthenticate(request.credentials,runContext.profile,setupContext);break;
    case "refresh":{
      const r=profile.refresh, c=runContext.credentials;
      // Deciding whether to refresh is separate from exchanging a credential.
      if(r?.applies(c)&&(request.force||r.isStale(c,Date.now(),request.buffer??300000))){
        try { result={credentials:await r.run(c)}; }
        catch(error) { result={failure:exception(error)}; }
      }
      break;
    }
    case "prepare":{
      const command=registeredCommands.get(request.path).find(c=>c.path===request.command);
      const {args,options}=request.input;
      for(const spec of command.arguments??[]){
        if(!Object.hasOwn(args,spec.name))args[spec.name]=undefined;
      }
      let stdin=request.input.stdin;
      if(command.input==="json"&&stdin!==undefined){
        try { stdin=JSON.parse(stdin); }
        catch(error){ fail("INVALID_PARAMS","Invalid JSON on stdin: "+error.message); }
      }
      prepared={path:request.path,command,input:{args,options,stdin}};
      return true;
    }
    case "run":{
      if(prepared?.path!==request.path||prepared.command.path!==request.command)
        throw Error("Plugin command was not prepared");
      const {command,input}=prepared;
      prepared=undefined;
      const {options}=input;
      const raw=await command.run(input,runContext);
      if(options.json)console.log(JSON.stringify(raw,null,2));
      else if(command.format){
        const rendered=command.format(raw);
        if(rendered)console.log(rendered);
      }else if(typeof raw==="string")console.log(raw);
      else if(raw!==undefined)console.log(JSON.stringify(raw,null,2));
      result=true;
      break;
    }
    default:fail("INVALID_PARAMS","Invalid plugin action");
  }
  return result;
}
// One reader routes replies to interactive hooks and dispatches independent
// daemon checks. Only the daemon sends multiple top-level requests at once.
let writes=Promise.resolve();
async function dispatch(request){
  const {requestId}=request;
  let reply;
  try {
    if(requestId!==undefined && !["validate","refresh"].includes(request.action))
      throw Error("Invalid daemon action");
    reply={requestId,result:await handle(request)};
  }catch(error){reply={requestId,...exception(error)}}
  if(requestId===undefined)exchanges.clear();
  writes=writes.then(async()=>{
    try{await send(reply)}
    catch(error){await send({requestId,...exception(error)})}
  }).catch(()=>process.exit(1));
}
while(true){
  const line=await lines.next();
  if(line.done)process.exit(0);
  const request=JSON.parse(line.value);
  if(request.exchangeId!==undefined){
    const resolve=exchanges.get(request.exchangeId);
    exchanges.delete(request.exchangeId);
    resolve?.(request);
    continue;
  }
  if(request.redirectLogs)console.log=console.error;
  void dispatch(request);
}
