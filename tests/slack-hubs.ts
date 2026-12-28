import assert from "node:assert/strict";
import {existsSync,readFileSync,writeFileSync} from "node:fs";
import catalog from "../catalog.json";
import {withDashboard} from "./with-dashboard";

type Run=(args:string[],scenario:string,input:string,native:boolean,env:NodeJS.ProcessEnv)=>
  Promise<{code:number|null,out:string,err:string,calls:any[],saved:unknown[]}>;
type Case=[string[],string?,string?];

export async function compareSlackHubs(home:string,folder:string,run:Run,
  local?:(args:string[],scenario:string,ok:boolean,profile:string,input:string)=>Promise<void>){
  const range=["--since","2024-01-01","--until","2024-01-02","--include-public","--json"];
  const download=["download","F000001","--json","--out",folder];
  const attachments=["attachments",...range,"--out",folder];
  const canvas="F000002",doc=home+"/report.md";
  writeFileSync(doc,"# Report\n\nTeam update 🌿\n");
  const reads:Case[]=[
    [["messages",...range],"mixed-conversations"],[download,"cdn:gzip"],[attachments,"mixed-conversations"],
    [["users","list","--json"]],[["users","get","bob@example.org"]],
    [["channels","list"]],[["channels","get","#news"]],[["channels","members","news"]],
    [["canvases","list","--mine"]],[["canvases","get",canvas,"--json"],"html"]
  ];
  const writes:Case[]=[
    [["send","--channel","@Ali"],"","  Team update 🌿\n"],
    [["channels","create","ops","--private","--topic","new","--purpose","team"]],
    [["channels","set","#news","--name","updates","--topic","new"]],
    [["channels","archive","C01"]],[["channels","unarchive","C03"]],[["channels","leave","C01"]],
    [["channels","invite","news","U01","W03"]],[["channels","uninvite","C01","U02"]],
    [["canvases","create","Report",doc]],[["canvases","set",canvas,doc]],
    [["canvases","rename",canvas,"Updates"]],[["canvases","share",canvas,"--to","U02","#news","--level","write"]],
    [["canvases","unshare",canvas,"--from","bob@example.org","C01"]],[["canvases","delete",canvas,"--yes"]]
  ];
  const permissions:Case[]=[];
  for(const [args,method,errors] of [
    [["users","list","--json"],"users.list",[{error:"missing_scope"},{error:"not_allowed_token_type"}]],
    [["send","Hello","--channel","U01"],"conversations.open",[{error:"missing_scope",needed:"im:write"}]],
    [["send","Hello","--channel","C01"],"chat.postMessage",[{error:"not_in_channel"},{error:"restricted_action"}]],
    [["channels","set","C01","--name","updates","--topic","new"],"conversations.rename",
      [{error:"missing_scope",needed:"channels:manage,groups:write"},{error:"restricted_action"}]],
  ] as const){
    for(const error of errors)permissions.push([[...args],"reply:"+JSON.stringify([method,{ok:false,...error}])]);
  }
  const names=catalog.docs.commands.filter(c=>c.group==="service"&&c.command.startsWith("agentio slack ")).map(c=>c.command);
  assert.deepEqual([...reads,...writes].map(([args])=>names.find(n=>("agentio slack "+args.join(" ")+" ").startsWith(n+" "))).sort(),names.sort());
  if(local){
    for(const [args,scenario="",input=""] of [...reads,...writes]){
      await local(args,scenario,true,"demo",input);
    }
    await local(["send","Hello"],"",true,"hook","");
    for(const [args,scenario] of permissions)await local(args,scenario!,false,"demo","");
    console.log("Matched all 24 Slack commands locally, a webhook send and",permissions.length,"workspace denials");
  }
  let count=0;
  for(const [index,daemon] of [["bun","../src/index.ts"],["./target/release/agentio"]].entries()){
    const client=home+"/client-"+index;
    await withDashboard(daemon,async(base)=>{
      const grant=(name:string,...flags:string[])=>{
        const key=Bun.spawnSync([...daemon,"key","create",name+index,"--url",new URL(base).origin,
          "--profiles","slack/demo,slack/reader,slack/hook","--requests-per-minute","unlimited",...flags],
          {env:process.env,stdin:"ignore",timeout:12000});
        assert.equal(key.exitCode,0,key.stderr.toString());
        const value=key.stdout.toString().trim();
        assert(value);
        return value;
      };
      const token=grant("full"),restricted=grant("limited","--read-only");
      async function check([args,scenario="",input=""]:Case,profile:string,key:string,expect:"ok"|"denied"|"scope"|"metadata"|"workspace"|"prompt"|"label"|"receipt"="ok"){
        const cmd=["slack",...args,"--profile",profile];
        const env={...process.env,HOME:client,AGENTIO_HOME:client,AGENTIO_PASSPHRASE:"",AGENTIO_TOKEN:key,SLACK_HUB_FIXTURE:new URL(base).origin};
        async function invoke(native:boolean){
          const result=await run(cmd,scenario,input,native,env);
          const {code,out,err,calls}=result;
          assert(!(out+err).includes(key));
          assert.equal(code===0,expect==="ok",cmd.join(" ")+" "+out+err);
          if(expect==="denied"){
            assert.match(err,/read-only/);
            assert.deepEqual(calls,[]);
          }else{
            assert(calls.length>0,cmd.join(" "));
            if(expect==="prompt"){
              assert.deepEqual(calls.map(call=>call[0]),["files.info"]);
              assert.match(err,/No default value/);
            }
            if(expect==="label"||expect==="receipt"){
              assert.deepEqual(calls.map(call=>call[0]),expect==="label"?["users.info","conversations.open"]:["chat.postMessage"]);
              assert.match(err,/No default value/);
            }
            if(expect==="workspace"){
              const [target]=JSON.parse(scenario.slice(6));
              assert.equal(calls.at(-1)[0],target);
              assert.equal(calls.filter(call=>call[0]===target).length,1);
            }
            if(expect==="metadata"){
              const metadata=JSON.parse(scenario.slice(5)).file;
              const saved=folder+"/report.bin";
              if(metadata.mimetype){
                assert.match(out,/Saved: .*report.bin\nBytes: 5/);
                assert.equal(readFileSync(saved,"hex"),"000204ff01");
              }else{
                assert(!existsSync(saved));
                assert(!calls.some(c=>c[0].startsWith("/storage/")));
              }
            }
            if(scenario==="cdn:gzip"||scenario==="scope-list"){
              const data=readFileSync(folder+"/report.bin");
              if(expect==="scope")assert.equal(data.toString(),"keep this file");
              else{
                assert.equal(data.toString("hex"),"00080780ff");
                assert.deepEqual(calls.at(-1),["cdn","/signed?file=letter%20one",false]);
              }
            }
            if(args[0]==="attachments"){
              const rows=JSON.parse(readFileSync(folder+"/manifest.json","utf8"));
              assert.deepEqual(rows.map(row=>row.status),[expect==="scope"?"failed":"saved","skipped","skipped","skipped"]);
              if(expect==="scope"){
                assert.match(rows[0].error,/files:read scope/);
                assert(!existsSync(rows[0].savedPath));
              }else assert.equal(readFileSync(rows[0].savedPath,"hex"),"000204ff01");
            }
          }
          return result;
        }
        const reference=await invoke(false);
        assert.deepEqual(await invoke(true),reference,cmd.join(" "));
        count++;
      }
      const file={id:"F000001",name:"report.bin",url_private_download:"https://files.slack.com/path"};
      for(const field of [{title:{toString:null}},{title:"",id:[{toString:false}]}]){
        const info={file:{filetype:"quip",id:canvas,...field}};
        await check([["canvases","delete",canvas],"reply:"+JSON.stringify(["files.info",info]),"yes\n"],
          "demo",token,"prompt");
      }
      await check([["send","hello","--channel","U01"],"reply:"+JSON.stringify(["users.info",{user:{id:"U01",name:{toString:null}}}])],
        "demo",token,"label");
      await check([["send","hello","--channel","D01"],"reply:"+JSON.stringify(["chat.postMessage",{channel:"D01",ts:{toString:null}}])],
        "demo",token,"receipt");
      const plain=download.filter(arg=>arg!=="--json");
      for(const value of [{toString:null},["a",{toString:null}]]){
        const info=(changes:object)=>"info:"+JSON.stringify({file:{...file,...changes}});
        await check([plain,info({mimetype:value})],"reader",token,"metadata");
        await check([download,info({mimetype:value})],"reader",token);
        await check([plain,info({mode:value,url_private_download:null})],"reader",token,"metadata");
        await check([plain,info({url_private_download:value})],"reader",token,"metadata");
      }
      for(const row of reads){
        await check(row,"reader",token);
        await check(row,"demo",restricted);
      }
      for(const row of writes){
        await check(row,"demo",token);
        await check(row,"reader",token,"denied");
        await check(row,"demo",restricted,"denied");
      }
      for(const row of permissions)await check(row,"demo",token,"workspace");
      await check([download,"scope-list"],"demo",token,"scope");
      await check([attachments,"mixed-file-scope"],"reader",token,"scope");
      await check([["send","Hello"]],"hook",token);
      await check([["send","Hello"]],"hook",restricted,"denied");
      assert(!existsSync(client+"/vault.path"));
    });
  }
  console.log("Matched",count,"Slack comparisons across both vault hubs covering all 24 commands, file scopes and read-only access");
}
