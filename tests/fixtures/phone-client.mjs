import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {webcrypto} from 'node:crypto';
const source=readFileSync(process.argv[2],'utf8');
class Element {
  constructor(tag){this.tagName=tag;this.children=[];this.dataset={};this.hidden=false;this.disabled=false;this.value='';this._text='';}
  append(...nodes){for(const node of nodes){node.parent=this;this.children.push(node);}}
  set textContent(text){this._text=String(text);this.children=[];}
  get textContent(){return this._text+this.children.map(c=>c.textContent).join('');}
  replaceChildren(...nodes){this.children=[];this._text='';this.append(...nodes);}
  replaceWith(node){const parent=this.parent;parent.children[parent.children.indexOf(this)]=node;node.parent=parent;}
  setAttribute(key,value){this[key]=value;}
  scrollIntoView(){}
  showModal(){this.open=true;}
  close(){this.open=false;}
}
const walk=(node,test)=>test(node)?node:node.children.map(c=>walk(c,test)).find(Boolean);
const flush=()=>new Promise(resolve=>setImmediate(resolve));
async function fixture(blockedStorage=false){
  const root=new Element('root'),created=[],events={},storage=new Map(),posts=[],replies=[];
  for(const [,tag,id]of source.matchAll(/<([a-z]+)[^>]*\bid="([^"]+)"/g)){const node=new Element(tag);node.id=id;root.append(node);}
  const document={hidden:false,getElementById:id=>walk(root,n=>n.id===id),createElement:tag=>{const node=new Element(tag);created.push(node);return node;},addEventListener:(type,fn)=>events[type]=fn,body:{scrollHeight:100}};
  const question={id:'q-demo',title:'Sample question',state:'open',options:[{n:1,text:'First option'},{n:2,text:'Second option'}]};
  const context=vm.createContext({document,console,URL,crypto:webcrypto,setTimeout,clearTimeout,location:{href:'https://demo.tail.ts.net/phone/app',protocol:'https:'},history:{},window:{addEventListener:()=>{},scrollTo:()=>{},innerHeight:844,scrollY:0},sessionStorage:{getItem:key=>{if(blockedStorage)throw new Error('Storage blocked');return storage.get(key);},setItem:(key,value)=>{if(blockedStorage)throw new Error('Storage blocked');storage.set(key,value);}},WebSocket:class{},fetch:async(url,options)=>{
    if(url.pathname.endsWith('/answer')){posts.push(JSON.parse(options.body));const reply=replies.shift();if(reply instanceof Error)throw reply;return {ok:reply.status<400,status:reply.status,json:async()=>reply.body};}
    return {ok:true,status:200,json:async()=>url.pathname.endsWith('/fleet')?{seats:[],error:null}:{items:[question]}};
  }});
  vm.runInContext(source.match(/<script>([\s\S]*?)<\/script>/)[1],context);
  await flush();
  return {root,document,created,context,events,posts,replies,question};
}
const card=f=>f.document.getElementById('q-q-demo');
const input=f=>walk(card(f),n=>n.tagName==='textarea');
const button=(f,text)=>walk(card(f),n=>n.tagName==='button'&&n.textContent===text);
const type=(f,text)=>{input(f).value=text;input(f).oninput();};
{
  const f=await fixture();type(f,'A half-typed draft');
  f.events.visibilitychange();await flush();assert.equal(input(f).value,'A half-typed draft');
  f.document.getElementById('refresh').onclick();await flush();assert.equal(input(f).value,'A half-typed draft');
  f.replies.push(new Error('Offline'));await button(f,'Send answer').onclick();await flush();
  assert.equal(input(f).disabled,true);const firstKey=f.posts[0].idempotency_key;
  f.events.visibilitychange();await flush();assert.equal(input(f).value,'A half-typed draft');
  f.replies.push({status:200,body:{superseded:false}});await button(f,'Retry the same answer').onclick();await flush();
  assert.equal(f.posts[1].idempotency_key,firstKey);assert.equal(f.posts[1].words,'A half-typed draft');
  assert.match(card(f).textContent,/A half-typed draft/);assert.match(card(f).textContent,/Answer recorded/);assert.equal(input(f),undefined);
}
{
  const f=await fixture();type(f,'First draft');f.replies.push({status:422,body:{detail:'Try another answer'}});
  await button(f,'Send answer').onclick();await flush();assert.equal(input(f).disabled,false);assert.equal(input(f).value,'First draft');
  const key=f.posts[0].idempotency_key;type(f,'Corrected draft');f.replies.push({status:200,body:{superseded:false}});
  await button(f,'Send answer').onclick();await flush();assert.notEqual(f.posts[1].idempotency_key,key);assert.equal(f.posts[1].words,'Corrected draft');
  assert.match(card(f).textContent,/Corrected draft/);f.events.visibilitychange();await flush();assert.match(card(f).textContent,/Answer recorded/);
}
{
  const f=await fixture();vm.runInContext("const probe=document.createElement('div');markdown(probe,'**Bold** and `code`\\n- bullet\\n| A | B |\\n| --- | --- |\\n| one | two |');document.getElementById('events').append(probe);content(probe,[{type:'image',image:{type:'url',url:'https://example.invalid/private.png'}}]);",f.context);
  for(const tag of ['strong','code','ul','li','table','th','td'])assert.ok(f.created.some(n=>n.tagName===tag),tag);
  assert.equal(f.created.some(n=>n.tagName==='img'&&n.src),false);assert.ok(f.created.some(n=>n.tagName==='a'&&n.textContent==='Open remote image'));
}
{
  const f=await fixture(true);assert.equal(f.document.getElementById('draft-storage-note').hidden,false);type(f,'Memory-only draft');f.events.visibilitychange();await flush();assert.equal(input(f).value,'Memory-only draft');assert.match(f.document.getElementById('draft-storage-note').textContent,/Keep this tab open/);
}
console.log('phone client: drafts, replay, 4xx recovery, receipts, markdown and remote-image opt-in passed');
