import {writeFileSync} from "node:fs";

// Supply enough input to reach the hub before any provider can be contacted.
export function profileInputs(home:string){
  const file=(name:string,body:string)=>{
    const path=home+"/"+name;
    writeFileSync(path,body);
    return path;
  };
  const page=file("report.html","<!doctype html><p>Report</p>");
  const edits=file("edits.json",'[{"old_text":"Report","new_text":"Update"}]');
  const document=file("document.json","{}");
  const notes=file("notes.md","Notes");
  const image=file("photo.jpg","fixture");
  const vars=file("fixture.env","SAMPLE=fixture\n");
  file(".clasp.json",'{"scriptId":"example"}');
  file("appsscript.json",'{"timeZone":"Etc/UTC"}');
  file("Code.js","function example(){}");
  const batch=["id","--requests-json","[{}]"];
  const mail=["--to","user@example.test","--subject","Test","--body","Hello"];
  const model=["higgsfield-ai/soul/v2/standard","--arg","prompt=test"];
  const args:Record<string,string[]>={
    "chatgpt ask":["Hello"],"claude ask":["Hello"],
    "claude artifacts create":["--title","Report","--file",page],
    "claude artifacts update":["url","--file",page,"--base-version","v1"],
    "claude artifacts edit":["url","--edits",edits,"--base-version","v1"],
    "confluence comment":["123","Comment"],
    "confluence create":["--title","Page","--space","ENG","--content","Test"],
    "confluence update":["123","--content","Test"],
    "discourse get":["123"],
    "elastic es":["GET","/"],"elastic cloud":["GET","/"],"elastic kb":["GET","/api/status"],
    "elastic index":["items","42","--body","{}"],
    "falco customers search":["--name","Team"],
    "falco customers update":["id","--email","user@example.test"],
    "gcal respond":["primary","id","--status","accepted"],
    "gchat send":["Test"],"gdocs batch":batch,
    "gdocs create":["--title","Page","--content","Test"],
    "gdocs update":["id","--content","Test"],
    "gdrive move":["file","folder"],"gdrive shortcut":["target","--parent","folder"],
    "gdrive share":["file","--anyone"],"gdrive unshare":["file","--anyone"],
    "github install":["example/project"],"github uninstall":["example/project"],
    "gmail archive":["id"],"gmail draft":mail,"gmail send":mail,
    "gmail filters create":["--from","user@example.test","--apply","Test"],
    "gmail label":["id","--apply","Test"],"gmail mark":["id","--read"],
    "gscript push":[home],"gscript put":["id","Code","--source","function test(){}"],
    "gsheets append":["id","A1","1"],"gsheets update":["id","A1","1"],
    "gsheets batch":batch,"gslides batch":batch,"gtasks move":["list","task","--parent","id"],
    "higgsfield estimate":model,"higgsfield run":model,"higgsfield upload":[image],
    "jev choice":["Q","--option","a=one","--option","b=two","--state","text"],
    "jev score":["Q","--level","low","--level","high","--state","text"],
    "jev yesno":["Q","--state","text"],"jira comment":["PROJ-1","Test"],
    "kite canvas add":["art_a","--text","Test"],
    "kite canvas move":["art_a","n1","1","2"],"kite canvas resize":["art_a","n1","150","200"],
    "kite canvas ops":["art_a","--base-version","1","--ops",'[{"op":"delete","id":"n1"}]'],
    "kite canvas restore":["art_a","1"],"kite canvas theme":["art_a","--grid","dots"],
    "kite canvas update":["art_a","n1","--text","Test"],
    "kite canvas versions get":["art_a","1"],"kite versions get":["art_a","1"],
    "kite delete":["art_a","--confirm"],
    "kite publish":[notes,"--title","Notes","--description","Test","--summary","Test"],
    "metube clear":["--failed"],
    "recommand companies update":["id","--name","Team"],
    "recommand send document":["--type","invoiceResponse","--to","0208:0477889997","--body",document],
    "revolut counterparties add":["--bank-country","BE","--currency","EUR","--company-name","Example","--iban","synthetic","--bic","demo"],
    "revolut pay":["--from","a","--to","cp","--amount","1","--currency","EUR","--reference","test"],
    "secrets exec":["--","true"],"secrets import":[vars],"secrets set":["SAMPLE","value"],
    "slack canvases create":["Title",notes],"slack canvases delete":["id","--yes"],
    "slack canvases set":["id",notes],"slack send":["Test"],
    "sql query":["SELECT 1"],"whatsapp send":["+33612345678","Test"]
  };
  return (command:string,defaults:string[])=>args[command]??
    (command.startsWith("recommand ")?defaults.map((v,i)=>defaults[i-1]==="--body"?document:v):defaults);
}
