import {buildAuthorizeUrl,parsePastedCode,credentialsFromTokens,exchangeCode,refreshTokens} from "../../src/plugins/claude/oauth";
import {strict as assert} from "node:assert";
assert(await Bun.file("/.dockerenv").exists());
const values:any[]=[];
async function record(input:object,fn:()=>unknown){
  try{values.push({...input,ok:await fn()})}
  catch(e:any){assert(e.code);values.push({...input,error:[e.code,e.message+(e.suggestion?"\nSuggestion: "+e.suggestion:"")]})}
}
for(const code of [" hello#state ","\ufeffhello#state\ufeff","\u0085hello#state","","hello","hello#","#state","x#state#extra","a#other"])
  await record({code},()=>parsePastedCode(code,"state").code);
const access_token="sk-ant-oat-test",refresh_token="synthetic-refresh";
const prev={token:"sk-ant-oat-old",kind:"account" as const,model:"test",refreshToken:"previous",email:"old@example.invalid"};
for(const previous of [undefined,prev]){
  for(const tokens of [{},{access_token:"bad"},{access_token},{access_token,refresh_token:""},{access_token,expires_in:0,refresh_token},
    {access_token,expires_in:1.2345,refresh_token},
    {access_token,expires_in:1.5,refresh_token,account:{email_address:"new@example.invalid"}}]){
    await record({previous,tokens},()=>credentialsFromTokens(tokens,previous,500));
  }
}
for(const refresh of [true,false]){
  for(const status of [400,401,403,429,503]){
    const secret=refresh?refresh_token:"synthetic-code";
    const data=status===400?{error_description:"invalid "+secret}:status===401?{error:{message:secret}}:status===403?{error:secret}:{};
    const request:any={status,data};
    globalThis.fetch=(async (url,options)=>{
      request.url=String(url); request.body=JSON.parse(options!.body as string);
      return Response.json(data,{status});
    }) as typeof fetch;
    await record(request,()=>refresh?refreshTokens(secret):exchangeCode(secret,"state","verifier"));
  }
}
console.log(JSON.stringify({url:buildAuthorizeUrl({challenge:"test",state:"state"}),values}));
