import {https} from "./provider-https";
import {strict as assert} from "node:assert";
import {existsSync} from "node:fs";
import catalog from "../catalog.json";
import {withDashboard} from "./with-dashboard";

type Result={status:number,stdout:unknown,err:string,calls:[string,string,unknown,boolean,...unknown[]][]};
type Client=(args:string[],rust:boolean,remote:Record<string,string>)=>Promise<Result>;

export async function falcoProfiles(group:"billing"|"documents",reads:string[][],writes:string[][],run:Client){
  const commands=catalog.docs.commands.filter(c=>c.group==="service"&&c.command.startsWith("agentio falco "))
    .map(c=>c.command).filter(c=>(c.includes(" peppol ")||c.endsWith(" invoices sync"))===(group==="documents"));
  if(https){
    const matched=new Set<string>();
    for(const step of [...reads,...writes]){
      const args=["falco",...step,"--profile",reads.includes(step)?"reader":"demo"];
      const reference=await run(args,false,{}),actual=await run(args,true,{});
      assert.deepEqual(actual,reference,args.join(" "));
      assert.equal(actual.status,0,actual.err);
      assert(actual.calls.length&&actual.calls.every(c=>c[3]));
      matched.add("agentio falco "+step.slice(0,2).join(" "));
    }
    assert.deepEqual(matched,new Set(commands));
    console.log("Matched",commands.length,"Falco",group,"commands locally");
  }
  let count=0;
  for(const daemon of [["bun","../src/index.ts"],["./target/release/agentio"]]){
    const matched=new Set<string>();
    await withDashboard(daemon,async(base)=>{
      const url=new URL(base).origin;
      function grant(label:string,...flags:string[]){
        const key=Bun.spawnSync([...daemon,"key","create",label+"-"+(daemon[0]==="bun"?"bun":"rust"),
          "--url",url,"--profiles","falco/demo,falco/reader","--requests-per-minute","unlimited",...flags],
          {env:process.env,stdin:"ignore",timeout:12000});
        assert.equal(key.exitCode,0,key.stderr.toString());
        return key.stdout.toString().trim();
      }
      const full=grant("full"),restricted=grant("restricted","--read-only");
      const client=process.env.HOME+"/client";
      async function check(step:string[],profile:string,key:string,action:"read"|"write"|"deny"){
        const env={HOME:client,AGENTIO_HOME:client,AGENTIO_PASSPHRASE:"",AGENTIO_TOKEN:key,FALCO_HUB_FIXTURE:url};
        const args=["falco",...step,"--profile",profile];
        const label=[daemon[0],...args,action].join(" ");
        const reference=await run(args,false,env),actual=await run(args,true,env);
        for(const result of [reference,actual])assert(!JSON.stringify(result).includes(key));
        assert.deepEqual(actual,reference,label);
        assert.equal(actual.status===0,action!=="deny",label+" "+actual.err);
        assert(actual.calls.every(c=>c[3]),label);
        // Customer searches, VAT checks and billing period queries also use POST.
        const changes=actual.calls.filter(([method,path])=>method==="DELETE"||method==="PUT"||
          method==="POST"&&/\/(customers\/org|billing-documents(\/send)?|peppol\/transfer-falco)$/.test(path.split("?")[0]));
        assert.equal(changes.length,action==="write"?1:0,label);
        if(action==="deny")assert.match(JSON.stringify([actual.stdout,actual.err]),/read.only/i);
        else{
          assert(actual.calls.length>0,label);
          matched.add("agentio falco "+step.slice(0,2).join(" "));
        }
        count++;
      }
      for(const row of reads){
        await check(row,"reader",full,"read");
        await check(row,"demo",restricted,"read");
      }
      for(const row of writes){
        await check(row,"demo",full,"write");
        await check(row,"reader",full,"deny");
        await check(row,"demo",restricted,"deny");
      }
      assert.deepEqual(matched,new Set(commands));
      assert(!existsSync(client+"/vault.path"));
    });
  }
  console.log("Matched",count,"Falco",group,"comparisons covering",commands.length,"commands through both hubs");
}
