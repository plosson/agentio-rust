import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/rss-");
const env={...process.env,HOME:home,AGENTIO_HOME:home+"/config",
  AGENTIO_PASSPHRASE:"synthetic RSS passphrase",AGENTIO_NO_AUTO_UPDATE:"1",NODE_ENV:"test"};
const rust=["./target/release/agentio"],bun=["bun","../src/index.ts"];
const body="<p>First &amp; second&nbsp; &copy; &#128640;</p><p>Another<br>line</p><ul><li>a</li><li>b</li></ul>";
const items=[
  '<item><title>First &amp; last</title><guid isPermaLink="false">one</guid><link>https://site.test/a</link>'+
  '<author>fallback</author><dc:creator>Chosen</dc:creator><pubDate>Sat, 14 Mar 2026 10:00:00 +0200</pubDate>'+
  '<description><![CDATA['+body+']]></description><content:encoded><![CDATA[<i>full text</i>]]></content:encoded>'+
  '<category>News</category><category>Media</category></item>',
  '<item><dc:title>Other title</dc:title><author>Contributor</author><dc:date>2026-03-15T10:01:02+01:00</dc:date>'+
  '<description><![CDATA[<b>bold</b> and "quoted" '+ "😀".repeat(90)+']]></description><category domain="x">item</category></item>',
  '<item><title> Title with spaces </title><description>  text  </description><pubDate>nonsense</pubDate></item>',
  '<item><link>https://site.test/no-title</link></item>',
  '<item><guid>only</guid><content:encoded>full only</content:encoded></item>',
  '<item><title>zero</title><description><![CDATA[<hr>]]></description><pubDate>2026-03-14</pubDate></item>'
].join("");
function rss(entries=items,title="Daily &amp; News"){
  return '<?xml version="1.0"?><rss version="2.0" xmlns:atom="urn:atom" xmlns:content="urn:content" xmlns:dc="urn:dc">'+
    '<channel><atom:link href="https://site.test/feed"/><title>'+title+'</title><description>Sample</description>'+
    '<link>https://site.test/</link><language>en</language><lastBuildDate>Today</lastBuildDate>'+entries+'</channel></rss>';
}
const atom='<feed xmlns="http://www.w3.org/2005/Atom"><title type="text">Atom</title><subtitle>Subtitle</subtitle>'+
  '<link rel="self" href="self"/><link rel="alternate" href="site"/><updated>2026-01-01T10:00:00Z</updated>'+
  '<entry><title type="html">First</title><id>tag:a</id><author><name>Test</name></author><category term="tags"/>'+
  '<link rel="self" href="raw"/><link href="article" rel="alternate"/><published>2026-03-14T09:00:00+02:00</published>'+
  '<updated>2026-03-15T12:00:00Z</updated><content type="html">&lt;p&gt;hello&lt;/p&gt;</content></entry>'+
  '<entry><title>Second</title><link href="second"/><updated>2026-03-15T11:22:33Z</updated><summary>Excerpt</summary></entry>'+
  '<entry><title>XHTML</title><content type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml"><p>hello<br/>world</p><p>again &amp; again</p></div></content></entry></feed>';
const rdf='<rdf:RDF xmlns:rdf="urn:rdf"><channel><title>RDF</title></channel><item rdf:about="site"><title>One</title><link>link</link><dc:date>2025-01-01</dc:date></item></rdf:RDF>';
const calls:string[][]=[];
let count=0;
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const u=new URL(req.url);
  calls.push([u.pathname+u.search,req.headers.get("user-agent")!,req.headers.get("accept")!]);
  const xml=(s:string)=>new Response(s,{headers:{"content-type":"application/rss+xml"}});
  switch(u.pathname){
    case "/news":case "/fallback/atom.xml":case "/sub/my-feed":return xml(rss());
    case "/legacy":return xml(rss().replace('version="2.0"','version="0.91"'));
    case "/rdf":return xml(rdf);
    case "/atom":return xml(atom);
    case "/empty":return xml('<rss version="2.0"><channel/></rss>');
    case "/unbound":return xml('<rss version="2.0"><channel>'+items+'</channel></rss>');
    case "/unknown":return xml("<rss><channel><title>Wrong version</title></channel></rss>");
    case "/many":return xml(rss(Array.from({length:28},(_,i)=>"<item><title>Item "+i+"</title></item>").join("")));
    case "/changed":return xml(rss("<item><title>Article "+calls.length+"</title></item>","Title "+calls.length));
    case "/relative":return new Response('<LINK TYPE="application/atom+xml" HREF="/atom" REL="ALTERNATE">');
    case "/sub":return new Response("<link rel='alternate' type='application/rss+xml'><link rel='alternate' href='my-feed' type='application/rss+xml'>");
    case "/absolute":return new Response('<link type="application/feed+json" rel="alternate" href="'+u.origin+'/news">');
    case "/fallback":return new Response('<link rel="alternate" type="application/rss+xml" href="/missing">');
    case "/redirect":return new Response(null,{status:302,headers:{Connection:"close",Location:"/news"}});
    case "/broken":return calls.length===1?xml(rss()):new Response(null,{status:503,headers:{Connection:"close"}});
    case "/badxml":return calls.length===1?xml(rss()):new Response("not a feed");
    case "/notfeed":return calls.length===1?xml(rss()):xml("<html/>");
    case "/latin":return new Response(Buffer.from(rss("","Café"),"latin1"),{headers:{"content-type":"application/rss+xml; charset=iso-8859-1"}});
    default:return new Response(null,{status:404,headers:{Connection:"close"}});
  }
}});
async function run(client:string[],args:string[]){
  calls.length=0;
  const child=Bun.spawn([...client,...args],{env,stdin:"ignore",stdout:"pipe",stderr:"pipe",timeout:12000});
  const [code,out,err]=await Promise.all([child.exited,new Response(child.stdout).text(),new Response(child.stderr).text()]);
  return {code,out,err,calls:calls.splice(0)};
}
assert.equal((await run(rust,["vault","init","--no-migrate"])).code,0);
async function compare(path:string,op:string,flags:string[]=[],ok=true){
  const args=["rss",op,server.url.origin+"/"+path,...flags];
  const expected=await run(bun,args),actual=await run(rust,args);
  assert.deepEqual(actual,expected,args.join(" "));
  assert.equal(expected.code===0,ok,JSON.stringify(expected));
  count++;
}
for(const path of ["news","legacy","rdf","atom","empty","unbound","many","changed","relative","sub","absolute","fallback","redirect","latin","news/"]){
  await compare(path,"info");
  await compare(path,"articles");
}
for(const id of ["one","https://site.test/a","Other title"," Title with spaces ","https://site.test/no-title","only","zero"])await compare("news","get",[id],id!=="Other title");
for(const id of ["article","second","XHTML"])await compare("atom","get",[id]);
await compare("rdf","get",["link"]);
for(const id of ["First","tag:a","raw","missing"])await compare("atom","get",[id],false);
for(const value of ["0","1","-1","-100","2.1","3tail","invalid"," +2","1e2","999999999999999999999999"])await compare("news","articles",["--limit",value]);
for(const value of ["2026-03-14","2026-03-14T08:00:00Z","2026-03-14T08:00:01Z","2030-01-01","bad",""])await compare("news","articles",["--since",value]);
await compare("atom","articles",["--since","2026-03-15","--limit","1"]);
for(const path of ["unknown","missing","broken","badxml","notfeed"])await compare(path,"info",[],false);
server.stop(true);
console.log("Matched "+count+" RSS CLI cases including discovery requests, RSS, RDF, Atom, date filtering and output");
