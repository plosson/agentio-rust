let deleted = new Set<string>();
const media = {id:'sample',url:'fixture:1',download_type:'video',filename:'clips/a b.txt',size:1024,status:'finished',title:'Example'};
const history = {queue:[{...media,id:'new',url:'job',status:'downloading',percent:48.57}],pending:[],done:[media,{...media,id:'bad',url:'bad',status:'error',msg:'problem'}]};
const server = Bun.serve({
  hostname: '127.0.0.1', port: 0,
  async fetch(req) {
    const url = new URL(req.url);
    const path = url.pathname;
    if(path.startsWith('/api/')){
      if(req.headers.get('authorization')!=='Basic '+btoa('key_demo:secret_demo'))return new Response('',{status:401});
      const ok=(data={})=>Response.json({success:true,...data});
      if(path==='/api/core/auth/verify')return ok();
      if(path==='/api/v1/playgrounds/current')return new Response('{}',{status:404});
      if(path==='/api/v1/companies')return ok({companies:[{id:'c_1',name:'Demo',vatNumber:'BE01',isVerified:true,isSmpRecipient:false}]});
      if(path==='/api/v1/companies/c_1/identifiers')return ok({identifiers:[{scheme:'0208',identifier:'00001'}]});
      if(path==='/api/v1/webhooks')return ok({webhooks:[{id:'a',secret:'must-be-masked'}]});
      if(path==='/api/v1/documents')return ok({documents:[{id:'d_1',createdAt:'2026-02-01T10:00:00Z',direction:'outgoing',type:'invoice',parsed:{invoiceNumber:'INV-099a'},receiverId:'0208:00001',deliveryStatus:'delivered'}],pagination:{page:1,totalPages:1,total:1}});
      if(path==='/api/v1/verify')return ok(await req.json());
      if(path==='/api/v1/c_1/generate'||path==='/api/v1/c_1/send'){
        const data=await req.json();
        if(path.endsWith('/send')&&req.headers.get('idempotency-key')!=='"agentio:c_1:invoice:INV-100"')return new Response('{}',{status:400});
        if(data.document.lines[0].netPriceAmount!=='420.00'||data.document.buyer.postalZone!=='1000'||data.recipient!=='0208:00001')return new Response('{}',{status:400});
        if(path.endsWith('/generate')&&data.email)return new Response('{}',{status:400});
        return ok({xml:'<Fixture/>'});
      }
      return new Response('{}',{status:404});
    }
    if(path.startsWith('/media/')){
      if(req.headers.get('authorization')!=='Basic '+btoa('user:test'))return new Response('',{status:401});
      if(path==='/media/version')return Response.json({version:'1','yt-dlp':'1'});
      if(path==='/media/history')return Response.json(history);
      if(path==='/media/download/clips/a%20b.txt')return new Response('synthetic file');
      if(path==='/media/add'){
        const data=await req.json();
        if(data.format!=='any'||data.quality!=='best'||!data.auto_start)return new Response('',{status:400});
        history.done.push({...media,url:data.url,id:'created'});
        return Response.json({status:'ok'});
      }
      if(path==='/media/delete'){
        const data=await req.json();
        if(!data.delete_files||!['done','queue'].includes(data.where))return new Response('',{status:400});
        history[data.where]=history[data.where].filter(x=>!data.ids.includes(x.url));
        return Response.json({status:'ok'});
      }
    }
    if(path==='/p/abcdefghijklmnop'){
      const raw=await req.text();
      if(raw==='{')return new Response('',{status:400});
      if(req.headers.get('idempotency-key')!=='fixture'||JSON.parse(raw).message!=='Hello')return new Response('',{status:403});
      return Response.json({id:'xyz',view_url:'https://example.invalid/page'});
    }
    if(req.headers.get('api-key')==='test'&&req.headers.get('api-username')==='user'){
      if(path==='/categories.json')return Response.json({category_list:{categories:[{name:'Examples',slug:'examples',id:1,topic_count:5,post_count:12,description:'<p>Text</p>'}]}});
      const topic={id:5,category_id:1,posts_count:2,reply_count:1,like_count:5,views:4,title:'Hello',slug:'hello',created_at:'today',last_posted_at:'today',pinned:true};
      if(path==='/c/examples/1/l/latest.json'&&url.searchParams.get('page')==='2')return Response.json({topic_list:{topics:[topic]}});
      if(path==='/t/5.json')return Response.json({...topic,post_stream:{posts:[{username:'user',created_at:'today',post_number:1,like_count:3,reply_count:2,cooked:'<p>Post</p>'}]}});
    }
    if (path === '/blog') return new Response('<link rel="alternate" type="application/rss+xml" href="/news.xml">');
    if (path === '/news.xml') return new Response('<?xml version="1.0"?><rss version="2.0"><channel><title>Test Blog</title><link>http://example.invalid</link><description>News</description><item><title>Hello</title><guid>article1</guid><description>Sample</description></item></channel></rss>', {headers:{'Content-Type':'application/rss+xml'}});
    if (path === '/health') return Response.json({ok:true,platform:'darwin',version:'1'});
    if (req.headers.get('authorization') === 'ApiKey test-key') {
      if (path === '/_security/_authenticate') return Response.json({username:'fixture'});
      if (path === '/logs-*/_search' && req.method === 'POST') return Response.json(await req.json());
      if (path === '/_cluster/health') return Response.json({status:'green'});
    }
    if (req.headers.get('authorization') !== 'Bearer test-key') return new Response('',{status:401});
    if (path === '/healthcheck') return Response.json({status:'healthy'});
    if (path === '/episodes/work') return Response.json([{uuid:'e1',name:'Episode',group_id:'work',source_description:'ref:doc%201 url:https://example.invalid/a',content:'None(user): a note',created_at:'2025-01-01',valid_at:null,entity_edges:['exclusive','shared']}]);
    const fact = {uuid:'exclusive',name:'Name',fact:'Alex lives here',episodes:['e1'],source_node_uuid:'person',target_node_uuid:'place'};
    if (path === '/search' || path === '/get-memory') return Response.json({facts:[fact]});
    if (path === '/messages') {
      const data=await req.json();
      if (data.messages[0]?.source_description !== 'ref:doc%201') return new Response('',{status:400});
      return Response.json({ok:true});
    }
    if (req.method==='DELETE' && (path.startsWith('/entity-edge/') || path.startsWith('/episode/'))) {
      if (path==='/entity-edge/shared') return new Response('',{status:403});
      deleted.add(path);
      return Response.json({ok:true});
    }
    if (path==='/entity-edge/shared') return Response.json({...fact,uuid:'shared',episodes:['e1','e2']});
    if (path==='/entity-edge/exclusive') return Response.json(fact);
    if (path==='/deleted') return Response.json([...deleted]);
    if (path === '/v1/folders') return Response.json({folders:[{id:'one',name:'Work'}]});
    const note={id:'x-coredata://one',name:'Fixture',body:'text',bodyHtml:'<div>text</div>',bodyMarkdown:'text'};
    if (path === '/v1/notes' && req.method === 'POST') {
      const data=await req.json();
      if (data.name!=='New' || data.body!=='<div>&amp;</div>') return new Response('',{status:400});
      return Response.json({note:{...note,name:data.name}});
    }
    if (path === '/v1/notes') return Response.json({notes:[note]});
    if (decodeURIComponent(path)==='/v1/notes/x-coredata://one') return Response.json({note});
    return new Response('',{status:404});
  },
});
console.log(server.url.origin);
