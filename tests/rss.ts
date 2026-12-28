import {interruptedProvider} from "./interrupted-provider";
import sax from "sax";
import {strict as assert} from "node:assert";
import {existsSync,mkdtempSync} from "node:fs";
assert(existsSync("/.dockerenv"));
const home=mkdtempSync("/tmp/rss-");
const env={TZ:process.env.TZ??"UTC",...process.env,HOME:home,AGENTIO_HOME:home+"/config",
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
const extendedDates=["+010000-01-02T03:04:05.000Z","-000001-01-01T00:00:00Z","+275760-09-13T00:00:00Z","-271821-04-20T00:00:00Z"];
const legacyDates=["Mon, 14 Mar 2026 10:30:00 +0200","Fri, 13 Mar 2026 08:15:00 GMT","2026-03-16t02:03:04.123456z","03/14/2026 10:00 AM","March 14, 2026 9:15 PM","2026/03/15 02:05:00","Mar 15 2026 12:30 PST","Sun Mar 15 2026 10:30:00 GMT+0200 (Local)","Thu, 4 Sept 2025 12:34:56 +0100","2026/03"];
const legacyAtom='<feed><title>History</title>'+legacyDates.map((date,i)=>'<entry><title>Entry '+i+'</title><published>'+date+'</published></entry>').join("")+'</feed>';
const richAtom='<feed xmlns="http://www.w3.org/2005/Atom"><title>Layout</title>'+
  '<entry><title>Rich</title><content type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml" class="article">'+
  '<p>first</p><h2>heading</h2><p>second</p><hr/><p>third</p><aside>before<b>bold</b>after</aside></div></content></entry>'+
  '<entry><title>Whitespace</title><content type="xhtml"><div><p>   </p><p class="empty"> </p><br/></div></content></entry>'+
  '<entry><title>External</title><content src="https://example.test/text"/></entry>'+
  '<entry><title>Namespaces</title><content type="xhtml"><section data-a="&quot;" xmlns:m="urn:test" m:title="a > b" data-b="end"><m:x>Yes</m:x></section></content></entry>'+
  '<entry><title>Inline</title><content type="xhtml"><div><a title="a &amp; b &gt; c" href="relative">here</a></div></content></entry></feed>';
// Multi-line markup passes through rss-parser's two HTML substitutions
// before character references are decoded. The full article stays intact.
const excerpts=[
  "<p>Paris</p>\nBetween <b>bold</b> and plain",
  "One<br>\nTwo<br>Three",
  "<p>One</p>\n<p>Two</p>\n<p>Three</p>",
  "Before<div>\nAfter</div> end",
  "a<p>\nb<section>c</section> tail",
  "Leading<h2>\nnew title</h2> after",
  "🦊<br>🌎<br>last",
  "One<br>🦊<br>two",
  "A<p>🌎<p>🙂<p>last",
  "Text <b>bold</b>\r\n\t<em>after</em>",
  "Text <b class='a\u2029b'>bold</b> after",
  "One<p data-a='1\r2'>two</p>three",
  "One<em data-a='1\u20282'>two</em>three",
  "A\r\nB\rC &amp; D &eacute;",
  "A &lt;mark&gt; &#x1f642; &NewLine; Final",
  "left <span>middle</span> <div>\nend",
  "Keep </p>\nno following tag",
  "First\n<br/>Second\n<div>Third</div>",
  "Story <p>\nsecond</p>\nthird</p> Last",
  "Link <a\n href='url'>read</a> &amp; more",
  "<p>First</p>\n\n<!-- split -->Second",
];
// Text and quoted values can contain arbitrary colon-separated labels.
// Only XML names should influence recovery of undeclared publisher prefixes.
const labels=Array.from({length:300},(_,i)=>"section"+i+": value").join(" ");
const publisher='<rss version="2.0"><channel><title>Publisher</title><item><title>Post</title>'+
  '<dc:creator>Author</dc:creator><description>Summary</description></item></channel></rss>';
const brokenLink="<feed><title>Invalid link</title><link>https://site.test</link></feed>";
const calls:string[][]=[];
let count=0;
const server=Bun.serve({hostname:"127.0.0.1",port:0,fetch(req){
  const u=new URL(req.url);
  calls.push([u.pathname+u.search,req.headers.get("user-agent")!,req.headers.get("accept")!,req.headers.get("user-agent")==="rss-parser"?(req.headers.get("accept-encoding")??""):"html"]);
  const xml=(s:string)=>new Response(s,{headers:{"content-type":"application/rss+xml"}});
  const hop=Number(u.searchParams.get("hop")??0);
  const redirect=(status:number,location:string)=>new Response(null,{status,headers:{Connection:"close",Location:location}});
  switch(u.pathname){
    case "/lines":return xml(rss('<item>\r\n<title>About\r\nthis</title>\r\n<guid>id</guid><description>A &amp; B\r\nC\rD</description><content:encoded>AB\r\nCD\rEF</content:encoded></item>',"Daily\r\nNews"));
    case "/split":return xml(rss('<item><title>Mixed</title><description>Left &lt;<![CDATA[\r\nA &lt; <em>&copy;</em>\r]]>&gt; Right</description></item>'));
    case "/linesAtom":return xml('<feed>\r\n<title>Daily\r\nNews</title>\r\n<entry><title>Mixed</title><content type="xhtml"><div><p title="A\tB\r\nC">A\r\nB</p></div></content></entry></feed>');
    case "/paragraphs":return xml(rss(excerpts.map((body,i)=>'<item><title>News '+i+'</title><description><![CDATA['+body+']]></description></item>').join("")));
    case "/atomParagraphs":return xml('<feed><title>News</title>'+excerpts.map((body,i)=>'<entry><title>News '+i+'</title><content type="html"><![CDATA['+body+']]></content></entry>').join("")+'</feed>');
    case "/atomUpdated":return xml('<feed><title>Daily</title><updated type="date">2026-03-14T09:00:00Z</updated><entry><title>News</title></entry></feed>');
    case "/entities":return xml(rss('<item><title>&COPY; &eacute; &AMP;</title><guid>chars</guid><description><![CDATA[&copy; &unknown;]]></description></item>', Object.keys(sax.ENTITIES).map(name=>"&"+name+";").join("|")));
    case "/multiline":return calls.length===1?xml(rss()):xml(rss("","First\nEmoji 🕊 </other>"));
    case "/multilineEntity":return calls.length===1?xml(rss()):xml(rss("","First\nEmoji 🕊 &unknown;"));
    case "/chain":return hop<5?redirect(307,"?hop="+(hop+1)):xml(rss());
    case "/tooMany":return hop<6?redirect(308,"?hop="+(hop+1)):xml(rss());
    case "/htmlChain":return hop<8?redirect(302,"?hop="+(hop+1)):new Response('<link rel="alternate" type="application/rss+xml" href="/news">');
    case "/choices":return redirect(300,"/news");
    case "/changedLoop":return calls.length===1?xml(rss()):redirect(302,"/changedLoop");
    case "/extensions":return xml(rss('<item xmlns:blog="urn:blog"><title>Custom</title><blog:tag>one</blog:tag><vendor:score x:key="a">2</vendor:score><dc:creator>Author</dc:creator></item>'));
    case "/space%20here":case "/r%C3%A9sum%C3%A9":return xml(rss());
    case "/extendedAtom":return xml('<feed><title>History</title>'+extendedDates.map((date,i)=>'<entry><title>Entry '+i+'</title><published>'+date+'</published></entry>').join("")+'</feed>');
    case "/extendedRSS":return xml(rss(extendedDates.map((date,i)=>'<item><title>Entry '+i+'</title><dc:date>'+date+'</dc:date></item>').join("")));
    case "/clock":return xml('<feed xmlns="http://www.w3.org/2005/Atom"><title>Dates</title>'+
      ["2026-03-14T08:30:00","2026-07-14T12:00","2026-03-29T02:30:00","2026-10-25T02:30:00","2026-03-14T24:00:00Z","2026-02-29"].map((date,i)=>"<entry><title>Post "+i+"</title><updated>"+date+"</updated></entry>").join("")+"</feed>");
    case "/invalidDate":return calls.length===1?xml(rss()):xml('<feed><entry><updated>bad</updated></entry></feed>');
    case "/brokenTag":return calls.length===1?xml(rss()):xml('<rss version="2.0"><channel><title>Broken</channel></rss>');
    case "/truncated":return calls.length===1?xml(rss()):xml('<rss version="2.0"><channel>');
    case "/unescaped":return calls.length===1?xml(rss()):xml(rss("","AT&T News"));
    case "/bareAmp":return calls.length===1?xml(rss()):xml(rss("","A & B"));
    case "/unknownEntity":return calls.length===1?xml(rss()):xml(rss("","A &unknown; B"));
    case "/utf16":return new Response(Buffer.from(rss("","Café 中文"),"utf16le"),{headers:{"content-type":"text/xml; encoding=utf16le"}});
    case "/ascii":return new Response(Buffer.from(rss("","Café"),"latin1"),{headers:{"content-type":"text/xml; charset=ascii"}});
    case "/parameter":return new Response(Buffer.from(rss("","Café"),"latin1"),{headers:{"content-type":"text/xml; charset=latin1; other=foo"}});
    case "/declaration":return xml('<!DOCTYPE rss>'+rss().split("?>")[1]);
    case "/extensionFeed":return xml(rss("<item><title>Feed</title><custom:thing>yes</custom:thing></item>"));

    case "/rich":return xml(richAtom);
    case "/datesAtom":return xml(legacyAtom);
    case "/datesRSS":return xml(rss(legacyDates.map((date,i)=>'<item><title>Raw '+i+'</title><pubDate>'+date+'</pubDate></item><item><title>ISO '+i+'</title><dc:date>'+date+'</dc:date></item>').join("")));
    case "/linkFallback":return xml(brokenLink);
    case "/linkFallback/feed":return xml(rss());
    case "/badFeedLink":return calls.length===1?xml(atom):xml(brokenLink);
    case "/badEntryLink":return calls.length===1?xml(atom):xml('<feed><entry><link/><link rel="alternate" href="ok"/></entry></feed>');
    case "/laterLink":return xml('<feed><entry><link rel="alternate" href="ok"/><link/></entry></feed>');
    case "/badSelfLink":return calls.length===1?xml(atom):xml('<feed><link rel="alternate" href="ok"/><link/></feed>');
    case "/badRdf":return calls.length===1?xml(rdf):xml('<rdf:RDF xmlns:rdf="urn:rdf"><item/></rdf:RDF>');
    case "/news":case "/fallback/atom.xml":case "/sub/my-feed":return xml(rss());
    case "/legacy":return xml(rss().replace('version="2.0"','version="0.91"'));
    case "/rdf":return xml(rdf);
    case "/atom":return xml(atom);
    case "/empty":return xml('<rss version="2.0"><channel/></rss>');
    case "/labels":return xml(publisher.replace("Summary",labels));
    case "/literalLabels":return xml(publisher.replace("Summary","<![CDATA[ "+labels+" ]]>"));
    case "/attributeLabels":return xml(publisher.replace("<item>",'<item media:caption="> '+labels+'">'));
    case "/commentLabels":return xml(publisher.replace("<item>","<!-- "+labels+" --><?note "+labels+"?><item>"));
    case "/publisherDeclaration":return xml('<?xml\n version="1.0"?>'+publisher);
    case "/leadingBlank":return xml("\r\n \t\n"+rss());
    case "/leadingComment":return xml('<!-- cache 🗞 -->\n<?xml version="1.0"?>'+atom);
    case "/leadingInstruction":return xml('<?xml-stylesheet href="reader.xsl"?>\n<?xml\n version="1.0"?>'+publisher);
    case "/leadingError":return xml(calls.length===1?publisher:
      '<!-- cache 🗞 --><?xml version="1.0"?>'+publisher.replace("Summary","Broken &unknown;"));
    case "/declaredError":return xml(calls.length===1?publisher:'<?xml\n version="1.0"?>'+publisher.replace("Summary","Broken &unknown;"));
    case "/truncatedPublisher":return xml(calls.length===1?publisher:publisher.split("<description>")[0]);
    case "/publisherError":return xml(calls.length===1?publisher:publisher.replace("Summary","Broken &unknown;"));
    case "/unbound":return xml('<rss version="2.0"><channel>'+items+'</channel></rss>');
    case "/unknown":return xml("<rss><channel><title>Wrong version</title></channel></rss>");
    case "/many":return xml(rss(Array.from({length:28},(_,i)=>"<item><title>Item "+i+"</title></item>").join("")));
    case "/changed":return xml(rss("<item><title>Article "+calls.length+"</title></item>","Title "+calls.length));
    case "/gzipXml":case "/gzipChanged":case "/gzipFallback":
      if(u.pathname==="/gzipChanged"&&calls.length===1)return xml(rss());
      return new Response(Bun.gzipSync(Buffer.from(rss())),{headers:{"content-encoding":"gzip","content-type":"application/rss+xml"}});
    case "/gzipRedirect":return redirect(301,"/gzipXml");
    case "/gzipFallback/feed":return xml(rss("","Uncompressed fallback"));
    case "/gzipLabel":return new Response(rss(),{headers:{"content-encoding":"gzip","content-type":"application/rss+xml"}});
    case "/compressedHtml":return new Response(Bun.gzipSync(Buffer.from('<link rel="alternate" type="application/rss+xml" href="/news">')),{headers:{"content-encoding":"gzip"}});
    case "/structuredAuthor":return xml(rss('<item><title>News</title><author><name>Test</name></author></item>'));
    case "/structuredLink":return xml(rss('<item><title>News</title><guid>ok</guid><link href="other"/></item>'));
    case "/structuredDate":return xml('<feed><entry><title>News</title><published type="date">2022-10-10</published><updated>2025-01-02</updated></entry></feed>');
    case "/nestedContent":return xml(rss([
      '<content:encoded type="xhtml"><p>Body</p></content:encoded>',
      '<content:encoded><div><p>Body</p></div></content:encoded>',
      '<content:encoded><p lang="en">Hello</p><p>Body</p></content:encoded>',
      '<content:encoded><p>First</p><b>Text</b><p>Last</p></content:encoded>',
    ].map((value,i)=>"<item><title>News "+i+"</title>"+value+"</item>").join("")));
    case "/structuredContent":return xml(rss('<item><title>News</title><content:encoded><p>Body</p></content:encoded></item>'));
    case "/extraHref":return new Response('<link rel="alternate" data-href="" type="application/rss+xml" href="/news">');
    case "/xmlObjects":return xml(rss('<item><title><b>Nested</b></title><guid>nested</guid><author><name>Author</name></author><link href="other"/><content:encoded><p>Body</p></content:encoded></item>',"<b>Nested</b>"));
    case "/atomObjects":return xml('<feed><title type="xhtml"><div>Heading</div></title><entry><title type="html">Heading</title><published type="date">2022-10-10</published><updated>2025-01-02</updated></entry></feed>');
    case "/encodedHex":case "/encodedBase64":return new Response(rss(),{headers:{"content-type":"text/xml; charset="+u.pathname.slice(8)}});
    case "/negotiated":return req.headers.has("accept-encoding")?xml(rss("","Compressed variant")):xml(rss("","Original"));
    // GitHub release pages advertise two valid feeds. The first is the
    // release feed, even when a later link leads to a different feed.
    case "/releases":return new Response(
      '<link rel="alternate" type="application/atom+xml" title="Release Notes" href="'+u.origin+'/releases.atom">'+
      '<link rel="alternate" type="application/atom+xml" title="Tags" href="'+u.origin+'/tags.atom">');
    case "/releases.atom":return xml('<feed xmlns="http://www.w3.org/2005/Atom" xml:lang="en-US">'+
      '<title>Release notes</title><link rel="alternate" href="'+u.origin+'/releases"/>'+
      '<link rel="self" href="'+u.origin+'/releases.atom"/><updated>2026-12-27T14:42:11Z</updated>'+
      '<entry><id>tag:github.com,2008:Repository/123/v1</id><updated>2026-12-27T14:53:21Z</updated>'+
      '<link rel="alternate" type="text/html" href="'+u.origin+'/releases/tag/v1"/><title>Version 1</title>'+
      '<content type="html">&lt;p&gt;First release&lt;/p&gt;</content></entry></feed>');
    case "/tags.atom":return xml(atom);
    case "/relative":return new Response('<LINK TYPE="application/atom+xml" HREF="/atom" REL="ALTERNATE">');
    case "/sub":return new Response("<link rel='alternate' type='application/rss+xml'><link rel='alternate' href='my-feed' type='application/rss+xml'>");
    case "/absolute":return new Response('<link type="application/feed+json" rel="alternate" href="'+u.origin+'/news">');
    case "/fallback":return new Response('<link rel="alternate" type="application/rss+xml" href="/missing">');
    case "/redirect":return new Response(null,{status:302,headers:{Connection:"close",Location:"/news"}});
    case "/broken":return calls.length===1?xml(rss()):new Response(null,{status:503,headers:{Connection:"close"}});
    case "/badxml":return calls.length===1?xml(rss()):new Response("not a feed");
    case "/notfeed":return calls.length===1?xml(rss()):xml("<html/>");
    case "/namedLatin":return new Response(Buffer.from(rss("","Café"),"latin1"),{headers:{"content-type":'application/rss+xml; name="café.xml"; charset=iso-8859-1'}});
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
  return actual.calls;
}
for(const [path,id] of [["leadingBlank","one"],["leadingComment","article"],["leadingInstruction","Post"]]){
  for(const op of ["info","articles","get"]){
    const calls=await compare(path,op,op==="get"?[id]:[]);
    assert.deepEqual(calls.map(([url])=>url),Array(op==="articles"?4:2).fill("/"+path));
  }
}
await compare("leadingError","info",[],false);
for(const [op,flags] of [["info",[]],["articles",["--limit","1"]],["get",[server.url.origin+"/releases/tag/v1"]]] as const){
  const calls=await compare("releases",op,[...flags]);
  assert.equal(calls.at(-1)?.[0],"/releases.atom");
  assert(!calls.some(([path])=>path==="/tags.atom"));
}
for(const path of ["labels","literalLabels","attributeLabels","commentLabels","publisherDeclaration"]){
  await compare(path,"info");
  await compare(path,"articles");
  await compare(path,"get",["Post"]);
}
for(const path of ["publisherError","declaredError","truncatedPublisher"])await compare(path,"info",[],false);
for(const path of ["lines","split","linesAtom"]){
  await compare(path,"info");
  await compare(path,"articles");
  await compare(path,"get",[path==="lines"?"id":"Mixed"]);
}
for(const path of ["paragraphs","atomParagraphs"]){
  await compare(path,"articles",["--limit","50"]);
  for(let i=0;i<excerpts.length;i++)await compare(path,"get",["News "+i]);
}
await compare("atomUpdated","info",[],false);
await compare("atomUpdated","articles");
for(const path of ["space here","r%C3%A9sum%C3%A9?title=one two","news#fragment"])await compare(path,"info");
for(const path of ["extendedAtom","extendedRSS"]){
  await compare(path,"articles");
  for(const value of extendedDates)await compare(path,"articles",["--since",value]);
}
for(const path of ["gzipXml","gzipChanged","gzipRedirect"]) {
  await compare(path,"info",[],false);
  await compare(path,"articles",[],false);
}
for(const path of ["gzipFallback","gzipLabel"]) {
  await compare(path,"info");
  await compare(path,"articles");
}
await compare("gzipLabel","get",["one"]);
for(const path of ["xmlObjects","atomObjects","encodedBase64","encodedHex"]) {
  await compare(path,"info",[],false);
  await compare(path,"articles",[],false);
}
for(const path of ["extraHref","compressedHtml","structuredDate","negotiated"]) {
  await compare(path,"info");
  await compare(path,"articles");
}
for(const path of ["structuredAuthor","structuredLink"]) {
  await compare(path,"info");
  await compare(path,"articles",[],false);
}
await compare("structuredLink","get",["ok"],false);
await compare("xmlObjects","get",["nested"],false);
await compare("atomObjects","get",["Heading"]);
await compare("structuredContent","get",["News"]);
for(let i=0;i<4;i++)await compare("nestedContent","get",["News "+i]);
await compare("rich","articles");
for(const id of ["Rich","Whitespace","External","Inline","Namespaces"])await compare("rich","get",[id]);
for(const path of ["linkFallback","laterLink","datesRSS","datesAtom"])await compare(path,"articles");
for(const path of ["badFeedLink","badEntryLink","badSelfLink","badRdf"])await compare(path,"info",[],false);
for(const value of legacyDates)await compare("datesRSS","articles",["--since",value]);
await compare("datesAtom","get",["Entry 1"]);
await compare("entities","get",["chars"]);
for(const path of ["entities","chain","htmlChain","choices","extensions","extensionFeed","clock","utf16","ascii","parameter","declaration"]){
  await compare(path,"info");
  await compare(path,"articles");
}
for(const path of ["bareAmp","unescaped","multiline","multilineEntity","tooMany","changedLoop","invalidDate","brokenTag","truncated","unknownEntity"])await compare(path,"info",[],false);
for(const value of ["2026","2026-03","2026-03-14T08:30","2026-03-13T24:00:00Z"])await compare("news","articles",["--since",value]);
for(const path of ["news","legacy","rdf","atom","empty","unbound","many","changed","relative","sub","absolute","fallback","redirect","latin","namedLatin","news/"]){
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
if(env.TZ!=="Europe/Brussels"){
  env.TZ="Europe/Brussels";
  await compare("clock","articles");
  await compare("datesAtom","articles");
  await compare("datesRSS","articles",["--since",legacyDates[0]]);
  await compare("news","articles",["--since","2026-03-14T08:30"]);
}
// Even with the correct IP in the SAN, an untrusted issuer must prevent
// both the raw XML reader and discovery fetch from reaching the handler.
const key=home+"/key.pem",cert=home+"/cert.pem";
const generated=Bun.spawnSync(["openssl","req","-x509","-newkey","ec","-pkeyopt","ec_paramgen_curve:prime256v1",
  "-nodes","-days","1","-subj","/CN=localhost","-addext","subjectAltName=IP:127.0.0.1",
  "-keyout",key,"-out",cert],{env});
assert.equal(generated.exitCode,0,generated.stderr.toString());
let reached=0;
const secure=Bun.serve({hostname:"127.0.0.1",port:0,tls:{key:Bun.file(key),cert:Bun.file(cert)},
  fetch(){reached++;return new Response(rss());}});
try {
  const args=["rss","info",secure.url.origin+"/untrusted"];
  const expected=await run(bun,args);
  assert.equal(expected.code,5);
  assert.match(expected.err,/NOT_FOUND/);
  assert.deepEqual(await run(rust,args),expected);
  assert.equal(reached,0);
  count++;
} finally {secure.stop(true);}
// Bun can stall on an incomplete HTTP body. Require Rust to fail promptly
// even when the bytes received so far form a complete XML document.
for(const chunked of [true,false]){
  const provider=await interruptedProvider(async req=>{
    calls.push([req.url]);
    return {status:200,data:new Response(rss()),complete:calls.length===1,chunked:chunked&&calls.length===2};
  });
  try {
    const url=provider.origin+"/feed";
    const result=await run(rust,["rss","info",url]);
    assert.deepEqual(result.calls,[[url],[url]]);
    assert.equal(result.code,5);
    assert.equal(result.out,"");
    assert.match(result.err,/API_ERROR.*Unable to read response/);
  } finally {provider.stop();}
}
server.stop(true);
console.log("Matched "+count+" RSS CLI cases including discovery requests, RSS, RDF, Atom, date filtering and output");
