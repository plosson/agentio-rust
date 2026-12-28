import assert from "node:assert/strict";
import {mkdtempSync,rmSync} from "node:fs";
import {withDashboard} from "./with-dashboard";

export type RemoteProfile={origin:string,home:string,token:string,restricted:string};

// Each daemon opens a disposable vault supplied by the service fixture. The clients only see a hub key.
export async function profileDaemons(owner:(side:string)=>NodeJS.ProcessEnv,profiles:string[],
  check:(remote:RemoteProfile)=>Promise<void>,commands?:Record<string,string[]>){
  for(const side of ["rust","bun"]){
    const daemon=commands?.[side]??(side==="rust"?["./target/release/agentio"]:["bun","../src/index.ts"]);
    const env={...owner(side),AGENTIO_TOKEN:""};
    await withDashboard(daemon,async base=>{
      const origin=new URL(base).origin;
      function grant(name:string,...flags:string[]){
        const result=Bun.spawnSync([...daemon,"key","create",side+"-"+name,"--url",origin,"--profiles",profiles.join(","),
          "--requests-per-minute","unlimited",...flags],{env,stdin:"ignore",timeout:12000});
        assert.equal(result.exitCode,0,result.stderr.toString());
        const token=result.stdout.toString().trim();
        assert(token);
        return token;
      }
      const home=mkdtempSync("/tmp/remote-profiles-");
      try{
        await check({origin,home,token:grant("client"),restricted:grant("reader","--read-only")});
      }finally{rmSync(home,{recursive:true,force:true})}
    },env);
  }
}

export function clientEnv(remote:RemoteProfile,side:string,restricted:boolean){
  const home=remote.home+"/"+side;
  return {HOME:home,AGENTIO_HOME:home,AGENTIO_PASSPHRASE:"",AGENTIO_TOKEN:restricted?remote.restricted:remote.token,
    TEST_HUB_ORIGIN:remote.origin};
}
