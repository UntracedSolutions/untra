const $=i=>document.getElementById(i);let G=[20,200,400,600,780],V=[20,150,300,450,580];
const nm=e=>e?e.id||e.localName:'-',r=v=>Math.round(v*1000)/1000;
function Q(){const o={};for(const e of document.querySelectorAll('[id]')){const b=e.getBoundingClientRect(),c=getComputedStyle(e);
o['box '+e.id]=[b.x,b.y,b.width,b.height].map(r).join(' ');
if(e.matches('.q'))o['off '+e.id]=[e.offsetLeft,e.offsetTop,nm(e.offsetParent)].join(' '),o['cs '+e.id]=[c.position,c.display,c.left,c.top,c.width].join(' ')}
const h=document.scrollingElement;o.scroll=[h.scrollWidth,h.scrollHeight,h.clientWidth,h.clientHeight,scrollX,scrollY].join(' ');
o.hit=V.map(y=>G.map(x=>nm(document.elementFromPoint(x,y))).join(' ')).join(' / ');
o.list=document.elementsFromPoint(400,300).map(nm).join(' ');return o}
