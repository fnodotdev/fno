#!/usr/bin/env node
// A loopback-only visual fixture. Every name, question and event is invented.
import {createServer} from 'node:http';
import {readFileSync} from 'node:fs';
import {createHash} from 'node:crypto';
const port=Number(process.argv[2]||18728);
if([8722,8724,8726].includes(port))throw new Error('Use a spare demo port');
const page=readFileSync(new URL('../../crates/fno/src/serve/phone_app.html',import.meta.url),'utf8').replace('/* fno-house */',readFileSync(new URL('../../crates/fno/src/serve/web_house.css',import.meta.url),'utf8'));
const question={id:'q-sample',kind:'question',state:'open',title:'Use the smaller image for the demo?',subject:'Sample question',node:'sample',options:[{n:1,text:'Use the smaller image'},{n:2,text:'Keep the original'}],recommendation:{option:1,why:'Faster to open on a phone'}};
const seats=[{machine:'demo-mac',local:true,name:'Rowan',role:'worker',harness:'claude',session_id:'sample-session',title:'Prepare the sample gallery',node:'sample',state:'blocked',state_age_s:34,question:'q-sample',chat:{open:true,reason:null}},{machine:'demo-mac',local:true,name:'Mira',role:'lead',harness:'codex',session_id:'sample-lead',title:'Review the gallery',node:null,state:'writing',state_age_s:5,question:null,chat:{open:true,reason:null}}];
const secondQuestion={...question,id:'q-second',title:'Use the short caption?',options:[{n:1,text:'Use the short caption'},{n:2,text:'Keep the full caption'}]};
const permission={...question,id:'q-permission',title:'Allow this sample command?',subject:'Rowan permission ask sample',options:[]};
const closed={...question,id:'q-answered',title:'Which demo palette?',state:'answered'};
const unavailable={...seats[1],machine:'other-demo-mac',local:false,name:'Sage',chat:{open:false,reason:'Chat is on another Mac'}};
seats.push(unavailable);
const refusalPage=readFileSync(new URL('../../crates/fno/src/serve/phone_refusal.html',import.meta.url),'utf8').replace('/* fno-house */',readFileSync(new URL('../../crates/fno/src/serve/web_house.css',import.meta.url),'utf8')).replace('__REFUSAL__',JSON.stringify({message:'This Tailscale account is not on the invite list for this Mac.',detail:'web.invites · phone access requires a live owner invite with scope *'}));
const answers=new Map();
const server=createServer((req,res)=>{
  const url=new URL(req.url,'http://localhost');res.setHeader('Cache-Control','no-store');
  if(url.pathname==='/refusal/app'){res.writeHead(403,{'Content-Type':'text/html'});res.end(refusalPage);return;}
  if(url.pathname.endsWith('/app')){res.setHeader('Content-Type','text/html');res.end(page);return;}
  res.setHeader('Content-Type','application/json');
  if(url.pathname.startsWith('/refusal/')){res.writeHead(403);res.end(JSON.stringify({detail:'This login needs a live owner invite with scope *.'}));return;}
  if(url.pathname.endsWith('/v1/fleet')){res.end(JSON.stringify({v:1,age_s:0,measured_at:0,error:null,seats}));return;}
  if(url.pathname.endsWith('/answer')){let body='';req.on('data',chunk=>body+=chunk);req.on('end',()=>{const pick=JSON.parse(body),id=url.pathname.split('/').at(-2);if(url.pathname.startsWith('/retry/')&&!answers.has('refused')){answers.set('refused',true);res.writeHead(422);res.end(JSON.stringify({detail:'Sample refusal: choose another answer.'}));return;}const previous=answers.get(id);const receipt=previous||{item_id:id,sink:'phone',superseded:false,answered_at:'sample',...pick};answers.set(id,receipt);res.end(JSON.stringify(receipt));});return;}
  if(url.pathname.endsWith('/items')){const rows=url.pathname.startsWith('/two/')?[question,secondQuestion]:url.pathname.startsWith('/permission/')?[permission]:[question];res.end(JSON.stringify({as_of:'sample',items:rows.filter(q=>!answers.has(q.id))}));return;}
  const selected=[question,secondQuestion,permission,closed].find(q=>url.pathname.endsWith('/'+q.id));if(selected){res.end(JSON.stringify({...selected,state:answers.has(selected.id)?'answered':selected.state}));return;}
  res.writeHead(404);res.end(JSON.stringify({detail:'No demo route'}));
});
const bodies=[{kind:'user_message',id:'sample-user',origin:'typed',parts:[{type:'text',text:'Can you check the small gallery before we share it?'}]},{kind:'thinking_started',part:'thought',redacted:false},{kind:'thinking_delta',part:'thought',text:'I will compare the image dimensions and check the sample captions.'},{kind:'text_started',part:'answer'},{kind:'text_delta',part:'answer',text:'The gallery is ready for a look.\n\nThe smaller images open quickly and keep the captions readable.'},{kind:'tool_called',call_id:'sample-tool',name:'Read image dimensions',input:{path:'sample/gallery.json'}},{kind:'tool_finished',call_id:'sample-tool',ok:true,output:[{type:'text',text:'Three sample images · 800 × 600 each'}]},{kind:'text_delta',part:'answer',text:'\n\nI have left the choice of cover image with you.'}];
bodies.push({kind:'tool_called',call_id:'failed-tool',name:'Read sample preview',input:{path:'sample/preview.png'}},{kind:'tool_finished',call_id:'failed-tool',ok:false,output:[{type:'text',text:'The sample preview has not been created yet.'}]},{kind:'text_delta',part:'answer',text:'\n\n**Preview notes**\n\n- Keep the `small` variant.\n- Check the caption before sharing.\n\n| Image | Width |\n| --- | --- |\n| Small | 800 |\n| Cover | 1200 |\n\nLong sample path: /sample/gallery/this_is_an_invented_unbroken_path_for_testing_phone_word_wrapping_without_any_private_file_names.png'},{kind:'user_message',id:'remote-image',origin:'typed',parts:[{type:'image',image:{type:'url',url:'https://example.invalid/sample-image.png'}}]});
function frame(value){const data=Buffer.from(JSON.stringify(value));const header=data.length<126?Buffer.from([0x81,data.length]):Buffer.from([0x81,126,data.length>>8,data.length&255]);return Buffer.concat([header,data]);}
server.on('upgrade',(req,socket)=>{
  const key=req.headers['sec-websocket-key'];if(!key){socket.destroy();return;}
  const accept=createHash('sha1').update(key+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+accept+'\r\nSec-WebSocket-Protocol: fno.v1\r\n\r\n');
  const url=new URL(req.url,'http://localhost');const since=Number(url.searchParams.get('since')||0);
  const events=bodies.map((body,seq)=>({seq,body,source:{type:'line',offset:seq}})).filter(e=>e.seq>=since);
  socket.write(frame({v:1,events}));socket.on('error',()=>{});socket.on('data',data=>{if((data[0]&15)===8)socket.end();});
});
server.listen(port,'127.0.0.1',()=>console.log(`Made-up phone fixture: http://127.0.0.1:${port}/phone/app\nRefusal: http://127.0.0.1:${port}/refusal/app`));
