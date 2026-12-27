import {metadataResponse,nestedJson} from "./nested-json";
import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync} from "node:fs";
import {drive} from "@googleapis/drive";
import {slides} from "@googleapis/slides";
import {sheets} from "@googleapis/sheets";
import {checkDestinations,checkMedia,mediaFailure,redirect,compareGoogle,serviceError,serviceErrorIds,editorListReply,editorBatchReply,editorBatches} from "./google";

const driveApi=drive({version:"v3"}), decks=slides({version:"v1"}), books=sheets({version:"v4"});
const calls:unknown[]=[];
const shape=(type:string,...parts:string[])=>({shape:{placeholder:{type},text:{textElements:parts.map(content=>({textRun:{content}}))}}});
const deck={presentationId:"work",title:"Quarterly review",pageSize:{width:{magnitude:9144000},height:{magnitude:5143500}},slides:[
  {objectId:"first",pageElements:[{shape:{placeholder:{type:"TITLE"}}},shape("CENTERED_TITLE"," Market"," report\n"),shape("BODY","Results\n","Next steps\n"),{image:{}}],
   slideProperties:{notesPage:{pageElements:[shape("BODY","  "),shape("BODY"," Remember"," to pause.\n")]}}},
  {objectId:"second",pageElements:[shape("BODY","\n")]},
  {objectId:"third",pageElements:[shape("TITLE","Finale")]},
]};
const book={spreadsheetId:"work",properties:{title:"Report",locale:"en",timeZone:"Europe/Brussels"},sheets:[
  {properties:{title:"First",sheetId:0,gridProperties:{rowCount:25,columnCount:4}}},
  {properties:{title:"Jane's work",sheetId:7}},
  {properties:{}}
]};
const updates={updatedRange:"First!A1:B2",updatedCells:4,updatedRows:2,updatedColumns:2};
const deep=JSON.parse("[".repeat(540)+"0"+"]".repeat(540));
const dir=mkdtempSync("/tmp/editors-");
const brokenMedia=await mediaFailure(calls);
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const raw=await req.text();
  calls.push({path,encodedPath:u.pathname,method:req.method,query:Object.fromEntries(u.searchParams),raw,auth:req.headers.get("authorization")});
  const batchReply=editorBatchReply(path);
  if(batchReply)return batchReply;
  const extra="@extra@";
  if(path.endsWith("/unreadable"))return Response.json({sheets:[{properties:{title:"Second",sheetId:deep}}]});
  if(path.endsWith("/typeddeck"))return Response.json({presentationId:42,title:["Review","Q1"],
    pageSize:{width:{magnitude:"9144000"},height:{magnitude:[1028700]}},
    slides:[{objectId:73},{objectId:false},{objectId:["a","b"]}]});
  if(path.endsWith("/oddsize"))return Response.json({...deck,pageSize:{width:{magnitude:"unknown"},height:{magnitude:1e28}}});
  if(path.endsWith("/deepcells"))return Response.json({range:"A1",values:[[true,0]],formatting:deep});
  if(path.endsWith("/complex/copy"))return metadataResponse({id:"copy",name:"Server",webViewLink:"https://fixture.invalid/copy",extra});
  if(raw.includes('"Complex title"'))return metadataResponse({presentationId:"slides",title:"Returned",spreadsheetId:"book",properties:{title:"Returned",extra},spreadsheetUrl:"https://fixture.invalid/new",extra});
  if(path.endsWith("/presentations/complex")){
    const element=(type:string,content:string)=>({shape:{placeholder:{type},text:{textElements:[{textRun:{content,style:extra}}]}}});
    return metadataResponse({...deck,slides:[{objectId:"s",pageElements:[element("TITLE","Heading"),element("BODY","Text")],
      slideProperties:{notesPage:{pageElements:[element("BODY","Notes")]}}}]});
  }
  if(path.endsWith("/spreadsheets/complex"))return metadataResponse({...book,sheets:[
    book.sheets[0],{properties:{title:"Second",sheetId:73,gridProperties:{rowCount:50,columnCount:3,extra},extra},extra}
  ]});
  if(path.includes("/complex/values/")){
    if(path.endsWith(":clear"))return metadataResponse({clearedRange:"Second!B2:C3",extra});
    if(path.endsWith(":append"))return metadataResponse({updates:{...updates,extra}});
    if(req.method==="PUT")return metadataResponse({...updates,extra});
    return metadataResponse({range:"Second!B2:C3",values:[["Name","Total"],["North",22]],extra});
  }
  const failure=serviceError(path);
  if(failure)return failure;
  if(path.includes("/recover/") && calls.length===1)return Response.json({error:{message:"Busy"}},{status:503});
  for(const [id,status] of [["missing",404],["locked",403],["expired",401],["limited",429],["failed",500]] as const){
    if(path.includes("/"+id))return Response.json({error:{message:"Fixture failure"}},{status});
  }
  if(path.endsWith("/files")){
    const reply=editorListReply(u.searchParams.get("pageSize"));
    if(reply)return reply;
  }
  if(path.endsWith("/files") && u.searchParams.get("pageSize")==="13")return Response.json({files:[{id:"first"},{id:null}]});
  if(path.endsWith("/files"))return Response.json({files:[{id:"work",owners:[{emailAddress:"a@example.org"}]},{id:"two",name:"Sample",webViewLink:"https://fixture.invalid/deck",modifiedTime:"2026-03-26"}]});
  if(/\/(cut|chunked|resume)\/export$/.test(path))return brokenMedia.redirect(path.split("/").at(-2)!);
  if(path.endsWith("/forward/export"))return new Response(null,{status:302,headers:{location:"/drive/v3/files/work/export"+u.search}});
  if(path.endsWith("/prefixed"))return new Response("\ufeff"+JSON.stringify(path.includes("presentations")?deck:book),{headers:{"content-type":"application/json"}});
  if(path.endsWith("/export"))return new Response(Uint8Array.from([0,2,255,1,13,9,10]));
  if(path.endsWith("/noid")||path.endsWith("/noid/copy")||raw.includes('"No ID"'))return Response.json({properties:{}});
  if(path.endsWith("/tabs"))return Response.json({...book,sheets:[
    {properties:{title:"Cover",sheetId:6}},
    {properties:{title:"A1",sheetId:7}},
    {properties:{title:"Jane's work",sheetId:9}},
    {properties:{title:"Résumé 😃",sheetId:11}},
    {properties:{title:"Cover",sheetId:12}},
  ]});
  if(path.endsWith("/objecttabs"))return Response.json({sheets:{0:{properties:{title:"First",sheetId:5}}}});
  if(path.endsWith("/stringid"))return Response.json({...book,sheets:[{properties:{title:"First",sheetId:"73"}}]});
  if(path.endsWith("/negativeid"))return Response.json({...book,sheets:[{properties:{title:"First",sheetId:-4}}]});
  if(path.endsWith("/nulltab"))return Response.json({...book,sheets:[null,...book.sheets]});
  if(path.endsWith("/badtabs"))return Response.json({...book,sheets:{}});
  if(path.endsWith("/nullbook"))return Response.json(null);
  if(path.endsWith("/oddtext"))return Response.json({...deck,slides:[
    {objectId:"odd",pageElements:[shape("TITLE","\ufeffTitle\ufeff"),shape("BODY","\u0085body\u0085")],
     slideProperties:{notesPage:{pageElements:[shape("BODY","\ufeff"),shape("BODY","Next")]}}}
  ]});
  const pages:Record<string,unknown>={
    badlist:{}, nullshape:[{pageElements:[null]}], badshape:[{pageElements:{}}],
    badtext:[{pageElements:[{shape:{placeholder:{type:"TITLE"},text:{textElements:{}}}}]}],
    nulltext:[{pageElements:[{shape:{placeholder:{type:"TITLE"},text:{textElements:[null]}}}]}],
    nullnote:[{slideProperties:{notesPage:{pageElements:[null]}}}],
    badnote:[{slideProperties:{notesPage:{pageElements:{}}}}],
  };
  const page=path.split("/").at(-1)!;
  if(Object.hasOwn(pages,page))return Response.json({...deck,slides:pages[page]});
  if(path.endsWith("/nullslide"))return Response.json({...deck,slides:[deck.slides[0],null]});
  if(path.endsWith("/noprops"))return Response.json({spreadsheetId:"noprops"});
  if(path.endsWith("/nullreply:batchUpdate")||path.endsWith("/nullreply/copy")||raw.includes('"Null data"'))return Response.json(null);
  if(path.endsWith("/typed/copy"))return Response.json({id:42,name:["Report","2026"],webViewLink:true});
  if(path.endsWith("/fallback/copy"))return Response.json({id:7,name:0,webViewLink:false});
  if(raw.includes('"Typed title"'))return Response.json({presentationId:42,spreadsheetId:42,title:["Deck"],properties:{title:["Book"]},spreadsheetUrl:true});
  if(raw.includes('"Fallback title"'))return Response.json({presentationId:7,spreadsheetId:7,title:0,properties:{title:false}});
  if(path.endsWith("/typedbook"))return Response.json({spreadsheetId:42,properties:{title:123,locale:["en"],timeZone:1},spreadsheetUrl:true,sheets:[{properties:{title:["Budget"]}}]});
  if(path.includes("/typedbook/values/")){
    const result={updatedRange:["A","B"],updatedCells:3,updatedRows:2,updatedColumns:1};
    return Response.json({...result,updates:result,range:123,values:[[1]],clearedRange:true});
  }
  if(path.endsWith("/copy"))return Response.json(path.includes("/link/")?{id:"copy",name:"Server",webViewLink:"https://fixture.invalid/copy"}:{id:"copy"});
  if(path.endsWith(":batchUpdate"))return Response.json({replies:[{},{}]});
  if(path.endsWith("/presentations"))return Response.json({presentationId:"new"});
  if(path.startsWith("/v1/presentations/"))return Response.json(path.endsWith("/empty")?{presentationId:"empty"}:deck);
  if(path.endsWith("/spreadsheets"))return Response.json({spreadsheetId:"new",spreadsheetUrl:"https://fixture.invalid/new"});
  if(path.includes("/values/")){
    if(path.includes("/nullreply/"))return Response.json(null);
    if(path.includes("/zerolength/"))return Response.json({values:{length:0}});
    if(path.includes("/objectvalues/"))return Response.json({values:{key:"value"}});
    if(path.includes("/scalarvalues/"))return Response.json({values:12.5});
    if(path.includes("/invalidvalues/"))return Response.json({values:{}});
    if(path.includes("/extremecells/"))return new Response('{"values":[[1e400,-1e999,"1e400","\\ud800",null,-0,1e-500]]}',{headers:{"content-type":"application/json"}});
    if(path.includes("/splitcells/"))return Response.json({range:"Test\ud800!A1",values:[["abc\udfff","🌱",null],["\\ud800","\0d800","\ud83d\ude80"]]});
    if(path.includes("/numbers/"))return Response.json({values:[[1e-7,1e21,9007199254740993,-0,1.0,1e-6,null,true,{},["x",null,"y",1e-6,[1e21,9007199254740993,1000000000000000.25]]]]});
    if(path.includes("/badrow/"))return Response.json({values:[["first"],{oops:true}]});
    if(path.includes("/nullrow/"))return Response.json({values:[["first"],null]});
    if(path.includes("/empty/"))return Response.json({});
    if(path.endsWith(":clear"))return Response.json({clearedRange:"First!A:B"});
    if(path.endsWith(":append"))return Response.json({updates});
    if(req.method==="PUT")return Response.json(updates);
    return Response.json({range:"First!A1:B2",values:[["Name","Amount"],["Data",1.25],[false,null]]});
  }
  return Response.json(book);
}});
const url=server.url.origin;
redirect(url,[driveApi.files,decks.presentations,books.spreadsheets,books.spreadsheets.values]);
mock.module("@googleapis/drive",()=>({drive:()=>driveApi}));
mock.module("@googleapis/slides",()=>({slides:()=>decks}));
mock.module("@googleapis/sheets",()=>({sheets:()=>books}));
const {registerGSlidesCommands}=await import("../../src/plugins/google/gslides/commands");
const {registerGSheetsCommands}=await import("../../src/plugins/google/gsheets/commands");
try{
  for(const service of ["gsheets","gslides"]){
    let count=0;
    const presentation=service==="gslides";
    const base=url+(presentation?"/v1/presentations":"/v4/spreadsheets");
    const register=presentation?registerGSlidesCommands:registerGSheetsCommands;
    async function check(args:string[],options={}){
      await compareGoogle(register,[service,...args],base,calls,options);
      count++;
    }
    const split=String.raw`{"text":"abc\uDC00","pair":"\ud83d\ude80","next":"\ud800\uD83D\uDE80\udfff","literal":"\\ud800","nul":"\u0000d800","score":1e400}`;
    await check(["batch","work","--requests-json","["+split+"]"]);
    await Bun.write(dir+"/units.json","["+split+"]");
    await check(["batch","work","--file",dir+"/units.json"]);
    if(!presentation){
      await check(["get","splitcells","A1:B3"]);
      await check(["get","extremecells","A1:G1"]);
      for(const op of ["update","append"]){
        await check([op,"work","A:D","--values-json",'[["a\\ud800","\\uDC00","\\u0000d800","🌱",null,1e400]]']);
        await check([op,"work","A:D","--values-json",'[["\\udfff"],]'],{invalid:true});
      }
      await check(["format","work","A:B","--raw",split,"--bold"]);
      await check(["format","work","A:B","--raw",'{"a\\ud800":true,"\\u0000d800":"\\udfff"}']);
    }
    if(presentation){
      await check(["metadata","typeddeck"]);
      await check(["get","typeddeck"]);
      await check(["metadata","oddsize"]);
    }else{
      await check(["get","work","deepcells"]);
      // A sheet ID outside the decoder's range must not become tab zero.
      for(const args of [["format","unreadable","Second!A1","--bold"],["resize","unreadable","Second!A:B","--auto"]]){
        calls.length=0;
        const child=Bun.spawn([process.env.RUST_TEST_BIN!,"--exact","google::comparison::fixture","--ignored","--nocapture"],{
          env:{...process.env,GOOGLE_CASE:JSON.stringify([service,...args]),GOOGLE_FIXTURE:base},
          stdout:"pipe",stderr:"pipe",stdin:"ignore"
        });
        const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
        assert.equal(code,0,err);
        assert.match(out,/API_ERROR: Failed to .*Could not decode the Google editor response/);
        assert.deepEqual(calls.splice(0).map((c:any)=>c.method),["GET"]);
      }
    }
    await checkDestinations(check,["export","work"]);
    await checkMedia(check,calls,id=>["export",id]);
    if(!presentation)await check(["get","complex","A1"]);
    for(const args of [["create","Typed title"],["create","Fallback title"],["copy","typed","Copy"],["copy","fallback","Copy"]])await check(args);
    if(!presentation){
      for(const args of [["metadata","typedbook"],["get","typedbook","A1"],["clear","typedbook","A1"],["update","typedbook","A1","1"],["append","typedbook","A1","1"]])await check(args);
    }
    for(const id of Object.keys(editorBatches))await check(["batch",id,"--requests-json","[{}]"]);
    for(const size of ["14","15","16","17","18"])await check(["list","--limit",size]);
    for(const id of ["extrabatch","deepreplies"])await check(["batch",id,"--requests-json","[{}]"]);
    for(const args of [["create","Complex title"],["copy","complex","Copy"],["metadata","complex"]])await check(args);
    if(presentation)await check(["get","complex"]);
    else for(const args of [["update","complex","A1","1"],["append","complex","A1","1"],
      ["clear","complex","A1"],["resize","complex","Second!A:B","--auto"],["format","complex","Second!B2","--bold"]])await check(args);
    for(const id of serviceErrorIds)await check(["metadata",id]);
    for(const args of [["batch","nullreply","--requests-json","[{}]"],["copy","nullreply","Copy"],["create","Null data"]])await check(args);
    await check(["batch","work","--requests-json",'[{"item":'+nestedJson+'}]']);
    await check(["batch","work","--requests-json",'[{"item":{"width":1e309,"height":-1e999,"note":"1e309"}}]']);
    const other=presentation?"spreadsheets":"presentation";
    for(const id of ["file%2Fname?view=sample","opaque:book","file +#?%2F","https://docs.google.com/"+other+"/d/work/edit","https://drive.google.com/drive/folders/work","https://example.invalid/?id=work.extra"]){
      await check(["metadata",id]);
      await check(["batch",id,"--requests-json","[{}]"]);
      await check(["copy",id,"Copy","--parent","https://drive.google.com/drive/folders/folder"]);
    }
    if(presentation){
      for(const slide of ["bad","", "999999999999999999999999","-99999999999999999999999","-0"])await check(["get","work","--slide",slide]);
      for(const id of ["oddtext","nullslide","nullbook","badlist","nullshape","badshape","badtext","nulltext","nullnote","badnote"]){
        await check(["metadata",id]);
        await check(["get",id]);
        await check(["get",id,"--slide","0"]);
      }
    }else{
      for(const range of ["A1","A1!A:C","'A1'!1:2","Cover!A:","Cover!A:3","Cover!1:B","Cover!0:0","Cover!A:C:E","Cover!A1:","Cover!:C","Cover!A1:B","Cover!1:4","Cover!A:Z","Cover!a:b","Cover!A0:B1","Cover!$A$1","Cover!12","Cover!A:B!C","Cover\\!A:C","'Jane''s work'!B:D","Résumé 😃!B:D","!C:D","''!C:D","'!B:D"]){
        await check(["format","tabs",range,"--bold"]);
        await check(["resize","tabs",range,"--auto"]);
      }
      for(const id of ["typedbook","objecttabs"]){
        await check(["format",id,"B:D","--bold"]);
        await check(["resize",id,"B:D","--auto"]);
      }
      for(const flags of [
        ["--raw",'{"textFormat":{"italic":true},"horizontalAlignment":"CENTER"}',"--bold","--align","left"],
        ["--raw",'{"numberFormat":{"type":"NUMBER"},"20":2,"1":1,"03":3}'],
        ["--underline","--font-family","Arial","--text-color","#123456","--background","654321","--border","outer"],
        ["--clear-format","--merge","--border","none"],["--font-size","0"],["--font-family",""],
        ["--number-format",""],["--background",""],["--text-color",""],["--wrap",""],["--border",""]
      ])await check(["format","tabs","Cover!A1:C3",...flags]);
      for(const id of ["stringid","negativeid","nulltab","badtabs","nullbook"]){
        await check(["metadata",id]);
        await check(["format",id,"First!A:B","--bold"]);
        await check(["resize",id,"First!A:B","--auto"]);
      }
      for(const args of [["get","nullreply","A1"],["get","invalidvalues","A1"],["clear","nullreply","A1"],["append","nullreply","A1","1"],["update","nullreply","A1","1"]])await check(args);
      for(const id of ["numbers","badrow","nullrow","zerolength","objectvalues","scalarvalues"])await check(["get",id,"A1"]);
      const decimals = '[[-3.9976766516930117e-13,1000000000000000.25,1e21,9007199254740993],[1e309,-1e999,"1e309",1e-500]]';
      for(const op of ["append","update"]){
        await check([op,"work","A:D","--values-json",decimals]);
        await check([op,"recover","A:D","--values-json",decimals]);
      }
      for(const range of ["9007199254740993:9007199254740995","1:9999999999999999999999","Z:ZZZZZZZZZZZZZZZZZZ"]){
        await check(["format","work",range,"--bold"]);
        await check(["resize","work",range,"--auto"]);
      }
      for(const value of ["not-a-number","9007199254740993","12345678901234567890123","-2","12px"]){
        await check(["resize","work","A:B","--size",value]);
        await check(["format","work","A1","--font-size",value]);
      }
    }
    if(!presentation)await check(["metadata","noprops"]);
    for(const args of [["list","--limit","13"],["metadata","noid"],["create","No ID"],["copy","noid","Copy"]])await check(args);
    const source="https://docs.google.com/"+(presentation?"presentation":"spreadsheets")+"/d/work/edit";
    const batch=presentation?'[{"createSlide":{}}]':'[{"addSheet":{}}]';
    await Bun.write(dir+"/requests.json",batch);
    await check(["batch","work","--requests-json",'[{"example":{"v":[1e-7,1e21,9007199254740993,-0],"9":null,"2":true}}]']);
    for(const args of [
      ["list","--limit","100000000000000000000"],["list","--limit","\ufeff2items"],["list"],["list","--query","name contains 'office'","--limit","103"],
      ["metadata",source],["metadata","https://drive.google.com/open?id=work"],
      ["metadata","missing"],["metadata","locked"],["metadata","limited"],["metadata","expired"],["metadata","failed"],
      ["copy","link","New title"],["batch",source,"--file",dir+"/requests.json"],
    ])await check(args);
    for(const args of [["create","New"],["copy",source,"New","--parent","folder"],["batch","work","--requests-json",batch]]){
      await check(args);await check(args,{readOnly:true});
    }
    for(const args of [["batch","work"],["batch","work","--requests-json","[]"],["batch","work","--requests-json","{}"],["batch","work","--requests-json",batch,"--file","not-read"]]){
      await check(args,{invalid:true});
    }
    for(const raw of ["{","[","oops","[1,]"]){
      await check(["batch","work","--requests-json",raw],{invalid:true});
    }
    await check(["batch","work","--requests-json","","--file",dir+"/requests.json"],{invalid:true});
    await check(["batch","work","--file",dir+"/missing.json"],{invalid:true});
    for(const fmt of presentation?["PPTX","pdf","odp"]:["XLSX","csv","pdf","ods","tsv"]){
      await check(["export","work","--format",fmt,"--output",dir+"/download"]);
    }
    await check(["export","work","--output",dir]);
    const original=readFileSync(dir+"/download");
    for(const target of [dir+"/download/",dir+"/absent/"]){
      await check(["export","work","--output",target]);
      assert.deepEqual(readFileSync(dir+"/download"),original);
    }
    await check(["export","work","--output",dir+"/absent/file"]);
    // A failed export must leave the preceding successful download intact.
    for(const id of ["forward","locked","missing","expired","limited","failed"])await check(["export",id,"--output",dir+"/denied"]);
    await check(["metadata","prefixed"]);
    await check(["export","work","--format","gif","--output",dir+"/invalid"],{invalid:true});
    if(presentation){
      for(const args of [["get",source],["get","work","--slide","1"],["get","work","--slide","2x"],["get","work","--slide","-1"],["get","work","--slide","3"],["get","empty"],["metadata","empty"]])await check(args);
    }else{
      for(const args of [
        ["create","Report","--sheets","One, Two"],
        ["update","work","A:B","\ufeffa|b, c|\u0085d"],
        ["get",source,"First\\!A1:B2","--dimension","COLUMNS","--render","FORMULA"],
        ["get","empty","A1"],["append","empty","A:A","a|b,c|d"],["clear","empty","A1"],
        ["update","work","A:B","a|b, c|d"],["update","work","A1","--values-json","[[true,42,null]]","--input","RAW"],
        ["format","work","A1","--raw",'{"textFormat":{"italic":true}}'],
        ["format","work","First!","--clear-format"],["format","work","A:C","--border","none"],
        ["format","work","A1"],["format","work","Bad!A1","--bold"],["format","work","First!+","--bold"],
        ["format","work","A1","--background","red"],["resize","work","A1:B2","--auto"],
        ["resize","work","1:3","--size","28"],["resize","work","'Jane''s work'!A:AA","--auto"],
      ])await check(args);
      for(const args of [
        ["update","work","A:B","one","two|three"],["append","work","A:B","--values-json",'[["test",23]]',"--insert","INSERT_ROWS"],
        ["clear","work","A:B"],["resize","work","First!Z:AA","--size","42"],
        ["format","work","'Jane''s work'!A1:B2","--background","#336699","--bold","--italic","--font-size","16","--align","centre","--valign","center","--wrap","overflow","--text-color","0000ff","--merge","--border","ALL","--clear-format","--number-format","0.00%"]
      ]){await check(args);await check(args,{readOnly:true});}
      for(const args of [
        ["append","work","A1","--values-json","[1,]"],["format","work","A1","--raw","{"],
        ["update","work","A1"],["append","work","A1","--values-json","{}"],
        ["resize","work","A:C"],["resize","work","A:C","--auto","--size","20"],
        ["format","work","A1","--align","invalid"],["format","work","A1","--wrap","invalid"],
        ["format","work","A1","--raw","[]"],["format","work","A1","--border","invalid"]
      ])await check(args,{invalid:true});
    }
    console.log("Matched "+count+" "+service+" cases against Bun");
  }
}finally{brokenMedia.stop();server.stop(true);}
