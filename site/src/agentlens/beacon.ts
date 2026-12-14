/**
 * Client beacon (~4 KB gzipped; budget enforced in test/budget.test.ts). Inlined at the end of each HTML page's <body> (no extra
 * request, nothing for ad-block lists to match, parsed after first paint); also served at /_al/s.js. Errors thrown before it
 * runs are kept by EARLY_JS (a few bytes in <head>) and sent once it starts.
 * No cookies, no storage. Nothing is sent while the page is loading: rows wait for load + idle (or the page closing), so
 * they never compete with the page's own requests. Sends: pv on load/route change, engage on hide (time, interaction, scroll depth,
 * Core Web Vitals), custom events, and automatic $error (name, message, source, top stack frames, release from data-r, the last 10
 * breadcrumbs — clicks by label, never input values; route changes; failed fetches; earlier errors — and the page's recording id), $rage_click, $outbound, $file_download and $clicks
 * (batched click positions for heatmaps, with dead clicks: no visible effect within 600 ms) events.
 * The page token lasts a day; a page older than 12 h (service-worker cached shell, long-lived tab) gets a new one
 * from /_al/t before it sends.
 * With #al_heatmap in the URL (the dashboard's heatmap iframe) it tracks nothing and answers element positions.
 *
 *   agentlens.track("signup", { plan: "pro" }, 49)
 *   agentlens.experiment("pricing_v2", "b")   → $exposure, once per page
 *   agentlens.identify("user_42", { email, name, plan })   → $identify, once per page: who this visitor is (the site's
 *     own call, for signed-in people), so recordings and errors show the person. Call it on every page they're signed in.
 *   <script data-x="test:variant">            → the same, for a variant the edge already applied (edge tests)
 *   <button data-al-event="cta_click">  → auto-tracked
 *   A/B tools (VWO, Optimizely, AB Tasty, Convert, Kameleoon…) → $exposure from their GA4 dataLayer event
 *     experience_impression (exp_variant_string "VWO-12-2" → experiment "VWO-12", variant "2"), or experiment_viewed /
 *     experiment_impression with experiment_name|id and variation_name|id
 */
export const BEACON_JS = `(()=>{var s=document.currentScript,t=s&&s.dataset.t;if(!t||window.agentlens)return;
var n=navigator,w=window,E="/_al/e",G=[];
function dh(){var h=document.documentElement;return Math.max(h.scrollHeight,document.body?document.body.scrollHeight:0)}
if(/[#&]al_heatmap/.test(location.hash)){w.agentlens={track:function(){},experiment:function(){},identify:function(){}};addEventListener("message",function(e){var d=e.data;if(!d||d.al!=="rects"||!Array.isArray(d.s)||!e.source)return;var o={};d.s.slice(0,400).forEach(function(x){try{var el=document.querySelector(String(x));if(el){var r=el.getBoundingClientRect();o[x]=[Math.round(r.left+w.scrollX),Math.round(r.top+w.scrollY),Math.round(r.width),Math.round(r.height)]}}catch(er){}});e.source.postMessage({al:"rects",id:d.id,w:document.documentElement.scrollWidth,h:dh(),r:o},e.origin)});try{parent!==w&&parent.postMessage({al:"page",p:location.pathname},"*")}catch(er){}addEventListener("click",function(e){var a=e.target&&e.target.closest&&e.target.closest("a[href]");if(a&&a.origin===location.origin&&!/al_heatmap/.test(a.hash))a.hash="al_heatmap"},true);return}
if(n.webdriver)G.push("webdriver");
["__playwright","__pwInitScripts","__puppeteer_evaluation_script__","callPhantom","_phantom","__nightmare","domAutomation","domAutomationController","_selenium","__selenium_unwrapped","__webdriver_evaluate","__driver_evaluate","__lastWatirAlert"].forEach(function(k){if(k in w)G.push("g:"+k)});
try{for(var k in w)if(/^\\$?cdc_/.test(k)){G.push("g:cdc");break}}catch(e){}
if(/HeadlessChrome/.test(n.userAgent))G.push("headless_ua");
if(w.outerWidth===0&&w.outerHeight===0)G.push("zero_outer");
if(n.languages&&n.languages.length===0)G.push("no_languages");
var q=new URLSearchParams(location.search),utm=q.get("utm_source")||"",med=q.get("utm_medium")||"",cmp=q.get("utm_campaign")||"",ref=document.referrer,P=location.pathname;
var W=0,B=[],TA=0;
var LD=document.readyState==="complete",LQ=[];function rel(){LD=1;LQ.splice(0).forEach(post)}
if(!LD){addEventListener("load",function(){w.requestIdleCallback?requestIdleCallback(rel,{timeout:2000}):setTimeout(rel,1)});addEventListener("pagehide",rel);document.addEventListener("visibilitychange",function(){document.visibilityState==="hidden"&&rel()})}
function post(o){if(!LD){LQ.push(o);return}o.t=t;var b=JSON.stringify(o);try{n.sendBeacon(E,b)||fetch(E,{method:"POST",body:b,keepalive:true})}catch(e){}}
function send(k,d){var o=Object.assign({k:k,p:P,r:ref,u:utm,m:med,c:cmp,w:w.innerWidth,tp:n.maxTouchPoints||0,s:G},d),now=Date.now();
if(!W&&now/1000-parseInt(t,36)>43200&&now-TA>60000){W=1;TA=now;fetch("/_al/t",{cache:"no-store"}).then(function(r){return r.ok?r.text():""}).then(function(x){if(/^\\w+\\.\\d+\\.[\\w-]+$/.test(x))t=x},function(){}).then(function(){W=0;B.splice(0).forEach(post)})}
W?B.push(o):post(o)}
var S;function reset(){S={t0:performance.now(),mv:0,sc:0,ky:0,ck:0,cnm:0,tc:0,ut:0,d:0,fx:-1,fy:-1,lx:-1,ly:-1,sent:0,sd:0}}reset();
var o={passive:true,capture:true},V={lcp:0,inp:0,cls:0,ttfb:0},EC=0,RC=[];
try{var nv=performance.getEntriesByType("navigation")[0];if(nv)V.ttfb=Math.round(nv.responseStart)}catch(e){}
function po(y,f,x){try{new PerformanceObserver(function(l){l.getEntries().forEach(f)}).observe(Object.assign({type:y,buffered:true},x||{}))}catch(e){}}
po("largest-contentful-paint",function(e){V.lcp=Math.round(e.startTime)});
po("layout-shift",function(e){if(!e.hadRecentInput)V.cls+=e.value});
po("event",function(e){if(e.interactionId)V.inp=Math.max(V.inp,Math.round(e.duration))},{durationThreshold:40});
function depth(){var h=document.documentElement,vh=w.innerHeight,dh=Math.max(h.scrollHeight,document.body?document.body.scrollHeight:0);S.sd=Math.max(S.sd,dh>vh?Math.min(100,Math.round((w.scrollY+vh)/dh*100)):100)}
addEventListener("load",depth);
var RL=s.dataset.r||"";
function stk(x){var st=x&&x.stack;return typeof st!=="string"?"":st.split("\\n").filter(function(l){return /\\d+:\\d+/.test(l)}).slice(0,6).map(function(l){return l.trim().replace(/https?:\\/\\/[^\\/\\s)]+/g,"")}).join("\\n").slice(0,600)}
function rsn(r){if(r&&typeof r==="object"&&"message" in r)return{name:String(r.name||"Error"),message:String(r.message)};var m;try{m=r===undefined?"undefined":typeof r==="string"?r:JSON.stringify(r)}catch(x){m=Object.prototype.toString.call(r)}return{name:r===null?"null":typeof r,message:String(m)}}
var BC=[];function crumb(k,x){BC.push([Math.round(performance.now()),k,String(x).replace(/\\s+/g," ").trim().slice(0,60)]);if(BC.length>10)BC.shift()}
function err(p){p.release=RL;p.bc=BC.slice();p.rec=w.__alrecId||"";track("$error",p);crumb("error",p.message)}
function oe(e){var er=e.error;if(EC++<5&&(e.message||er))err({name:String(er&&er.name||"Error"),message:String(e.message||er&&er.message).slice(0,240),source:((e.filename||"").split("/").pop()||"inline")+":"+(e.lineno||0)+":"+(e.colno||0),stack:stk(er)})}
function ou(e){var r=e.reason,x=rsn(r);if(EC++<5)err({name:x.name,message:x.message.slice(0,240),source:"promise",stack:stk(r)})}
addEventListener("error",oe);addEventListener("unhandledrejection",ou);var AE=w.__ale;w.__ale=0;if(AE&&AE.forEach)AE.forEach(function(e){e.type==="unhandledrejection"?ou(e):oe(e)});
try{var F=w.fetch;if(F)w.fetch=function(i){var u=String(i&&i.url||i).replace(/^https?:\\/\\/[^\\/]+/,"").split("?")[0];return F.apply(this,arguments).then(function(r){if(r.status>=400)crumb("fetch",r.status+" "+u);return r},function(x){crumb("fetch","failed "+u);throw x})}}catch(e){}
function csel(el){var p=[];for(var i=0;el&&el.nodeType===1&&el!==document.body&&i<7;i++,el=el.parentElement){var x=el.tagName.toLowerCase();if(el.id&&/^[A-Za-z][\\w-]{0,40}$/.test(el.id)){p.unshift("#"+el.id);break}var pe=el.parentElement,k=0,j=0;if(pe)for(var c=pe.firstElementChild;c;c=c.nextElementSibling)if(c.tagName===el.tagName){k++;if(c===el)j=k}p.unshift(k>1?x+":nth-of-type("+j+")":x)}return p.join(">")}
var CB=[],CN=0,MC=0;try{new MutationObserver(function(){MC++}).observe(document.documentElement,{childList:true,subtree:true,attributes:true,characterData:true})}catch(e){}
function flush(){if(CB.length){track("$clicks",{w:w.innerWidth,h:dh(),c:CB});CB=[]}}
function sel(el){var p=[];for(var i=0;el&&el.nodeType===1&&i<3;i++,el=el.parentElement){var x=el.tagName.toLowerCase();if(el.id){p.unshift(x+"#"+el.id);break}var c=(el.getAttribute("class")||"").trim().split(/\\s+/)[0];p.unshift(c&&!/[:[]/.test(c)?x+"."+c:x)}return p.join(" > ").slice(0,120)}
addEventListener("mousemove",function(e){if(!e.isTrusted){S.ut++;return}if(S.lx<0){S.fx=e.clientX;S.fy=e.clientY}else S.d+=Math.hypot(e.clientX-S.lx,e.clientY-S.ly);S.lx=e.clientX;S.ly=e.clientY;S.mv++},o);
addEventListener("scroll",function(){S.sc++;depth()},o);
addEventListener("touchstart",function(){S.tc++},o);
addEventListener("keydown",function(e){e.isTrusted?S.ky++:S.ut++},o);
addEventListener("click",function(e){if(!e.isTrusted){S.ut++;return}S.ck++;if(!S.mv&&!S.tc)S.cnm++;
var tg=e.target&&e.target.closest?e.target:null,el=tg&&tg.closest("[data-al-event]");if(el)track(el.getAttribute("data-al-event"));
if(tg){var cb=tg.closest("a,button,summary,[role=button],[role=link],[role=tab],[role=menuitem],input,select,textarea");crumb("click",cb&&!/^(INPUT|SELECT|TEXTAREA)$/.test(cb.tagName)?(cb.getAttribute("aria-label")||cb.innerText||sel(cb)):sel(cb||tg))}
var a=tg&&tg.closest("a[href]");if(a){try{var u=new URL(a.href,location.href),f=u.pathname.split("/").pop()||"";
if(/\\.(zip|dmg|pkg|exe|msi|deb|rpm|apk|gz|tgz|bz2|xz|7z|rar|pdf|csv|xlsx?|docx?|pptx?|mp3|mp4|mov|iso|img)$/i.test(f))track("$file_download",{file:f.slice(0,120),host:u.host});
else if(/^https?:$/.test(u.protocol)&&u.host!==location.host)track("$outbound",{to:u.host,url:(u.host+u.pathname).slice(0,160)})}catch(x){}}
var now=Date.now();RC=RC.filter(function(c){return now-c.t<1000&&Math.abs(c.x-e.clientX)<30&&Math.abs(c.y-e.clientY)<30});RC.push({t:now,x:e.clientX,y:e.clientY});
if(RC.length===3&&tg)track("$rage_click",{target:sel(tg),text:(tg.innerText||"").trim().slice(0,40)});
if(tg&&CN++<60){var lb=tg.closest("a,button,summary,[role=button],[role=link],[role=tab],[role=menuitem]"),el2=lb||tg,r=el2.getBoundingClientRect(),dw=document.documentElement.scrollWidth||1,
it=[csel(el2),r.width?+Math.min(1,Math.max(0,(e.clientX-r.left)/r.width)).toFixed(2):0,r.height?+Math.min(1,Math.max(0,(e.clientY-r.top)/r.height)).toFixed(2):0,+(e.pageX/dw*100).toFixed(1),Math.round(e.pageY),0,lb?(lb.getAttribute("aria-label")||lb.innerText||"").trim().replace(/\\s+/g," ").slice(0,24):""],m0=MC,u0=location.href,y0=w.scrollY;
CB.push(it);setTimeout(function(){if(MC===m0&&location.href===u0&&w.scrollY===y0&&!tg.closest("input,select,textarea,label,option,video,audio,canvas,iframe,[contenteditable]"))it[5]=1},600);
if(JSON.stringify(CB).length>640)setTimeout(flush,650)}},o);
function engage(){flush();if(S.sent)return;S.sent=1;var disp=S.lx<0?0:Math.hypot(S.lx-S.fx,S.ly-S.fy);
depth();send("engage",{d:Math.round(performance.now()-S.t0),mv:S.mv,sc:S.sc,ky:S.ky,ck:S.ck,cnm:S.cnm,tc:S.tc,ut:S.ut,st:S.d>0?+(disp/S.d).toFixed(3):0,sd:S.sd,lcp:V.lcp,inp:V.inp,cls:Math.round(V.cls*1000),ttfb:V.ttfb});V={lcp:0,inp:0,cls:0,ttfb:0}}
function track(name,props,value){if(name)send("event",{n:String(name).slice(0,64),pr:props||null,v:+value||0})}
var X={};function experiment(name,variant){name=String(name||"").slice(0,48);variant=String(variant==null?"":variant).slice(0,32);if(name&&variant&&X[name]!==variant){X[name]=variant;track("$exposure",{experiment:name,variant:variant})}}
function nav(){if(location.pathname===P)return;engage();ref=location.origin+P;utm=med=cmp="";P=location.pathname;crumb("nav",P);reset();CN=0;X={};depth();send("pv")}
["pushState","replaceState"].forEach(function(m){var f=history[m];history[m]=function(){var r=f.apply(this,arguments);nav();return r}});
addEventListener("popstate",nav);
addEventListener("visibilitychange",function(){if(document.visibilityState==="hidden")engage()});
addEventListener("pagehide",engage);
var I="";function identify(id,tr){id=String(id==null?"":id).slice(0,64);if(id&&I!==id){I=id;track("$identify",Object.assign({},tr,{id:id}))}}
var Q=w.agentlens_q||[];w.agentlens={track:track,experiment:experiment,identify:identify};Q.forEach(function(a){a[0]==="experiment"?experiment(a[1],a[2]):a[0]==="identify"?identify(a[1],a[2]):track.apply(null,a)});
send("pv");(s.dataset.x||"").split(",").forEach(function(p){var a=p.split(":");if(a[1])experiment(a[0],a[1])});
function ab(o){if(!o||typeof o!=="object")return;var e,p;if(o.length>1&&o[0]==="event"){e=o[1];p=o[2]||{}}else{e=o.event;p=o}if(e==="experience_impression"){var v=String(p.exp_variant_string||""),i=v.lastIndexOf("-");if(i>0)experiment(v.slice(0,i),v.slice(i+1))}else if(e==="experiment_viewed"||e==="experiment_impression")experiment(p.experiment_name||p.experiment_id,p.variation_name||p.variant_name||p.variation_id||p.variant)}
try{var D=w.dataLayer=w.dataLayer||[],DP=D.push;D.forEach(ab);D.push=function(){for(var i=0;i<arguments.length;i++)ab(arguments[i]);return DP.apply(D,arguments)}}catch(er){}})();`;

/** In <head>: keeps the first errors thrown before the beacon (at the end of <body>) runs; the beacon sends them and stops it. */
export const EARLY_JS = `window.__ale=[];addEventListener("error",function(e){var a=window.__ale;a&&a.length<5&&e.message&&a.push(e)});addEventListener("unhandledrejection",function(e){var a=window.__ale;a&&a.length<5&&a.push(e)});`;
