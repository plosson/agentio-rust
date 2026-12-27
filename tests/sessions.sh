#!/bin/sh
set -eu
[ -f /.dockerenv ] || exit 1
export HOME="$(mktemp -d)" NODE_ENV=test AGENTIO_NO_AUTO_UPDATE=1
export AGENTIO_HOME="$HOME/config" AGENTIO_PASSPHRASE='docker session fixture'
worker="$PWD/target/release/agentio-session"
(
  mkdir "$HOME/offline"
  cd "$HOME/offline"
  init() { printf '{"key":"%064d","offline":true}\n' "$1"; }
  { init 1; echo '{"op":"contacts"}'; } | timeout 15 "$worker" >out
  grep -q '"result":\[\]' out
  for db in messages.db device.db; do
    test -s "$db"
    ! head -c 16 "$db" | grep -q SQLite
  done
  if init 2 | timeout 15 "$worker" 2>err; then exit 1; else [ $? = 78 ]; fi
  mv messages.db saved.db
  if init 2 | timeout 5 "$worker" 2>err; then exit 1; else [ $? = 78 ]; fi
  test ! -e messages.db
  mv saved.db messages.db
  mv device.db saved.db
  if init 2 | timeout 5 "$worker" 2>err; then exit 1; else [ $? = 78 ]; fi
  test ! -e device.db
  mv saved.db device.db
  { init 1; echo '{"op":"conversations","params":{}}'; } | timeout 15 "$worker" >out
  grep -q '"result":\[\]' out
  ! grep -q sessionStatus out
  # The worker emits notifications only after the supervisor opts in.
  { printf '{"key":"%064d","offline":true,"statusFrames":true}\n' 1
    echo '{"op":"contacts"}'
    echo '{"op":"status"}'
  } | timeout 15 "$worker" >out
  test "$(wc -l <out)" = 3
  sed -n '1p' out | grep -q '"sessionStatus":{.*"state":"needs_pairing"'
  sed -n '2p' out | grep -q '"result":\[\]'
  sed -n '3p' out | grep -q '"result":{.*"state":"needs_pairing"'
)
echo 'Encrypted session storage checks passed'
timeout 20 bun tests/whatsapp-identity.ts
# Use a synthetic peer for deterministic pairing, permissions and media.
cp target/release/agentio "$HOME/agentio"
cat > "$HOME/agentio-session" <<'STUB'
#!/usr/local/bin/bun
import {createInterface} from 'node:readline';
import assert from 'node:assert/strict';
// Worker environment is cleared. The script lives in this run's disposable HOME.
const home=import.meta.dir;
let fresh=true,phone;
async function pauseClose(stage){
  if(!await Bun.file(home+'/pause-'+stage).exists())return;
  await Bun.write(home+'/'+stage+'.started',process.cwd());
  while(!await Bun.file(home+'/'+stage+'.release').exists())await Bun.sleep(10);
}
for await(const line of createInterface({input:process.stdin})) {
 const {op,key,params,readOnly}=JSON.parse(line);
 if(!op){assert.equal(JSON.parse(line).binaryMedia,true);assert.equal(JSON.parse(line).statusFrames,true);fresh=!await Bun.file('device.db').exists();await Bun.write('device.db','synthetic');phone=JSON.parse(line).phone;assert.match(key,/^[a-f0-9]{64}$/);assert(!process.env.AGENTIO_PASSPHRASE);continue}
 if(op==="read" && params.chat==="unknown"){
   console.log(JSON.stringify({code:"NOT_FOUND",error:"No known WhatsApp name"}));continue;
 }
 if(op==="read" && params.chat==="batch"){
   assert.equal(params.receipts,false);
   console.log(JSON.stringify({result:{chat:{id:"batch"},messages:["gone","fresh"].map(id=>({
     id,at:12,sender:"sample",text:"[image]",media:{type:"image"}
   })),receiptsSent:0}}));continue;
 }
 if(op==="media" && params.chat==="batch"){
   if(params.id==="gone"){
     console.log(JSON.stringify({code:"NOT_FOUND",error:"File expired\nSuggestion: Save from phone"}));continue;
   }
   console.log(JSON.stringify({result:{id:"fresh",at:12,media:{type:"image",mimetype:"image/png"},bytes:"Zml4dHVyZQ=="}}));continue;
 }
 let result;
 switch(op){
 case 'logout':
   await pauseClose(params?.provisional?'rollback':'logout');
   if(!params?.provisional)await Bun.write(home+'/logged-out',process.cwd());
   else await Bun.write(home+'/provisional-logout',process.cwd());
   result=null;break;
 case 'status':
   if(await Bun.file(home+'/pause-probe').exists()){
     await Bun.write(home+'/probe','started');
     while(!await Bun.file(home+'/probe.release').exists())await Bun.sleep(10);
   }
   if(phone==='+12345672'){
     result={state:'pairing',code:'ABCD1234'};
     await Bun.write(home+'/provisional-linked',process.cwd());break;
   }
   if(phone==='+12345670')result={state:'expired'};
   else if(fresh||phone==='+12345671')result=phone?{state:'pairing',code:'ABCD1234'}:{state:'pairing',qr:'test-qr'};
   else result=phone==='+12345673'?{state:'connected'}:{state:'connected',account:'+12345678'};
   fresh=false;break;
 case 'read':assert.equal(params.receipts,!readOnly);result={chat:{id:'demo'},messages:[{id:'one',text:'hello',at:10,fromMe:false,sender:'sample',media:{type:'image',mimetype:'image/png'}}],receiptsSent:readOnly?0:1};break;
 case 'send':if(params.text==='queued')await Bun.write(home+'/unauthorized','sent');assert.equal(readOnly,false);assert.equal(params.text,'fixture');result={id:'two',to:params.to,timestamp:22};break;
 case 'contacts':result=[{jid:'demo',source:'push',name:'Demo'}];break;
 case 'conversations':result=[{id:'demo',name:'Demo',unread:2}];break;
 case 'media':
   if(params.id==='large'||params.id==='empty'){
     const large=params.id==='large';
     const length=large?100*1024*1024+1:0;
     const output=Bun.stdout.writer();
     output.write(JSON.stringify({sessionStatus:{state:'connected',account:'+12345678'}})+"\n");
     output.write(JSON.stringify({result:{id:params.id,at:12,media:{type:"document",mimetype:"application/octet-stream"}},mediaLength:length})+"\n");
     if(large){
       const chunk=Buffer.alloc(1024*1024,10);
       for(let i=0;i<100;i++){output.write(chunk);await output.flush()}
       output.write(Buffer.from([255]));
     }
     await output.flush();
     continue;
   }
   if(params.id==='bad'){result={bytes:'!!!'};break}
   if(['hold','lock','restrict'].includes(params.id)){
     if(params.id==='restrict'){
       console.log(JSON.stringify({sessionStatus:{state:'connecting',detail:'reconnecting'}}));
     }
     await Bun.write(home+'/'+params.id,'started');
     if(params.id==='restrict'){
       while(!await Bun.file(home+'/connected').exists())await Bun.sleep(10);
       console.log(JSON.stringify({sessionStatus:{state:'connected',account:'+12345678'}}));
       await Bun.write(home+'/resumed','ok');
     }
     while(!await Bun.file(home+'/'+params.id+'.release').exists())await Bun.sleep(20);
   }
   result={id:'one',at:10,media:{type:'image',mimetype:'image/png'},bytes:'Zml4dHVyZQ=='};break;
 default:process.exit(1)
 }
 console.log(JSON.stringify({result}));
}
await pauseClose('flush');
await Bun.sleep(60);
await Bun.write('flushed',String(process.pid));
STUB
chmod 700 "$HOME/agentio-session"
r() { "$HOME/agentio" "$@"; }
r vault init --no-migrate
if r whatsapp profile remove --profile absent 2>"$HOME/missing";then exit 1;fi
grep -Fq 'The agentio daemon is not running' "$HOME/missing"
"$HOME/agentio" daemon start --host 127.0.0.1 --port 0 --json > "$HOME/listener" 2>"$HOME/audit" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do [ -s "$HOME/listener" ] && break; sleep .1; done
url=$(bun -e 'console.log(JSON.parse(await Bun.stdin.text()).url)' < "$HOME/listener")
test "$(stat -c %a "$AGENTIO_HOME/daemon.json")" = 600
r whatsapp profile add --profile demo --phone +12345678 --json > "$HOME/pair"
grep -q ABCD-1234 "$HOME/pair"
grep -q paired "$HOME/pair"
r whatsapp status > "$HOME/output"
grep -q "Session: open" "$HOME/output"
r whatsapp download demo large --out "$HOME/large.bin" > "$HOME/output"
test "$(wc -c < "$HOME/large.bin")" = 104857601
test "$(wc -l < "$HOME/large.bin")" = 104857600
test "$(tail -c 1 "$HOME/large.bin" | od -An -tu1 | tr -d ' ')" = 255
rm "$HOME/large.bin"
r whatsapp download demo empty --out "$HOME/empty.bin" > "$HOME/output"
test -f "$HOME/empty.bin" && test ! -s "$HOME/empty.bin"
r whatsapp send demo fixture > "$HOME/output"
grep -q two "$HOME/output"
r whatsapp conversations > "$HOME/output"
grep -q '2 unread' "$HOME/output"
r whatsapp read demo --download-media "$HOME/images" > "$HOME/output"
grep -q hello "$HOME/output"
test "$(cat "$HOME/images/1970-01-01_00-00-10_one.png")" = fixture
echo existing > "$HOME/images/1970-01-01_00-00-12_fresh.jpg"
if r whatsapp read batch --no-read-receipts --download-media "$HOME/images" > "$HOME/batch" 2> "$HOME/batch-error";then exit 1;fi
grep -q 'Not saved: File expired' "$HOME/batch"
grep -q '1 of 2 media file(s) could not be saved' "$HOME/batch-error"
test "$(cat "$HOME/images/1970-01-01_00-00-12_fresh.png")" = fixture
test "$(cat "$HOME/images/1970-01-01_00-00-12_fresh.jpg")" = existing
echo original > "$HOME/exists"
if r whatsapp download demo one --out "$HOME/exists"; then exit 1; fi
test "$(cat "$HOME/exists")" = original
token=$(r key create reader --profiles whatsapp/demo --url "$url" --read-only)
remote() { AGENTIO_HOME="$HOME/client" AGENTIO_TOKEN="$token" r "$@"; }
remote whatsapp contacts > "$HOME/output"
grep -q Demo "$HOME/output"
if remote whatsapp read unknown 2>"$HOME/unknown";then exit 1;fi
grep -Fq 'Error [NOT_FOUND]: No known WhatsApp name' "$HOME/unknown"
remote whatsapp read demo > "$HOME/output"
grep -q hello "$HOME/output"
if remote whatsapp send demo fixture; then exit 1; fi
TOKEN="$token" URL="$url" bun -e '
const status=await fetch(process.env.URL+"/v1/profiles/whatsapp/demo",{headers:{authorization:"Bearer "+process.env.TOKEN}});
const info=await status.json();
if(info.status!=="ok"||info.readOnly!==true||Object.keys(info).length!==2)throw Error("Invalid session status");
for(const p of ["profiles/whatsapp/demo/credentials","sessions/whatsapp/demo/send","sessions/whatsapp/demo/pair"]){
const r=await fetch(process.env.URL+"/v1/"+p,{method:"POST",headers:{authorization:"Bearer "+process.env.TOKEN},body:"{}"});
if(r.status!==(p.endsWith("credentials")?404:403))throw Error(p+" "+r.status)
}'
echo 'Session pairing, media and scoped hub checks passed'
r status --json > "$HOME/local.json"
remote status --json > "$HOME/remote.json"
bun -e 'for(const k of ["local","remote"]){const v=await Bun.file(process.env.HOME+"/"+k+".json").json();const row=v.services.whatsapp[0];if(row.info!=="+12345678"||row.status!=="ok"||(k==="remote"&&(!row.readOnly||!v.hub)))throw Error("Invalid status")}'
r whatsapp profile add --profile second --phone +12345678 --json > "$HOME/second"
export MANAGER="$(r key create manager --profiles whatsapp/demo --url "$url" --can-manage-profiles --read-only)"
timeout 70 bun tests/pairing.ts
export MANAGER="$(r key create editor --profiles whatsapp/background --url "$url" --can-manage-profiles)"
timeout 30 bun tests/session-edit.ts
export WRITER="$(r key create writer --profiles whatsapp/demo --url "$url")"
timeout 35 bun tests/session-queue.ts
DAEMON_PID=$pid timeout 20 bun tests/session-shutdown.ts
wait "$pid"
trap - EXIT
grep -Fq 'action=session.missing key=local (local owner) profile=whatsapp/demo outcome=not_found' "$HOME/audit"
grep -Fq 'action=session.invalid key=local (local owner) profile=whatsapp/demo outcome=not_found' "$HOME/audit"
grep -Fq 'action=session.send key=local (local owner) profile=whatsapp/demo outcome=ok' "$HOME/audit"
grep -Eq 'action=session.send .*\(reader\) profile=whatsapp/demo outcome=read_only' "$HOME/audit"
grep -Eq 'action=session.send .*\(writer\) profile=whatsapp/demo outcome=permission_denied' "$HOME/audit"
grep -Eq 'action=session.media .*profile=whatsapp/demo outcome=api_error' "$HOME/audit"
for fields in 'demo outcome=pairing method=code' 'demo outcome=paired' 'demo outcome=pairing_error' 'background outcome=pairing method=qr' 'expired outcome=pairing_expired' 'other outcome=stopped logout=true'; do
  grep -Fq " session service=whatsapp profile=$fields" "$HOME/audit"
done
# Pairing can use a phone number as the profile name. Only that label may include it.
if sed -E 's#profile=(whatsapp/)?[+]12345678(-readonly|-2)? #profile=whatsapp/name #g' "$HOME/audit" |
  grep -Eq 'agio1[.]|1234567[01238]|test-qr|ABCD1234|[a-f0-9]{64}|queued|fixture|action=session.send .*[(]writer[)].*outcome=ok'; then exit 1; fi
echo 'Session result audit and sensitive field checks passed'
