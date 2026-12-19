// Isolated workerd/D1 test. No Cloudflare credentials or live account are used.
// dispatchFetch routes the production-shaped audience URL into this local runtime.
import assert from 'node:assert/strict';
import {build} from 'esbuild';
import {Miniflare,convertV4MiniflareOptions} from 'miniflare';
import {fileURLToPath} from 'node:url';
import {readFileSync,readdirSync} from 'node:fs';
import {SignJWT,importPKCS8,generateKeyPair,exportJWK} from 'jose';
const base='https://accounts.secpar.win';
const bundled=await build({entryPoints:[fileURLToPath(new URL('../src/index.ts',import.meta.url))],bundle:true,format:'esm',platform:'neutral',conditions:['workerd','worker','browser'],mainFields:['module','main'],external:['node:*'],write:false,target:'es2022'});
const grantKey=JSON.stringify(await exportJWK((await generateKeyPair('ES256',{extractable:true})).privateKey));
const runtime=new Miniflare(convertV4MiniflareOptions({modules:true,script:bundled.outputFiles[0].text,compatibilityDate:'2026-11-04',compatibilityFlags:['nodejs_compat'],bindings:{PUBLIC_ORIGIN:base,GRANT_PRIVATE_JWK:grantKey},d1Databases:{DB:'enrollment-test'}}));
try {
const db=await runtime.getD1Database('DB');
// Every migration, in order, so the runtime check matches the deployed schema.
for(const migration of readdirSync(new URL('../migrations/',import.meta.url)).filter(f=>f.endsWith('.sql')).sort()) {
 const sql=readFileSync(new URL('../migrations/'+migration,import.meta.url),'utf8');
 // Comments go first: one of them holds a semicolon.
 const code=sql.split(String.fromCharCode(10)).map(l=>l.replace(/--.*$/,'')).join(String.fromCharCode(10));
 for(const statement of code.split(';').map(s=>s.trim()).filter(Boolean))await db.prepare(statement).run();
}
const sessionHash=Buffer.from(await crypto.subtle.digest('SHA-256',new TextEncoder().encode('d'.repeat(64)))).toString('hex');
await db.prepare('INSERT INTO accounts(id,github_id,handle,handle_lower,name) VALUES(?,?,?,?,?)').bind('runtime-fixture','runtime-fixture','Fixture','fixture','Fixture').run();
await db.prepare('INSERT INTO sessions(hash,user_id,expires) VALUES(?,?,?)').bind(sessionHash,'runtime-fixture',Math.floor(Date.now()/1000)+60).run();
const account='d'.repeat(64);
const cert=readFileSync(new URL('./fixtures/host-cert.pem',import.meta.url),'utf8');
const key=await importPKCS8(readFileSync(new URL('./fixtures/host-key.pem',import.meta.url),'utf8'),'ES256');
async function call(path,token=account,method='GET',body){
 const r=await runtime.dispatchFetch(base+path,{method,headers:{authorization:`Bearer ${token}`,...(body?{'content-type':'application/json'}:{})},body:body?JSON.stringify(body):undefined});
 return {status:r.status,data:await r.json()};
}
const start=await call('/v1/host-enrollment/start',account,'POST');assert.equal(start.status,201);
const fp=Buffer.from(await crypto.subtle.digest('SHA-256',Buffer.from(cert.replace(/-----[^-]+-----/g,'').replace(/\s/g,''),'base64'))).toString('hex');
const proof=await new SignJWT({purpose:'secpar-host-enrollment',challenge:start.data.challenge,tls_fingerprint:fp,name:'Local runtime fixture',platform:'windows'})
 .setProtectedHeader({alg:'ES256',typ:'secpar-host-enrollment+jwt'}).setIssuer('secpar-host').setSubject(start.data.owner).setAudience(start.data.origin).setIssuedAt(start.data.issued_at).setExpirationTime(start.data.issued_at+90).sign(key);
const finish=await call('/v1/host-enrollment/finish',account,'POST',{certificate:cert,proof});assert.equal(finish.status,201,finish.data.error);
assert.equal(finish.data.certificate_fp,fp);
assert.equal((await call('/v1/host/status',finish.data.credential)).status,200);
assert.equal((await call('/v1/host/heartbeat',finish.data.credential,'POST')).status,200);
const computers=await call('/v1/computers');assert.equal(computers.data[0].online,1);
const pending=await call('/v1/owner-pairings',account,'POST',{computer:finish.data.computer,device:'Runtime laptop'});assert.equal(pending.status,201);
const jobs=await call('/v1/host/owner-pairings',finish.data.credential);assert.equal(jobs.data[0].id,pending.data.id);
const pairLink=`secpar://pair?n=Runtime&h=192.168.1.2&p=48999&fp=${fp}&t=runtime-one-use-fixture`;
assert.equal((await call(`/v1/host/owner-pairings/${pending.data.id}`,finish.data.credential,'POST',{link:pairLink})).status,200);
const stored=await db.prepare('SELECT sealed FROM owner_pairings WHERE id=?').bind(pending.data.id).first();assert.ok(!stored.sealed.includes('runtime-one-use-fixture'));
const result=await call(`/v1/owner-pairings/${pending.data.id}`);assert.equal(result.status,200);assert.equal(result.data.link,pairLink);
assert.equal((await call(`/v1/owner-pairings/${pending.data.id}`)).status,404);
const linked=await call('/v1/me/devices');assert.equal(linked.status,200);assert.equal(linked.data.devices.length,1);assert.equal(linked.data.devices[0].computers[0].id,finish.data.computer);
assert.equal((await call('/v1/me',finish.data.credential)).status,401);
assert.equal((await call('/v1/host-enrollment/finish',account,'POST',{certificate:cert,proof})).status,409);
assert.equal((await call('/v1/host/link',finish.data.credential,'DELETE')).status,200);
assert.equal((await call('/v1/host/status',finish.data.credential)).status,401);
// A profile photo through D1 and back, byte for byte.
const photo=new Uint8Array(4000);photo.set([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a,0,0,0,13,0x49,0x48,0x44,0x52,0,0,1,0,0,0,1,0]);for(let i=24;i<photo.length;i++)photo[i]=(i*37)&255;
const put=await runtime.dispatchFetch(base+'/v1/me/avatar',{method:'PUT',headers:{authorization:`Bearer ${account}`,'content-type':'image/png'},body:photo});
assert.equal(put.status,200);const {avatar}=await put.json();assert.match(avatar,/^[a-f0-9]{12}$/);
assert.equal((await call('/v1/me')).data.avatar,avatar);
const got=await runtime.dispatchFetch(base+`/v1/avatars/fixture/${avatar}`,{headers:{authorization:`Bearer ${account}`}});
assert.equal(got.status,200);assert.equal(got.headers.get('content-type'),'image/png');assert.deepEqual(new Uint8Array(await got.arrayBuffer()),photo);
assert.equal((await call('/v1/me/avatar',account,'DELETE')).status,200);assert.equal((await call('/v1/me')).data.avatar,null);
console.log('Cloudflare local runtime: certificate proof, D1 enrollment, heartbeat, scope, encrypted owner pairing, one-use consumption, linked devices, replay, revocation and profile photos PASS');

} finally { await runtime.dispose(); }
