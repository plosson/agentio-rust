import {mock} from "bun:test";
import {strict as assert} from "node:assert";
import {mkdtempSync,readFileSync} from "node:fs";
import {drive} from "@googleapis/drive";
import {slides} from "@googleapis/slides";
import {sheets} from "@googleapis/sheets";
import {redirect,compareGoogle} from "./google";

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
const dir=mkdtempSync("/tmp/editors-");
const server=Bun.serve({hostname:"127.0.0.1",port:0,async fetch(req){
  const u=new URL(req.url);
  const path=decodeURIComponent(u.pathname);
  const raw=await req.text();
  calls.push({path,method:req.method,query:Object.fromEntries(u.searchParams),raw,auth:req.headers.get("authorization")});
  for(const [id,status] of [["missing",404],["locked",403],["expired",401],["limited",429],["failed",500]] as const){
    if(path.includes("/"+id))return Response.json({error:{message:"Fixture failure"}},{status});
  }
  if(path.endsWith("/files") && u.searchParams.get("pageSize")==="13")return Response.json({files:[{id:"first"},{id:null}]});
  if(path.endsWith("/files"))return Response.json({files:[{id:"work",owners:[{emailAddress:"a@example.org"}]},{id:"two",name:"Sample",webViewLink:"https://fixture.invalid/deck",modifiedTime:"2026-03-26"}]});
  if(path.endsWith("/forward/export"))return new Response(null,{status:302,headers:{location:"/drive/v3/files/work/export"+u.search}});
  if(path.endsWith("/prefixed"))return new Response("\ufeff"+JSON.stringify(path.includes("presentations")?deck:book),{headers:{"content-type":"application/json"}});
  if(path.endsWith("/export"))return new Response(Uint8Array.from([0,2,255,1,13,9,10]));
  if(path.endsWith("/noid")||path.endsWith("/noid/copy")||raw.includes('"No ID"'))return Response.json({properties:{}});
  if(path.endsWith("/noprops"))return Response.json({spreadsheetId:"noprops"});
  if(path.endsWith("/copy"))return Response.json(path.includes("/link/")?{id:"copy",name:"Server",webViewLink:"https://fixture.invalid/copy"}:{id:"copy"});
  if(path.endsWith(":batchUpdate"))return Response.json({replies:[{},{}]});
  if(path.endsWith("/presentations"))return Response.json({presentationId:"new"});
  if(path.startsWith("/v1/presentations/"))return Response.json(path.endsWith("/empty")?{presentationId:"empty"}:deck);
  if(path.endsWith("/spreadsheets"))return Response.json({spreadsheetId:"new",spreadsheetUrl:"https://fixture.invalid/new"});
  if(path.includes("/values/")){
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
  for(const service of ["gslides","gsheets"]){
    let count=0;
    const presentation=service==="gslides";
    const base=url+(presentation?"/v1/presentations":"/v4/spreadsheets");
    const register=presentation?registerGSlidesCommands:registerGSheetsCommands;
    async function check(args:string[],options={}){
      await compareGoogle(register,[service,...args],base,calls,options);
      count++;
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
}finally{server.stop(true);}
