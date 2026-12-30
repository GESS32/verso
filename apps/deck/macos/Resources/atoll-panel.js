// Script of the Verso tab in Atoll (atoll-panel.html), served from /js: the page itself must stay under 20 000 bytes.
// B (http://127.0.0.1:port) and T (token) come from the page. Texts — t('key') from /i18n (panel.* in Localizable.strings).
const $=id=>document.getElementById(id);
// Line icons 24×24, the same as in the iPhone app; in the markup — <i data-i="name">
const IC={play:'<path d="m8 5 12 7-12 7z" fill="currentColor"/>',stop:'<rect x="6" y="6" width="12" height="12" rx="2"/>',left:'<path d="m15 5-7 7 7 7"/>',right:'<path d="m9 5 7 7-7 7"/>',
chat:'<path d="M21 11a9 9 0 0 1-9 9H4l2-4a9 9 0 1 1 15-5Z"/>',folder:'<path d="M3 6h6l2 3h10v10H3z"/>',redo:'<path d="M20 7a9 9 0 1 0 1 8M20 2v5h-5"/>',
dots:'<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>',
spark:'<path d="m11 4 2 6 6 2-6 2-2 6-2-6-6-2 6-2zM19 3v4m-2-2h4"/>',image:'<rect x="3" y="3" width="18" height="18" rx="3"/><circle cx="8" cy="8" r="2"/><path d="m3 17 6-6 4 4 3-3 5 5"/>',
server:'<rect x="3" y="3" width="18" height="7" rx="2"/><rect x="3" y="14" width="18" height="7" rx="2"/><path d="M7 6.5h.01M7 17.5h.01"/>',desk:'<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8m-4-4v4"/>',
x:'<path d="m6 6 12 12M18 6 6 18"/>',moon:'<path d="M20 16A9 9 0 0 1 8 4a9 9 0 1 0 12 12Z"/>',tune:'<path d="M4 6h10m4 0h2M4 12h4m4 0h8M4 18h12m4 0h0"/><circle cx="16" cy="6" r="2"/><circle cx="10" cy="12" r="2"/><circle cx="18" cy="18" r="2"/>'};
const ic=n=>'<svg class="ic" viewBox="0 0 24 24" aria-hidden="true">'+IC[n]+'</svg>';
document.querySelectorAll('[data-i]').forEach(e=>e.outerHTML=ic(e.dataset.i));
// icon and text of a button; rebuilt only when they change, so the focus and hover stay
function lab(b,i,x){ const k=i+x; if(b.dataset.l===k) return; b.dataset.l=k; b.innerHTML=(i?ic(i):'')+'<span></span>'; b.lastChild.textContent=x }
// tooltip and the name for VoiceOver
function tip(b,x){ b.title=x||''; if(x) b.setAttribute('aria-label',x); else b.removeAttribute('aria-label') }
// t('key', a, b): %@ are replaced by the arguments in order; no key — the key itself
let I=null;
function t(k,...a){let i=0; return ((I||{})[k]||k).replace(/%@/g,()=>a[i++]??'')}
function i18n(){
  document.querySelectorAll('[data-t]').forEach(e=>e.textContent=t(e.dataset.t));
  document.querySelectorAll('[data-tp]').forEach(e=>e.placeholder=t(e.dataset.tp));
  document.querySelectorAll('[data-tt]').forEach(e=>tip(e,t(e.dataset.tt)));
}
// ask — the open confirmation; sending — a command is on its way (a second click does nothing);
// startSent / failed — the model start we sent, and that it ended with an error
let S={}, sig='', pick=false, kind='chat', page=0, last='', hist=[], hi=-1, fails=0, ask=null, sending=false, startSent=false, failed=false, trashK=null, trashT=null;

// A command to the app → {status, text}; status 0 — no answer
async function send(a,p,expect){
  let r={status:0,text:''};
  try{
    const x=await fetch(B+'/do?t='+T+'&a='+a+(p?'&p='+encodeURIComponent(p):'')+(expect?'&expect='+encodeURIComponent(expect):''),{method:'POST'});
    r={status:x.status,text:await x.text()};
  }catch(e){}
  setTimeout(poll,200);
  return r;
}
document.querySelectorAll('button[data-a]').forEach(b=>b.onclick=()=>send(b.dataset.a));

// A preset's title in parts: "Nova4 Coder · 128k ×2 · server" → family "Nova4", variant "Coder ×2 · server", context
// "128k". The first word is a family only when it carries a version: "Long context · 256k" has none.
// Old style: "Nova4.0 128k main".
function parse(x){
  x=(x||'').replace(/^[^\p{L}\p{N}]+/u,'');
  const parts=x.split(/\s+·\s+/), c=parts.length>1 && parts[1].match(/^(\d+(?:\.\d+)?[kM])\b\s*(.*)$/);
  if(c){
    const sp=/^\S*\d\S* /.test(parts[0]) ? parts[0].indexOf(' ') : -1, base=sp>0 ? parts[0].slice(sp+1) : parts[0];
    return {fam:sp>0 ? parts[0].slice(0,sp) : '', ctx:c[1], name:[base+(c[2] ? ' '+c[2] : ''),...parts.slice(2)].join(' · ')};
  }
  const m=x.match(/^(.*?)(?:^|\s+)(\d+(?:\.\d+)?[kM])\b\s*(.*)$/), n=m ? m[3]||m[1]||x : x;
  return {fam:m && m[3] ? m[1] : '', ctx:m ? m[2] : '', name:n[0] ? n[0].toUpperCase()+n.slice(1) : n};
}
const PS=()=>S.presets||[], PP=9;
const title=k=>{ const p=PS().find(p=>p.key===k); return p ? p.title : k||'' };
const ipName=k=>{ const p=(S.imgPresets||[]).find(p=>p.key===k); return p ? parse(p.title).name.replace(/\s*\(.*/,'') : k };

// The tab asks only before what the user stops by hand. What else a command would stop is the station's call: the
// app sends it without consent, and when the station answers confirmation_required, the app shows the station's own
// reason (askStation) and only then repeats it with consent — the tab does not guess the driver's rules.
function plan(a,p){
  return a==='stopChat' ? {a,p,q:t('askStop',S.chatTitle),d:S.chatStop||t('askCut'),ok:t('askStopOK')} : null;
}
// Run a command that changes the PC: ask first if it stops something. The app gets the state the user saw (expect)
// and answers 409 "changed" if the PC changed meanwhile — then the question comes again with the new state.
function go(a,p,after){
  if(sending) return;
  // a server-only preset from the desktop: the app switches the mode first (the station asks about it)
  const o=PS().find(o=>o.key===p);
  if(a==='startChat' && o && o.serverOnly && !S.server) a='serverStartChat';
  const x=plan(a,p);
  if(x) showAsk(Object.assign(x,{after,sig:S.sig}));
  else run(a,p,S.sig,after);
}
async function run(a,p,expect,after){
  if(sending) return;
  sending=true; render(S);
  const r=await send(a,p,expect);
  sending=false;
  if(r.status===200){ if(a==='startChat'||a==='serverStartChat'){ startSent=true; failed=false } if(after) after() }
  await poll();
  if(r.status===409 && r.text==='changed'){
    const x=plan(a,p)||{a,p,q:t('askChanged'),d:'',ok:t('askGoOK')};
    showAsk(Object.assign(x,{after,sig:S.sig,changed:true}));
  }
}
function showAsk(x){
  x.from=document.activeElement; x.at=Date.now(); ask=x; pick=false;
  $('askq').textContent=x.q; $('askd').textContent=x.d; $('askc').style.display=x.changed ? '' : 'none';
  $('yes').textContent=x.ok;
  render(S); $('yes').focus();
}
function hideAsk(){ const f=ask && ask.from; ask=null; render(S); if(f && f.isConnected && !f.disabled) f.focus(); }
$('no').onclick=hideAsk;
$('yes').onclick=()=>{ const x=ask; if(!x || Date.now()-x.at<300) return; hideAsk(); run(x.a,x.p,x.sig,x.after) };

// Model card: start the shown preset, or open the chat once it runs; stopping — a separate button with a question
$('run').onclick=()=>S.chatOn ? send('chat') : go('startChat',last);
$('stopq').onclick=()=>go('stopChat');
$('srv').onclick=()=>S.switching ? send('cancelSwitch') : go(S.server ? 'desktop' : 'server');
$('err').onclick=()=>{ send('dismiss'); $('err').style.display='none' };
$('ui').onclick=()=>go('ui');
$('again').onclick=()=>{ const im=(S.images||[])[0]; if(im && im.prompt) go('img',im.prompt) };

// Thumbnails are told apart by their keys: a new picture moves the strip. Click/Enter — open, ⌥ — the prompt to the field, × or Delete — to Trash with a second press
function trash(i){
  const im=(S.images||[])[i]; if(!im) return;
  clearTimeout(trashT);
  if(trashK===im.key){ trashK=null; send('trash',im.key); }
  else { trashK=im.key; trashT=setTimeout(()=>{ trashK=null; render(S) },3000); }
  render(S);
}
for(let i=0;i<4;i++){
  const b=$('im'+i);
  b.onclick=e=>{
    const im=(S.images||[])[i]; if(!im) return;
    if(e.target.tagName==='B' || trashK===im.key){ trash(i); return; }
    if(e.altKey){ $('q').value=im.prompt||''; upd(); $('q').focus(); } else send('open',im.key);
  };
  b.onkeydown=e=>{ if(e.key==='Delete'||e.key==='Backspace'){ trash(i); e.preventDefault(); } };
}

// Preset picker in place of the cards — the chat engine's or the image engine's: 3×3 per page, arrows for more (scrolling fights Atoll's gestures)
const plist=()=>kind==='img' ? S.imgPresets||[] : PS();
function build(){
  const img=kind==='img', ps=plist(), n=Math.max(1,Math.ceil(ps.length/PP)); page=Math.min(Math.max(page,0),n-1);
  const many=!img && new Set(ps.map(p=>parse(p.title).fam)).size>1;
  $('presets').replaceChildren(...ps.slice(page*PP,page*PP+PP).map(p=>{
    const b=document.createElement('button'), i=img ? {name:p.title.replace(/^[^\p{L}\p{N}]+/u,''),ctx:'',fam:''} : parse(p.title);
    b.innerHTML=(p.serverOnly ? ic('server') : '')+'<span class="n"><span></span><small></small></span>'+(i.ctx ? '<span class="badge"></span>' : '');
    b.querySelector('.n span').textContent=i.name; if(i.ctx) b.lastChild.textContent=i.ctx;
    // the family — a second line, only when the list has several
    if(many) b.querySelector('small').textContent=i.fam;
    b.dataset.k=p.key;
    tip(b, img ? t(S.imgOn ? 'imgRestart' : 'imgAs',S.imgTitle,p.title) : p.title+(p.serverOnly ? '\n'+t('serverOnly') : ''));
    b.onclick=()=>{ show(false); go(img ? 'ui' : 'startChat',p.key) };
    return b;
  }));
  $('pt').textContent=img ? t('presetsOf',S.imgTitle) : t('presets');
  $('pn').textContent=ps.length; $('pg').textContent=(page+1)+' / '+n;
  for(const k of ['pp','pg','px']) $(k).style.display = n>1 ? '' : 'none';
  $('pp').style.visibility = page ? '' : 'hidden'; $('px').style.visibility = page<n-1 ? '' : 'hidden';
}
function turn(d){ page+=d; build(); render(S) }
$('pp').onclick=()=>turn(-1); $('px').onclick=()=>turn(1);
function show(v,k){
  pick=v;
  if(v){ kind=k||'chat'; page = kind==='chat' ? Math.max(0,Math.floor(PS().findIndex(p=>p.key===last)/PP)) : 0; build() }
  render(S);
  if(v){ const b=document.querySelector('#presets button.on:not(:disabled), #presets button:not(:disabled)'); (b||$('back')).focus() }
  else $(kind==='img' ? 'cps' : 'all').focus();
}
$('all').onclick=()=>show(true,'chat'); $('cps').onclick=()=>show(true,'img'); $('back').onclick=()=>show(false);
onkeydown=e=>{ if(e.key==='Escape'){ if(ask) hideAsk(); else if(pick) show(false); } };

// Prompt: Enter and the button — one check; the field is cleared only when the app took the command and nothing new was typed
function recent(){
  const a=[];
  for(const p of [...(S.images||[]).map(i=>i.prompt).reverse(),...hist]) if(p){ const i=a.indexOf(p); if(i>=0) a.splice(i,1); a.push(p) }
  return a;
}
// the app takes a description of up to drawMax characters
const long=()=>S.drawMax && $('q').value.trim().length>S.drawMax;
function upd(){
  const has=!!$('q').value.trim(), b=$('draw');
  b.disabled=!has || long() || drawLock(); b.classList.toggle('pri',has && !b.disabled);
}
function draw(){
  const v=$('q').value, q=v.trim();
  upd(); if(!q || $('draw').disabled) return;
  if(hist[hist.length-1]!==q) hist.push(q); hi=-1;
  go('img',q,()=>{ if($('q').value===v){ $('q').value=''; upd() } });
}
$('draw').onclick=draw;
$('q').oninput=()=>{ upd(); render(S) };
$('q').onfocus=$('q').onblur=()=>{ if('checked' in S) render(S) };
$('q').onkeydown=e=>{
  // an input method (Chinese, Japanese) takes these keys while a word is being composed; WebKit marks its Enter only by 229
  if(e.isComposing || e.keyCode===229) return;
  const r=recent();
  // preventDefault: the same Enter would otherwise press the answer button that just got the focus
  if(e.key==='Enter'){ e.preventDefault(); draw(); }
  else if(e.key==='Escape' && $('q').value){ $('q').value=''; hi=-1; upd(); e.stopPropagation(); }
  else if(e.key==='ArrowUp' && r.length){ hi = hi<0 ? r.length-1 : Math.max(0,hi-1); $('q').value=r[hi]; upd(); e.preventDefault(); }
  else if(e.key==='ArrowDown' && hi>=0){ hi++; $('q').value = hi<r.length ? r[hi] : (hi=-1,''); upd(); e.preventDefault(); }
};

// Load graph for the last ~2 minutes: values 0–100, 40 points
const COL={'':'var(--accent)',warn:'var(--warning)',crit:'var(--error)'};
function spark(id,vals,l){
  const pl=$(id).firstElementChild, n=40;
  if(!vals||!vals.length){pl.setAttribute('points','');return}
  const off=n-vals.length;
  pl.setAttribute('points',vals.map((v,i)=>((off+i)*100/(n-1)).toFixed(1)+','+(15-Math.min(100,Math.max(0,v))*.14).toFixed(1)).join(' '));
  pl.style.stroke = l ? COL[l] : vals[vals.length-1]<10 ? 'var(--muted)' : COL[''];
}
// level: '' | warn | crit; the colour is repeated by ⚠ in the corner of the tile
function bar(id,p,l){const b=$(id); b.style.width=Math.min(100,Math.max(0,p))+'%'; b.className=l}
function lvl(x,w,c){return x==null ? '' : x>=c ? 'crit' : x>=w ? 'warn' : ''}
const nd=x=>x==null;
function val(k,text,l,info){const e=$(k+'v'); e.textContent=text; e.className='v '+l; $(k+'i').textContent=(l ? '⚠ ' : '')+(info||'')}
// memory: "21.3 / 24 GB" — used large, the total small
function mem(k,used,total,l){
  val(k,nd(used) ? '–' : used.toFixed(1),l,'');
  const s=document.createElement('small'); s.textContent=' / '+(nd(total) ? '–' : Math.round(total))+' '+t('gbUnit'); $(k+'v').append(s);
}
function el(){const x=Math.max(0,Math.floor((Date.now()-S.busySince)/1000)); return Math.floor(x/60)+':'+String(x%60).padStart(2,'0')}
function clock(){
  $('tm').textContent = S.busySince ? el() : '';
  if(S.starting && S.busySince) $('qs').textContent='● '+t('starting')+' · '+el();
}
// queue: the station is busy (its task queue) — services are locked (the app answers 409 too), the mode and "free up"
// are not; readOnly: this device may not control the station, but it may draw
const nowLock=()=>!(S.checked && S.reachable) || !!S.busy || sending || 'queue' in S;
const svcLock=()=>nowLock() || !!S.readOnly, drawLock=()=>nowLock() || !S.draw;

function render(s){
  S=s; fails=0;
  if(s.palette) document.documentElement.dataset.palette=s.palette;
  $('dead').style.display='none';
  const g=JSON.stringify([kind,PS(),s.imgPresets,s.imgTitle,s.imgOn]); if(g!==sig){ sig=g; build(); }
  const ok=s.checked && s.reachable, busy=!!s.busy || sending, qb='queue' in s, lock=svcLock();
  const oth=!s.chatOn && !s.imgOn && s.others;

  // status line: an action with its time, the queue, the first check, who else holds the GPU; an error on the right
  const msg = s.busy || (qb ? s.queue : !s.checked ? t('checking') : oth ? t('othersTitle',s.others) : '');
  $('st').textContent=msg; $('st').className=oth && !s.busy && !qb ? 'warn' : '';
  $('dot').style.display = s.busy || qb || !s.checked ? '' : 'none';
  const e=$('err'); e.textContent = s.error ? '⚠︎ '+s.error : ''; tip(e,s.error||''); e.style.display = s.error ? '' : 'none';
  $('bar').style.display = msg || s.error ? 'flex' : 'none';
  // the status line takes ~24 pt from the cards: their details (.x) step aside
  document.body.classList.toggle('tight', !!(msg || s.error));
  clock();

  document.querySelectorAll('button').forEach(b=>{ b.disabled = b.dataset.always ? false : lock });
  // a model that did not start: the error is up in the status line, the button offers to try again
  if(startSent && !s.busy && !s.starting && !s.switching && !sending){ failed=!s.chatOn && !!s.error; startSent=false }
  if(s.chatOn || !s.error) failed=false;

  // Model card: the model large, the variant and the context small
  // only a preset this station has: the last one may be of the station before; an engine may have none, and may run without one
  const on=s.starting || (s.chatOn && s.preset), pre=k=>PS().find(p=>p.key===k);
  last = on || ((pre(last) || pre(s.last) || PS()[0]) || {}).key || '';
  const now = s.chatOn && !on ? '' : last, lp=pre(now), full=lp ? lp.title : now || s.chatTitle || '', li=now ? parse(full) : {fam:'',ctx:'',name:full};
  $('nm').textContent=li.fam || li.name || '–'; tip($('nm'), full);
  const sp=s.chatOn && s.speed;
  $('ns').textContent=[li.fam ? li.name : '',li.ctx].filter(Boolean).join(' · ');
  document.querySelectorAll('#presets button').forEach(b=>{
    const k=b.dataset.k, go = kind==='chat' && s.starting===k, on = !go && (kind==='img' ? s.imgOn && k===s.imgPreset : s.chatOn && k===s.preset);
    b.classList.toggle('on',!!on); b.classList.toggle('go',go); if(on) b.disabled=true;
  });
  $('qs').textContent = s.starting ? '● '+t('starting') : sp ? '● '+(sp.readTps ? t('speedLine',Math.round(sp.tps),sp.readTps>=1000 ? (sp.readTps/1000).toFixed(1)+'k' : Math.round(sp.readTps)) : t('tps',Math.round(sp.tps))) : s.chatOn ? '● '+t('running') : failed ? '⚠ '+t('failed') : ok ? '○ '+t('notRunning') : '–';
  $('qs').className = 'el qs'+(s.starting ? ' go' : s.chatOn ? ' on' : failed ? ' crit' : '');
  tip($('qs'), sp ? t('tpsTitle',sp.tokens,sp.tps)+(sp.readTps ? '\n'+t('readTitle',sp.read,sp.readTps) : '')+'\n'+t('effortTitle') : '');
  const run=$('run');
  if(s.starting){ lab(run,'',t('startingBtn')); run.disabled=true; }
  else if(s.chatOn){ lab(run,'chat',t('chatBtn')); run.disabled=!ok; }
  else { lab(run,failed ? 'redo' : 'play',t(failed ? 'retryStart' : 'start')); run.disabled=lock || !s.chatTitle; }
  run.classList.add('pri'); tip(run, s.chatOn ? t('chat') : qb ? t('queueLocked') : '');
  $('stopq').style.display = s.chatOn && !s.starting ? '' : 'none';
  tip($('stopq'),qb ? t('queueLocked') : t('stopNamed',s.chatTitle)+'\n'+t('stopTitle'));
  $('all').disabled = !PS().length;

  // PC card: the mode and what it means (switching shows in the status line); the button is named by its result
  const sw=s.switching;
  $('mn').textContent = !ok ? '–' : t(!s.modes ? 'online' : s.server ? 'modeServer' : 'modeDesktop');
  $('md').textContent = ok && s.modes ? t(s.server ? 'modeServerSub' : 'modeDesktopSub') : ''; tip($('md'),$('md').textContent);
  // who holds the GPU: our service, someone else's process, or nobody
  const holder = s.starting || s.chatOn ? s.chatTitle : s.imgOn ? s.imgTitle : s.others || '';
  // a label — value pair, so the line does not read as the GPU's own name
  $('gpk').textContent = ok ? t(holder ? 'gpuUsedBy' : 'gpuLabel') : ''; $('gpv').textContent = ok ? holder || t('gpuFree') : '';
  $('gpv').className = 'el'+(oth ? ' warn' : holder ? ' fg' : '');
  // details on hover: the full preset, the VRAM
  const vr = s.stats && s.stats.vramTotal && !nd(s.stats.vramUsed) ? t('gb',s.stats.vramUsed.toFixed(1),Math.round(s.stats.vramTotal)) : '';
  tip($('gpu'), [s.chatOn||s.starting ? s.presetTitle||title(s.starting) : s.imgOn ? s.imgTitle+(s.imgPreset ? ' · '+ipName(s.imgPreset) : '') : s.others||'',
    vr ? 'VRAM: '+vr : ''].filter(Boolean).join('\n'));
  $('ss').textContent = ok && s.modes ? '● '+t('online') : '';
  lab($('srv'), sw ? 'x' : s.server ? 'desk' : 'server', t(sw ? 'cancel' : s.server ? 'desktop' : 'server'));
  tip($('srv'), t(sw ? 'cancelTitle' : s.server ? 'desktopTitle' : 'serverTitle'));
  $('srv').disabled = sw ? false : !ok || busy || !!s.readOnly;
  $('srv').classList.toggle('on', !!sw); $('srv').style.display = ok && !s.modes ? 'none' : '';

  // Images card
  $('ui').classList.toggle('on', !!s.imgOn); $('uit').textContent=s.imgTitle||''; tip($('ui'),s.imgTitle);
  $('ui').style.display = s.imgTitle ? '' : 'none';
  $('cps').style.display = (s.imgPresets||[]).length ? '' : 'none'; tip($('cps'),s.imgTitle ? t('presetsOf',s.imgTitle) : '');
  // drawing with the chat model on stops it: say so while the prompt is being typed, before the question
  const typing = document.activeElement===$('q') || !!$('q').value.trim();
  $('ih').textContent = long() ? '⚠ '+t('promptLong',$('q').value.trim().length,s.drawMax)
    : s.chatOn && !s.imgOn && typing ? 'ⓘ '+t(s.readOnly ? 'drawMayNotStop' : 'drawStops',s.chatTitle) : '';
  $('ih').style.display = $('ih').textContent ? '' : 'none';
  $('q').placeholder = t(recent().length ? 'promptHint' : 'prompt');
  upd();
  const ims=s.images||[], has=!!(ims[0] && ims[0].prompt);
  $('again').style.display = has ? '' : 'none'; $('again').disabled = drawLock() || !has;
  $('noimg').style.display = ims.length ? 'none' : 'flex'; $('strip').style.display = ims.length ? '' : 'none';
  // no images yet: recent prompts to reuse, otherwise a short hint
  const rc=recent().slice(-2).reverse(), rk=JSON.stringify(rc);
  if($('recent').dataset.k!==rk){ $('recent').dataset.k=rk; $('recent').replaceChildren(...rc.map(x=>{
    const b=document.createElement('button'); b.dataset.always=1; lab(b,'redo',x); tip(b,t('useRecent')); b.onclick=()=>{ $('q').value=x; upd(); $('q').focus() }; return b })) }
  $('recent').style.display = rc.length ? '' : 'none'; $('empty').style.display = rc.length ? 'none' : '';
  for(let i=0;i<4;i++){
    const b=$('im'+i), im=ims[i];
    if(im){
      if(b.dataset.k!==im.key){ b.dataset.k=im.key; b.style.backgroundImage='url("'+B+'/img?t='+T+'&k='+encodeURIComponent(im.key)+'")'; }
      tip(b,(im.prompt ? im.prompt+'\n' : '')+t('openImage')); b.className='has'+(trashK===im.key ? ' sure' : ''); b.disabled=false;
      b.dataset.sure=t('trashSure'); b.firstChild.title=t('trash');
    } else { b.dataset.k=''; b.style.backgroundImage=''; b.className=''; b.disabled=true; tip(b,''); }
  }
  if(trashK && !ims.some(im=>im.key===trashK)) trashK=null;

  // what is on screen: no PC / the picker / the question / the cards
  const off = s.checked && !s.reachable;
  if(off){ pick=false; if(ask) ask=null }
  $('off').style.display = off ? 'flex' : 'none';
  $('offh').textContent = s.problem || t('offHint');
  $('pick').style.display = !off && pick ? 'flex' : 'none';
  $('ask').style.display = !off && ask ? 'flex' : 'none';
  $('cols').style.display = off || pick || ask ? 'none' : '';
  $('mets').style.display = off ? 'none' : '';
  $('yes').disabled = !ask || sending || (ask.a==='img' ? drawLock() : ['startChat','serverStartChat','ui','stopChat'].includes(ask.a) ? lock : !ok || busy);

  // Metrics: GPU, VRAM, CPU, RAM always in place; "–" when the PC did not report a value
  const st=s.stats, h=s.hist||{};
  $('mets').classList.toggle('idle', !s.chatOn && !s.imgOn && !busy && !(st && st.gpu>=5));
  if(st){
    const vp=st.vramTotal && !nd(st.vramUsed) ? 100*st.vramUsed/st.vramTotal : 0, rp=st.memTotal && !nd(st.memUsed) ? 100*st.memUsed/st.memTotal : 0;
    // thresholds: GPU 80/90°, CPU 85/95°; RAM — by the free part (under 4 / 2 GB): with a very long context 90 %+ is used and normal
    // VRAM: with an engine on it should be nearly full — an alarm only when it is used without them (someone else)
    const busyGpu=s.chatOn||s.imgOn||s.starting;
    const lg=lvl(st.gpuTemp,80,90), lv=busyGpu ? '' : lvl(vp,30,70), lc=lvl(st.cpuTemp,85,95), fr=nd(st.memTotal)||nd(st.memUsed) ? null : st.memTotal-st.memUsed, lr=fr==null ? '' : fr<2 ? 'crit' : fr<4 ? 'warn' : '';
    val('g',nd(st.gpu) ? '–' : st.gpu+'%',lg,[nd(st.gpuTemp) ? '' : st.gpuTemp+'°',nd(st.gpuPower) ? '' : st.gpuPower+' '+t('watts')].filter(Boolean).join(' · ')); spark('gs',h.gpu,lg);
    mem('v',st.vramUsed,st.vramTotal,lv); bar('vb',vp,lv);
    val('c',nd(st.cpu) ? '–' : st.cpu+'%',lc,[nd(st.cpuTemp) ? '' : st.cpuTemp+'°',nd(st.cpuPower) ? '' : st.cpuPower+' '+t('watts')].filter(Boolean).join(' · ')); spark('cs',h.cpu,lc);
    mem('r',st.memUsed,st.memTotal,lr); bar('rb',rp,lr);
    tip($('rt'),fr==null ? '' : t('ramTitle',fr.toFixed(1),(st.swapUsed||0).toFixed(1)));
    tip($('vt'),nd(st.vramUsed) ? '' : t('gb',st.vramUsed.toFixed(1),nd(st.vramTotal) ? '–' : Math.round(st.vramTotal)));
  } else {
    for(const k of 'gvcr') val(k,'–','',ok ? t('noData') : '');
    for(const k of ['gs','cs']) spark(k,null);
    bar('vb',0,''); bar('rb',0,'');
  }
}

async function poll(){
  try{
    if(!I){ I=await (await fetch(B+'/i18n?t='+T,{cache:'no-store'})).json(); i18n(); }
    const r=await fetch(B+'/state?t='+T,{cache:'no-store'}); render(await r.json());
  }
  catch(e){ if(++fails>=2) dead(); }
}
// The app does not answer (crashed, restarting): do not show the old state as the current one.
// It cannot be started from here — Atoll's web content reaches only http(s)://localhost
function dead(){
  $('dead').style.display='flex';
  for(const k of ['off','pick','ask','mets','cols','bar']) $(k).style.display='none';
  ask=null; pick=false; sending=false;
  document.querySelectorAll('button').forEach(b=>{ b.disabled=true; b.classList.remove('on'); });
  S={};
}
poll(); setInterval(poll,2000); setInterval(clock,1000);
