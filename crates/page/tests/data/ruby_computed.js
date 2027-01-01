(k=>{
const D=['inline','block','flow-root','inline-block','list-item','inline list-item','flow-root list-item','inline flow-root list-item','table','inline-table','table-cell','table-row','table-caption','flex','inline-flex','grid','inline-grid','grid-lanes','inline-grid-lanes','-webkit-box','-webkit-inline-box','math','block math','ruby','block ruby','ruby-text','contents','none'];
const P={
ruby:['ruby'],'block ruby':['block ruby'],'ruby-text':['ruby','ruby-text'],'одиночный ruby-text':['ruby-text'],
'inline':['ruby','inline'],'inline list-item':['ruby','inline list-item'],'три уровня':['ruby','inline','inline list-item','contents'],
'contents':['ruby','contents'],'ruby-text > contents':['ruby','ruby-text','contents'],'contents > ruby-text':['ruby','contents','ruby-text'],
'inline-block':['ruby','inline-block'],'block':['ruby','block'],'inline-table':['ruby','inline-table'],'table':['ruby','table'],'table-cell':['ruby','inline-table','table-row','table-cell'],
'inline-flex':['ruby','inline-flex'],'flex':['ruby','flex'],'grid':['ruby','grid'],'flex > inline':['ruby','inline-flex','inline'],
'inline вне ruby':['inline'],'ruby contents':['contents']};
const S={поток:'',float:'float:left',absolute:'position:absolute;float:left',fixed:'position:fixed;float:left',relative:'position:relative;float:right',sticky:'position:sticky;float:inline-start'};
const out=[],N=Object.keys(P).length;let i=0;
const box=document.createElement('div');document.body.append(box);
const mk=(p,d,tag='span')=>{let e=document.createElement(tag);e.style.cssText='display:'+d;p.append(e);return e};
const cs=(e,p)=>{let c=getComputedStyle(e,p);return c.display+'/'+c.float};
for(const [n,chain] of Object.entries(P)){
 if(i++!=k)continue;
 let p=box;for(const d of chain)p=mk(p,d);
 for(const [s,css] of Object.entries(S)){
  if(s!='float'&&s!='поток'&&!['ruby','ruby-text','inline','contents'].includes(n))continue;
  let o=[];for(const d of D){let e=mk(p,d);e.style.cssText+=';'+css;o.push(d+' = '+cs(e))}
  out.push(n+' ['+s+']: '+o.join('; '));
 }
}
if(k==N)for(const t of ['fieldset','audio','video','div']){for(const d of ['inline','contents']){let r=mk(box,'ruby'),p=mk(r,d,t),e=mk(p,'block');e.style.float='left';out.push('<'+t+' '+d+'>: '+cs(p)+'; '+cs(e))}}
if(k==N)for(const t of ['div','ruby','rt','details','select','img','input','button','textarea','iframe','canvas','object','br','svg']){let r=mk(box,'ruby'),e=document.createElement(t);e.style.float='left';r.append(e);let q=mk(r,'ruby-text'),g=document.createElement(t);g.style.float='left';q.append(g);out.push('<'+t+' float>: '+cs(e)+'; '+cs(g))}
if(k==N+1){let st=document.createElement('style');st.textContent='.p::before,.p::after{content:"x";float:left}.p.o::before{position:absolute}.p.b::after{display:block}';document.head.append(st);
 for(const [n,chain] of Object.entries(P)){let p=box;for(const d of chain)p=mk(p,d);let o=[];for(const c of ['p','p o','p b']){p.className=c;o.push(cs(p,'::before')+' '+cs(p,'::after'))}out.push('::before ::after '+n+': '+o.join('; '))}}
if(k==N+2){let r=mk(box,'inline'),c=mk(r,'inline'),e=mk(c,'block');e.style.float='left';let o=[];
 for(const d of ['inline','ruby','block','ruby-text','inline-flex','contents','block ruby','none','ruby','inline']){r.style.display=d;o.push(d+' = '+cs(r)+' '+cs(c)+' '+cs(e))}
 out.push('смена родителя: '+o.join('; '));o=[];r.style.display='ruby';
 for(const d of ['inline','inline-block','inline list-item','contents','ruby-text','inline-flex','inline']){c.style.display=d;o.push(d+' = '+cs(c)+' '+cs(e))}
 out.push('смена середины: '+o.join('; '));o=[];
 for(const f of ['none','right','inline-end','none']){e.style.float=f;o.push(f+' = '+cs(e))}
 e.style.float='left';e.style.position='absolute';o.push(cs(e));e.style.position='';o.push(cs(e));box.append(e);o.push(cs(e));c.append(e);o.push(cs(e));
 out.push('смена узла: '+o.join('; '))}
box.remove();return out.join('\n')})
